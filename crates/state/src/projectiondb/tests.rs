use super::*;

fn temps() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("projectiondb-")
        .tempdir()
        .expect("temp dir")
}

fn migration_v1(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE probe(value TEXT NOT NULL)")?;
    tx.execute("INSERT INTO probe(value) VALUES('v1')", [])?;
    Ok(())
}

fn migration_v3(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE later(value TEXT NOT NULL)")?;
    Ok(())
}

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    apply: migration_v1,
}];

fn options(path: &str) -> OpenOptions {
    OpenOptions {
        path: path.to_string(),
        memory_name: "test".to_string(),
        migrations: MIGRATIONS.to_vec(),
        ..OpenOptions::default()
    }
}

#[test]
fn open_disk_applies_declared_pragmas_and_private_permissions() {
    let dir = temps();
    let path = dir.path().join("nested/v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    let handle = open(&options(&path_text)).expect("open");
    assert_eq!(handle.status.mode, Mode::Disk);
    assert_eq!(handle.status.state, State::Ready);
    assert_eq!(handle.status.path, path_text);
    let journal: String = handle
        .conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(journal.to_lowercase(), "wal");
    let foreign_keys: i64 = handle
        .conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .expect("foreign keys");
    assert_eq!(foreign_keys, 1);
    let busy_timeout: i64 = handle
        .conn
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .expect("busy timeout");
    assert_eq!(busy_timeout, BUSY_TIMEOUT_MS);
    let size_limit: i64 = handle
        .conn
        .query_row("PRAGMA journal_size_limit", [], |row| row.get(0))
        .expect("journal size limit");
    assert_eq!(size_limit, WAL_SIZE_LIMIT);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(&path).expect("db").permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = std::fs::metadata(path.parent().expect("parent"))
            .expect("dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
}

#[test]
fn blank_path_opens_an_in_memory_projection() {
    let handle = open(&OpenOptions {
        path: "   ".to_string(),
        migrations: MIGRATIONS.to_vec(),
        ..OpenOptions::default()
    })
    .expect("open");
    assert_eq!(handle.status.mode, Mode::Memory);
    assert!(handle.status.path.is_empty());
    let version: i32 = handle
        .conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("schema");
    assert_eq!(version, 1);
}

#[test]
fn future_schema_keeps_the_file_and_reads_degraded_in_memory() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    {
        let conn = Connection::open(&path).expect("seed");
        conn.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations(version, applied_at) VALUES(99, 0);",
        )
        .expect("seed schema");
    }
    let handle = open(&options(&path_text)).expect("degraded open");
    assert_eq!(handle.status.state, State::Degraded);
    assert_eq!(handle.status.mode, Mode::Memory);
    assert!(handle.status.last_error.contains("newer than supported"));
    assert!(
        handle.status.quarantined_path.is_empty(),
        "a future schema is never quarantined"
    );
    assert!(path.exists(), "the newer file is kept intact");
    assert_eq!(inspect(&path_text).schema, 99);
}

#[test]
fn future_schema_with_require_disk_reports_its_identity() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    {
        let conn = Connection::open(&path).expect("seed");
        conn.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations(version, applied_at) VALUES(99, 0);",
        )
        .expect("seed schema");
    }
    let err = match open(&OpenOptions {
        require_disk: true,
        ..options(&path_text)
    }) {
        Err(err) => err,
        Ok(_) => panic!("require_disk must not serve memory"),
    };
    assert!(matches!(err, ProjectionError::FutureSchema(_)));
    assert!(!err.is_corruption());
}

#[test]
fn a_migration_gap_is_refused() {
    let mut conn = Connection::open_in_memory().expect("memory");
    let migrations = [
        Migration {
            version: 1,
            apply: migration_v1,
        },
        Migration {
            version: 3,
            apply: migration_v3,
        },
    ];
    let err = apply_migrations(&mut conn, &migrations).expect_err("gap");
    assert!(
        err.to_string()
            .contains("projection migration gap after version 1")
    );
    let applied: i32 = conn
        .query_row(
            "SELECT COALESCE(MAX(version),0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .expect("schema");
    assert_eq!(applied, 1);
}

#[test]
fn corruption_is_quarantined_and_the_projection_reopened() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    std::fs::write(&path, b"this is not a database, not even close").expect("garbage");
    let handle = open(&options(&path.to_string_lossy())).expect("open");
    assert_eq!(handle.status.mode, Mode::Disk);
    let quarantined = handle.status.quarantined_path.clone();
    assert!(
        quarantined.contains(".corrupt-"),
        "quarantine path missing: {quarantined}"
    );
    assert!(Path::new(&quarantined).exists());
    let version: i32 = handle
        .conn
        .query_row(
            "SELECT COALESCE(MAX(version),0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .expect("schema");
    assert_eq!(version, 1);
}

#[test]
fn an_undeletable_target_is_never_quarantined() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    std::fs::create_dir(&path).expect("directory in the db's place");
    let handle = open(&options(&path.to_string_lossy())).expect("open");
    assert_eq!(handle.status.mode, Mode::Memory);
    assert_eq!(handle.status.state, State::Degraded);
    assert!(handle.status.quarantined_path.is_empty());
    assert!(
        path.is_dir(),
        "a busy or permission failure renames nothing"
    );
}

#[test]
fn read_only_inspect_reads_schema_and_integrity_without_repairing() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    drop(open(&options(&path_text)).expect("open"));
    let inspection = inspect(&path_text);
    assert!(inspection.exists);
    assert_eq!(inspection.schema, 1);
    assert_eq!(inspection.integrity, "ok");
    assert!(inspection.size > 0);
    assert!(inspection.error.is_empty());
}

#[test]
fn inspect_reports_a_missing_projection_without_creating_it() {
    let dir = temps();
    let path = dir.path().join("absent.sqlite");
    let path_text = path.to_string_lossy().to_string();
    let inspection = inspect(&path_text);
    assert!(!inspection.exists);
    assert!(!path.exists());
    assert!(open_read_only(&path_text).is_err());
    assert!(
        !path.exists(),
        "a read-only open never creates the database"
    );
}

#[test]
fn rebuild_populates_and_swaps_the_replacement_in() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    {
        let handle = open(&options(&path_text)).expect("open");
        handle
            .conn
            .execute("UPDATE probe SET value='old'", [])
            .expect("seed");
    }
    rebuild(&options(&path_text), |conn| {
        conn.execute("UPDATE probe SET value='new'", [])?;
        Ok(conn)
    })
    .expect("rebuild");
    let handle = open(&options(&path_text)).expect("reopen");
    let value: String = handle
        .conn
        .query_row("SELECT value FROM probe", [], |row| row.get(0))
        .expect("value");
    assert_eq!(value, "new");
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .expect("dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.contains(".replaced-") || name.contains(".rebuild-1"))
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
}

#[test]
fn rebuild_keeps_the_old_projection_when_populating_fails() {
    let dir = temps();
    let path = dir.path().join("v1.sqlite");
    let path_text = path.to_string_lossy().to_string();
    {
        let handle = open(&options(&path_text)).expect("open");
        handle
            .conn
            .execute("UPDATE probe SET value='old'", [])
            .expect("seed");
    }
    let err = rebuild(&options(&path_text), |conn| {
        conn.execute("UPDATE probe SET value='half'", [])?;
        Err(ProjectionError::message("populate refused"))
    })
    .expect_err("populate failure");
    assert!(err.to_string().contains("populate projection replacement"));
    let handle = open(&options(&path_text)).expect("reopen");
    let value: String = handle
        .conn
        .query_row("SELECT value FROM probe", [], |row| row.get(0))
        .expect("value");
    assert_eq!(value, "old");
}

#[test]
fn rebuild_requires_a_disk_path() {
    let err = rebuild(
        &OpenOptions {
            path: "  ".to_string(),
            ..OpenOptions::default()
        },
        Ok,
    )
    .expect_err("memory rebuild");
    assert!(err.to_string().contains("requires a disk path"));
}

#[test]
fn status_json_uses_the_declared_keys() {
    let status = Status {
        state: State::Degraded,
        mode: Mode::Memory,
        revision: 7,
        indexed: 1,
        total: 2,
        pending: 3,
        failed: 4,
        last_error: "boom".to_string(),
        quarantined_path: "x.corrupt-1".to_string(),
        ..Status::default()
    };
    let json = serde_json::to_value(&status).expect("json");
    assert_eq!(json["state"], "degraded");
    assert_eq!(json["mode"], "memory");
    assert_eq!(json["revision"], 7);
    assert_eq!(json["indexed"], 1);
    assert_eq!(json["lastError"], "boom");
    assert_eq!(json["quarantinedPath"], "x.corrupt-1");
    assert!(json.get("path").is_none(), "empty path is omitted");
}
