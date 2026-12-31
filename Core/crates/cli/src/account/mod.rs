//! `login` / `whoami` / `logout`: the command flow over an account port, the
//! device-flow poll decisions, and the cancelled-sign-in exit (CLI-030).
//!
//! Parity target: `internal/frontend/cli/account.go`. This module decides what
//! the person sees, when to poll again, and which status a cancellation answers;
//! [`http`] speaks the identity service, [`store`] owns the token file, and
//! [`device`] binds them to one `AccountPort`. Production wiring keeps every
//! stdout chunk live through [`execute`], so the approval code reaches the
//! terminal before the wait begins.

mod device;
mod http;
mod store;

pub use device::{CancelHandle, DeviceAccount};
pub use store::{TOKEN_ENV, TOKEN_FILE_NAME, TokenSnapshot, TokenStore};

use std::path::PathBuf;

use crate::exit_codes;
use crate::text::{ACCOUNT_UNEXPECTED_ARG, LOGIN_CANCELLED};

/// Where a command finds the identity service, the token it reads, and the
/// proxy its calls take (Go: `account.go`'s `config.Load()` + `NetworkProxySpec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSetup {
    pub service_url: String,
    pub token_path: PathBuf,
    /// The token this process was handed in the environment, read once with the
    /// other ambient inputs rather than at every call.
    pub token_env: Option<String>,
    /// The endpoint this service is dialed through, when the config routes one.
    pub proxy: Option<reasonix_provider::ProxyEndpoint>,
    /// Why a configured proxy could not be used; calls fail instead of
    /// quietly connecting directly.
    pub proxy_problem: Option<String>,
}

/// The service URL variable the CLI honors, and the canonical origin behind it
/// (`workers/accounts`).
pub const ACCOUNTS_URL_ENV: &str = "REASONIX_ACCOUNTS_URL";
pub const DEFAULT_SERVICE_URL: &str = "https://id.reasonix.io";

impl AccountSetup {
    /// The process binding: the service override, the home root's credential
    /// store (`<home>/.env`, key `REASONIX_ACCOUNT_TOKEN`), and the proxy the
    /// user/project config routes for this service's host.
    pub fn from_process() -> Self {
        let service_url = std::env::var(ACCOUNTS_URL_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_SERVICE_URL.to_owned());
        let binding = reasonix_config::RootEnv::process();
        let token_path = binding.user_credentials_path();
        let root = std::env::current_dir().unwrap_or_default();
        let config = reasonix_config::root_load::load_for_root(
            &binding,
            &root,
            reasonix_config::root_load::LoadForRootOptions::default(),
        );
        let spec = config.network_proxy_spec();
        let target = reasonix_config::ProxyTarget::from_url(&service_url);
        let (proxy, proxy_problem) = match crate::net_proxy::endpoint(&spec, target) {
            Ok(proxy) => (proxy, None),
            Err(problem) => (None, Some(problem)),
        };
        Self {
            service_url,
            token_path,
            token_env: std::env::var(TOKEN_ENV).ok(),
            proxy,
            proxy_problem,
        }
    }
}

/// Why an account call did not answer a usable identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountError {
    /// The person interrupted the waiting prompt.
    Cancelled,
    /// The service rejected the stored token.
    Unauthorized,
    /// The sign-in request outlived its window.
    Expired,
    /// The identity service could not be reached.
    Unreachable(String),
    /// Anything else the account client reported, verbatim.
    Failed(String),
}

impl std::fmt::Display for AccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccountError::Cancelled => write!(f, "cancelled"),
            AccountError::Unauthorized => write!(f, "unauthorized"),
            AccountError::Expired => write!(f, "the sign-in request expired"),
            AccountError::Unreachable(detail) | AccountError::Failed(detail) => {
                write!(f, "{detail}")
            }
        }
    }
}

/// Who a token belongs to, as much as the CLI prints.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountUser {
    pub display_name: String,
    pub handle: String,
    pub email: String,
}

impl AccountUser {
    /// `User.Label`: the display name, else the handle.
    pub fn label(&self) -> &str {
        let name = self.display_name.trim();
        if name.is_empty() { &self.handle } else { name }
    }
}

/// One pending sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceGrant {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval_seconds: u64,
    pub expires_in_seconds: u64,
}

/// What one poll of the token endpoint answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollResponse {
    Pending,
    SlowDown,
    Approved {
        token: String,
        user: Option<AccountUser>,
    },
    Denied,
    Expired,
}

/// What the waiting loop does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollAction {
    /// Wait this long, then poll again.
    RetryIn(u64),
    /// The sign-in completed with its token.
    Done(String, Option<AccountUser>),
    /// The sign-in stopped; the error is why.
    Stop(AccountError),
}

/// `WaitForApproval`'s decision: the server's interval (at least one second),
/// widened by five on `slow_down`, and the failure identities kept apart so a
/// cancellation is not reported as a server error.
pub fn next_poll(response: PollResponse, interval_seconds: u64) -> PollAction {
    match response {
        PollResponse::Pending => PollAction::RetryIn(interval_seconds.max(1)),
        PollResponse::SlowDown => PollAction::RetryIn(interval_seconds.max(1) + 5),
        PollResponse::Approved { token, user } => PollAction::Done(token, user),
        PollResponse::Denied => PollAction::Stop(AccountError::Failed(
            "the sign-in request was denied".to_owned(),
        )),
        PollResponse::Expired => PollAction::Stop(AccountError::Expired),
    }
}

/// The account operations the commands drive.
pub trait AccountPort {
    /// The stored token, empty when signed out.
    fn current_token(&self) -> String;
    /// Why a stored token could not be used, when that reason matters to the
    /// person; `None` when nothing is wrong.
    fn token_problem(&self) -> Option<String> {
        None
    }
    /// Resolves the token's owner.
    fn me(&mut self, token: &str) -> Result<AccountUser, AccountError>;
    /// Opens a device sign-in.
    fn start_device(&mut self) -> Result<DeviceGrant, AccountError>;
    /// Waits for the person to approve, polling the token endpoint.
    fn wait_for_approval(
        &mut self,
        grant: &DeviceGrant,
    ) -> Result<(String, Option<AccountUser>), AccountError>;
    /// Stores the token; answers where it was stored, empty when nowhere.
    fn save_token(&mut self, token: &str) -> Result<String, AccountError>;
    /// Revokes the session remotely, if it can; failing that is not an error.
    fn revoke_token(&mut self, token: &str);
    /// Removes the stored token.
    fn clear_token(&mut self) -> Result<(), AccountError>;
}

/// Rendered command result: the two streams and the status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountOutcome {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

impl AccountOutcome {
    fn ok(stdout: String) -> Self {
        Self {
            stdout,
            stderr: String::new(),
            code: exit_codes::SUCCESS,
        }
    }

    fn fail(stderr: String) -> Self {
        Self {
            stdout: String::new(),
            stderr,
            code: exit_codes::RUNTIME_FAILURE,
        }
    }
}

fn unexpected(command: &str, extra: &str) -> AccountOutcome {
    let msg = ACCOUNT_UNEXPECTED_ARG
        .replace("%s", command)
        .replace("%q", &format!("{extra:?}"));
    AccountOutcome {
        stdout: String::new(),
        stderr: format!("{msg}\n"),
        code: exit_codes::USAGE,
    }
}

/// `loginCommand`: already-signed-in short circuit, then the device grant, the
/// waiting prompt, and a token stored only after approval.
pub fn login(args: &[String], port: &mut dyn AccountPort) -> AccountOutcome {
    login_into(args, port, &mut |_| {})
}

/// [`login`] with every stdout chunk handed to `emit` as it happens. The
/// returned `stdout` is the concatenation of those chunks, so a caller that
/// streamed must not print it again.
pub fn login_into(
    args: &[String],
    port: &mut dyn AccountPort,
    emit: &mut dyn FnMut(&str),
) -> AccountOutcome {
    if let Some(extra) = args.first() {
        return unexpected("login", extra);
    }
    let token = port.current_token();
    if !token.is_empty()
        && let Ok(user) = port.me(&token)
    {
        let stdout = format!(
            "Already signed in as {} <{}>.\nRun `reasonix logout` first to sign in as someone else.\n",
            user.label(),
            user.email
        );
        emit(&stdout);
        return AccountOutcome::ok(stdout);
    }
    let mut stderr = String::new();
    if token.is_empty()
        && let Some(problem) = port.token_problem()
    {
        stderr = format!("login: {problem}; signing in again replaces it.\n");
    }
    let grant = match port.start_device() {
        Ok(grant) => grant,
        Err(err) => return AccountOutcome::fail(format!("login: {err}\n")),
    };
    let mut stdout = format!(
        "Open {} and enter this code:\n\n    {}\n\n",
        grant.verification_uri, grant.user_code
    );
    stdout.push_str("Waiting for approval… (Ctrl+C to cancel)\n");
    emit(&stdout);

    let (token, user) = match port.wait_for_approval(&grant) {
        Ok(approved) => approved,
        Err(AccountError::Cancelled) => {
            return AccountOutcome {
                stdout,
                stderr: format!("{LOGIN_CANCELLED}\n"),
                code: exit_codes::LOGIN_CANCELLED,
            };
        }
        Err(err) => {
            return AccountOutcome {
                stdout,
                stderr: format!("login: {err}\n"),
                code: exit_codes::RUNTIME_FAILURE,
            };
        }
    };
    let stored = match port.save_token(&token) {
        Ok(path) => path,
        Err(err) => {
            return AccountOutcome {
                stdout,
                stderr: format!("login: signed in but could not store the token: {err}\n"),
                code: exit_codes::RUNTIME_FAILURE,
            };
        }
    };
    let who = match user {
        Some(user) => format!("{} <{}>", user.label(), user.email),
        None => "your account".to_owned(),
    };
    stdout.push_str(&format!("Signed in as {who}\n"));
    if !stored.is_empty() {
        stdout.push_str(&format!("Token stored in {stored}\n"));
    }
    emit(&format!("Signed in as {who}\n"));
    if !stored.is_empty() {
        emit(&format!("Token stored in {stored}\n"));
    }
    AccountOutcome {
        stdout,
        stderr,
        code: exit_codes::SUCCESS,
    }
}

/// `whoamiCommand`: a dead service must not read as a signed-out account.
pub fn whoami(args: &[String], port: &mut dyn AccountPort) -> AccountOutcome {
    if let Some(extra) = args.first() {
        return unexpected("whoami", extra);
    }
    let token = port.current_token();
    if token.is_empty() {
        if let Some(problem) = port.token_problem() {
            return AccountOutcome::fail(format!(
                "whoami: {problem}\nRun `reasonix login` to sign in again.\n"
            ));
        }
        return AccountOutcome::fail(
            "Not signed in. Run `reasonix login` — only needed for the forum and crash follow-ups.\n"
                .to_owned(),
        );
    }
    match port.me(&token) {
        Ok(user) => {
            let mut stdout = format!("{} <{}>\n", user.label(), user.email);
            let handle = user.handle.trim();
            if !handle.is_empty() && handle != user.label() {
                stdout.push_str(&format!("Handle: {handle}\n"));
            }
            AccountOutcome::ok(stdout)
        }
        Err(AccountError::Unauthorized) => AccountOutcome::fail(
            "Your session has expired. Run `reasonix login` again.\n".to_owned(),
        ),
        Err(AccountError::Unreachable(err)) => AccountOutcome::fail(format!(
            "whoami: cannot reach the identity service: {err}\n"
        )),
        Err(err) => AccountOutcome::fail(format!("whoami: {err}\n")),
    }
}

/// [`whoami`] / [`logout`] with their stdout handed to `emit`; `login` streams
/// through [`login_into`] instead.
pub fn whoami_into(
    args: &[String],
    port: &mut dyn AccountPort,
    emit: &mut dyn FnMut(&str),
) -> AccountOutcome {
    let outcome = whoami(args, port);
    emit(&outcome.stdout);
    outcome
}

/// [`logout`] with its stdout handed to `emit`.
pub fn logout_into(
    args: &[String],
    port: &mut dyn AccountPort,
    emit: &mut dyn FnMut(&str),
) -> AccountOutcome {
    let outcome = logout(args, port);
    emit(&outcome.stdout);
    outcome
}

/// `logoutCommand`: revoking remotely is best effort, clearing locally is not.
pub fn logout(args: &[String], port: &mut dyn AccountPort) -> AccountOutcome {
    if let Some(extra) = args.first() {
        return unexpected("logout", extra);
    }
    let token = port.current_token();
    if token.is_empty() {
        return AccountOutcome::ok("Not signed in.\n".to_owned());
    }
    port.revoke_token(&token);
    match port.clear_token() {
        Ok(()) => AccountOutcome::ok(
            "Signed out. Sessions, memory and configuration are untouched.\n".to_owned(),
        ),
        Err(err) => AccountOutcome::fail(format!("logout: {err}\n")),
    }
}

/// The process entry for `login` / `whoami` / `logout`: builds the real port,
/// arms the interrupt watcher for `login`, and streams stdout through `emit`.
pub fn execute(command: &str, setup: &AccountSetup, emit: &mut dyn FnMut(&str)) -> AccountOutcome {
    let mut port = match DeviceAccount::new(setup) {
        Ok(port) => port,
        Err(err) => return AccountOutcome::fail(format!("{command}: {err}\n")),
    };
    match command {
        "login" => {
            port.watch_interrupt();
            login_into(&[], &mut port, emit)
        }
        "whoami" => whoami_into(&[], &mut port, emit),
        "logout" => logout_into(&[], &mut port, emit),
        other => AccountOutcome::fail(format!("{other}: unknown account command\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakePort {
        token: String,
        problem: Option<String>,
        me_result: Option<Result<AccountUser, AccountError>>,
        grant: Option<DeviceGrant>,
        wait_result: Option<Result<(String, Option<AccountUser>), AccountError>>,
        save_result: Option<Result<String, AccountError>>,
        clear_result: Option<Result<(), AccountError>>,
        revoked: Vec<String>,
    }

    impl AccountPort for FakePort {
        fn current_token(&self) -> String {
            self.token.clone()
        }
        fn token_problem(&self) -> Option<String> {
            self.problem.clone()
        }
        fn me(&mut self, _: &str) -> Result<AccountUser, AccountError> {
            match self.me_result.clone() {
                Some(result) => result,
                None => Err(AccountError::Unauthorized),
            }
        }
        fn start_device(&mut self) -> Result<DeviceGrant, AccountError> {
            self.grant
                .clone()
                .ok_or(AccountError::Unreachable("no device endpoint".to_owned()))
        }
        fn wait_for_approval(
            &mut self,
            _: &DeviceGrant,
        ) -> Result<(String, Option<AccountUser>), AccountError> {
            self.wait_result
                .clone()
                .unwrap_or_else(|| Err(AccountError::Unreachable("no token".to_owned())))
        }
        fn save_token(&mut self, _: &str) -> Result<String, AccountError> {
            self.save_result
                .clone()
                .unwrap_or_else(|| Ok(String::new()))
        }
        fn revoke_token(&mut self, token: &str) {
            self.revoked.push(token.to_owned());
        }
        fn clear_token(&mut self) -> Result<(), AccountError> {
            self.clear_result.clone().unwrap_or(Ok(()))
        }
    }

    fn grant() -> DeviceGrant {
        DeviceGrant {
            device_code: "device".to_owned(),
            user_code: "ABCD-1234".to_owned(),
            verification_uri: "https://id.reasonix.io/device".to_owned(),
            interval_seconds: 5,
            expires_in_seconds: 900,
        }
    }

    fn user() -> AccountUser {
        AccountUser {
            display_name: "Ada".to_owned(),
            handle: "ada".to_owned(),
            email: "ada@example.com".to_owned(),
        }
    }

    #[test]
    fn login_cancelled_answers_130_with_the_cancelled_message() {
        let mut port = FakePort {
            grant: Some(grant()),
            wait_result: Some(Err(AccountError::Cancelled)),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 130);
        assert_eq!(out.stderr, format!("{LOGIN_CANCELLED}\n"));
        assert!(out.stdout.contains("ABCD-1234"), "{}", out.stdout);
        assert!(
            out.stdout
                .contains("Waiting for approval… (Ctrl+C to cancel)"),
            "{}",
            out.stdout
        );
    }

    #[test]
    fn login_reports_the_starting_prompt_and_the_stored_path() {
        let mut port = FakePort {
            grant: Some(grant()),
            wait_result: Some(Ok(("token".to_owned(), Some(user())))),
            save_result: Some(Ok("/home/ada/.reasonix/account.json".to_owned())),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 0);
        assert_eq!(
            out.stdout,
            "Open https://id.reasonix.io/device and enter this code:\n\n    ABCD-1234\n\n\
             Waiting for approval… (Ctrl+C to cancel)\n\
             Signed in as Ada <ada@example.com>\n\
             Token stored in /home/ada/.reasonix/account.json\n"
        );
        assert!(out.stderr.is_empty());
    }

    #[test]
    fn login_without_a_user_still_answers_your_account() {
        let mut port = FakePort {
            grant: Some(grant()),
            wait_result: Some(Ok(("token".to_owned(), None))),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 0);
        assert!(
            out.stdout.ends_with("Signed in as your account\n"),
            "{}",
            out.stdout
        );
    }

    #[test]
    fn an_existing_session_short_circuits_the_grant() {
        let mut port = FakePort {
            token: "token".to_owned(),
            me_result: Some(Ok(user())),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 0);
        assert_eq!(
            out.stdout,
            "Already signed in as Ada <ada@example.com>.\n\
             Run `reasonix logout` first to sign in as someone else.\n"
        );
    }

    #[test]
    fn a_token_that_cannot_be_stored_is_a_runtime_failure() {
        let mut port = FakePort {
            grant: Some(grant()),
            wait_result: Some(Ok(("token".to_owned(), None))),
            save_result: Some(Err(AccountError::Failed("disk full".to_owned()))),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 1);
        assert_eq!(
            out.stderr,
            "login: signed in but could not store the token: disk full\n"
        );
    }

    #[test]
    fn whoami_keeps_expired_and_unreachable_apart() {
        let mut port = FakePort {
            token: "token".to_owned(),
            me_result: Some(Err(AccountError::Unauthorized)),
            ..FakePort::default()
        };
        assert_eq!(
            whoami(&[], &mut port).stderr,
            "Your session has expired. Run `reasonix login` again.\n"
        );

        let mut port = FakePort {
            token: "token".to_owned(),
            me_result: Some(Err(AccountError::Unreachable(
                "connection refused".to_owned(),
            ))),
            ..FakePort::default()
        };
        assert_eq!(
            whoami(&[], &mut port).stderr,
            "whoami: cannot reach the identity service: connection refused\n"
        );

        let mut signed_out = FakePort::default();
        let out = whoami(&[], &mut signed_out);
        assert_eq!(out.code, 1);
        assert!(out.stderr.starts_with("Not signed in."), "{}", out.stderr);
    }

    #[test]
    fn whoami_prints_the_handle_only_when_it_differs_from_the_label() {
        let mut port = FakePort {
            token: "token".to_owned(),
            me_result: Some(Ok(AccountUser {
                display_name: String::new(),
                handle: "ada".to_owned(),
                email: "ada@example.com".to_owned(),
            })),
            ..FakePort::default()
        };
        assert_eq!(whoami(&[], &mut port).stdout, "ada <ada@example.com>\n");

        let mut port = FakePort {
            token: "token".to_owned(),
            me_result: Some(Ok(user())),
            ..FakePort::default()
        };
        assert_eq!(
            whoami(&[], &mut port).stdout,
            "Ada <ada@example.com>\nHandle: ada\n"
        );
    }

    #[test]
    fn logout_revokes_before_clearing_and_tolerates_a_dead_service() {
        let mut port = FakePort {
            token: "token".to_owned(),
            ..FakePort::default()
        };
        let out = logout(&[], &mut port);
        assert_eq!(out.code, 0);
        assert_eq!(port.revoked, vec!["token".to_owned()]);
        assert_eq!(
            out.stdout,
            "Signed out. Sessions, memory and configuration are untouched.\n"
        );

        let mut signed_out = FakePort::default();
        assert_eq!(logout(&[], &mut signed_out).stdout, "Not signed in.\n");

        let mut broken = FakePort {
            token: "token".to_owned(),
            clear_result: Some(Err(AccountError::Failed("permission denied".to_owned()))),
            ..FakePort::default()
        };
        let out = logout(&[], &mut broken);
        assert_eq!(out.code, 1);
        assert_eq!(out.stderr, "logout: permission denied\n");
    }

    #[test]
    fn unexpected_arguments_are_usage_errors_on_the_command_name() {
        for (command, outcome) in [
            (
                "login",
                login(&["extra".to_owned()], &mut FakePort::default()),
            ),
            (
                "whoami",
                whoami(&["extra".to_owned()], &mut FakePort::default()),
            ),
            (
                "logout",
                logout(&["extra".to_owned()], &mut FakePort::default()),
            ),
        ] {
            assert_eq!(outcome.code, 2, "{command}");
            assert_eq!(
                outcome.stderr,
                format!("{command}: unexpected argument \"extra\"\n")
            );
        }
    }

    #[test]
    fn poll_decisions_honour_the_interval_and_slow_down() {
        assert_eq!(next_poll(PollResponse::Pending, 0), PollAction::RetryIn(1));
        assert_eq!(next_poll(PollResponse::Pending, 7), PollAction::RetryIn(7));
        assert_eq!(
            next_poll(PollResponse::SlowDown, 5),
            PollAction::RetryIn(10)
        );
        assert_eq!(
            next_poll(
                PollResponse::Approved {
                    token: "t".to_owned(),
                    user: None
                },
                5
            ),
            PollAction::Done("t".to_owned(), None)
        );
        assert_eq!(
            next_poll(PollResponse::Expired, 5),
            PollAction::Stop(AccountError::Expired)
        );
        assert!(matches!(
            next_poll(PollResponse::Denied, 5),
            PollAction::Stop(AccountError::Failed(_))
        ));
    }

    #[test]
    fn login_into_emits_exactly_the_rendered_stdout_in_order() {
        let mut port = FakePort {
            grant: Some(grant()),
            wait_result: Some(Ok(("token".to_owned(), Some(user())))),
            save_result: Some(Ok("/home/ada/.reasonix/account.json".to_owned())),
            ..FakePort::default()
        };
        let mut chunks: Vec<String> = Vec::new();
        let out = login_into(&[], &mut port, &mut |text| chunks.push(text.to_owned()));
        assert_eq!(chunks.concat(), out.stdout);
        let prompt = chunks
            .iter()
            .position(|chunk| chunk.contains("ABCD-1234"))
            .expect("the approval code is emitted");
        let done = chunks
            .iter()
            .position(|chunk| chunk.contains("Signed in as"))
            .expect("the outcome is emitted");
        assert!(prompt < done, "the code must reach the terminal first");
    }

    #[test]
    fn an_unusable_token_file_warns_then_signs_in() {
        let mut port = FakePort {
            problem: Some("the stored session file is not a token file".to_owned()),
            grant: Some(grant()),
            wait_result: Some(Ok(("token".to_owned(), None))),
            ..FakePort::default()
        };
        let out = login(&[], &mut port);
        assert_eq!(out.code, 0);
        assert_eq!(
            out.stderr,
            "login: the stored session file is not a token file; signing in again replaces it.\n"
        );
        assert!(
            out.stdout.starts_with("Open https://id.reasonix.io/device"),
            "{}",
            out.stdout
        );
    }

    #[test]
    fn whoami_reports_an_unusable_token_file_instead_of_signed_out() {
        let mut port = FakePort {
            problem: Some("the stored session file is not a token file".to_owned()),
            ..FakePort::default()
        };
        let out = whoami(&[], &mut port);
        assert_eq!(out.code, 1);
        assert_eq!(
            out.stderr,
            "whoami: the stored session file is not a token file\n\
             Run `reasonix login` to sign in again.\n"
        );
        assert!(!out.stderr.starts_with("Not signed in."), "{}", out.stderr);
    }
}
