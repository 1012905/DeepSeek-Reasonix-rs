//! The ping loop, its durable queue, and the handle the host keeps for the
//! lifetime of the launch. Consent is asked of the user file at every send;
//! the `StudioConsent` captured at boot only decides whether a reporter exists
//! and whether the launch suppressed the ping.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use reasonix_assembly::host_telemetry::{self, StudioConsent};

use crate::telemetry::event::{Metrics, Ping, TelemetryEvent};
use crate::telemetry::queue::{PendingQueue, load_or_create_install_id};
use crate::telemetry::sink::{Endpoint, HttpSink, Sink};

/// One launch's telemetry: the merged consent answer, the user file the ping
/// gate must re-read, and the state directory that holds the queue and the
/// installation id.
pub struct Options {
    pub consent: StudioConsent,
    pub user_config: PathBuf,
    pub state_dir: PathBuf,
    pub version: String,
    pub on_log: Arc<dyn Fn(&str) + Send + Sync>,
    pub endpoint: Option<Endpoint>,
    pub timing: Timing,
}

impl Options {
    pub fn production(
        consent: StudioConsent,
        user_config: PathBuf,
        state_dir: PathBuf,
        version: String,
        on_log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Options {
        Options {
            consent,
            user_config,
            state_dir,
            version,
            on_log,
            endpoint: None,
            timing: Timing::from_env(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// The documented daily ping (config.md `[desktop] telemetry`): one at
    /// launch, then one a day while the host stays up.
    pub ping_every: Duration,
    pub retry_initial: Duration,
    pub retry_max: Duration,
    pub shutdown_flush: Duration,
}

impl Timing {
    pub fn production() -> Timing {
        Timing {
            ping_every: Duration::from_secs(24 * 60 * 60),
            retry_initial: Duration::from_secs(60),
            retry_max: Duration::from_secs(60 * 60),
            shutdown_flush: Duration::from_secs(2),
        }
    }

    #[cfg(debug_assertions)]
    fn from_env() -> Timing {
        let mut timing = Timing::production();
        if let Ok(value) = std::env::var("REASONIX_TELEMETRY_PING_MS")
            && let Ok(millis) = value.trim().parse::<u64>()
            && millis > 0
        {
            timing.ping_every = Duration::from_millis(millis);
        }
        timing
    }

    #[cfg(not(debug_assertions))]
    fn from_env() -> Timing {
        Timing::production()
    }
}

const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

enum Command {
    MarketInstall { kind: String },
}

pub struct TelemetryHandle {
    commands: UnboundedSender<Command>,
    cancel: CancellationToken,
    done: JoinHandle<()>,
    market_install_report: bool,
}

impl TelemetryHandle {
    /// Go `AllowMarketInstallReport`: a development build grants nothing, so
    /// the request is refused before it can reach the queue.
    #[allow(dead_code)] // the extension-install route that asks this lands with the market slice
    pub fn report_market_install(&self, kind: &str) -> bool {
        if !self.market_install_report {
            return false;
        }
        self.commands
            .send(Command::MarketInstall {
                kind: kind.to_owned(),
            })
            .is_ok()
    }

    pub async fn shutdown(self) {
        let TelemetryHandle {
            commands: _,
            cancel,
            mut done,
            ..
        } = self;
        cancel.cancel();
        if tokio::time::timeout(SHUTDOWN_GRACE, &mut done)
            .await
            .is_err()
        {
            done.abort();
        }
    }
}

/// Starts the reporter unless consent, policy, or the build kind says no. A
/// debug build without an injected endpoint runs no reporter at all: tests and
/// development launches must not reach the production ingest.
pub fn start(options: Options) -> Option<TelemetryHandle> {
    if options.state_dir.as_os_str().is_empty() {
        log(&options, "telemetry: no state root resolves; reporter off");
        return None;
    }
    if !options.consent.telemetry_enabled {
        log(&options, "telemetry: merged config keeps the reporter off");
        // A launch that starts opted out has no reason to keep an older
        // backlog: the next consenting launch would otherwise deliver it.
        let _ = std::fs::remove_file(
            options
                .state_dir
                .join(crate::telemetry::queue::PENDING_FILE),
        );
        return None;
    }
    if policy_off() {
        log(
            &options,
            "telemetry: REASONIX_TELEMETRY policy keeps the reporter off",
        );
        return None;
    }
    let endpoint = match options.endpoint.clone() {
        Some(endpoint) => endpoint,
        None => match resolve_endpoint(&options) {
            Some(endpoint) => endpoint,
            None => {
                log(
                    &options,
                    "telemetry: development build has no injected endpoint; reporter off",
                );
                return None;
            }
        },
    };
    let sink: Arc<dyn Sink> = match HttpSink::new(endpoint) {
        Ok(sink) => Arc::new(sink),
        Err(error) => {
            log(&options, &format!("telemetry: sink unavailable: {error}"));
            return None;
        }
    };
    spawn(options, sink)
}

/// The test seam that keeps production on one origin: a debug build may point
/// the reporter at a loopback endpoint, a release build never reads the
/// variable. The release path is [`Endpoint::production`].
fn resolve_endpoint(options: &Options) -> Option<Endpoint> {
    #[cfg(debug_assertions)]
    {
        let value = std::env::var("REASONIX_TELEMETRY_URL").unwrap_or_default();
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        match Endpoint::from_base(trimmed) {
            Ok(endpoint) => Some(endpoint),
            Err(error) => {
                log(
                    options,
                    &format!("telemetry: REASONIX_TELEMETRY_URL refused: {error}"),
                );
                None
            }
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = options;
        Some(Endpoint::production())
    }
}

/// `paths.md` §13: the telemetry policy override. This build honours only the
/// off direction; enabling stays a user-file decision because a process
/// environment is not the person's consent.
fn policy_off() -> bool {
    std::env::var("REASONIX_TELEMETRY").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no" | "disabled"
        )
    })
}

fn log(options: &Options, message: &str) {
    (options.on_log)(message);
}

fn spawn(options: Options, sink: Arc<dyn Sink>) -> Option<TelemetryHandle> {
    if let Err(error) = std::fs::create_dir_all(&options.state_dir) {
        log(
            &options,
            &format!("telemetry: state directory unavailable: {error}"),
        );
        return None;
    }
    let install_id = match load_or_create_install_id(&options.state_dir) {
        Ok(id) => id,
        Err(error) => {
            log(
                &options,
                &format!("telemetry: installation id unavailable: {error}"),
            );
            return None;
        }
    };
    let queue = PendingQueue::load(
        options
            .state_dir
            .join(crate::telemetry::queue::PENDING_FILE),
    );
    let market_install_report = options.consent.market_install_report;
    let timing = options.timing;
    let reporter = Reporter {
        consent: options.consent,
        user_config: options.user_config,
        version: options.version,
        install_id,
        queue,
        sink,
        timing,
        on_log: options.on_log,
    };
    let (commands, receiver) = unbounded_channel();
    let cancel = CancellationToken::new();
    let done = tokio::spawn(reporter.run(cancel.clone(), receiver));
    Some(TelemetryHandle {
        commands,
        cancel,
        done,
        market_install_report,
    })
}

struct Reporter {
    consent: StudioConsent,
    user_config: PathBuf,
    version: String,
    install_id: String,
    queue: PendingQueue,
    sink: Arc<dyn Sink>,
    timing: Timing,
    on_log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl Reporter {
    async fn run(mut self, cancel: CancellationToken, mut commands: UnboundedReceiver<Command>) {
        let mut next_ping = Instant::now();
        let mut retry_at: Option<Instant> = None;
        let mut retry_delay = self.timing.retry_initial;

        loop {
            let now = Instant::now();
            if now >= next_ping {
                self.enqueue_ping();
                next_ping = now + self.timing.ping_every;
            }
            if retry_at.is_none_or(|at| now >= at) {
                self.flush_result(&mut retry_at, &mut retry_delay).await;
            }
            let wake = next_ping.min(retry_at.unwrap_or(next_ping));
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = tokio::time::timeout(
                        self.timing.shutdown_flush,
                        self.flush(),
                    ).await;
                    break;
                }
                command = commands.recv() => {
                    match command {
                        Some(Command::MarketInstall { kind }) => {
                            self.market_install(&kind);
                            self.flush_result(&mut retry_at, &mut retry_delay).await;
                        }
                        None => {
                            let _ = tokio::time::timeout(
                                self.timing.shutdown_flush,
                                self.flush(),
                            ).await;
                            break;
                        }
                    }
                }
                _ = sleep_until(wake) => {}
            }
        }
    }

    fn log(&self, message: &str) {
        (self.on_log)(message);
    }

    fn enqueue_ping(&mut self) {
        if self.consent.suppress_ping {
            return;
        }
        if !host_telemetry::ping_allowed(&self.user_config) {
            return;
        }
        let event = TelemetryEvent::Ping(Ping::now(&self.install_id, &self.version));
        self.enqueue(event);
    }

    fn market_install(&mut self, kind: &str) {
        if !self.consent.market_install_report {
            self.log("telemetry: market install report refused: this build is not a release");
            return;
        }
        if !host_telemetry::metrics_allowed(&self.user_config) {
            self.log("telemetry: market install report refused: metrics are off");
            return;
        }
        let event = TelemetryEvent::Metrics(Metrics::market_install(&self.version, kind));
        self.enqueue(event);
    }

    fn enqueue(&mut self, event: TelemetryEvent) {
        if let Err(error) = self.queue.push(event) {
            self.log(&format!("telemetry: pending queue not persisted: {error}"));
        }
    }

    fn event_allowed(&self, event: &TelemetryEvent) -> bool {
        match event {
            TelemetryEvent::Ping(_) => {
                !self.consent.suppress_ping && host_telemetry::ping_allowed(&self.user_config)
            }
            TelemetryEvent::Metrics(_) => host_telemetry::metrics_allowed(&self.user_config),
        }
    }

    async fn flush_result(&mut self, retry_at: &mut Option<Instant>, retry_delay: &mut Duration) {
        if self.flush().await {
            *retry_at = None;
            *retry_delay = self.timing.retry_initial;
        } else {
            *retry_at = Some(Instant::now() + *retry_delay);
            *retry_delay = (*retry_delay * 2).min(self.timing.retry_max);
        }
    }

    /// Sends queued events in order until one fails retryably. Every event is
    /// asked of the user file again, so an opt-out between two launches drops
    /// the backlog instead of delivering it.
    async fn flush(&mut self) -> bool {
        if self.queue.is_empty() {
            return true;
        }
        let index = 0;
        let mut dropped = 0;
        let mut ok = true;
        while index < self.queue.len() {
            let event = match self.queue.get(index) {
                Some(event) => event.clone(),
                None => break,
            };
            if !self.event_allowed(&event) {
                if let Err(error) = self.queue.remove(index) {
                    self.log(&format!("telemetry: pending queue not persisted: {error}"));
                }
                dropped += 1;
                continue;
            }
            match self.sink.send(&event).await {
                Ok(()) => {
                    if let Err(error) = self.queue.remove(index) {
                        self.log(&format!("telemetry: pending queue not persisted: {error}"));
                    }
                }
                Err(error) if error.retryable => {
                    self.log(&format!("telemetry: send deferred: {error}"));
                    ok = false;
                    break;
                }
                Err(error) => {
                    self.log(&format!("telemetry: send refused: {error}"));
                    if let Err(error) = self.queue.remove(index) {
                        self.log(&format!("telemetry: pending queue not persisted: {error}"));
                    }
                }
            }
        }
        if dropped > 0 {
            self.log(&format!(
                "telemetry: dropped {dropped} pending event(s) after consent changed"
            ));
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::event::MARKET_INSTALL_SIGNAL;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/host-telemetry");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn consent(telemetry_enabled: bool, suppress_ping: bool, market: bool) -> StudioConsent {
        StudioConsent {
            telemetry_enabled,
            ping_allowed: false,
            suppress_ping,
            market_install_report: market,
        }
    }

    fn options(
        dir: &std::path::Path,
        user: PathBuf,
        consent: StudioConsent,
        timing: Timing,
    ) -> Options {
        Options {
            consent,
            user_config: user,
            state_dir: dir.join("telemetry"),
            version: "dev".to_owned(),
            on_log: Arc::new(|_message: &str| {}),
            endpoint: None,
            timing,
        }
    }

    #[derive(Default)]
    struct MockSink {
        events: Mutex<Vec<TelemetryEvent>>,
        calls: AtomicUsize,
        fail: AtomicUsize,
        retryable: std::sync::atomic::AtomicBool,
    }

    impl MockSink {
        fn ok() -> Arc<MockSink> {
            Arc::new(MockSink::default())
        }

        fn failing(times: usize, retryable: bool) -> Arc<MockSink> {
            Arc::new(MockSink {
                events: Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
                fail: AtomicUsize::new(times),
                retryable: std::sync::atomic::AtomicBool::new(retryable),
            })
        }
    }

    impl Sink for MockSink {
        fn send<'a>(
            &'a self,
            event: &'a TelemetryEvent,
        ) -> Pin<
            Box<dyn Future<Output = Result<(), crate::telemetry::sink::SinkFailure>> + Send + 'a>,
        > {
            let event = event.clone();
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let remaining = self.fail.load(Ordering::SeqCst);
                if remaining > 0 {
                    self.fail.store(remaining - 1, Ordering::SeqCst);
                    return Err(if self.retryable.load(Ordering::SeqCst) {
                        crate::telemetry::sink::SinkFailure::retryable("mock retry")
                    } else {
                        crate::telemetry::sink::SinkFailure::permanent("mock refuse")
                    });
                }
                self.events.lock().unwrap().push(event);
                Ok(())
            })
        }
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn write_user(user: &std::path::Path, telemetry: bool, metrics: bool) {
        std::fs::write(
            user,
            format!("[desktop]\ntelemetry = {telemetry}\nmetrics = {metrics}\n"),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn a_launch_with_user_consent_sends_one_ping() {
        let dir = temp_dir("reporter-ping");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(
            wait_until(|| !sink.events.lock().unwrap().is_empty()).await,
            "the launch ping never reached the sink"
        );
        {
            let events = sink.events.lock().unwrap();
            assert_eq!(events.len(), 1);
            assert!(matches!(events[0], TelemetryEvent::Ping(_)));
        }
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn a_project_file_cannot_turn_the_ping_on() {
        // The merged answer started the reporter (telemetry_enabled), while the
        // strict per-ping read sees only the user file and refuses.
        let dir = temp_dir("reporter-project");
        let user = dir.join("config.toml");
        write_user(&user, false, true);
        let project = dir.join("reasonix.toml");
        std::fs::write(&project, "[desktop]\ntelemetry = true\n").unwrap();
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_millis(20),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            sink.events.lock().unwrap().is_empty(),
            "a workspace file enabled a ping the user's own file refused"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn opting_out_stops_the_next_ping() {
        let dir = temp_dir("reporter-optout");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user.clone(),
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_millis(40),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(wait_until(|| !sink.events.lock().unwrap().is_empty()).await);
        write_user(&user, false, true);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            sink.events.lock().unwrap().len(),
            1,
            "the ping came back after the user turned it off"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn a_corrupt_user_file_is_not_consent_per_ping() {
        let dir = temp_dir("reporter-corrupt");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user.clone(),
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_millis(40),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(wait_until(|| !sink.events.lock().unwrap().is_empty()).await);
        std::fs::write(&user, "[desktop\nbroken").unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            sink.events.lock().unwrap().len(),
            1,
            "a file that does not parse was treated as consent"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn an_opt_out_drops_the_pending_backlog() {
        let dir = temp_dir("reporter-backlog");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::failing(usize::MAX, true);
        let handle = spawn(
            options(
                &dir,
                user.clone(),
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    retry_initial: Duration::from_millis(20),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        let queue_path = dir
            .join("telemetry")
            .join(crate::telemetry::queue::PENDING_FILE);
        assert!(
            wait_until(|| std::fs::read_to_string(&queue_path).is_ok()).await,
            "the failed ping was not queued"
        );
        write_user(&user, false, true);
        assert!(
            wait_until(|| std::fs::read_to_string(&queue_path).unwrap_or_default() == "[]").await,
            "the backlog survived the opt-out"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_send_is_retried_from_the_durable_queue() {
        let dir = temp_dir("reporter-retry");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let failing = MockSink::failing(usize::MAX, true);
        let first = spawn(
            options(
                &dir,
                user.clone(),
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    retry_initial: Duration::from_millis(10),
                    ..Timing::production()
                },
            ),
            failing,
        )
        .expect("reporter");
        let queue_path = dir
            .join("telemetry")
            .join(crate::telemetry::queue::PENDING_FILE);
        assert!(wait_until(|| std::fs::read_to_string(&queue_path).is_ok()).await);
        first.shutdown().await;
        assert!(
            std::fs::read_to_string(&queue_path).unwrap_or_default() != "[]",
            "shutdown dropped the pending ping instead of keeping it"
        );

        let succeeding = MockSink::ok();
        let second = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    ..Timing::production()
                },
            ),
            succeeding.clone(),
        )
        .expect("reporter");
        assert!(
            wait_until(|| !succeeding.events.lock().unwrap().is_empty()).await,
            "the queued ping was not delivered on the next launch"
        );
        assert!(matches!(
            succeeding.events.lock().unwrap()[0],
            TelemetryEvent::Ping(_)
        ));
        second.shutdown().await;
    }

    #[tokio::test]
    async fn a_permanently_rejected_event_leaves_the_queue() {
        let dir = temp_dir("reporter-permanent");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::failing(1, false);
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    retry_initial: Duration::from_millis(20),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        let queue_path = dir
            .join("telemetry")
            .join(crate::telemetry::queue::PENDING_FILE);
        assert!(
            wait_until(|| std::fs::read_to_string(&queue_path).unwrap_or_default() == "[]").await,
            "a 4xx-refused event stayed in the queue"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            sink.calls.load(Ordering::SeqCst),
            1,
            "a permanent refusal was retried"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_flushes_one_deferred_ping() {
        let dir = temp_dir("reporter-flush");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::failing(1, true);
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    retry_initial: Duration::from_secs(3600),
                    shutdown_flush: Duration::from_secs(2),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            sink.calls.load(Ordering::SeqCst),
            1,
            "the first send should fail"
        );
        handle.shutdown().await;
        assert_eq!(
            sink.events.lock().unwrap().len(),
            1,
            "the shutdown flush did not deliver the deferred ping"
        );
    }

    #[tokio::test]
    async fn a_development_build_refuses_the_market_install_report() {
        let dir = temp_dir("reporter-market-dev");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, false),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(!handle.report_market_install("plugin"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            sink.events
                .lock()
                .unwrap()
                .iter()
                .all(|event| !matches!(event, TelemetryEvent::Metrics(_))),
            "a development build sent an install report"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn a_release_build_reports_the_market_install_as_the_workers_signal() {
        let dir = temp_dir("reporter-market-release");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, true),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(handle.report_market_install("plugin"));
        assert!(
            wait_until(|| {
                sink.events
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| matches!(event, TelemetryEvent::Metrics(_)))
            })
            .await,
            "the release install report never reached the sink"
        );
        {
            let events = sink.events.lock().unwrap();
            let metrics = events.iter().find_map(|event| match event {
                TelemetryEvent::Metrics(metrics) => Some(metrics),
                _ => None,
            });
            let metrics = metrics.expect("metrics event");
            assert_eq!(metrics.counters[0].signal, MARKET_INSTALL_SIGNAL);
        }
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn the_market_install_report_is_refused_when_metrics_are_off() {
        let dir = temp_dir("reporter-market-off");
        let user = dir.join("config.toml");
        write_user(&user, true, false);
        let sink = MockSink::ok();
        let handle = spawn(
            options(
                &dir,
                user,
                consent(true, false, true),
                Timing {
                    ping_every: Duration::from_secs(3600),
                    ..Timing::production()
                },
            ),
            sink.clone(),
        )
        .expect("reporter");
        assert!(handle.report_market_install("plugin"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !sink
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event, TelemetryEvent::Metrics(_))),
            "the install report was sent with metrics off"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn a_launch_with_consent_off_starts_no_reporter_and_drops_an_old_backlog() {
        let dir = temp_dir("reporter-off");
        let user = dir.join("config.toml");
        write_user(&user, true, true);
        let pending = dir
            .join("telemetry")
            .join(crate::telemetry::queue::PENDING_FILE);
        std::fs::create_dir_all(pending.parent().unwrap()).unwrap();
        std::fs::write(&pending, "[]").unwrap();
        assert!(
            start(options(
                &dir,
                user,
                consent(false, false, false),
                Timing::production()
            ))
            .is_none()
        );
        assert!(!pending.exists(), "the opt-out launch kept an old backlog");
    }
}
