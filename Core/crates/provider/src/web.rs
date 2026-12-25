//! The bounded outbound read surface for non-chat endpoints (Go
//! `openai.NewWebSearchClient` / `NewWebFetchClient`: one attempt, a fixed
//! timeout, a hard byte cap, `CheckRedirect: ErrUseLastResponse` — the caller
//! decides what a 3xx means). The chat transport's `pub(crate)` internals
//! ([`crate::transport::Connector`], [`crate::transport::OnceBody`],
//! [`crate::transport::next_body_chunk`]) stay crate-internal here; this type
//! owns its own request and response shape.
//!
//! The synchronous facade exists because the tool spine is synchronous (Go
//! `RoundTrip` in a tool `Execute`): a worker thread owns one current-thread
//! runtime, mirroring `ext::mcp::http`'s blocking client.

use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use hyper::body::Incoming;
use hyper::{Method, Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioTimer};

use crate::error::{ProviderError, STREAM_INTERRUPT_CONNECTION_RESET};
use crate::proxy::Endpoint;
use crate::transport::{Connector, OnceBody, next_body_chunk};

/// One bounded request handed to the runtime thread.
struct Job {
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    cap: usize,
    timeout: Duration,
    reply: Sender<Result<WebReply, ProviderError>>,
}

/// A read the client stopped at the caller's byte cap. `spilled` marks a
/// deliberate stop (the answer is valid up to `cap`); a body that ended short
/// of its own promise is a transport failure, never a spill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebReply {
    /// Response status code.
    pub status: u16,
    /// Reason phrase the status line carried.
    pub reason: String,
    /// Response headers in arrival order, non-UTF-8 values dropped.
    pub headers: Vec<(String, String)>,
    /// Body bytes, truncated to the caller's cap only when `spilled`.
    pub body: Vec<u8>,
    /// The cap crossed: more bytes existed than the caller allowed.
    pub spilled: bool,
}

impl WebReply {
    /// First value of `name`, case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Bounded GET/POST with caller-supplied headers: one public type owning the
/// request and response shape, never following a redirect itself.
pub struct WebClient {
    jobs: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl WebClient {
    /// Starts the runtime thread; `proxy` is the decided upstream endpoint,
    /// exactly as the chat client takes it.
    pub fn new(proxy: Option<Endpoint>) -> WebClient {
        let (jobs, inbox) = std::sync::mpsc::channel::<Job>();
        let worker = std::thread::spawn(move || serve(inbox, proxy));
        WebClient {
            jobs: Some(jobs),
            worker: Some(worker),
        }
    }

    /// Bounded GET. `headers` are `(name, value)` pairs the caller owns.
    pub fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        cap: usize,
        timeout: Duration,
    ) -> Result<WebReply, ProviderError> {
        self.request(Method::GET, url, headers, None, cap, timeout)
    }

    /// Bounded POST with `body`.
    pub fn post(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        cap: usize,
        timeout: Duration,
    ) -> Result<WebReply, ProviderError> {
        self.request(
            Method::POST,
            url,
            headers,
            Some(body.to_vec()),
            cap,
            timeout,
        )
    }

    fn request(
        &self,
        method: Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
        cap: usize,
        timeout: Duration,
    ) -> Result<WebReply, ProviderError> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let job = Job {
            method,
            url: url.to_owned(),
            headers: headers
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            body,
            cap,
            timeout,
            reply: reply_tx,
        };
        let Some(jobs) = self.jobs.as_ref() else {
            return Err(ProviderError::Config {
                message: "openai: web client runtime is gone".to_owned(),
            });
        };
        jobs.send(job).map_err(|_| ProviderError::Config {
            message: "openai: web client runtime is gone".to_owned(),
        })?;
        reply_rx
            .recv()
            .map_err(|_| ProviderError::Config {
                message: "openai: web client runtime died mid-request".to_owned(),
            })
            .and_then(|reply| reply)
    }
}

impl Drop for WebClient {
    fn drop(&mut self) {
        // `Drop::drop` runs before the field destructors, so the sender must
        // be closed here or the worker's recv never ends and the join hangs.
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(inbox: Receiver<Job>, proxy: Option<Endpoint>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async move {
        let Ok(connector) = Connector::new(proxy) else {
            while let Ok(job) = inbox.recv() {
                let _ = job.reply.send(Err(ProviderError::Config {
                    message: "openai: web connector could not be built".to_owned(),
                }));
            }
            return;
        };
        let client: Client<Connector, OnceBody> = Client::builder(TokioExecutor::new())
            .timer(TokioTimer::new())
            .build(connector);
        while let Ok(job) = inbox.recv() {
            let Job {
                method,
                url,
                headers,
                body,
                cap,
                timeout,
                reply,
            } = job;
            let outcome =
                tokio::time::timeout(timeout, exchange(&client, method, url, headers, body, cap))
                    .await
                    .unwrap_or_else(|_| {
                        Err(ProviderError::Timeout {
                            message: "openai: web request timed out".to_owned(),
                        })
                    });
            let _ = reply.send(outcome);
        }
    });
}

async fn exchange(
    client: &Client<Connector, OnceBody>,
    method: Method,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    cap: usize,
) -> Result<WebReply, ProviderError> {
    let uri: Uri = url.parse().map_err(|err| ProviderError::Config {
        message: format!("openai: invalid web URL {url:?}: {err}"),
    })?;
    let mut builder = Request::builder().method(method).uri(uri);
    // Go's web clients post a `bytes.Reader`, so the wire says Content-Length;
    // without this a bodyless-size hyper frame would land chunked instead.
    if let Some(bytes) = &body {
        builder = builder.header("content-length", bytes.len().to_string());
    }
    for (name, value) in &headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let request = builder
        .body(OnceBody(body.map(Bytes::from)))
        .map_err(|err| ProviderError::Config {
            message: format!("openai: build web request: {err}"),
        })?;
    let response =
        client
            .request(request)
            .await
            .map_err(|err| ProviderError::StreamInterrupted {
                reason: STREAM_INTERRUPT_CONNECTION_RESET.to_owned(),
                message: format!("openai: web request failed: {err}"),
            })?;
    let status = response.status().as_u16();
    let reason = response
        .status()
        .canonical_reason()
        .unwrap_or_default()
        .to_owned();
    let reply_headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let (body, spilled) = read_capped(response.into_body(), cap).await?;
    Ok(WebReply {
        status,
        reason,
        headers: reply_headers,
        body,
        spilled,
    })
}

/// Reads until the stream ends or the cap crosses, reporting which happened.
async fn read_capped(mut body: Incoming, cap: usize) -> Result<(Vec<u8>, bool), ProviderError> {
    let mut out = Vec::new();
    let mut spilled = false;
    while let Some(chunk) = next_body_chunk(&mut body).await {
        let bytes = chunk?;
        if out.len() + bytes.len() > cap {
            out.extend_from_slice(&bytes[..cap - out.len()]);
            spilled = true;
            break;
        }
        out.extend_from_slice(&bytes);
    }
    Ok((out, spilled))
}
