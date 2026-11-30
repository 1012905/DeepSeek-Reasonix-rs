//! Lifecycle of disposable SQLite projections.
//!
//! Business data stays authoritative outside every database opened here:
//! callers are expected to be able to discard and rebuild each one from the
//! files it projects (docs/contracts/state.md §0, §1).

mod remote;
#[cfg(test)]
mod tests;

pub use remote::{filesystem_remote, path_looks_remote};

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use fs4::fs_std::FileExt;
use rusqlite::{Connection, OpenFlags, Transaction, ffi};
use serde::{Deserialize, Serialize};

/// Caps the WAL a checkpoint leaves behind; without it the file keeps its
/// high-water size. The pragma is per connection, so it is applied on open.
pub const WAL_SIZE_LIMIT: i64 = 4 << 20;
/// Busy timeout the reference sets on every connection.
pub const BUSY_TIMEOUT_MS: i64 = 150;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Disk,
    Memory,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disk => "disk",
            Self::Memory => "memory",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Ready,
    Degraded,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Degraded => "degraded",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    pub mode: Mode,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub revision: u64,
    pub indexed: i64,
    pub total: i64,
    pub pending: i64,
    pub failed: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub quarantined_path: String,
}

impl Default for Mode {
    fn default() -> Self {
        Self::Disk
    }
}

pub type MigrationApply = fn(&Transaction<'_>) -> rusqlite::Result<()>;

#[derive(Clone, Copy)]
pub struct Migration {
    pub version: i32,
    pub apply: MigrationApply,
}

#[derive(Clone, Default)]
pub struct OpenOptions {
    pub path: String,
    pub memory_name: String,
    pub migrations: Vec<Migration>,
    pub in_memory: bool,
    /// Disables the process-local memory fallback so a failed temporary open
    /// reports the real disk error (Rebuild depends on this).
    pub require_disk: bool,
    pub secure_delete: bool,
    pub auto_vacuum: bool,
}

#[derive(Clone, Debug)]
pub struct FutureSchemaError {
    pub found: i32,
    pub supported: i32,
}

impl std::fmt::Display for FutureSchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "projection schema {} is newer than supported {}",
            self.found, self.supported
        )
    }
}

/// Every failure keeps the identity that decides what the caller does next:
/// a future schema is read degraded and kept, corruption is quarantined, and
/// anything else (busy, permission, IO) never renames a healthy database.
#[derive(Debug)]
pub enum ProjectionError {
    FutureSchema(FutureSchemaError),
    Integrity(String),
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Message(String),
}

impl ProjectionError {
    pub fn is_corruption(&self) -> bool {
        match self {
            Self::FutureSchema(_) => false,
            Self::Integrity(_) => true,
            Self::Sqlite(err) => match err {
                rusqlite::Error::SqliteFailure(code, _) => matches!(
                    code.code,
                    ffi::ErrorCode::DatabaseCorrupt | ffi::ErrorCode::NotADatabase
                ),
                _ => false,
            },
            Self::Io(_) | Self::Message(_) => false,
        }
    }

    pub fn message(value: impl Into<String>) -> Self {
        Self::Message(value.into())
    }
}

impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FutureSchema(err) => err.fmt(f),
            Self::Integrity(detail) => write!(f, "projection integrity check failed: {detail}"),
            Self::Sqlite(err) => err.fmt(f),
            Self::Io(err) => err.fmt(f),
            Self::Message(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ProjectionError {}

impl std::fmt::Debug for OpenOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenOptions")
            .field("path", &self.path)
            .field("memory_name", &self.memory_name)
            .field("migrations", &self.migrations.len())
            .field("in_memory", &self.in_memory)
            .field("require_disk", &self.require_disk)
            .finish()
    }
}

impl From<rusqlite::Error> for ProjectionError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

impl From<std::io::Error> for ProjectionError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<FutureSchemaError> for ProjectionError {
    fn from(value: FutureSchemaError) -> Self {
        Self::FutureSchema(value)
    }
}

pub struct Handle {
    pub conn: Connection,
    pub status: Status,
}

pub fn supported_version(migrations: &[Migration]) -> i32 {
    migrations.iter().map(|m| m.version).max().unwrap_or(0)
}

pub fn open(options: &OpenOptions) -> Result<Handle, ProjectionError> {
    let memory_name = if options.memory_name.is_empty() {
        "projection"
    } else {
        options.memory_name.as_str()
    };
    let mut path = options.path.clone();
    let mut in_memory = options.in_memory;
    if path.trim().is_empty() {
        path = String::new();
        in_memory = true;
    }
    let mut status = Status {
        state: State::Ready,
        mode: Mode::Disk,
        path: path.clone(),
        ..Status::default()
    };
    let mut use_memory = in_memory || path_looks_remote(&path);
    if !use_memory {
        let dir = parent_dir(&path);
        match fs::create_dir_all(&dir) {
            Err(err) => {
                if options.require_disk {
                    return Err(ProjectionError::message(format!(
                        "create projection directory: {err}"
                    )));
                }
                use_memory = true;
                status.last_error = err.to_string();
            }
            Ok(()) => {
                restrict_permissions(&dir.to_string_lossy(), 0o700);
                if filesystem_remote(&dir) {
                    if options.require_disk {
                        return Err(ProjectionError::message(
                            "projection cache is on a remote filesystem",
                        ));
                    }
                    use_memory = true;
                    status.last_error =
                        "projection cache is on a remote filesystem; using memory".to_string();
                }
            }
        }
    }
    if use_memory && options.require_disk {
        return Err(ProjectionError::message("projection requires disk storage"));
    }
    let mut mode = if use_memory { Mode::Memory } else { Mode::Disk };
    let conn = open_triaged(options, &mut mode, &mut status, memory_name)?;
    status.mode = mode;
    if mode == Mode::Memory {
        status.path = String::new();
    }
    Ok(Handle { conn, status })
}


fn open_triaged(
    options: &OpenOptions,
    mode: &mut Mode,
    status: &mut Status,
    memory_name: &str,
) -> Result<Connection, ProjectionError> {
    let err = match open_connection(options, *mode, memory_name) {
        Ok(conn) => return Ok(conn),
        Err(err) => err,
    };
    if *mode != Mode::Disk {
        return Err(err);
    }
    match &err {
        // A newer process wrote this projection: keep the file intact and
        // serve an empty memory projection instead of quarantining a healthy
        // future schema.
        ProjectionError::FutureSchema(_) => {
            if options.require_disk {
                return Err(err);
            }
            status.state = State::Degraded;
            status.last_error = err.to_string();
            *mode = Mode::Memory;
            open_connection(options, *mode, memory_name)
        }
        _ if err.is_corruption() => {
            status.quarantined_path = quarantine(&options.path, unix_millis());
            match open_connection(options, *mode, memory_name) {
                Ok(conn) => Ok(conn),
                Err(retry) => {
                    if options.require_disk {
                        return Err(retry);
                    }
                    status.state = State::Degraded;
                    status.last_error = retry.to_string();
                    *mode = Mode::Memory;
                    open_connection(options, *mode, memory_name)
                }
            }
        }
        // Busy, permission, IO and transient failures must never rename a
        // healthy database; this process falls back to memory only.
        _ => {
            if options.require_disk {
                return Err(err);
            }
            status.state = State::Degraded;
            status.last_error = err.to_string();
            *mode = Mode::Memory;
            open_connection(options, *mode, memory_name)
        }
    }
}

fn parent_dir(path: &str) -> PathBuf {
    Path::new(path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn open_connection(
    options: &OpenOptions,
    mode: Mode,
    memory_name: &str,
) -> Result<Connection, ProjectionError> {
    let mut conn = if mode == Mode::Memory {
        let conn = Connection::open_in_memory()?;
        // A private name keeps two catalogs in one process from sharing pages.
        let _ = memory_name;
        conn
    } else {
        Connection::open_with_flags(
            &options.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?
    };
    if mode == Mode::Disk {
        conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0))?;
    }
    for pragma in [
        "PRAGMA synchronous=NORMAL",
        "PRAGMA foreign_keys=ON",
        "PRAGMA busy_timeout=150",
    ] {
        conn.execute_batch(pragma)?;
    }
    conn.execute_batch(&format!("PRAGMA journal_size_limit={WAL_SIZE_LIMIT}"))?;
    if options.secure_delete {
        // Best effort: some builds reject the pragma without making the
        // projection unusable.
        let _ = conn.execute_batch("PRAGMA secure_delete=ON");
    }
    if options.auto_vacuum {
        // auto_vacuum only changes on an empty database; ignoring the failure
        // keeps an initialized file from degrading to memory.
        let _ = conn.execute_batch("PRAGMA auto_vacuum=INCREMENTAL");
    }
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(ProjectionError::Integrity(integrity));
    }
    apply_migrations(&mut conn, &options.migrations)?;
    if mode == Mode::Disk {
        restrict_permissions(&options.path, 0o600);
        restrict_permissions(&format!("{}-wal", options.path), 0o600);
        restrict_permissions(&format!("{}-shm", options.path), 0o600);
    }
    Ok(conn)
}

pub fn apply_migrations(
    conn: &mut Connection,
    migrations: &[Migration],
) -> Result<(), ProjectionError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        )",
    )?;
    let mut current: i32 =
        conn.query_row("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", [], |row| {
            row.get(0)
        })?;
    let supported = supported_version(migrations);
    if current > supported {
        return Err(FutureSchemaError {
            found: current,
            supported,
        }
        .into());
    }
    for migration in migrations {
        if migration.version <= current {
            continue;
        }
        if migration.version != current + 1 {
            return Err(ProjectionError::message(format!(
                "projection migration gap after version {current}"
            )));
        }
        let tx = conn.transaction()?;
        (migration.apply)(&tx).map_err(|err| {
            ProjectionError::message(format!(
                "apply projection migration {}: {err}",
                migration.version
            ))
        })?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES(?1, ?2)",
            rusqlite::params![migration.version, unix_millis()],
        )?;
        tx.commit()?;
        current = migration.version;
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Inspection {
    pub exists: bool,
    pub path: String,
    pub schema: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub integrity: String,
    pub size: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// What a projection's own tables say it could not index: read back, never
/// derived from the source files.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recorded {
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub failed: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub pending: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub lag_bytes: i64,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub corrupt_lines: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<Failure>,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub health: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub last_error: String,
}

/// Opens an existing projection for inspection. Never creates, migrates,
/// repairs or quarantines one. `mode=ro` is tried first because `immutable=1`
/// makes SQLite skip a live WAL; immutable stays the fallback for media where
/// the shared-memory sidecar cannot be created.
pub fn open_read_only(path: &str) -> Result<Connection, ProjectionError> {
    let mut first_error: Option<ProjectionError> = None;
    for target in [path.to_string(), format!("{}?immutable=1", file_uri(path))] {
        match Connection::open_with_flags(
            target,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        ) {
            Ok(conn) => return Ok(conn),
            Err(err) => first_error = Some(err.into()),
        }
    }
    Err(first_error.unwrap_or_else(|| ProjectionError::message("open projection read-only")))
}

/// Builds the `file:///` URI SQLite expects. Windows drive paths must read
/// `file:///C:/...`; a bare `file:C:\...` URI does not open.
pub fn file_uri(path: &str) -> String {
    let absolute = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let mut slash = absolute.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    if slash.len() >= 2 && slash.as_bytes()[1] == b':' {
        slash.insert(0, '/');
    }
    format!("file://{slash}")
}

/// Deliberately read-only: it never creates, migrates, repairs or quarantines.
pub fn inspect(path: &str) -> Inspection {
    let mut out = Inspection {
        path: path.to_string(),
        ..Inspection::default()
    };
    match fs::metadata(path) {
        Ok(meta) => {
            out.exists = true;
            out.size = meta.len() as i64;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return out,
        Err(err) => {
            out.error = err.to_string();
            return out;
        }
    }
    let conn = match open_read_only(path) {
        Ok(conn) => conn,
        Err(err) => {
            out.error = err.to_string();
            return out;
        }
    };
    match conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)) {
        Ok(value) => out.integrity = value,
        Err(err) => {
            out.error = err.to_string();
            return out;
        }
    }
    match conn.query_row(
        "SELECT COALESCE(MAX(version),0) FROM schema_migrations",
        [],
        |row| row.get::<_, i32>(0),
    ) {
        Ok(version) => out.schema = version,
        Err(err) => out.error = err.to_string(),
    }
    out
}

/// Renames the database and its sidecars aside, returning the quarantined path
/// or an empty string when the rename fails.
pub fn quarantine(path: &str, now_millis: i64) -> String {
    if path.trim().is_empty() {
        return String::new();
    }
    let quarantined = format!("{path}.corrupt-{now_millis}");
    if fs::rename(path, &quarantined).is_err() {
        return String::new();
    }
    for suffix in ["-wal", "-shm"] {
        let _ = fs::rename(format!("{path}{suffix}"), format!("{quarantined}{suffix}"));
    }
    quarantined
}

/// Builds and validates a replacement beside the live database, then swaps it
/// in. The old projection survives a failed build, validation or rename; the
/// authoritative files are never touched.
pub fn rebuild(
    options: &OpenOptions,
    populate: impl FnOnce(&mut Connection) -> Result<(), ProjectionError>,
) -> Result<(), ProjectionError> {
    if options.path.trim().is_empty() || options.in_memory {
        return Err(ProjectionError::message(
            "projection rebuild requires a disk path",
        ));
    }
    let dir = parent_dir(&options.path);
    fs::create_dir_all(&dir).map_err(|err| {
        ProjectionError::message(format!("create projection rebuild directory: {err}"))
    })?;
    let lock_path = format!("{}.rebuild.lock", options.path);
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    lock.lock_exclusive().map_err(|err| {
        ProjectionError::message(format!("lock projection rebuild: {err}"))
    })?;
    let temporary = format!("{}.rebuild-{}", options.path, unix_nanos());
    let replacement = OpenOptions {
        path: temporary.clone(),
        memory_name: options.memory_name.clone(),
        migrations: options.migrations.clone(),
        in_memory: false,
        require_disk: true,
        secure_delete: options.secure_delete,
        auto_vacuum: options.auto_vacuum,
    };
    let mut handle = open(&replacement)
        .map_err(|err| ProjectionError::message(format!("open projection replacement: {err}")))?;
    let cleanup_temporary = || {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{temporary}{suffix}"));
        }
    };
    if handle.status.mode != Mode::Disk {
        let detail = if handle.status.last_error.trim().is_empty() {
            "unknown open fallback".to_string()
        } else {
            handle.status.last_error.clone()
        };
        drop(handle);
        cleanup_temporary();
        return Err(ProjectionError::message(format!(
            "projection replacement could not use disk storage: {detail}"
        )));
    }
    if let Err(err) = populate(&mut handle.conn) {
        drop(handle);
        cleanup_temporary();
        return Err(ProjectionError::message(format!(
            "populate projection replacement: {err}"
        )));
    }
    let integrity: Result<String, _> =
        handle.conn.query_row("PRAGMA integrity_check", [], |row| row.get(0));
    match integrity {
        Ok(value) if value == "ok" => {}
        Ok(value) => {
            drop(handle);
            cleanup_temporary();
            return Err(ProjectionError::message(format!(
                "validate projection replacement: {value}"
            )));
        }
        Err(err) => {
            drop(handle);
            cleanup_temporary();
            return Err(ProjectionError::message(format!(
                "validate projection replacement: {err}"
            )));
        }
    }
    let _ = handle.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    drop(handle);

    let backup = format!("{}.replaced-{}", options.path, unix_nanos());
    let had_old = match fs::metadata(&options.path) {
        Ok(_) => {
            if let Err(err) = fs::rename(&options.path, &backup) {
                cleanup_temporary();
                return Err(ProjectionError::message(format!(
                    "projection database is busy: {err}"
                )));
            }
            for suffix in ["-wal", "-shm"] {
                if let Err(err) = fs::rename(format!("{}{suffix}", options.path), format!("{backup}{suffix}"))
                {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        let _ = fs::rename(&backup, &options.path);
                        for restored in ["-wal", "-shm"] {
                            let _ = fs::rename(
                                format!("{backup}{restored}"),
                                format!("{}{restored}", options.path),
                            );
                        }
                        cleanup_temporary();
                        return Err(ProjectionError::message(format!(
                            "projection database is busy: {err}"
                        )));
                    }
                }
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            cleanup_temporary();
            return Err(err.into());
        }
    };
    if let Err(err) = fs::rename(&temporary, &options.path) {
        if had_old {
            let _ = fs::rename(&backup, &options.path);
            for suffix in ["-wal", "-shm"] {
                let _ = fs::rename(
                    format!("{backup}{suffix}"),
                    format!("{}{suffix}", options.path),
                );
            }
        }
        cleanup_temporary();
        return Err(ProjectionError::message(format!(
            "install projection replacement: {err}"
        )));
    }
    restrict_permissions(&options.path, 0o600);
    if had_old {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{backup}{suffix}"));
        }
    }
    cleanup_temporary();
    drop(FileExt::unlock(&lock));
    Ok(())
}

pub fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or_default()
}

pub fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default()
}

/// Applies a private mode on the platforms where it is a filesystem property.
pub fn restrict_permissions(path: &str, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}
