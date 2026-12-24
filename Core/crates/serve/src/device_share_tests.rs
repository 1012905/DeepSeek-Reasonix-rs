//! The `/share` machine's behaviour: the door across open, reopen, close and
//! shutdown; each verb's typed refusal; the address predicates; the note written
//! across a restart; and one effect test that reaches a real listener through a
//! paired device.

use std::net::{IpAddr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use serde_json::Value;

use reasonix_config::RootEnv;

use crate::device::DeviceRegistry;
use crate::device_share::{
    AddressKind, CloudRemoteStatus, DeviceShare, OpenBody, PersistedShareState, PortBody,
    RememberBody, RevokeBody, ShareAddress, ShareError, ShareHandler, ShareHooks, load_share_state,
    rank_addresses, remove_share_state, save_share_state,
};

/// The hub a paired device is served by. A share must put its gate in front of
/// exactly this, never answer in place of it.
fn hub() -> Router {
    Router::new().route("/marker", get(|| async { "hub-marker" }))
}

fn addresses(list: &[(&str, AddressKind)]) -> Arc<dyn Fn() -> Vec<ShareAddress> + Send + Sync> {
    let list: Vec<ShareAddress> = list
        .iter()
        .map(|(ip, kind)| ShareAddress {
            interface: "test0".to_owned(),
            ip: (*ip).to_owned(),
            kind: *kind,
        })
        .collect();
    Arc::new(move || list.clone())
}

/// A share whose only bindable address is loopback, so no test needs a NIC.
fn new_share(hooks: ShareHooks) -> (Arc<DeviceRegistry>, DeviceShare) {
    let registry = Arc::new(DeviceRegistry::new());
    let share = DeviceShare::new(Arc::clone(&registry), None, "test-box".to_owned(), hooks);
    (registry, share)
}

fn loopback_hooks() -> ShareHooks {
    ShareHooks {
        addresses: addresses(&[("127.0.0.1", AddressKind::Lan)]),
        ..ShareHooks::default()
    }
}

/// Hooks over one fixed address list, remembering or not as asked.
fn hooks_for(ip: &str, remember: bool) -> ShareHooks {
    ShareHooks {
        addresses: addresses(&[(ip, AddressKind::Lan)]),
        remember: Arc::new(move || remember),
        ..ShareHooks::default()
    }
}

async fn reason(response: axum::response::Response) -> (StatusCode, String, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read refusal body");
    let body: Value = serde_json::from_slice(&bytes).expect("a refusal is JSON");
    (
        status,
        body["code"].as_str().unwrap_or_default().to_owned(),
        body["params"].clone(),
    )
}

/// One GET to a real listener, answered without an HTTP client dependency. The
/// I/O is async on purpose: a blocking read on a current-thread runtime starves
/// the very task whose answer this waits for.
async fn get_raw(authority: &str, path: &str, cookie: Option<&str>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(authority)
        .await
        .expect("connect the share listener");
    let request = cookie.map_or_else(
        || format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"),
        |value| {
            format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nCookie: {value}\r\nConnection: close\r\n\r\n")
        },
    );
    let read = async {
        stream.write_all(request.as_bytes()).await.expect("write");
        stream.flush().await.expect("flush");
        let mut text = String::new();
        stream.read_to_string(&mut text).await.expect("read");
        text
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .expect("the listener answers")
}

/// Pairs one device through the share's own minted code and names it.
fn pair(registry: &DeviceRegistry, link: &str) -> (String, String) {
    let code = link
        .rsplit("#pair=")
        .next()
        .expect("the code rides the fragment");
    let (credential, view) = registry
        .redeem(code, "a phone")
        .expect("the minted code pairs");
    (credential, view.id)
}

// --- the door's own state ---------------------------------------------------

#[tokio::test]
async fn an_unattached_share_refuses_to_open() {
    let (_registry, share) = new_share(loopback_hooks());
    let error = share
        .open("127.0.0.1")
        .await
        .expect_err("nothing was attached to serve");
    assert!(matches!(error, ShareError::Unattached));
    // Go's handler folds this into the listen identity, and the state stays shut.
    let (status, code, _) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(code, "share.listen_failed");
    let state = share.status();
    assert!(!state.open);
    assert!(state.origin.is_empty());
}

#[tokio::test]
async fn opening_lists_the_address_and_reports_the_bound_origin() {
    let (_registry, share) = new_share(loopback_hooks());
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    let state = share.open("127.0.0.1").await.expect("open the door");
    assert!(state.open);
    assert!(
        state.origin.starts_with("http://127.0.0.1:"),
        "the origin carries the port that was picked: {}",
        state.origin
    );
    assert_eq!(
        state
            .addresses
            .iter()
            .map(|a| a.ip.as_str())
            .collect::<Vec<_>>(),
        vec!["127.0.0.1"]
    );
    // Port 0 is unset, so the wire omits it entirely, as Go's `,omitempty` does.
    assert_eq!(
        serde_json::to_value(&state).unwrap()["port"],
        Value::Null,
        "a system-picked port is not a configured one"
    );
    let closed = share.close().await;
    assert!(!closed.open);
    assert!(closed.origin.is_empty());
}

#[tokio::test]
async fn an_unlisted_address_is_refused_before_anything_is_bound() {
    let (_registry, share) = new_share(loopback_hooks());
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    let error = share
        .open("203.0.113.9")
        .await
        .expect_err("the share never offered that address");
    let (status, code, params) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "share.address_rejected");
    assert_eq!(params["ip"], "203.0.113.9");
    assert!(
        !share.status().open,
        "a refused address leaves the door shut"
    );
}

#[tokio::test]
async fn a_port_another_process_holds_answers_the_in_use_arm() {
    let held = TcpListener::bind("127.0.0.1:0").expect("hold a port");
    let port = held.local_addr().unwrap().port() as i64;
    let (_registry, share) = new_share(loopback_hooks());
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    share.restore_port(port);
    let error = match share.open("127.0.0.1").await {
        Ok(_) => panic!("the bind should have lost the race for the port"),
        Err(error) => error,
    };
    let (status, code, params) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, "share.port_in_use");
    assert_eq!(params["ip"], "127.0.0.1");
    assert_eq!(params["port"], port, "Go reports the configured port back");
    assert!(!share.status().open);
    drop(held);
}

#[tokio::test]
async fn reopening_without_an_address_falls_back_to_the_first_offered() {
    let hooks = ShareHooks {
        // Production injects the ranked list, and Go's `Reopen` takes
        // `addresses()[0]` without a second ranking pass, so the head is what an
        // empty address means here.
        addresses: addresses(&[
            ("127.0.0.1", AddressKind::Lan),
            ("240.0.0.1", AddressKind::Virtual),
        ]),
        ..ShareHooks::default()
    };
    let (_registry, share) = new_share(hooks);
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    let state = share.reopen("").await.expect("fall back and open");
    assert!(state.open);
    assert!(state.origin.starts_with("http://127.0.0.1:"));
}

#[tokio::test]
async fn reopening_forgets_phones_unless_the_install_remembers() {
    for remember in [false, true] {
        let (registry, share) = new_share(hooks_for("127.0.0.1", remember));
        let handler: Arc<ShareHandler> = Arc::new(hub);
        share.attach(handler);
        share.open("127.0.0.1").await.expect("open");
        let (link, _) = share.pairing_link().expect("mint a code");
        let (_credential, id) = pair(&registry, &link);
        assert_eq!(share.status().devices.len(), 1);
        share.open("127.0.0.1").await.expect("reopen");
        let surviving: Vec<String> = share
            .status()
            .devices
            .iter()
            .map(|device| device.id.clone())
            .collect();
        assert_eq!(
            surviving,
            if remember { vec![id] } else { Vec::new() },
            "remember={remember} decides whose phone outlives the door, and which one"
        );
        share.close().await;
        assert!(
            share.status().devices.is_empty(),
            "closing unpairs everything"
        );
    }
}

#[tokio::test]
async fn shutdown_keeps_phones_only_for_an_install_that_remembers() {
    for remember in [false, true] {
        let (registry, share) = new_share(hooks_for("127.0.0.1", remember));
        let handler: Arc<ShareHandler> = Arc::new(hub);
        share.attach(handler);
        share.open("127.0.0.1").await.expect("open");
        let (link, _) = share.pairing_link().expect("mint a code");
        let (_credential, _) = pair(&registry, &link);
        share.shutdown().await;
        assert!(!share.status().open, "the listener is stopped either way");
        assert_eq!(
            share.status().devices.len(),
            usize::from(remember),
            "remember={remember} decides whether the next process adopts the phone"
        );
    }
}

// --- the effect at the real boundary ---------------------------------------

#[tokio::test]
async fn a_paired_device_reaches_the_hub_and_a_stranger_does_not() {
    let (registry, share) = new_share(loopback_hooks());
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    let state = share.open("127.0.0.1").await.expect("open");
    let authority = state.origin.trim_start_matches("http://");

    // A stranger gets the gate's answer, never the hub's body: the door is the
    // device boundary and not a second router.
    let stranger = get_raw(authority, "/marker", None).await;
    assert!(
        stranger.contains(" 401") && stranger.contains("device.unauthorized"),
        "unpaired reach is refused by the gate: {stranger}"
    );
    assert!(
        !stranger.contains("hub-marker"),
        "the hub must not answer before the gate does"
    );

    let (link, _) = share.pairing_link().expect("mint a code");
    let (credential, id) = pair(&registry, &link);
    let paired = get_raw(
        authority,
        "/marker",
        Some(&format!("reasonix_device={credential}")),
    )
    .await;
    assert!(
        paired.contains(" 200") && paired.contains("hub-marker"),
        "a paired device is served the hub through the door: {paired}"
    );
    assert_eq!(share.status().devices[0].id, id);

    // Revoking unpairs at once, which is all `/share/revoke` is.
    assert!(share.revoke(&id));
    assert!(!share.revoke(&id), "an absent id is not a second revoke");
    assert!(share.status().devices.is_empty());
    let after = get_raw(
        authority,
        "/marker",
        Some(&format!("reasonix_device={credential}")),
    )
    .await;
    assert!(
        after.contains(" 401"),
        "a revoked credential stops reaching the hub: {after}"
    );
}

// --- each verb's typed answer ----------------------------------------------

#[tokio::test]
async fn every_failure_arm_carries_its_own_code() {
    let cases = [
        (
            ShareError::Address {
                ip: "8.8.8.8".to_owned(),
            },
            StatusCode::BAD_REQUEST,
            "share.address_rejected",
        ),
        (ShareError::Closed, StatusCode::CONFLICT, "share.closed"),
        (
            ShareError::Unattached,
            StatusCode::INTERNAL_SERVER_ERROR,
            "share.listen_failed",
        ),
        (
            ShareError::PortInUse {
                ip: "127.0.0.1".to_owned(),
                port: 41234,
            },
            StatusCode::CONFLICT,
            "share.port_in_use",
        ),
        (
            ShareError::Listen {
                ip: "127.0.0.1".to_owned(),
                message: "permission denied".to_owned(),
            },
            StatusCode::INTERNAL_SERVER_ERROR,
            "share.listen_failed",
        ),
        (
            ShareError::PortOutOfRange {
                lo: 1024,
                hi: 65535,
            },
            StatusCode::BAD_REQUEST,
            "share.port_out_of_range",
        ),
    ];
    for (error, want_status, want_code) in cases {
        let (status, code, _) = reason(error.to_response()).await;
        assert_eq!(status, want_status, "{want_code} carries the wrong status");
        assert_eq!(
            code, want_code,
            "the code is the identity, not the sentence"
        );
    }
}

#[tokio::test]
async fn the_absent_capabilities_refuse_instead_of_answering_empty() {
    // No QR encoder is admitted, so an offer says so rather than sending a link
    // the shell would draw as an empty box.
    let (status, code, _) = reason(DeviceShare::offer_refusal()).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(code, "share.offer_unported");
    // No relay is wired, so the cloud arms refuse too.
    let (status, code, _) = reason(DeviceShare::cloud_unavailable()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(code, "share.cloud_unavailable");
    let (status, code, params) = reason(DeviceShare::unknown_device("dev-9")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(code, "share.device_unknown");
    assert_eq!(params["id"], "dev-9");
}

#[tokio::test]
async fn an_empty_field_is_a_missing_field_and_not_an_unknown_device() {
    let empty_ip = crate::device_share::gate_ip(OpenBody { ip: String::new() })
        .expect_err("an empty ip is refused");
    let (status, code, params) = reason(empty_ip).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "request.missing_field");
    assert_eq!(params["field"], "ip");

    // Go's `Port *int`: an absent port is the missing field, an explicit zero is
    // the request to go back to a system-picked port.
    let absent = crate::device_share::gate_port(PortBody { port: None })
        .expect_err("an absent port is refused");
    let (status, code, params) = reason(absent).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "request.missing_field");
    assert_eq!(params["field"], "port");
    assert_eq!(
        crate::device_share::gate_port(PortBody { port: Some(0) }).expect("zero is a value"),
        0
    );

    let absent = crate::device_share::gate_remember(RememberBody { remember: None })
        .expect_err("an absent switch is refused");
    let (status, code, params) = reason(absent).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "request.missing_field");
    assert_eq!(params["field"], "remember");
    assert!(
        !crate::device_share::gate_remember(RememberBody {
            remember: Some(false)
        })
        .expect("off is a value")
    );

    let empty_id = crate::device_share::gate_id(RevokeBody { id: String::new() })
        .expect_err("an empty id is refused");
    let (status, code, params) = reason(empty_id).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "request.missing_field");
    assert_eq!(params["field"], "id");
    assert_eq!(
        crate::device_share::gate_id(RevokeBody {
            id: "dev-1".to_owned()
        })
        .expect("a named device is a value"),
        "dev-1"
    );
}

// --- the port range, owned by the config crate ------------------------------

#[test]
fn the_share_port_range_is_the_configs_and_not_a_second_copy() {
    assert!(
        crate::device_share::valid_share_port(0),
        "unset means a free port"
    );
    assert!(crate::device_share::valid_share_port(1024));
    assert!(crate::device_share::valid_share_port(65535));
    assert!(!crate::device_share::valid_share_port(1023));
    assert!(!crate::device_share::valid_share_port(65536));
    assert!(!crate::device_share::valid_share_port(-1));
}

#[test]
fn an_out_of_range_saved_port_reads_as_unset() {
    let (_registry, share) = new_share(ShareHooks::default());
    share.restore_port(80);
    assert_eq!(share.port(), 0, "Go's RestorePort zeroes an invalid port");
    share.restore_port(41234);
    assert_eq!(share.port(), 41234);
}

#[tokio::test]
async fn a_port_the_renderer_cannot_write_is_refused_and_not_applied() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("config.toml");
    std::fs::write(&path, "[serve]\nshare_port = 0\n").expect("write a config");
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let (_registry, share) = new_share(ShareHooks::default());

    let error = share
        .set_port(80, &path, &binding)
        .expect_err("a privileged port is not the share's range");
    let (status, code, params) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(code, "share.port_out_of_range");
    assert_eq!(params["min"], 1024);
    assert_eq!(params["max"], 65535);
    assert_eq!(share.port(), 0, "a refused port changes nothing in memory");
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("share_port = 80"),
        "nothing reaches the file either"
    );

    // The range guard is config's and works; the store is the missing half, so
    // an accepted port would be a success that the next process never sees.
    let error = share
        .set_port(41234, &path, &binding)
        .expect_err("[serve] has no rendering half");
    let (status, code, params) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(code, "share.not_persisted");
    assert_eq!(params["key"], "serve.share_port");
    assert_eq!(
        share.port(),
        0,
        "Go applies the port only once the save held"
    );
    // Zero is the state the file already reads as, so clearing needs no write.
    share
        .set_port(0, &path, &binding)
        .expect("nothing to store");
    assert_eq!(share.port(), 0);
}

#[tokio::test]
async fn a_switch_the_renderer_cannot_write_forgets_nothing() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("config.toml");
    std::fs::write(&path, "[serve]\nremember_paired_devices = true\n").expect("write a config");
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let state_path = home.path().join("state").join("share-state.json");
    save_share_state(
        &state_path,
        &PersistedShareState {
            open: true,
            address: "192.168.1.20".to_owned(),
        },
    )
    .expect("record an open share");

    let (registry, share) = new_share(hooks_for("127.0.0.1", true));
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    share.open("127.0.0.1").await.expect("open");
    let (link, _) = share.pairing_link().expect("mint a code");
    let (credential, _) = pair(&registry, &link);
    assert_eq!(share.status().devices.len(), 1);

    let error = share
        .set_remember(false, &path, &binding, Some(&state_path))
        .expect_err("the stored value outlives a write that cannot be rendered");
    let (status, code, params) = reason(error.to_response()).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(code, "share.not_persisted");
    assert_eq!(params["key"], "serve.remember_paired_devices");
    // Go returns before the revoke block when the save fails, so a refused write
    // leaves the phone paired, the note in place, and the config as it was.
    assert!(
        state_path.exists(),
        "nothing is forgotten while the write failed"
    );
    assert_eq!(share.status().devices.len(), 1, "the switch did not go off");
    let still = get_raw(
        share.status().origin.trim_start_matches("http://"),
        "/marker",
        Some(&format!("reasonix_device={credential}")),
    )
    .await;
    assert!(
        still.contains(" 200"),
        "the door still serves the phone: {still}"
    );
    assert!(
        reasonix_config::Config::load_for_edit(&path)
            .serve
            .remember_paired_devices,
        "the file still says what it said"
    );
    share.close().await;
}

// --- the note across a restart ---------------------------------------------

#[test]
fn a_missing_or_unreadable_note_reads_as_closed() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("state").join("share-state.json");
    assert_eq!(
        load_share_state(&path),
        PersistedShareState::default(),
        "the shipping default is a shut door"
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"not json").unwrap();
    assert_eq!(load_share_state(&path), PersistedShareState::default());
    std::fs::write(&path, b"").unwrap();
    assert_eq!(load_share_state(&path), PersistedShareState::default());
    // Removing a note that is not there is success, as Go's `!os.IsNotExist`.
    remove_share_state(&path).expect("remove");
    remove_share_state(&path).expect("removing twice is still success");
}

#[test]
fn the_note_round_trips_the_address_a_phone_scanned_against() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("state").join("share-state.json");
    let state = PersistedShareState {
        open: true,
        address: "192.168.1.20".to_owned(),
    };
    save_share_state(&path, &state).expect("write the note");
    assert_eq!(load_share_state(&path), state);
    // An empty address is omitted, matching Go's `,omitempty`.
    save_share_state(&path, &PersistedShareState::default()).expect("rewrite");
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["open"], false);
    assert_eq!(raw.get("address"), None, "a shut door names no address");
}

#[tokio::test]
async fn a_wired_note_records_only_a_listener_that_bound() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("state").join("share-state.json");
    let handler: Arc<ShareHandler> = Arc::new(hub);

    let (_registry, share) = new_share(hooks_for("240.0.0.1", true));
    share.attach(Arc::clone(&handler));
    share.restore_state(&path, true);
    // A bind that failed must not be remembered: the next process would try it.
    let _ = share.open("240.0.0.1").await;
    assert!(!path.exists(), "a failed bind records no note");

    let (registry, share) = new_share(hooks_for("127.0.0.1", true));
    share.attach(handler);
    share.restore_state(&path, true);
    let state = share.open("127.0.0.1").await.expect("bind loopback");
    assert!(state.open);
    assert_eq!(
        load_share_state(&path),
        PersistedShareState {
            open: true,
            address: "127.0.0.1".to_owned(),
        },
        "the address that bound is the one remembered"
    );
    let (link, _) = share.pairing_link().expect("mint a code");
    drop(pair(&registry, &link));
    share.close().await;
    assert_eq!(
        load_share_state(&path),
        PersistedShareState::default(),
        "closing records a shut door, so the next process does not reopen it"
    );
}

#[tokio::test]
async fn restoring_an_absent_note_leaves_the_door_shut() {
    let home = crate::test_support::tempdir();
    let path = home.path().join("state").join("share-state.json");
    let (_registry, share) = new_share(hooks_for("127.0.0.1", true));
    let restored = share.restore_state(&path, true);
    assert!(!restored.open);
    assert!(
        !share.status().open,
        "nothing is listening on a fresh install"
    );
    // An install that does not remember never reads the note at all.
    let (_registry, forgetful) = new_share(hooks_for("127.0.0.1", false));
    assert_eq!(
        forgetful.restore_state(&path, false),
        PersistedShareState::default()
    );
}

// --- the address predicates -------------------------------------------------

#[test]
fn a_credential_may_ride_only_a_link_that_stays_off_the_internet() {
    for off in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.5.4",
        "192.168.0.7",
        "100.64.0.1",
        "100.127.255.254",
        "::1",
        "fd00::1",
        "::ffff:192.168.1.5",
    ] {
        let ip: IpAddr = off.parse().unwrap();
        assert!(
            crate::device_share::off_internet(ip),
            "{off} stays off the public internet"
        );
    }
    for on in [
        "8.8.8.8",
        "203.0.113.9",
        "100.63.255.1",
        "100.128.0.1",
        "172.32.0.1",
        "2001:4860:4860::8888",
        "fe80::1",
    ] {
        let ip: IpAddr = on.parse().unwrap();
        assert!(
            !crate::device_share::off_internet(ip),
            "{on} is reachable off this network"
        );
    }
}

#[test]
fn the_panel_lists_a_lan_adapter_before_a_tunnel_before_anything_virtual() {
    let ranked = rank_addresses(
        [
            ("172.28.0.1", AddressKind::Virtual),
            ("10.0.0.5", AddressKind::Lan),
            ("100.64.0.9", AddressKind::Tailnet),
            ("192.168.1.30", AddressKind::Lan),
            ("172.29.0.1", AddressKind::Virtual),
        ]
        .iter()
        .map(|(ip, kind)| ShareAddress {
            interface: "test0".to_owned(),
            ip: (*ip).to_owned(),
            kind: *kind,
        })
        .collect(),
    )
    .iter()
    .map(|a| a.kind)
    .collect::<Vec<_>>();
    assert_eq!(
        ranked,
        vec![
            AddressKind::Lan,
            AddressKind::Lan,
            AddressKind::Tailnet,
            AddressKind::Virtual,
            AddressKind::Virtual,
        ],
        "the first entry is the default, and same-rank adapters keep report order"
    );
}

#[test]
fn the_status_wire_names_every_field_the_shell_reads() {
    let hooks = ShareHooks {
        addresses: addresses(&[("192.168.1.20", AddressKind::Lan)]),
        cloud_status: Some(Arc::new(|| CloudRemoteStatus {
            device_id: "studio-1".to_owned(),
            name: "Desk".to_owned(),
            online: true,
            error: String::new(),
            reason: String::new(),
        })),
        cloud_devices: Some(Arc::new(|| vec![serde_json::json!({"deviceId": "p1"})])),
        ..ShareHooks::default()
    };
    let (_registry, share) = new_share(hooks);
    let raw = serde_json::to_value(share.status()).expect("status is serializable");
    for key in [
        "open",
        "addresses",
        "devices",
        "cloudDevices",
        "cloudRemote",
    ] {
        assert!(
            raw.get(key).is_some(),
            "{key} is missing from the panel's read"
        );
    }
    assert_eq!(raw["cloudRemote"]["deviceId"], "studio-1");
    assert_eq!(raw["cloudRemote"]["online"], true);
    assert_eq!(raw["cloudDevices"][0]["deviceId"], "p1");
    assert_eq!(
        raw["addresses"][0]["kind"], "lan",
        "the kind is the lowercase word the shell switches on"
    );
    assert_eq!(
        raw["addresses"][0]["interface"], "test0",
        "the panel shows which adapter an address belongs to"
    );
    assert_eq!(
        raw.get("offerExpires"),
        None,
        "no minted code means no expiry on the wire"
    );
    assert!(raw.get("origin").is_none(), "a shut door names no origin");
}

#[tokio::test]
async fn an_issued_offer_puts_its_expiry_on_the_status_read() {
    let (registry, share) = new_share(loopback_hooks());
    let handler: Arc<ShareHandler> = Arc::new(hub);
    share.attach(handler);
    share.open("127.0.0.1").await.expect("open");
    let (link, expires) = share.pairing_link().expect("mint a code");
    assert!(link.contains("#pair="), "the code rides the fragment");
    assert!(expires > SystemTime::now() - Duration::from_secs(60));
    let raw = serde_json::to_value(share.status()).unwrap();
    assert!(
        raw.get("offerExpires").is_some(),
        "a displayed code is timed for the shell"
    );
    // Withdrawing it takes the expiry off the read, so the panel stops counting
    // a code nobody can use.
    registry.withdraw();
    assert!(
        serde_json::to_value(share.status())
            .unwrap()
            .get("offerExpires")
            .is_none(),
        "a withdrawn code is not an offer the panel should time"
    );
}
