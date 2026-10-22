use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
#[cfg(windows)]
use std::sync::Mutex;

use super::TestRuntime;
use serde_json::Value;
use thala_daemon::config::DaemonConfig;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId};
use thala_domain::projection::SubmitRecord;
use thala_testkit::builders::ClaimFactsBuilder;

/// Start the real wrapper test entry point and use the production platform process-tree checks.
pub struct ProcessTree {
    #[cfg(windows)]
    job_handles: Mutex<Vec<std::os::windows::io::OwnedHandle>>,
}

impl ProcessTree {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            job_handles: Mutex::new(Vec::new()),
        }
    }
}

impl thala_daemon::platform::ProcessTreePort for ProcessTree {
    fn spawn_wrapper(
        &self,
        launch_path: &str,
        config_path: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Result<Child, thala_daemon::platform::LaunchError> {
        let config = thala_daemon::config::load_config(config_path)
            .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        let job = {
            let name = thala_daemon::platform::windows::job_object_name(launch);
            let handle = thala_daemon::platform::windows_job::create_named_job_object(&name)
                .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
            thala_daemon::platform::windows_job::make_job_object_handle_inheritable(&handle)
                .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
            handle
        };
        let mut command = super::wrapper_child_command(
            Path::new(launch_path),
            launch,
            &config,
            Path::new(config_path),
        )
        .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
        let child = command
            .spawn()
            .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
        #[cfg(windows)]
        {
            thala_daemon::platform::windows_job::make_job_object_handle_noninheritable(&job)
                .map_err(|error| thala_daemon::platform::LaunchError::Spawn(error.to_string()))?;
            self.job_handles
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(job);
        }
        Ok(child)
    }

    fn probe(&self, runtime: &thala_domain::job::RuntimeRecord) -> thala_domain::job::ProcessFacts {
        #[cfg(unix)]
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let port = thala_daemon::platform::windows::process_tree_port(Default::default());
        thala_daemon::platform::ProcessTreePort::probe(&port, runtime)
    }

    fn nonce_process_exists(
        &self,
        nonce: &str,
        launch: &thala_domain::job::LaunchRecord,
    ) -> Option<bool> {
        #[cfg(unix)]
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let port = thala_daemon::platform::windows::process_tree_port(Default::default());
        thala_daemon::platform::ProcessTreePort::nonce_process_exists(&port, nonce, launch)
    }

    fn kill_tree(
        &self,
        runtime: &thala_domain::job::RuntimeRecord,
        grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        #[cfg(unix)]
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let port = thala_daemon::platform::windows::process_tree_port(Default::default());
        thala_daemon::platform::ProcessTreePort::kill_tree(&port, runtime, grace_secs)
    }

    fn kill_by_nonce(
        &self,
        launch: &thala_domain::job::LaunchRecord,
        grace_secs: u64,
    ) -> Result<(), thala_daemon::platform::LaunchError> {
        #[cfg(unix)]
        let port = thala_daemon::platform::unix::process_tree_port(Default::default());
        #[cfg(windows)]
        let port = thala_daemon::platform::windows::process_tree_port(Default::default());
        thala_daemon::platform::ProcessTreePort::kill_by_nonce(&port, launch, grace_secs)
    }
}

pub fn config(runtime: &TestRuntime) -> io::Result<DaemonConfig> {
    super::daemon_config(runtime)
}

pub fn configure_fake_discovery(
    runtime: &TestRuntime,
    config: &mut DaemonConfig,
    scenario: &Value,
) -> io::Result<PathBuf> {
    let scenario_path = runtime.write_scenario(scenario)?;
    for harness in ["codex", "claude", "agy"] {
        // Replaces any case-variant spelling on Windows (see `add_fake_harness_environment`): a
        // leftover `SYSTEMROOT` beside `SystemRoot` makes discovery drop both keys.
        super::launch::add_fake_harness_environment(
            config,
            runtime.fake_harness_env(harness, &scenario_path)?,
        );
    }
    Ok(scenario_path)
}

pub fn write_config(runtime: &TestRuntime, config: &DaemonConfig) -> io::Result<PathBuf> {
    let path = runtime.root.path().join("thala-cli-test-config.json");
    fs::write(&path, serde_json::to_vec(config)?)?;
    Ok(path)
}

pub fn write_submit(
    runtime: &TestRuntime,
    claim: &str,
    acceptance_criteria: bool,
) -> io::Result<PathBuf> {
    let facts = ClaimFactsBuilder::new("cli-submit-template").build();
    let mut spec = facts.spec;
    if !acceptance_criteria {
        spec.acceptance_criteria.clear();
    }
    let record = SubmitRecord {
        claim: ClaimId::from(claim),
        issue: None,
        repo: facts.claim.repo.as_ref().to_owned(),
        target_branch: facts.claim.target_branch.as_ref().to_owned(),
        spec,
        authorization: facts.authorization,
        budget: Budget::new(
            BudgetId::from(format!("budget-{claim}")),
            BudgetScope::Claim,
            BudgetOwner::Claim(ClaimId::from(claim)),
            Units(100),
        )
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?,
        workflow: facts.workflow.kind,
    };
    let path = runtime.root.path().join("submit.json");
    fs::write(path, serde_json::to_vec(&record)?)?;
    Ok(runtime.root.path().join("submit.json"))
}

pub fn run(runtime: &TestRuntime, config: &DaemonConfig, args: &[&str]) -> io::Result<Output> {
    super::initialize_test_store(config)?;
    let config_path = write_config(runtime, config)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
    command
        .arg("--config")
        .arg(config_path)
        .args(args)
        .env_clear()
        .envs(&config.inherited_env)
        .env("HOME", &config.paths.credential_source_home)
        .env("USERPROFILE", &config.paths.credential_source_home)
        .current_dir(runtime.root.path());
    // The explicit PATH above is the minimal system PATH, which has no Git directory on Windows. The
    // CLI's live doctor counts run `git`, so the child needs the test process's Git directory too.
    super::add_git_to_command_path(&mut command);
    command.output()
}

pub fn state_db(config: &DaemonConfig) -> &Path {
    Path::new(&config.paths.state_db)
}
