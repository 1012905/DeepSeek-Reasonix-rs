//! Who a request reached the kernel from (Go `reach.go` + `host_routes.go`).
//! Two authorities, decided by declared tables: the window's own, and a paired
//! device's, which holds what a networked client holds and no more.

use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::refuse::{DEVICE_HOST_ONLY, Reason, refuse_response};

/// The paired device a request arrived through (Go `deviceReach`). Only the
/// device gate inserts it, so nothing a socket client sends can claim it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceReach {
    /// The pairing's id; empty for an unpaired device loading the shell.
    pub id: String,
    /// The number the host listed it under when the request arrived.
    pub ordinal: i64,
}

/// Go `withDeviceReach`.
pub fn mark_device_reach(request: &mut Request, id: impl Into<String>, ordinal: i64) {
    request.extensions_mut().insert(DeviceReach {
        id: id.into(),
        ordinal,
    });
}

/// Go `DeviceOf`.
pub fn device_of(request: &Request) -> Option<&DeviceReach> {
    request.extensions().get::<DeviceReach>()
}

/// Go `hostReach`: the authority of the machine behind the window, rather
/// than a device paired with it.
pub fn host_reach(request: &Request) -> bool {
    device_of(request).is_none()
}

/// One method/path pair of a declared route table (Go `hostRoute`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutePattern {
    pub method: &'static str,
    pub path: &'static str,
}

/// Go `hostOnlyRoutes` (host_routes.go:16-44): routes that send data off this
/// machine, destroy it, or act for the account the window is signed in as. Go's
/// table is 27 pairs and this one is 29. `POST /network` is added because the
/// save sets the host, port and password every provider request dials through,
/// so a device that points that traffic at a machine of its own choosing is one
/// step from the account's keys. The read stays on the kernel mux — its
/// projection masks the credential, so a device drawing the pane learns nothing
/// the window does not already show. `GET /backups/file` is added because Go
/// gates that arm inside its handler (`hostOnlyBackupFile`) instead of the
/// table, and this kernel keeps one table for every device gate.
pub const HOST_ONLY_ROUTES: &[RoutePattern] = &[
    RoutePattern {
        method: "GET",
        path: "/git/push",
    },
    RoutePattern {
        method: "POST",
        path: "/git/push",
    },
    RoutePattern {
        method: "POST",
        path: "/changes/discard",
    },
    RoutePattern {
        method: "GET",
        path: "/feedback/board/me",
    },
    RoutePattern {
        method: "POST",
        path: "/feedback/board/join",
    },
    RoutePattern {
        method: "POST",
        path: "/feedback/board/leave",
    },
    RoutePattern {
        method: "POST",
        path: "/plugins/install",
    },
    RoutePattern {
        method: "POST",
        path: "/plugins/enabled",
    },
    RoutePattern {
        method: "DELETE",
        path: "/plugins/{name}",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/install",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/trust",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/enabled",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/load",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/follow",
    },
    RoutePattern {
        method: "POST",
        path: "/mcp/upgrade",
    },
    RoutePattern {
        method: "POST",
        path: "/hooks",
    },
    RoutePattern {
        method: "POST",
        path: "/market/install",
    },
    RoutePattern {
        method: "POST",
        path: "/market/mine/install",
    },
    RoutePattern {
        method: "POST",
        path: "/workspace-trust",
    },
    RoutePattern {
        method: "POST",
        path: "/network",
    },
    RoutePattern {
        method: "GET",
        path: "/terminals/shells",
    },
    RoutePattern {
        method: "GET",
        path: "/terminals",
    },
    RoutePattern {
        method: "POST",
        path: "/terminals",
    },
    RoutePattern {
        method: "DELETE",
        path: "/terminals/{id}",
    },
    RoutePattern {
        method: "POST",
        path: "/terminals/{id}/restart",
    },
    RoutePattern {
        method: "POST",
        path: "/terminals/{id}/resize",
    },
    RoutePattern {
        method: "POST",
        path: "/terminals/{id}/input",
    },
    RoutePattern {
        method: "GET",
        path: "/terminals/{id}/stream",
    },
    RoutePattern {
        method: "GET",
        path: "/backups/file",
    },
];

/// Go `hostMux` (hub.go:556-580 and the eight families registered there):
/// what acts on the machine behind the window, or dials onward from it.
pub const WINDOW_ROUTES: &[RoutePattern] = &[
    RoutePattern {
        method: "GET",
        path: "/host/capabilities",
    },
    RoutePattern {
        method: "POST",
        path: "/host/pick-folder",
    },
    RoutePattern {
        method: "GET",
        path: "/host/workspaces/locate",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes/candidates",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes/wsl",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes/{host}/tree",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes/{host}/dirs",
    },
    RoutePattern {
        method: "GET",
        path: "/remotes/{host}/probe",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/workspaces",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/workspaces/remove",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/place",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/sessions/archive",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/sessions/pin",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/sessions/remove",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/{host}/sessions/viewed",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/remove",
    },
    RoutePattern {
        method: "POST",
        path: "/remotes/open",
    },
    RoutePattern {
        method: "GET",
        path: "/tray/running",
    },
    RoutePattern {
        method: "GET",
        path: "/tray/state",
    },
    RoutePattern {
        method: "GET",
        path: "/tray/prefs",
    },
    RoutePattern {
        method: "PUT",
        path: "/tray/prefs",
    },
    RoutePattern {
        method: "GET",
        path: "/notifications",
    },
    RoutePattern {
        method: "PUT",
        path: "/notifications",
    },
    RoutePattern {
        method: "POST",
        path: "/notifications/feedback-reply",
    },
    RoutePattern {
        method: "GET",
        path: "/browser-host/stream",
    },
    RoutePattern {
        method: "POST",
        path: "/browser-host/frames",
    },
    RoutePattern {
        method: "GET",
        path: "/studio/versions",
    },
    RoutePattern {
        method: "GET",
        path: "/studio/versions/{version}/notes",
    },
    RoutePattern {
        method: "POST",
        path: "/studio/pin",
    },
    RoutePattern {
        method: "GET",
        path: "/studio/update-mode",
    },
    RoutePattern {
        method: "POST",
        path: "/studio/update-mode",
    },
    RoutePattern {
        method: "GET",
        path: "/update/install",
    },
    RoutePattern {
        method: "POST",
        path: "/update/install",
    },
    RoutePattern {
        method: "POST",
        path: "/update/cancel",
    },
    RoutePattern {
        method: "POST",
        path: "/update/health",
    },
    RoutePattern {
        method: "POST",
        path: "/update/restart",
    },
    RoutePattern {
        method: "GET",
        path: "/asks",
    },
    RoutePattern {
        method: "POST",
        path: "/asks/{id}/answer",
    },
    RoutePattern {
        method: "GET",
        path: "/share",
    },
    RoutePattern {
        method: "GET",
        path: "/share/remember",
    },
    RoutePattern {
        method: "POST",
        path: "/share/remember",
    },
    RoutePattern {
        method: "POST",
        path: "/share/close",
    },
    RoutePattern {
        method: "POST",
        path: "/share/cloud-offer",
    },
    RoutePattern {
        method: "POST",
        path: "/share/offer",
    },
    RoutePattern {
        method: "POST",
        path: "/share/open",
    },
    RoutePattern {
        method: "POST",
        path: "/share/port",
    },
    RoutePattern {
        method: "POST",
        path: "/share/revoke",
    },
    RoutePattern {
        method: "GET",
        path: "/host/open-with",
    },
    RoutePattern {
        method: "POST",
        path: "/host/open-with",
    },
    RoutePattern {
        method: "GET",
        path: "/studio/logs",
    },
    RoutePattern {
        method: "GET",
        path: "/config-import/sources",
    },
    RoutePattern {
        method: "POST",
        path: "/config-import/plan",
    },
    RoutePattern {
        method: "POST",
        path: "/config-import/run",
    },
];

/// Go `refuseDevice`'s sentence.
const HOST_ONLY_MESSAGE: &str = "a paired device cannot use this";

/// The 404 a window-only route answers a paired device with. A frontend
/// already reads a 404 as a kernel with no window.
pub fn device_host_only() -> Response {
    refuse_response(
        StatusCode::NOT_FOUND,
        &Reason::new(DEVICE_HOST_ONLY, HOST_ONLY_MESSAGE),
    )
}

/// Go `routeMatches`: segment by segment, a `{name}` segment matching any one.
fn route_matches(pattern: &str, path: &str) -> bool {
    let want: Vec<&str> = pattern.split('/').collect();
    let got: Vec<&str> = path.split('/').collect();
    if want.len() != got.len() {
        return false;
    }
    want.into_iter()
        .zip(got)
        .all(|(w, g)| w == g || (w.starts_with('{') && !g.is_empty()))
}

/// Go `path.Clean("/" + p)`: empty segments and `.` collapse, `..` pops.
pub(crate) fn clean_path(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return "/".to_owned();
    }
    format!("/{}", out.join("/"))
}

/// Go `hostOnlyRoute`'s prefix step: a pane's request arrives under `/rt/{id}/`
/// and is judged on the route it names inside that runtime.
pub(crate) fn without_runtime_prefix(path: &str) -> String {
    let Some(rest) = path.strip_prefix("/rt/") else {
        return path.to_owned();
    };
    match rest.split_once('/') {
        Some((_id, tail)) => format!("/{tail}"),
        None => path.to_owned(),
    }
}

/// One table read, as Go reads it: HEAD judged as the GET it stands for.
fn table_matches(table: &[RoutePattern], method: &Method, path: &str) -> bool {
    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    let path = without_runtime_prefix(&clean_path(path));
    table
        .iter()
        .any(|r| r.method == method && route_matches(r.path, &path))
}

/// Go `hostOnlyRoute`.
pub fn host_only_route(method: &Method, path: &str) -> bool {
    table_matches(HOST_ONLY_ROUTES, method, path)
}

/// Whether the window's own mux answers this method/path.
pub fn window_route(method: &Method, path: &str) -> bool {
    table_matches(WINDOW_ROUTES, method, path)
}

/// Go `refuseDevice(w, r)`: the refusal a handler puts in front of its work,
/// before the request body is read or anything else starts.
pub fn device_refusal(request: &Request) -> Option<Response> {
    if host_reach(request) || !host_only_route(request.method(), request.uri().path()) {
        return None;
    }
    Some(device_host_only())
}

/// Go `refuseDeviceBeforeForwarding`: the same list in front of a remote
/// pane's proxy, which forwards with the host's own credential.
pub async fn refuse_device_before_forwarding(request: Request, next: Next) -> Response {
    if let Some(refusal) = device_refusal(&request) {
        return refusal;
    }
    next.run(request).await
}

/// Go `hostOnly(hostMux, mux)`: devices reach the kernel mux, never the
/// window's own. A route the host has not mounted in this build is still a
/// window route — refusing is the direction that cannot leak.
pub async fn host_only_split(request: Request, next: Next) -> Response {
    if !host_reach(&request) && window_route(request.method(), request.uri().path()) {
        return device_host_only();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use tower::ServiceExt as _;

    fn request(method: Method, path: &str, device: Option<(&str, i64)>) -> Request {
        let mut request = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .expect("static request");
        if let Some((id, ordinal)) = device {
            mark_device_reach(&mut request, id, ordinal);
        }
        request
    }

    async fn served(router: axum::Router, request: Request) -> (StatusCode, serde_json::Value) {
        let response = router.oneshot(request).await.expect("router call");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json = serde_json::from_slice(&body).unwrap_or_default();
        (status, json)
    }

    // The tables are the contract: an entry added, dropped or renamed on one
    // side has to show up here before it can be missed in production.
    #[test]
    fn host_only_table_is_the_frozen_29_routes() {
        assert_eq!(HOST_ONLY_ROUTES.len(), 29);
        let entries: Vec<(&str, &str)> = HOST_ONLY_ROUTES
            .iter()
            .map(|r| (r.method, r.path))
            .collect();
        for (method, path) in [
            ("GET", "/git/push"),
            ("POST", "/git/push"),
            ("POST", "/changes/discard"),
            ("GET", "/feedback/board/me"),
            ("POST", "/feedback/board/join"),
            ("POST", "/feedback/board/leave"),
            ("POST", "/plugins/install"),
            ("POST", "/plugins/enabled"),
            ("DELETE", "/plugins/{name}"),
            ("POST", "/mcp/install"),
            ("POST", "/mcp/trust"),
            ("POST", "/mcp/enabled"),
            ("POST", "/mcp/load"),
            ("POST", "/mcp/follow"),
            ("POST", "/mcp/upgrade"),
            ("POST", "/hooks"),
            ("POST", "/market/install"),
            ("POST", "/market/mine/install"),
            ("POST", "/workspace-trust"),
            ("POST", "/network"),
            ("GET", "/terminals/shells"),
            ("GET", "/terminals"),
            ("POST", "/terminals"),
            ("DELETE", "/terminals/{id}"),
            ("POST", "/terminals/{id}/restart"),
            ("POST", "/terminals/{id}/resize"),
            ("POST", "/terminals/{id}/input"),
            ("GET", "/terminals/{id}/stream"),
            ("GET", "/backups/file"),
        ] {
            assert!(
                entries.contains(&(method, path)),
                "hostOnlyRoutes lost {method} {path}"
            );
        }
    }

    #[test]
    fn the_history_tool_window_stays_reachable_to_a_device() {
        // Go leaves GET /history/tool off on purpose: it is a window onto
        // what GET /history carries.
        assert!(!host_only_route(&Method::GET, "/history/tool/t1"));
        assert!(!host_only_route(&Method::GET, "/history"));
    }

    #[test]
    fn the_usage_reads_stay_on_the_kernel_mux() {
        // Go registers GET /usage and GET /usage/upload in
        // `registerMachineSettingsRoutes` (hub_settings.go:6-7), the server's own
        // mux and never `hostMux`/`hostOnlyRoutes`, so a paired device reads them.
        for path in ["/usage", "/usage/upload"] {
            assert!(
                !host_only_route(&Method::GET, path),
                "{path} is not a host-only route"
            );
            assert!(
                !window_route(&Method::GET, path),
                "{path} is not the window's own"
            );
        }
    }

    #[test]
    fn the_backup_file_read_leaves_the_devices_surface() {
        // Go gates this family inside its handler (`hostOnlyBackupFile`), and the
        // envelope a person saves can hold keys, so the catalog read joins the
        // table rather than carrying its own gate.
        assert!(host_only_route(&Method::GET, "/backups/file"));
        assert!(!window_route(&Method::GET, "/backups/file"));
        // A HEAD is judged as the GET it stands for, as in Go.
        assert!(host_only_route(&Method::HEAD, "/backups/file"));
        // The three arms with no producer stay out of both tables, so an
        // unmounted path falls to the hub's default instead of answering a
        // borrowed refusal.
        for path in [
            "/backups/file/export",
            "/backups/file/preview",
            "/backups/file/apply",
        ] {
            assert!(!host_only_route(&Method::POST, path));
            assert!(!window_route(&Method::POST, path));
        }
    }

    #[test]
    fn the_currency_pane_stays_on_the_kernel_mux() {
        // Go registers both arms on the server's own mux
        // (display_currency_settings.go:12-13) and names the path in neither
        // table, so a paired device pins a currency exactly as the window does.
        assert!(!host_only_route(&Method::GET, "/display-currency"));
        assert!(!host_only_route(&Method::POST, "/display-currency"));
        assert!(!window_route(&Method::GET, "/display-currency"));
        assert!(!window_route(&Method::POST, "/display-currency"));
    }

    #[test]
    fn the_sandbox_pane_stays_on_the_kernel_mux() {
        // Go registers both arms through registerBoundaryRoutes (boundary.go:23,
        // routes.go:94) and names the path in neither table: the jail the
        // window writes is the jail a paired device's own commands answer to,
        // so the pane's grant gate is the only split.
        assert!(!host_only_route(&Method::GET, "/sandbox"));
        assert!(!host_only_route(&Method::POST, "/sandbox"));
        assert!(!window_route(&Method::GET, "/sandbox"));
        assert!(!window_route(&Method::POST, "/sandbox"));
    }

    #[test]
    fn the_adjudication_read_stays_on_the_kernel_mux() {
        // Go registers GET /adjudications on the server's own mux
        // (routes.go:25), never on `hostMux`, and leaves it out of
        // `hostOnlyRoutes`: the journal is provenance a device reads to say
        // what its own run stopped on, so neither table may claim it.
        assert!(!host_only_route(&Method::GET, "/adjudications"));
        assert!(!window_route(&Method::GET, "/adjudications"));
    }

    #[test]
    fn the_session_posture_writes_stay_on_the_kernel_mux() {
        // Go mounts POST /plan, /preset and /effort on the server's own mux
        // (routes.go:49-52), and names none of them in `hostOnlyRoutes` or on
        // `hostMux`: each moves a posture of the run rather than the machine
        // behind the window, so a paired device may drive one exactly as the
        // window does.
        for path in ["/plan", "/preset", "/effort"] {
            assert!(!host_only_route(&Method::POST, path), "{path}");
            assert!(!window_route(&Method::POST, path), "{path}");
        }
    }

    #[test]
    fn the_browser_family_stays_on_the_kernel_mux() {
        // Go registers the trio on the server's own mux (`browser_close.go:34-37`)
        // and names no `/browser` path in `hostRoutes` or `hostOnlyRoutes`: a tab is
        // this runtime's page, so a paired device draws and closes one as the window does.
        assert!(!host_only_route(&Method::GET, "/browser/tabs"));
        assert!(!host_only_route(&Method::POST, "/browser/open"));
        assert!(!host_only_route(&Method::POST, "/browser/close"));
        assert!(!window_route(&Method::GET, "/browser/tabs"));
        assert!(!window_route(&Method::POST, "/browser/open"));
        assert!(!window_route(&Method::POST, "/browser/close"));
    }

    #[test]
    fn matching_judges_structure_not_spelling() {
        // HEAD is the GET it stands for; a wildcard takes one non-empty
        // segment; a longer path is a different route.
        assert!(host_only_route(&Method::HEAD, "/terminals/t1/stream"));
        assert!(host_only_route(&Method::DELETE, "/plugins/my-plugin"));
        assert!(!host_only_route(&Method::DELETE, "/plugins/"));
        assert!(!host_only_route(&Method::DELETE, "/plugins/a/b"));
        assert!(host_only_route(&Method::POST, "/rt/r1/terminals"));
        assert!(host_only_route(&Method::GET, "/rt/r1/terminals/x1/stream"));
        assert!(!host_only_route(&Method::POST, "/rt/r1"));
        // path.Clean before matching: a doubled slash is the same route.
        assert!(host_only_route(&Method::POST, "//git//push"));
        assert!(host_only_route(&Method::GET, "/a/../git/push"));
        // Method must agree, not merely the path.
        assert!(!host_only_route(&Method::GET, "/hooks"));
        assert!(!host_only_route(&Method::POST, "/terminals/shells"));
    }

    #[test]
    fn clean_path_matches_go_path_clean() {
        assert_eq!(clean_path("/git/push"), "/git/push");
        assert_eq!(clean_path("//git//push"), "/git/push");
        assert_eq!(clean_path("/a/../git"), "/git");
        assert_eq!(clean_path("/"), "/");
        assert_eq!(clean_path(""), "/");
        assert_eq!(clean_path("/../x"), "/x");
        assert_eq!(clean_path("/x/"), "/x");
    }

    #[test]
    fn window_table_covers_the_host_mux_and_its_families() {
        assert_eq!(WINDOW_ROUTES.len(), 55);
        for (method, path) in [
            ("GET", "/host/capabilities"),
            ("POST", "/remotes/open"),
            ("GET", "/remotes/{host}/tree"),
            ("GET", "/tray/running"),
            ("PUT", "/tray/prefs"),
            ("POST", "/notifications/feedback-reply"),
            ("GET", "/browser-host/stream"),
            ("POST", "/update/restart"),
            ("POST", "/asks/{id}/answer"),
            ("POST", "/share/port"),
            ("POST", "/host/open-with"),
            ("GET", "/studio/logs"),
            ("GET", "/studio/versions"),
            ("GET", "/studio/versions/{version}/notes"),
            ("POST", "/studio/pin"),
            ("GET", "/studio/update-mode"),
            ("POST", "/studio/update-mode"),
        ] {
            assert!(
                WINDOW_ROUTES
                    .iter()
                    .any(|r| r.method == method && r.path == path),
                "hostMux lost {method} {path}"
            );
        }
        // The kernel mux is the device's surface: these stay off the list.
        for path in ["/runtimes", "/tree", "/device", "/host/settings/theme"] {
            assert!(
                !WINDOW_ROUTES.iter().any(|r| r.path == path),
                "{path} belongs to the kernel mux"
            );
        }
    }

    #[tokio::test]
    async fn the_split_refuses_a_device_and_passes_the_window() {
        let app = axum::Router::new()
            .route("/host/capabilities", get(|| async { "window" }))
            .route("/runtimes", get(|| async { "kernel" }))
            .fallback(get(|| async { "default" }))
            .layer(axum::middleware::from_fn(host_only_split));
        let device = request(Method::GET, "/host/capabilities", Some(("d1", 2)));
        let (status, json) = served(app.clone(), device).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], DEVICE_HOST_ONLY);
        let pane_device = request(Method::GET, "/rt/r1/host/capabilities", Some(("d1", 2)));
        let (status, json) = served(app.clone(), pane_device).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], DEVICE_HOST_ONLY);
        let window = request(Method::GET, "/host/capabilities", None);
        let (status, _) = served(app.clone(), window).await;
        assert_eq!(status, StatusCode::OK);
        let kernel_path = request(Method::GET, "/runtimes", Some(("d1", 2)));
        let (status, _) = served(app.clone(), kernel_path).await;
        assert_eq!(status, StatusCode::OK, "devices reach the mux");
    }

    #[tokio::test]
    async fn the_forwarding_guard_refuses_before_the_proxy_reads_the_body() {
        let app = axum::Router::new()
            .route(
                "/git/push",
                get(|| async { "forwarded" }).post(|| async { "forwarded" }),
            )
            .fallback(get(|| async { "other" }))
            .layer(axum::middleware::from_fn(refuse_device_before_forwarding));
        let (status, json) = served(
            app.clone(),
            request(Method::POST, "/git/push", Some(("d1", 1))),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], DEVICE_HOST_ONLY);
        let (status, _) = served(app.clone(), request(Method::POST, "/git/push", None)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = served(
            app.clone(),
            request(Method::GET, "/history/tool/t1", Some(("d1", 1))),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    /// A table is a declaration until a seam reads it, and this seam is the one
    /// every mounted handler inherits (`router.rs:375`): a paired device posting
    /// the proxy pane is turned away before routing, while the window's own save
    /// and a device's read of the masked projection still reach the handler.
    #[tokio::test]
    async fn the_forwarding_guard_refuses_a_device_saving_the_proxy_settings() {
        let app = axum::Router::new()
            .route(
                "/network",
                get(|| async { "pane" }).post(|| async { "saved" }),
            )
            .fallback(get(|| async { "other" }))
            .layer(axum::middleware::from_fn(refuse_device_before_forwarding));
        let (status, json) = served(
            app.clone(),
            request(Method::POST, "/network", Some(("d1", 3))),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], DEVICE_HOST_ONLY);
        assert_eq!(json["error"], "a paired device cannot use this");
        let (status, _) = served(app.clone(), request(Method::POST, "/network", None)).await;
        assert_eq!(status, StatusCode::OK, "the window still saves");
        let (status, _) = served(app, request(Method::GET, "/network", Some(("d1", 3)))).await;
        assert_eq!(status, StatusCode::OK, "the masked read stays open");
    }

    /// Go registers the queue on the server's own mux (`routes.go:36`) and
    /// `host_routes.go` names no inbox verb, so a paired device reads and edits
    /// the queue with the same authority the window has.
    #[test]
    fn the_inbox_family_stays_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/inbox"),
            (Method::POST, "/inbox/items"),
            (Method::GET, "/inbox/items/i1"),
            (Method::PATCH, "/inbox/items/i1"),
            (Method::DELETE, "/inbox/items/i1"),
            (Method::POST, "/inbox/move"),
            (Method::POST, "/inbox/items/i1/retry"),
            (Method::POST, "/inbox/items/i1/refresh"),
            (Method::POST, "/inbox/pause"),
            (Method::POST, "/inbox/resume"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// Go registers the storage pane through `registerStorageRoutes` inside
    /// `registerMachineSettingsRoutes` (`hub_settings.go:11`), and
    /// `host_routes.go` names no storage path, so none of it joins the
    /// host-only table; the move's own gate is the grant row, not reach.
    #[test]
    fn the_storage_family_stays_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/storage"),
            (Method::POST, "/storage/plan"),
            (Method::POST, "/storage/move"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// Go registers the panel's verbs on the server's own mux
    /// (`hub_settings.go:20-31`) and names no memory verb host-only, so a paired
    /// device reads and edits facts with the authority the window has.
    #[test]
    fn the_memory_family_stays_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/memory"),
            (Method::POST, "/memory/save"),
            (Method::POST, "/memory/forget"),
            (Method::POST, "/memory/confirm"),
            (Method::GET, "/memory/revisions"),
            (Method::POST, "/memory/restore"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// Go registers the display panes plainly (`changed_files_settings.go:9-10`,
    /// `fold_work_settings.go:9-10`, `turn_narration_settings.go:12-13`) and
    /// reads no `hostReach` or `s.grants` in either arm, so a paired device may
    /// move the drawing flags of the window it is watching.
    #[test]
    fn the_display_panes_stay_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/changed-files-settings"),
            (Method::POST, "/changed-files-settings"),
            (Method::GET, "/fold-work-settings"),
            (Method::POST, "/fold-work-settings"),
            (Method::GET, "/turn-narration-settings"),
            (Method::POST, "/turn-narration-settings"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// Go registers the three preset reads on the host mux and gates only the
    /// mutations (`agent_presets.go:19-49`, `:59`), so this slice adds no
    /// `HOST_ONLY_ROUTES` or `WINDOW_ROUTES` row and neither table grows.
    #[test]
    fn the_preset_reads_stay_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/agent-presets"),
            (Method::GET, "/agent-presets/user:alpha"),
            (Method::GET, "/agent-presets/user:alpha/export"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// The deliberate divergence from Go, and its reason: `host_routes.go` names
    /// `/network` nowhere and `hub_settings.go:31-32` registers the pane on the
    /// machine-settings mux with no `hostReach` in either arm, so the reference
    /// leaves a paired device free to write the proxy host, port and password
    /// every provider request dials through. Redirecting that traffic to a machine
    /// the device chose is how an account's keys are taken, so the write is
    /// refused here; the read is `redact_proxy_url`'s masked projection and stays
    /// on the mux. The diagnose verb is mounted nowhere, so it classifies nothing.
    #[test]
    fn the_network_save_is_host_only_and_the_masked_read_is_not() {
        assert!(
            host_only_route(&Method::POST, "/network"),
            "the proxy save is the credential-theft precondition, not a setting"
        );
        assert!(
            !window_route(&Method::POST, "/network"),
            "Go registers the pane on the machine mux, never on hostMux"
        );
        for (method, path) in [(Method::GET, "/network"), (Method::HEAD, "/network")] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} is the masked read and belongs to the kernel mux"
            );
        }
        // A remote pane's request is judged on the route it names inside that
        // runtime, so the write is refused under the prefix too.
        assert!(host_only_route(&Method::POST, "/rt/r1/network"));
    }

    #[test]
    fn the_idle_archiving_pane_stays_on_the_kernel_mux() {
        // Go registers both verbs beside the session marks on the server's own
        // mux (auto_archive_settings.go:30-33, called from session_viewed.go:8)
        // and names the path in neither table.
        for (method, path) in [
            (Method::GET, "/auto-archive"),
            (Method::POST, "/auto-archive"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
    }

    /// Go names only the three board arms host-only (`host_routes.go:20-22`); the
    /// seven the shell drives sit on the machine-settings mux with no `hostReach`,
    /// so this slice adds no row and neither table grows.
    #[test]
    fn the_feedback_family_stays_on_the_kernel_mux() {
        for (method, path) in [
            (Method::GET, "/feedback/env"),
            (Method::GET, "/feedback/mine"),
            (Method::POST, "/feedback"),
            (Method::POST, "/feedback/r7/reply"),
            (Method::POST, "/feedback/r7/seen"),
            (Method::POST, "/feedback/promotion/ack"),
            (Method::POST, "/feedback/r7/withdraw"),
        ] {
            assert!(
                !host_only_route(&method, path) && !window_route(&method, path),
                "{method} {path} belongs to the kernel mux, not a declared table"
            );
        }
        // The board arms keep their classification while unmounted, so a later
        // slice that mounts them starts from the row that is already here.
        for (method, path) in [
            (Method::GET, "/feedback/board/me"),
            (Method::POST, "/feedback/board/join"),
            (Method::POST, "/feedback/board/leave"),
        ] {
            assert!(
                host_only_route(&method, path),
                "{method} {path} sends the install's identity to a maintainer board"
            );
        }
    }

    #[test]
    fn reach_marks_read_off_the_request() {
        let window = request(Method::GET, "/runtimes", None);
        assert!(host_reach(&window));
        assert_eq!(device_of(&window), None);
        let device = request(Method::GET, "/runtimes", Some(("d1", 3)));
        assert!(!host_reach(&device));
        assert_eq!(
            device_of(&device).map(|d| (d.id.as_str(), d.ordinal)),
            Some(("d1", 3))
        );
        // A re-mark replaces the pairing rather than stacking one (Go's
        // context value), so a gate that re-decides mid-request cannot hold
        // two authorities at once.
        let mut moved = request(Method::GET, "/runtimes", Some(("d1", 3)));
        mark_device_reach(&mut moved, "d2", 4);
        assert_eq!(
            device_of(&moved).map(|d| (d.id.as_str(), d.ordinal)),
            Some(("d2", 4))
        );
    }
}
