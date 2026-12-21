//! The russh-backed connector: the production half of the dial seam. The host
//! key policy answers every `check_server_key`, authentication follows the
//! transport-agnostic plan, and a jump transport rides a direct-tcpip channel
//! of the previous hop's session.

use std::sync::Arc;
use std::time::Duration;

use russh::client::Handle;
use russh::keys::{Algorithm, HashAlg, PublicKeyOrCertificate};
use russh::{MethodSet, client};

use crate::auth::{self, AuthMethodPlan, AuthOptions};
use crate::dial::{
    ByteStream, CloseFuture, ConnectFuture, Connector, EstablishedSession, HopTransport,
    OpenStreamFuture,
};
use crate::error::{AuthError, DialError, HostKeyError, HostKeyRejected};
use crate::host::ResolvedHost;
use crate::knownhosts::{HostKeyCallback, HostKeyPolicy, SshKeyData};

/// What the handshake handler can fail with: the policy's typed refusal, or
/// the transport's own error. `russh::client::Handler::Error` requires
/// `From<russh::Error>`.
#[derive(Debug, thiserror::Error)]
pub enum HandlerError {
    #[error(transparent)]
    HostKey(#[from] HostKeyError),
    #[error(transparent)]
    Transport(#[from] russh::Error),
}

/// The keyboard-interactive loop is bounded so a server that never stops
/// asking cannot outwait the dial.
const KEYBOARD_INTERACTIVE_LIMIT: usize = 8;

struct HostKeyHandler {
    address: String,
    callback: Arc<HostKeyCallback>,
}

impl client::Handler for HostKeyHandler {
    type Error = HandlerError;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let data = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => SshKeyData {
                algorithm: key.algorithm().as_str().to_string(),
                blob: key.to_bytes().map_err(|error| HostKeyError::Load {
                    message: format!("encode the presented host key: {error}"),
                })?,
            },
            // Host certificates are not verified by this slice; refusing them
            // is the fail-closed answer.
            PublicKeyOrCertificate::Certificate(_) => {
                return Err(HostKeyError::Rejected(HostKeyRejected {
                    host: self.address.clone(),
                    detail: Some("host certificates are not verified by this client".to_string()),
                })
                .into());
            }
        };
        self.callback.verify(&self.address, &self.address, &data)?;
        Ok(true)
    }
}

/// Establishes SSH sessions with russh.
#[derive(Clone, Default)]
pub struct RusshConnector;

impl Connector for RusshConnector {
    fn connect<'a>(
        &'a self,
        transport: HopTransport<'a>,
        host: &'a ResolvedHost,
        auth: &'a AuthOptions,
        host_keys: &'a HostKeyPolicy,
        timeout: Duration,
    ) -> ConnectFuture<'a> {
        Box::pin(async move {
            let (previous, address) = match transport {
                HopTransport::Direct { address } => (None, address),
                HopTransport::Through(previous, address) => (Some(previous), address),
            };
            // The known_hosts load happens before any bytes are sent: corrupt
            // system or marker lines fail the dial closed.
            let callback = Arc::new(host_keys.callback(&host.label())?);
            let handler = HostKeyHandler {
                address: address.to_string(),
                callback,
            };
            let config = client_config();
            let timeout = if timeout.is_zero() {
                crate::dial::DEFAULT_DIAL_TIMEOUT
            } else {
                timeout
            };
            let established = tokio::time::timeout(timeout, async {
                let mut handle = match previous {
                    None => client::connect(config, address, handler)
                        .await
                        .map_err(|error| map_handler_error(error, address))?,
                    Some(previous) => {
                        let stream = previous.open_stream(address).await?;
                        client::connect_stream(config, stream, handler)
                            .await
                            .map_err(|error| map_handler_error(error, address))?
                    }
                };
                authenticate(&mut handle, host, auth).await?;
                Ok::<_, DialError>(handle)
            })
            .await
            .map_err(|_| DialError::Timeout { host: host.label() })??;
            Ok(Arc::new(RusshSession {
                handle: tokio::sync::Mutex::new(established),
            }) as Arc<dyn EstablishedSession>)
        })
    }
}

fn map_handler_error(error: HandlerError, host: &str) -> DialError {
    match error {
        HandlerError::HostKey(source) => DialError::HostKey(source),
        HandlerError::Transport(message) => DialError::Handshake {
            host: host.to_string(),
            message: format!("{message}"),
        },
    }
}

fn client_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        nodelay: true,
        ..Default::default()
    })
}

/// Whether one authentication step was accepted, and what the server said it
/// would still take when it was not.
enum AuthOutcome {
    Accepted,
    Rejected { remaining: String },
}

/// Applies the authentication plan in order, stopping at the first accepted
/// method. A rejected password invalidates its cached value so a retry asks
/// again instead of replaying a wrong secret.
async fn authenticate(
    handle: &mut Handle<HostKeyHandler>,
    host: &ResolvedHost,
    auth: &AuthOptions,
) -> Result<(), DialError> {
    let label = host.label();
    let plan = auth::build_auth_plan(host, auth).map_err(|source| DialError::Auth {
        host: label.clone(),
        source,
    })?;
    let mut remaining = String::new();
    for method in plan {
        let outcome = match method {
            AuthMethodPlan::PrivateKey { path, encrypted } => {
                public_key_auth(handle, host, auth, &path, encrypted).await
            }
            AuthMethodPlan::Password => {
                let password = auth
                    .resolve_password(&label)
                    .map_err(|source| DialError::Auth {
                        host: label.clone(),
                        source,
                    })?;
                let outcome = handle
                    .authenticate_password(&host.user, &password)
                    .await
                    .map(auth_outcome)
                    .map_err(|error| DialError::Handshake {
                        host: label.clone(),
                        message: format!("{error}"),
                    });
                auth.forget_password();
                outcome
            }
            AuthMethodPlan::KeyboardInteractivePassword => {
                keyboard_interactive_auth(handle, host, auth).await
            }
        };
        match outcome {
            Ok(AuthOutcome::Accepted) => return Ok(()),
            Ok(AuthOutcome::Rejected { remaining: later }) => remaining = later,
            Err(error) => return Err(error),
        }
    }
    Err(DialError::Auth {
        host: label.clone(),
        source: AuthError::AllRejected {
            host: label,
            remaining: if remaining.is_empty() {
                "none reported".to_string()
            } else {
                remaining
            },
        },
    })
}

async fn public_key_auth(
    handle: &mut Handle<HostKeyHandler>,
    host: &ResolvedHost,
    auth: &AuthOptions,
    path: &str,
    encrypted: bool,
) -> Result<AuthOutcome, DialError> {
    let label = host.label();
    let key = if encrypted {
        let pass = auth
            .resolve_passphrase(&label, path)
            .map_err(|source| DialError::Auth {
                host: label.clone(),
                source,
            })?;
        russh::keys::load_secret_key(path, Some(&pass))
    } else {
        russh::keys::load_secret_key(path, None)
    };
    let key = key.map_err(|error| DialError::Auth {
        host: label.clone(),
        source: if encrypted {
            auth.forget_passphrase(path);
            AuthError::KeyDecrypt {
                path: path.to_string(),
                message: format!("{error}"),
            }
        } else {
            AuthError::KeyLoad {
                path: path.to_string(),
                message: format!("{error}"),
            }
        },
    })?;
    // An RSA key signs with SHA-2; every other algorithm ignores the hash.
    let hash_alg = match key.algorithm() {
        Algorithm::Rsa { .. } => Some(HashAlg::Sha256),
        _ => None,
    };
    let with_hash = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg);
    handle
        .authenticate_publickey(&host.user, with_hash)
        .await
        .map(auth_outcome)
        .map_err(|error| DialError::Handshake {
            host: label.clone(),
            message: format!("{error}"),
        })
}

/// One auth round trip: the wire result projected onto the local outcome.
fn auth_outcome(result: russh::client::AuthResult) -> AuthOutcome {
    match result {
        russh::client::AuthResult::Success => AuthOutcome::Accepted,
        russh::client::AuthResult::Failure {
            remaining_methods, ..
        } => AuthOutcome::Rejected {
            remaining: remaining_names(&remaining_methods),
        },
    }
}

async fn keyboard_interactive_auth(
    handle: &mut Handle<HostKeyHandler>,
    host: &ResolvedHost,
    auth: &AuthOptions,
) -> Result<AuthOutcome, DialError> {
    let label = host.label();
    let mut response = Some(
        handle
            .authenticate_keyboard_interactive_start(&host.user, None)
            .await
            .map_err(|error| DialError::Handshake {
                host: label.clone(),
                message: format!("{error}"),
            })?,
    );
    for _ in 0..KEYBOARD_INTERACTIVE_LIMIT {
        match response.take().unwrap() {
            russh::client::KeyboardInteractiveAuthResponse::Success => {
                return Ok(AuthOutcome::Accepted);
            }
            russh::client::KeyboardInteractiveAuthResponse::Failure {
                remaining_methods, ..
            } => {
                return Ok(AuthOutcome::Rejected {
                    remaining: remaining_names(&remaining_methods),
                });
            }
            russh::client::KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                // Never copy a password into an echoed, OTP, or multi-question
                // prompt; only the common single hidden-password challenge is
                // supported, and anything else fails closed.
                if prompts.len() != 1 || prompts[0].echo {
                    return Err(DialError::Auth {
                        host: label.clone(),
                        source: AuthError::UnsupportedChallenge {
                            host: label.clone(),
                        },
                    });
                }
                let password = auth
                    .resolve_password(&label)
                    .map_err(|source| DialError::Auth {
                        host: label.clone(),
                        source,
                    })?;
                auth.forget_password();
                response = Some(
                    handle
                        .authenticate_keyboard_interactive_respond(vec![password])
                        .await
                        .map_err(|error| DialError::Handshake {
                            host: label.clone(),
                            message: format!("{error}"),
                        })?,
                );
            }
        }
    }
    Ok(AuthOutcome::Rejected {
        remaining: String::new(),
    })
}

fn remaining_names(methods: &MethodSet) -> String {
    methods
        .iter()
        .map(<&'static str>::from)
        .collect::<Vec<_>>()
        .join(",")
}

/// One authenticated russh session. The next hop's transport is a direct-tcpip
/// channel through this session; closing sends a disconnect.
struct RusshSession {
    handle: tokio::sync::Mutex<Handle<HostKeyHandler>>,
}

impl EstablishedSession for RusshSession {
    fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
        Box::pin(async move {
            let (host_name, port) = crate::knownhosts::split_host_port(address);
            let port: u32 = if port.is_empty() {
                22
            } else {
                port.parse::<u32>().map_err(|_| DialError::Connect {
                    host: address.to_string(),
                    message: "invalid port in forwarded address".to_string(),
                })?
            };
            let handle = self.handle.lock().await;
            let channel = handle
                .channel_open_direct_tcpip(&host_name, port, "reasonix", 0)
                .await
                .map_err(|error| DialError::Connect {
                    host: address.to_string(),
                    message: format!("{error}"),
                })?;
            Ok(Box::new(channel.into_stream()) as Box<dyn ByteStream>)
        })
    }

    fn close<'a>(&'a self) -> CloseFuture<'a> {
        Box::pin(async move {
            let handle = self.handle.lock().await;
            let _ = handle
                .disconnect(russh::Disconnect::ByApplication, "", "")
                .await;
            // Drop the handle even if the disconnect could not be sent; the
            // session task closes the transport when its sender goes away.
        })
    }
}
