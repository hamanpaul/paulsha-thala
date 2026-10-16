//! File-only legacy fixture: JSON authority, three admission surfaces, writer and supervisor.
use super::host::{checked_path, unix_now};
fn io_error(error: impl std::fmt::Display) -> InstallerError {
    InstallerError::Adapter(error.to_string())
}
fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Result<T, InstallerError> {
    super::host::read_json(path).map_err(io_error)
}
fn atomic_json(
    path: &std::path::Path,
    value: &impl serde::Serialize,
) -> Result<(), InstallerError> {
    super::host::atomic_json(path, value).map_err(io_error)
}
use super::*;
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    claims: BTreeMap<String, String>,
    active_attempts: u32,
    pending_effects: u32,
    writers: Vec<String>,
}

pub(crate) struct FixtureLegacy {
    root: PathBuf,
}
const PARTS: [&str; 4] = ["runtime", "workspace", "config", "state"];
impl FixtureLegacy {
    pub(super) fn open(root: &Path) -> Result<Self, InstallerError> {
        let root = checked_path(root)?;
        let marker: String = read_json(&root.join("fixture.json"))?;
        if marker != "thala-fake-legacy-v1" {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(Self { root })
    }
    #[allow(clippy::incompatible_msrv)] // Same pinned std flock implementation as Core/store.
    fn lock(&self) -> Result<File, InstallerError> {
        checked_path(&self.root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join("authority.lock"))
            .map_err(io_error)?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(InstallerError::OutsideRoot);
        }
        file.lock().map_err(io_error)?;
        let linked = fs::symlink_metadata(self.root.join("authority.lock")).map_err(io_error)?;
        let opened = file.metadata().map_err(io_error)?;
        if linked.file_type().is_symlink()
            || linked.ino() != opened.ino()
            || linked.dev() != opened.dev()
        {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(file)
    }
    fn state(&self) -> Result<State, InstallerError> {
        let path = self.root.join("state/authority.json");
        if !path.try_exists().map_err(io_error)? {
            // After partial deletion an absent/empty authority directory contains no claims.
            if self.root.join("fence").is_file()
                && (!self.root.join("state").exists()
                    || fs::read_dir(self.root.join("state"))
                        .map_err(io_error)?
                        .next()
                        .is_none())
            {
                return Ok(State::default());
            }
        }
        read_json(&path)
    }
    fn touch(&self, name: &str) -> Result<(), InstallerError> {
        atomic_json(&self.root.join(name), &true)
    }
    fn unlink(&self, name: &str) -> Result<(), InstallerError> {
        let path = checked_path(&self.root.join(name))?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_error(e)),
        }
    }
    fn live_processes(&self) -> Result<Vec<String>, InstallerError> {
        let mut live = Vec::new();
        for name in ["writer", "supervisor"] {
            let pidfile = self.root.join(format!("{name}.json"));
            if pidfile.try_exists().map_err(io_error)? {
                let pid: u32 = read_json(&pidfile)?;
                let stat = fs::read_to_string(format!("/proc/{pid}/stat"));
                if let Ok(stat) = stat {
                    if stat
                        .rsplit_once(')')
                        .and_then(|p| p.1.split_whitespace().next())
                        != Some("Z")
                    {
                        live.push(name.into());
                    }
                }
            }
        }
        Ok(live)
    }
    fn validate_tree(&self, path: &Path) -> Result<(), InstallerError> {
        checked_path(path)?;
        if !path.starts_with(&self.root) || path == self.root {
            return Err(InstallerError::OutsideRoot);
        }
        let dev = fs::metadata(&self.root).map_err(io_error)?.dev();
        let mut pending = vec![path.to_path_buf()];
        while let Some(path) = pending.pop() {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(io_error(e)),
            };
            if metadata.file_type().is_symlink()
                || metadata.dev() != dev
                || (!metadata.is_file() && !metadata.is_dir())
            {
                return Err(InstallerError::OutsideRoot);
            }
            if metadata.is_dir() {
                for entry in fs::read_dir(&path).map_err(io_error)? {
                    pending.push(entry.map_err(io_error)?.path());
                }
            }
        }
        Ok(())
    }
}
impl LegacyAdapterPort for FixtureLegacy {
    fn establish_fence(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        self.touch("fence")
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        ["intake", "control", "scheduler", "writer"]
            .into_iter()
            .map(|surface| Ok((surface.into(), !fixture_mutate(&self.root, surface, true)?)))
            .collect()
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        if !self.root.join("supervisor-resists-stop").exists() {
            self.unlink("supervisor-enabled")?;
        }
        self.touch("stop")
    }
    fn shutdown_acknowledged(&self, timeout_secs: u64) -> Result<bool, InstallerError> {
        if self.root.join("no-ack").exists() {
            return Ok(false);
        }
        let start = Instant::now();
        loop {
            let _lock = self.lock()?;
            if self.live_processes()?.is_empty() {
                return Ok(true);
            }
            drop(_lock);
            if start.elapsed().as_secs() >= timeout_secs {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        let _lock = self.lock()?;
        let state = self.state()?;
        let mut live = state.writers;
        live.extend(self.live_processes()?);
        Ok(LegacyScanRecord {
            non_terminal_claims: state
                .claims
                .into_iter()
                .filter_map(|(id, state)| {
                    (!matches!(state.as_str(), "done" | "reject")).then_some(id)
                })
                .collect(),
            active_attempts: state.active_attempts,
            pending_effects: state.pending_effects,
            live_writers: live,
            scanned_unix: unix_now(),
        })
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        let _lock = self.lock()?;
        let mut result = vec![(
            "supervisor".into(),
            self.root.join("supervisor-enabled").exists(),
        )];
        result.push((
            "restart-seen".into(),
            self.root.join("restart-seen").exists(),
        ));
        result.extend(self.live_processes()?.into_iter().map(|p| (p, true)));
        Ok(result)
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        if !self.root.join("fence").is_file()
            || !self.root.join("stop").is_file()
            || !self.live_processes()?.is_empty()
            || self.root.join("supervisor-enabled").exists()
            || self.root.join("restart-seen").exists()
        {
            return Err(InstallerError::Adapter(
                "刪除前 fence／stop／writer 檢查失敗".into(),
            ));
        }
        // Validate every target first; an unsafe workspace must not cause a partial delete of state.
        for part in PARTS {
            self.validate_tree(&self.root.join(part))?;
        }
        for part in PARTS {
            let path = self.root.join(part);
            match fs::remove_dir_all(path) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(io_error(e)),
            }
        }
        File::open(&self.root)
            .and_then(|f| f.sync_all())
            .map_err(io_error)
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        let _lock = self.lock()?;
        if !self.live_processes()?.is_empty()
            || self.root.join("supervisor-enabled").exists()
            || self.root.join("restart-seen").exists()
        {
            return Ok(false);
        }
        checked_path(&self.root)?;
        for part in PARTS {
            match fs::symlink_metadata(self.root.join(part)) {
                Ok(_) => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(io_error(e)),
            }
        }
        Ok(true)
    }
    fn lift_fence_and_reenable(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        self.unlink("stop")?;
        self.unlink("restart-seen")?;
        self.touch("supervisor-enabled")?;
        self.unlink("fence")
    }
    fn restart_period_secs(&self) -> u64 {
        1
    }
}

pub(super) fn fixture_init(root: &Path) -> Result<(), InstallerError> {
    checked_path(root)?;
    fs::create_dir(root).map_err(io_error)?;
    for part in PARTS {
        fs::create_dir(root.join(part)).map_err(io_error)?;
    }
    fs::create_dir(root.join("runtime/intake")).map_err(io_error)?;
    fs::create_dir(root.join("runtime/control")).map_err(io_error)?;
    atomic_json(&root.join("fixture.json"), &"thala-fake-legacy-v1")?;
    atomic_json(&root.join("state/authority.json"), &State::default())?;
    atomic_json(&root.join("supervisor-enabled"), &true)?;
    fs::write(root.join("workspace/keep"), b"legacy workspace").map_err(io_error)?;
    Ok(())
}
pub(super) fn fixture_mutate(
    root: &Path,
    surface: &str,
    probe: bool,
) -> Result<bool, InstallerError> {
    if !["intake", "control", "scheduler", "writer"].contains(&surface) {
        return Err(InstallerError::Adapter("未知 surface".into()));
    }
    let legacy = FixtureLegacy::open(root)?;
    let _lock = legacy.lock()?;
    if root.join("fence").exists() && !root.join(format!("bypass-{surface}")).exists() {
        return Ok(false);
    }
    if !probe && surface == "writer" {
        fs::write(root.join("workspace/writer"), b"legacy writer").map_err(io_error)?;
    } else if !probe {
        let mut state = legacy.state()?;
        let id = format!("{surface}-{}", state.claims.len());
        state.claims.insert(id, "running".into());
        atomic_json(&root.join("state/authority.json"), &state)?;
    }
    Ok(true)
}

#[derive(Parser)]
#[command(name = "thala-fake-legacy")]
struct Cli {
    #[arg(long)]
    root: PathBuf,
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    Init,
    Mutate {
        #[arg(long)]
        surface: String,
        #[arg(long)]
        probe: bool,
    },
    Serve,
    Writer,
}

fn process_loop(root: &Path, supervisor: bool, executable: &Path) -> Result<(), InstallerError> {
    let legacy = FixtureLegacy::open(root)?;
    let name = if supervisor { "supervisor" } else { "writer" };
    {
        let _lock = legacy.lock()?;
        if root.join("fence").exists() {
            legacy.touch("restart-seen")?;
        }
        if root.join("stop").exists() {
            return Ok(());
        }
        atomic_json(&root.join(format!("{name}.json")), &std::process::id())?;
        if supervisor {
            legacy.touch("supervisor-enabled")?;
        }
    }
    let mut writer: Option<Child> = None;
    let result = (|| {
        let mut scheduler = Instant::now();
        while !root.join("stop").exists() {
            if supervisor {
                if writer
                    .as_mut()
                    .map(|p| p.try_wait())
                    .transpose()
                    .map_err(io_error)?
                    .flatten()
                    .is_some()
                {
                    writer = None;
                }
                if writer.is_none() && root.join("supervisor-enabled").exists() {
                    writer = Some(
                        Command::new(executable)
                            .args(["--root"])
                            .arg(root)
                            .arg("writer")
                            .spawn()
                            .map_err(io_error)?,
                    );
                }
                for surface in ["intake", "control"] {
                    let path = root.join(format!("runtime/{surface}"));
                    for entry in fs::read_dir(&path).map_err(io_error)? {
                        let entry = entry.map_err(io_error)?;
                        if !entry.file_type().map_err(io_error)?.is_file() {
                            return Err(InstallerError::OutsideRoot);
                        }
                        let _ = fixture_mutate(root, surface, false)?;
                        fs::remove_file(entry.path()).map_err(io_error)?;
                    }
                }
                if scheduler.elapsed() >= Duration::from_secs(1) {
                    let _ = fixture_mutate(root, "scheduler", false)?;
                    scheduler = Instant::now();
                }
            } else {
                // Writer's admission check shares the same lock; it never creates synthetic claims.
                let _ = fixture_mutate(root, "writer", false)?;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    })();
    if let Some(mut writer) = writer {
        let deadline = Instant::now() + Duration::from_secs(1);
        while writer.try_wait().map_err(io_error)?.is_none() {
            if Instant::now() >= deadline {
                let _ = writer.kill();
                let _ = writer.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _lock = legacy.lock()?;
        legacy.unlink("writer.json")?;
    }
    let _lock = legacy.lock()?;
    legacy.unlink(&format!("{name}.json"))?;
    result
}
pub(super) fn run(
    arguments: Vec<std::ffi::OsString>,
    current_dir: PathBuf,
    executable: PathBuf,
) -> u8 {
    let mut cli = Cli::parse_from(arguments);
    if !cli.root.is_absolute() {
        cli.root = current_dir.join(cli.root);
    }
    let result = match cli.command {
        Action::Init => fixture_init(&cli.root).map(|_| true),
        Action::Mutate { surface, probe } => fixture_mutate(&cli.root, &surface, probe),
        Action::Serve => process_loop(&cli.root, true, &executable).map(|_| true),
        Action::Writer => process_loop(&cli.root, false, &executable).map(|_| true),
    };
    match result {
        Ok(true) => 0,
        Ok(false) => {
            eprintln!("fence 拒絕寫入");
            3
        }
        Err(e) => {
            eprintln!("{e}");
            4
        }
    }
}
