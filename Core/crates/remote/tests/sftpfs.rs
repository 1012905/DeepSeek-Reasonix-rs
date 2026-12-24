use reasonix_remote::dial::{
    ByteStream, CloseFuture, EstablishedSession, OpenStreamFuture, SubsystemFuture,
};
use reasonix_remote::error::{DialError, ExecError, SubsystemError};
use reasonix_remote::exec::Cancel;
use reasonix_remote::sftpfs::SftpFs;
use reasonix_remote::volume::{FileMode, Files, Kind, Mode, Volume};
use tokio::io::DuplexStream;
use tokio::sync::{Mutex, oneshot};

struct Session(Mutex<Option<DuplexStream>>);
impl EstablishedSession for Session {
    fn open_stream<'a>(&'a self, _: &'a str) -> OpenStreamFuture<'a> {
        Box::pin(async {
            Err(DialError::Connect {
                host: "fixture".into(),
                message: "no forwarding".into(),
            })
        })
    }
    fn close<'a>(&'a self) -> CloseFuture<'a> {
        Box::pin(async {
            self.0.lock().await.take();
        })
    }
    fn subsystem<'a>(&'a self, name: &'a str) -> SubsystemFuture<'a> {
        Box::pin(async move {
            assert_eq!(name, "sftp");
            self.0
                .lock()
                .await
                .take()
                .map(|stream| Box::new(stream) as Box<dyn ByteStream>)
                .ok_or_else(|| SubsystemError::Refused { name: name.into() })
        })
    }
}
async fn fixture(root: &tempfile::TempDir) -> (SftpFs, oneshot::Receiver<()>) {
    let (stream, done) = reasonix_testkit::sftptest::serve(root.path().into()).await;
    let volume = SftpFs::new(&Session(Mutex::new(Some(stream))))
        .await
        .unwrap();
    (volume, done)
}
async fn stopped(done: oneshot::Receiver<()>) {
    tokio::time::timeout(std::time::Duration::from_secs(5), done)
        .await
        .unwrap()
        .unwrap();
}
#[test]
fn sftp_volume_answers_the_shared_contract() {
    fn accepts<T: Volume>() {}
    accepts::<SftpFs>();
}
#[tokio::test]
async fn a_refused_subsystem_is_a_typed_error_not_a_message() {
    let result = SftpFs::new(&Session(Mutex::new(None))).await;
    assert!(matches!(result, Err(SubsystemError::Refused { name }) if name == "sftp"));
}
#[tokio::test]
async fn all_operations_reach_the_protocol_without_a_shell() {
    let root = tempfile::tempdir().unwrap();
    let (fs, done) = fixture(&root).await;
    let cancel = Cancel::new();
    assert_eq!(fs.mode(), Some(Mode::Sftp));
    fs.mkdir_all("/nested/child", &cancel).await.unwrap();
    assert!(matches!(
        fs.read_file("/nested/child", 0, &cancel).await,
        Err(ExecError::IsADirectory { .. })
    ));
    fs.mkdir_all("/nested/child", &cancel).await.unwrap();
    assert!(matches!(
        fs.download("/nested/child", &mut std::io::sink(), &cancel)
            .await,
        Err(ExecError::IsADirectory { .. })
    ));
    fs.mkdir_exclusive("/lock", &cancel).await.unwrap();
    assert!(fs.mkdir_exclusive("/lock", &cancel).await.is_err());
    fs.write_file_atomic(
        "/nested/child/file",
        b"hello world",
        FileMode::from_bits(0o600),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(
        fs.stat("/nested/child/file", &cancel).await.unwrap().size,
        11
    );
    assert_eq!(
        fs.read_file("/nested/child/file", 5, &cancel)
            .await
            .unwrap(),
        (b"hello".to_vec(), true, Kind::Text)
    );
    assert_eq!(
        fs.read_file("/nested/child/file", 0, &cancel)
            .await
            .unwrap(),
        (b"hello world".to_vec(), false, Kind::Text)
    );
    fs.chmod("/nested/child/file", FileMode::from_bits(0o640), &cancel)
        .await
        .unwrap();
    assert_eq!(
        fs.upload_atomic(
            "/nested/child/file",
            b"replacement",
            FileMode::from_bits(0o600),
            &cancel
        )
        .await
        .unwrap(),
        11
    );
    let mut bytes = Vec::new();
    assert_eq!(
        fs.download("/nested/child/file", &mut bytes, &cancel)
            .await
            .unwrap(),
        11
    );
    assert_eq!(bytes, b"replacement");
    assert_eq!(fs.list("/nested/child", &cancel).await.unwrap().len(), 1);
    assert_eq!(
        fs.real_path("~/nested/child", &cancel).await.unwrap(),
        "/nested/child"
    );
    fs.remove("/nested", true, &cancel).await.unwrap();
    fs.remove("/lock", false, &cancel).await.unwrap();
    assert!(matches!(
        fs.stat("/nested", &cancel).await,
        Err(ExecError::NotFound { .. })
    ));
    fs.close(&cancel).await.unwrap();
    stopped(done).await;
}
#[cfg(not(unix))]
#[test]
#[ignore = "POSIX mode and symlink round trip runs in Unix CI"]
fn a_listing_carries_size_mode_mtime_and_symlink() {}

#[cfg(unix)]
#[tokio::test]
async fn a_listing_carries_size_mode_mtime_and_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"12345").unwrap();
    std::fs::set_permissions(
        root.path().join("file"),
        std::fs::Permissions::from_mode(0o640),
    )
    .unwrap();
    std::fs::create_dir(root.path().join("dir")).unwrap();
    symlink("dir", root.path().join("link")).unwrap();
    let (fs, done) = fixture(&root).await;
    let cancel = Cancel::new();
    let entries = fs.list("/", &cancel).await.unwrap();
    let file = entries.iter().find(|entry| entry.name == "file").unwrap();
    assert_eq!(file.size, 5);
    assert_eq!(file.mode.perm(), 0o640);
    assert!(file.mod_time > 0);
    let link = entries.iter().find(|entry| entry.name == "link").unwrap();
    assert!(link.symlink && link.mode.is_symlink() && link.is_dir);
    fs.remove("/link", true, &cancel).await.unwrap();
    assert!(root.path().join("dir").exists());
    fs.close(&cancel).await.unwrap();
    stopped(done).await;
}
#[tokio::test]
async fn a_transfer_larger_than_the_exec_cap_streams_without_a_cap() {
    let root = tempfile::tempdir().unwrap();
    let size = reasonix_remote::exec::TRANSFER_CAP + 1;
    std::fs::File::create(root.path().join("large"))
        .unwrap()
        .set_len(size)
        .unwrap();
    let (fs, done) = fixture(&root).await;
    let count = fs
        .download("/large", &mut std::io::sink(), &Cancel::new())
        .await
        .unwrap();
    assert_eq!(count as u64, size);
    fs.close(&Cancel::new()).await.unwrap();
    stopped(done).await;
}
#[tokio::test]
async fn a_failed_publish_and_cancel_preserve_neighbouring_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("target")).unwrap();
    std::fs::write(root.path().join("neighbour"), b"keep").unwrap();
    let (fs, done) = fixture(&root).await;
    assert!(
        fs.write_file_atomic(
            "/target",
            b"new",
            FileMode::from_bits(0o600),
            &Cancel::new()
        )
        .await
        .is_err()
    );
    let cancelled = Cancel::new();
    cancelled.cancel();
    assert!(matches!(
        fs.upload_atomic("/cancelled", b"new", FileMode::from_bits(0o600), &cancelled)
            .await,
        Err(ExecError::Cancelled { .. })
    ));
    assert_eq!(fs.list("/", &Cancel::new()).await.unwrap().len(), 2);
    assert_eq!(
        std::fs::read(root.path().join("neighbour")).unwrap(),
        b"keep"
    );
    assert!(root.path().join("target").is_dir());
    fs.close(&Cancel::new()).await.unwrap();
    stopped(done).await;
}

#[tokio::test]
async fn detach_and_close_leave_no_task_running() {
    let root = tempfile::tempdir().unwrap();
    let (fs, done) = fixture(&root).await;
    drop(fs);
    stopped(done).await;
    let (fs, done) = fixture(&root).await;
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(
        fs.stat("/absent", &cancel).await,
        Err(ExecError::Cancelled { .. })
    ));
    fs.close(&Cancel::new()).await.unwrap();
    stopped(done).await;
}
