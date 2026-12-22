//! The file layer for a machine that cannot serve SFTP: each operation is a
//! fixed POSIX script under `/bin/sh`, every path a positional argument, so none
//! reaches the script text. A Windows far-side has no POSIX userland in this arm.

mod quote;
mod scripts;

pub use quote::{command_line, shell_quote};

use std::sync::Arc;

use crate::error::ExecError;
use crate::exec::{Cancel, ExecResult, Runner, ScriptRequest, TRANSFER_CAP};
use crate::volume::{
    CallFuture, CountFuture, DEFAULT_READ_CAP, Entry, FileMode, Files, Kind, ListFuture, Mode,
    ReadFuture, RealPathFuture, StatFuture, Volume,
};

use scripts::{
    EXIT_DENIED, EXIT_IS_DIR, EXIT_MISSING, EXIT_TOO_LARGE, EXIT_TOOL_MISSING, chmod_script,
    download_script, list_script, mkdir_all_script, mkdir_script, read_script, real_path_script,
    remove_script, stat_script, write_script,
};

/// Binds the file layer to a transport that runs scripts.
// Go: execfs.go:116 FS.
pub struct Execfs {
    runner: Box<dyn Runner>,
    /// Go's overridable `transferCap` var, per instance rather than process-wide.
    transfer_cap: u64,
    /// Go's overridable `tempNonce` var; a test replays a fixed name to plant a
    /// collision, production draws an unguessable one.
    temp_nonce: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Execfs {
    // Go: execfs.go:121 New.
    pub fn new(runner: Box<dyn Runner>) -> Self {
        Self {
            runner,
            transfer_cap: TRANSFER_CAP,
            temp_nonce: Arc::new(random_nonce),
        }
    }

    /// Lowers the bound one whole-file transfer may reach.
    // Go: execfs.go:37 transferCap.
    pub fn with_transfer_cap(mut self, cap: u64) -> Self {
        self.transfer_cap = cap;
        self
    }

    /// Replaces the temp-name source. Only a test does this.
    // Go: execfs.go:227 tempNonce.
    pub fn with_temp_nonce(mut self, nonce: impl Fn() -> String + Send + Sync + 'static) -> Self {
        self.temp_nonce = Arc::new(nonce);
        self
    }

    pub fn runner(&self) -> &dyn Runner {
        &*self.runner
    }

    // Go: execfs.go:155 Stat.
    pub async fn stat(&self, path: &str, cancel: &Cancel) -> Result<Entry, ExecError> {
        let op = format!("stat {path}");
        let res = self.run(&op, None, &stat_script(), &[path], cancel).await?;
        let answer = String::from_utf8_lossy(&res.stdout).trim().to_string();
        let mut fields = answer.split_whitespace();
        let (Some(size), Some(raw_mode), Some(mod_time)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(ExecError::Unparsable {
                op,
                message: format!("expected size, mode and mtime, got {answer:?}"),
            });
        };
        let size = read_field(size, &op)?;
        let raw = u32::from_str_radix(raw_mode, 16).map_err(|err| ExecError::Unparsable {
            op: op.clone(),
            message: err.to_string(),
        })?;
        let mod_time = read_field(mod_time, &op)?;
        let mode = file_mode(raw);
        Ok(Entry {
            name: path_base(path),
            path: path.to_string(),
            size,
            mode,
            mod_time,
            is_dir: mode.is_dir(),
            symlink: false,
        })
    }

    // Go: execfs.go:199 ReadFile.
    pub async fn read_file(
        &self,
        path: &str,
        max_size: i64,
        cancel: &Cancel,
    ) -> Result<(Vec<u8>, bool, Kind), ExecError> {
        let max_size = if max_size <= 0 {
            DEFAULT_READ_CAP
        } else {
            max_size
        };
        let op = format!("read {path}");
        let want = (max_size + 1).to_string();
        let res = self
            .run(&op, None, &read_script(), &[path, &want], cancel)
            .await?;
        let mut data = res.stdout;
        let truncated = data.len() as i64 > max_size;
        if truncated {
            data.truncate(max_size as usize);
        }
        let kind = crate::volume::detect_kind(&data);
        Ok((data, truncated, kind))
    }

    /// Copies the whole file to `sink`, up to the transfer cap; a larger file is
    /// refused before any byte is written.
    // Go: execfs.go:216 Download.
    pub async fn download(
        &self,
        path: &str,
        sink: &mut (dyn std::io::Write + Send),
        cancel: &Cancel,
    ) -> Result<i64, ExecError> {
        let op = format!("read {path}");
        let cap = self.transfer_cap.to_string();
        let res = self
            .run(&op, None, &download_script(), &[path, &cap], cancel)
            .await?;
        sink.write_all(&res.stdout)
            .map_err(|err| ExecError::Transport {
                op: op.clone(),
                message: err.to_string(),
            })?;
        Ok(res.stdout.len() as i64)
    }

    // Go: execfs.go:233 WriteFileAtomic.
    pub async fn write_file_atomic(
        &self,
        path: &str,
        data: &[u8],
        perm: FileMode,
        cancel: &Cancel,
    ) -> Result<(), ExecError> {
        if data.len() as u64 > self.transfer_cap {
            return Err(ExecError::TooLarge {
                op: format!("write {path}"),
                limit: self.transfer_cap,
            });
        }
        let op = format!("write {path}");
        let perm_arg = format!("{:o}", perm.perm());
        let size_arg = data.len().to_string();
        let nonce = (self.temp_nonce)();
        self.run(
            &op,
            Some(data),
            &write_script(),
            &[path, &perm_arg, &size_arg, &nonce],
            cancel,
        )
        .await
        .map(|_| ())
    }

    /// Reads the whole body before it runs, so the script can check that every
    /// byte arrived; that is also where the cap is enforced.
    // Go: execfs.go:244 UploadAtomic.
    pub async fn upload_atomic(
        &self,
        path: &str,
        data: &[u8],
        perm: FileMode,
        cancel: &Cancel,
    ) -> Result<i64, ExecError> {
        self.write_file_atomic(path, data, perm, cancel).await?;
        Ok(data.len() as i64)
    }

    // Go: execfs.go:255 MkdirAll.
    pub async fn mkdir_all(&self, path: &str, cancel: &Cancel) -> Result<(), ExecError> {
        let op = format!("mkdir {path}");
        self.run(&op, None, &mkdir_all_script(), &[path], cancel)
            .await
            .map(|_| ())
    }

    // Go: execfs.go:260 MkdirExclusive.
    pub async fn mkdir_exclusive(&self, path: &str, cancel: &Cancel) -> Result<(), ExecError> {
        let op = format!("mkdir {path}");
        self.run(&op, None, &mkdir_script(), &[path], cancel)
            .await
            .map(|_| ())
    }

    // Go: execfs.go:265 Chmod.
    pub async fn chmod(
        &self,
        path: &str,
        perm: FileMode,
        cancel: &Cancel,
    ) -> Result<(), ExecError> {
        let op = format!("chmod {path}");
        let perm_arg = format!("{:o}", perm.perm());
        self.run(&op, None, &chmod_script(), &[path, &perm_arg], cancel)
            .await
            .map(|_| ())
    }

    // Go: execfs.go:270 Remove.
    pub async fn remove(
        &self,
        path: &str,
        recursive: bool,
        cancel: &Cancel,
    ) -> Result<(), ExecError> {
        let op = format!("remove {path}");
        let flag = if recursive { "1" } else { "0" };
        self.run(&op, None, &remove_script(), &[path, flag], cancel)
            .await
            .map(|_| ())
    }

    // Go: execfs.go:279 RealPath.
    pub async fn real_path(&self, path: &str, cancel: &Cancel) -> Result<String, ExecError> {
        let op = format!("realpath {path}");
        let res = self
            .run(&op, None, &real_path_script(), &[path], cancel)
            .await?;
        Ok(String::from_utf8_lossy(&res.stdout)
            .trim_end_matches('\n')
            .to_string())
    }

    /// The entries of `dir`. Only the name and whether it is a directory are
    /// known; a symlink to a directory counts as one.
    // Go: execfs.go:289 List.
    pub async fn list(&self, dir: &str, cancel: &Cancel) -> Result<Vec<Entry>, ExecError> {
        let op = format!("list {dir}");
        let res = self.run(&op, None, &list_script(), &[dir], cancel).await?;
        let mut out = Vec::new();
        for record in res.stdout.split(|byte| *byte == 0) {
            if record.len() < 2 {
                continue;
            }
            let name = String::from_utf8_lossy(&record[1..]).to_string();
            let is_dir = record[0] == b'd';
            out.push(Entry {
                name: name.clone(),
                path: path_join(dir, &name),
                size: 0,
                mode: if is_dir {
                    FileMode::DIR
                } else {
                    FileMode::default()
                },
                mod_time: 0,
                is_dir,
                symlink: false,
            });
        }
        Ok(out)
    }

    // Go: execfs.go:129 run.
    async fn run(
        &self,
        op: &str,
        stdin: Option<&[u8]>,
        body: &str,
        args: &[&str],
        cancel: &Cancel,
    ) -> Result<ExecResult, ExecError> {
        let res = self
            .runner
            .script(ScriptRequest {
                op,
                stdin,
                body,
                args,
                cancel,
            })
            .await?;
        match self.failure(op, &res) {
            Some(err) => Err(err),
            None => Ok(res),
        }
    }

    /// Turns a script's own exit status into the identity the caller acts on.
    // Go: execfs.go:137 failure.
    fn failure(&self, op: &str, res: &ExecResult) -> Option<ExecError> {
        let op = op.to_string();
        match res.exit_code {
            0 => None,
            EXIT_MISSING => Some(ExecError::NotFound { op }),
            EXIT_IS_DIR => Some(ExecError::IsADirectory { op }),
            EXIT_TOOL_MISSING => Some(ExecError::ToolMissing {
                op,
                tool: String::from_utf8_lossy(&res.stdout).trim().to_string(),
            }),
            EXIT_DENIED => Some(ExecError::PermissionDenied { op }),
            EXIT_TOO_LARGE => Some(ExecError::TooLarge {
                op,
                limit: self.transfer_cap,
            }),
            exit => Some(ExecError::Failed {
                op,
                exit,
                detail: String::from_utf8_lossy(&res.stderr).trim().to_string(),
            }),
        }
    }
}

impl Files for Execfs {
    fn stat<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> StatFuture<'a> {
        Box::pin(Execfs::stat(self, path, cancel))
    }

    fn read_file<'a>(&'a self, path: &'a str, max_size: i64, cancel: &'a Cancel) -> ReadFuture<'a> {
        Box::pin(Execfs::read_file(self, path, max_size, cancel))
    }

    fn write_file_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CallFuture<'a> {
        Box::pin(Execfs::write_file_atomic(self, path, data, perm, cancel))
    }

    fn mkdir_all<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(Execfs::mkdir_all(self, path, cancel))
    }

    fn mkdir_exclusive<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(Execfs::mkdir_exclusive(self, path, cancel))
    }

    fn chmod<'a>(&'a self, path: &'a str, perm: FileMode, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(Execfs::chmod(self, path, perm, cancel))
    }

    fn remove<'a>(&'a self, path: &'a str, recursive: bool, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(Execfs::remove(self, path, recursive, cancel))
    }

    fn real_path<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> RealPathFuture<'a> {
        Box::pin(Execfs::real_path(self, path, cancel))
    }

    // Go: sftpfs.go:53 ModeOf, execfs.go:124 Mode.
    fn mode(&self) -> Option<Mode> {
        Some(Mode::Exec)
    }
}

impl Volume for Execfs {
    fn list<'a>(&'a self, dir: &'a str, cancel: &'a Cancel) -> ListFuture<'a> {
        Box::pin(Execfs::list(self, dir, cancel))
    }

    fn download<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn std::io::Write + Send),
        cancel: &'a Cancel,
    ) -> CountFuture<'a> {
        Box::pin(Execfs::download(self, path, sink, cancel))
    }

    fn upload_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CountFuture<'a> {
        Box::pin(Execfs::upload_atomic(self, path, data, perm, cancel))
    }

    /// The connection belongs to the runner's owner.
    fn close<'a>(&'a self, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(async move {
            cancel_unused(cancel);
            Ok(())
        })
    }
}

fn cancel_unused(_: &Cancel) {}

fn read_field(field: &str, op: &str) -> Result<i64, ExecError> {
    field.parse::<i64>().map_err(|err| ExecError::Unparsable {
        op: op.to_string(),
        message: err.to_string(),
    })
}

/// The name part of a POSIX path, as Go's `path.Base`.
fn path_base(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name.to_string(),
        _ if trimmed.is_empty() => "/".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Joins a directory and an entry name the way Go's `path.Join` does for the
/// shapes `list` produces: one separator, no duplicate, root kept.
fn path_join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        return name.to_string();
    }
    let base = dir.trim_end_matches('/');
    if base.is_empty() {
        return format!("/{name}");
    }
    format!("{base}/{name}")
}

/// Decodes a raw `st_mode` by its bit fields: the format bits say what the file
/// is, the low twelve carry the permissions and the set-id stamps.
// Go: execfs.go:171 FileMode.
pub fn file_mode(raw: u32) -> FileMode {
    let mut bits = raw & 0o777;
    if raw & 0o4000 != 0 {
        bits |= FileMode::SETUID.bits();
    }
    if raw & 0o2000 != 0 {
        bits |= FileMode::SETGID.bits();
    }
    if raw & 0o1000 != 0 {
        bits |= FileMode::STICKY.bits();
    }
    bits |= match raw & 0o170000 {
        0o040000 => FileMode::DIR.bits(),
        0o120000 => FileMode::SYMLINK.bits(),
        0o010000 => FileMode::NAMED_PIPE.bits(),
        0o140000 => FileMode::SOCKET.bits(),
        0o020000 => FileMode::DEVICE.bits() | FileMode::CHAR_DEVICE.bits(),
        0o060000 => FileMode::DEVICE.bits(),
        _ => 0,
    };
    FileMode::from_bits(bits)
}

/// Names the temporary file. It is unguessable so nobody can plant a link at it
/// ahead of time, and the script opens it exclusively regardless.
// Go: execfs.go:227 tempNonce body.
fn random_nonce() -> String {
    let mut bytes = [0u8; 12];
    // A nonce this arm's atomicity argument rests on: a failure to draw one is
    // not something a write can proceed past.
    getrandom::fill(&mut bytes).expect("CSPRNG for the temp name");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests;
