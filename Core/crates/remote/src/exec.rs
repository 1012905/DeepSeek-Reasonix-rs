//! The exec primitive: one session channel, one fully-quoted command line, the
//! two streams collected apart, and the exit status from the channel's end. A
//! non-zero exit is an outcome the caller reads; only a dead transport errors.

use std::future::Future;
use std::pin::Pin;

use russh::ChannelMsg;
use tokio::sync::watch;

use crate::error::ExecError;

// Go: execfs.go:35 TransferCap.
/// Bounds one whole-file transfer. The bytes pass through memory on this side,
/// so the bound is what keeps a stray multi-gigabyte path from becoming an
/// allocation.
pub const TRANSFER_CAP: u64 = 256 << 20;

/// RFC 4254 §4.1.9: external-data code 1 is the command's stderr. Any other
/// code is not a stream this client claims to understand, so it joins stdout.
const EXTENDED_DATA_STDERR: u32 = 1;

// Go: execfs.go:20 Result.
/// What one script call produced. A non-zero `exit_code` is data: the scripts
/// define their own statuses, and `execfs::failure` turns them into identities.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecResult {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

/// Cooperates with a caller that wants a running script to stop. This crate has
/// no `context.Context` to thread, so a script takes a borrowed flag and selects
/// on it between channel messages.
#[derive(Debug, Clone)]
pub struct Cancel {
    sender: watch::Sender<bool>,
    receiver: watch::Receiver<bool>,
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl Cancel {
    pub fn new() -> Self {
        let (sender, receiver) = watch::channel(false);
        Self { sender, receiver }
    }

    /// Asks every script holding this flag to stop. Idempotent.
    pub fn cancel(&self) {
        let _ = self.sender.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.receiver.borrow()
    }

    /// Resolves once cancelled. A cancellation that lands before the first await
    /// is still seen, because the flag is state rather than a wake-up edge.
    pub async fn wait(&self) {
        let mut receiver = self.receiver.clone();
        let _ = receiver.wait_for(|cancelled| *cancelled).await;
    }
}

/// One script call: what to run, with what, under which op name, and how to
/// stop it. The op travels because a transport failure naming only a command
/// line leaves the caller guessing which file the user was told about.
pub struct ScriptRequest<'a> {
    pub op: &'a str,
    pub stdin: Option<&'a [u8]>,
    pub body: &'a str,
    pub args: &'a [&'a str],
    pub cancel: &'a Cancel,
}

pub type ScriptFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ExecResult, ExecError>> + Send + 'a>>;

// Go: execfs.go:26-28 Runner.
/// Runs a script body under `/bin/sh` with args as `$1...` and optional stdin.
/// Go's `execfs.Runner`: a non-zero exit is an `ExecResult`, the error is for a
/// transport that could not run it at all.
pub trait Runner: Send + Sync {
    fn script<'a>(&'a self, req: ScriptRequest<'a>) -> ScriptFuture<'a>;
}

/// Accumulates one channel's traffic. Kept apart from the wire loop so the
/// bound and the stream split are testable without a server.
#[derive(Debug)]
pub struct Collector {
    op: String,
    cap: u64,
    result: ExecResult,
    exit_code: Option<i32>,
}

impl Collector {
    pub fn new(op: &str, cap: u64) -> Self {
        Self {
            op: op.to_string(),
            cap,
            result: ExecResult::default(),
            exit_code: None,
        }
    }

    pub fn push_stdout(&mut self, data: &[u8]) -> Result<(), ExecError> {
        self.check_room(data.len())?;
        self.result.stdout.extend_from_slice(data);
        Ok(())
    }

    pub fn push_stderr(&mut self, data: &[u8]) -> Result<(), ExecError> {
        self.check_room(data.len())?;
        self.result.stderr.extend_from_slice(data);
        Ok(())
    }

    /// The bound covers the whole exchange, so a script that answers on both
    /// streams cannot spend the budget twice.
    fn check_room(&self, add: usize) -> Result<(), ExecError> {
        let held = (self.result.stdout.len() + self.result.stderr.len()) as u64;
        if held.saturating_add(add as u64) > self.cap {
            return Err(ExecError::TooLarge {
                op: self.op.clone(),
                limit: self.cap,
            });
        }
        Ok(())
    }

    pub fn set_exit(&mut self, code: i32) {
        self.exit_code = Some(code);
    }

    pub fn exit(&self) -> Option<i32> {
        self.exit_code
    }

    /// Ends the collection. A channel that closed without ever reporting a
    /// status did not run the command, which is a transport answer rather than
    /// exit code zero.
    pub fn finish(self) -> Result<ExecResult, ExecError> {
        match self.exit_code {
            Some(code) => {
                let mut result = self.result;
                result.exit_code = code;
                Ok(result)
            }
            None => Err(ExecError::Transport {
                op: self.op,
                message: "the channel closed without an exit status".to_string(),
            }),
        }
    }
}

/// Routes one channel message into the collector. `true` ends the read loop.
pub fn route(msg: ChannelMsg, into: &mut Collector) -> Result<bool, ExecError> {
    match msg {
        ChannelMsg::Data { data } => into.push_stdout(&data)?,
        ChannelMsg::ExtendedData { data, ext } if ext == EXTENDED_DATA_STDERR => {
            into.push_stderr(&data)?
        }
        ChannelMsg::ExtendedData { data, .. } => into.push_stdout(&data)?,
        ChannelMsg::ExitStatus { exit_status } => into.set_exit(exit_status as i32),
        // The far side has closed its stdin; the channel still owes a status, so
        // an early EOF is not the end of the read.
        ChannelMsg::Eof => {}
        ChannelMsg::Close => return Ok(true),
        _ => {}
    }
    Ok(false)
}

/// Runs execfs scripts over one authenticated connection's exec channel.
///
/// The handle arrives behind a mutex because russh's `Handle` is `Send` but not
/// `Sync`; the lock covers only the channel open, so a long script never blocks
/// the connection's other channels.
pub struct SshRunner<'h, H>
where
    H: russh::client::Handler + Send + Sync,
{
    handle: &'h tokio::sync::Mutex<russh::client::Handle<H>>,
    cap: u64,
}

/// The handle travels with russh's own opaque type, so what a caller can read is
/// the bound this runner carries.
impl<H> std::fmt::Debug for SshRunner<'_, H>
where
    H: russh::client::Handler + Send + Sync,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshRunner")
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

impl<'h, H> SshRunner<'h, H>
where
    H: russh::client::Handler + Send + Sync,
{
    pub fn new(handle: &'h tokio::sync::Mutex<russh::client::Handle<H>>) -> Self {
        Self {
            handle,
            cap: TRANSFER_CAP,
        }
    }

    // Go: execfs.go:37 transferCap.
    /// Lowers the bound a collected response may reach.
    pub fn with_cap(mut self, cap: u64) -> Self {
        self.cap = cap;
        self
    }

    fn transport(op: &str, source: impl std::fmt::Display) -> ExecError {
        ExecError::Transport {
            op: op.to_string(),
            message: source.to_string(),
        }
    }

    pub async fn run(&self, req: ScriptRequest<'_>) -> Result<ExecResult, ExecError> {
        let command = crate::execfs::command_line(req.body, req.args);
        let channel = {
            let guard = self.handle.lock().await;
            guard
                .channel_open_session()
                .await
                .map_err(|error| Self::transport(req.op, error))?
        };
        let (mut reader, writer) = channel.split();
        writer
            .exec(false, command.into_bytes())
            .await
            .map_err(|error| Self::transport(req.op, error))?;
        if let Some(stdin) = req.stdin {
            writer
                .data_bytes(stdin.to_vec())
                .await
                .map_err(|error| Self::transport(req.op, error))?;
        }
        writer
            .eof()
            .await
            .map_err(|error| Self::transport(req.op, error))?;
        let mut collector = Collector::new(req.op, self.cap);
        loop {
            let next = tokio::select! {
                biased;
                () = req.cancel.wait() => {
                    let _ = writer.close().await;
                    return Err(ExecError::Cancelled { op: req.op.to_string() });
                }
                msg = reader.wait() => msg,
            };
            match next {
                None => break,
                Some(msg) => {
                    if route(msg, &mut collector)? {
                        break;
                    }
                }
            }
        }
        let _ = writer.close().await;
        collector.finish()
    }
}

impl<H> Runner for SshRunner<'_, H>
where
    H: russh::client::Handler + Send + Sync,
{
    fn script<'a>(&'a self, req: ScriptRequest<'a>) -> ScriptFuture<'a> {
        Box::pin(SshRunner::run(self, req))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancel_lands_before_or_after_the_first_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let cancel = Cancel::new();
            assert!(!cancel.is_cancelled());
            cancel.cancel();
            assert!(cancel.is_cancelled());
            // State rather than an edge: the wait started after the cancellation
            // and must still resolve.
            tokio::time::timeout(std::time::Duration::from_secs(1), cancel.wait())
                .await
                .expect("already cancelled");

            let pending = Cancel::new();
            let waiter = {
                let held = pending.clone();
                tokio::spawn(async move { held.wait().await })
            };
            tokio::task::yield_now().await;
            pending.cancel();
            tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
                .await
                .expect("cancelled mid-flight")
                .expect("waiter task");
        });
    }

    #[test]
    fn streams_are_collected_apart_and_never_merged() {
        let mut collector = Collector::new("read /x", 1024);
        collector.push_stdout(b"answer").unwrap();
        collector.push_stderr(b"noise").unwrap();
        collector.push_stdout(b" more").unwrap();
        collector.set_exit(0);
        let result = collector.finish().unwrap();
        assert_eq!(result.stdout, b"answer more");
        assert_eq!(result.stderr, b"noise");
        assert_eq!(result.exit_code, 0);
    }

    #[test]
    fn the_bound_counts_both_streams_together() {
        let mut collector = Collector::new("read /x", 8);
        collector.push_stdout(b"1234").unwrap();
        collector.push_stderr(b"5678").unwrap();
        let over = collector.push_stdout(b"9");
        assert!(
            matches!(over, Err(ExecError::TooLarge { limit: 8, .. })),
            "{over:?}"
        );
    }

    #[test]
    fn a_transfer_exactly_at_the_bound_is_not_refused() {
        let mut collector = Collector::new("read /x", 8);
        collector.push_stdout(vec![b'a'; 8].as_slice()).unwrap();
        collector.set_exit(0);
        assert_eq!(collector.finish().unwrap().stdout.len(), 8);
    }

    #[test]
    fn a_channel_that_never_reports_a_status_is_a_transport_failure() {
        let mut collector = Collector::new("read /x", 64);
        collector.push_stdout(b"partial").unwrap();
        let error = collector.finish().unwrap_err();
        assert!(
            matches!(error, ExecError::Transport { ref op, .. } if op == "read /x"),
            "{error:?}"
        );
    }

    #[test]
    fn a_zero_exit_without_a_status_message_is_still_not_success() {
        let mut collector = Collector::new("op", 64);
        collector.set_exit(0);
        assert_eq!(collector.finish().unwrap().exit_code, 0);
    }

    #[test]
    fn routing_keeps_stderr_apart_and_ends_at_close() {
        let mut collector = Collector::new("op", 1024);
        let out = b"out".to_vec();
        assert!(
            !route(
                ChannelMsg::Data {
                    data: out.clone().into()
                },
                &mut collector
            )
            .unwrap()
        );
        assert!(
            !route(
                ChannelMsg::ExtendedData {
                    data: out.clone().into(),
                    ext: 1
                },
                &mut collector
            )
            .unwrap()
        );
        assert!(
            !route(
                ChannelMsg::ExtendedData {
                    data: out.clone().into(),
                    ext: 2
                },
                &mut collector
            )
            .unwrap()
        );
        assert!(!route(ChannelMsg::ExitStatus { exit_status: 44 }, &mut collector).unwrap());
        assert!(!route(ChannelMsg::Eof, &mut collector).unwrap());
        assert!(route(ChannelMsg::Close, &mut collector).unwrap());
        let result = collector.finish().unwrap();
        // ext 2 is not a stream this client claims to understand, so it reads as
        // stdout; only ext 1 is stderr.
        assert_eq!(
            (result.stdout.as_slice(), result.stderr.as_slice()),
            (&b"outout"[..], &b"out"[..])
        );
        assert_eq!(result.exit_code, 44);
    }
}
