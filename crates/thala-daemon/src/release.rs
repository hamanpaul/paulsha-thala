//! Core release installation, promotion and guarded database restore (M4 §9).
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Stdio;
use std::process::{Child, Command};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::{DaemonConfig, DeploymentKind};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest as _, Sha256};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::release::*;
use thala_store::connection::{StoreConnectionReceipt, StoreError};
use thala_store::{facts, write};

pub const DAEMON_PROTOCOL: u32 = 1;
pub const MONITOR_WIRE: u32 = 3;

static EXECUTABLE: OnceLock<PathBuf> = OnceLock::new();

/// Bin main injects the executing path; library code never reads process environment.
pub fn set_executable(path: PathBuf) -> io::Result<()> {
    EXECUTABLE
        .set(path)
        .map_err(|_| invalid("release executable already initialized"))
}

fn executable() -> io::Result<&'static Path> {
    EXECUTABLE
        .get()
        .map(PathBuf::as_path)
        .ok_or_else(|| invalid("release executable must be injected by bin main"))
}

#[cfg(feature = "test-support")]
static RELEASE_PAUSE: OnceLock<(String, PathBuf)> = OnceLock::new();

/// Bin main supplies the optional test handshake, following the crash-point injection contract.
#[cfg(feature = "test-support")]
pub fn arm_pause(point: Option<String>, directory: Option<PathBuf>) -> io::Result<()> {
    if let Some(point) = point {
        let directory = directory.ok_or_else(|| invalid("release pause requires directory"))?;
        RELEASE_PAUSE
            .set((point, directory))
            .map_err(|_| invalid("release pause already armed"))?;
    }
    Ok(())
}

fn invalid(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.into())
}

fn close_release_switch_gate(connection: &Connection) -> io::Result<()> {
    crate::gates::set_gate(connection, "ReleaseSwitch", true)
}

fn store(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn random() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(store)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn mode(path: &Path, value: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(value))?;
    }
    #[cfg(not(unix))]
    let _ = (path, value);
    Ok(())
}
fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
fn sync_database(path: &Path) -> io::Result<()> {
    // Windows 的 sync_all 需要寫入權限。只開啟既有檔案，不建立或截斷資料庫。
    OpenOptions::new().write(true).open(path)?.sync_all()
}
fn suffix(path: &Path, value: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(value);
    PathBuf::from(name)
}
fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
pub fn sha256(path: &Path) -> io::Result<Digest> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(Digest(hash.finalize().into()))
}

// Registration is taken BEFORE opening SQLite and held until AFTER closing it. A mutex orders
// registration against maintenance requests, eliminating the check/open race. Monitor has the
// same protocol, with its own transport counter. The main loop drops its owned connection.
#[derive(Default)]
struct Maintenance {
    requested: bool,
    connections: usize,
}
static MAINTENANCE: OnceLock<Mutex<BTreeMap<PathBuf, Maintenance>>> = OnceLock::new();
struct MaintenanceReceipt(PathBuf);
impl Drop for MaintenanceReceipt {
    fn drop(&mut self) {
        if let Ok(mut all) = MAINTENANCE.get_or_init(Default::default).lock() {
            if let Some(state) = all.get_mut(&self.0) {
                state.connections = state.connections.saturating_sub(1);
            }
        }
    }
}
pub fn register_connection(database: &Path) -> io::Result<impl Drop> {
    let mut all = MAINTENANCE
        .get_or_init(Default::default)
        .lock()
        .map_err(store)?;
    let state = all.entry(database.to_owned()).or_default();
    if state.requested {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "MaintenanceInProgress",
        ));
    }
    state.connections += 1;
    Ok(MaintenanceReceipt(database.to_owned()))
}
pub fn maintenance_requested(database: &Path) -> bool {
    MAINTENANCE
        .get_or_init(Default::default)
        .lock()
        .map_or(true, |all| all.get(database).is_some_and(|s| s.requested))
}
fn set_maintenance(database: &Path, requested: bool) {
    MAINTENANCE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(database.to_owned())
        .or_default()
        .requested = requested;
    crate::monitor::server::set_maintenance(requested);
}
fn connections_drained(database: &Path, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        let empty = MAINTENANCE
            .get_or_init(Default::default)
            .lock()
            .is_ok_and(|all| all.get(database).map_or(true, |s| s.connections == 0));
        if empty {
            return true;
        }
        if start.elapsed() >= timeout {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Test-support handshake for an in-flight daemon worker, before its next database use.
#[cfg(feature = "test-support")]
pub fn pause_worker_connection() -> io::Result<()> {
    pause("worker_connection")
}

/// Exercise the supervisor's drain protocol with a fixture-owned restore operation.
#[cfg(feature = "test-support")]
pub fn with_fixture_maintenance<T>(
    database: &Path,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    struct Reset<'a>(&'a Path);
    impl Drop for Reset<'_> {
        fn drop(&mut self) {
            set_maintenance(self.0, false);
        }
    }
    set_maintenance(database, true);
    let _reset = Reset(database);
    if !connections_drained(database, Duration::from_secs(5)) {
        return Err(invalid("fixture worker did not drain"));
    }
    operation()
}

/// VACUUM INTO never overwrites an existing backup. Only a new partial output is removed on error.
pub fn backup_database(database: &Path, backup: &Path) -> io::Result<Digest> {
    match fs::symlink_metadata(backup) {
        Ok(_) => return Err(invalid("backup already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = backup
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    mode(parent, 0o700)?;
    let connection =
        thala_store::connection::open_checked(database, &crate::cli::current_schema_range(), true)
            .map_err(store)?;
    // Each invocation owns only this private directory. Publishing a hard link is atomic and
    // refuses any existing destination, even if another process finished after our first check.
    let staging = parent.join(format!(".backup-{}", random()?));
    let directory = fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    directory.create(&staging)?;
    let temporary = staging.join("backup.sqlite");
    let result = (|| {
        pause("backup_before_vacuum")?;
        connection
            .execute("VACUUM INTO ?1", [temporary.to_string_lossy().as_ref()])
            .map_err(store)?;
        mode(&temporary, 0o600)?;
        sync_database(&temporary)?;
        let digest = sha256(&temporary)?;
        fs::hard_link(&temporary, backup)?;
        sync_dir(parent)?;
        Ok(digest)
    })();
    // Never unlink `backup` here: a competing successful call may own that path.
    let _ = fs::remove_dir_all(&staging);
    result
}

struct MaintenanceLockReceipt(File);

impl std::ops::Deref for MaintenanceLockReceipt {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for MaintenanceLockReceipt {
    #[allow(clippy::incompatible_msrv)] // Workspace pins the std file-lock API.
    fn drop(&mut self) {
        // A concurrent fork may still hold a duplicate fd. End this restore's critical
        // section explicitly, including error exits, before any checked reopen.
        let _ = self.0.unlock();
    }
}

fn lock_restore(
    database: &Path,
    start: Instant,
    timeout: Duration,
) -> io::Result<MaintenanceLockReceipt> {
    loop {
        match thala_store::connection::try_lock_maintenance_exclusive(database) {
            Ok(lock) => return Ok(MaintenanceLockReceipt(lock)),
            Err(StoreError::MaintenanceInProgress) if start.elapsed() < timeout => thread::sleep(
                Duration::from_millis(100).min(timeout.saturating_sub(start.elapsed())),
            ),
            Err(e) => return Err(store(e)),
        }
    }
}
fn counts(connection: &Connection) -> io::Result<(u32, u64, u64)> {
    Ok((
        connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(store)?,
        connection
            .query_row("SELECT coalesce(max(next),0) FROM sequence", [], |r| {
                r.get(0)
            })
            .map_err(store)?,
        connection
            .query_row("SELECT count(*) FROM claims", [], |r| r.get(0))
            .map_err(store)?,
    ))
}
fn exclusive_database(
    database: &Path,
    lock: &File,
    start: Instant,
    timeout: Duration,
) -> io::Result<Connection> {
    loop {
        let result = (|| {
            let connection =
                thala_store::connection::open_for_restore(database, lock).map_err(store)?;
            connection.busy_timeout(Duration::ZERO).map_err(store)?;
            connection
                .pragma_update(None, "locking_mode", "EXCLUSIVE")
                .map_err(store)?;
            connection
                .execute_batch("BEGIN EXCLUSIVE; COMMIT;")
                .map_err(store)?;
            Ok(connection)
        })();
        match result {
            Ok(c) => return Ok(c),
            Err(_) if start.elapsed() < timeout => thread::sleep(
                Duration::from_millis(100).min(timeout.saturating_sub(start.elapsed())),
            ),
            Err(e) => return Err(e),
        }
    }
}
fn notify(tx: &rusqlite::Transaction<'_>) -> io::Result<i64> {
    let seq = thala_store::seq::next_seq(tx).map_err(store)?;
    let cursor: i64 = tx
        .query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='notifications'),0)",
            [],
            |r| r.get(0),
        )
        .map_err(store)?;
    let event = thala_domain::projection::notification_event_id(
        thala_domain::projection::NotificationKind::ReleaseChanged,
        None,
        Seq(seq as u64),
        0,
        thala_domain::projection::MonitorCursor(cursor),
    );
    tx.execute("INSERT INTO notifications(kind,cursor_seq,event_id,created_at_core) VALUES ('release_changed',?1,?2,?3)",params![seq,event,now()]).map_err(store)?;
    Ok(seq)
}

/// Shared restore implementation. None is the manual entry; Some is guarded automatic rollback.
/// The maintenance lock is held across comparison, preparation, journal finalization and rename.
pub fn restore_database(
    database: &Path,
    backup: &Path,
    promotion: Option<&str>,
    accept_loss: bool,
    origin: &str,
    timeout: Duration,
) -> io::Result<Digest> {
    let start = Instant::now();
    let lock = lock_restore(database, start, timeout)?;
    let backup_digest = sha256(backup)?;
    let backup_connection = thala_store::connection::open_read_only(backup).map_err(store)?;
    let saved = counts(&backup_connection)?;
    let existing = database.try_exists()?;
    let live = if existing {
        let connection =
            thala_store::connection::open_for_restore(database, &lock).map_err(store)?;
        connection
            .pragma_update(None, "query_only", true)
            .map_err(store)?;
        // Guard reads no new-schema content except the explicitly authorized promotion columns.
        if let Some(id) = promotion {
            let (state,expected,from): (String,Option<String>,Option<String>)=connection.query_row(
                "SELECT state,backup_sha256,from_release FROM release_promotions WHERE promotion_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(store)?;
            if state != "rolling_back"
                || expected.as_deref() != Some(backup_digest.to_string().as_str())
            {
                return Err(invalid(
                    "automatic restore requires RollingBack and verified backup",
                ));
            }
            let from = from.ok_or_else(|| invalid("restore requires previous release"))?;
            let json: String = connection
                .query_row(
                    "SELECT manifest_json FROM release_records WHERE release_id=?1",
                    [from],
                    |r| r.get(0),
                )
                .map_err(store)?;
            let manifest: ReleaseManifestRecord =
                serde_json::from_slice(json.as_bytes()).map_err(store)?;
            if saved.0 != manifest.schema_version {
                return Err(invalid("backup schema differs from previous release"));
            }
        }
        match counts(&connection) {
            Ok(c) => Some(c),
            Err(e) if !accept_loss => {
                return Err(invalid(format!(
                    "unreadable current database; --accept-loss required: {e}"
                )))
            }
            Err(_) => None,
        }
    } else {
        if promotion.is_some() {
            return Err(invalid("automatic restore requires current database"));
        }
        None
    };
    if promotion.is_none()
        && existing
        && (live.is_none() || live.is_some_and(|c| c.0 > saved.0 || c.1 > saved.1 || c.2 > saved.2))
        && !accept_loss
    {
        let mut extra = Vec::<String>::new();
        if let Ok(c) = thala_store::connection::open_for_restore(database, &lock) {
            c.pragma_update(None, "query_only", true).map_err(store)?;
            if let Ok(mut statement) = c.prepare("SELECT claim_id FROM claims ORDER BY claim_id") {
                if let Ok(rows) = statement.query_map([], |r| r.get::<_, String>(0)) {
                    for id in rows.flatten() {
                        let has: bool = backup_connection
                            .query_row(
                                "SELECT EXISTS(SELECT 1 FROM claims WHERE claim_id=?1)",
                                [&id],
                                |r| r.get(0),
                            )
                            .map_err(store)?;
                        if !has {
                            extra.push(id);
                            if extra.len() == 50 {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let loss = live.map_or_else(
            || "current=unreadable".to_owned(),
            |current| {
                format!(
                    "seq_range={}..{}; claim_delta={}",
                    saved.1,
                    current.1,
                    current.2.saturating_sub(saved.2)
                )
            },
        );
        return Err(invalid(format!(
            "--accept-loss required: current={live:?} backup={saved:?}; {loss}; extra claims={extra:?}"
        )));
    }
    drop(backup_connection);
    let temporary = suffix(database, ".restore-tmp");
    for tail in ["", ".maint", "-wal", "-shm", "-journal"] {
        remove_if_exists(&suffix(&temporary, tail))?;
    }
    let result = (|| {
        let mut source = File::open(backup)?;
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        mode(&temporary, 0o600)?;
        io::copy(&mut source, &mut target)?;
        target.sync_all()?;
        drop(target);
        if sha256(&temporary)? != backup_digest {
            return Err(invalid("backup digest mismatch"));
        }
        {
            let mut connection = thala_store::connection::open_checked(
                &temporary,
                &crate::cli::current_schema_range(),
                true,
            )
            .map_err(store)?;
            let tx = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(store)?;
            let seq = notify(&tx)?;
            if let Some(id) = promotion {
                let changed=tx.execute("UPDATE release_promotions SET state='rolled_back',reason='restored_from_backup',updated_seq=?1 WHERE promotion_id=?2",params![seq,id]).map_err(store)?;
                if changed != 1 {
                    return Err(invalid("promotion absent from backup"));
                }
            } else {
                tx.execute("UPDATE release_promotions SET state='rolled_back',reason='restored_from_backup',updated_seq=?1 WHERE state IN ('requested','waiting_drain','backed_up','switched','rolling_back')",[seq]).map_err(store)?;
                let payload = serde_json::json!({"backup":backup.file_name().map(|s|s.to_string_lossy()),"backup_sha256":backup_digest,"accept_loss":accept_loss,"current":live.map(|c|serde_json::json!({"schema":c.0,"seq":c.1,"claims":c.2})).unwrap_or_else(||serde_json::json!(if existing {"unreadable"} else {"absent"})),"saved":{"schema":saved.0,"seq":saved.1,"claims":saved.2}});
                tx.execute("INSERT INTO release_requests(request_seq,kind,payload_json,origin,requested_unix,processed_unix,outcome) VALUES (?1,'manual_restore',?2,?3,?4,?4,'done')",params![seq,payload.to_string(),origin,now()]).map_err(store)?;
                if origin == "upgrade" || origin == "operator" {
                    write::set_dispatch_gate_tx(
                        &tx,
                        DispatchGateReason::Drain,
                        "upgrade",
                        "restored_from_backup",
                        true,
                    )
                    .map_err(store)?;
                }
            }
            write::set_dispatch_gate_tx(
                &tx,
                DispatchGateReason::ReleaseSwitch,
                "restore",
                "restored_from_backup",
                false,
            )
            .map_err(store)?;
            tx.commit().map_err(store)?;
            connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(store)?;
        }
        remove_if_exists(&suffix(&temporary, ".maint"))?;
        if suffix(&temporary, "-wal").exists() || suffix(&temporary, "-shm").exists() {
            return Err(invalid("restore-tmp still has sidecars"));
        }
        sync_database(&temporary)?;
        pause("restore_pre_rename")?;
        let live_connection = if existing {
            let connection = exclusive_database(database, &lock, start, timeout)?;
            if let Some(id) = promotion {
                let state: String = connection
                    .query_row(
                        "SELECT state FROM release_promotions WHERE promotion_id=?1",
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(store)?;
                if state != "rolling_back" {
                    return Err(invalid("automatic restore requires RollingBack"));
                }
            }
            let journal: String = connection
                .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
                .map_err(store)?;
            if !journal.eq_ignore_ascii_case("delete") || suffix(database, "-wal").exists() {
                return Err(invalid("cannot finalize current WAL"));
            }
            sync_database(database)?;
            remove_if_exists(&suffix(database, "-shm"))?;
            Some(connection)
        } else {
            None
        };
        pause("restore_journal_finalized")?;
        fs::rename(&temporary, database)?;
        pause("restore_post_rename")?;
        sync_dir(
            database
                .parent()
                .ok_or_else(|| invalid("database has no parent"))?,
        )?;
        drop(live_connection);
        Ok(())
    })();
    drop(lock);
    result?;
    let verify =
        thala_store::connection::open_checked(database, &crate::cli::current_schema_range(), false)
            .map_err(store)?;
    if counts(&verify)?.0 != saved.0 {
        return Err(invalid("restored schema mismatch"));
    }
    if let Some(id) = promotion {
        let state: String = verify
            .query_row(
                "SELECT state FROM release_promotions WHERE promotion_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(store)?;
        if state != "rolled_back" {
            return Err(invalid("restore terminal rewrite missing"));
        }
    }
    Ok(backup_digest)
}

fn pause(_point: &str) -> io::Result<()> {
    #[cfg(feature = "test-support")]
    {
        if let Some((point, directory)) = RELEASE_PAUSE.get() {
            if point == _point {
                fs::write(directory.join(format!("{_point}.reached")), b"reached")?;
                while !directory.join(format!("{_point}.continue")).exists() {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
use crate::platform::unix::open_release_source as open_source;
#[cfg(not(target_os = "linux"))]
fn open_source(_root: &Path, _source: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "release install requires Linux",
    ))
}

/// The manifest describes the executing binary, never a workspace or installed sibling.
pub fn executable_manifest() -> io::Result<ReleaseManifestRecord> {
    let digest = sha256(executable()?)?;
    let source_tree = option_env!("THALA_BUILD_SOURCE_TREE")
        .filter(|s| *s != "unknown")
        .map(|tree| {
            BuildId::of_candidate(&thala_domain::candidate::CandidateIdentity::Git {
                tree: thala_domain::ids::TreeId::from(tree),
                base: thala_domain::ids::CommitId::from(""),
                work_diff: thala_domain::ids::WorkDiffId::from(""),
            })
        });
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId(digest.to_string()[..16].to_owned()),
        source_tree,
        binary_sha256: digest,
        schema_version: thala_store::migrate::registered_migrations()
            .last()
            .map_or(0, |m| m.0),
        daemon_protocol: DAEMON_PROTOCOL,
        monitor_wire: MONITOR_WIRE,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: if cfg!(feature = "test-support") {
            BuildFlavorKind::TestSupport
        } else {
            BuildFlavorKind::Release
        },
    };
    #[cfg(feature = "test-support")]
    let manifest = {
        let mut manifest = manifest;
        if let Some(fixture) = fixture_mode()? {
            manifest.schema_version = if fixture.ends_with('7') {
                thala_store::migrate::fixture_schema_version()
            } else {
                thala_store::migrate::MIGRATIONS
                    .last()
                    .expect("至少需要一個正式 migration")
                    .0
            };
            if manifest.source_tree.is_none() {
                manifest.source_tree = Some(BuildId(Digest([0x55; 32])));
            }
        }
        manifest
    };
    Ok(manifest)
}

/// A process may exit between listing `/proc` and reading its entry; Linux reports that as
/// ENOENT or ESRCH, which means "already gone" rather than a probe failure.
#[cfg(target_os = "linux")]
fn proc_entry_disappeared(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
fn reap_probe(uid: u32) -> io::Result<()> {
    for _ in 0..20 {
        let mut pids = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if proc_entry_disappeared(&e) => continue,
                Err(e) => return Err(e),
            };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            match fs::read_to_string(entry.path().join("status")) {
                Ok(status) => {
                    let owned = status
                        .lines()
                        .find_map(|line| line.strip_prefix("Uid:"))
                        .is_some_and(|values| {
                            values
                                .split_whitespace()
                                .filter_map(|v| v.parse::<u32>().ok())
                                .any(|id| id == uid)
                        });
                    // PID 1 must reap adopted zombies before this UID is considered empty.
                    if owned {
                        pids.push(pid);
                    }
                }
                Err(e) if proc_entry_disappeared(&e) => {}
                Err(e) => return Err(e),
            }
        }
        if pids.is_empty() {
            return Ok(());
        }
        for pid in pids {
            kill_pid(pid)?;
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(invalid("Probe: UID processes did not converge to zero"))
}
#[cfg(not(target_os = "linux"))]
fn reap_probe(_uid: u32) -> io::Result<()> {
    Err(invalid("Probe requires Linux"))
}

#[cfg(target_os = "linux")]
fn probe_output(
    stdout: &mut impl Read,
    mut try_wait: impl FnMut() -> io::Result<Option<std::process::ExitStatus>>,
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut exit = None;
    loop {
        if start.elapsed() >= timeout {
            return Err(invalid("Probe: timeout"));
        }
        let mut buffer = [0; 4097];
        let mut eof = false;
        loop {
            match stdout.read(&mut buffer) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    bytes.extend_from_slice(&buffer[..n]);
                    if bytes.len() > 4096 {
                        return Err(invalid("Probe: output exceeds 4 KiB"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        if exit.is_none() {
            if let Some(status) = try_wait()? {
                exit = Some(status);
                // The child may have written after the last WouldBlock, before try_wait.
                // Always perform another bounded drain after observing exit.
                continue;
            }
        }
        if let Some(status) = exit.filter(|_| eof) {
            return if status.success() {
                Ok(bytes)
            } else {
                Err(invalid("Probe: nonzero exit"))
            };
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn probe(config: &DaemonConfig, binary: &Path, request: Seq) -> io::Result<ReleaseManifestRecord> {
    let (uid, gid) = config
        .release_probe_uid
        .ok_or_else(|| invalid("Probe: release_probe_uid required"))?;
    if uid == 0
        || config.core_uid.is_some_and(|c| c.0 == uid)
        || config.persona_uids.values().any(|c| c.0 == uid)
        || config.discovery_uid.is_some_and(|c| c.0 == uid)
        || config.forge_uid.is_some_and(|c| c.0 == uid)
        || config.uid_pools.values().flatten().any(|c| c.0 == uid)
    {
        return Err(invalid(
            "Probe: identity must be separate from Core and job pools",
        ));
    }
    reap_probe(uid)?;
    let root = Path::new(&config.paths.release_probe_root);
    fs::create_dir_all(root)?;
    mode(root, 0o711)?;
    let home = root.join(format!("request-{}", request.0));
    if home.exists() {
        fs::remove_dir_all(&home)?;
    }
    fs::create_dir(&home)?;
    mode(&home, 0o700)?;
    let owner = Command::new("/bin/chown")
        .arg(format!("{uid}:{gid}"))
        .arg(&home)
        .status()?;
    if !owner.success() {
        return Err(invalid("Probe: cannot assign HOME"));
    }
    let result = (|| {
        let mut command = Command::new(binary);
        command
            .arg("--release-manifest")
            .env_clear()
            .env("HOME", &home)
            .current_dir(&home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::platform::unix::configure_release_probe(&mut command, uid, gid);
        let mut child = command.spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("Probe: stdout missing"))?;
        if let Err(error) = crate::platform::unix::release_probe_nonblocking(&stdout) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let timeout = Duration::from_secs(config.release_probe_timeout_secs.min(10));
        let outcome = probe_output(&mut stdout, || child.try_wait(), timeout).and_then(|bytes| {
            serde_json::from_slice::<ReleaseManifestRecord>(&bytes)
                .map_err(|e| invalid(format!("Probe: {e}")))
        });
        if outcome.is_err() {
            let _ = child.kill();
        }
        let _ = child.wait();
        outcome
    })();
    let cleanup = reap_probe(uid);
    let remove = fs::remove_dir_all(&home);
    cleanup?;
    remove?;
    result
}
#[cfg(not(target_os = "linux"))]
fn probe(
    _config: &DaemonConfig,
    _binary: &Path,
    _request: Seq,
) -> io::Result<ReleaseManifestRecord> {
    Err(invalid("Probe requires Linux"))
}

fn claim_root(config: &DaemonConfig) -> io::Result<&Path> {
    Path::new(&config.paths.release_probe_root)
        .parent()
        .ok_or_else(|| invalid("release_probe_root requires claim parent"))
}
fn install(
    config: &DaemonConfig,
    request: &ReleaseRequestRecord,
) -> io::Result<ReleaseManifestRecord> {
    let source = Path::new(
        request
            .source_path
            .as_deref()
            .ok_or_else(|| invalid("install requires source"))?,
    );
    let builtin = source == crate::release_seed::builtin_paths(config).core;
    if builtin {
        return install_builtin_image(config).map(|v| v.0);
    }
    if request.expect_source_tree.is_none() {
        return Err(invalid("candidate install requires --expect-source-tree"));
    }
    let mut file = open_source(claim_root(config)?, source)?;
    let releases = Path::new(&config.paths.release_root);
    let staging = releases.join(format!(".staging-{}", random()?));
    fs::create_dir(&staging)?;
    mode(&staging, 0o711)?;
    let result = (|| {
        let binary = staging.join("thala-core");
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&binary)?;
        let copied = io::copy(&mut file.by_ref().take(512 * 1024 * 1024 + 1), &mut target)?;
        if copied > 512 * 1024 * 1024 {
            return Err(invalid("UnsafeSource: source grew beyond limit"));
        }
        target.sync_all()?;
        drop(target);
        mode(&binary, 0o555)?;
        let mut manifest = probe(config, &binary, request.requested_seq)?;
        if manifest.format_version != 1
            || manifest.source_tree.is_none()
            || manifest.source_tree != request.expect_source_tree
        {
            return Err(invalid("Probe: source tree mismatch or unknown"));
        }
        let digest = sha256(&binary)?;
        manifest.binary_sha256 = digest;
        manifest.release = ReleaseId(digest.to_string()[..16].into());
        crate::release_seed::publish_staged(releases, &staging, &manifest, Some((0, 0)))?;
        Ok(manifest)
    })();
    if staging.exists() {
        let _ = mode(&staging, 0o711);
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn release_id(text: &str) -> io::Result<ReleaseId> {
    let id = text.strip_prefix("build-").unwrap_or(text);
    if id.len() != 16
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("release id must be build-<16 lowercase hex>"));
    }
    Ok(ReleaseId(id.into()))
}
fn release_dir(config: &DaemonConfig, id: &ReleaseId) -> io::Result<PathBuf> {
    let checked = release_id(&id.0)?;
    Ok(Path::new(&config.paths.release_root).join(format!("build-{}", checked.0)))
}
fn manifest(config: &DaemonConfig, id: &ReleaseId) -> io::Result<ReleaseManifestRecord> {
    let path = release_dir(config, id)?;
    crate::release_seed::verify_installed(
        &path,
        if config.seeds_builtin_release() {
            crate::release_seed::builtin_owner(config)?
        } else {
            None
        },
    )?;
    let m: ReleaseManifestRecord =
        serde_json::from_slice(&fs::read(path.join("manifest.json"))?).map_err(store)?;
    if m.release != *id {
        return Err(invalid("release manifest id mismatch"));
    }
    Ok(m)
}
fn current(config: &DaemonConfig) -> io::Result<Option<ReleaseId>> {
    let path = Path::new(&config.paths.release_root).join("current");
    match fs::read_link(path) {
        Ok(target)
            if target.components().count() == 1
                && target.to_str().is_some_and(|s| s.starts_with("build-")) =>
        {
            release_id(&target.to_string_lossy()).map(Some)
        }
        Ok(_) => Err(invalid("current must be a relative build symlink")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn switch_current(config: &DaemonConfig, id: &ReleaseId) -> io::Result<()> {
    manifest(config, id)?;
    let root = Path::new(&config.paths.release_root);
    let next = root.join("current.next");
    remove_if_exists(&next)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(format!("build-{}", id.0), &next)?;
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(format!("build-{}", id.0), &next)?;
    fs::rename(next, root.join("current"))?;
    sync_dir(root)
}

pub(crate) fn runtime_facts(
    connection: &Connection,
    config: &DaemonConfig,
) -> io::Result<RuntimeContractFacts> {
    let active:u32=connection.query_row("SELECT count(*) FROM jobs WHERE (state='launched' AND terminal_collected=0) OR (state='ready' AND launch_pending_seq IS NOT NULL)",[],|r|r.get(0)).map_err(store)?;
    let pending: u32 = connection
        .query_row(
            "SELECT count(*) FROM git_operations WHERE result_kind IS NULL",
            [],
            |r| r.get(0),
        )
        .map_err(store)?;
    let drain = facts::load_open_dispatch_gates(connection)
        .map_err(store)?
        .iter()
        .any(|g| g.reason == DispatchGateReason::Drain);
    let stage = current(config)?
        .and_then(|id| manifest(config, &id).ok())
        .map_or(1, |m| m.stage_contract);
    let (daemon_schema_min, daemon_schema_max) = daemon_schema_bounds();
    Ok(RuntimeContractFacts {
        daemon_protocol: DAEMON_PROTOCOL,
        monitor_wire: MONITOR_WIRE,
        daemon_schema_min,
        daemon_schema_max,
        db_schema_version: connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(store)?,
        running_envelope_formats: if active > 0 {
            BTreeSet::from([1])
        } else {
            BTreeSet::new()
        },
        running_terminal_contracts: if active > 0 {
            BTreeSet::from([1])
        } else {
            BTreeSet::new()
        },
        current_stage_contract: stage,
        active_jobs: active,
        pending_git_operations: pending,
        drain_gate_active: drain,
        daemon_build_flavor: if cfg!(feature = "test-support") {
            BuildFlavorKind::TestSupport
        } else {
            BuildFlavorKind::Release
        },
    })
}
fn install_builtin_image(config: &DaemonConfig) -> io::Result<(ReleaseManifestRecord, BuildId)> {
    let paths = crate::release_seed::builtin_paths(config);
    crate::release_seed::install_image(
        &paths.releases,
        &paths.builtin,
        &paths.core,
        crate::release_seed::builtin_owner(config)?,
    )
}
fn terminal(state: PromotionStateKind) -> bool {
    matches!(
        state,
        PromotionStateKind::Healthy | PromotionStateKind::RolledBack | PromotionStateKind::Refused
    )
}
fn active_promotion(connection: &Connection) -> io::Result<Option<ReleasePromotionRecord>> {
    Ok(facts::load_release_promotions(connection)
        .map_err(store)?
        .into_iter()
        .find(|p| !terminal(p.state)))
}
/// Whether release recovery must run before the normal M3 Core supervisor.
pub fn owns_core(connection: &Connection) -> io::Result<bool> {
    Ok(active_promotion(connection)?.is_some_and(|p| p.state != PromotionStateKind::WaitingDrain))
}

/// Persist one promotion event through the store. Terminal gate closes and image adoption
/// happen in that same transaction.
fn advance(
    connection: &Connection,
    p: &ReleasePromotionRecord,
    event: PromotionEvent,
    backup_digest: Option<Digest>,
) -> io::Result<ReleasePromotionRecord> {
    let (next, _) =
        write::advance_release_promotion(connection, &p.id, &event, backup_digest.as_ref())
            .map_err(store)?;
    Ok(next)
}
fn create_promotion(
    connection: &Connection,
    config: &DaemonConfig,
    id: PromotionId,
    to: ReleaseId,
    digest: Digest,
    origin: String,
) -> io::Result<ReleasePromotionRecord> {
    if let Some(existing) = facts::load_release_promotions(connection)
        .map_err(store)?
        .into_iter()
        .find(|p| p.id == id)
    {
        return Ok(existing);
    }
    let record = ReleasePromotionRecord {
        id,
        from: current(config)?,
        to,
        approved_sha256: digest,
        origin,
        state: PromotionStateKind::Requested,
        backup: None,
        backup_sha256: None,
        reason: None,
        requested_seq: Seq(0),
        updated_seq: Seq(0),
    };
    write::insert_release_promotion(connection, &record).map_err(store)
}

pub fn startup(config: &DaemonConfig, connection: &Connection) -> io::Result<()> {
    if !config.seeds_builtin_release() {
        return Ok(());
    }
    let root = Path::new(&config.paths.release_root);
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|s| s.starts_with(".staging-")) && entry.file_type()?.is_dir()
        {
            mode(&entry.path(), 0o711)?;
            fs::remove_dir_all(entry.path())?;
        }
    }
    if config.deployment == DeploymentKind::Container {
        reap_probe(
            config
                .release_probe_uid
                .ok_or_else(|| invalid("release_probe_uid required"))?
                .0,
        )?;
    }
    if active_promotion(connection)?.is_some() {
        return Ok(());
    }
    process_release_requests(connection, config, true)?;
    if active_promotion(connection)?.is_some() {
        return Ok(());
    }
    adopt_image(connection, config, false)
}
fn adopt_image(connection: &Connection, config: &DaemonConfig, explicit: bool) -> io::Result<()> {
    let (builtin, image) = install_builtin_image(config)?;
    write::record_release_manifest(connection, &builtin).map_err(store)?;
    write::record_image_builtin_release(connection, &image, &builtin.release).map_err(store)?;
    consider_image(connection, config, &builtin, image, explicit)
}
fn consider_image(
    connection: &Connection,
    config: &DaemonConfig,
    builtin: &ReleaseManifestRecord,
    image: BuildId,
    explicit: bool,
) -> io::Result<()> {
    let last = facts::load_image_adoptions(connection)
        .map_err(store)?
        .pop();
    let selected = current(config)?;
    if last.is_none() && selected.as_ref() == Some(&builtin.release) {
        write::record_image_adoption(connection, &image, &builtin.release, None).map_err(store)?;
        return Ok(());
    }
    let same = last
        .as_ref()
        .is_some_and(|(_, id, _, _)| *id == image.0.to_string());
    if same {
        if let Some(id) = &selected {
            let m = manifest(config, id)?;
            // A restored DB can predate this filesystem release even when both
            // binaries have the same schema. Only a registered manifest can be spawned.
            let registered = facts::load_release_manifests(connection)
                .map_err(store)?
                .into_iter()
                .any(|stored| stored == m);
            if registered {
                if release_compat(&m, &runtime_facts(connection, config)?)
                    == ReleaseCompatVerdict::HotSwitch
                {
                    return Ok(());
                }
                if config.deployment == DeploymentKind::Local && config.seeds_builtin_release() {
                    return Err(invalid("current release missing or incompatible"));
                }
            }
        } else if config.deployment == DeploymentKind::Local && config.seeds_builtin_release() {
            return Err(invalid("current release missing or incompatible"));
        }
    }
    if !explicit && image_retry_stopped(connection, &builtin.release)? {
        return Ok(());
    }
    if active_promotion(connection)?.is_none() {
        create_promotion(
            connection,
            config,
            PromotionId(format!("image-{}-{}", image.0, random()?)),
            builtin.release.clone(),
            builtin.binary_sha256,
            "image-builtin".to_owned(),
        )?;
    }
    Ok(())
}
fn image_retry_stopped(connection: &Connection, release: &ReleaseId) -> io::Result<bool> {
    let last_adoption = facts::load_image_adoptions(connection)
        .map_err(store)?
        .last()
        .map(|a| a.0);
    Ok(facts::load_release_promotions(connection)
        .map_err(store)?
        .iter()
        .any(|p| {
            p.origin == "image-builtin"
                && &p.to == release
                && matches!(
                    p.state,
                    PromotionStateKind::RolledBack | PromotionStateKind::Refused
                )
                && last_adoption.map_or(true, |seq| p.requested_seq.0 > seq.0)
        }))
}
/// Accept queued requests one at a time. Promotion ids derived from request sequence make replay safe.
pub fn process_requests(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    process_release_requests(connection, config, false)
}

fn process_release_requests(
    connection: &Connection,
    config: &DaemonConfig,
    adopt_only: bool,
) -> io::Result<()> {
    if active_promotion(connection)?.is_some() {
        return Ok(());
    }
    let requests = facts::load_release_requests(connection, true).map_err(store)?;
    if let Some(request) = requests
        .iter()
        .find(|request| !adopt_only || request.kind == ReleaseRequestKind::AdoptImage)
    {
        let result = (|| match request.kind {
            ReleaseRequestKind::Install => {
                let m = install(config, request)?;
                write::record_release_manifest(connection, &m).map_err(store)?;
                Ok(format!("build-{} {}", m.release.0, m.binary_sha256))
            }
            ReleaseRequestKind::Promote => {
                let id = request
                    .release
                    .clone()
                    .ok_or_else(|| invalid("promote requires release"))?;
                let m = facts::load_release_manifests(connection)
                    .map_err(store)?
                    .into_iter()
                    .find(|m| m.release == id)
                    .ok_or_else(|| invalid("release not registered"))?;
                let approved = request
                    .approved_sha256
                    .ok_or_else(|| invalid("promote requires approval"))?;
                // F-MIG9：凍結有效時，需 migration 的 release 在建立 promotion 之前就拒絕，
                // 不留任何非終態列（fail-closed）。
                if trial_freeze_blocks_migration(connection, m.schema_version).map_err(store)? {
                    return Err(invalid(TRIAL_FREEZE_REFUSED));
                }
                let p = create_promotion(
                    connection,
                    config,
                    PromotionId(format!("promotion-{}", request.requested_seq.0)),
                    m.release,
                    approved,
                    request.origin.clone(),
                )?;
                let actual = match manifest(config, &id) {
                    Ok(m) => m,
                    Err(error) => {
                        advance(
                            connection,
                            &p,
                            PromotionEvent::BackupFailed {
                                detail: error.to_string(),
                            },
                            None,
                        )?;
                        return Err(error);
                    }
                };
                if actual.binary_sha256 != approved {
                    advance(
                        connection,
                        &p,
                        PromotionEvent::Rehashed {
                            sha256: actual.binary_sha256,
                        },
                        None,
                    )?;
                    return Err(invalid("approved_sha256_mismatch"));
                }
                let verdict = release_compat(&actual, &runtime_facts(connection, config)?);
                if matches!(
                    verdict,
                    ReleaseCompatVerdict::RequiresImageUpgrade(_)
                        | ReleaseCompatVerdict::Refused(_)
                ) {
                    advance(
                        connection,
                        &p,
                        PromotionEvent::CompatEvaluated(verdict.clone()),
                        None,
                    )?;
                    return Err(invalid(format!(
                        "release incompatible: {verdict:?}; 請走 J8 image 升級"
                    )));
                }
                if trial_freeze_blocks_migration(connection, actual.schema_version)
                    .map_err(store)?
                {
                    refuse_for_trial_freeze(connection, &p, &actual, runtime_schema(connection)?)?;
                    return Err(invalid(TRIAL_FREEZE_REFUSED));
                }
                Ok(p.id.0)
            }
            ReleaseRequestKind::Rollback => {
                let prior = facts::load_release_promotions(connection)
                    .map_err(store)?
                    .into_iter()
                    .rev()
                    .find(|p| p.state == PromotionStateKind::Healthy)
                    .ok_or_else(|| invalid("rollback has no previous release"))?;
                let previous = prior
                    .from
                    .clone()
                    .ok_or_else(|| invalid("rollback has no previous release"))?;
                let m = manifest(config, &previous)?;
                let runtime = runtime_facts(connection, config)?;
                if m.schema_version < runtime.db_schema_version {
                    let backup = prior.backup.as_ref().ok_or_else(|| {
                        invalid("SchemaOlderThanDb: rollback has no corresponding backup")
                    })?;
                    if prior.backup_sha256
                        != Some(sha256(&Path::new(&config.paths.state_dir).join(backup))?)
                    {
                        return Err(invalid("rollback backup digest mismatch"));
                    }
                    if !runtime.drain_gate_active
                        || runtime.active_jobs != 0
                        || runtime.pending_git_operations != 0
                    {
                        return Err(invalid("rollback with restore requires a satisfied Drain"));
                    }
                    crate::gates::set_gate(connection, "ReleaseSwitch", true)?;
                    advance(
                        connection,
                        &prior,
                        PromotionEvent::CoreUnhealthy {
                            detail: "operator rollback".into(),
                        },
                        None,
                    )?;
                    return Ok(prior.id.0);
                }
                if matches!(
                    release_compat(&m, &runtime),
                    ReleaseCompatVerdict::Refused(_)
                        | ReleaseCompatVerdict::RequiresImageUpgrade(_)
                ) {
                    return Err(invalid("previous release incompatible"));
                }
                let p = create_promotion(
                    connection,
                    config,
                    PromotionId(format!("promotion-{}", request.requested_seq.0)),
                    previous,
                    m.binary_sha256,
                    request.origin.clone(),
                )?;
                Ok(p.id.0)
            }
            ReleaseRequestKind::AdoptImage => {
                adopt_image(connection, config, true)?;
                Ok("image adoption requested".into())
            }
            ReleaseRequestKind::ManualRestore => {
                Err(invalid("manual_restore must already be processed"))
            }
        })();
        match result {
            Ok(detail) => write::complete_release_request(
                connection,
                request.requested_seq,
                now(),
                "done",
                Some(&detail),
            )
            .map_err(store)?,
            Err(error) => write::complete_release_request(
                connection,
                request.requested_seq,
                now(),
                "refused",
                Some(&error.to_string()),
            )
            .map_err(store)?,
        }
    }
    Ok(())
}

pub fn current_compatible(config: &DaemonConfig) -> bool {
    if !config.seeds_builtin_release() {
        return true;
    }
    let check = (|| {
        let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
            .map_err(store)?;
        let id = current(config)?.ok_or_else(|| invalid("no current release"))?;
        Ok::<_, io::Error>(
            release_compat(
                &manifest(config, &id)?,
                &runtime_facts(&connection, config)?,
            ) == ReleaseCompatVerdict::HotSwitch,
        )
    })();
    check.unwrap_or(false)
}

pub fn core_build() -> io::Result<Option<BuildId>> {
    // The manifest is supplied by the daemon only for managed releases. Local keeps M3 identity.
    let path = executable()?
        .parent()
        .ok_or_else(|| invalid("Core executable parent missing"))?
        .join("manifest.json");
    if !path.exists() {
        return Ok(None);
    }
    let m: ReleaseManifestRecord = serde_json::from_slice(&fs::read(path)?).map_err(store)?;
    if sha256(executable()?)? != m.binary_sha256 {
        return Err(invalid("Core build identity digest mismatch"));
    }
    Ok(m.source_tree)
}

/// Validate the exact immutable current release against its stored manifest immediately before spawn.
pub fn prepare_core(config: &DaemonConfig, command: &mut Command) -> io::Result<()> {
    if !config.seeds_builtin_release() {
        return Ok(());
    }
    command.args(["--daemon-protocol", &DAEMON_PROTOCOL.to_string()]);
    prepare_managed_core(config, command)
}
/// Production supervisor validation is separate from the low-level process construction helper.
pub fn validate_current_for_spawn(config: &DaemonConfig) -> io::Result<()> {
    let mut command = Command::new("thala-core");
    prepare_core(config, &mut command)
}
fn prepare_managed_core(config: &DaemonConfig, command: &mut Command) -> io::Result<()> {
    let id = current(config)?.ok_or_else(|| invalid("no current release"))?;
    let m = manifest(config, &id)?;
    let c = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(store)?;
    let stored = facts::load_release_manifests(&c)
        .map_err(store)?
        .into_iter()
        .find(|v| v.release == id)
        .ok_or_else(|| invalid("current release not registered"))?;
    if stored != m {
        return Err(invalid("current manifest differs from release_records"));
    }
    let p = active_promotion(&c)?;
    if !p
        .as_ref()
        .is_some_and(|p| p.state == PromotionStateKind::Switched && p.to == id)
        && release_compat(&m, &runtime_facts(&c, config)?) != ReleaseCompatVerdict::HotSwitch
    {
        return Err(invalid("current release incompatible"));
    }
    if let Some(p) = p.filter(|p| p.state == PromotionStateKind::Switched && p.to == id) {
        let version: u32 = c
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(store)?;
        if version < m.schema_version {
            command.args(["--allow-migration", &p.id.0]);
        }
    }
    Ok(())
}

fn core_command(config: &DaemonConfig, config_path: &Path, executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command
        .env_clear()
        .envs(&config.inherited_env)
        .arg("--config")
        .arg(config_path);
    crate::storage_fault::configure_core_run_dir(&mut command, config);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let owner = if config.deployment == DeploymentKind::Container {
            config.core_uid
        } else if config.seeds_builtin_release() {
            crate::db::initialization_owner(config).ok().flatten()
        } else {
            None
        };
        if let Some((uid, gid)) = owner {
            command.uid(uid).gid(gid);
        }
    }
    command
}
/// 測試 Core 啟動時的環境。
#[cfg(feature = "test-support")]
pub fn test_core_command(config: &DaemonConfig, config_path: &Path, executable: &Path) -> Command {
    core_command(config, config_path, executable)
}
fn spawn_release_core(
    config: &DaemonConfig,
    path: &Path,
    isolation: &str,
    instance: &str,
) -> io::Result<Child> {
    let id = current(config)?.ok_or_else(|| invalid("no current release"))?;
    let executable = release_dir(config, &id)?.join("thala-core");
    let mut command = core_command(config, path, &executable);
    command.args(["--isolation", isolation, "--runtime-instance", instance]);
    prepare_managed_core(config, &mut command)?;
    crate::core_loop::clear_stale_stop_flag(&config.paths.state_dir)?;
    crate::platform::spawn_without_discovery_pipes(&mut command)
}
fn runtime_matches(
    config: &DaemonConfig,
    runtime: &serde_json::Value,
    manifest: &ReleaseManifestRecord,
) -> bool {
    #[cfg(not(target_os = "linux"))]
    let _ = config;
    let Some(pid) = runtime["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) else {
        return false;
    };
    let Some(start) = runtime["process_start_time"].as_u64() else {
        return false;
    };
    if crate::platform::process_start_time(pid).ok() != Some(start)
        || serde_json::from_value::<Option<BuildId>>(runtime["build"].clone())
            .ok()
            .flatten()
            != manifest.source_tree
    {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let executable = PathBuf::from(format!("/proc/{pid}/exe"));
        // /proc/PID/exe uses a ptrace access check: the container's root daemon
        // has DAC_OVERRIDE but intentionally lacks SYS_PTRACE. Measure as the
        // Core UID, retaining the exact live-executable digest check.
        let digest = if config.seeds_builtin_release() {
            crate::db::initialization_owner(config).and_then(|owner| match owner {
                Some((uid, gid)) => {
                    crate::platform::unix::run_as_uid(uid, gid, || sha256(&executable))
                }
                None => sha256(&executable),
            })
        } else {
            sha256(&executable)
        };
        if digest.ok() != Some(manifest.binary_sha256) {
            return false;
        }
    }
    true
}
fn core_lock_free(config: &DaemonConfig) -> io::Result<bool> {
    let path = Path::new(&config.paths.state_dir).join("core.lock");
    #[cfg(unix)]
    let file = crate::platform::unix::open_release_core_lock(
        &path,
        if config.seeds_builtin_release() {
            crate::db::initialization_owner(config)?
        } else {
            None
        },
    )?;
    #[cfg(unix)]
    if config.seeds_builtin_release() && crate::db::initialization_owner(config)?.is_none() {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if (metadata.uid(), metadata.gid()) != crate::platform::unix::current_uid_gid() {
            return Err(invalid("core.lock owner mismatch"));
        }
    }
    #[cfg(not(unix))]
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    #[allow(clippy::incompatible_msrv)]
    let free = file.try_lock();
    match free {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CoreStop {
    Stopped,
    /// core.lock is held, but the recorded pid is already gone and no replacement identity
    /// has been published. The caller retries; spawning a second Core would race the holder.
    Unpublished,
}

#[cfg(target_os = "linux")]
use crate::platform::unix::kill_release_process as kill_pid;
fn stop_core(config: &DaemonConfig, core: &mut Option<Child>) -> io::Result<CoreStop> {
    let owned = match core.as_mut() {
        Some(child) => {
            if child.try_wait()?.is_none() {
                match crate::platform::process_start_time(child.id()) {
                    Ok(start) => Some((child.id(), start)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(error),
                }
            } else {
                None
            }
        }
        None => None,
    };
    if core_lock_free(config)? {
        // Migration and manifest verification happen before core.lock. A known child may still
        // be initializing here; dropping its handle would let it start after rollback.
        if let Some(mut child) = core.take() {
            if child.try_wait()?.is_none() {
                child.kill()?;
            }
            let _ = child.wait()?;
        }
        return Ok(CoreStop::Stopped);
    }
    let (pid, identity_start) = if let Some(identity) = owned {
        identity
    } else {
        let runtime: serde_json::Value = serde_json::from_slice(&fs::read(
            Path::new(&config.paths.state_dir).join("core-runtime.json"),
        )?)
        .map_err(store)?;
        (
            runtime["pid"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
                .ok_or_else(|| invalid("Core pid missing"))?,
            runtime["process_start_time"]
                .as_u64()
                .ok_or_else(|| invalid("Core start time missing"))?,
        )
    };
    let observed = match crate::platform::process_start_time(pid) {
        Ok(start) => start,
        // Migration commit and core-runtime.json are not the same instant. After a daemon
        // crash the successor can hold core.lock before it replaces the previous pid.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(if core_lock_free(config)? {
                core.take();
                CoreStop::Stopped
            } else {
                CoreStop::Unpublished
            });
        }
        Err(error) => return Err(error),
    };
    if observed != identity_start {
        return Err(invalid("Core process identity changed; refusing signal"));
    }
    #[cfg(unix)]
    crate::platform::unix::send_sigterm(pid)?;
    #[cfg(windows)]
    crate::platform::windows::write_core_stop_flag(Path::new(&config.paths.state_dir))?;
    let start = Instant::now();
    loop {
        if let Some(c) = core.as_mut() {
            let _ = c.try_wait()?;
        }
        if core_lock_free(config)? {
            core.take();
            return Ok(CoreStop::Stopped);
        }
        if start.elapsed() >= Duration::from_secs(30) {
            #[cfg(target_os = "linux")]
            {
                match crate::platform::process_start_time(pid) {
                    Ok(observed) if observed == identity_start => kill_pid(pid)?,
                    Ok(_) => {
                        return Err(invalid("Core process identity changed; refusing signal"));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                for _ in 0..100 {
                    if core_lock_free(config)? {
                        core.take();
                        return Ok(CoreStop::Stopped);
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
            return Err(invalid("Core stop timeout"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
#[derive(Default)]
struct Health {
    started: Option<Instant>,
    instance: Option<(u32, u64, ReleaseId, Digest)>,
    tick: Option<SystemTime>,
    ticks: u32,
    exits: u32,
    spawned: bool,
}
impl Health {
    fn reset_instance(&mut self) {
        self.instance = None;
        self.tick = None;
        self.ticks = 0;
    }
}
static HEALTH: OnceLock<Mutex<BTreeMap<String, Health>>> = OnceLock::new();

/// One recoverable release step. Connection ownership is explicit so restore cannot retain the
/// daemon's maintenance shared lock. Returns true while the release supervisor owns Core restart.
pub fn tick(
    config: &DaemonConfig,
    path: &Path,
    connection: &mut Option<StoreConnectionReceipt>,
    core: &mut Option<Child>,
    isolation: &str,
    instance: &str,
) -> io::Result<bool> {
    let c = connection
        .as_ref()
        .ok_or_else(|| invalid("daemon connection missing"))?;
    process_requests(c, config)?;
    let Some(mut p) = active_promotion(c)? else {
        return Ok(false);
    };
    if matches!(
        p.state,
        PromotionStateKind::Requested | PromotionStateKind::WaitingDrain
    ) {
        let candidate = match manifest(config, &p.to) {
            Ok(m) => m,
            Err(e) => {
                advance(
                    c,
                    &p,
                    PromotionEvent::BackupFailed {
                        detail: e.to_string(),
                    },
                    None,
                )?;
                return Ok(false);
            }
        };
        p = advance(
            c,
            &p,
            PromotionEvent::Rehashed {
                sha256: candidate.binary_sha256,
            },
            None,
        )?;
        if terminal(p.state) {
            return Ok(false);
        }
        let facts = runtime_facts(c, config)?;
        let verdict = release_compat(&candidate, &facts);
        // adv2: restored DBs may already match the target while `from` still names a newer
        // release. Only an actual advance of the live DB needs a backup and migration gate.
        let migration = facts.db_schema_version < candidate.schema_version;
        if p.state == PromotionStateKind::Requested {
            p = advance(
                c,
                &p,
                PromotionEvent::CompatEvaluated(verdict.clone()),
                None,
            )?;
        }
        if matches!(
            verdict,
            ReleaseCompatVerdict::Refused(_) | ReleaseCompatVerdict::RequiresImageUpgrade(_)
        ) {
            if !terminal(p.state) {
                advance(c, &p, PromotionEvent::CompatEvaluated(verdict), None)?;
            }
            return Ok(false);
        }
        if migration && trial_freeze_blocks_migration(c, candidate.schema_version).map_err(store)? {
            refuse_for_trial_freeze(c, &p, &candidate, facts.db_schema_version)?;
            return Ok(false);
        }
        if matches!(verdict, ReleaseCompatVerdict::DrainThenSwitch { .. })
            && (!facts.drain_gate_active
                || facts.active_jobs > 0
                || facts.pending_git_operations > 0)
        {
            return Ok(false);
        }
        if migration {
            close_release_switch_gate(c)?;
            // Drain already excludes active jobs and pending Git. Existing workers observe the
            // durable gate before any followup; wait for their checked handles before backup.
            set_maintenance(Path::new(&config.paths.state_db), true);
            if !connections_drained(Path::new(&config.paths.state_db), Duration::from_secs(10)) {
                set_maintenance(Path::new(&config.paths.state_db), false);
                return Ok(true);
            }
            set_maintenance(Path::new(&config.paths.state_db), false);
            let from = p
                .from
                .as_ref()
                .ok_or_else(|| invalid("migration has no previous release"))?;
            // A crash can leave a completed or partial VACUUM output before BackedUp was
            // recorded. Never overwrite/delete that output; choose the next fresh timestamp.
            let choosing = Instant::now();
            let backup = loop {
                let path = Path::new(&config.paths.state_dir)
                    .join("backups")
                    .join(format!(
                        "{}-{}-to-{}-{}.sqlite",
                        p.id.0,
                        from.0,
                        p.to.0,
                        now()
                    ));
                if !path.try_exists()? {
                    break path;
                }
                if choosing.elapsed() >= Duration::from_secs(10) {
                    return Err(invalid("Backup: no fresh timestamp available"));
                }
                thread::sleep(Duration::from_millis(100));
            };
            let result = core_command(config, path, &release_dir(config, from)?.join("thala-core"))
                .arg("--backup-to")
                .arg(&backup)
                .status();
            if !result.is_ok_and(|s| s.success()) {
                // The Core removes only the partial output it created; an existing backup
                // rejected by VACUUM INTO belongs to a previous attempt and must survive.
                advance(
                    c,
                    &p,
                    PromotionEvent::BackupFailed {
                        detail: "Backup failed".into(),
                    },
                    None,
                )?;
                return Ok(false);
            }
            let relative = backup
                .strip_prefix(&config.paths.state_dir)
                .map_err(store)?
                .to_string_lossy()
                .into_owned();
            p = advance(
                c,
                &p,
                PromotionEvent::BackupWritten { path: relative },
                Some(sha256(&backup)?),
            )?;
            retain_backups(c, config)?;
            pause("backed_up")?;
        } else {
            // Hot switches do not need a schema backup, but Git effects must still
            // stop while the executable and Core are being replaced.
            close_release_switch_gate(c)?;
        }
        p = advance(c, &p, PromotionEvent::CurrentSwitched, None)?;
        pause("switched")?;
    } else if p.state == PromotionStateKind::BackedUp {
        p = advance(c, &p, PromotionEvent::CurrentSwitched, None)?;
    }
    if p.state == PromotionStateKind::Switched {
        let mut all = HEALTH.get_or_init(Default::default).lock().map_err(store)?;
        let health = all
            .entry(format!("{}:{}", config.paths.state_db, p.id.0))
            .or_default();
        health.started.get_or_insert_with(Instant::now);
        if !health.spawned {
            // Persisted Switched precedes pointer update, and pointer update precedes any spawn.
            // On replay a live Core with the approved build can be reattached; otherwise stop it.
            let runtime = fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            let target = match manifest(config, &p.to) {
                Ok(manifest) => manifest,
                Err(error) => {
                    advance(
                        c,
                        &p,
                        PromotionEvent::CoreUnhealthy {
                            detail: error.to_string(),
                        },
                        None,
                    )?;
                    return Ok(true);
                }
            };
            let live_target = runtime
                .as_ref()
                .is_some_and(|r| runtime_matches(config, r, &target));
            let core_stopped = if live_target {
                true
            } else {
                match stop_core(config, core)? {
                    CoreStop::Stopped => true,
                    // Recorded pid is gone while its successor still holds the lock.
                    // Wait for the next tick to read the published identity (§9.4 replay).
                    CoreStop::Unpublished => false,
                }
            };
            if core_stopped {
                if let Err(error) = switch_current(config, &p.to) {
                    advance(
                        c,
                        &p,
                        PromotionEvent::CoreUnhealthy {
                            detail: error.to_string(),
                        },
                        None,
                    )?;
                    return Ok(true);
                }
                if !live_target {
                    health.reset_instance();
                    remove_if_exists(&Path::new(&config.paths.state_dir).join("core-tick.json"))?;
                    match spawn_release_core(config, path, isolation, instance) {
                        Ok(child) => {
                            *core = Some(child);
                            health.spawned = true;
                        }
                        Err(_) => {
                            health.exits += 1;
                            health.spawned = false;
                        }
                    }
                } else {
                    health.spawned = true;
                }
            }
        }
        if let Some(child) = core.as_mut() {
            if child.try_wait()?.is_some() {
                core.take();
                health.exits += 1;
                health.spawned = false;
                health.reset_instance();
            }
        } else if health.spawned && core_lock_free(config)? {
            // A Core reattached after daemon restart has no Child handle to reap.
            health.exits += 1;
            health.spawned = false;
            health.reset_instance();
        }
        let runtime = fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let candidate = match manifest(config, &p.to) {
            Ok(manifest) => manifest,
            Err(error) => {
                advance(
                    c,
                    &p,
                    PromotionEvent::CoreUnhealthy {
                        detail: error.to_string(),
                    },
                    None,
                )?;
                return Ok(true);
            }
        };
        let lock_held = !core_lock_free(config)?;
        let instance = runtime.as_ref().and_then(|r| {
            if !lock_held
                || candidate.binary_sha256 != p.approved_sha256
                || !runtime_matches(config, r, &candidate)
            {
                return None;
            }
            let pid = u32::try_from(r["pid"].as_u64()?).ok()?;
            if core.as_ref().is_some_and(|child| child.id() != pid) {
                return None;
            }
            Some((
                pid,
                r["process_start_time"].as_u64()?,
                p.to.clone(),
                p.approved_sha256,
            ))
        });
        let tick = fs::metadata(Path::new(&config.paths.state_dir).join("core-tick.json"))
            .and_then(|m| m.modified())
            .ok();
        if health.instance != instance {
            health.reset_instance();
            health.instance = instance;
            // A persisted tick may belong to the previous Core. Establish a baseline and
            // require three subsequent advances from this same live, approved instance.
            health.tick = tick;
        } else if health.instance.is_some() && tick.is_some() && tick != health.tick {
            health.tick = tick;
            health.ticks += 1;
        }
        if health.exits >= 3
            || health
                .started
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(config.release_health_secs))
        {
            advance(
                c,
                &p,
                PromotionEvent::CoreUnhealthy {
                    detail: if health.exits >= 3 {
                        "Core crashloop"
                    } else {
                        "Core health timeout or build mismatch"
                    }
                    .into(),
                },
                None,
            )?;
        } else if health.instance.is_some() && health.ticks >= 3 {
            advance(
                c,
                &p,
                PromotionEvent::CoreHealthy {
                    build: candidate.source_tree,
                },
                None,
            )?;
        }
        return Ok(true);
    }
    if p.state == PromotionStateKind::RollingBack {
        if stop_core(config, core)? == CoreStop::Unpublished {
            return Ok(true);
        }
        let from = p
            .from
            .as_ref()
            .ok_or_else(|| invalid("rollback has no previous release"))?;
        switch_current(config, from)?;
        if let Some(relative) = &p.backup {
            let backup = Path::new(&config.paths.state_dir).join(relative);
            if p.backup_sha256 != Some(sha256(&backup)?) {
                return Err(invalid("rollback backup digest mismatch"));
            }
            let database = Path::new(&config.paths.state_db);
            set_maintenance(database, true);
            let drained =
                crate::monitor::server::wait_for_connections_drained(Duration::from_secs(10))
                    && connections_drained(database, Duration::from_secs(10));
            if !drained {
                set_maintenance(database, false);
                return Ok(true);
            }
            connection.take();
            let result = core_command(config, path, &release_dir(config, from)?.join("thala-core"))
                .arg("--restore-from")
                .arg(&backup)
                .arg("--promotion")
                .arg(&p.id.0)
                .status();
            set_maintenance(database, false);
            validate_restored_owner(config)?;
            *connection = Some(
                thala_store::connection::open_checked(database, &daemon_schema_range(), true)
                    .map_err(store)?,
            );
            if !result.is_ok_and(|s| s.success()) {
                return Ok(true);
            }
        } else {
            advance(c, &p, PromotionEvent::RollbackCompleted, None)?;
        }
        let c = connection
            .as_ref()
            .ok_or_else(|| invalid("daemon connection missing"))?;
        if release_compat(&manifest(config, from)?, &runtime_facts(c, config)?)
            != ReleaseCompatVerdict::HotSwitch
        {
            return Err(invalid(
                "rollback release incompatible with restored database",
            ));
        }
        repair_restored_sidecars(config)?;
        pause("rollback_complete")?;
        *core = Some(spawn_release_core(config, path, isolation, instance)?);
        return Ok(true);
    }
    Ok(false)
}

const TRIAL_FREEZE_REFUSED: &str = "REFUSED: 試跑中（量測凍結有效）不接受需 migration 的 release";

fn runtime_schema(connection: &Connection) -> io::Result<u32> {
    connection
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| store(StoreError::from(e)))
}

/// 把仍為非終態的 promotion 轉入 `Refused`（凍結有效時拒絕需 migration 的 release）。
fn refuse_for_trial_freeze(
    connection: &Connection,
    p: &ReleasePromotionRecord,
    candidate: &ReleaseManifestRecord,
    db_schema: u32,
) -> io::Result<()> {
    if terminal(p.state) {
        return Ok(());
    }
    advance(
        connection,
        p,
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::Refused(vec![
            ReleaseIncompatReason::MigrationRequired {
                from: db_schema,
                to: candidate.schema_version,
            },
        ])),
        None,
    )?;
    Ok(())
}

/// F-MIG9（規格 §4.13 第 4 點、§5.7）：量測凍結有效（試跑中）時，需要 migration 的 release 一律拒絕。
/// v5 以前的資料庫沒有 `measurement_freezes` 表，也就不可能有凍結。
pub fn trial_freeze_blocks_migration(
    connection: &Connection,
    candidate_schema: u32,
) -> Result<bool, StoreError> {
    let db_schema: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if candidate_schema <= db_schema {
        return Ok(false);
    }
    let has_table: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'measurement_freezes')",
        [],
        |r| r.get(0),
    )?;
    if !has_table {
        return Ok(false);
    }
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM measurement_freezes WHERE active = 1)",
        [],
        |r| r.get(0),
    )?)
}

fn daemon_schema_bounds() -> (u32, u32) {
    let range = daemon_schema_range();
    (range.writable_min, range.writable_max)
}

pub fn daemon_schema_range() -> SchemaRangeRecord {
    crate::cli::current_schema_range()
}
fn validate_restored_owner(config: &DaemonConfig) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if config.seeds_builtin_release() {
        use std::os::unix::fs::MetadataExt;
        let owner = crate::db::initialization_owner(config)?
            .unwrap_or_else(crate::platform::unix::current_uid_gid);
        let metadata = fs::symlink_metadata(&config.paths.state_db)?;
        if !metadata.is_file()
            || (metadata.uid(), metadata.gid()) != owner
            || metadata.mode() & 0o7777 != 0o600
        {
            return Err(invalid(
                "restored database must be owned by Core with mode 0600",
            ));
        }
    }
    let _ = config;
    Ok(())
}
fn repair_restored_sidecars(config: &DaemonConfig) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if config.seeds_builtin_release() {
        let owner = crate::db::initialization_owner(config)?;
        for tail in ["-wal", "-shm", "-journal"] {
            let path = suffix(Path::new(&config.paths.state_db), tail);
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            {
                if !metadata.is_file() {
                    return Err(invalid("database sidecar is not a regular file"));
                }
                if let Some((uid, gid)) = owner {
                    crate::platform::unix::set_owner(&path, uid, gid)?;
                } else {
                    use std::os::unix::fs::MetadataExt;
                    let metadata = fs::symlink_metadata(&path)?;
                    if (metadata.uid(), metadata.gid()) != crate::platform::unix::current_uid_gid()
                        || metadata.mode() & 0o7777 != 0o600
                    {
                        return Err(invalid("database sidecar owner or mode mismatch"));
                    }
                }
                mode(&path, 0o600)?;
            }
        }
    }
    let _ = config;
    Ok(())
}
/// 與 retention 共用 [`crate::retention::prune_backups`] 的判定（不自行列舉 backups 目錄），
/// 判定選中的檔只刪檔名出現在任何 promotion 紀錄 `backup_path` 者；沒有紀錄的檔保留但仍算已處理
/// （走訪與 retention 在相同位置停止，不多刪較新的備份）。
pub(crate) fn retain_backups(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let recorded = facts::load_release_promotions(connection)
        .map_err(store)?
        .into_iter()
        .filter_map(|p| p.backup)
        .filter_map(|p| Path::new(&p).file_name().map(|n| n.to_owned()))
        .collect::<BTreeSet<_>>();
    let mut failure = None;
    use crate::retention::BackupOutcome;
    crate::retention::prune_backups(connection, config, |path| {
        if failure.is_some() {
            return BackupOutcome::Failed;
        }
        if !path.file_name().is_some_and(|n| recorded.contains(n)) {
            return BackupOutcome::Declined;
        }
        match fs::remove_file(path) {
            Ok(()) => BackupOutcome::Deleted,
            Err(error) => {
                failure = Some(error);
                BackupOutcome::Failed
            }
        }
    })?;
    failure.map_or(Ok(()), Err)
}

#[derive(Debug, PartialEq, Eq)]
enum MigrationDecision {
    AlreadyAtTarget,
    Migrate,
}

fn manifest_schema(connection: &Connection, release_id: &str) -> Result<Option<u32>, StoreError> {
    let raw: Option<String> = connection
        .query_row(
            "SELECT manifest_json FROM release_records WHERE release_id=?1",
            [release_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(StoreError::from)?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(None);
    };
    Ok(value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok()))
}

/// Bind `--allow-migration` to this promotion's from/to manifests.
/// Idempotent open is only legal once the database is already at that promotion's target schema
/// and this binary's schema is that same target. An upgrade must see the source schema.
fn migration_guard(
    connection: &Connection,
    config: &DaemonConfig,
    id: &str,
    running_schema: u32,
) -> Result<MigrationDecision, StoreError> {
    let user_version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(StoreError::from)?;
    let fail = |required: u32| StoreError::SchemaNeedsMigration {
        db: user_version,
        required,
    };
    let row = connection.query_row(
        "SELECT state, from_release, to_release, backup_path, backup_sha256
         FROM release_promotions WHERE promotion_id=?1",
        [id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        },
    );
    let (state, from_release, to_release, backup, digest) = match row {
        Ok(row) => row,
        Err(_) => return Err(fail(running_schema)),
    };
    let Some(to_schema) = manifest_schema(connection, &to_release)? else {
        return Err(fail(running_schema));
    };
    let from_schema = match from_release.as_deref() {
        Some(release) => match manifest_schema(connection, release)? {
            Some(schema) => Some(schema),
            None => return Err(fail(to_schema)),
        },
        None => None,
    };
    if state != "switched" {
        return Err(fail(to_schema));
    }
    let gates = facts::load_open_dispatch_gates(connection)?;
    if ![DispatchGateReason::Drain, DispatchGateReason::ReleaseSwitch]
        .iter()
        .all(|reason| gates.iter().any(|gate| gate.reason == *reason))
    {
        return Err(fail(to_schema));
    }
    let active: u32 = connection.query_row(
        "SELECT count(*) FROM jobs WHERE (state='launched' AND terminal_collected=0) OR (state='ready' AND launch_pending_seq IS NOT NULL)",
        [],
        |row| row.get(0),
    )?;
    let pending: u32 = connection.query_row(
        "SELECT count(*) FROM git_operations WHERE result_kind IS NULL",
        [],
        |row| row.get(0),
    )?;
    if active != 0 || pending != 0 {
        return Err(fail(to_schema));
    }
    let backup = backup.ok_or_else(|| fail(to_schema))?;
    let path = Path::new(&config.paths.state_dir).join(backup);
    if sha256(&path).map_err(|_| fail(to_schema))?.to_string()
        != digest.ok_or_else(|| fail(to_schema))?
    {
        return Err(fail(to_schema));
    }
    if user_version == to_schema {
        if running_schema != to_schema {
            return Err(fail(to_schema));
        }
        return Ok(MigrationDecision::AlreadyAtTarget);
    }
    let Some(from_schema) = from_schema else {
        return Err(fail(to_schema));
    };
    if user_version != from_schema || running_schema != to_schema {
        return Err(fail(to_schema));
    }
    if user_version < to_schema && trial_freeze_blocks_migration(connection, to_schema)? {
        return Err(StoreError::InvalidData(TRIAL_FREEZE_REFUSED.into()));
    }
    Ok(MigrationDecision::Migrate)
}

pub fn allow_migration(config: &DaemonConfig, id: &str) -> io::Result<()> {
    let database = Path::new(&config.paths.state_db);
    let running_schema = executable_manifest()?.schema_version;
    let connection = thala_store::connection::open_read_only(database).map_err(store)?;
    match migration_guard(&connection, config, id, running_schema).map_err(store)? {
        MigrationDecision::AlreadyAtTarget => return Ok(()),
        MigrationDecision::Migrate => {}
    }
    drop(connection);
    #[cfg(feature = "test-support")]
    let mode = fixture_mode()?;
    let prelude = |tx: &rusqlite::Transaction<'_>| {
        migration_guard(tx, config, id, running_schema)?;
        Ok(())
    };
    let seed = |tx: &rusqlite::Transaction<'_>| {
        migration_guard(tx, config, id, running_schema)?;
        #[cfg(feature = "test-support")]
        if mode.as_deref() == Some("fail7") {
            return Err(StoreError::InvalidData("fixture migration failure".into()));
        }
        Ok(())
    };
    #[cfg(feature = "test-support")]
    if running_schema == thala_store::migrate::fixture_schema_version() {
        thala_store::connection::open_for_fixture_migration_with_prelude(
            database, id, &prelude, &seed,
        )
        .map_err(store)?;
        pause("migration_committed")?;
        return Ok(());
    }
    thala_store::connection::open_for_migration_with_prelude(
        database,
        Some(id),
        &prelude,
        Some(&seed),
    )
    .map_err(store)?;
    pause("migration_committed")?;
    Ok(())
}

#[cfg(feature = "test-support")]
fn fixture_mode() -> io::Result<Option<String>> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(executable()?)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(128)))?;
    let mut tail = String::new();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    tail.push_str(&String::from_utf8_lossy(&bytes));
    Ok(tail
        .rsplit_once("\nTHALA_RELEASE_FIXTURE:")
        .map(|(_, mode)| mode.trim().to_owned()))
}

/// Test-support executable copies exercise the real CLI, probe, supervisor and restore entry.
#[cfg(feature = "test-support")]
pub fn write_fixture_release(source: &Path, destination: &Path, fixture: &str) -> io::Result<()> {
    if !matches!(
        fixture,
        "healthy5"
            | "healthy5-b"
            | "healthy5-x"
            | "idle5"
            | "crash5"
            | "healthy7"
            | "idle7"
            | "crash7"
            | "tickcrash7"
            | "fail7"
            | "loop5"
            | "loop7"
    ) {
        return Err(invalid("unknown release fixture"));
    }
    fs::copy(source, destination)?;
    let mut file = OpenOptions::new().append(true).open(destination)?;
    use std::io::Write;
    writeln!(file, "\nTHALA_RELEASE_FIXTURE:{fixture}")?;
    file.sync_all()?;
    mode(destination, 0o555)
}
#[cfg(feature = "test-support")]
pub fn run_fixture(config: &DaemonConfig, instance: &str) -> io::Result<bool> {
    let Some(fixture) = fixture_mode()? else {
        return Ok(false);
    };
    if fixture.starts_with("loop") {
        // These releases use the actual Core loop, including execute(Merge) and HeadMerged.
        return Ok(false);
    }
    if fixture.starts_with("crash") {
        return Err(invalid("fixture Core crash"));
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(Path::new(&config.paths.state_dir).join("core.lock"))?;
    #[allow(clippy::incompatible_msrv)]
    lock.try_lock().map_err(store)?;
    let mut range = daemon_schema_range();
    range.readable_min = executable_manifest()?.schema_version;
    range.writable_min = range.readable_min;
    range.readable_max = range.readable_min;
    range.writable_max = range.writable_min;
    let _connection =
        thala_store::connection::open_checked(Path::new(&config.paths.state_db), &range, true)
            .map_err(store)?;
    crate::envelope_io::write_json_atomic(
        Path::new(&config.paths.state_dir).join("core-runtime.json"),
        &serde_json::json!({"pid":std::process::id(),"process_start_time":crate::platform::process_start_time(std::process::id())?,"nonce":"release-fixture","runtime_instance_id":instance,"build":core_build()?}),
    )?;
    #[cfg(unix)]
    crate::platform::unix::install_daemon_shutdown_handlers(
        &Path::new(&config.paths.state_dir).join("fixture-stop"),
    )?;
    loop {
        #[cfg(unix)]
        if crate::platform::unix::shutdown_requested() {
            break;
        }
        if Path::new(&config.paths.state_dir)
            .join("core-stop")
            .exists()
        {
            break;
        }
        if !fixture.starts_with("idle") {
            crate::envelope_io::write_json_atomic(
                Path::new(&config.paths.state_dir).join("core-tick.json"),
                &serde_json::json!({"last_tick_ms":0,"slowest_claim_ms":0,"open_claims":0,"live_jobs":0,"live_worktrees":0,"tick_unix":now(),"slow_tick_streak":0}),
            )?;
        }
        if fixture.starts_with("tickcrash") {
            // Leave exactly one completed tick visible to the supervisor before each exit.
            let exit = Path::new(&config.paths.state_dir)
                .join(format!("fixture-tick-exit-{}", std::process::id()));
            let waiting = Instant::now();
            while !exit.exists() && waiting.elapsed() < Duration::from_secs(30) {
                thread::sleep(Duration::from_millis(10));
            }
            return Err(invalid("fixture Core crash after one tick"));
        }
        thread::sleep(Duration::from_millis(config.tick_interval_ms.max(10)));
    }
    Ok(true)
}

pub fn doctor_entry(
    connection: &Connection,
) -> io::Result<Option<thala_domain::projection::DoctorEntry>> {
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    let last = facts::load_release_promotions(connection)
        .map_err(store)?
        .pop();
    let stopped = match &last {
        Some(p) => image_retry_stopped(connection, &p.to)?,
        None => false,
    };
    Ok(last.and_then(|p| match p.state {
        PromotionStateKind::RolledBack => Some(DoctorEntry {
            kind: DoctorKind::ReleaseRolledBack,
            claim: None,
            job: None,
            detail: doctor_release_detail(p.reason, "release rolled back", stopped),
        }),
        PromotionStateKind::Refused => Some(DoctorEntry {
            kind: DoctorKind::ReleaseIncompatible,
            claim: None,
            job: None,
            detail: doctor_release_detail(p.reason, "release refused", stopped),
        }),
        _ => None,
    }))
}

fn doctor_release_detail(reason: Option<String>, fallback: &str, stopped: bool) -> String {
    let mut detail = reason.unwrap_or_else(|| fallback.into());
    if stopped {
        detail.push_str("；daemon 已停止自動重試同一 image 的採用；請退回舊版（rollback-image 或 rollback-runtime），或排除原因後執行 thala release adopt-image 明確重試");
    }
    detail
}

/// Simulated image identities use the production adoption decision and promotion driver.
#[cfg(feature = "test-support")]
pub fn consider_fixture_image(
    connection: &Connection,
    config: &DaemonConfig,
    builtin: &ReleaseManifestRecord,
    image: BuildId,
) -> io::Result<()> {
    write::record_release_manifest(connection, builtin).map_err(store)?;
    write::record_image_builtin_release(connection, &image, &builtin.release).map_err(store)?;
    consider_image(connection, config, builtin, image, false)
}

/// 以測試 image 身分模擬明確的採用請求。
#[cfg(feature = "test-support")]
pub fn consider_fixture_image_explicit(
    connection: &Connection,
    config: &DaemonConfig,
    builtin: &ReleaseManifestRecord,
    image: BuildId,
) -> io::Result<()> {
    consider_image(connection, config, builtin, image, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::path::Path;

    #[test]
    fn daemon_schema_bounds_follow_registered_range() {
        let range = crate::cli::current_schema_range();
        assert_eq!(
            super::daemon_schema_bounds(),
            (range.writable_min, range.writable_max)
        );
        let latest = thala_store::migrate::MIGRATIONS.last().unwrap().0;
        // daemon 的 dev-dependency 會啟用 store 的 test-support，不能用 daemon 自身的 cfg! 判斷。
        let expected = thala_store::migrate::registered_migrations()
            .last()
            .unwrap()
            .0;
        assert!(expected == latest || expected == thala_store::migrate::fixture_schema_version());
        assert_eq!(super::daemon_schema_bounds(), (5, expected));
    }

    #[test]
    fn latest_builtin_manifest_is_compatible_with_runtime_schema() {
        let directory = tempfile::tempdir().unwrap();
        let config = fixture_config(directory.path().to_str().unwrap());
        let connection =
            thala_store::connection::open_path(std::path::Path::new(&config.paths.state_db))
                .unwrap();
        let mut manifest = ReleaseManifestRecord {
            format_version: 1,
            release: ReleaseId("builtin".into()),
            source_tree: Some(BuildId(Digest::of(b"source"))),
            binary_sha256: Digest::of(&"builtin"),
            schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let facts = runtime_facts(&connection, &config).unwrap();
        assert_eq!(
            release_compat(&manifest, &facts),
            ReleaseCompatVerdict::HotSwitch
        );
        manifest.schema_version = facts.daemon_schema_max + 1;
        assert_eq!(
            release_compat(&manifest, &facts),
            ReleaseCompatVerdict::RequiresImageUpgrade(vec![
                ReleaseIncompatReason::SchemaBeyondDaemonRange {
                    release: manifest.schema_version,
                    daemon_max: facts.daemon_schema_max,
                },
            ])
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reap_probe_skips_vanished_proc_entries_but_keeps_other_errors() {
        // ESRCH (process exited mid-scan) and ENOENT are skipped; EACCES must still fail closed.
        assert!(proc_entry_disappeared(&io::Error::from_raw_os_error(
            libc::ESRCH
        )));
        assert!(proc_entry_disappeared(&io::Error::from(
            io::ErrorKind::NotFound
        )));
        assert!(!proc_entry_disappeared(&io::Error::from_raw_os_error(
            libc::EACCES
        )));
        assert!(!proc_entry_disappeared(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn c8_d_switch_backup_requirement_uses_live_database_schema() {
        // adv2: from is the pointer's history, not proof that the DB still needs migration.
        for (from, target, db, with_backup, allowed) in [
            (5, 5, 5, false, true),
            (5, 6, 5, false, false),
            (6, 5, 5, false, true), // F-REL33(c), after manual restore
            (6, 5, 6, true, false), // a backup cannot authorize schema downgrade
        ] {
            let connection = thala_store::connection::open_in_memory().unwrap();
            connection.pragma_update(None, "user_version", db).unwrap();
            release_row(&connection, "from", from);
            release_row(&connection, "to", target);
            let promotion = write::insert_release_promotion(
                &connection,
                &ReleasePromotionRecord {
                    id: PromotionId("switch".into()),
                    from: Some(ReleaseId("from".into())),
                    to: ReleaseId("to".into()),
                    approved_sha256: Digest::of(b"approved"),
                    origin: "fixture".into(),
                    state: PromotionStateKind::Requested,
                    backup: None,
                    backup_sha256: None,
                    reason: None,
                    requested_seq: Seq(0),
                    updated_seq: Seq(0),
                },
            )
            .unwrap();
            if with_backup {
                write::advance_release_promotion(
                    &connection,
                    &promotion.id,
                    &PromotionEvent::BackupWritten {
                        path: "backups/verified.sqlite".into(),
                    },
                    Some(&Digest::of(b"backup")),
                )
                .unwrap();
            }
            let result = write::advance_release_promotion(
                &connection,
                &promotion.id,
                &PromotionEvent::CurrentSwitched,
                None,
            );
            assert_eq!(
                result.is_ok(),
                allowed,
                "from={from} target={target} db={db}: {result:?}"
            );
            let stored = facts::load_release_promotions(&connection)
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(
                stored.state,
                if allowed {
                    PromotionStateKind::Switched
                } else if with_backup {
                    PromotionStateKind::BackedUp
                } else {
                    PromotionStateKind::Requested
                }
            );
            assert_eq!(
                connection
                    .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                    .unwrap(),
                db
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn s17c_9_probe_drains_stdout_written_between_read_and_exit() {
        use std::io::Write;
        let manifest = ReleaseManifestRecord {
            format_version: 1,
            release: ReleaseId("fixture".into()),
            source_tree: Some(BuildId(Digest::of(b"source"))),
            binary_sha256: Digest::of(b"binary"),
            schema_version: 5,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let json = serde_json::to_string(&manifest).unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read -r signal; printf '%s' \"$1\"", "probe", &json])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        crate::platform::unix::release_probe_nonblocking(&stdout).unwrap();
        let mut first = true;
        let bytes = probe_output(
            &mut stdout,
            || {
                if first {
                    first = false;
                    // First read is WouldBlock. Only now permit the real child to write and exit.
                    child.stdin.take().unwrap().write_all(b"go\n")?;
                    return child.wait().map(Some);
                }
                child.try_wait()
            },
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<ReleaseManifestRecord>(&bytes).unwrap(),
            manifest
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn s17c_9_probe_stdout_drain_keeps_size_and_total_timeout_limits() {
        use std::os::unix::process::ExitStatusExt;
        for size in [4096, 4097] {
            let mut stdout = io::Cursor::new(vec![b'x'; size]);
            let result = probe_output(
                &mut stdout,
                || Ok(Some(std::process::ExitStatus::from_raw(0))),
                Duration::from_secs(1),
            );
            if size == 4096 {
                assert_eq!(result.unwrap().len(), 4096);
            } else {
                assert!(result.unwrap_err().to_string().contains("4 KiB"));
            }
        }
        // Model a descendant holding stdout open without producing bytes after the direct
        // child exits. The original total deadline must also bound this post-exit drain.
        struct Pending;
        impl Read for Pending {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
        let error = probe_output(
            &mut Pending,
            || Ok(Some(std::process::ExitStatus::from_raw(0))),
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timeout"));
    }

    #[cfg(unix)]
    #[test]
    fn c8_d_new_core_before_lock_is_stopped_before_rollback() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_str().unwrap();
        let config:DaemonConfig=serde_json::from_value(serde_json::json!({"paths":{"state_dir":root,"state_db":format!("{root}/state.db"),"runtime_root":root,"worktree_root":root,"isolation_root":root,"job_home_root":root,"skill_mount_root":root,"skills_root":root,"skill_cache_root":root,"credential_source_home":root,"monitor_endpoint":root},"repo_dir":root,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":1,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}})).unwrap();
        let mut child = Some(Command::new("/bin/sleep").arg("60").spawn().unwrap());
        let pid = child.as_ref().unwrap().id();
        stop_core(&config, &mut child).unwrap();
        let alive = crate::platform::process_start_time(pid).is_ok();
        if alive {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
        assert!(
            !alive,
            "an owned Core not yet holding core.lock survived rollback stop"
        );
    }

    #[cfg(unix)]
    fn core_lock_config(directory: &Path) -> DaemonConfig {
        let root = directory.to_str().unwrap();
        serde_json::from_value(serde_json::json!({"paths":{"state_dir":root,"state_db":format!("{root}/state.db"),"runtime_root":root,"worktree_root":root,"isolation_root":root,"job_home_root":root,"skill_mount_root":root,"skills_root":root,"skill_cache_root":root,"credential_source_home":root,"monitor_endpoint":root},"repo_dir":root,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":1,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}})).unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_local_restored_files_require_safe_identity_and_type() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        let db = Path::new(&config.paths.state_db);
        fs::write(db, b"fixture").unwrap();
        fs::set_permissions(db, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(validate_restored_owner(&config).is_err());
        fs::set_permissions(db, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(validate_restored_owner(&config).is_ok());
        let sidecar = suffix(db, "-wal");
        fs::write(&sidecar, b"fixture").unwrap();
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(repair_restored_sidecars(&config).is_err());
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(repair_restored_sidecars(&config).is_ok());
        fs::remove_file(&sidecar).unwrap();
        symlink(db, &sidecar).unwrap();
        assert!(repair_restored_sidecars(&config).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_local_manifest_and_lock_enforce_owner_and_mode() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        config.paths.release_root = directory.path().to_string_lossy().into_owned();
        let fixture = directory.path().join("fixture");
        fs::write(&fixture, b"fixture binary").unwrap();
        let digest = sha256(&fixture).unwrap();
        let id = ReleaseId(digest.to_string()[..16].into());
        let release = release_dir(&config, &id).unwrap();
        fs::create_dir(&release).unwrap();
        let record = ReleaseManifestRecord {
            format_version: 1,
            release: id.clone(),
            source_tree: None,
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let binary = release.join("thala-core");
        let manifest_path = release.join("manifest.json");
        fs::write(&binary, b"fixture binary").unwrap();
        fs::write(&manifest_path, serde_json::to_vec(&record).unwrap()).unwrap();
        fs::set_permissions(&release, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(manifest(&config, &id).is_ok());
        for path in [&release, &manifest_path] {
            let original = fs::metadata(path).unwrap().permissions();
            let mut writable = original.clone();
            writable.set_mode(original.mode() | 0o200);
            fs::set_permissions(path, writable).unwrap();
            assert!(manifest(&config, &id).is_err());
            fs::set_permissions(path, original).unwrap();
        }
        assert!(core_lock_free(&config).unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_local_runtime_measures_execution_uid() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        let pid = std::process::id();
        let digest = sha256(&PathBuf::from(format!("/proc/{pid}/exe"))).unwrap();
        let record = ReleaseManifestRecord {
            format_version: 1,
            release: ReleaseId(digest.to_string()[..16].into()),
            source_tree: None,
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let runtime = serde_json::json!({"pid": pid, "process_start_time": crate::platform::process_start_time(pid).unwrap(), "build": null});
        assert!(runtime_matches(&config, &runtime, &record));
        let mut wrong = record.clone();
        wrong.binary_sha256 = Digest::of(b"wrong");
        assert!(!runtime_matches(&config, &runtime, &wrong));
    }

    // 僅在主機第 14 步及 CI 確認專屬 UID/GID 後執行。
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "需要 root 與已確認專屬的 CI UID/GID 23003"]
    fn managed_local_runtime_measures_isolated_core_uid() {
        use std::os::unix::process::CommandExt;
        assert!(crate::platform::unix::is_root());
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        config.core_uid = Some((23003, 23003));
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (23001, 23004));
        let mut child = Command::new("/bin/sleep")
            .arg("60")
            .uid(23003)
            .gid(23003)
            .spawn()
            .unwrap();
        let pid = child.id();
        let digest = sha256(Path::new("/bin/sleep")).unwrap();
        let record = ReleaseManifestRecord {
            format_version: 1,
            release: ReleaseId(digest.to_string()[..16].into()),
            source_tree: None,
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let runtime = serde_json::json!({"pid": pid, "process_start_time": crate::platform::process_start_time(pid).unwrap(), "build": null});
        let matches = runtime_matches(&config, &runtime, &record);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(matches);
    }

    // 僅在主機第 14 步及 CI 確認專屬 UID/GID 後執行。
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "需要 root 與已確認專屬的 CI UID/GID 23003"]
    fn managed_local_rejects_wrong_file_owners() {
        use std::os::unix::fs::PermissionsExt;
        assert!(crate::platform::unix::is_root());
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        config.paths.release_root = directory.path().to_string_lossy().into_owned();
        let fixture = directory.path().join("fixture");
        fs::write(&fixture, b"fixture binary").unwrap();
        let digest = sha256(&fixture).unwrap();
        let id = ReleaseId(digest.to_string()[..16].into());
        let release = release_dir(&config, &id).unwrap();
        fs::create_dir(&release).unwrap();
        let record = ReleaseManifestRecord {
            format_version: 1,
            release: id.clone(),
            source_tree: None,
            binary_sha256: digest,
            schema_version: 5,
            daemon_protocol: DAEMON_PROTOCOL,
            monitor_wire: MONITOR_WIRE,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        };
        let binary = release.join("thala-core");
        let manifest_path = release.join("manifest.json");
        fs::write(&binary, b"fixture binary").unwrap();
        fs::write(&manifest_path, serde_json::to_vec(&record).unwrap()).unwrap();
        fs::set_permissions(&release, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&manifest_path, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(manifest(&config, &id).is_ok());
        for path in [&release, &manifest_path, &binary] {
            crate::platform::unix::set_owner(path, 23003, 23003).unwrap();
            assert!(manifest(&config, &id).is_err());
            crate::platform::unix::set_owner(path, 0, 0).unwrap();
            assert!(manifest(&config, &id).is_ok());
        }
        let db = Path::new(&config.paths.state_db);
        let sidecar = suffix(db, "-wal");
        let lock = directory.path().join("core.lock");
        for path in [db, sidecar.as_path(), lock.as_path()] {
            fs::write(path, b"fixture").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(validate_restored_owner(&config).is_ok());
        assert!(repair_restored_sidecars(&config).is_ok());
        assert!(core_lock_free(&config).unwrap());
        for path in [db, sidecar.as_path(), lock.as_path()] {
            crate::platform::unix::set_owner(path, 23003, 23003).unwrap();
            if path == db {
                assert!(validate_restored_owner(&config).is_err());
            } else if path == sidecar {
                assert!(repair_restored_sidecars(&config).is_err());
            } else {
                assert!(core_lock_free(&config).is_err());
            }
            crate::platform::unix::set_owner(path, 0, 0).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_local_rejects_dangling_restored_sidecar() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        let sidecar = suffix(Path::new(&config.paths.state_db), "-wal");
        std::os::unix::fs::symlink(directory.path().join("missing"), sidecar).unwrap();
        assert!(repair_restored_sidecars(&config).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_requires_a_compatible_current_release() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        assert!(!current_compatible(&config));
        let mut command = Command::new("unused");
        assert!(prepare_core(&config, &mut command).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_startup_preserves_pending_promotion_without_probe_uid() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.paths.release_root = directory.path().to_string_lossy().into_owned();
        config.managed_release = true;
        config.release_probe_uid = None;
        let connection = thala_store::connection::open_in_memory().unwrap();
        release_row(&connection, "to", 6);
        create_promotion(
            &connection,
            &config,
            PromotionId("resume".into()),
            ReleaseId("to".into()),
            Digest::of(b"fixture"),
            "fixture".into(),
        )
        .unwrap();
        startup(&config, &connection).unwrap();
        assert!(owns_core(&connection).unwrap());
        config.deployment = DeploymentKind::Container;
        assert!(startup(&config, &connection)
            .unwrap_err()
            .to_string()
            .contains("release_probe_uid required"));
    }

    #[cfg(unix)]
    #[test]
    fn managed_local_core_command_uses_execution_identity() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("identity");
        fs::write(&executable, "#!/bin/sh\n/usr/bin/id -u\n/usr/bin/id -g\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        let run = |config: &DaemonConfig| {
            let output = core_command(config, Path::new("fixture"), &executable)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        let current = crate::platform::unix::current_uid_gid();
        assert_eq!(run(&config), format!("{}\n{}\n", current.0, current.1));
    }

    // CI root-mode 先建立專屬帳號；主機第 14 步須先確認 UID 與 GID 專屬。
    #[cfg(unix)]
    #[test]
    #[ignore = "需要 root 與已確認專屬的 CI Core UID/GID 23003"]
    fn managed_local_core_command_uses_isolated_identity() {
        use std::os::unix::fs::PermissionsExt;
        assert!(crate::platform::unix::is_root());
        let directory = tempfile::tempdir().unwrap();
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let executable = directory.path().join("identity");
        fs::write(&executable, "#!/bin/sh\n/usr/bin/id -u\n/usr/bin/id -g\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = core_lock_config(directory.path());
        config.managed_release = true;
        config.core_uid = Some((23003, 23003));
        config
            .persona_uids
            .insert(thala_domain::persona::Persona::Builder, (23001, 23004));
        let output = core_command(&config, Path::new("fixture"), &executable)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "23003\n23003\n");
    }

    #[cfg(unix)]
    #[test]
    fn c8_d_core_lock_probe_refuses_symlink_and_nonregular_files() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        let lock = directory.path().join("core.lock");
        let target = directory.path().join("target");
        fs::write(&target, b"must remain unchanged").unwrap();
        let before = fs::metadata(&target).unwrap().permissions();
        std::os::unix::fs::symlink(&target, &lock).unwrap();
        assert!(core_lock_free(&config).is_err(), "symlink was accepted");
        assert_eq!(fs::read(&target).unwrap(), b"must remain unchanged");
        assert_eq!(fs::metadata(&target).unwrap().permissions(), before);
        fs::remove_file(&lock).unwrap();
        assert!(Command::new("mkfifo")
            .arg(&lock)
            .status()
            .unwrap()
            .success());
        assert!(core_lock_free(&config).is_err(), "FIFO was accepted");
    }

    #[cfg(unix)]
    #[test]
    fn c8_d_core_lock_probe_sets_private_mode_and_keeps_lock_inode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let mut config = core_lock_config(directory.path());
        config.paths.state_dir = directory.path().to_string_lossy().into_owned();
        let lock = directory.path().join("core.lock");
        fs::write(&lock, b"diagnostic").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock)
            .unwrap();
        #[allow(clippy::incompatible_msrv)]
        held.try_lock().unwrap();
        let inode = held.metadata().unwrap().ino();
        assert!(!core_lock_free(&config).unwrap());
        assert_eq!(fs::metadata(&lock).unwrap().ino(), inode);
        assert_eq!(fs::metadata(&lock).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&lock).unwrap(), b"diagnostic");
        // Another test can fork between acquisition and drop. Explicitly release this fixture's
        // lock while preserving the duplicate fd as a deterministic version of that interleaving.
        let inherited = held.try_clone().unwrap();
        #[allow(clippy::incompatible_msrv)]
        held.unlock().unwrap();
        drop(held);
        assert!(core_lock_free(&config).unwrap());
        drop(inherited);
    }

    // M4 §9.8 F-REL30: Linux backup/restore lifecycle (Windows retains M3 behavior).
    #[cfg(unix)]
    #[test]
    fn s17c_9_bundled_sqlite_vacuum_into_backup_is_reopenable() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&db).unwrap();
        connection
            .execute(
                "INSERT INTO volume_identity VALUES (1, 'fixture-volume', 1)",
                [],
            )
            .unwrap();
        drop(connection);
        let backup = directory.path().join("backup.sqlite");
        backup_database(&db, &backup).unwrap();
        let copy = thala_store::connection::open_read_only(&backup).unwrap();
        assert_eq!(
            copy.query_row("SELECT volume_set_key FROM volume_identity", [], |r| r
                .get::<_, String>(
                0
            ))
            .unwrap(),
            "fixture-volume"
        );
        assert!(backup_database(&db, &backup).is_err());
    }

    // M4 §9.8 F-REL34 is a Linux maintenance/rename fixture.
    #[cfg(unix)]
    #[test]
    fn c8_d3_finished_restore_releases_inherited_maintenance_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        drop(thala_store::connection::open_path(&db).unwrap());
        let lock = lock_restore(&db, Instant::now(), Duration::ZERO).unwrap();
        let inherited = lock.try_clone().unwrap();
        assert!(thala_store::connection::try_lock_maintenance_exclusive(&db).is_err());
        drop(lock);
        let connection = thala_store::connection::open_read_only(&db)
            .expect("finished restore must release its lock before reopening the DB");
        assert_eq!(
            counts(&connection).unwrap().0,
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        drop(inherited);
    }

    // M4 §9.8 F-REL34 is a Linux maintenance/rename fixture.
    #[cfg(unix)]
    #[test]
    fn c8_d3_restore_maintenance_lock_blocks_open_before_first_access() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&db).unwrap();
        drop(connection);
        let backup = directory.path().join("backup.sqlite");
        backup_database(&db, &backup).unwrap();
        let held = thala_store::connection::open_read_only(&db).unwrap();
        let before = fs::read(&db).unwrap();
        assert!(restore_database(&db, &backup, None, true, "fixture", Duration::ZERO).is_err());
        assert_eq!(fs::read(&db).unwrap(), before);
        assert!(!directory.path().join("state.db.restore-tmp").exists());
        drop(held);
        restore_database(&db, &backup, None, true, "fixture", Duration::from_secs(1)).unwrap();
        let connection = thala_store::connection::open_read_only(&db).unwrap();
        assert_eq!(connection.query_row("SELECT count(*) FROM release_requests WHERE kind='manual_restore' AND outcome='done'", [], |r| r.get::<_, u32>(0)).unwrap(), 1);
    }

    // M4 §12 F-CTL3: Linux/container manual restore.
    #[cfg(unix)]
    #[test]
    fn s17c_9_manual_restore_refuses_unacknowledged_data_loss() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        drop(thala_store::connection::open_path(&db).unwrap());
        let backup = directory.path().join("backup.sqlite");
        backup_database(&db, &backup).unwrap();
        let connection = thala_store::connection::open_path(&db).unwrap();
        connection
            .execute("UPDATE sequence SET next=next+10", [])
            .unwrap();
        drop(connection);
        let before = fs::read(&db).unwrap();
        let error = restore_database(&db, &backup, None, false, "fixture", Duration::from_secs(2))
            .unwrap_err();
        assert!(error.to_string().contains("accept-loss"), "{error}");
        assert_eq!(fs::read(&db).unwrap(), before);
        assert!(!directory.path().join("state.db.restore-tmp").exists());
        restore_database(&db, &backup, None, true, "fixture", Duration::from_secs(2)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn s17c_9_release_install_rejects_symlinked_or_hardlinked_source() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir(root.join("safe")).unwrap();
        fs::write(root.join("safe/core"), "binary").unwrap();
        std::os::unix::fs::symlink(root.join("safe"), root.join("link")).unwrap();
        std::os::unix::fs::symlink("core", root.join("safe/link")).unwrap();
        assert!(open_source(root, &root.join("link/core")).is_err());
        assert!(open_source(root, &root.join("safe/link")).is_err());
        assert!(open_source(root, Path::new("/etc/passwd")).is_err());
        assert!(open_source(root, &root.join("safe/core")).is_ok());
        fs::hard_link(root.join("safe/core"), root.join("hard")).unwrap();
        assert!(open_source(root, &root.join("safe/core")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a2builtin_install_builtin_source_follows_program_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_str().unwrap();
        let mut config = fixture_config(root);
        config.paths.program_root = format!("{root}/prog");
        let request = |source: String| ReleaseRequestRecord {
            kind: ReleaseRequestKind::Install,
            release: None,
            source_path: Some(source),
            expect_source_tree: None,
            approved_sha256: None,
            origin: "fixture".into(),
            requested_seq: Seq(1),
        };
        // 以 <program_root>/bin/thala-core 為來源：走 builtin 路徑，不要求 --expect-source-tree。
        let error = install(&config, &request(format!("{root}/prog/bin/thala-core"))).unwrap_err();
        let text = error.to_string();
        assert!(!text.contains("--expect-source-tree"), "{text}");
        assert!(
            text.contains("prog/builtin-release/manifest.json"),
            "{text}"
        );
        // 寫死的 /opt/thala 不再被視為 builtin。
        let error = install(&config, &request("/opt/thala/bin/thala-core".into())).unwrap_err();
        assert!(
            error.to_string().contains("--expect-source-tree"),
            "{error}"
        );
    }

    fn fixture_config(root: &str) -> DaemonConfig {
        serde_json::from_value(serde_json::json!({"paths":{"state_dir":root,"state_db":format!("{root}/state.db"),"runtime_root":root,"worktree_root":root,"isolation_root":root,"job_home_root":root,"skill_mount_root":root,"skills_root":root,"skill_cache_root":root,"credential_source_home":root,"monitor_endpoint":root},"repo_dir":root,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":1,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}})).unwrap()
    }

    fn release_row(connection: &Connection, id: &str, schema: u32) {
        connection
            .execute(
                "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                 VALUES (?1, ?2, 'approved', 1)",
                params![id, format!(r#"{{"schema_version":{schema}}}"#)],
            )
            .unwrap();
    }

    fn switched_promotion(
        connection: &Connection,
        config: &DaemonConfig,
        id: &str,
        from: &str,
        to: &str,
        backup_name: &str,
    ) {
        let backup = Path::new(&config.paths.state_dir).join(backup_name);
        fs::create_dir_all(backup.parent().unwrap()).unwrap();
        fs::write(&backup, format!("backup-{id}")).unwrap();
        let digest = sha256(&backup).unwrap();
        let stored = write::insert_release_promotion(
            connection,
            &ReleasePromotionRecord {
                id: PromotionId(id.into()),
                from: Some(ReleaseId(from.into())),
                to: ReleaseId(to.into()),
                approved_sha256: Digest::of(id.as_bytes()),
                origin: "fixture".into(),
                state: PromotionStateKind::Requested,
                backup: None,
                backup_sha256: None,
                reason: None,
                requested_seq: Seq(0),
                updated_seq: Seq(0),
            },
        )
        .unwrap();
        connection
            .execute(
                "UPDATE release_promotions
                 SET state = 'switched', backup_path = ?1, backup_sha256 = ?2
                 WHERE promotion_id = ?3",
                params![backup_name, digest.to_string(), stored.id.0],
            )
            .unwrap();
    }

    fn assert_needs_migration(
        result: Result<MigrationDecision, StoreError>,
        db: u32,
        required: u32,
    ) {
        match result {
            Err(StoreError::SchemaNeedsMigration {
                db: actual,
                required: want,
            }) => assert_eq!((actual, want), (db, required)),
            other => panic!("expected SchemaNeedsMigration, got {other:?}"),
        }
    }

    #[test]
    fn hot_switch_closes_release_switch_gate_without_schema_migration() {
        let connection = thala_store::connection::open_in_memory().unwrap();

        close_release_switch_gate(&connection).unwrap();

        let open: i64 = connection
            .query_row(
                "SELECT count(*) FROM dispatch_gates
                 WHERE reason = 'release_switch' AND closed_seq IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(open, 1);
    }

    #[test]
    fn migration_guard_binds_promotion_from_and_to_schema() {
        let fixture = thala_store::migrate::fixture_schema_version();
        let latest = thala_store::migrate::MIGRATIONS.last().unwrap().0;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_str().unwrap();
        let config = fixture_config(root);
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        release_row(&connection, "from-5", latest);
        release_row(&connection, "to-6", fixture);
        release_row(&connection, "from-4", 5);
        switched_promotion(
            &connection,
            &config,
            "promo-5",
            "from-5",
            "to-6",
            "backups/promo-5.sqlite",
        );
        switched_promotion(
            &connection,
            &config,
            "promo-bad-from",
            "from-4",
            "to-6",
            "backups/promo-bad-from.sqlite",
        );
        write::set_dispatch_gate(&connection, DispatchGateReason::Drain, "test", "open", true)
            .unwrap();
        write::set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "open",
            true,
        )
        .unwrap();

        // Schema latest→fixture is already Switched. An old Core whose schema equals the live database
        // must still be rejected; equality with the running binary is not the target binding.
        assert_needs_migration(
            migration_guard(&connection, &config, "promo-5", latest),
            latest,
            fixture,
        );
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            latest
        );
        assert_eq!(
            migration_guard(&connection, &config, "promo-5", fixture).unwrap(),
            MigrationDecision::Migrate
        );
        assert_needs_migration(
            migration_guard(&connection, &config, "promo-bad-from", fixture),
            latest,
            fixture,
        );

        connection
            .pragma_update(None, "user_version", fixture)
            .unwrap();
        assert_needs_migration(
            migration_guard(&connection, &config, "promo-5", latest),
            fixture,
            fixture,
        );
        assert_eq!(
            migration_guard(&connection, &config, "promo-5", fixture).unwrap(),
            MigrationDecision::AlreadyAtTarget
        );
    }

    #[test]
    fn migration_guard_refuses_while_trial_freeze_active() {
        let fixture = thala_store::migrate::fixture_schema_version();
        let latest = thala_store::migrate::MIGRATIONS.last().unwrap().0;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_str().unwrap();
        let config = fixture_config(root);
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        release_row(&connection, "from-5", latest);
        release_row(&connection, "to-6", fixture);
        switched_promotion(
            &connection,
            &config,
            "promo-5",
            "from-5",
            "to-6",
            "backups/promo-5.sqlite",
        );
        write::set_dispatch_gate(&connection, DispatchGateReason::Drain, "test", "open", true)
            .unwrap();
        write::set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "open",
            true,
        )
        .unwrap();
        assert_eq!(
            migration_guard(&connection, &config, "promo-5", fixture).unwrap(),
            MigrationDecision::Migrate
        );
        connection
            .execute_batch(
                "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest, target_repo,
                    trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
                 VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'rc1', 'm5-tax-1',
                    'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'org/repo', 'm5-trial', 'm5-inject',
                    'cccccccccccccccccccccccccccccccccccccccc', '{}', 1, 1)",
            )
            .unwrap();
        let error = migration_guard(&connection, &config, "promo-5", fixture).unwrap_err();
        assert!(error.to_string().contains("REFUSED"), "{error}");
        // 已在目標 schema 時不是 migration，不受凍結影響。
        connection
            .pragma_update(None, "user_version", fixture)
            .unwrap();
        assert_eq!(
            migration_guard(&connection, &config, "promo-5", fixture).unwrap(),
            MigrationDecision::AlreadyAtTarget
        );
    }

    #[cfg(unix)]
    fn notification_count(connection: &Connection, kind: &str) -> i64 {
        connection
            .query_row(
                "SELECT count(*) FROM notifications WHERE kind = ?1",
                [kind],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn restore_closes_release_switch_with_one_gate_notification() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("state.db");
        let connection = thala_store::connection::open_path(&db).unwrap();
        write::set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "open",
            true,
        )
        .unwrap();
        drop(connection);
        let backup = directory.path().join("open-gate.sqlite");
        backup_database(&db, &backup).unwrap();
        let saved = thala_store::connection::open_read_only(&backup).unwrap();
        let gate_before = notification_count(&saved, "dispatch_gate_changed");
        let release_before = notification_count(&saved, "release_changed");
        drop(saved);
        restore_database(&db, &backup, None, true, "fixture", Duration::from_secs(2)).unwrap();
        let restored = thala_store::connection::open_read_only(&db).unwrap();
        assert_eq!(
            notification_count(&restored, "dispatch_gate_changed"),
            gate_before + 1
        );
        assert_eq!(
            notification_count(&restored, "release_changed"),
            release_before + 1
        );
        assert_eq!(
            restored
                .query_row(
                    "SELECT count(*) FROM dispatch_gates
                     WHERE reason = 'release_switch' AND closed_seq IS NULL",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0
        );

        let closed = directory.path().join("closed.sqlite");
        drop(restored);
        backup_database(&db, &closed).unwrap();
        let saved = thala_store::connection::open_read_only(&closed).unwrap();
        let gate_before = notification_count(&saved, "dispatch_gate_changed");
        drop(saved);
        let replay = directory.path().join("state-replay.db");
        fs::copy(&db, &replay).unwrap();
        restore_database(
            &replay,
            &closed,
            None,
            true,
            "fixture",
            Duration::from_secs(2),
        )
        .unwrap();
        let restored = thala_store::connection::open_read_only(&replay).unwrap();
        assert_eq!(
            notification_count(&restored, "dispatch_gate_changed"),
            gate_before,
            "closing an already-closed ReleaseSwitch gate must not emit another notification"
        );
    }
}
