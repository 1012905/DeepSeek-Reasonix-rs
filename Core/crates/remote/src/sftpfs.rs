use std::future::Future;

use russh_sftp::client::{SftpSession, error::Error};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::dial::EstablishedSession;
use crate::error::{ExecError, SubsystemError};
use crate::exec::Cancel;
use crate::volume::*;

pub struct SftpFs {
    client: SftpSession,
}

impl SftpFs {
    pub async fn new(session: &dyn EstablishedSession) -> Result<Self, SubsystemError> {
        let stream = session.subsystem("sftp").await?;
        let client = SftpSession::new(stream)
            .await
            .map_err(|error| SubsystemError::Transport {
                name: "sftp".into(),
                message: error.to_string(),
            })?;
        Ok(Self { client })
    }

    async fn run<T>(
        &self,
        op: &str,
        cancel: &Cancel,
        work: impl Future<Output = Result<T, ExecError>>,
    ) -> Result<T, ExecError> {
        tokio::select! {
            biased;
            _ = cancel.wait() => Err(ExecError::Cancelled { op: op.into() }),
            result = work => result,
        }
    }

    async fn write(
        &self,
        path: &str,
        data: &[u8],
        perm: FileMode,
        cancel: &Cancel,
    ) -> Result<i64, ExecError> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|error| transport(path, error))?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let (parent, name) = split(path);
        let tmp = join(parent, &format!(".{name}.reasonix-tmp-{suffix}"));
        let result = self
            .run(path, cancel, async {
                let attrs = FileAttributes {
                    permissions: (perm.perm() != 0).then_some(perm.perm()),
                    ..Default::default()
                };
                let mut file = self
                    .client
                    .open_with_flags_and_attributes(
                        tmp.as_str(),
                        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                        attrs,
                    )
                    .await
                    .map_err(|error| classify(path, error))?;
                let written = file.write_all(data).await;
                let closed = file.close().await;
                written.map_err(|error| transport(path, error))?;
                closed.map_err(|error| transport(path, error))?;
                self.publish(&tmp, path).await?;
                Ok(data.len() as i64)
            })
            .await;
        if result.is_err() {
            let _ = self.client.remove_file(tmp.as_str()).await;
        }
        result
    }

    async fn open_file(&self, path: &str) -> Result<russh_sftp::client::fs::File, ExecError> {
        let attrs = self
            .client
            .metadata(path)
            .await
            .map_err(|error| classify(path, error))?;
        if attrs.is_dir() {
            return Err(ExecError::IsADirectory { op: path.into() });
        }
        self.client
            .open(path)
            .await
            .map_err(|error| classify(path, error))
    }

    async fn publish(&self, tmp: &str, path: &str) -> Result<(), ExecError> {
        if self
            .client
            .posix_rename(tmp, path)
            .await
            .map_err(|error| classify(path, error))?
        {
            return Ok(());
        }
        match self.client.rename(tmp, path).await {
            Ok(()) => Ok(()),
            Err(Error::Status(status)) if status.status_code == StatusCode::Failure => {
                if !self
                    .client
                    .try_exists(path)
                    .await
                    .map_err(|error| classify(path, error))?
                {
                    return Err(classify(path, Error::Status(status)));
                }
                self.client
                    .remove_file(path)
                    .await
                    .map_err(|error| classify(path, error))?;
                self.client
                    .rename(tmp, path)
                    .await
                    .map_err(|error| classify(path, error))
            }
            Err(error) => Err(classify(path, error)),
        }
    }

    fn remove_tree<'a>(&'a self, path: &'a str, recursive: bool) -> CallFuture<'a> {
        Box::pin(async move {
            let attrs = self
                .client
                .symlink_metadata(path)
                .await
                .map_err(|error| classify(path, error))?;
            if attrs.is_dir() {
                if recursive {
                    let entries = self
                        .client
                        .read_dir(path)
                        .await
                        .map_err(|error| classify(path, error))?;
                    for entry in entries {
                        let child = text(entry.path(), path)?;
                        self.remove_tree(&child, true).await?;
                    }
                }
                self.client
                    .remove_dir(path)
                    .await
                    .map_err(|error| classify(path, error))
            } else {
                self.client
                    .remove_file(path)
                    .await
                    .map_err(|error| classify(path, error))
            }
        })
    }
}

impl Files for SftpFs {
    fn stat<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> StatFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            let attrs = self
                .client
                .metadata(path)
                .await
                .map_err(|error| classify(path, error))?;
            Ok(metadata(split(path).1.into(), path.into(), attrs))
        }))
    }
    fn read_file<'a>(&'a self, path: &'a str, max_size: i64, cancel: &'a Cancel) -> ReadFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            let cap = if max_size <= 0 {
                DEFAULT_READ_CAP
            } else {
                max_size
            } as u64;
            let mut file = self.open_file(path).await?;
            let mut bytes = Vec::new();
            let read = (&mut file)
                .take(cap.saturating_add(1))
                .read_to_end(&mut bytes)
                .await;
            let closed = file.close().await;
            read.map_err(|error| transport(path, error))?;
            closed.map_err(|error| transport(path, error))?;
            let truncated = bytes.len() as u64 > cap;
            if truncated {
                bytes.truncate(cap as usize);
            }
            let kind = detect_kind(&bytes);
            Ok((bytes, truncated, kind))
        }))
    }
    fn write_file_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CallFuture<'a> {
        Box::pin(async move { self.write(path, data, perm, cancel).await.map(|_| ()) })
    }
    fn mkdir_all<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            let mut current = if path.starts_with('/') {
                "/".to_string()
            } else {
                String::new()
            };
            for part in path.split('/').filter(|part| !part.is_empty()) {
                current = join(&current, part);
                if let Err(error) = self.client.create_dir(current.as_str()).await {
                    match self.client.metadata(current.as_str()).await {
                        Ok(attrs) if attrs.is_dir() => {}
                        _ => return Err(classify(path, error)),
                    }
                }
            }
            Ok(())
        }))
    }
    fn mkdir_exclusive<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            self.client
                .create_dir(path)
                .await
                .map_err(|error| classify(path, error))
        }))
    }
    fn chmod<'a>(&'a self, path: &'a str, perm: FileMode, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            self.client
                .set_metadata(
                    path,
                    FileAttributes {
                        permissions: Some(perm.perm()),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| classify(path, error))
        }))
    }
    fn remove<'a>(&'a self, path: &'a str, recursive: bool, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(self.run(path, cancel, self.remove_tree(path, recursive)))
    }
    fn real_path<'a>(&'a self, path: &'a str, cancel: &'a Cancel) -> RealPathFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            let expanded = if path == "~" || path.starts_with("~/") {
                let home = text(
                    self.client
                        .canonicalize(".")
                        .await
                        .map_err(|error| classify(path, error))?,
                    path,
                )?;
                join(&home, path.trim_start_matches('~').trim_start_matches('/'))
            } else {
                path.to_string()
            };
            text(
                self.client
                    .canonicalize(expanded.as_str())
                    .await
                    .map_err(|error| classify(path, error))?,
                path,
            )
        }))
    }
    fn mode(&self) -> Option<Mode> {
        Some(Mode::Sftp)
    }
}

impl Volume for SftpFs {
    fn list<'a>(&'a self, dir: &'a str, cancel: &'a Cancel) -> ListFuture<'a> {
        Box::pin(self.run(dir, cancel, async move {
            let entries = self
                .client
                .read_dir(dir)
                .await
                .map_err(|error| classify(dir, error))?;
            let mut result = Vec::new();
            for entry in entries {
                let path = text(entry.path(), dir)?;
                let name = text(entry.file_name(), dir)?;
                let mut value = metadata(name, path, entry.metadata());
                if value.symlink
                    && let Ok(attrs) = self.client.metadata(value.path.as_str()).await
                {
                    value.is_dir = attrs.is_dir();
                    value.size = attrs.size.unwrap_or(0) as i64;
                }
                result.push(value);
            }
            Ok(result)
        }))
    }
    fn download<'a>(
        &'a self,
        path: &'a str,
        sink: &'a mut (dyn std::io::Write + Send),
        cancel: &'a Cancel,
    ) -> CountFuture<'a> {
        Box::pin(self.run(path, cancel, async move {
            let mut file = self.open_file(path).await?;
            let result = async {
                let mut buffer = [0; 64 * 1024];
                let mut count = 0i64;
                loop {
                    let len = file
                        .read(&mut buffer)
                        .await
                        .map_err(|error| transport(path, error))?;
                    if len == 0 {
                        break;
                    }
                    sink.write_all(&buffer[..len])
                        .map_err(|error| transport(path, error))?;
                    count += len as i64;
                }
                Ok(count)
            }
            .await;
            let closed = file.close().await;
            let count = result?;
            closed.map_err(|error| transport(path, error))?;
            Ok(count)
        }))
    }
    fn upload_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        cancel: &'a Cancel,
    ) -> CountFuture<'a> {
        Box::pin(self.write(path, data, perm, cancel))
    }
    fn close<'a>(&'a self, cancel: &'a Cancel) -> CallFuture<'a> {
        Box::pin(self.run("close", cancel, async {
            self.client
                .close()
                .await
                .map_err(|error| classify("close", error))
        }))
    }
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some(parts) => parts,
        None => (".", path),
    }
}
fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.into()
    } else {
        format!("{}/{name}", parent.trim_end_matches('/'))
    }
}
fn text(value: russh_sftp::protocol::SftpString, op: &str) -> Result<String, ExecError> {
    String::from_utf8(value.as_bytes().to_vec()).map_err(|error| ExecError::Unparsable {
        op: op.into(),
        message: error.to_string(),
    })
}
fn metadata(name: String, path: String, attrs: FileAttributes) -> Entry {
    let raw = attrs.permissions.unwrap_or(0);
    let mut bits = raw & 0o777;
    bits |= match raw & 0o170000 {
        0o040000 => FileMode::DIR.bits(),
        0o120000 => FileMode::SYMLINK.bits(),
        0o010000 => FileMode::NAMED_PIPE.bits(),
        0o140000 => FileMode::SOCKET.bits(),
        0o060000 => FileMode::DEVICE.bits(),
        0o020000 => FileMode::DEVICE.bits() | FileMode::CHAR_DEVICE.bits(),
        _ => 0,
    };
    if raw & 0o4000 != 0 {
        bits |= FileMode::SETUID.bits();
    }
    if raw & 0o2000 != 0 {
        bits |= FileMode::SETGID.bits();
    }
    if raw & 0o1000 != 0 {
        bits |= FileMode::STICKY.bits();
    }
    let mode = FileMode::from_bits(bits);
    Entry {
        name,
        path,
        size: attrs.size.unwrap_or(0) as i64,
        mode,
        mod_time: attrs.mtime.unwrap_or(0) as i64,
        is_dir: mode.is_dir(),
        symlink: mode.is_symlink(),
    }
}
fn classify(op: &str, error: Error) -> ExecError {
    match error {
        Error::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => ExecError::NotFound { op: op.into() },
            StatusCode::PermissionDenied => ExecError::PermissionDenied { op: op.into() },
            _ => transport(op, Error::Status(status)),
        },
        other => transport(op, other),
    }
}
fn transport(op: &str, error: impl std::fmt::Display) -> ExecError {
    ExecError::Transport {
        op: op.into(),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_metadata_preserves_mode_size_mtime_and_symlink() {
        let entry = metadata(
            "link".into(),
            "/link".into(),
            FileAttributes {
                permissions: Some(0o120640),
                size: Some(23),
                mtime: Some(1234),
                ..Default::default()
            },
        );
        assert_eq!(entry.size, 23);
        assert_eq!(entry.mod_time, 1234);
        assert_eq!(entry.mode.perm(), 0o640);
        assert!(entry.symlink && entry.mode.is_symlink());
        assert!(!entry.is_dir);
    }
}
