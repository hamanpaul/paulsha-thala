#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use thala_daemon::config::RuntimePaths;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{ClaimId, JobId, StageId};
use thala_domain::job::{JobIsolation, JobRef, LaunchKind, LaunchRecord, Shell};
use thala_domain::persona::Persona;
use thala_domain::skill::SkillFileFacts;

pub(super) const TEST_JOB_UID: u32 = 23_001;
pub(super) const TEST_JOB_GID: u32 = 23_004;
pub(super) const TEST_CORE_UID: u32 = 23_003;
pub(super) const TEST_CORE_GID: u32 = 23_003;

pub struct TestRuntime {
    pub root: TempDir,
    pub paths: RuntimePaths,
    pub repo_dir: PathBuf,
    pub fake_harness_dir: PathBuf,
    pub empty_git_config: PathBuf,
    pub xdg_config_dir: PathBuf,
}

pub(super) fn find_executable(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let suffixes = if cfg!(windows) {
        let path_ext = std::env::var_os("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
        let mut values = vec![String::new()];
        values.extend(
            path_ext
                .to_string_lossy()
                .split(';')
                .filter(|suffix| !suffix.is_empty())
                .map(str::to_owned),
        );
        values
    } else {
        vec![String::new()]
    };
    for directory in std::env::split_paths(&path) {
        for suffix in &suffixes {
            let candidate = directory.join(format!("{name}{suffix}"));
            let Ok(metadata) = fs::metadata(&candidate) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            return Some(candidate);
        }
    }
    None
}

pub fn wrapper_args(launch_path: &Path, nonce: &str) -> Vec<String> {
    vec![
        "job-wrapper".into(),
        "--launch".into(),
        launch_path.to_string_lossy().into_owned(),
        "--config".into(),
        "test-daemon-config.json".into(),
        format!("--thala-nonce={nonce}"),
    ]
}

pub fn run_wrapper(
    launch_path: impl AsRef<Path>,
    config: &thala_daemon::config::DaemonConfig,
) -> io::Result<thala_domain::job::TerminalRecord> {
    let launch_path = launch_path.as_ref();
    let launch: LaunchRecord = thala_daemon::envelope_io::read_json(launch_path)?;
    let args = wrapper_args(launch_path, &launch.nonce);
    #[cfg(windows)]
    let job = {
        let job = thala_daemon::platform::windows_job::create_named_job_object(
            &thala_daemon::platform::windows::job_object_name(&launch),
        )?;
        thala_daemon::platform::windows_job::assign_current_process(&job)?;
        job
    };
    let result = thala_daemon::wrapper::run_wrapper(launch_path, config, &args);
    #[cfg(windows)]
    drop(job);
    result
}

fn minimal_system_path() -> String {
    #[cfg(unix)]
    {
        "/usr/bin:/bin".into()
    }
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Path::new(&root)
            .join("System32")
            .to_string_lossy()
            .into_owned()
    }
}

impl TestRuntime {
    pub fn new() -> io::Result<Self> {
        Self::build(false)
    }

    #[cfg(unix)]
    pub fn new_root_mode() -> io::Result<Self> {
        Self::build(true)
    }

    #[cfg(not(unix))]
    pub fn new_root_mode() -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "root mode is available only on Unix",
        ))
    }

    fn build(root_mode: bool) -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let root_path = root.path();
        let home = root_path.join("home");
        let state = root_path.join("state");
        let runtime = root_path.join("runtime");
        let worktrees = root_path.join("worktrees");
        let isolation = root_path.join("isolation");
        let job_homes = root_path.join("job-homes");
        let skill_mounts = root_path.join("skill-mounts");
        let skills = root_path.join("skills");
        let skill_cache = root_path.join("skill-cache");
        let repo_dir = root_path.join("repo");
        let fake_harness_dir = root_path.join("fake-bin");
        let empty_git_config = root_path.join("empty.gitconfig");
        let xdg_config_dir = root_path.join("xdg-config");
        for directory in [
            &home,
            &state,
            &runtime,
            &worktrees,
            &isolation,
            &job_homes,
            &skill_mounts,
            &skills,
            &skill_cache,
            &repo_dir,
            &fake_harness_dir,
            &xdg_config_dir,
        ] {
            fs::create_dir_all(directory)?;
        }
        for directory in [
            job_homes.join("job-test"),
            worktrees.join("job-test"),
            skill_mounts.join("job-test"),
        ] {
            fs::create_dir_all(directory)?;
        }
        fs::write(&empty_git_config, b"")?;
        let repo_fixture =
            RepoFixture::initialize(&repo_dir, &home, &empty_git_config, &xdg_config_dir)?;
        let _ = repo_fixture.root;

        let monitor_endpoint = if cfg!(windows) {
            format!(
                r"\\.\pipe\thala-test-{}-{}",
                std::process::id(),
                root_path.file_name().unwrap_or_default().to_string_lossy()
            )
        } else {
            root_path
                .join("monitor.sock")
                .to_string_lossy()
                .into_owned()
        };

        let paths = RuntimePaths {
            state_dir: state.to_string_lossy().into_owned(),
            state_db: state.join("state.sqlite").to_string_lossy().into_owned(),
            runtime_root: runtime.to_string_lossy().into_owned(),
            worktree_root: worktrees.to_string_lossy().into_owned(),
            isolation_root: isolation.to_string_lossy().into_owned(),
            job_home_root: job_homes.to_string_lossy().into_owned(),
            skill_mount_root: skill_mounts.to_string_lossy().into_owned(),
            skills_root: skills.to_string_lossy().into_owned(),
            skill_cache_root: skill_cache.to_string_lossy().into_owned(),
            credential_source_home: home.to_string_lossy().into_owned(),
            monitor_endpoint,
        };

        if root_mode {
            #[cfg(unix)]
            configure_root_mode(
                root_path,
                &home,
                &state,
                &runtime,
                &worktrees,
                &isolation,
                &job_homes,
                &skill_mounts,
                &skills,
                &skill_cache,
                &repo_dir,
                &fake_harness_dir,
            )?;
        }

        Ok(Self {
            root,
            paths,
            repo_dir,
            fake_harness_dir,
            empty_git_config,
            xdg_config_dir,
        })
    }

    pub fn write_scenario(&self, value: &serde_json::Value) -> io::Result<PathBuf> {
        let path = self.root.path().join("scenario.json");
        fs::write(&path, serde_json::to_vec_pretty(value)?)?;
        Ok(path)
    }

    pub fn fake_harness_env(
        &self,
        harness: &str,
        scenario: &Path,
    ) -> io::Result<Vec<(String, String)>> {
        let binary = PathBuf::from(env!("CARGO_BIN_EXE_thala-fake-harness"));
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let harness_names = ["codex", "claude", "agy"];
        let mut paths = Vec::new();
        for name in harness_names {
            let destination = self.fake_harness_dir.join(format!("{name}{suffix}"));
            if !destination.exists() {
                fs::copy(&binary, &destination)?;
            }
            paths.push((
                format!("THALA_{}_BIN", name.to_ascii_uppercase()),
                destination,
            ));
        }
        let mut path_entries = vec![self.fake_harness_dir.clone()];
        for name in ["git", "python3", "python"] {
            if let Some(path) = find_executable(name) {
                if let Some(parent) = path.parent() {
                    path_entries.push(parent.to_path_buf());
                }
            }
        }
        path_entries.extend(std::env::split_paths(&minimal_system_path()));
        path_entries.dedup();
        let isolated_path = std::env::join_paths(path_entries)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?
            .to_string_lossy()
            .into_owned();
        let mut env = vec![
            ("THALA_FAKE_AS".into(), harness.into()),
            (
                "THALA_FAKE_SCENARIO".into(),
                scenario.to_string_lossy().into_owned(),
            ),
            (
                "THALA_FAKE_ARGV_LOG".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/argv.log")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "THALA_FAKE_PAID_COUNT".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/paid.count")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "THALA_FAKE_EXEC_COUNT".into(),
                self.root
                    .path()
                    .join("job-homes/job-test/exec.count")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "HOME".into(),
                self.root.path().join("home").to_string_lossy().into_owned(),
            ),
            (
                "USERPROFILE".into(),
                self.root.path().join("home").to_string_lossy().into_owned(),
            ),
            ("PATH".into(), isolated_path),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                self.empty_git_config.to_string_lossy().into_owned(),
            ),
            ("GIT_ATTR_NOSYSTEM".into(), "1".into()),
            (
                "XDG_CONFIG_HOME".into(),
                self.xdg_config_dir.to_string_lossy().into_owned(),
            ),
        ];
        env.extend(
            paths
                .drain(..)
                .map(|(key, path)| (key, path.to_string_lossy().into_owned())),
        );
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC"] {
            if let Some(value) = std::env::var_os(key) {
                env.push((key.into(), value.to_string_lossy().into_owned()));
            }
        }
        Ok(env)
    }

    pub fn install_fake_harness(&self, harness: &str, scenario: &Path) -> io::Result<PathBuf> {
        let env = self.fake_harness_env(harness, scenario)?;
        let key = format!("THALA_{}_BIN", harness.to_ascii_uppercase());
        env.iter()
            .find(|(name, _)| name == &key)
            .map(|(_, path)| PathBuf::from(path))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unknown fake harness"))
    }

    pub fn git_fixture(&self, args: &[&str]) -> io::Result<()> {
        RepoFixture {
            root: self.repo_dir.clone(),
        }
        .git(
            &self.root.path().join("home"),
            &self.empty_git_config,
            &self.xdg_config_dir,
            args,
        )
    }

    pub fn git_at(&self, repo: &Path, args: &[&str]) -> io::Result<()> {
        RepoFixture {
            root: repo.to_path_buf(),
        }
        .git(
            &self.root.path().join("home"),
            &self.empty_git_config,
            &self.xdg_config_dir,
            args,
        )
    }
}

pub(super) fn daemon_config(
    runtime: &TestRuntime,
) -> io::Result<thala_daemon::config::DaemonConfig> {
    let harness_tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))?;
    Ok(thala_daemon::config::DaemonConfig {
        paths: runtime.paths.clone(),
        repo_dir: runtime.repo_dir.to_string_lossy().into_owned(),
        harness_tables,
        persona_uids: BTreeMap::from([
            (Persona::Planner, (TEST_JOB_UID, TEST_JOB_GID)),
            (Persona::Builder, (TEST_JOB_UID, TEST_JOB_GID)),
            (Persona::Reviewer, (TEST_JOB_UID, TEST_JOB_GID)),
        ]),
        core_uid: Some((TEST_CORE_UID, TEST_CORE_GID)),
        same_uid_execution_enabled: true,
        discovery_concurrency: 1,
        launch_quota_max_age_secs: 3600,
        job_timeout_secs: BTreeMap::from([
            (Persona::Planner, 900),
            (Persona::Builder, 3600),
            (Persona::Reviewer, 1800),
        ]),
        gate_timeout_secs: 3600,
        straggler_grace_secs: 1,
        kill_grace_secs: 1,
        retention_secs: 3600,
        tick_interval_ms: 100,
        worktree_capacity: 2,
        job_git_identity: ("Test Agent".into(), "agent@example.invalid".into()),
        powershell_bin: find_executable("pwsh")
            .unwrap_or_else(|| PathBuf::from("pwsh"))
            .to_string_lossy()
            .into_owned(),
        inherited_env: inherited_environment(),
        toolchain_executables: {
            let cargo = PathBuf::from(env!("CARGO"));
            let rustc = find_executable("rustc")
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "rustc not found"))?;
            let sysroot = Command::new(&rustc)
                .arg("--print")
                .arg("sysroot")
                .output()?;
            if !sysroot.status.success() {
                return Err(io::Error::other("rustc --print sysroot failed"));
            }
            let rustc_in_sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot.stdout).trim())
                .join("bin")
                .join(if cfg!(windows) { "rustc.exe" } else { "rustc" });
            let git = find_executable("git")
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "git not found"))?;
            let mut tools = BTreeMap::from([
                ("cargo".into(), cargo.to_string_lossy().into_owned()),
                (
                    "rustc".into(),
                    rustc_in_sysroot.to_string_lossy().into_owned(),
                ),
                ("git".into(), git.to_string_lossy().into_owned()),
            ]);
            if let Some(python) = find_executable("python3").or_else(|| find_executable("python")) {
                tools.insert("python3".into(), python.to_string_lossy().into_owned());
            }
            tools
        },
    })
}

pub(super) fn runtime_shell_environment(runtime: &TestRuntime) -> BTreeMap<String, String> {
    let environment = BTreeMap::from([
        ("HOME".into(), runtime.paths.credential_source_home.clone()),
        (
            "USERPROFILE".into(),
            runtime.paths.credential_source_home.clone(),
        ),
        ("PATH".into(), minimal_system_path()),
    ]);
    add_windows_system_environment(environment)
}

fn inherited_environment() -> BTreeMap<String, String> {
    let environment = BTreeMap::from([("PATH".into(), minimal_system_path())]);
    add_windows_system_environment(environment)
}

#[cfg(windows)]
fn add_windows_system_environment(
    mut environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    for key in ["SystemRoot", "WINDIR", "TEMP", "TMP", "COMSPEC"] {
        if let Some(value) = std::env::var_os(key) {
            environment.insert(key.into(), value.to_string_lossy().into_owned());
        }
    }
    environment
}

#[cfg(not(windows))]
fn add_windows_system_environment(
    environment: BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    environment
}

pub(super) fn launch_record(
    runtime: &TestRuntime,
    kind: LaunchKind,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    uid_gid: Option<(u32, u32)>,
) -> LaunchRecord {
    let is_gate = matches!(&kind, LaunchKind::Gate { .. });
    LaunchRecord {
        format_version: 1,
        job: JobRef {
            job: JobId::from("job-test"),
            attempt: 1,
        },
        claim: ClaimId::from("claim-test"),
        stage: StageId::from("stage-test"),
        persona: Persona::Builder,
        kind,
        agent_model: if is_gate {
            AgentModel::local_gate()
        } else {
            AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            }
        },
        shell: if cfg!(windows) {
            Shell::PowerShell
        } else {
            Shell::Bash
        },
        shell_program: if cfg!(windows) {
            find_executable("pwsh")
                .unwrap_or_else(|| PathBuf::from("pwsh"))
                .to_string_lossy()
                .into_owned()
        } else {
            "bash".into()
        },
        stage_contract_digest: Digest::of(&"stage-contract"),
        input_manifest_digest: Digest::of(&"input-manifest"),
        skill_list_digest: Digest::of(&Vec::<SkillFileFacts>::new()),
        materialized_skills: Vec::new(),
        skill_mount: runtime
            .root
            .path()
            .join("skill-mounts/job-test")
            .to_string_lossy()
            .into_owned(),
        runtime_instance_id: "test-instance".into(),
        nonce: "test-nonce".into(),
        isolation: if uid_gid.is_some() {
            JobIsolation::UidSeparated
        } else {
            JobIsolation::SameUidOptIn
        },
        worktree_path: None,
        job_home: runtime
            .root
            .path()
            .join("job-homes/job-test")
            .to_string_lossy()
            .into_owned(),
        argv,
        env,
        uid_gid,
        timeout_secs: 10,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: BTreeMap::new(),
        checkout_baseline_digest: None,
        build_input: None,
    }
}

pub(super) fn gate_launch(runtime: &TestRuntime, command: &str) -> LaunchRecord {
    launch_record(
        runtime,
        LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(Digest::of(&"test-gate")),
            command: command.to_owned(),
            required_environment: String::new(),
            runner: None,
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    )
}

pub(super) fn write_launch(runtime_dir: &Path, launch: &LaunchRecord) -> io::Result<PathBuf> {
    fs::create_dir_all(runtime_dir)?;
    let path = runtime_dir.join("launch.json");
    thala_daemon::envelope_io::write_json_atomic(&path, launch)?;
    Ok(path)
}

#[cfg(unix)]
fn configure_root_mode(
    root: &Path,
    home: &Path,
    state: &Path,
    runtime: &Path,
    worktrees: &Path,
    isolation: &Path,
    job_homes: &Path,
    skill_mounts: &Path,
    skills: &Path,
    skill_cache: &Path,
    repo: &Path,
    fake_bin: &Path,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if !thala_daemon::platform::unix::is_root() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "root-mode TestRuntime requires root",
        ));
    }
    let owners_and_modes = [
        (root, 0, 0, 0o711),
        (home, 0, 0, 0o755),
        (state, TEST_CORE_UID, TEST_CORE_GID, 0o700),
        (runtime, 0, TEST_CORE_GID, 0o750),
        (worktrees, 0, 0, 0o711),
        (isolation, 0, TEST_CORE_GID, 0o750),
        (job_homes, 0, 0, 0o711),
        (skill_mounts, 0, 0, 0o711),
        (skills, TEST_CORE_UID, TEST_CORE_GID, 0o750),
        (skill_cache, TEST_CORE_UID, TEST_CORE_GID, 0o700),
        (repo, TEST_CORE_UID, TEST_CORE_GID, 0o755),
        (fake_bin, TEST_CORE_UID, TEST_JOB_GID, 0o750),
    ];
    for (path, uid, gid, mode) in owners_and_modes {
        thala_daemon::platform::unix::set_owner(path, uid, gid)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }

    let git_dir = repo.join(".git");
    set_tree_owner_mode(&git_dir, TEST_CORE_UID, TEST_CORE_GID, 0o750, 0o640)?;
    fs::set_permissions(&git_dir, fs::Permissions::from_mode(0o711))?;
    let objects = git_dir.join("objects");
    set_tree_owner_mode(&objects, TEST_CORE_UID, TEST_JOB_GID, 0o2770, 0o660)?;
    for protected in ["config", "packed-refs"] {
        let path = git_dir.join(protected);
        if path.exists() {
            thala_daemon::platform::unix::set_owner(&path, TEST_CORE_UID, TEST_CORE_GID)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
        }
    }
    for protected in ["hooks", "info", "refs", "logs", "worktrees"] {
        let path = git_dir.join(protected);
        if path.exists() {
            set_tree_owner_mode(&path, TEST_CORE_UID, TEST_CORE_GID, 0o750, 0o640)?;
        }
    }

    for path in [
        job_homes.join("job-test"),
        worktrees.join("job-test"),
        skill_mounts.join("job-test"),
    ] {
        fs::create_dir_all(&path)?;
        thala_daemon::platform::unix::set_owner(&path, TEST_JOB_UID, TEST_JOB_GID)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_tree_owner_mode(
    path: &Path,
    uid: u32,
    gid: u32,
    directory_mode: u32,
    file_mode: u32,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    thala_daemon::platform::unix::set_owner(path, uid, gid)?;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(if metadata.is_dir() {
            directory_mode
        } else {
            file_mode
        }),
    )?;
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            set_tree_owner_mode(&entry?.path(), uid, gid, directory_mode, file_mode)?;
        }
    }
    Ok(())
}

pub(super) struct RepoFixture {
    pub root: PathBuf,
}

impl RepoFixture {
    pub(super) fn initialize(
        root: &Path,
        home: &Path,
        global_config: &Path,
        xdg_config: &Path,
    ) -> io::Result<Self> {
        let fixture = Self {
            root: root.to_path_buf(),
        };
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["init", "--quiet", "--initial-branch=main"],
        )?;
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["config", "user.name", "Test Fixture"],
        )?;
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["config", "user.email", "fixture@example.invalid"],
        )?;
        fs::write(root.join("README.md"), "temporary repository fixture\n")?;
        fixture.git(home, global_config, xdg_config, &["add", "README.md"])?;
        fixture.git(
            home,
            global_config,
            xdg_config,
            &["commit", "--quiet", "-m", "fixture"],
        )?;
        Ok(fixture)
    }

    pub(super) fn git(
        &self,
        home: &Path,
        global_config: &Path,
        xdg_config: &Path,
        args: &[&str],
    ) -> io::Result<()> {
        let git = find_executable("git")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "git not found"))?;
        let status = Command::new(git)
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env(
                "PATH",
                if cfg!(windows) {
                    std::env::var("PATH").unwrap_or_else(|_| r"C:\Windows\System32".into())
                } else {
                    "/usr/bin:/bin".into()
                },
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", global_config)
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", xdg_config)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "git {args:?} failed with {status}"
            )))
        }
    }
}

pub(super) struct Supervisor {
    child: Option<Child>,
}

impl Supervisor {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        Ok(Self {
            child: Some(command.spawn()?),
        })
    }

    pub fn restart(&mut self, command: &mut Command) -> io::Result<()> {
        self.stop()?;
        self.child = Some(command.spawn()?);
        Ok(())
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if let Some(mut child) = self.child.take() {
            match child.try_wait()? {
                Some(_) => {}
                None => {
                    child.kill()?;
                    child.wait()?;
                }
            }
        }
        Ok(())
    }

    pub fn wait_for_ready(&self, path: &Path, timeout: Duration) -> bool {
        poll_until(timeout, || path.exists())
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(unix)]
pub fn access_as_uid(path: &Path, access: &str, uid: u32, gid: u32) -> bool {
    use std::os::unix::process::CommandExt;
    Command::new("/usr/bin/test")
        .arg(access)
        .arg(path)
        .uid(uid)
        .gid(gid)
        .status()
        .is_ok_and(|status| status.success())
}

pub fn poll_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    condition()
}

pub fn wait_for_child(mut child: Child, timeout: Duration) -> io::Result<std::process::ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            child.kill()?;
            return child.wait();
        }
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn spawn_fake_harness(
    runtime: &TestRuntime,
    args: &[&str],
    scenario: &Path,
) -> io::Result<Command> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-fake-harness"));
    command.args(args);
    command.env_clear();
    command.envs(runtime.fake_harness_env("codex", scenario)?);
    Ok(command)
}
