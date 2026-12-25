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
use tokio::sync::watch;

use crate::agent::{self, AgentFailure};
use crate::auth::{self, AuthMethodPlan, AuthOptions};
use crate::dial::{
    ByteStream, CloseFuture, ConnectFuture, Connector, EstablishedSession, HopTransport,
    KeepaliveFuture, LostFuture, OpenStreamFuture, SubsystemFuture,
};
use crate::error::{
    AuthError, DialError, HostKeyError, HostKeyRejected, KeepaliveMiss, SubsystemError,
};
use crate::forward::{
    AcceptFuture, ChannelInbox, ForwardError, InboundQueue, ListenFuture, RemoteListener,
};
use crate::host::ResolvedHost;
use crate::keepalive::REQUEST as KEEPALIVE_REQUEST;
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
/// callback, routes inbound forwarded-tcpip channels to the session's inbox, and
/// answers nothing else. Public because the session seam lends the handle it
/// types; its state stays private, so a caller may open channels and cannot
/// widen what a key is checked against.
pub struct HostKeyHandler {
    address: String,
    callback: Arc<HostKeyCallback>,
    forwarded: Arc<ChannelInbox>,
    /// Set once russh's session loop exits, which is the crate's only event-shaped
    /// answer to "did the transport end".
    liveness: watch::Sender<bool>,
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

    /// The `-R` inbound half: a channel the far side opened for one of our
    /// granted binds goes to that listener's queue; anything else is rejected,
    /// because russh's default would silently accept and drop it.
    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let key = format!("{connected_address}:{connected_port}");
        if self.forwarded.route(&key, Box::new(channel.into_stream())) {
            reply.accept().await;
            Ok(())
        } else {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            Ok(())
        }
    }

    /// russh calls this on every post-handshake exit, so it is the closest thing
    /// to Go's `cl.Wait()` returning (client.go:501). The error arm must still
    /// return it, or the join handle loses the reason.
    async fn disconnected(
        &mut self,
        reason: client::DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        let _ = self.liveness.send(true);
        match reason {
            client::DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            client::DisconnectReason::Error(error) => Err(error),
        }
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
            // The recorded-key order is read while known_hosts is in hand,
            // before the handshake takes the callback that answers
            // `check_server_key`.
            let key_order = callback.host_key_algorithms(address);
            let inbox = Arc::new(ChannelInbox::new());
            let (liveness, gone) = watch::channel(false);
            let handler = HostKeyHandler {
                address: address.to_string(),
                callback,
                forwarded: Arc::clone(&inbox),
                liveness,
            };
            let config = client_config(key_order);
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
                handle: Arc::new(tokio::sync::Mutex::new(established)),
                inbox,
                gone,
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

fn client_config(key_order: Vec<Algorithm>) -> Arc<client::Config> {
    // Go's `ssh.ClientConfig.HostKeyAlgorithms`: the order the handshake offers,
    // taken from the recorded host key's algorithm. An empty order leaves
    // russh's default key list standing.
    let mut preferred = russh::Preferred::default();
    if !key_order.is_empty() {
        preferred.key = std::borrow::Cow::Owned(key_order);
    }
    Arc::new(client::Config {
        nodelay: true,
        preferred,
        ..Default::default()
    })
}

/// Whether one authentication step was accepted, and what the server said it
/// would still take when it was not.
enum AuthOutcome {
    Accepted,
    Rejected {
        remaining: Vec<String>,
    },
    /// The step died before the wire, so the server's list is whatever it last
    /// said. A locally-fabricated rejection must not masquerade as the server
    /// answering "nothing further".
    NoAnswer,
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
        AuthOutcome::NoAnswer => Vec::new(),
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
        // Go's stop rule (auth.go:125): once the server's own list no longer
        // names `publickey`, every remaining public-key source stays unoffered.
        if matches!(
            method,
            AuthMethodPlan::Agent { .. } | AuthMethodPlan::PrivateKey { .. }
        ) && !publickey_still_offered(&remaining)
        {
            continue;
        }
        let outcome = match method {
            AuthMethodPlan::Agent { target } => match agent_auth(handle, host, &target).await {
                Ok(outcome) => Ok(outcome),
                // A broken agent costs the public-key source rather than the
                // dial; the other methods are still tried and the reason is
                // kept for whatever answer the dial ends on.
                Err(source) => {
                    dead_agent = Some((target.endpoint.0.clone(), source));
                    Ok(AuthOutcome::NoAnswer)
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
            // A step that died before the wire leaves the server's own answer
            // standing; overwriting it with an empty list would erase the
            // knowledge that closed (or left open) the public-key door.
            Ok(AuthOutcome::NoAnswer) => {}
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
    agent_auth_with_client(handle, host, target, &mut client).await
}

async fn agent_auth_with_client(
    handle: &mut Handle<HostKeyHandler>,
    host: &ResolvedHost,
    target: &agent::Target,
    client: &mut agent::Agent,
) -> Result<AuthOutcome, AgentFailure> {
    let held = agent::identities(client).await?;
    let asked = agent::offered(&held, target);
    let mut outcome = AuthOutcome::NoAnswer;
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
                        client,
                    )
                    .await
            }
            AgentIdentity::PublicKey { .. } => {
                handle
                    .authenticate_publickey_with(
                        host.user.clone(),
                        (*key).clone(),
                        hash_alg,
                        client,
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
        // Go's stop rule applies inside the loop too: one server answer that
        // drops publickey ends the whole agent identity sequence.
        if let AuthOutcome::Rejected { remaining } = &outcome
            && !publickey_still_offered(remaining)
        {
            break;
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
    // The loop was cut by the local cap while the server kept asking: there is
    // no final server answer, only an unanswered exchange.
    Ok(AuthOutcome::NoAnswer)
}

/// Go's `containsAuthMethod(ctx.AllowedMethods, "publickey")`: an empty list is
/// the server saying nothing further is allowed, not an unknown answer — the
/// unknown case is `AuthOutcome::NoAnswer`, which never overwrites the list.
fn publickey_still_offered(remaining: &[String]) -> bool {
    remaining.iter().any(|method| method == "publickey")
}

fn remaining_names(methods: &MethodSet) -> Vec<String> {
    methods
        .iter()
        .map(<&'static str>::from)
        .map(String::from)
        .collect()
}

/// One authenticated russh session. The next hop's transport is a direct-tcpip
/// channel through this session; closing sends a disconnect and ends every
/// inbound `-R` queue.
struct RusshSession {
    handle: Arc<SessionHandle>,
    inbox: Arc<ChannelInbox>,
    /// Flipped by the handler when russh's loop ends; the sender dies with it.
    gone: watch::Receiver<bool>,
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
            // End the queues first: a forward loop wakes on None and stops
            // instead of racing the disconnect.
            self.inbox.close_all();
            let handle = self.handle.lock().await;
            let _ = handle
                .disconnect(russh::Disconnect::ByApplication, "", "")
                .await;
            // Drop the handle even if the disconnect could not be sent; the
            // session task closes the transport when its sender goes away.
        })
    }

    /// Go's `ssh.Client.Listen`: ask the server to bind, then take its incoming
    /// channels from the session's shared inbox.
    fn listen_remote<'a>(&'a self, bind: &'a str) -> ListenFuture<'a> {
        let bind = bind.to_string();
        let handle = Arc::clone(&self.handle);
        let inbox = Arc::clone(&self.inbox);
        Box::pin(async move {
            let (host, port) = crate::knownhosts::split_host_port(&bind);
            let port: u16 = if port.is_empty() {
                0
            } else {
                port.parse::<u16>().map_err(|_| ForwardError::RemoteBind {
                    addr: bind.clone(),
                    message: "port must be between 0 and 65535".to_string(),
                })?
            };
            let granted = {
                let handle = handle.lock().await;
                handle
                    .tcpip_forward(&host, port.into())
                    .await
                    .map_err(|error| ForwardError::RemoteBind {
                        addr: bind.clone(),
                        message: format!("{error}"),
                    })?
            };
            let key = format!("{host}:{granted}");
            let queue = inbox
                .register(&key)
                .ok_or_else(|| ForwardError::RemoteBind {
                    addr: bind.clone(),
                    message: "the far side already has a listener on this bind".to_string(),
                })?;
            Ok(Arc::new(RusshListener {
                key,
                host: host.to_string(),
                port: granted,
                queue,
                handle,
                inbox,
            }) as Arc<dyn RemoteListener>)
        })
    }

    fn ssh(&self) -> Option<&SessionHandle> {
        Some(self.handle.as_ref())
    }

    fn keepalive<'a>(&'a self) -> KeepaliveFuture<'a> {
        Box::pin(async move {
            // A busy handle is carrying a channel, which is proof of life rather
            // than a missed probe: Go's SendRequest never queues behind one.
            let Ok(handle) = self.handle.try_lock() else {
                return Ok(());
            };
            keepalive_answer(
                handle
                    .send_global_request(KEEPALIVE_REQUEST, &[], true)
                    .await,
            )
        })
    }

    fn lost(&self) -> LostFuture<'_> {
        let mut gone = self.gone.clone();
        Box::pin(async move {
            // The sender's end is the same answer as its flag: russh's loop has
            // finished, so nothing is left to hold the connection open.
            let _ = gone.wait_for(|lost| *lost).await;
        })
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

/// Turns one probe's answer into the identity the supervisor weighs. Go collapses
/// all of it into `keepaliveOK() == false`; a refusal must stay apart from a dead
/// transport because only one of them costs a miss.
// Go: client.go:530 keepaliveOK.
fn keepalive_answer(
    answer: Result<Option<russh::CryptoVec>, russh::Error>,
) -> Result<(), KeepaliveMiss> {
    match answer {
        // `Ok(None)` is russh's answer when no reply was asked for, and this probe
        // always asks, so any `Ok` here is the success reply itself.
        Ok(_) => Ok(()),
        Err(russh::Error::RequestDenied) => Err(KeepaliveMiss::Refused),
        Err(other) => Err(KeepaliveMiss::Transport {
            message: other.to_string(),
        }),
    }
}

/// A far-side bind this client asked for, with the inbox queue its incoming
/// connections land on. Closing releases the queue and cancels the forward.
struct RusshListener {
    key: String,
    host: String,
    port: u32,
    queue: InboundQueue,
    handle: Arc<SessionHandle>,
    inbox: Arc<ChannelInbox>,
}

impl RemoteListener for RusshListener {
    fn addr(&self) -> String {
        self.key.clone()
    }

    fn accept(&self) -> AcceptFuture<'_> {
        Box::pin(self.queue.next())
    }

    fn close(&self) -> CloseFuture<'_> {
        Box::pin(async move {
            self.inbox.forget(&self.key);
            let handle = self.handle.lock().await;
            let _ = handle.cancel_tcpip_forward(&self.host, self.port).await;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct DropKeys(Arc<std::sync::Mutex<Vec<russh::keys::PublicKey>>>);

    impl russh::server::Handler for DropKeys {
        type Error = russh::Error;

        async fn auth_publickey_offered(
            &mut self,
            _user: &str,
            key: russh::server::PublicKeyOffer<'_>,
        ) -> Result<russh::server::Auth, Self::Error> {
            self.0.lock().unwrap().push(key.public_key.clone());
            Ok(russh::server::Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[russh::MethodKind::Password][..])),
                partial_success: false,
            })
        }
    }

    #[tokio::test]
    async fn a_dropped_publickey_method_stops_the_remaining_agent_keys() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let offered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&offered);
        let serving = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = Arc::new(russh::server::Config {
                keys: vec![reasonix_testkit::sshtest::test_key(99)],
                auth_rejection_time: std::time::Duration::ZERO,
                auth_rejection_time_initial: Some(std::time::Duration::ZERO),
                ..Default::default()
            });
            let (_, session) = russh::server::start_stream(config, stream, DropKeys(recorded))
                .await
                .unwrap();
            let _ = session.await;
        });
        let dir = tempfile::tempdir().unwrap();
        let policy = HostKeyPolicy::new()
            .with_system_known_hosts(vec![dir.path().join("absent")])
            .with_managed_path(Some(dir.path().join("managed")));
        let key = reasonix_testkit::sshtest::test_key(99).public_key().clone();
        std::fs::write(
            dir.path().join("managed"),
            format!(
                "[{}]:{} {} {}\n",
                address.ip(),
                address.port(),
                key.algorithm(),
                base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    key.to_bytes().unwrap()
                )
            ),
        )
        .unwrap();
        let callback = Arc::new(policy.callback("test").unwrap());
        let handler = HostKeyHandler {
            address: address.to_string(),
            callback,
            forwarded: Arc::new(ChannelInbox::new()),
            liveness: watch::channel(false).0,
        };
        let mut handle = client::connect(client_config(Vec::new()), address, handler)
            .await
            .unwrap();
        let keys = [
            reasonix_testkit::sshtest::test_key(2).public_key().clone(),
            reasonix_testkit::sshtest::test_key(3).public_key().clone(),
        ];
        let (near, mut far) = tokio::io::duplex(4096);
        let advertised = keys.clone();
        let agent_task = tokio::spawn(async move {
            assert_eq!(far.read_u32().await.unwrap(), 1);
            assert_eq!(far.read_u8().await.unwrap(), 11);
            let mut reply = vec![12];
            reply.extend_from_slice(&2u32.to_be_bytes());
            for key in advertised {
                let blob = key.to_bytes().unwrap();
                reply.extend_from_slice(&(blob.len() as u32).to_be_bytes());
                reply.extend_from_slice(&blob);
                reply.extend_from_slice(&0u32.to_be_bytes());
            }
            far.write_u32(reply.len() as u32).await.unwrap();
            far.write_all(&reply).await.unwrap();
            let mut byte = [0];
            assert_eq!(
                far.read(&mut byte).await.unwrap(),
                0,
                "a rejected offer requires no agent signature"
            );
        });
        let mut agent = russh::keys::agent::client::AgentClient::connect(near).dynamic();
        let host = ResolvedHost {
            user: "me".into(),
            ..Default::default()
        };
        let target = agent::target_from(agent::Endpoint("unused".into()), &host);
        let outcome = agent_auth_with_client(&mut handle, &host, &target, &mut agent)
            .await
            .unwrap();
        assert!(
            matches!(outcome, AuthOutcome::Rejected { remaining } if remaining == vec!["password"])
        );
        let sent: Vec<_> = offered
            .lock()
            .unwrap()
            .iter()
            .map(|key| key.to_bytes().unwrap())
            .collect();
        assert_eq!(sent, vec![keys[0].to_bytes().unwrap()]);
        drop(agent);
        agent_task.await.unwrap();
        handle
            .disconnect(russh::Disconnect::ByApplication, "", "")
            .await
            .unwrap();
        drop(handle);
        serving.await.unwrap();
    }

    #[test]
    fn the_recorded_order_reaches_the_client_configuration() {
        let order = vec![Algorithm::Ed25519];
        assert_eq!(client_config(order.clone()).preferred.key.as_ref(), order);
        assert_eq!(
            client_config(Vec::new()).preferred.key,
            russh::Preferred::DEFAULT.key
        );
    }

    /// russh's own keepalive enqueues a reply slot that nothing ever reads, and it
    /// shares the one FIFO queue this probe waits on, so the supervisor must stay
    /// the only sender.
    #[test]
    fn the_client_leaves_keepalive_to_the_supervisor() {
        assert!(client_config(Vec::new()).keepalive_interval.is_none());
    }

    /// Go answers with one bool; the miss budget needs a server's refusal apart
    /// from a transport that could not carry the request at all.
    #[test]
    fn a_refused_probe_keeps_its_own_identity() {
        assert_eq!(keepalive_answer(Ok(Some(russh::CryptoVec::new()))), Ok(()));
        assert_eq!(
            keepalive_answer(Err(russh::Error::RequestDenied)),
            Err(KeepaliveMiss::Refused)
        );
        assert_eq!(
            keepalive_answer(Err(russh::Error::Disconnect)),
            Err(KeepaliveMiss::Transport {
                message: russh::Error::Disconnect.to_string(),
            })
        );
        assert!(
            matches!(
                keepalive_answer(Err(russh::Error::SendError)),
                Err(KeepaliveMiss::Transport { .. })
            ),
            "a request that never reached the wire is not a server answering no"
        );
    }
}
