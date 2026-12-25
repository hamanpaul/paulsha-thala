//! M4 WP2 開檔入口與維護鎖 fixture（F-REL11、F-REL12、F-REL28、F-REL35）。

#[cfg(unix)]
use std::fs;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use tempfile::tempdir;
use thala_domain::release::SchemaRangeRecord;
use thala_store::connection::{
    open_checked, open_for_migration, open_for_restore, try_lock_maintenance_exclusive, StoreError,
    BUSY_TIMEOUT_MS,
};
use thala_store::migrate::{migrate_with, MIGRATIONS};

const V5_RANGE: SchemaRangeRecord = SchemaRangeRecord {
    readable_min: 5,
    readable_max: 5,
    writable_min: 5,
    writable_max: 5,
    migrates_to: Some(5),
};

fn db_path(directory: &Path) -> PathBuf {
    directory.join("state.db")
}

fn maintenance_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(".maint");
    PathBuf::from(value)
}

fn create_database(path: &Path, migrations: &[(u32, &str)]) {
    let mut conn = Connection::open(path).expect("create fixture database");
    migrate_with(&mut conn, migrations, None).expect("migrate fixture database");
    conn.pragma_update(None, "journal_mode", "WAL")
        .expect("set WAL mode");
}

fn insert_promotion(conn: &Connection, state: &str) {
    conn.execute_batch(
        "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
         VALUES ('build-test', '{}', 'sha-test', 1);",
    )
    .expect("release record seed");
    conn.execute(
        "INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state,
                                       requested_seq, updated_seq)
         VALUES ('promotion-test', 'build-test', 'sha-test', 'test', ?1, 1, 1)",
        [state],
    )
    .expect("promotion seed");
}

#[test]
fn s17c_9_daemon_and_cli_never_migrate() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..4]);

    let error = open_checked(&path, &V5_RANGE, true)
        .expect_err("v4 must be refused by the non-migrating entry");
    assert!(matches!(
        error,
        StoreError::SchemaNeedsMigration { db: 4, required: 5 }
    ));
    let conn = Connection::open(&path).expect("inspect database after refusal");
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        4
    );
}

#[test]
fn s17c_9_store_refuses_newer_schema() {
    let fixture = thala_store::migrate::fixture_schema_version();
    let latest = MIGRATIONS.last().unwrap().0;
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    {
        let conn = Connection::open(&path).expect("mark fixture newer");
        conn.execute(
            "INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (?1, ?1, ?1)",
            [fixture],
        )
        .expect("v7 compatibility row");
        conn.pragma_update(None, "user_version", fixture)
            .expect("set v7");
        insert_promotion(&conn, "switched");
    }

    for want_write in [false, true] {
        let error = open_checked(&path, &V5_RANGE, want_write)
            .expect_err("v5 binary must refuse v7 schema");
        assert!(matches!(
            error,
            StoreError::SchemaNewerThanBinary {
                db,
                max_known: 5
            } if db == fixture
        ));
    }
    let error = open_for_migration(&path, Some("promotion-test"), None)
        .expect_err("migration runner must refuse v7 schema");
    assert!(matches!(
        error,
        StoreError::SchemaNewerThanBinary {
            db,
            max_known
        } if db == fixture && max_known == latest
    ));

    let conn = Connection::open(&path).expect("inspect database after refusal");
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        i64::from(fixture)
    );
}

#[test]
fn open_for_migration_without_guard_refuses_newer_schema() {
    let fixture = thala_store::migrate::fixture_schema_version();
    let latest = MIGRATIONS.last().unwrap().0;
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let conn = Connection::open(&path).expect("mark fixture newer");
    conn.pragma_update(None, "user_version", fixture)
        .expect("set v7");
    drop(conn);

    let error = open_for_migration(&path, None, None)
        .expect_err("init entry must refuse an initialized newer schema");
    assert!(matches!(
        error,
        StoreError::SchemaNewerThanBinary {
            db,
            max_known
        } if db == fixture && max_known == latest
    ));
    let conn = Connection::open(&path).expect("inspect database after refusal");
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        i64::from(fixture)
    );
}

#[test]
fn rejected_migration_guard_does_not_create_a_missing_database() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());

    let error = open_for_migration(&path, Some("missing-promotion"), None)
        .expect_err("guarded migration requires an existing database");
    assert!(matches!(
        error,
        StoreError::MaintenanceLockInvalid(_) | StoreError::SchemaNeedsMigration { .. }
    ));
    assert!(
        !path.exists(),
        "rejected guard must not leave an empty database"
    );
}

#[test]
fn open_for_migration_guard_rejects_non_switched_state() {
    for state in ["requested", "waiting_drain", "backed_up", "healthy"] {
        let directory = tempdir().expect("temporary directory");
        let path = db_path(directory.path());
        create_database(&path, &MIGRATIONS[..5]);
        let conn = Connection::open(&path).expect("seed promotion state");
        insert_promotion(&conn, state);
        drop(conn);

        let error = open_for_migration(&path, Some("promotion-test"), None)
            .expect_err("only Switched may use the migration entry");
        assert!(matches!(error, StoreError::SchemaNeedsMigration { .. }));
    }
}

#[test]
fn open_for_migration_guard_accepts_switched_state_unit_case() {
    // WP2 unit boundary only. F-REL28's verified backup, gates, active-work checks,
    // and complete Requested-to-Healthy path remain the WP11 integration fixture.
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let conn = Connection::open(&path).expect("seed switched promotion");
    insert_promotion(&conn, "switched");
    drop(conn);
    let receipt = open_for_migration(&path, Some("promotion-test"), None)
        .expect("Switched promotion may use the migration entry");
    assert_eq!(
        receipt
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        i64::from(MIGRATIONS.last().unwrap().0)
    );
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    ));
    drop(receipt);
    drop(try_lock_maintenance_exclusive(&path).expect("migration receipt drop releases lock"));
}

#[test]
fn s17c_9_every_store_open_entry_takes_maintenance_lock_first() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let blocked_path = directory.path().join("newer.db");
    create_database(&blocked_path, &MIGRATIONS[..5]);
    let newer = Connection::open(&blocked_path).expect("mark blocked fixture newer");
    newer
        .pragma_update(None, "user_version", 6)
        .expect("set blocked fixture v6");
    drop(newer);
    let lock_path = maintenance_path(&blocked_path);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("create maintenance lock fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        lock.set_permissions(fs::Permissions::from_mode(0o600))
            .expect("set private lock permissions");
    }
    lock.try_lock().expect("hold exclusive maintenance lock");

    let read_path = blocked_path.clone();
    let read = std::thread::spawn(move || open_checked(&read_path, &V5_RANGE, false));
    let write_path = blocked_path.clone();
    let write = std::thread::spawn(move || open_checked(&write_path, &V5_RANGE, true));
    let migration_path = blocked_path.clone();
    let migration = std::thread::spawn(move || open_for_migration(&migration_path, None, None));
    for result in [
        read.join().unwrap(),
        write.join().unwrap(),
        migration.join().unwrap(),
    ] {
        assert!(matches!(result, Err(StoreError::MaintenanceInProgress)));
    }
    assert!(
        !PathBuf::from(format!("{}-wal", blocked_path.display())).exists()
            && !PathBuf::from(format!("{}-shm", blocked_path.display())).exists(),
        "a lock-blocked entry must not open SQLite"
    );
    assert_eq!(BUSY_TIMEOUT_MS, 5000);
    drop(lock);

    let receipt = open_checked(&path, &V5_RANGE, false).expect("shared lock entry");
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    ));
    drop(receipt);
    let exclusive = try_lock_maintenance_exclusive(&path).expect("receipt drop releases lock");
    drop(exclusive);

    for want_write in [false, true] {
        let receipt = open_checked(&path, &V5_RANGE, want_write).expect("checked open receipt");
        assert!(matches!(
            try_lock_maintenance_exclusive(&path),
            Err(StoreError::MaintenanceInProgress)
        ));
        drop(receipt);
        drop(try_lock_maintenance_exclusive(&path).expect("checked receipt releases lock"));
    }

    let init_path = directory.path().join("init.db");
    drop(Connection::open(&init_path).expect("create empty init database"));
    let receipt = open_for_migration(&init_path, None, None).expect("init migration receipt");
    assert!(matches!(
        try_lock_maintenance_exclusive(&init_path),
        Err(StoreError::MaintenanceInProgress)
    ));
    drop(receipt);
    drop(try_lock_maintenance_exclusive(&init_path).expect("migration receipt releases lock"));
}

#[cfg(unix)]
#[test]
fn maintenance_lock_rejects_symlinks_and_non_regular_files() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let lock_path = maintenance_path(&path);
    let target = directory.path().join("target");
    fs::write(&target, "preserve target").expect("symlink target");
    symlink(&target, &lock_path).expect("symlink maintenance lock");
    assert!(matches!(
        open_checked(&path, &V5_RANGE, false),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
    assert_eq!(fs::read_to_string(&target).unwrap(), "preserve target");

    fs::remove_file(&lock_path).expect("remove symlink");
    fs::create_dir(&lock_path).expect("directory maintenance lock");
    assert!(matches!(
        open_checked(&path, &V5_RANGE, false),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
}

// 還原（§9.5）只在 Linux 容器內執行；非 unix 平台的 `open_for_restore` 無法驗證鎖描述元的檔案身分而一律拒絕（fail-closed），
// 由下方的 `open_for_restore_fails_closed_on_non_unix` 斷言。
#[cfg(unix)]
#[test]
fn open_for_restore_is_writable_without_migrating_or_taking_a_shared_lock() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let marker = Connection::open(&path).expect("mark database version");
    marker
        .pragma_update(None, "user_version", 4)
        .expect("mark v4 without changing fixture schema");
    drop(marker);

    let lock = try_lock_maintenance_exclusive(&path).expect("take maintenance exclusive lock");
    let conn = open_for_restore(&path, &lock).expect("restore entry accepts its exclusive lock");
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        4,
        "restore entry does not migrate"
    );
    conn.execute(
        "INSERT INTO forge_etags(object_key, last_response, fetched_unix)
         VALUES ('restore-write', '{}', 1)",
        [],
    )
    .expect("restore entry is writable");
    assert!(matches!(
        open_checked(&path, &V5_RANGE, false),
        Err(StoreError::MaintenanceInProgress)
    ));

    drop(conn);
    drop(lock);
    let inspect = Connection::open(&path).expect("inspect restored database");
    assert_eq!(
        inspect
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        4
    );
    assert_eq!(
        inspect
            .query_row(
                "SELECT count(*) FROM forge_etags WHERE object_key = 'restore-write'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn open_for_restore_rejects_a_lock_for_another_database() {
    let directory = tempdir().expect("temporary directory");
    let first_path = directory.path().join("first.db");
    let second_path = directory.path().join("second.db");
    create_database(&first_path, &MIGRATIONS[..5]);
    create_database(&second_path, &MIGRATIONS[..5]);
    let lock = try_lock_maintenance_exclusive(&first_path).expect("exclusive lock for first DB");

    assert!(matches!(
        open_for_restore(&second_path, &lock),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
}

#[cfg(unix)]
#[test]
fn open_for_restore_rejects_lock_path_replaced_by_symlink_after_fd_open() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let lock = try_lock_maintenance_exclusive(&path).expect("open and hold original lock fd");
    let lock_path = maintenance_path(&path);
    let target = directory.path().join("attacker-lock-target");
    fs::write(&target, b"target remains unchanged").expect("create symlink target");
    fs::remove_file(&lock_path).expect("remove the lock directory entry while retaining fd");
    symlink(&target, &lock_path).expect("replace lock path with a symlink");

    assert!(matches!(
        open_for_restore(&path, &lock),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
    assert_eq!(fs::read(&target).unwrap(), b"target remains unchanged");
}

#[test]
fn maintenance_lock_has_database_owner_and_private_mode() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    let receipt = open_checked(&path, &V5_RANGE, false).expect("open checked DB");
    drop(receipt);

    #[cfg(unix)]
    {
        let lock_path = maintenance_path(&path);
        let metadata = fs::metadata(&lock_path).expect("maintenance lock metadata");
        let db_metadata = fs::metadata(&path).expect("database metadata");
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        assert_eq!(
            (metadata.uid(), metadata.gid()),
            (db_metadata.uid(), db_metadata.gid())
        );
        assert_eq!(metadata.permissions().mode() & 0o7777, 0o600);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn root_lock_creation_matches_database_owner_and_requires_existing_database() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let effective_uid = fs::read_to_string("/proc/self/status")
        .expect("read process status")
        .lines()
        .find_map(|line| {
            let mut fields = line.split_whitespace();
            (fields.next()? == "Uid:")
                .then(|| fields.nth(1)?.parse::<u32>().ok())
                .flatten()
        })
        .expect("parse effective uid from Uid status line");
    if effective_uid != 0 {
        return;
    }

    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    create_database(&path, &MIGRATIONS[..5]);
    std::os::unix::fs::chown(&path, Some(65_534), Some(65_534)).expect("set fixture DB owner");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("set DB mode");
    drop(open_checked(&path, &V5_RANGE, false).expect("root-created lock for existing DB"));

    let lock_metadata = fs::metadata(maintenance_path(&path)).expect("maintenance metadata");
    assert_eq!((lock_metadata.uid(), lock_metadata.gid()), (65_534, 65_534));
    assert_eq!(lock_metadata.permissions().mode() & 0o7777, 0o600);

    let missing = directory.path().join("missing.db");
    assert!(matches!(
        open_for_migration(&missing, None, None),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
    assert!(!maintenance_path(&missing).exists());
}

#[test]
fn migrate_with_seed_is_committed_in_the_migration_transaction() {
    let directory = tempdir().expect("temporary directory");
    let path = db_path(directory.path());
    let mut conn = Connection::open(&path).expect("create initialization database");
    let seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES ('gate-init', 'intake_closed', 'init', 'initialization', 1)",
            [],
        )?;
        tx.execute(
            "INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, 'volume-test', 1)",
            [],
        )?;
        Ok(())
    };
    migrate_with(&mut conn, MIGRATIONS, Some(&seed)).expect("migrate and seed atomically");
    assert_eq!(
        conn.query_row("SELECT count(*) FROM dispatch_gates", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row("SELECT count(*) FROM volume_identity", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn migrate_with_seed_failure_rolls_back_migrations_and_seed() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    let seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        tx.execute_batch("INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, 'v', 1);")?;
        tx.execute_batch("THIS IS NOT SQL;")?;
        Ok(())
    };
    assert!(migrate_with(&mut conn, MIGRATIONS, Some(&seed)).is_err());
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='volume_identity'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[cfg(not(unix))]
#[test]
fn open_for_restore_fails_closed_on_non_unix() {
    let directory = tempdir().expect("temporary directory");
    let db = directory.path().join("state.db");
    {
        let connection = Connection::open(&db).expect("create database");
        connection
            .execute_batch("PRAGMA user_version = 4;")
            .expect("mark version");
    }
    let lock = try_lock_maintenance_exclusive(&db).expect("exclusive maintenance lock");
    let error = open_for_restore(&db, &lock).expect_err("non-unix restore entry must refuse");
    assert!(
        matches!(error, StoreError::MaintenanceLockInvalid(_)),
        "unexpected error: {error:?}"
    );
}
