//! The russh-backed connector: the production half of the dial seam. The host
//! key policy answers every `check_server_key`, authentication follows the
//! transport-agnostic plan, and a jump transport rides a direct-tcpip channel
//! of the previous hop's session.

use std::sync::Arc;
use std::time::Duration;

use russh::client::Handle;
use russh::keys::agent::AgentIdentity;
use russh::keys::{Algorithm, HashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, MethodSet, client};

use crate::agent::{self, AgentFailure};
use crate::auth::{self, AuthMethodPlan, AuthOptions};
use crate::dial::{
    ByteStream, CloseFuture, ConnectFuture, Connector, EstablishedSession, HopTransport,
    OpenStreamFuture, SubsystemFuture,
};
use crate::error::{AuthError, DialError, HostKeyError, HostKeyRejected, SubsystemError};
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

/// The handshake handler: it verifies a server's key through the policy's
/// callback and answers nothing else. Public because the session seam lends the
/// handle it types; its state stays private, so a caller may open channels and
/// cannot widen what a key is checked against.
pub struct HostKeyHandler {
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

/// The handle an established session holds. russh's `Handle` is `Send` but not
/// `Sync`, so the mutex is what lets the seam lend it: the lock covers a channel
/// open, never a channel's life.
// Go: client.go:54, handed out by Client.SSH at client.go:168.
pub type SessionHandle = tokio::sync::Mutex<Handle<HostKeyHandler>>;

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
    Rejected { remaining: Vec<String> },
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
    // The `none` request goes out on every dial, before anything configured:
    // it is a transport probe, not an `AuthMethodPlan` arm. Go seeds the
    // attempt list with it (x/crypto ssh/client_auth.go:71-79).
    let probe = handle
        .authenticate_none(&host.user)
        .await
        .map(auth_outcome)
        .map_err(|error| DialError::Handshake {
            host: label.clone(),
            message: format!("{error}"),
        })?;
    let mut remaining = match probe {
        AuthOutcome::Accepted => return Ok(()),
        AuthOutcome::Rejected { remaining } => remaining,
    };
    // A disabled agent is not looked for at all, so the fixed Windows pipe is
    // never knocked on for a dial that would not use it.
    let named = if auth.disable_agent() {
        None
    } else {
        agent::target_for(host)
    };
    let plan = auth::build_auth_plan(host, auth, named).map_err(|source| DialError::Auth {
        host: label.clone(),
        source,
    })?;
    let mut dead_agent: Option<(String, AgentFailure)> = None;
    for method in plan {
        let outcome = match method {
            AuthMethodPlan::Agent { target } => match agent_auth(handle, host, &target).await {
                Ok(outcome) => Ok(outcome),
                // A broken agent costs the public-key source rather than the
                // dial; the other methods are still tried and the reason is
                // kept for whatever answer the dial ends on.
                Err(source) => {
                    dead_agent = Some((target.endpoint.0.clone(), source));
                    Ok(AuthOutcome::Rejected {
                        remaining: Vec::new(),
                    })
                }
            },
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
    let source = match dead_agent {
        // An exhausted dial says what happened to the source that should not
        // have needed a prompt at all, rather than only that every method was
        // rejected.
        Some((endpoint, reason)) => AuthError::Agent { endpoint, reason },
        None => AuthError::AllRejected {
            host: label.clone(),
            remaining,
        },
    };
    Err(DialError::Auth {
        host: label.clone(),
        source,
    })
}

/// Offers the agent's own keys, in its order, and never a key it does not
/// hold. An agent holding nothing is a rejection, not a failure: the identity
/// files are still tried.
async fn agent_auth(
    handle: &mut Handle<HostKeyHandler>,
    host: &ResolvedHost,
    target: &agent::Target,
) -> Result<AuthOutcome, AgentFailure> {
    let mut client = agent::connect(&target.endpoint).await?;
    let held = agent::identities(&mut client).await?;
    let asked = agent::offered(&held, target);
    let mut outcome = AuthOutcome::Rejected {
        remaining: Vec::new(),
    };
    for identity in asked {
        let key = identity.public_key();
        let hash_alg = hash_alg_for(key.algorithm());
        let result = match identity {
            AgentIdentity::Certificate { certificate, .. } => {
                handle
                    .authenticate_certificate_with(
                        host.user.clone(),
                        certificate.clone(),
                        hash_alg,
                        &mut client,
                    )
                    .await
            }
            AgentIdentity::PublicKey { .. } => {
                handle
                    .authenticate_publickey_with(
                        host.user.clone(),
                        (*key).clone(),
                        hash_alg,
                        &mut client,
                    )
                    .await
            }
        };
        outcome = match result {
            Ok(result) => auth_outcome(result),
            // russh would let the next method run after a signer error; the
            // reference stops with it, naming the key the agent refused.
            Err(error) => {
                return Err(AgentFailure::Sign {
                    key: agent::label(&key),
                    message: format!("{error}"),
                });
            }
        };
        if matches!(outcome, AuthOutcome::Accepted) {
            return Ok(outcome);
        }
    }
    Ok(outcome)
}

/// RSA signs with SHA-2; every other algorithm takes the protocol default.
fn hash_alg_for(algorithm: Algorithm) -> Option<HashAlg> {
    match algorithm {
        Algorithm::Rsa { .. } => Some(HashAlg::Sha256),
        _ => None,
    }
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
    let hash_alg = hash_alg_for(key.algorithm());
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
        remaining: Vec::new(),
    })
}

fn remaining_names(methods: &MethodSet) -> Vec<String> {
    methods
        .iter()
        .map(<&'static str>::from)
        .map(String::from)
        .collect()
}

/// One authenticated russh session. The next hop's transport is a direct-tcpip
/// channel through this session; closing sends a disconnect.
struct RusshSession {
    handle: SessionHandle,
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

    fn ssh(&self) -> Option<&SessionHandle> {
        Some(&self.handle)
    }

    fn subsystem<'a>(&'a self, name: &'a str) -> SubsystemFuture<'a> {
        let name = name.to_string();
        Box::pin(async move {
            // The lock covers the channel open alone, as in `SshRunner`, so a
            // claimed subsystem never holds the connection hostage to its own life.
            let mut channel = {
                let handle = self.handle.lock().await;
                handle
                    .channel_open_session()
                    .await
                    .map_err(|error| subsystem_transport(&name, &error))?
            };
            channel
                .request_subsystem(true, name.as_str())
                .await
                .map_err(|error| subsystem_transport(&name, &error))?;
            match channel.wait().await {
                Some(ChannelMsg::Success) => {
                    Ok(Box::new(channel.into_stream()) as Box<dyn ByteStream>)
                }
                Some(ChannelMsg::Failure) => Err(SubsystemError::Refused { name }),
                Some(other) => Err(SubsystemError::Transport {
                    name,
                    message: format!("the channel answered the claim with {other:?}"),
                }),
                None => Err(SubsystemError::Transport {
                    name,
                    message: "the channel closed before answering the claim".to_string(),
                }),
            }
        })
    }
}

fn subsystem_transport(name: &str, source: &russh::Error) -> SubsystemError {
    SubsystemError::Transport {
        name: name.to_string(),
        message: source.to_string(),
    }
}
