//! The web-access pane's live probe against the production router (Go
//! `probeSearxng`, `web_access_settings.go:51-66`): the grant decides who may
//! dial, the saved address is the only address it can reach, and the instance's
//! own answer is the verdict.

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{
    METHOD_NOT_ALLOWED, WEB_ACCESS_BAD_SEARXNG_URL, WEB_ACCESS_EDITING_DISABLED,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create probe test temp dir")
}

/// A profile whose roots are the temp dir, so the probe reads the file the
/// test seeded instead of the developer's real user config.
fn binding(home: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    app: Router,
    _scratch: TempDir,
}

/// `searxng_url` is the saved address the probe dials; the empty seed leaves
/// the pane at its default, which is also an address that never validated.
fn surface(name: &str, searxng_url: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    let seed = if searxng_url.is_empty() {
        String::new()
    } else {
        format!("[tools]\nsearxng_url = \"{searxng_url}\"\n")
    };
    std::fs::write(&config, seed).expect("seed the config");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: scratch.path().join("state"),
        })),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config),
            grants,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        _scratch: scratch,
    }
}

/// One canned responder: it answers every connection with the same bytes and
/// closes, which is all the probe's one dial needs.
fn canned_instance(status_line: &str, content_type: &str, body: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral instance");
    let addr = listener
        .local_addr()
        .expect("the bound address")
        .to_string();
    let answer = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(_) => break,
            };
            // Consume the request before answering: dropping the socket with
            // unread inbound bytes RSTs the connection and the client loses
            // the answer that was already buffered.
            let mut raw = [0u8; 4096];
            let mut request = Vec::new();
            loop {
                match stream.read(&mut raw) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        request.extend_from_slice(&raw[..n]);
                        if request.windows(4).any(|at| at == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let _ = stream.write_all(answer.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    format!("http://{addr}")
}

async fn call(app: &Router, method: Method, path: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn a_probe_without_the_provider_edit_grant_is_refused() {
    let host = surface("probe-ungranted", "http://127.0.0.1:1", HostGrants::NONE);
    let (status, body) = call(&host.app, Method::POST, "/web-access-settings/probe").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], WEB_ACCESS_EDITING_DISABLED, "{body}");
}

#[tokio::test]
async fn a_saved_address_that_never_validated_is_refused_not_probed() {
    let host = surface(
        "probe-bad-address",
        "not-a-url",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, body) = call(&host.app, Method::POST, "/web-access-settings/probe").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], WEB_ACCESS_BAD_SEARXNG_URL, "{body}");
}

#[tokio::test]
async fn an_answering_instance_probes_ok_even_without_hits() {
    let base = canned_instance("200 OK", "application/json", r#"{"results":[]}"#);
    let host = surface("probe-ok", &base, HostGrants::NONE.allow_provider_edit());
    let (status, body) = call(&host.app, Method::POST, "/web-access-settings/probe").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert!(
        body.get("code").is_none() && body.get("status").is_none(),
        "an answering instance carries no failure words: {body}"
    );
}

#[tokio::test]
async fn a_probe_reports_the_instance_status_by_its_code() {
    let base = canned_instance("403 Forbidden", "text/html", "");
    let host = surface("probe-403", &base, HostGrants::NONE.allow_provider_edit());
    let (status, body) = call(&host.app, Method::POST, "/web-access-settings/probe").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false, "{body}");
    assert_eq!(body["code"], "search.searxng_json_disabled", "{body}");
    assert_eq!(body["status"], 403, "{body}");
}

#[tokio::test]
async fn a_probe_is_a_post_route() {
    let host = surface(
        "probe-method",
        "http://127.0.0.1:1",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, body) = call(&host.app, Method::GET, "/web-access-settings/probe").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");
    assert_eq!(body["code"], METHOD_NOT_ALLOWED, "{body}");
}
