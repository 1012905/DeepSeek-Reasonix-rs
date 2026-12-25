//! The manager read ports this lane binds for the `/peers` and `/browser`
//! shell families. Fixtures come from the Go oracle: `internal/frontend/serve`
//! and `internal/session/control` decide the codes, the empty-list answers,
//! and the unbound-session sentence.

#![forbid(unsafe_code)]

use std::sync::Arc;

use reasonix_tools::builtin::browser::{
    BrowserFailure, BrowserHost, CODE_BROWSER_NO_SESSION, CODE_BROWSER_NO_TAB,
    MSG_NO_BROWSER_SESSION, TabInfo, close_page, open_page, tabs_snapshot,
};
use reasonix_tools::builtin::peer::{
    CODE_PEER_AMBIGUOUS, CODE_PEER_DISABLED, CODE_PEER_EMPTY, CODE_PEER_NOT_FOUND,
    CODE_PEER_RATE_LIMITED, CODE_PEER_REFUSED, CODE_PEER_SELF, CODE_PEER_SEND_FAILED,
    CODE_PEER_TOO_LARGE, PeerDirectory, PeerReceipt, PeerSendFailure, PeerView, PrefixedError,
    classify_send_error, peers_snapshot, send_message,
};

struct StubDir {
    peers: Vec<PeerView>,
    send: Result<PeerReceipt, PrefixedError>,
}

impl PeerDirectory for StubDir {
    fn peers(&self) -> Vec<PeerView> {
        self.peers.clone()
    }
    fn send_peer_message(
        &self,
        _to: &str,
        _text: &str,
    ) -> Result<PeerReceipt, Box<dyn std::error::Error + Send + Sync>> {
        self.send
            .clone()
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
    }
}

struct StubBrowser {
    tabs: Vec<TabInfo>,
    opened: TabInfo,
}

impl BrowserHost for StubBrowser {
    fn close_tab(&self, tab: &str) -> Result<Vec<TabInfo>, BrowserFailure> {
        // Go `Session.CloseTab` answers from the tabs it holds: an id it does
        // not have is `browser.no_tab`, and the answer is what remains.
        match self.tabs.iter().position(|t| t.id == tab) {
            Some(at) => {
                let mut rest = self.tabs.clone();
                rest.remove(at);
                Ok(rest)
            }
            None => Err(BrowserFailure {
                code: reasonix_tools::builtin::browser::CODE_BROWSER_NO_TAB.into(),
                detail: format!("no tab {tab}"),
            }),
        }
    }
    fn switch(&self, _tab: &str) -> Result<TabInfo, BrowserFailure> {
        Ok(self.opened.clone())
    }
    fn open(&self, url: &str, _tab: &str, _new_tab: bool) -> Result<TabInfo, BrowserFailure> {
        if url.is_empty() {
            return Err(BrowserFailure {
                code: "browser.engine_missing".into(),
                detail: "none".into(),
            });
        }
        Ok(self.opened.clone())
    }
    fn snapshot(
        &self,
        _tab: &str,
        _reference: &str,
    ) -> Result<reasonix_tools::builtin::browser::Snapshot, BrowserFailure> {
        Err(BrowserFailure::default())
    }
    fn screenshot(&self, _tab: &str) -> Result<(String, TabInfo), BrowserFailure> {
        Err(BrowserFailure::default())
    }
    fn logs(
        &self,
        _tab: &str,
    ) -> Result<(Vec<reasonix_tools::builtin::browser::LogEntry>, TabInfo), BrowserFailure> {
        Err(BrowserFailure::default())
    }
    fn requests(
        &self,
        _tab: &str,
    ) -> Result<(Vec<reasonix_tools::builtin::browser::Request>, TabInfo), BrowserFailure> {
        Err(BrowserFailure::default())
    }
    fn tabs(&self) -> Vec<TabInfo> {
        self.tabs.clone()
    }
    fn act(
        &self,
        _tab: &str,
        _steps: Vec<reasonix_tools::builtin::browser::BrowserStep>,
    ) -> Result<reasonix_tools::builtin::browser::ActResult, BrowserFailure> {
        Err(BrowserFailure::default())
    }
    fn refresh(
        &self,
        _tab_id: &str,
    ) -> Result<
        (
            reasonix_tools::builtin::browser::Snapshot,
            reasonix_tools::builtin::browser::Changes,
        ),
        BrowserFailure,
    > {
        Err(BrowserFailure::default())
    }
}

#[test]
fn peer_codes_are_the_go_identities() {
    // Oracle: internal/frontend/serve/peers.go:11-26.
    assert_eq!(CODE_PEER_DISABLED, "peer.disabled");
    assert_eq!(CODE_PEER_EMPTY, "peer.empty");
    assert_eq!(CODE_PEER_NOT_FOUND, "peer.not_found");
    assert_eq!(CODE_PEER_AMBIGUOUS, "peer.ambiguous");
    assert_eq!(CODE_PEER_SELF, "peer.self");
    assert_eq!(CODE_PEER_REFUSED, "peer.refused");
    assert_eq!(CODE_PEER_RATE_LIMITED, "peer.rate_limited");
    assert_eq!(CODE_PEER_TOO_LARGE, "peer.too_large");
    assert_eq!(CODE_PEER_SEND_FAILED, "peer.send_failed");
}

#[test]
fn send_failures_answer_with_their_wire_codes() {
    // Oracle: peers.go refusePeer — each sentinel answers under one dotted code.
    assert_eq!(PeerSendFailure::Disabled.code(), "peer.disabled");
    assert_eq!(PeerSendFailure::Empty.code(), "peer.empty");
    assert_eq!(PeerSendFailure::NotFound.code(), "peer.not_found");
    assert_eq!(PeerSendFailure::Ambiguous.code(), "peer.ambiguous");
    assert_eq!(PeerSendFailure::SelfSession.code(), "peer.self");
    assert_eq!(PeerSendFailure::Refused.code(), "peer.refused");
    assert_eq!(PeerSendFailure::RateLimited.code(), "peer.rate_limited");
    assert_eq!(PeerSendFailure::TooLarge.code(), "peer.too_large");
    assert_eq!(PeerSendFailure::SendFailed.code(), "peer.send_failed");
}

#[test]
fn classification_reads_the_typed_code_not_the_sentence() {
    for (code, want) in [
        (CODE_PEER_DISABLED, PeerSendFailure::Disabled),
        (CODE_PEER_EMPTY, PeerSendFailure::Empty),
        (CODE_PEER_NOT_FOUND, PeerSendFailure::NotFound),
        (CODE_PEER_AMBIGUOUS, PeerSendFailure::Ambiguous),
        (CODE_PEER_SELF, PeerSendFailure::SelfSession),
        (CODE_PEER_REFUSED, PeerSendFailure::Refused),
        (CODE_PEER_RATE_LIMITED, PeerSendFailure::RateLimited),
        (CODE_PEER_TOO_LARGE, PeerSendFailure::TooLarge),
    ] {
        let err = PrefixedError::new(code, "anything at all");
        assert_eq!(classify_send_error(&err), want, "code {code}");
    }
    let other = PrefixedError::new("dispatch.unavailable", "no window");
    assert_eq!(classify_send_error(&other), PeerSendFailure::SendFailed);
    let untyped = std::io::Error::other("disk said no");
    assert_eq!(classify_send_error(&untyped), PeerSendFailure::SendFailed);
}

#[test]
fn peers_snapshot_answers_like_the_go_handler() {
    // An unbound directory is the nil `dirOrNil()` arm: no rows, no error.
    assert!(peers_snapshot(None).is_empty());
    let dir = StubDir {
        peers: vec![PeerView {
            key: "k1".into(),
            title: "Tide".into(),
            project: "web".into(),
        }],
        send: Ok(PeerReceipt::default()),
    };
    let bound: Arc<dyn PeerDirectory> = Arc::new(dir);
    assert_eq!(
        peers_snapshot(Some(&bound)),
        vec![PeerView {
            key: "k1".into(),
            title: "Tide".into(),
            project: "web".into(),
        }]
    );
    let empty: Arc<dyn PeerDirectory> = Arc::new(StubDir {
        peers: Vec::new(),
        send: Ok(PeerReceipt::default()),
    });
    assert!(peers_snapshot(Some(&empty)).is_empty());
}

#[test]
fn send_message_carries_the_receipt_or_the_typed_reason() {
    let receipt = PeerReceipt {
        id: "m-1".into(),
        to: PeerView {
            key: "k2".into(),
            title: "Dock".into(),
            project: String::new(),
        },
    };
    let ok: Arc<dyn PeerDirectory> = Arc::new(StubDir {
        peers: Vec::new(),
        send: Ok(receipt.clone()),
    });
    assert_eq!(send_message(&*ok, "Dock", "hi").as_ref(), Ok(&receipt));
    let bad: Arc<dyn PeerDirectory> = Arc::new(StubDir {
        peers: Vec::new(),
        send: Err(PrefixedError::new(
            CODE_PEER_NOT_FOUND,
            "no session answers",
        )),
    });
    assert_eq!(
        send_message(&*bad, "Ghost", "hi"),
        Err(PeerSendFailure::NotFound)
    );
}

#[test]
fn tabs_snapshot_answers_like_the_go_handler() {
    let tabs = vec![TabInfo {
        id: "t1".into(),
        target: "ABCD".into(),
        url: "https://example.com/".into(),
        title: "Example".into(),
        active: true,
    }];
    // Go `BrowserTabs` on a controller without a browser writes `[]`.
    assert!(tabs_snapshot(None).is_empty());
    let host: Arc<dyn BrowserHost> = Arc::new(StubBrowser {
        tabs: tabs.clone(),
        opened: tabs[0].clone(),
    });
    assert_eq!(tabs_snapshot(Some(&host)), tabs);
}

#[test]
fn open_page_passthrough_and_the_unbound_answer() {
    let tab = TabInfo {
        id: "t1".into(),
        target: "ABCD".into(),
        url: "https://example.com/".into(),
        title: "Example".into(),
        active: true,
    };
    // Go `BrowserOpen` on a nil session: no engine code, the controller's own
    // sentence; serve maps that default arm to `browser.open_failed`.
    let err = open_page(None, "https://example.com/", "", true)
        .expect_err("an unbound session has no browser");
    assert_eq!(
        err.code,
        reasonix_tools::builtin::browser::CODE_BROWSER_OPEN_FAILED
    );
    assert_eq!(
        err.detail,
        reasonix_tools::builtin::browser::MSG_NO_BROWSER_SESSION
    );
    let host: Arc<dyn BrowserHost> = Arc::new(StubBrowser {
        tabs: vec![tab.clone()],
        opened: tab.clone(),
    });
    assert_eq!(
        open_page(Some(&host), "https://example.com/", "", true).expect("opens"),
        tab
    );
    // A host-side typed code travels untouched; the port re-derives nothing.
    let err = open_page(Some(&host), "", "", false).expect_err("host refused");
    assert_eq!(&err.code, "browser.engine_missing");
}

/// Go `Controller.BrowserClose` (`browser_close.go:14`) has two answers a mount
/// must keep apart: the session has no browser at all, and the tab is gone.
#[test]
fn close_page_names_an_unbound_session_apart_from_a_gone_tab() {
    let err = close_page(None, "t1").expect_err("an unbound session has no browser");
    assert_eq!(err.code, CODE_BROWSER_NO_SESSION);
    assert_eq!(err.detail, MSG_NO_BROWSER_SESSION);

    let host: Arc<dyn BrowserHost> = Arc::new(StubBrowser {
        tabs: Vec::new(),
        opened: TabInfo::default(),
    });
    let err = close_page(Some(&host), "t1").expect_err("no such tab");
    assert_eq!(err.code, CODE_BROWSER_NO_TAB);
    assert_ne!(
        err.code, CODE_BROWSER_NO_SESSION,
        "the mount reads two different causes from these two failures"
    );
}

/// The producer hands the tab through untouched and returns the tabs that
/// remain, which is what Go's handler lets the window redraw from.
#[test]
fn close_page_returns_the_remaining_tabs_and_passes_the_ask_through() {
    let tabs = vec![
        TabInfo {
            id: "t1".into(),
            url: "https://example.com/".into(),
            ..Default::default()
        },
        TabInfo {
            id: "t2".into(),
            url: "https://other.example/".into(),
            active: true,
            ..Default::default()
        },
    ];
    let host: Arc<dyn BrowserHost> = Arc::new(StubBrowser {
        tabs: tabs.clone(),
        opened: tabs[1].clone(),
    });
    assert_eq!(
        close_page(Some(&host), "t1").expect("closes"),
        vec![tabs[1].clone()]
    );
    // No trimming: Go passes `body.tab` to the session as read from the body.
    assert_eq!(
        close_page(Some(&host), " t1 ")
            .expect_err("a padded id is not the tab")
            .code,
        CODE_BROWSER_NO_TAB
    );
}
