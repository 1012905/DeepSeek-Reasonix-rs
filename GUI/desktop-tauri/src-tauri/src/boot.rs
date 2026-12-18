// The launch: spawn the kernel, read its handshake, grant its origin the
// shell's verbs, and only then open the window on it. The credential cookie is
// set before the first navigation — a page that loads without it opens on a
// refusal — and the window may only ever be that origin.
use crate::client::KernelClient;
use crate::credential;
use crate::logs::Logs;
use crate::branding;
use crate::{bridge, commands, graphics, host, hostexit, instance, layout, prefs, theme};
use std::path::PathBuf;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};
use tauri::ipc::CapabilityBuilder;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

pub const MAIN: &str = "main";
const DEFAULT_SIZE: LogicalSize<f64> = LogicalSize {
    width: 1440.0,
    height: 900.0,
};
const MIN_SIZE: LogicalSize<f64> = LogicalSize {
    width: 760.0,
    height: 480.0,
};
const DRAIN: Duration = Duration::from_secs(3);
/// How long the exit watcher waits for the quit act to land before reading
/// the host's death as an early one.
const QUIT_BEAT: Duration = Duration::from_secs(1);
/// How often the launch is asked whether it has a window to be closed with.
const WATCH_BEAT: Duration = Duration::from_secs(1);
const DETAIL_LIMIT: usize = 1800;

/// The lease on the kernel: its stdin, held open for as long as the shell runs.
#[derive(Default)]
pub struct Lease {
    stdin: Mutex<Option<ChildStdin>>,
    ended: Arc<(Mutex<bool>, Condvar)>,
    quitting: AtomicBool,
    relaunch: AtomicBool,
    /// Whether the kernel has spoken. Before that the window is not the
    /// kernel's, so closing it does not end the launch (host.md §7.5).
    pub handshaken: AtomicBool,
    /// This launch is a rejected second instance: it found a holder and asked
    /// to leave. Its exit must not be held back by the pre-handshake guard.
    pub already_running: AtomicBool,
}

impl Lease {
    /// Closing this end is what tells the kernel to drain; without it a session
    /// file is left being written by a process nobody holds open.
    pub fn release(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        drop(self.stdin.lock().ok().and_then(|mut stdin| stdin.take()));
        let (lock, ended) = &*self.ended;
        if let Ok(guard) = lock.lock() {
            let _ = ended.wait_timeout_while(guard, DRAIN, |done| !*done);
        }
    }
}

/// Whether closing the last window ends the launch. Before the handshake the
/// window is not the kernel's, so the launch decides for itself.
pub fn quits_on_window_close(handshaken: bool) -> bool {
    handshaken
}

/// Whether an exit request must be held back. The pre-handshake guard keeps a
/// launch alive when its only window closes before the kernel has spoken; an
/// explicit leave — a rejected second instance, or an exit that carries a code
/// — is never held back (B-01).
pub fn should_prevent_exit(handshaken: bool, code: Option<i32>, already_running: bool) -> bool {
    code.is_none() && !handshaken && !already_running
}

/// Whether a launch that has ended must be closed: nothing is left on screen
/// to close it with, and a rejected second instance already asked to leave.
pub fn ends_without_window(ended: bool, has_window: bool, already_running: bool) -> bool {
    ended && !has_window && !already_running
}

/// Marks the launch as ended however its thread ended, a panic included.
struct Ended(Arc<AtomicBool>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The kernel's page is the only window, so closing it ends the launch and
/// the lease is what lets the kernel drain (host.md §7.5).
pub fn window_closed(app: &AppHandle, label: &str) -> bool {
    if label != MAIN {
        return false;
    }
    quits_on_window_close(app.state::<Lease>().handshaken.load(Ordering::SeqCst))
}

/// Whether a close request for this window ends the launch. The shell owns the
/// request, so the window going away is not what the exit waits on.
pub fn window_close_requested(app: &AppHandle, label: &str) -> bool {
    window_closed(app, label)
}

pub fn start(app: AppHandle) {
    let ended = Arc::new(AtomicBool::new(false));
    let launch_ended = ended.clone();
    let launched = app.clone();
    std::thread::spawn(move || {
        let _ended = Ended(launch_ended);
        run(&launched);
    });
    std::thread::spawn(move || watch_for_a_window(app, ended));
}

/// A launch that ends without a window leaves nothing on screen to close the
/// shell with, and there is no tray to fall back on.
fn watch_for_a_window(app: AppHandle, ended: Arc<AtomicBool>) {
    loop {
        std::thread::sleep(WATCH_BEAT);
        let has_window = app.get_webview_window(MAIN).is_some();
        if has_window {
            return;
        }
        let lease = app.state::<Lease>();
        if ends_without_window(
            ended.load(Ordering::SeqCst),
            has_window,
            lease.already_running.load(Ordering::SeqCst),
        ) {
            app.exit(1);
            return;
        }
    }
}

/// Brings the window back from wherever it went; show alone does nothing for
/// a window that is merely buried.
pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn run(app: &AppHandle) {
    let mut layout = match layout::resolve(app) {
        Ok(layout) => layout,
        Err(err) => return fail(app, None, &format!("locating the shell's files: {err}")),
    };
    // The profile and the lock that guards it are scoped by the kernel's
    // identity: two homes are two Studios and must share neither.
    let identity = instance::identity(&layout.host);
    layout.logs = instance::profile_for(&layout.logs, &identity);
    layout.config = instance::profile_for(&layout.config, &identity);
    let held = match instance::acquire(&layout.config) {
        Ok(held) => {
            instance::install(held);
            None
        }
        Err(held) => Some(held),
    };
    if let Some(held) = held {
        // Another launch owns this profile: it raises its own window, and
        // this one leaves without spawning a kernel of its own. Mark the leave
        // explicit first so the pre-handshake exit guard cannot hold this
        // second instance open (B-01). This launch acquired no lock and opened
        // no log, so there is no lease to drain.
        //
        // The second instance shows no modal: a blocking dialog would park it
        // on an unrelated message box until the person dismissed it. The only
        // feedback is the holder's own window being raised (the `show` act),
        // and this launch exits on a single code.
        app.state::<Lease>()
            .already_running
            .store(true, Ordering::SeqCst);
        instance::ask_to_show(held.port);
        app.exit(0);
        return;
    }
    let shown = app.clone();
    instance::serve(move || show_main(&shown));
    let logs = Arc::new(Logs::open(layout.logs.clone()));
    app.manage(logs.clone());
    logs.line(branding::DISPLAY_NAME);
    logs.line(&format!(
        "shell: start version={} dev={} platform={} instance={} pid={}",
        app.package_info().version,
        tauri::is_dev(),
        bridge::platform(),
        if identity.is_empty() {
            "(unknown)"
        } else {
            &identity
        },
        std::process::id()
    ));
    if !layout.host.exists() {
        let hint = if tauri::is_dev() {
            " — build it with `pnpm host`"
        } else {
            ""
        };
        return fail(
            app,
            Some(&logs),
            &format!(
                "the kernel host is missing at {}{hint}",
                layout.host.display()
            ),
        );
    }
    let started_at = SystemTime::now();
    let running = match launch(app, &layout, &logs) {
        Ok(running) => running,
        // The code is what a caller branches on, so it is what the dialog says;
        // a Chinese reader first sees the same fact in their own words.
        Err(err) => return fail(app, Some(&logs), &start_detail(&err, chinese())),
    };
    let host::Running {
        child,
        stdin,
        stdout,
        handshake,
    } = running;
    logs.line(&format!("host: handshake from {}", handshake.origin));
    let lease = app.state::<Lease>();
    lease.handshaken.store(true, Ordering::SeqCst);
    if let Ok(mut held) = lease.stdin.lock() {
        *held = Some(stdin);
    }
    watch(
        app.clone(),
        child,
        lease.ended.clone(),
        logs.clone(),
        Death {
            config: layout.config.clone(),
            logs: layout.logs.clone(),
            started_at,
        },
    );
    let acts = app.clone();
    host::read_acts(stdout, move |act| perform(&acts, &act));
    let refusal = app.clone();
    let refused = logs.clone();
    let refused_token = handshake.token.clone();
    app.manage(commands::Shell {
        client: KernelClient::new(handshake.origin.clone(), handshake.token.clone()).on_refusal(
            move || {
                let Some(window) = refusal.get_webview_window(MAIN) else {
                    return;
                };
                credential::restore(&window, &refused_token, &|line| refused.line(line));
            },
        ),
        logs_dir: layout.logs.clone(),
        prefs_file: prefs::file(&layout.config),
        painted: Mutex::new(None),
    });
    if let Err(err) = open_window(app, &handshake, &layout) {
        return fail(app, Some(&logs), &format!("opening the window: {err}"));
    }
    credential::watch(app.clone(), handshake.token.clone(), logs.clone());
    announce_host_exit(app, &logs, &layout);
}

/// What a death after the handshake is recorded against.
struct Death {
    config: PathBuf,
    logs: PathBuf,
    started_at: SystemTime,
}

/// The death the person has not been told about yet is told once.
fn announce_host_exit(app: &AppHandle, logs: &Logs, layout: &layout::Layout) {
    let Some(marker) = hostexit::pending(&layout.config) else {
        return;
    };
    let notice = hostexit::notice(chinese(), &marker, &layout.logs);
    app.dialog()
        .message(notice.detail)
        .title(notice.message)
        .buttons(tauri_plugin_dialog::MessageDialogButtons::OkCustom(
            notice.ok,
        ))
        .kind(MessageDialogKind::Warning)
        .blocking_show();
    hostexit::clear(&layout.config);
    logs.line(&format!(
        "host exit notice: code={:?} signal={:?}",
        marker.code, marker.signal
    ));
}

fn launch(
    app: &AppHandle,
    layout: &layout::Layout,
    logs: &Arc<Logs>,
) -> Result<host::Running, host::StartError> {
    let path = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let mut args = vec![
        "-page".into(),
        path(&layout.page),
        "-crash-dir".into(),
        path(&layout.logs.join("crash")),
    ];
    // Which build this is belongs to the shell: inside the bundle the kernel's
    // own executable names the host binary, not the application around it.
    if !tauri::is_dev()
        && let Ok(exe) = std::env::current_exe()
    {
        args.extend([
            "-studio-version".into(),
            app.package_info().version.to_string(),
            "-studio-app".into(),
            path(&exe),
            "-studio-app-pid".into(),
            std::process::id().to_string(),
        ]);
    }
    let sink = logs.clone();
    let launch = host::Launch {
        binary: &layout.host,
        args,
        system_language: sys_locale::get_locale(),
        timeout: handshake_timeout(),
        stderr: Arc::new(move |bytes| sink.host(bytes)),
    };
    logs.line(&format!("host: starting {}", layout.host.display()));
    host::start(&launch, |err| {
        logs.line(&format!("host: {err}; retrying once"))
    })
}

fn watch(
    app: AppHandle,
    mut child: Child,
    ended: Arc<(Mutex<bool>, Condvar)>,
    logs: Arc<Logs>,
    death: Death,
) {
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|status| status.code());
        let (lock, cv) = &*ended;
        if let Ok(mut done) = lock.lock() {
            *done = true;
        }
        cv.notify_all();
        if app.state::<Lease>().quitting.load(Ordering::SeqCst) {
            return;
        }
        logs.line(&format!("host: exited code={code:?}"));
        // The quit act races this thread, landing a beat after the child
        // dies. Past the beat, any host exit without an orderly quit closes
        // the shell instead of stranding the window on a dead origin.
        std::thread::sleep(QUIT_BEAT);
        if app.state::<Lease>().quitting.load(Ordering::SeqCst) {
            return;
        }
        // A death the shell did not ask for leaves a marker for the next
        // launch, and the crash file's last words go to the shell log now.
        let marker = hostexit::record(&death.config, &death.logs, code, None, death.started_at);
        let crash = if marker.crash_file.is_empty() {
            "(none)".to_string()
        } else {
            marker.crash_file.clone()
        };
        logs.line(&format!("host: died code={code:?} crash={crash}"));
        if !marker.crash_file.is_empty() {
            let tail =
                hostexit::tail_of(&hostexit::crash_dir(&death.logs).join(&marker.crash_file));
            if !tail.is_empty() {
                logs.line(&format!(
                    "host: last output of {}:\n{tail}",
                    marker.crash_file
                ));
            }
        }
        app.exit(1);
    });
}

/// The acts the kernel asks of the application, because only this process can
/// do them. relaunch and quit are a handover and arrive in that order, so the
/// restart is armed before the end rather than by coincidence.
fn perform(app: &AppHandle, act: &str) {
    if let Some(logs) = app.try_state::<Arc<Logs>>() {
        logs.line(&format!("kernel act: {act}"));
    }
    let lease = app.state::<Lease>();
    match act {
        "show" => show_main(app),
        "relaunch" => lease.relaunch.store(true, Ordering::SeqCst),
        "quit" if lease.relaunch.load(Ordering::SeqCst) => {
            lease.quitting.store(true, Ordering::SeqCst);
            app.request_restart();
        }
        "quit" => {
            lease.quitting.store(true, Ordering::SeqCst);
            app.exit(0);
        }
        _ => {}
    }
}

fn grant(app: &AppHandle, origin: &str) -> tauri::Result<()> {
    app.add_capability(kernel_page_capability(origin))
}

// The kernel-page capability. Bound to the main webview alone: tauri
// OR-matches a capability's window labels against webview labels, so a
// window arm would carry every guest view added to this window, and a
// frame inside one that lands on the kernel origin would reach the shell's
// verbs and its events.
fn kernel_page_capability(origin: &str) -> CapabilityBuilder {
    let mut capability = CapabilityBuilder::new("kernel-page")
        .remote(format!("{origin}/*"))
        .local(false)
        .webview(MAIN)
        .permission("core:event:default");
    for name in commands::NAMES {
        capability = capability.permission(format!("allow-{}", name.replace('_', "-")));
    }
    capability
}

// host.md freezes REASONIX_STUDIO_HANDSHAKE_TIMEOUT_MS as the desktop
// override; a mangled value keeps the default instead of guessing, and the
// range stays inside what a scanner-held binary needs versus an abandoned
// launch.
fn handshake_timeout_from(raw: Option<&str>) -> Duration {
    let ms = raw
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(host::HANDSHAKE_TIMEOUT.as_millis() as u64);
    Duration::from_millis(ms.clamp(1_000, 600_000))
}

fn handshake_timeout() -> Duration {
    handshake_timeout_from(
        std::env::var("REASONIX_STUDIO_HANDSHAKE_TIMEOUT_MS")
            .ok()
            .as_deref(),
    )
}

// A window larger than the display it opens on puts its own title bar off
// screen, and a frameless one takes the only way to move it along with it.
fn fitted(app: &AppHandle) -> LogicalSize<f64> {
    let Ok(Some(monitor)) = app.primary_monitor() else {
        return DEFAULT_SIZE;
    };
    let area = monitor
        .work_area()
        .size
        .to_logical::<f64>(monitor.scale_factor());
    LogicalSize {
        width: DEFAULT_SIZE.width.min(area.width).max(MIN_SIZE.width),
        height: DEFAULT_SIZE.height.min(area.height).max(MIN_SIZE.height),
    }
}

fn open_window(
    app: &AppHandle,
    handshake: &host::Handshake,
    layout: &layout::Layout,
) -> tauri::Result<()> {
    let origin = handshake.origin.as_str();
    let saved = prefs::load(&prefs::file(&layout.config));
    let source = theme::source(&saved, None);
    let title_bar = cfg!(any(windows, target_os = "macos"));
    let script = bridge::script(&bridge::Facts {
        origin,
        platform: bridge::platform(),
        title_bar,
        saved: &saved,
    });
    let expected = origin.to_string();
    let size = fitted(app);
    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(
        app,
        MAIN,
        WebviewUrl::External("about:blank".parse().expect("about:blank parses")),
    )
    .title(branding::DISPLAY_NAME)
    .inner_size(size.width, size.height)
    .min_inner_size(MIN_SIZE.width, MIN_SIZE.height)
    .center()
    .visible(false)
    .theme(theme::theme(source))
    .background_color(theme::ground(source, true))
    .initialization_script(script)
    .on_navigation(move |url| {
        url.as_str() == "about:blank" || url.origin().ascii_serialization() == expected
    })
    .on_new_window(|_, _| NewWindowResponse::Deny)
    .disable_drag_drop_handler();
    // A page that cleared the credential's cookie leaves the gate refusing
    // every request; the shell puts it back once the page has loaded.
    {
        let token = handshake.token.clone();
        let logs = Arc::clone(app.state::<Arc<Logs>>().inner());
        builder = builder.on_page_load(move |window, payload| {
            if payload.event() != tauri::webview::PageLoadEvent::Finished {
                return;
            }
            credential::restore(&window, &token, &|line| logs.line(line));
        });
    }
    #[cfg(windows)]
    {
        builder = builder.decorations(false);
    }
    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(11.0, 20.0));
    }
    // Only Windows can apply the choice; elsewhere the launch keeps its GPU and
    // says so, rather than reporting an override it never made.
    let off = graphics::disable_gpu(&saved);
    #[cfg(windows)]
    if off {
        builder = builder.additional_browser_args("--disable-gpu");
    }
    app.manage(graphics::GraphicsState {
        launched_off: off && cfg!(windows),
    });
    grant(app, origin)?;
    let window = builder.build()?;
    // The cookie is armed before the first load: a page that opens on a
    // refusal has nothing to show.
    window.set_cookie(credential::cookie(&handshake.token))?;
    window.navigate(
        format!("{origin}/")
            .parse()
            .expect("a loopback origin parses"),
    )?;
    commands::apply_theme(&window, &app.state::<commands::Shell>());
    window.show()?;
    let _ = window.set_focus();
    crate::shortcut::init(app);
    crate::browser::start(
        app.clone(),
        app.state::<commands::Shell>().client.clone(),
        origin.to_string(),
        layout.config.join("browser"),
    );
    #[cfg(windows)]
    crate::dropwin::install(app, &window);
    Ok(())
}

fn chinese() -> bool {
    sys_locale::get_locale().is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"))
}

/// The first line a Chinese reader sees when a launch produced no kernel. One
/// per variant, keyed on the variant — never on the English text. An English
/// reader gets nothing extra: the kernel's own sentence below already leads.
fn start_line(err: &host::StartError) -> String {
    match err {
        host::StartError::Spawn(_) => "内核进程没能启动。".to_string(),
        host::StartError::Exited(Some(code)) => format!("内核在发来握手前退出（代码 {code}）。"),
        host::StartError::Exited(None) => "内核在发来握手前就结束了。".to_string(),
        host::StartError::Timeout => "内核仍在运行，但迟迟没有发来握手。".to_string(),
        host::StartError::Overflow => "内核发来的握手超出了长度上限。".to_string(),
        host::StartError::Malformed(_) => "内核发来的握手无法识别。".to_string(),
    }
}

/// Why the launch failed, in the order a reader needs it: a localised line
/// first, then the kernel's own sentence and frozen code kept verbatim — the
/// detail is what a bug report carries, not what a person acts on.
fn start_detail(err: &host::StartError, is_chinese: bool) -> String {
    let raw = format!("{} ({})", err, err.code());
    if is_chinese {
        format!("{}\n{}", start_line(err), raw)
    } else {
        raw
    }
}

fn fail(app: &AppHandle, logs: Option<&Logs>, why: &str) {
    let words = logs.map(Logs::host_tail).unwrap_or_default();
    if let Some(logs) = logs {
        logs.line(&format!("startup failed: {why}"));
    }
    let mut detail = if words.is_empty() {
        why.to_string()
    } else {
        format!("{why}\n\n{words}")
    };
    if detail.len() > DETAIL_LIMIT {
        let cut = (0..=DETAIL_LIMIT)
            .rev()
            .find(|&i| detail.is_char_boundary(i))
            .unwrap_or(0);
        detail.truncate(cut);
        detail.push('…');
    }
    let title = if chinese() {
        format!("{} 无法启动", branding::DISPLAY_NAME)
    } else {
        format!("{} could not start", branding::DISPLAY_NAME)
    };
    app.dialog()
        .message(detail)
        .title(title)
        .kind(MessageDialogKind::Error)
        .blocking_show();
    app.exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capability_names_only_the_main_webview() {
        use tauri::ipc::RuntimeCapability;
        let tauri::utils::acl::capability::CapabilityFile::Capability(cap) =
            kernel_page_capability("http://127.0.0.1:9/").build()
        else {
            panic!("the kernel page grants through a single capability");
        };
        assert!(
            cap.windows.is_empty(),
            "a window match carries every guest webview on the main window: tauri OR-matches the webview label against the window label"
        );
        assert_eq!(cap.webviews, vec![MAIN.to_string()]);
        assert!(!cap.local);
    }

    #[test]
    fn a_launch_failure_leads_a_chinese_reader_in_chinese() {
        for err in [
            host::StartError::Spawn("os error 5".into()),
            host::StartError::Exited(Some(1)),
            host::StartError::Exited(None),
            host::StartError::Timeout,
            host::StartError::Overflow,
            host::StartError::Malformed("not JSON".into()),
        ] {
            let zh = start_detail(&err, true);
            let first = zh.lines().next().unwrap_or_default();
            assert!(
                first.chars().next().is_some_and(|c| !c.is_ascii()),
                "{}: the reader's first line is the localised one, not the English sentence",
                err.code()
            );
            // The kernel's own words and frozen code stay for the bug report.
            assert!(
                zh.contains(&err.to_string()) && zh.contains(err.code()),
                "{}: the verbatim detail survives under the localised line",
                err.code()
            );
            let en = start_detail(&err, false);
            assert_eq!(
                en,
                format!("{} ({})", err, err.code()),
                "an English reader sees the sentence once, not doubled"
            );
        }
    }

    #[test]
    fn the_handshake_timeout_override_is_bounded() {
        assert_eq!(
            handshake_timeout_from(None),
            host::HANDSHAKE_TIMEOUT,
            "no override keeps the frozen default"
        );
        assert_eq!(
            handshake_timeout_from(Some("  junk  ")),
            host::HANDSHAKE_TIMEOUT,
            "a mangled override keeps the default"
        );
        assert_eq!(handshake_timeout_from(Some("250")), Duration::from_secs(1));
        assert_eq!(
            handshake_timeout_from(Some("999999999999")),
            Duration::from_secs(600)
        );
        assert_eq!(
            handshake_timeout_from(Some("120000")),
            Duration::from_secs(120)
        );
    }

    #[test]
    fn a_released_lease_waits_only_as_long_as_the_drain() {
        let lease = Lease::default();
        let began = std::time::Instant::now();
        {
            let (lock, cv) = &*lease.ended;
            *lock.lock().expect("lock") = true;
            cv.notify_all();
        }
        lease.release();
        assert!(began.elapsed() < DRAIN);
        assert!(lease.quitting.load(Ordering::SeqCst));
    }

    #[test]
    fn the_window_ends_the_launch_only_after_the_handshake() {
        assert!(!quits_on_window_close(false));
        assert!(quits_on_window_close(true));
    }

    #[test]
    fn a_rejected_second_instance_is_never_held_back_by_the_guard() {
        // Pre-handshake, a plain last-window close is held back...
        assert!(should_prevent_exit(false, None, false));
        // ...but an explicit second-instance leave, or any exit carrying a code,
        // proceeds deterministically (B-01).
        assert!(!should_prevent_exit(false, None, true));
        assert!(!should_prevent_exit(false, Some(0), false));
        assert!(!should_prevent_exit(true, None, false));
    }

    #[test]
    fn a_launch_that_ends_without_a_window_is_closed() {
        assert!(ends_without_window(true, false, false));
        assert!(
            !ends_without_window(true, true, false),
            "a window is the shell's own way out"
        );
        assert!(
            !ends_without_window(true, false, true),
            "a rejected second instance already asked to leave"
        );
        assert!(
            !ends_without_window(false, false, false),
            "a launch still running may still open its window"
        );
    }

    #[test]
    fn releasing_the_lease_ends_the_childs_stdin() {
        let dir = crate::scratch("lease-drain");
        let out = dir.join("read.txt");
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "boot::tests::the_lease_child_reads_to_its_end",
                "--nocapture",
            ])
            .env("REASONIX_LEASE_CHILD", out.to_string_lossy().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("child");
        let stdin = child.stdin.take().expect("stdin is piped");
        let lease = Lease::default();
        {
            let (lock, cv) = &*lease.ended;
            *lock.lock().expect("lock") = true;
            cv.notify_all();
        }
        *lease.stdin.lock().expect("lock") = Some(stdin);
        lease.release();
        assert!(child.wait().expect("wait").success());
        assert_eq!(std::fs::read_to_string(&out).expect("read"), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The child of the test above: it reads its stdin to the end, so it only
    /// finishes when the lease closes that end.
    #[test]
    fn the_lease_child_reads_to_its_end() {
        let Ok(out) = std::env::var("REASONIX_LEASE_CHILD") else {
            return;
        };
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).expect("reads");
        std::fs::write(out, buf).expect("writes");
    }
}
