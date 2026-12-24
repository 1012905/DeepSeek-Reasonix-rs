use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, PathBuf};

use russh_sftp::protocol::*;
use russh_sftp::server::Handler;
use tokio::io::DuplexStream;
use tokio::sync::oneshot;

pub async fn serve(root: PathBuf) -> (DuplexStream, oneshot::Receiver<()>) {
    let (client, server) = tokio::io::duplex(256 * 1024);
    let done = serve_stream(server, root).await;
    (client, done)
}

pub async fn serve_stream<S>(stream: S, root: PathBuf) -> oneshot::Receiver<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (finished, done) = oneshot::channel();
    russh_sftp::server::run(
        stream,
        Filesystem {
            root,
            files: HashMap::new(),
            dirs: HashMap::new(),
            next: 0,
            finished: Some(finished),
        },
    )
    .await;
    done
}

struct Filesystem {
    root: PathBuf,
    files: HashMap<SftpHandle, File>,
    dirs: HashMap<SftpHandle, Option<Vec<russh_sftp::protocol::File>>>,
    next: u64,
    finished: Option<oneshot::Sender<()>>,
}

impl Drop for Filesystem {
    fn drop(&mut self) {
        if let Some(sender) = self.finished.take() {
            let _ = sender.send(());
        }
    }
}

impl Filesystem {
    fn path(&self, path: &SftpString) -> Result<PathBuf, StatusCode> {
        let value = std::str::from_utf8(path.as_bytes()).map_err(|_| StatusCode::BadMessage)?;
        let mut result = self.root.clone();
        for part in std::path::Path::new(value).components() {
            match part {
                Component::Normal(name) => result.push(name),
                Component::CurDir | Component::RootDir => {}
                _ => return Err(StatusCode::PermissionDenied),
            }
        }
        // Existing symlinks must stay inside the fixture's root.
        let mut ancestor = result.as_path();
        while !ancestor.exists() {
            ancestor = ancestor.parent().ok_or(StatusCode::PermissionDenied)?;
        }
        if !ancestor
            .canonicalize()
            .map_err(io_error)?
            .starts_with(self.root.canonicalize().map_err(io_error)?)
        {
            return Err(StatusCode::PermissionDenied);
        }
        Ok(result)
    }
    fn handle(&mut self) -> SftpHandle {
        self.next += 1;
        self.next.to_string().into()
    }
    fn attrs(&self, path: &SftpString, follow: bool) -> Result<FileAttributes, StatusCode> {
        let path = self.path(path)?;
        let metadata = if follow {
            std::fs::metadata(path)
        } else {
            std::fs::symlink_metadata(path)
        }
        .map_err(io_error)?;
        Ok((&metadata).into())
    }
}
fn io_error(error: std::io::Error) -> StatusCode {
    match error.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        _ => StatusCode::Failure,
    }
}
fn status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
fn permissions(path: &std::path::Path, attrs: &FileAttributes) -> Result<(), StatusCode> {
    #[cfg(unix)]
    if let Some(mode) = attrs.permissions {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777))
            .map_err(io_error)?;
    }
    #[cfg(not(unix))]
    let _ = (path, attrs);
    Ok(())
}

impl Handler for Filesystem {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        flags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        let path = self.path(&filename)?;
        let file = OpenOptions::new()
            .read(flags.contains(OpenFlags::READ))
            .write(flags.contains(OpenFlags::WRITE))
            .create(flags.contains(OpenFlags::CREATE) && !flags.contains(OpenFlags::EXCLUDE))
            .create_new(flags.contains(OpenFlags::EXCLUDE))
            .truncate(flags.contains(OpenFlags::TRUNCATE))
            .open(&path)
            .map_err(io_error)?;
        permissions(&path, &attrs)?;
        let handle = self.handle();
        self.files.insert(handle.clone(), file);
        Ok(Handle { id, handle })
    }
    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, StatusCode> {
        self.files.remove(&handle);
        self.dirs.remove(&handle);
        Ok(status(id))
    }
    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, StatusCode> {
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
        let mut data = vec![0; len.min(64 * 1024) as usize];
        let count = file.read(&mut data).map_err(io_error)?;
        if count == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(count);
        Ok(Data { id, data })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
        file.write_all(&data).map_err(io_error)?;
        Ok(status(id))
    }
    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        Ok(Attrs {
            id,
            attrs: self.attrs(&path, true)?,
        })
    }
    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, StatusCode> {
        Ok(Attrs {
            id,
            attrs: self.attrs(&path, false)?,
        })
    }
    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, StatusCode> {
        Ok(Attrs {
            id,
            attrs: (&self
                .files
                .get(&handle)
                .ok_or(StatusCode::Failure)?
                .metadata()
                .map_err(io_error)?)
                .into(),
        })
    }
    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        permissions(&self.path(&path)?, &attrs)?;
        Ok(status(id))
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(self.path(&path)?).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            entries.push(russh_sftp::protocol::File {
                filename: entry
                    .file_name()
                    .to_str()
                    .ok_or(StatusCode::BadMessage)?
                    .into(),
                longname: String::new(),
                attrs: (&std::fs::symlink_metadata(entry.path()).map_err(io_error)?).into(),
            });
        }
        let handle = self.handle();
        self.dirs.insert(handle.clone(), Some(entries));
        Ok(Handle { id, handle })
    }
    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        let files = self
            .dirs
            .get_mut(&handle)
            .ok_or(StatusCode::Failure)?
            .take()
            .ok_or(StatusCode::Eof)?;
        Ok(Name { id, files })
    }
    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, StatusCode> {
        let path = self.path(&path)?;
        std::fs::create_dir(&path).map_err(io_error)?;
        permissions(&path, &attrs)?;
        Ok(status(id))
    }
    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, StatusCode> {
        std::fs::remove_dir(self.path(&path)?).map_err(io_error)?;
        Ok(status(id))
    }
    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, StatusCode> {
        std::fs::remove_file(self.path(&filename)?).map_err(io_error)?;
        Ok(status(id))
    }
    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, StatusCode> {
        let destination = self.path(&newpath)?;
        if std::fs::symlink_metadata(&destination).is_ok() {
            return Err(StatusCode::Failure);
        }
        std::fs::rename(self.path(&oldpath)?, destination).map_err(io_error)?;
        Ok(status(id))
    }
    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
        let absolute = self.path(&path)?.canonicalize().map_err(io_error)?;
        let relative = absolute
            .strip_prefix(self.root.canonicalize().map_err(io_error)?)
            .map_err(|_| StatusCode::PermissionDenied)?;
        let filename = format!(
            "/{}",
            relative
                .to_str()
                .ok_or(StatusCode::BadMessage)?
                .replace('\\', "/")
        );
        Ok(Name {
            id,
            files: vec![russh_sftp::protocol::File {
                filename,
                longname: String::new(),
                attrs: FileAttributes::default(),
            }],
        })
    }
}
