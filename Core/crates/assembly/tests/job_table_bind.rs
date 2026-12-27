//! The job table at its final boundary: the launch takes one table, the runtime
//! it opens drives that same table, and the runtime a re-resolve builds drives it
//! too — so a background job started before a rebind is still on the list after
//! it. A host that publishes nothing leaves its runtimes with no table at all,
//! which is exactly what they answer with today.
//!
//! Go's authority is `boot.startSessionRuntime` (it takes `Options.Jobs` before
//! it would construct a manager), `serve/workspace.go`'s build (it hands the live
//! controller's `JobManager()` to the replacement) and
//! `control/session_lifecycle.go`'s `CloseHandingOffJobs` (the table outlives the
//! controller that started the jobs).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::{HostProviderSpec, runtime_spec};
use reasonix_assembly::jobs::publish_jobs;
use reasonix_serve::boot::{FlagOverrides, load_config_with_flags};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::JobTablePort;
use reasonix_session::turns::TurnController;

/// The row's start stamp, in the shape the tools' own fixtures use (unix ms).
const START: i64 = 1_700_000_000_000;

struct RealKit;

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
        RuntimeKit {
            sink: turn_emit_pipeline(broadcaster.clone(), false),
            broadcaster,
            approval: None,
        }
    }
}

/// The tests arm the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Hosts {
    home: PathBuf,
    cwd: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
}

fn scratch(name: &str) -> Hosts {
    let root =
        std::env::temp_dir().join(format!("reasonix-job-bind-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let hosts = Hosts {
        home: root.join("home"),
        cwd: root.join("cwd"),
        workspace: root.join("ws"),
        state: root.join("state"),
    };
    for dir in [&hosts.home, &hosts.cwd, &hosts.workspace, &hosts.state] {
        std::fs::create_dir_all(dir).expect("scratch");
    }
    // A profile that names no source: the pane opens on the placeholder, so the
    // table is the only thing this lane carries.
    std::fs::write(hosts.home.join("config.toml"), "").expect("config");
    hosts
}

fn profile(cwd: &Path) -> reasonix_serve::boot::Config {
    load_config_with_flags(cwd, &FlagOverrides::default()).expect("the profile loads")
}

fn hub_over(hosts: &Hosts, spec: reasonix_session::hub::RuntimeSpec) -> Arc<Hub> {
    Arc::new(Hub::with_options(
        HubPaths {
            state_root: hosts.state.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ))
}

fn open(hub: &Arc<Hub>, hosts: &Hosts, name: &str) -> Arc<TurnController> {
    let session_path = hosts.state.join(format!("{name}.jsonl"));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: hosts.workspace.to_string_lossy().into_owned(),
            session_path: session_path.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the pane opens");
    hub.turn_controller(RuntimeId(summary.id.clone()))
        .expect("the published runtime answers")
}

/// The workspace root every open of this launch resolves against.
fn root_of(hosts: &Hosts) -> String {
    hosts.workspace.to_string_lossy().into_owned()
}

#[tokio::test]
async fn the_runtime_the_launch_opens_drives_the_launch_table() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("launch");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };

    let jobs = JobTablePort::host_table();
    let mut spec = runtime_spec(&profile(&hosts.cwd), &root_of(&hosts));
    publish_jobs(&mut spec, &jobs);
    assert!(
        format!("{spec:?}").contains(r#"JobTablePort(Some("bound"))"#),
        "the published spec carries no table: {spec:?}"
    );

    let hub = hub_over(&hosts, spec);
    let ctrl = open(&hub, &hosts, "launch");
    let table = ctrl
        .job_table()
        .expect("the launched runtime drives the launch table");
    let published = jobs.get().expect("the published port answers");
    assert!(
        Arc::ptr_eq(&table, &published),
        "the runtime built a second table instead of adopting the launch's"
    );

    // The read is the same table's, not a copy taken at the open: a row filed
    // through the launch handle is a row the runtime lists.
    published
        .start("s1", "bash", "npm test", Default::default(), START)
        .expect("the row validates");
    assert_eq!(
        table.running_for_session("s1").len(),
        1,
        "the runtime's table missed the row the launch started"
    );
    assert!(
        table.peek_for_session("s1", "bash-1", 4).is_some(),
        "the panel read has no answer for the row its own table holds"
    );

    restore_home(previous);
}

#[tokio::test]
async fn a_replacement_runtime_adopts_the_rows_the_first_one_started() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("rebind");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };

    let jobs = JobTablePort::host_table();
    // The machine's own spec is the unbound one: only the resolver can bind a
    // runtime, which is the path a rebind takes after the launch.
    let spec = runtime_spec(&profile(&hosts.cwd), &root_of(&hosts));
    let hub = hub_over(&hosts, spec);
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        hosts.cwd.clone(),
        root_of(&hosts),
        None,
        None,
        jobs.clone(),
        Arc::new(reasonix_session::delegation::SubagentRunTable::default()),
    )));

    let before = open(&hub, &hosts, "first");
    let table = before
        .job_table()
        .expect("the resolver-published runtime drives the launch table");
    table
        .start("s1", "bash", "npm test", Default::default(), START)
        .expect("the row validates");

    let after = open(&hub, &hosts, "second");
    let adopted = after.job_table().expect("the replacement drives one too");
    assert!(
        Arc::ptr_eq(&table, &adopted),
        "the replacement opened on a fresh table and lost the running row"
    );
    assert_eq!(
        adopted.running_for_session("s1").len(),
        1,
        "the row started before the rebind is off the replacement's list"
    );

    restore_home(previous);
}

/// The unbound posture is unchanged: a spec nobody published carries no table,
/// so a runtime built from it answers with none rather than with an empty one.
#[tokio::test]
async fn an_unpublished_launch_still_has_no_table() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("unbound");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };

    let spec = runtime_spec(&profile(&hosts.cwd), &root_of(&hosts));
    assert!(
        format!("{spec:?}").contains("JobTablePort(None)"),
        "a spec nobody published carries a table: {spec:?}"
    );

    let hub = hub_over(&hosts, spec);
    let ctrl = open(&hub, &hosts, "unbound");
    assert!(
        ctrl.job_table().is_none(),
        "an unpublished runtime invented a table of its own"
    );

    restore_home(previous);
}

fn restore_home(previous: Option<std::ffi::OsString>) {
    match previous {
        Some(previous) => unsafe { std::env::set_var("REASONIX_RS_HOME", previous) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}
