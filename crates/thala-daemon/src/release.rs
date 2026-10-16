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
use rusqlite::{params, Connection};
use sha2::{Digest as _, Sha256};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::release::*;
use thala_store::connection::{StoreConnectionReceipt, StoreError};
use thala_store::{facts, write};

pub const DAEMON_PROTOCOL: u32 = 1;
pub const MONITOR_WIRE: u32 = 2;

fn invalid(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.into())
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

/// VACUUM INTO never overwrites an existing backup. Only a new partial output is removed on error.
pub fn backup_database(database: &Path, backup: &Path) -> io::Result<Digest> {
    if backup.try_exists()? {
        return Err(invalid("backup already exists"));
    }
    if let Some(parent) = backup.parent() {
        fs::create_dir_all(parent)?;
        mode(parent, 0o700)?;
    }
    let connection =
        thala_store::connection::open_checked(database, &crate::cli::current_schema_range(), true)
            .map_err(store)?;
    let result = (|| {
        connection
            .execute("VACUUM INTO ?1", [backup.to_string_lossy().as_ref()])
            .map_err(store)?;
        mode(backup, 0o600)?;
        File::open(backup)?.sync_all()?;
        sync_dir(
            backup
                .parent()
                .ok_or_else(|| invalid("backup has no parent"))?,
        )?;
        sha256(backup)
    })();
    if result.is_err() {
        let _ = remove_if_exists(backup);
    }
    result
}

fn lock_restore(database: &Path, start: Instant, timeout: Duration) -> io::Result<File> {
    loop {
        match thala_store::connection::try_lock_maintenance_exclusive(database) {
            Ok(lock) => return Ok(lock),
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
            let manifest: ReleaseManifestRecord = serde_json::from_str(&json).map_err(store)?;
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
            }
            tx.execute("UPDATE dispatch_gates SET closed_seq=?1 WHERE reason='release_switch' AND closed_seq IS NULL",[seq]).map_err(store)?;
            tx.commit().map_err(store)?;
            connection
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(store)?;
        }
        remove_if_exists(&suffix(&temporary, ".maint"))?;
        if suffix(&temporary, "-wal").exists() || suffix(&temporary, "-shm").exists() {
            return Err(invalid("restore-tmp still has sidecars"));
        }
        File::open(&temporary)?.sync_all()?;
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
            File::open(database)?.sync_all()?;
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
        if std::env::var("THALA_TEST_RELEASE_PAUSE").ok().as_deref() == Some(_point) {
            let directory = std::env::var_os("THALA_TEST_RELEASE_PAUSE_DIR")
                .ok_or_else(|| invalid("release pause requires directory"))?;
            let path = PathBuf::from(directory);
            fs::write(path.join(format!("{_point}.reached")), b"reached")?;
            while !path.join(format!("{_point}.continue")).exists() {
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn open_source(root: &Path, source: &Path) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let relative = source
        .strip_prefix(root)
        .map_err(|_| invalid("UnsafeSource: outside claim root"))?;
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || relative.as_os_str().is_empty()
    {
        return Err(invalid("UnsafeSource: invalid relative path"));
    }
    let root = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let name = CString::new(relative.as_os_str().as_bytes()).map_err(store)?;
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let how = OpenHow {
        flags: (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK) as u64,
        mode: 0,
        resolve: 0x01 | 0x02 | 0x04 | 0x08,
    };
    // SAFETY: root is a live directory fd, name is NUL terminated, and OpenHow has Linux ABI layout.
    let descriptor = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            root.as_raw_fd(),
            name.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    let file = if descriptor >= 0 {
        // SAFETY: syscall returned a fresh owned file descriptor.
        unsafe { File::from_raw_fd(descriptor as i32) }
    } else {
        let error = io::Error::last_os_error();
        if !matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS) | Some(libc::EINVAL)
        ) {
            return Err(invalid(format!("UnsafeSource: {error}")));
        }
        let device = root.metadata()?.dev();
        let components = relative.components().collect::<Vec<_>>();
        let mut directory = root;
        let mut result = None;
        for (index, component) in components.iter().enumerate() {
            let name = CString::new(component.as_os_str().as_bytes()).map_err(store)?;
            let flags = libc::O_RDONLY
                | libc::O_CLOEXEC
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK
                | if index + 1 < components.len() {
                    libc::O_DIRECTORY
                } else {
                    0
                };
            // SAFETY: parent fd is live; O_NOFOLLOW rejects symlinks in every component.
            let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
            if fd < 0 {
                return Err(invalid(format!(
                    "UnsafeSource: {}",
                    io::Error::last_os_error()
                )));
            }
            // SAFETY: openat returned a fresh owned descriptor.
            let next = unsafe { File::from_raw_fd(fd) };
            if next.metadata()?.dev() != device {
                return Err(invalid("UnsafeSource: crossed filesystem"));
            }
            if index + 1 == components.len() {
                result = Some(next);
            } else {
                directory = next;
            }
        }
        result.ok_or_else(|| invalid("UnsafeSource: empty path"))?
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() > 512 * 1024 * 1024 {
        return Err(invalid(
            "UnsafeSource: not a single-link regular file <=512 MiB",
        ));
    }
    Ok(file)
}
#[cfg(not(target_os = "linux"))]
fn open_source(_root: &Path, _source: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "release install requires Linux",
    ))
}

/// The manifest describes the executing binary, never a workspace or installed sibling.
pub fn executable_manifest() -> io::Result<ReleaseManifestRecord> {
    let digest = sha256(&std::env::current_exe()?)?;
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
        schema_version: thala_store::migrate::MIGRATIONS.last().map_or(0, |m| m.0),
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
            manifest.schema_version = if fixture.ends_with('6') { 6 } else { 5 };
            if manifest.source_tree.is_none() {
                manifest.source_tree = Some(BuildId(Digest([0x55; 32])));
            }
        }
        manifest
    };
    Ok(manifest)
}

#[cfg(target_os = "linux")]
fn reap_probe(uid: u32) -> io::Result<()> {
    for _ in 0..20 {
        let mut pids = Vec::new();
        for entry in fs::read_dir("/proc")? {
            let entry = entry?;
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
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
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
#[allow(unsafe_code)]
fn probe(config: &DaemonConfig, binary: &Path, request: Seq) -> io::Result<ReleaseManifestRecord> {
    use std::os::unix::process::CommandExt;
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
        // SAFETY: only async-signal-safe syscalls are used between fork and exec. No allocations,
        // locks or Rust runtime callbacks are performed in the child.
        unsafe {
            command.pre_exec(move || {
                for (resource, limit) in [
                    (libc::RLIMIT_CPU, 5),
                    (libc::RLIMIT_AS, 1024 * 1024 * 1024),
                    (libc::RLIMIT_NPROC, 32),
                    (libc::RLIMIT_FSIZE, 1024 * 1024),
                ] {
                    let limits = libc::rlimit {
                        rlim_cur: limit,
                        rlim_max: limit,
                    };
                    if libc::setrlimit(resource, &limits) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                if libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(gid) != 0
                    || libc::setuid(uid) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("Probe: stdout missing"))?;
        use std::os::fd::AsRawFd;
        // SAFETY: stdout's owned fd is live; F_SETFL only changes descriptor flags.
        if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::last_os_error());
        }
        let start = Instant::now();
        let timeout = Duration::from_secs(config.release_probe_timeout_secs.min(10));
        let mut bytes = Vec::new();
        let mut exit = None;
        let outcome = (|| {
            loop {
                let mut buffer = [0; 4097];
                loop {
                    match stdout.read(&mut buffer) {
                        Ok(0) => break,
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
                if let Some(status) = child.try_wait()? {
                    exit = Some(status);
                    break;
                }
                if start.elapsed() >= timeout {
                    return Err(invalid("Probe: timeout"));
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !exit.is_some_and(|s| s.success()) {
                return Err(invalid("Probe: nonzero exit"));
            }
            serde_json::from_slice::<ReleaseManifestRecord>(&bytes)
                .map_err(|e| invalid(format!("Probe: {e}")))
        })();
        if exit.is_none() {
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
    let builtin = source == Path::new("/opt/thala/bin/thala-core");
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
        if config.deployment == DeploymentKind::Container {
            Some((0, 0))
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

fn runtime_facts(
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
    let drain = facts::load_dispatch_gates(connection)
        .map_err(store)?
        .iter()
        .any(|g| g.reason == DispatchGateReason::Drain && g.closed_seq.is_none());
    let stage = current(config)?
        .and_then(|id| manifest(config, &id).ok())
        .map_or(1, |m| m.stage_contract);
    Ok(RuntimeContractFacts {
        daemon_protocol: DAEMON_PROTOCOL,
        monitor_wire: MONITOR_WIRE,
        daemon_schema_min: 5,
        daemon_schema_max: if cfg!(feature = "test-support") { 6 } else { 5 },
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
    crate::release_seed::install_image(
        Path::new(&config.paths.release_root),
        Path::new("/opt/thala/builtin-release"),
        Path::new("/opt/thala/bin/thala-core"),
        Some((0, 0)),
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

// The store's generic advance entry requires a backup even for HotSwitch. §9.4 permits a
// same-schema switch without a backup; this daemon-owned entry applies the same domain transition
// and keeps terminal state, gates, adoption and notification in ONE SQLite transaction.
fn advance(
    connection: &Connection,
    p: &ReleasePromotionRecord,
    event: PromotionEvent,
    backup_digest: Option<Digest>,
    image: Option<BuildId>,
) -> io::Result<ReleasePromotionRecord> {
    let (mut next, _) = promotion_next(p, &event);
    if let Some(digest) = backup_digest {
        next.backup_sha256 = Some(digest);
    }
    let tx = connection.unchecked_transaction().map_err(store)?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON;")
        .map_err(store)?;
    next.updated_seq = Seq(notify(&tx)? as u64);
    let tag = serde_json::to_value(next.state).map_err(store)?;
    let changed=tx.execute("UPDATE release_promotions SET state=?1,backup_path=?2,backup_sha256=coalesce(backup_sha256,?3),reason=?4,updated_seq=?5 WHERE promotion_id=?6 AND state=?7",params![tag.as_str(),next.backup,next.backup_sha256.map(|v|v.to_string()),next.reason,next.updated_seq.0,next.id.0,serde_json::to_value(p.state).map_err(store)?.as_str()]).map_err(store)?;
    if changed != 1 {
        return Err(invalid("promotion changed concurrently"));
    }
    if matches!(
        next.state,
        PromotionStateKind::Healthy | PromotionStateKind::RolledBack | PromotionStateKind::Refused
    ) {
        tx.execute("UPDATE dispatch_gates SET closed_seq=?1 WHERE reason='release_switch' AND closed_seq IS NULL",[next.updated_seq.0]).map_err(store)?;
        if next.state == PromotionStateKind::Healthy {
            tx.execute("UPDATE dispatch_gates SET closed_seq=?1 WHERE reason='drain' AND closed_seq IS NULL",[next.updated_seq.0]).map_err(store)?;
            if let Some(image) = image {
                tx.execute("INSERT INTO image_adoptions(adopted_seq,image_build_id,release_id,promotion_id) VALUES (?1,?2,?3,?4)",params![next.updated_seq.0,image.0.to_string(),next.to.0,next.id.0]).map_err(store)?;
            }
        }
    }
    tx.commit().map_err(store)?;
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
    if config.deployment != DeploymentKind::Container {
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
    reap_probe(
        config
            .release_probe_uid
            .ok_or_else(|| invalid("release_probe_uid required"))?
            .0,
    )?;
    if active_promotion(connection)?.is_some() {
        return Ok(());
    }
    adopt_image(connection, config)
}
fn adopt_image(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let (builtin, image) = install_builtin_image(config)?;
    write::record_release_manifest(connection, &builtin).map_err(store)?;
    write::record_image_builtin_release(connection, &image, &builtin.release).map_err(store)?;
    consider_image(connection, config, &builtin, image)
}
fn consider_image(
    connection: &Connection,
    config: &DaemonConfig,
    builtin: &ReleaseManifestRecord,
    image: BuildId,
) -> io::Result<()> {
    let last = facts::load_image_adoptions(connection)
        .map_err(store)?
        .pop();
    let selected = current(config)?;
    if last.is_none() && selected.as_ref() == Some(&builtin.release) {
        write::record_image_adoption(connection, &image, &builtin.release, None).map_err(store)?;
        return Ok(());
    }
    let same = last.is_some_and(|(_, id, _, _)| id == image.0.to_string());
    if same {
        if let Some(id) = &selected {
            let m = manifest(config, id)?;
            if release_compat(&m, &runtime_facts(connection, config)?)
                == ReleaseCompatVerdict::HotSwitch
            {
                return Ok(());
            }
        }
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
/// Accept queued requests one at a time. Promotion ids derived from request sequence make replay safe.
pub fn process_requests(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    if active_promotion(connection)?.is_some() {
        return Ok(());
    }
    let requests = facts::load_release_requests(connection, true).map_err(store)?;
    if let Some(request) = requests.first() {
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
                        None,
                    )?;
                    return Err(invalid("approved_sha256_mismatch"));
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
                adopt_image(connection, config)?;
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

pub fn current_compatible() -> bool {
    let args = std::env::args().collect::<Vec<_>>();
    let path = args
        .windows(2)
        .find(|p| p[0] == "--config")
        .map(|p| PathBuf::from(&p[1]))
        .or_else(|| std::env::var_os("THALA_CONFIG").map(PathBuf::from));
    let Some(path) = path else {
        return true;
    };
    let Ok(config) = crate::config::load_config(path) else {
        return false;
    };
    if config.deployment == DeploymentKind::Local {
        return true;
    }
    let check = (|| {
        let connection = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
            .map_err(store)?;
        let id = current(&config)?.ok_or_else(|| invalid("no current release"))?;
        Ok::<_, io::Error>(
            release_compat(
                &manifest(&config, &id)?,
                &runtime_facts(&connection, &config)?,
            ) == ReleaseCompatVerdict::HotSwitch,
        )
    })();
    check.unwrap_or(false)
}

pub fn core_build() -> io::Result<Option<BuildId>> {
    // The manifest is supplied by the daemon only for managed releases. Local keeps M3 identity.
    let path = std::env::current_exe()?
        .parent()
        .ok_or_else(|| invalid("Core executable parent missing"))?
        .join("manifest.json");
    if !path.exists() {
        return Ok(None);
    }
    let m: ReleaseManifestRecord = serde_json::from_slice(&fs::read(path)?).map_err(store)?;
    if sha256(&std::env::current_exe()?)? != m.binary_sha256 {
        return Err(invalid("Core build identity digest mismatch"));
    }
    Ok(m.source_tree)
}

/// Validate the exact immutable current release against its stored manifest immediately before spawn.
pub fn prepare_core(config: &DaemonConfig, command: &mut Command) -> io::Result<()> {
    if config.deployment != DeploymentKind::Container {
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
    #[cfg(unix)]
    if config.deployment == DeploymentKind::Container {
        use std::os::unix::process::CommandExt;
        if let Some((uid, gid)) = config.core_uid {
            command.uid(uid).gid(gid);
        }
    }
    command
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
    command.spawn()
}
fn runtime_matches(runtime: &serde_json::Value, manifest: &ReleaseManifestRecord) -> bool {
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
        if sha256(&PathBuf::from(format!("/proc/{pid}/exe"))).ok() != Some(manifest.binary_sha256) {
            return false;
        }
    }
    true
}
fn core_lock_free(config: &DaemonConfig) -> io::Result<bool> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(Path::new(&config.paths.state_dir).join("core.lock"))?;
    #[allow(clippy::incompatible_msrv)]
    let free = file.try_lock();
    match free {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn kill_pid(pid: u32) -> io::Result<()> {
    // SAFETY: kill has no pointer arguments. ESRCH means the process has already exited.
    if unsafe { libc::kill(pid as i32, libc::SIGKILL) } != 0 {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    Ok(())
}
fn stop_core(config: &DaemonConfig, core: &mut Option<Child>) -> io::Result<()> {
    let owned = match core.as_mut() {
        Some(child) => {
            if child.try_wait()?.is_none() {
                Some((child.id(), crate::platform::process_start_time(child.id())?))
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
        return Ok(());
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
    if crate::platform::process_start_time(pid)? != identity_start {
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
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(30) {
            #[cfg(target_os = "linux")]
            {
                if crate::platform::process_start_time(pid)? == identity_start {
                    kill_pid(pid)?;
                }
                for _ in 0..100 {
                    if core_lock_free(config)? {
                        core.take();
                        return Ok(());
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
    tick: Option<SystemTime>,
    ticks: u32,
    exits: u32,
    spawned: bool,
}
static HEALTH: OnceLock<Mutex<BTreeMap<String, Health>>> = OnceLock::new();
fn image_for(p: &ReleasePromotionRecord) -> Option<BuildId> {
    if p.origin != "image-builtin" {
        return None;
    }
    p.id.0
        .strip_prefix("image-")
        .and_then(|s| s.get(..64))
        .and_then(|s| serde_json::from_value::<Digest>(serde_json::Value::String(s.into())).ok())
        .map(BuildId)
}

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
            None,
        )?;
        if terminal(p.state) {
            return Ok(false);
        }
        let facts = runtime_facts(c, config)?;
        let verdict = release_compat(&candidate, &facts);
        let migration = matches!(
            verdict,
            ReleaseCompatVerdict::DrainThenSwitch { migration: Some(_) }
        );
        if p.state == PromotionStateKind::Requested {
            p = advance(
                c,
                &p,
                PromotionEvent::CompatEvaluated(verdict.clone()),
                None,
                None,
            )?;
        }
        if matches!(
            verdict,
            ReleaseCompatVerdict::Refused(_) | ReleaseCompatVerdict::RequiresImageUpgrade(_)
        ) {
            if !terminal(p.state) {
                advance(c, &p, PromotionEvent::CompatEvaluated(verdict), None, None)?;
            }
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
            crate::gates::set_gate(c, "ReleaseSwitch", true)?;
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
                None,
            )?;
            retain_backups(c, config)?;
            pause("backed_up")?;
        }
        p = advance(c, &p, PromotionEvent::CurrentSwitched, None, None)?;
        pause("switched")?;
    } else if p.state == PromotionStateKind::BackedUp {
        p = advance(c, &p, PromotionEvent::CurrentSwitched, None, None)?;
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
            let target = manifest(config, &p.to)?;
            let live_target = runtime
                .as_ref()
                .is_some_and(|r| runtime_matches(r, &target));
            if !live_target {
                stop_core(config, core)?;
            }
            if let Err(error) = switch_current(config, &p.to) {
                advance(
                    c,
                    &p,
                    PromotionEvent::CoreUnhealthy {
                        detail: error.to_string(),
                    },
                    None,
                    None,
                )?;
                return Ok(true);
            }
            if !live_target {
                remove_if_exists(&Path::new(&config.paths.state_dir).join("core-tick.json"))?;
                match spawn_release_core(config, path, isolation, instance) {
                    Ok(child) => *core = Some(child),
                    Err(_) => health.exits += 1,
                }
            }
            health.spawned = true;
        }
        if let Some(child) = core.as_mut() {
            if child.try_wait()?.is_some() {
                core.take();
                health.exits += 1;
                health.spawned = false;
            }
        } else if core_lock_free(config)? {
            health.spawned = false;
        }
        let runtime = fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let candidate = manifest(config, &p.to)?;
        let build_matches = runtime.as_ref().is_some_and(|r| {
            serde_json::from_value::<Option<BuildId>>(r["build"].clone())
                .ok()
                .flatten()
                == candidate.source_tree
        });
        let tick = fs::metadata(Path::new(&config.paths.state_dir).join("core-tick.json"))
            .and_then(|m| m.modified())
            .ok();
        if build_matches && tick.is_some() && tick != health.tick {
            health.tick = tick;
            health.ticks += 1;
        }
        if build_matches && health.ticks >= 3 && !core_lock_free(config)? {
            advance(
                c,
                &p,
                PromotionEvent::CoreHealthy {
                    build: candidate.source_tree,
                },
                None,
                image_for(&p),
            )?;
            return Ok(true);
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
                None,
            )?;
        }
        return Ok(true);
    }
    if p.state == PromotionStateKind::RollingBack {
        stop_core(config, core)?;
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
            advance(c, &p, PromotionEvent::RollbackCompleted, None, None)?;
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

pub fn daemon_schema_range() -> SchemaRangeRecord {
    let mut range = crate::cli::current_schema_range();
    if cfg!(feature = "test-support") {
        range.readable_max = 6;
        range.writable_max = 6;
    }
    range
}
fn validate_restored_owner(config: &DaemonConfig) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if config.deployment == DeploymentKind::Container {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::symlink_metadata(&config.paths.state_db)?;
        if !metadata.is_file()
            || config.core_uid.map(|c| c.0) != Some(metadata.uid())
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
    if config.deployment == DeploymentKind::Container {
        let (uid, gid) = config
            .core_uid
            .ok_or_else(|| invalid("Core UID required"))?;
        for tail in ["-wal", "-shm", "-journal"] {
            let path = suffix(Path::new(&config.paths.state_db), tail);
            if path.try_exists()? {
                if !fs::symlink_metadata(&path)?.is_file() {
                    return Err(invalid("database sidecar is not a regular file"));
                }
                crate::platform::unix::set_owner(&path, uid, gid)?;
                mode(&path, 0o600)?;
            }
        }
    }
    let _ = config;
    Ok(())
}
fn retain_backups(connection: &Connection, config: &DaemonConfig) -> io::Result<()> {
    let root = Path::new(&config.paths.state_dir).join("backups");
    let mut files = fs::read_dir(&root)?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect::<Vec<_>>();
    files.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    files.reverse();
    let used = facts::load_release_promotions(connection)
        .map_err(store)?
        .into_iter()
        .filter_map(|p| p.backup)
        .map(|p| Path::new(&config.paths.state_dir).join(p))
        .collect::<BTreeSet<_>>();
    for path in files.into_iter().skip(config.backup_keep as usize) {
        if !used.contains(&path) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn migration_guard(
    connection: &Connection,
    config: &DaemonConfig,
    id: &str,
) -> Result<(), StoreError> {
    let fail = || StoreError::SchemaNeedsMigration { db: 5, required: 6 };
    let (state, backup, digest): (String, Option<String>, Option<String>) = connection
        .query_row(
            "SELECT state,backup_path,backup_sha256 FROM release_promotions WHERE promotion_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|_| fail())?;
    if state != "switched" {
        return Err(fail());
    }
    let gates = facts::load_dispatch_gates(connection)?;
    if ![DispatchGateReason::Drain, DispatchGateReason::ReleaseSwitch]
        .iter()
        .all(|reason| {
            gates
                .iter()
                .any(|g| g.reason == *reason && g.closed_seq.is_none())
        })
    {
        return Err(fail());
    }
    let active:u32=connection.query_row("SELECT count(*) FROM jobs WHERE (state='launched' AND terminal_collected=0) OR (state='ready' AND launch_pending_seq IS NOT NULL)",[],|r|r.get(0))?;
    let pending: u32 = connection.query_row(
        "SELECT count(*) FROM git_operations WHERE result_kind IS NULL",
        [],
        |r| r.get(0),
    )?;
    if active != 0 || pending != 0 {
        return Err(fail());
    }
    let backup = backup.ok_or_else(fail)?;
    let path = Path::new(&config.paths.state_dir).join(backup);
    if sha256(&path).map_err(|_| fail())?.to_string() != digest.ok_or_else(fail)? {
        return Err(fail());
    }
    Ok(())
}

pub fn allow_migration(config: &DaemonConfig, id: &str) -> io::Result<()> {
    let database = Path::new(&config.paths.state_db);
    let connection = thala_store::connection::open_read_only(database).map_err(store)?;
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(store)?;
    let manifest = executable_manifest()?;
    if version == manifest.schema_version {
        return Ok(());
    }
    migration_guard(&connection, config, id).map_err(store)?;
    drop(connection);
    #[cfg(feature = "test-support")]
    if manifest.schema_version == 6 {
        let mut connection = thala_store::connection::open_checked(
            database,
            &crate::cli::current_schema_range(),
            true,
        )
        .map_err(store)?;
        let mut migrations = thala_store::migrate::MIGRATIONS.to_vec();
        migrations.push((6,"INSERT INTO schema_compat(version,min_reader,min_writer) VALUES (6,6,6); PRAGMA user_version=6;"));
        let mode = fixture_mode()?;
        thala_store::migrate::migrate_with(
            &mut connection,
            &migrations,
            Some(&|tx| {
                migration_guard(tx, config, id)?;
                if mode.as_deref() == Some("fail6") {
                    return Err(StoreError::InvalidData("fixture migration failure".into()));
                }
                Ok(())
            }),
        )
        .map_err(store)?;
        pause("migration_committed")?;
        return Ok(());
    }
    thala_store::connection::open_for_migration(
        database,
        Some(id),
        Some(&|tx| migration_guard(tx, config, id)),
    )
    .map_err(store)?;
    Ok(())
}

#[cfg(feature = "test-support")]
fn fixture_mode() -> io::Result<Option<String>> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(std::env::current_exe()?)?;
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
            | "healthy6"
            | "idle6"
            | "crash6"
            | "fail6"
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
    Ok(last.and_then(|p| match p.state {
        PromotionStateKind::RolledBack => Some(DoctorEntry {
            kind: DoctorKind::ReleaseRolledBack,
            claim: None,
            job: None,
            detail: p.reason.unwrap_or_else(|| "release rolled back".into()),
        }),
        PromotionStateKind::Refused => Some(DoctorEntry {
            kind: DoctorKind::ReleaseIncompatible,
            claim: None,
            job: None,
            detail: p.reason.unwrap_or_else(|| "release refused".into()),
        }),
        _ => None,
    }))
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
    consider_image(connection, config, builtin, image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(unix)]
    use std::path::Path;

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
}
