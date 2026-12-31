//! The device-flow client and the production [`AccountPort`].
//!
//! [`DeviceAccount`] owns one current-thread runtime, so every port method is
//! synchronous to the caller while the wire calls are async underneath; the
//! interrupt watcher and each poll race on the same cancellation handle, and a
//! cancelled sign-in returns before any token is stored.

use std::time::{Duration, Instant};

use tokio::runtime::Runtime;
use tokio::sync::watch;

use super::http::{HttpClient, Reply};
use super::store::TokenStore;
use super::{
    AccountError, AccountPort, AccountSetup, AccountUser, DeviceGrant, PollAction, PollResponse,
    next_poll,
};

/// A one-way cancellation signal a person (Ctrl-C) or a test raises.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    tx: watch::Sender<bool>,
}

impl CancelHandle {
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { tx }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow() {
            return;
        }
        if rx.wait_for(|cancelled| *cancelled).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

impl Default for CancelHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// The identity service behind [`AccountPort`], over the token file.
pub struct DeviceAccount {
    http: HttpClient,
    store: TokenStore,
    runtime: Runtime,
    cancel: CancelHandle,
}

impl DeviceAccount {
    /// The port the CLI runs, with a fresh cancellation handle.
    pub fn new(setup: &AccountSetup) -> Result<Self, AccountError> {
        Self::with_cancel(setup, CancelHandle::new())
    }

    /// The same port with a handle a test can raise from another thread.
    pub fn with_cancel(setup: &AccountSetup, cancel: CancelHandle) -> Result<Self, AccountError> {
        if let Some(problem) = &setup.proxy_problem {
            return Err(AccountError::Failed(format!(
                "the configured proxy cannot be used: {problem}"
            )));
        }
        let http = HttpClient::new(&setup.service_url, setup.proxy.clone())?;
        let store = TokenStore::with_env(setup.token_path.clone(), setup.token_env.clone());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| {
                AccountError::Failed(format!("cannot start the account runtime: {err}"))
            })?;
        Ok(Self {
            http,
            store,
            runtime,
            cancel,
        })
    }

    /// Arms the Ctrl-C watcher: the first interrupt cancels the pending sign-in.
    pub fn watch_interrupt(&self) {
        let cancel = self.cancel.clone();
        self.runtime.spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        });
    }

    /// One raw poll, for tests that need the wire identity without the wait.
    pub fn poll_once(&mut self, device_code: &str) -> Result<PollResponse, AccountError> {
        self.runtime.block_on(self.poll_once_async(device_code))
    }

    async fn poll_once_async(&self, device_code: &str) -> Result<PollResponse, AccountError> {
        let body = serde_json::json!({ "deviceCode": device_code }).to_string();
        let reply = self
            .http
            .post_json("/device/poll", Some(body), None)
            .await?;
        match reply.status {
            200 => self.poll_outcome(&reply),
            401 => Err(AccountError::Unauthorized),
            403 if reply.error_code().as_deref() == Some("access_denied") => {
                Ok(PollResponse::Denied)
            }
            410 if reply.error_code().as_deref() == Some("expired_token") => {
                Ok(PollResponse::Expired)
            }
            400 => Err(AccountError::Failed(format!(
                "the sign-in request is no longer valid: {}",
                reply.error_text()
            ))),
            _ => Err(AccountError::Failed(reply.error_text())),
        }
    }

    fn poll_outcome(&self, reply: &Reply) -> Result<PollResponse, AccountError> {
        let value = reply.json().ok_or_else(|| {
            AccountError::Failed("the identity service answered an unreadable poll".to_owned())
        })?;
        match value
            .get("status")
            .and_then(|status| status.as_str())
            .unwrap_or("")
        {
            "complete" => {
                let token = value
                    .get("sessionToken")
                    .and_then(|token| token.as_str())
                    .map(str::trim)
                    .filter(|token| !token.is_empty())
                    .ok_or_else(|| {
                        AccountError::Failed(
                            "the identity service approved the sign-in without a session token"
                                .to_owned(),
                        )
                    })?;
                Ok(PollResponse::Approved {
                    token: token.to_owned(),
                    user: user_from(value.get("user")),
                })
            }
            "authorization_pending" => Ok(PollResponse::Pending),
            "slow_down" => Ok(PollResponse::SlowDown),
            other => Err(AccountError::Failed(format!(
                "the identity service answered an unknown poll status {other:?}"
            ))),
        }
    }

    async fn start_async(&self) -> Result<DeviceGrant, AccountError> {
        let reply = self.http.post_json("/device/start", None, None).await?;
        if !reply.ok() {
            return Err(AccountError::Failed(reply.error_text()));
        }
        let value = reply.json().ok_or_else(|| {
            AccountError::Failed(
                "the identity service answered an unreadable device grant".to_owned(),
            )
        })?;
        Ok(DeviceGrant {
            device_code: text_field(&value, "deviceCode", "device grant")?,
            user_code: text_field(&value, "userCode", "device grant")?,
            verification_uri: text_field(&value, "verificationUri", "device grant")?,
            interval_seconds: value
                .get("interval")
                .and_then(|interval| interval.as_u64())
                .unwrap_or(1),
            expires_in_seconds: value
                .get("expiresIn")
                .and_then(|expires| expires.as_u64())
                .unwrap_or(1),
        })
    }

    async fn me_async(&self, token: &str) -> Result<AccountUser, AccountError> {
        let reply = self.http.get("/me", Some(token)).await?;
        match reply.status {
            200 => reply
                .json()
                .and_then(|value| user_from(value.get("user")))
                .ok_or_else(|| {
                    AccountError::Failed(
                        "the identity service answered an unreadable account".to_owned(),
                    )
                }),
            401 => Err(AccountError::Unauthorized),
            _ => Err(AccountError::Failed(reply.error_text())),
        }
    }

    async fn wait_async(
        &self,
        grant: &DeviceGrant,
    ) -> Result<(String, Option<AccountUser>), AccountError> {
        let window = Duration::from_secs(grant.expires_in_seconds.max(1));
        let deadline = Instant::now() + window;
        let mut interval = grant.interval_seconds.max(1);
        loop {
            if self.cancel.is_cancelled() {
                return Err(AccountError::Cancelled);
            }
            if deadline.saturating_duration_since(Instant::now()).is_zero() {
                return Err(AccountError::Expired);
            }
            let response = tokio::select! {
                () = self.cancel.cancelled() => return Err(AccountError::Cancelled),
                polled = self.poll_once_async(&grant.device_code) => polled?,
            };
            match next_poll(response, interval) {
                PollAction::RetryIn(seconds) => {
                    interval = seconds;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(AccountError::Expired);
                    }
                    let wait = Duration::from_secs(seconds).min(remaining);
                    tokio::select! {
                        () = self.cancel.cancelled() => return Err(AccountError::Cancelled),
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                PollAction::Done(token, user) => return Ok((token, user)),
                PollAction::Stop(err) => return Err(err),
            }
        }
    }
}

impl AccountPort for DeviceAccount {
    fn current_token(&self) -> String {
        self.store.read().token
    }

    fn token_problem(&self) -> Option<String> {
        self.store.read().problem
    }

    fn me(&mut self, token: &str) -> Result<AccountUser, AccountError> {
        self.runtime.block_on(self.me_async(token))
    }

    fn start_device(&mut self) -> Result<DeviceGrant, AccountError> {
        self.runtime.block_on(self.start_async())
    }

    fn wait_for_approval(
        &mut self,
        grant: &DeviceGrant,
    ) -> Result<(String, Option<AccountUser>), AccountError> {
        self.runtime.block_on(self.wait_async(grant))
    }

    fn save_token(&mut self, token: &str) -> Result<String, AccountError> {
        self.store.write(token).map_err(AccountError::Failed)
    }

    fn revoke_token(&mut self, token: &str) {
        let _ = self
            .runtime
            .block_on(self.http.post_json("/auth/logout", None, Some(token)));
    }

    fn clear_token(&mut self) -> Result<(), AccountError> {
        self.store.clear().map_err(AccountError::Failed)
    }
}

fn text_field(value: &serde_json::Value, name: &str, what: &str) -> Result<String, AccountError> {
    value
        .get(name)
        .and_then(|field| field.as_str())
        .map(str::trim)
        .filter(|field| !field.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| AccountError::Failed(format!("{what} has no {name}")))
}

fn user_from(value: Option<&serde_json::Value>) -> Option<AccountUser> {
    let value = value?.as_object()?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(|field| field.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    Some(AccountUser {
        display_name: field("displayName"),
        handle: field("handle"),
        email: field("email"),
    })
}
