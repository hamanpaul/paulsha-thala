//! File-only legacy fixture: JSON authority, three admission surfaces, writer and supervisor.
use super::host::{checked_path, unix_now};
fn io_error(error: impl std::fmt::Display) -> InstallerError {
    InstallerError::Adapter(error.to_string())
}
use super::rooted::Root;
use super::*;
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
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
    files: Root,
}
const PARTS: [&str; 4] = ["runtime", "workspace", "config", "state"];
impl FixtureLegacy {
    pub(super) fn open(root: &Path) -> Result<Self, InstallerError> {
        let root = checked_path(root)?;
        let files = Root::open(&root)?;
        let marker: String = files.read_json("fixture.json")?;
        if marker != "thala-fake-legacy-v1" {
            return Err(InstallerError::OutsideRoot);
        }
        Ok(Self { files })
    }
    pub(super) fn identity(
        &self,
        root: &Path,
    ) -> Result<thala_domain::replacement_fence::InstallerTargetRecord, InstallerError> {
        self.files.identity(root)
    }
    fn lock(&self) -> Result<File, InstallerError> {
        self.files.lock("authority.lock")
    }
    fn state(&self) -> Result<State, InstallerError> {
        if !self.files.exists("state/authority.json")?
            && self.files.exists("fence")?
            && (!self.files.exists("state")? || self.files.entries("state")?.is_empty())
        {
            return Ok(State::default());
        }
        self.files.read_json("state/authority.json")
    }
    fn touch(&self, name: &str) -> Result<(), InstallerError> {
        self.files.json(name, &true)
    }
    fn unlink(&self, name: &str) -> Result<(), InstallerError> {
        self.files.unlink(name)
    }
    fn mutate(&self, surface: &str, probe: bool) -> Result<bool, InstallerError> {
        let _lock = self.lock()?;
        if self.files.exists("fence")? && !self.files.exists(&format!("bypass-{surface}"))? {
            return Ok(false);
        }
        if !probe && surface == "writer" {
            self.files.write("workspace/writer", b"legacy writer")?;
        } else if !probe {
            let mut state = self.state()?;
            state.claims.insert(
                format!("{surface}-{}", state.claims.len()),
                "running".into(),
            );
            self.files.json("state/authority.json", &state)?;
        }
        Ok(true)
    }
    fn live_processes(&self) -> Result<Vec<String>, InstallerError> {
        let mut live = Vec::new();
        for name in ["writer", "supervisor"] {
            let pidfile = format!("{name}.json");
            if self.files.exists(&pidfile)? {
                let pid: u32 = if name == "writer" {
                    self.files.fixture_writer_pid(|| {
                        std::thread::sleep(Duration::from_millis(1));
                    })?
                } else {
                    self.files.read_json(&pidfile)?
                };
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
}

impl LegacyAdapterPort for FixtureLegacy {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        self.touch("fence")
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        ["intake", "control", "scheduler", "writer"]
            .into_iter()
            .map(|surface| Ok((surface.into(), !self.mutate(surface, true)?)))
            .collect()
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        if !self.files.exists("supervisor-resists-stop")? {
            self.unlink("supervisor-enabled")?;
        }
        self.touch("stop")
    }
    fn shutdown_acknowledged(&self, timeout_secs: u64) -> Result<bool, InstallerError> {
        if self.files.exists("no-ack")? {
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
            settled_by_ruling: Vec::new(),
        })
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        let _lock = self.lock()?;
        let mut result = vec![(
            "supervisor".into(),
            self.files.exists("supervisor-enabled")?,
        )];
        result.push(("restart-seen".into(), self.files.exists("restart-seen")?));
        result.extend(self.live_processes()?.into_iter().map(|p| (p, true)));
        Ok(result)
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        let _lock = self.lock()?;
        if !self.files.exists("fence")?
            || !self.files.exists("stop")?
            || !self.live_processes()?.is_empty()
            || self.files.exists("supervisor-enabled")?
            || self.files.exists("restart-seen")?
        {
            return Err(InstallerError::Adapter(
                "刪除前 fence／stop／writer 檢查失敗".into(),
            ));
        }
        self.files.remove_parts(&PARTS)
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        let _lock = self.lock()?;
        if !self.live_processes()?.is_empty()
            || self.files.exists("supervisor-enabled")?
            || self.files.exists("restart-seen")?
        {
            return Ok(false);
        }
        for part in PARTS {
            if self.files.exists(part)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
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
    let files = Root::create(root)?;
    for part in PARTS {
        files.mkdir(part)?;
    }
    files.mkdir("runtime/intake")?;
    files.mkdir("runtime/control")?;
    files.json("fixture.json", &"thala-fake-legacy-v1")?;
    files.json("state/authority.json", &State::default())?;
    files.json("supervisor-enabled", &true)?;
    files.write("workspace/keep", b"legacy workspace")?;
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
    legacy.mutate(surface, probe)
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

pub(super) fn process_loop(
    root: &Path,
    supervisor: bool,
    executable: &Path,
) -> Result<(), InstallerError> {
    let legacy = FixtureLegacy::open(root)?;
    let name = if supervisor { "supervisor" } else { "writer" };
    {
        let _lock = legacy.lock()?;
        if legacy.files.exists("fence")? {
            legacy.touch("restart-seen")?;
        }
        if legacy.files.exists("stop")? {
            return Ok(());
        }
        legacy
            .files
            .json(&format!("{name}.json"), &std::process::id())?;
        if supervisor {
            legacy.touch("supervisor-enabled")?;
        }
    }
    let mut writer: Option<Child> = None;
    let result = (|| {
        let mut scheduler = Instant::now();
        while !legacy.files.exists("stop")? {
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
                if writer.is_none() && legacy.files.exists("supervisor-enabled")? {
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
                    let path = format!("runtime/{surface}");
                    for name in legacy.files.entries(&path)? {
                        let _ = legacy.mutate(surface, false)?;
                        let name = name.to_str().ok_or(InstallerError::OutsideRoot)?;
                        legacy.files.unlink(&format!("{path}/{name}"))?;
                    }
                }
                if scheduler.elapsed() >= Duration::from_secs(1) {
                    let _ = legacy.mutate("scheduler", false)?;
                    scheduler = Instant::now();
                }
            } else {
                // Writer's admission check shares the same lock; it never creates synthetic claims.
                let _ = legacy.mutate("writer", false)?;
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
