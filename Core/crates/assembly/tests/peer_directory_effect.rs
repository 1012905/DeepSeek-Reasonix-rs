//! The peer directory at its final boundary: the composition root resolves the
//! machine's spool from the user's file, a runtime opened through the real hub
//! carries the two message cards bound to it, and a call on `send_peer_message`
//! lands as a file in the receiver's own spool. A user file that switches
//! messaging off withdraws the cards instead of refusing at call time. Nothing
//! here assigns the state by hand: the host, the spec and the registry all come
//! from the load, the publish, and the open.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_assembly::peers::{peers_host, publish_peers};
use reasonix_serve::boot::{FlagOverrides, load_config_with_flags, reasonix_config::RootEnv};
use reasonix_session::hub::{
    CallContext, Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::peers::spool::{Live, now_rfc3339, session_peer_key};
use reasonix_session::turns::TurnController;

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

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reasonix-peer-effect-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

fn profile(cwd: &Path) -> reasonix_serve::boot::Config {
    load_config_with_flags(cwd, &FlagOverrides::default()).expect("the profile loads")
}

/// One launch whose user file states `[peers]`, opened on a fresh transcript
/// under that home: what the runtime carries is what the host published.
fn open_host(home: &Path, cwd: &Path, workspace: &Path, peers_toml: &str) -> Arc<TurnController> {
    std::fs::create_dir_all(home).unwrap();
    std::fs::create_dir_all(cwd).unwrap();
    std::fs::create_dir_all(workspace).unwrap();
    std::fs::write(home.join("config.toml"), peers_toml).expect("the user file");
    unsafe { std::env::set_var("REASONIX_RS_HOME", home) };

    let config = profile(cwd);
    let root = workspace.to_string_lossy().into_owned();
    let mut spec = runtime_spec(&config, &root);
    publish_peers(&mut spec, &config, &RootEnv::process(), None);
    assert!(
        spec.peers.is_some(),
        "a resolved state root publishes a peer host"
    );

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: home.to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let session_path = home.join("sessions").join("peer-effect.jsonl");
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root,
            session_path: session_path.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    hub.turn_controller(RuntimeId(summary.id.clone()))
        .expect("the published runtime answers")
}

#[tokio::test]
async fn a_runtime_the_host_builds_sends_into_the_peers_own_spool() {
    let _home_root = HOME_ROOT.lock().await;
    let tmp = scratch("send");
    let home = tmp.join("home");
    let cwd = tmp.join("cwd");
    let workspace = tmp.join("ws");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    let ctrl = open_host(
        &home,
        &cwd,
        &workspace,
        "[peers]\nenabled = true\ndispatch = true\n",
    );
    let config = profile(&cwd);
    // The spool the runtime writes through is the one the host resolved: the same
    // folder, read back rather than rebuilt.
    let host = peers_host(&config, &RootEnv::process())
        .expect("the spool opens")
        .expect("the state root resolves");

    // Another session of this user is listening on it, filed under its own
    // transcript exactly as its host would file it.
    let receiver_path = workspace.join("other-session.jsonl");
    let receiver = session_peer_key(&receiver_path.to_string_lossy());
    let now = now_rfc3339();
    host.spool()
        .publish_live(&Live {
            session_id: receiver.clone(),
            instance: "receiver-instance".to_owned(),
            writer_id: String::new(),
            session_path: receiver_path.to_string_lossy().into_owned(),
            pid: 4242,
            hostname: String::new(),
            title: "other session".to_owned(),
            project: "ws".to_owned(),
            started_at: now.clone(),
            beat_at: now,
            inbound: "hold".to_owned(),
        })
        .expect("the receiver publishes");

    let registry = ctrl.agent().registry();
    let list = registry
        .get("list_peers")
        .expect("the host registered the listing card");
    let send = registry
        .get("send_peer_message")
        .expect("and the message card");

    let listed = list
        .execute(&CallContext::new(), &json!({}))
        .expect("the listing runs");
    assert!(
        listed.contains(&receiver) && listed.contains("other session"),
        "the model reads the peer the spool published: {listed}"
    );

    let receipt = send
        .execute(
            &CallContext::new(),
            &json!({"to": receiver, "text": "  the build is red  "}),
        )
        .expect("the send runs through the bound directory");
    assert!(
        receipt.contains("Delivered to \"other session\" as m-"),
        "the receipt states the peer and the id it landed under: {receipt}"
    );

    let (pending, rejected) = host.spool().pending(&receiver);
    assert_eq!(rejected.len(), 0, "nothing refused is left in the folder");
    assert_eq!(pending.len(), 1, "one message waits on the receiver");
    assert_eq!(pending[0].body, "the build is red", "the text is trimmed");
    assert!(
        receipt.contains(&pending[0].id),
        "the id the receipt gave is the file the receiver reads: {} vs {receipt}",
        pending[0].id
    );
    assert_eq!(
        pending[0].from.session_id,
        session_peer_key(
            &home
                .join("sessions")
                .join("peer-effect.jsonl")
                .to_string_lossy()
        ),
        "the sender is the address this session opened under"
    );

    // And the session published its own record into the folder it reads, so a peer
    // of it sees the same address the message carries.
    let (live, _) = host.spool().list_live(|_| true);
    assert!(
        live.iter()
            .any(|l| l.session_id == pending[0].from.session_id),
        "this session is on the spool it writes to: {live:?}"
    );

    restore_home(previous);
}

#[tokio::test]
async fn a_user_file_with_the_switch_off_leaves_the_peer_cards_out_of_the_block() {
    let _home_root = HOME_ROOT.lock().await;
    let tmp = scratch("disabled");
    let home = tmp.join("home");
    let cwd = tmp.join("cwd");
    let workspace = tmp.join("ws");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    let ctrl = open_host(
        &home,
        &cwd,
        &workspace,
        "[peers]\nenabled = false\ndispatch = true\n",
    );

    let registry = ctrl.agent().registry();
    assert!(
        registry.get("send_peer_message").is_none(),
        "a session the user switched off offers no message card"
    );
    assert!(
        registry.get("list_peers").is_none(),
        "and no listing card either"
    );
    // The spool is still resolved: the switch can be taken up between turns
    // without rebuilding the runtime, which is what Go's standby is for.
    assert!(
        peers_host(&profile(&cwd), &RootEnv::process())
            .expect("the spool opens")
            .expect("the state root resolves")
            .standby(),
        "a disabled switch keeps the spool on standby"
    );

    restore_home(previous);
}

fn restore_home(previous: Option<std::ffi::OsString>) {
    match previous {
        Some(previous) => unsafe { std::env::set_var("REASONIX_RS_HOME", previous) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}
