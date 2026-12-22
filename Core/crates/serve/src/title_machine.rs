//! The background title filler (Go serve `titlefill.go`, plus the hub's
//! generator selection in `hub_title.go:121-143`).
//!
//! A cold title cache cost one model round-trip per session, serialized inside
//! `GET /tree`: 29 sessions with 17 misses took 11.7s before the list could
//! render. A title is decoration on a navigation list, so no request waits for
//! one — the preview stands in and the generated title lands in the cache for
//! the next read. Nothing here composes a chat request or touches the
//! cache-stable prefix: the machine builds its own two-message plain-chat call
//! and its usage rides the title source.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_contract::pricing::RateCard;
use reasonix_provider::port::Provider;
use reasonix_session::title::TitleCache;

use crate::sink::Sink;
use crate::sink::costquote::QuoteContext;
use crate::title_generate::{TitleFailure, try_generate_title};
use crate::title_provider::{TitleProvider, title_provider};

/// Go `titleFillWorkers`: enough to cover a burst of list misses, few enough
/// that naming a sidebar cannot crowd the machine's real work.
const TITLE_FILL_WORKERS: usize = 4;

/// Go `titleFillTimeout`. A field rather than a constant, which is what Go's
/// `var` buys: a test waits on a slow model without paying 30 seconds for it.
const TITLE_FILL_TIMEOUT: Duration = Duration::from_secs(30);

/// One queued generation (Go `titleJob`).
#[derive(Debug, Clone)]
struct TitleJob {
    dir: PathBuf,
    name: String,
    source: String,
    modified_nanos: i64,
}

/// Go `titleFiller`: the queue, the in-flight count, and the two memos that
/// make a burst of identical misses cost one call.
#[derive(Default)]
struct Filler {
    pending: HashSet<String>,
    /// The first message most recently asked for per session; a result for any
    /// other is stale and is not stored over a newer one.
    latest: HashMap<String, String>,
    queue: VecDeque<TitleJob>,
    active: usize,
}

/// The frontend's title machine: one lazily built provider, one filler, and
/// the write-back the filler does. Lazy because a boot with no configured
/// model must still serve every other route: the first need resolves the
/// model, and a failure leaves the machine without a provider rather than
/// failing the launch.
pub struct TitleMachine {
    /// Where the config the model reference is read from lives, and the root
    /// binding that read belongs to (Go `config.Load()` inside the frontend).
    config: Option<(PathBuf, reasonix_config::RootEnv)>,
    provider: Mutex<Option<Arc<TitleProvider>>>,
    filler: Arc<Mutex<Filler>>,
    sink: Arc<dyn Sink>,
    quote: Arc<QuoteContext>,
    budget: Duration,
    on_tree_changed: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl TitleMachine {
    /// The production machine: it resolves its model from the config the
    /// router's own binding reads, and publishes a stored title on the same
    /// fan-out a tree write uses.
    pub fn new(
        config_path: PathBuf,
        binding: reasonix_config::RootEnv,
        on_tree_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            config: Some((config_path, binding)),
            provider: Mutex::new(None),
            filler: Arc::new(Mutex::new(Filler::default())),
            sink: Arc::new(crate::sink::Discard),
            quote: Arc::new(QuoteContext::default()),
            budget: TITLE_FILL_TIMEOUT,
            on_tree_changed,
        }
    }

    /// A machine over a stated model, for the tests that exercise the filler
    /// and the refusal family without a configured provider, and for the
    /// budget a test waits on rather than the 30 seconds Go waits.
    pub fn with_client(
        client: Arc<dyn Provider>,
        label: impl Into<String>,
        card: Option<RateCard>,
        sink: Arc<dyn Sink>,
        budget: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            config: None,
            provider: Mutex::new(Some(Arc::new(TitleProvider {
                client,
                card,
                label: label.into(),
            }))),
            filler: Arc::new(Mutex::new(Filler::default())),
            sink,
            quote: Arc::new(QuoteContext::default()),
            budget,
            on_tree_changed: None,
        })
    }

    /// The generation budget Go's route and filler share (`titleFillTimeout`).
    pub(crate) fn budget(&self) -> Duration {
        self.budget
    }

    /// One synchronous naming call for a route (Go `autoNameSession` past the
    /// generator), on the machine's own usage surface.
    pub(crate) async fn generate(
        &self,
        provider: &TitleProvider,
        source: &str,
        budget: Duration,
    ) -> Result<String, TitleFailure> {
        try_generate_title(provider, self.sink.as_ref(), &self.quote, source, budget).await
    }

    /// The provider to title with, building it on first need (Go
    /// `initTitleProvider` behind the hub's fallback generator). Go keeps a
    /// generator that failed (`hub_title.go:139` caches only a provider it has,
    /// so the next ask loads the config again); the same rule holds here, which
    /// is what lets a model configured while the window is open take effect.
    pub(crate) fn provider(&self) -> Option<Arc<TitleProvider>> {
        let built = self
            .provider
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        if built.is_some() {
            return built;
        }
        let resolved = self.config.as_ref().and_then(|(path, binding)| {
            // A plain read carries no credentials: `configured` judges the key
            // the root's resolver holds, so the resolution pass has to run
            // before the reference means anything.
            let mut config = reasonix_config::Config::load_for_edit(path);
            reasonix_config::resolve_root_provider_credentials(binding, &mut config);
            title_provider(&config)
        })?;
        let held = Arc::new(resolved);
        *self.provider.lock().unwrap_or_else(|err| err.into_inner()) = Some(held.clone());
        Some(held)
    }

    /// Go `scheduleTitle`: queue one generation, deduplicated by session and
    /// first message, so a burst of list requests cannot stack N copies of one
    /// call while a changed first message is a new request and is never taken
    /// for the old one.
    pub fn schedule(
        self: &Arc<Self>,
        dir: PathBuf,
        name: impl Into<String>,
        source: impl Into<String>,
        modified_nanos: i64,
    ) {
        let name = name.into();
        let source = source.into();
        if source.is_empty() || self.provider().is_none() {
            return;
        }
        let key = format!("{name}\0{source}");
        let spawn = {
            let mut filler = self.filler.lock().unwrap_or_else(|err| err.into_inner());
            filler.latest.insert(name.clone(), source.clone());
            if filler.pending.contains(&key) {
                false
            } else {
                filler.pending.insert(key);
                filler.queue.push_back(TitleJob {
                    dir,
                    name,
                    source,
                    modified_nanos,
                });
                if filler.active < TITLE_FILL_WORKERS {
                    filler.active += 1;
                    true
                } else {
                    false
                }
            }
        };
        if spawn {
            let machine = Arc::clone(self);
            tokio::spawn(async move { machine.drain().await });
        }
    }

    /// Go `wanted`: is `source` still the message to title for `name`.
    fn wanted(filler: &Mutex<Filler>, name: &str, source: &str) -> bool {
        filler
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .latest
            .get(name)
            .is_some_and(|latest| latest == source)
    }

    /// Go `drainTitles`: work the queue until it is empty, then retire the
    /// worker. A generated title is stored only if it is still wanted, and a
    /// stored title publishes the tree notice the sidebar streams from.
    async fn drain(self: Arc<Self>) {
        loop {
            let Some(job) = self.next_job() else { return };
            let title = match self.provider() {
                Some(provider) => try_generate_title(
                    &provider,
                    self.sink.as_ref(),
                    &self.quote,
                    &job.source,
                    self.budget,
                )
                .await
                .unwrap_or_default(),
                None => String::new(),
            };
            if !title.is_empty()
                && self.store(&job, &title).await
                && let Some(observer) = &self.on_tree_changed
            {
                observer();
            }
            self.retire(&job);
        }
    }

    fn next_job(&self) -> Option<TitleJob> {
        let mut filler = self.filler.lock().unwrap_or_else(|err| err.into_inner());
        let job = filler.queue.pop_front();
        if job.is_none() {
            filler.active = filler.active.saturating_sub(1);
        }
        job
    }

    /// The sidecar write is blocking file I/O under the cache lock, so it does
    /// not run on an async worker. The latest-wins question rides in as a
    /// callback because Go asks it *inside* that lock: a title superseded
    /// while the model was thinking must not land between the question and the
    /// write, and answering it before the call would be a race, not a rule.
    async fn store(&self, job: &TitleJob, title: &str) -> bool {
        let cache = TitleCache::new(job.dir.clone());
        let name = job.name.clone();
        let source = job.source.clone();
        let title = title.to_owned();
        let modified_nanos = job.modified_nanos;
        let filler = self.filler.clone();
        let asked = name.clone();
        let kept = source.clone();
        tokio::task::spawn_blocking(move || {
            cache.put_generated(&name, &title, &source, modified_nanos, &|| {
                TitleMachine::wanted(&filler, &asked, &kept)
            })
        })
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()))
    }

    fn retire(&self, job: &TitleJob) {
        let mut filler = self.filler.lock().unwrap_or_else(|err| err.into_inner());
        filler
            .pending
            .remove(&format!("{}\0{}", job.name, job.source));
        if filler
            .latest
            .get(&job.name)
            .is_some_and(|latest| *latest == job.source)
        {
            filler.latest.remove(&job.name);
        }
    }
}
