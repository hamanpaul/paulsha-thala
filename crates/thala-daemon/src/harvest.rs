use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;

use rusqlite::OptionalExtension;
use thala_domain::agent::{gate_verdict_from_exit, DiscoverySignalKind, HarnessKind, LoginState};
use thala_domain::authorization::AgentModel;
use thala_domain::budget::{
    LedgerEntry, LedgerKind, SettlementKey, Units, UsageRecord, UsageSourceKind,
};
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
};
use thala_domain::candidate::{SubjectSurfaces, Surface};
use thala_domain::decision::DecisionOrigin;
use thala_domain::decision::{Decision, DecisionKind};
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    parse_quality_block, Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding,
    Provenance, ReviewQualityRecord,
};
use thala_domain::ids::{BuildId, DecisionId, EvidenceId, LedgerEntryId, Seq};
use thala_domain::job::{
    CancelIntent, CancelReason, FailureClass, Job, JobOutcome, JobResult, JobResultBinding,
    JobStateKind, RediscoverFacts, RediscoverOutcome, RuntimeRecord, TerminalRecord,
};
use thala_domain::plan::{AcceptanceProducer, Plan, StageOutput};
use thala_domain::resource::{
    merge_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
    SubscriptionAvailability,
};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_domain::spec::VerificationKind;
use thala_domain::workflow::{KindParams, SelectionContract, WorkflowKind};
use thala_store::connection::Connection;
use thala_store::write::{evidence_representable, HarvestRecord};

use crate::config::DaemonConfig;
use crate::envelope_io::{read_json, read_limited_nofollow};
use crate::launch::claim_repo_config;
use crate::platform::ProcessTreePort;

const TERMINAL_LIMIT: usize = 16 * 1024 * 1024;
const STDOUT_LIMIT: usize = 16 * 1024 * 1024;

fn core_reads_worktree(
    connection: &Connection,
    deployment: crate::config::DeploymentKind,
    job: &thala_domain::job::JobRef,
) -> io::Result<bool> {
    if deployment == crate::config::DeploymentKind::Container {
        return Ok(false);
    }
    Ok(crate::uid_lease::active_lease_identity(connection, job)?.is_none())
}

/// 讓離線整合測試在真實 wrapper 結束後只執行同一輪 Core 收取。
#[cfg(feature = "test-support")]
pub fn harvest_ready_jobs_for_test(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    git: Option<&thala_git::cli::GitCli>,
    process_tree: &dyn ProcessTreePort,
    now: u64,
) -> io::Result<()> {
    harvest_ready_jobs(
        connection,
        config,
        runtime_instance_id,
        git,
        process_tree,
        now,
    )
}

pub(crate) fn harvest_ready_jobs<'a>(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    git: impl Into<Option<&'a thala_git::cli::GitCli>>,
    process_tree: &dyn ProcessTreePort,
    now: u64,
) -> io::Result<()> {
    let single_git = git.into();
    let jobs =
        thala_store::facts::load_uncollected_launched_jobs(connection).map_err(store_error)?;
    let mut pending_throttle = false;
    for job in jobs {
        // A stop request ends the harvest at a job boundary; uncollected jobs wait for the next Core.
        if crate::core_loop::stop_requested(&config.paths.state_dir) {
            break;
        }
        let result = claim_repo_config(connection, config, &job.claim).and_then(|scoped| {
            // 清單模式不可沿用其他 repo 的 Git，否則會向錯誤的 checkout 驗證並寫入 candidate。
            let repo_git;
            let git = if config.repos.is_empty() {
                single_git.ok_or_else(|| invalid_data("單一 repo 缺少 Git 操作介面"))?
            } else {
                repo_git = thala_git::cli::GitCli::open(&scoped.repo_dir).map_err(|error| {
                    io::Error::other(format!("repo={} 無法開啟 Git：{error}", scoped.repo_id))
                })?;
                &repo_git
            };
            harvest_job_with_throttle_fence(
                connection,
                &scoped,
                runtime_instance_id,
                git,
                process_tree,
                &job,
                now,
                &mut pending_throttle,
            )
        });
        if let Err(error) = result {
            // A damaged job must not starve later terminals or Core cleanup.
            // Throttle persistence failures keep their own durable Drain gate.
            eprintln!(
                "Core could not harvest job {}@{}: {error}",
                job.r#ref.job, job.r#ref.attempt
            );
        }
    }
    throttle::retry_pending_throttle_fence(connection, config, now)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlannerPlanErrorCode {
    PayloadMissing,
    PayloadNotObject,
    PlanParseFailed,
    PlanClaimMismatch,
}

#[derive(Debug)]
pub(crate) struct PlannerPlanError {
    pub(crate) job: thala_domain::job::JobRef,
    pub(crate) code: PlannerPlanErrorCode,
}

impl std::fmt::Display for PlannerPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self.code {
            PlannerPlanErrorCode::PayloadMissing => "payload_missing",
            PlannerPlanErrorCode::PayloadNotObject => "payload_not_object",
            PlannerPlanErrorCode::PlanParseFailed => "plan_parse_failed",
            PlannerPlanErrorCode::PlanClaimMismatch => "plan_claim_mismatch",
        };
        write!(
            f,
            "planner job {}@{}: {reason}",
            self.job.job, self.job.attempt
        )
    }
}

impl std::error::Error for PlannerPlanError {}

impl From<PlannerPlanError> for io::Error {
    fn from(error: PlannerPlanError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlannerAdoptionCause {
    Parse,
    Validation,
    Adoption,
}

#[derive(Debug)]
pub(crate) struct PlannerAdoptionFailure {
    pub(crate) job: Option<thala_domain::job::JobRef>,
    pub(crate) cause: PlannerAdoptionCause,
    pub(crate) detail: io::Error,
}

impl std::fmt::Display for PlannerAdoptionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.detail.fmt(f)
    }
}

impl std::error::Error for PlannerAdoptionFailure {}

impl From<PlannerAdoptionFailure> for io::Error {
    fn from(error: PlannerAdoptionFailure) -> Self {
        error.detail
    }
}

impl From<PlannerPlanError> for PlannerAdoptionFailure {
    fn from(error: PlannerPlanError) -> Self {
        let cause = match error.code {
            PlannerPlanErrorCode::PayloadMissing
            | PlannerPlanErrorCode::PayloadNotObject
            | PlannerPlanErrorCode::PlanParseFailed => PlannerAdoptionCause::Parse,
            PlannerPlanErrorCode::PlanClaimMismatch => PlannerAdoptionCause::Validation,
        };
        Self {
            job: Some(error.job.clone()),
            cause,
            detail: error.into(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum PlannerResumeError {
    Facts(io::Error),
    Adoption(PlannerAdoptionFailure),
}

impl std::fmt::Display for PlannerResumeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Facts(error) => error.fmt(f),
            Self::Adoption(error) => error.fmt(f),
        }
    }
}

impl From<PlannerPlanError> for PlannerResumeError {
    fn from(error: PlannerPlanError) -> Self {
        Self::Adoption(error.into())
    }
}

/// Replay planner adoption after a harvest committed but a later plan write was interrupted.
pub(crate) fn resume_planner_adoptions(
    connection: &Connection,
    git: &thala_git::cli::GitCli,
    claim: &thala_domain::ids::ClaimId,
) -> Result<bool, PlannerResumeError> {
    let facts = thala_store::facts::load_claim_facts(connection, claim)
        .map_err(|error| PlannerResumeError::Facts(store_error(error)))?;
    let mut changed = false;
    for job in &facts.jobs {
        if job.persona != thala_domain::persona::Persona::Planner
            || !matches!(
                job.state,
                thala_domain::job::JobState::Terminal { collected: true }
            )
        {
            continue;
        }
        let Some(result) = facts
            .pending_results
            .iter()
            .find(|result| result.binding.job == job.r#ref)
        else {
            continue;
        };
        let Some(plan) = planner_plan_output(&facts.claim.id, job, result)? else {
            continue;
        };
        // A pending review is a normal state. Only real content conflicts fail.
        changed |= adopt_planner_plan(connection, &facts, plan, git).map_err(|error| {
            PlannerResumeError::Adoption(PlannerAdoptionFailure {
                job: Some(job.r#ref.clone()),
                cause: PlannerAdoptionCause::Adoption,
                detail: store_error(error),
            })
        })?;
    }
    Ok(changed)
}

#[cfg(all(test, unix))]
fn harvest_job(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    git: &thala_git::cli::GitCli,
    process_tree: &dyn ProcessTreePort,
    job: &Job,
    now: u64,
) -> io::Result<()> {
    harvest_job_with_throttle_fence(
        connection,
        config,
        runtime_instance_id,
        git,
        process_tree,
        job,
        now,
        &mut false,
    )
}

#[allow(clippy::too_many_arguments)]
fn harvest_job_with_throttle_fence(
    connection: &Connection,
    config: &DaemonConfig,
    runtime_instance_id: &str,
    git: &thala_git::cli::GitCli,
    process_tree: &dyn ProcessTreePort,
    job: &Job,
    now: u64,
    pending_throttle: &mut bool,
) -> io::Result<()> {
    let runtime_dir = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    let launch_path = runtime_dir.join("launch.json");
    let runtime_path = runtime_dir.join("runtime.json");
    let launch: thala_domain::job::LaunchRecord = match read_json(&launch_path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let runtime: RuntimeRecord = match read_json(&runtime_path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if launch.job != job.r#ref || runtime.job != job.r#ref {
        return Err(invalid_data("launch/runtime identity does not match job"));
    }
    let terminal_path = runtime_dir.join("terminal.json");
    let (mut terminal, terminal_malformed) = match fs::symlink_metadata(&terminal_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => (None, false),
        Err(error) => return Err(error),
        Ok(_) => match read_limited_nofollow(&terminal_path, TERMINAL_LIMIT).and_then(|bytes| {
            serde_json::from_slice::<TerminalRecord>(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        }) {
            Ok(value) => (Some(value), false),
            Err(_) => (None, true),
        },
    };
    let facts = thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
        connection,
        &job.claim,
        runtime_instance_id,
        now,
        config.weekly_quota_ttl_secs,
    )
    .map_err(store_error)?;
    let exits =
        thala_store::facts::load_process_tree_exits(connection, &job.claim).map_err(store_error)?;
    let inspect = crate::rediscover::inspect_runtime(process_tree, &runtime);
    let rediscover = thala_domain::job::rediscover_decision(&RediscoverFacts {
        job: job.r#ref.clone(),
        sqlite_state: Some(JobStateKind::Launched),
        runtime_dir_present: true,
        launch_present: true,
        runtime: Some(runtime.clone()),
        sqlite_envelope: job.last_runtime_envelope.clone(),
        terminal_present: terminal.is_some() || terminal_malformed,
        terminal_parseable: terminal.is_some(),
        inspect: Some(inspect),
        nonce_process_found: None,
        current_runtime_instance_id: runtime_instance_id.to_owned(),
        cancel_requested: false,
    });
    let confirmed_exit = exits.contains_key(&job.r#ref)
        || matches!(
            thala_domain::job::liveness(&runtime.envelope, runtime_instance_id),
            thala_domain::job::Liveness::Impossible(_)
        )
        || matches!(rediscover, RediscoverOutcome::Harvestable);
    // A terminal record is not proof that its process tree exited. Collect only after the
    // rediscovery state machine or durable daemon evidence confirms the wrapper is gone.
    if !confirmed_exit {
        return Ok(());
    }
    if !crate::uid_lease::collection_allowed(connection, config, &job.r#ref)? {
        return Ok(());
    }
    // §13.4 agent 結束後檢查點（WP8-4）：程序樹已確認結束，且早於任何讀取 worktree 的 harvest 步驟。
    // 寫入失敗只記 stderr：缺列由 BeforeHarvest 判定 fail-closed（§6.6 第 6 點）。
    // 容器或持有租約時，摘要由 root daemon 寫入。
    let core_reads_worktree = core_reads_worktree(connection, config.deployment, &job.r#ref)?;
    if let Some(worktree) = launch
        .worktree_path
        .as_deref()
        .filter(|_| core_reads_worktree)
    {
        if let Err(error) = crate::worktree_digest::record_checkpoint(
            connection,
            &job.r#ref,
            thala_domain::intervention::JobCheckpointKind::AgentExited,
            Path::new(worktree),
            Path::new(&config.paths.state_dir),
            now,
        ) {
            eprintln!(
                "[thala] agent-exited worktree digest failed for {}@{}: {error}",
                job.r#ref.job, job.r#ref.attempt
            );
        }
    }
    if terminal_malformed {
        terminal = None;
    }
    let unregistered_worktrees_error =
        merge_unregistered_worktrees(terminal.as_mut(), &runtime_dir).err();
    if let Some(terminal) = terminal.as_mut() {
        comparable_workspace_worktrees(terminal);
    }
    // gate runner 讀不到 baseline 時可能尚未寫出 terminal。Core 仍須自己核對，
    // 不採信 wrapper 單方面聲稱的 BuildId，重派時會建立新的 worktree 與 baseline。
    let baseline_failed = invalidate_unverified_baseline(terminal.as_mut(), &launch, &runtime_dir);

    let cancel = load_cancel_intent(connection, &job.r#ref)?;
    let (aliases, skill_usage_declared) = harness_contract(config, &launch);
    // `workspace_violation` compares the terminal's worktrees with the launch's and the store's
    // paths as exact strings, so all three sides are put in one display form first.
    let mut comparable_launch = launch.clone();
    comparable_launch.worktrees_before = launch
        .worktrees_before
        .iter()
        .map(|path| comparable_worktree_path(path))
        .collect();
    // The wrapper observes all claims in this repo. R30/R31: a registration live
    // at exit observation stays authoritative even if Thala has since requested
    // deletion but not yet removed the path. Earlier deletions still need the
    // existing absence check; pre-launch deletions cannot authorize a recreated path.
    let mut cached_git_worktrees: Option<io::Result<BTreeSet<String>>> = None;
    let mut git_worktrees_error = None;
    let registered_worktrees = match registered_worktrees_for_job(connection, &job.r#ref, |path| {
        let comp = comparable_worktree_path(path);
        if fs::symlink_metadata(Path::new(path)).is_ok()
            || fs::symlink_metadata(Path::new(&comp)).is_ok()
        {
            return Ok(true);
        }
        if cached_git_worktrees.is_none() {
            cached_git_worktrees = Some(
                git.worktree_list()
                    .map(|records| {
                        records
                            .into_iter()
                            .map(|r| comparable_worktree_path(&r.path))
                            .collect()
                    })
                    .map_err(git_io),
            );
        }
        match cached_git_worktrees.as_ref().unwrap() {
            Ok(git_worktrees) => Ok(git_worktrees.contains(&comp)),
            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
        }
    }) {
        Ok(paths) => paths,
        Err(error) => {
            git_worktrees_error = Some(error);
            BTreeSet::new()
        }
    };
    let mut result = if terminal_malformed {
        invalid_output_result(&launch, &runtime)
    } else {
        thala_domain::agent::job_result_from_terminal(
            &comparable_launch,
            &runtime,
            terminal.as_ref(),
            cancel.as_ref(),
            &job.input.required_skill_digests,
            skill_usage_declared,
            aliases,
            &registered_worktrees,
            Seq(0),
        )
    };
    // 可讀的 baseline 也不能代替失敗的 worktree 量測。確實量到不同的 tree 或
    // tracked 檔案變更時，仍依原來的契約違規規則處理。
    let location_failed = terminal
        .as_ref()
        .and_then(|t| t.build_location.as_ref())
        .is_some_and(|location| {
            !location.measured_with_isolated_git
                || !location.cwd_in_worktree
                || !location.worktree_fresh_at_launch
        });
    if job.input.expected_build.is_some()
        && result.binding.actual_build.is_none()
        && (baseline_failed || location_failed)
        && matches!(
            result.outcome,
            JobOutcome::Completed { .. } | JobOutcome::Failed(FailureClass::ProcessCrash)
        )
    {
        result.outcome = JobOutcome::Failed(FailureClass::ExecutorConfig);
    }
    if matches!(
        result.outcome,
        JobOutcome::Failed(FailureClass::BranchMutation)
    ) {
        if let Some(check) = terminal
            .as_ref()
            .and_then(|terminal| terminal.workspace_check.as_ref())
        {
            let unregistered: Vec<_> = check
                .worktrees_after
                .iter()
                .filter(|path| {
                    !comparable_launch.worktrees_before.contains(*path)
                        && !registered_worktrees.contains(*path)
                })
                .collect();
            eprintln!(
                "Core diagnostic: branch_mutation {}@{}: HEAD branch={:?}, expected branch={:?}, HEAD commit={:?}, launch commit={:?}, descends={}, unregistered worktrees={unregistered:?}",
                job.r#ref.job, job.r#ref.attempt, check.head_branch, check.registered_branch,
                check.head_commit, launch.launch_commit, check.head_descends_from_launch,
            );
        }
    }
    if let Some(error) = unregistered_worktrees_error.or(git_worktrees_error) {
        eprintln!(
            "Core diagnostic: unregistered worktree observation unavailable for {}@{}: {error}",
            job.r#ref.job, job.r#ref.attempt
        );
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
    }

    let experience_usage = crate::experience::take_usage(&mut result.outcome);

    // M5 R39: the frozen domain conversion intentionally erases gate payloads.
    // Retain only the wrapper's diagnostic scope after terminal validation; it
    // never participates in acceptance, build binding, or exit-based verdicts.
    if matches!(
        launch.kind,
        thala_domain::job::LaunchKind::Gate {
            runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
            ..
        }
    ) {
        if let JobOutcome::Completed { payload } = &mut result.outcome {
            if let Some(scope) = terminal
                .as_ref()
                .and_then(|terminal| terminal.payload.as_ref())
                .and_then(|payload| payload.get("gate_scope"))
                .filter(|scope| scope.is_object())
            {
                *payload = serde_json::json!({"gate_scope": scope});
            }
        }
    }

    let mut planner_diagnostic = None;
    // 啟動時保存的骨架與該 job 實際收到的相同；收取後的 facts 已包含輸出，不能重新產生。
    if job.persona == thala_domain::persona::Persona::Planner
        && matches!(
            thala_domain::agent::harvest_acceptance(job, &result),
            thala_domain::job::ResultAcceptance::Applied
        )
    {
        if let JobOutcome::Completed { payload } = &mut result.outcome {
            let skeleton = read_planner_skeleton(&runtime_dir)?;
            let path = if complete_planner_owned_fields(payload, &skeleton).is_err() {
                Some(String::new())
            } else {
                planner_invalid_path(payload)
            };
            if let Some(path) = path {
                planner_diagnostic = Some(path);
                result.outcome = JobOutcome::Failed(thala_domain::job::FailureClass::OutputInvalid);
            }
        }
    }
    invalidate_selection_output(&facts, job, &launch, &mut result);
    invalidate_unauthorized_closing_operations(&facts, job, &mut result);
    let mut evidence = build_evidence(&facts, job, &launch, &result);
    fill_gate_findings(
        evidence.as_mut(),
        &launch,
        &runtime_dir,
        &config.inherited_env,
    );
    // 同 UID 的 job 可以改寫 gate 結果，預設不採信 ship_required；受管的同 UID 直接部署由 owner 接受此差異。
    if runtime.isolation == thala_domain::job::JobIsolation::SameUidOptIn
        && !config.is_managed_same_uid(runtime.isolation)
        && matches!(
            &launch.kind,
            thala_domain::job::LaunchKind::Gate { gate, .. }
                if facts.gates.iter().any(|definition| {
                    definition.identity() == *gate && definition.ship_required
                })
        )
    {
        if let Some(evidence) = evidence.as_mut() {
            let diagnostic = thala_domain::next_step::Diagnostic::NonApplicableEvidence {
                evidence: evidence.id.clone(),
                reason: thala_domain::evidence::NotApplicableReason::NotAccepted,
            };
            eprintln!("Core diagnostic: {diagnostic:?}");
            evidence.accepted = false;
        }
    }
    (result, evidence) = prepare_harvest_evidence(result, evidence);
    // M5 first-review quality（§10.4 第 2～3 點）：每份 reviewer evidence 配一列 review_quality，
    // 與 evidence 同一 harvest 交易寫入（HarvestRecord.quality）。quality 解析永不失敗（parse_quality_block
    // 一律回 Missing），不影響 verdict；重放（AlreadyCollected）時 store 不寫列，避免 F-RQ5 多出列。
    #[allow(unused_mut)]
    let mut quality_record = evidence.as_ref().and_then(|evidence| {
        build_reviewer_quality_record(
            &facts.jobs,
            job,
            &launch,
            &result,
            evidence,
            &config.quality_prompt_revision,
        )
    });
    // D-27：builder 的 harvest 會匯入 attempt 物件（寫共用 store）並可能更新 builder ref，都是 git 效果；
    // 閘門關閉時本輪不收取此 job，稍後重試（與 processes_cleared 為 false 的提前返回相同）。
    if job.persona == thala_domain::persona::Persona::Builder
        && !crate::gates::git_effects_open(connection)?
    {
        return Ok(());
    }
    // §13.4 harvest 讀 worktree 前一刻（WP8-4）：BeforeHarvest 摘要與 WorktreeChanged 判定。
    // store 寫入失敗（含自動介入列）回傳 Err，harvest 下一輪重試，不在未判定時放行讀取。
    // 容器或持有租約時只讀 root daemon 寫入的 AgentExited／BeforeHarvest 兩列；BeforeHarvest 尚未寫入時
    // 本輪提前返回稍後重試（比照 processes_cleared 為 false）。
    if launch.worktree_path.is_some() {
        let verdicts = if core_reads_worktree {
            let worktree = launch.worktree_path.as_deref().unwrap_or_default();
            crate::worktree_digest::before_harvest(
                connection,
                &job.r#ref,
                &job.claim,
                Path::new(worktree),
                Path::new(&config.paths.state_dir),
                now,
            )?
        } else {
            match m5_worktree_harvest::stored_verdicts(connection, &job.r#ref, &job.claim, now)? {
                Some(verdicts) => verdicts,
                None => return Ok(()),
            }
        };
        for verdict in &verdicts {
            eprintln!(
                "[thala] worktree verdict for {}@{}: {verdict:?}",
                job.r#ref.job, job.r#ref.attempt
            );
        }
        if verdicts.iter().any(|verdict| {
            matches!(
                verdict,
                thala_domain::intervention::WitnessVerdict::WorktreeChanged { .. }
            )
        }) {
            // I-WSD：以既有 Sandbox recovery 持久化 suspect、阻擋 claim；在 candidate
            // 匯入或 builder ref 更新前拒絕成果，並撤去先前組好的 reviewer/gate evidence。
            result.outcome = JobOutcome::Failed(FailureClass::Sandbox);
            evidence = None;
            quality_record = None;
        }
    }
    // §13.4 agent 結束後檢查點（WP8）：程序樹結束、candidate 匯入前，只讀 store 的
    // BeforeAgent／AgentExited 兩列判定（列由 root daemon 寫入；Core 不執行探針）。非 Clean 標記失敗、清除成果。
    // job suspect、claim 整張受阻與全域停派由 root daemon 在程序樹結束點依同一判定寫入的 `agent_exited` 隔離事故
    // 承擔（review6 #1；容器收取以清除標記為前提，而清除標記只在事故落地後寫入），IsolationLeak doctor 由 store
    // 重建（§9.1 第 6 點、F-ISO5、F-ISO10）。判定必須先於 builder_candidate_at_harvest：失敗結果不會被接受，
    // 故不匯入物件、不移動 builder ref。
    #[allow(unused_mut)]
    let mut isolation_blocked = false;
    #[cfg(unix)]
    if config.deployment == crate::config::DeploymentKind::Container {
        let verdict =
            crate::harvest::m5_probe_harvest::run_agent_exited_isolation(connection, &job.r#ref);
        if !matches!(verdict, thala_domain::trial::IsolationVerdict::Clean) {
            result.outcome =
                thala_domain::job::JobOutcome::Failed(thala_domain::job::FailureClass::Sandbox);
            isolation_blocked = true;
            evidence = None;
            quality_record = None;
        }
    }
    #[allow(unused_mut)]
    let (mut candidate, mut candidate_touched_paths) = builder_candidate_at_harvest(
        connection,
        git,
        &config.paths,
        config.object_import_timeout_secs,
        &facts,
        job,
        &launch,
        terminal.as_ref(),
        &mut result,
    )?;
    #[allow(unused_mut)]
    let mut planner_plan = planner_plan_output(&facts.claim.id, job, &result);
    let (settle, release) = settlement_entries(connection, job)?;
    // Core must never traverse job HOME (0700, owned by a different UID).
    // Optional telemetry errors must not hold terminal collection or settlement hostage.
    let (stdout, stdout_error) =
        match compact_job_events(&runtime_dir.join("stdout.log"), runtime.launched_unix) {
            Ok(stdout) => (stdout, None),
            Err(error) => (Vec::new(), Some(error)),
        };
    let usage = usage_from_stdout(
        &job.agent_model.harness,
        &job.r#ref,
        &job.agent_model,
        &stdout,
    );
    let quota = quota_after_job(
        &facts,
        &launch,
        terminal.as_ref(),
        &result,
        now,
        &stdout,
        config.weekly_quota_ttl_secs,
        runtime.launched_unix,
    );
    #[allow(unused_mut)]
    let mut capability = matches!(launch.kind, thala_domain::job::LaunchKind::Harness)
        .then(|| {
            let current = facts.snapshots.get(&SnapshotKind::AgentCapability);
            capability_after_job_checked(
                current.map(|snapshot| &snapshot.body),
                &job.agent_model,
                &result.outcome,
                now,
                launch_source_verification(&launch) == LaunchSourceVerification::Real,
            )
        })
        .flatten();
    if isolation_blocked {
        candidate = None;
        candidate_touched_paths = None;
        evidence = None;
        quality_record = None;
        planner_plan = Ok(None);
        capability = None;
    }
    let outcome = result.outcome.clone();
    let terminal_markers = terminal
        .as_ref()
        .map(|record| record.failure_markers.clone())
        .unwrap_or_default();
    // Keep the launched, uncollected job as the durable retry record until all
    // throttle effects are committed. A crash after harvest cannot lose them.
    throttle::record_throttle_with_fence(
        connection,
        config,
        &launch,
        &outcome,
        &terminal_markers,
        terminal
            .as_ref()
            .and_then(|record| record.rate_limit_retry_after_secs),
        now,
        pending_throttle,
    )?;
    let record = HarvestRecord {
        job: job.r#ref.clone(),
        result,
        isolation: runtime.isolation,
        candidate,
        evidence,
        settle,
        release,
        quota,
        quality: quality_record,
    };
    // 在收取的交易之前寫入，當機後重新收取也不會漏記。同一筆只記第一次。
    crate::experience::record_usage(
        connection,
        &job.r#ref,
        job.input.memory_bundle.as_ref(),
        experience_usage,
    );
    thala_store::write::harvest_job_result_with_diagnostic(
        connection,
        &record,
        capability.as_ref(),
        candidate_touched_paths,
        (usage.as_ref(), planner_diagnostic.as_deref()),
        now,
        || crate::crash_point::crash_point(crate::crash_point::CrashPoint::CoreHarvestBeforeCommit),
    )
    .map_err(store_error)?;
    crate::crash_point::crash_point(crate::crash_point::CrashPoint::CoreHarvestAfterCommit);
    if let Some(path) = planner_diagnostic {
        eprintln!(
            "planner 輸出無效：job {} attempt {} path {}",
            job.r#ref.job,
            job.r#ref.attempt,
            if path.is_empty() {
                "無法定位"
            } else {
                &path
            }
        );
    }
    // Only the successful collector diagnoses an optional read failure. Retried transactions
    // cannot repeat it, and Core's existing log keeps diagnostics out of libtest's result lines.
    if let Some(error) = stdout_error {
        let _ = (|| -> io::Result<()> {
            use std::io::Write;
            let path = Path::new(&config.paths.state_dir).join("core.log");
            crate::retention::rotate_log_file(&path, config.log_file_max_bytes)?;
            let mut log = crate::envelope_io::append_log(path)?;
            writeln!(
                log,
                "job usage 觀測無法讀取：{}@{}: {error}",
                job.r#ref.job, job.r#ref.attempt
            )
        })();
    }
    crate::cred_grant::revoke(connection, config, &job.r#ref)?;
    if let Some(plan) = planner_plan? {
        // A committed harvest is replayed by resume_planner_adoptions. Propagate
        // adoption errors; Core must persist a blocked view before deriving again.
        let facts = thala_store::facts::load_claim_facts(connection, &facts.claim.id)
            .map_err(store_error)?;
        adopt_planner_plan(connection, &facts, plan, git).map_err(store_error)?;
    }
    Ok(())
}

/// Records that a builder job produced no accepted candidate (m2-adv-07; §10.2 condition (3);
/// m3-wp12b-r6-rulings (c)). The record is written before the harvest transaction. A Core that
/// dies after the job is collected therefore cannot lose it. The decision id derives from the job
/// and its commit, and an existing record is kept, so collecting again writes nothing.
fn record_candidate_not_retained(
    connection: &Connection,
    job: &Job,
    commit: &thala_domain::ids::CommitId,
) -> io::Result<()> {
    let reason = thala_domain::ids::NonEmptyString::new("builder 輸出未保留為 candidate")
        .map_err(|error| invalid_data(&error.to_string()))?;
    record_not_retained(connection, job, commit, reason)
}

fn record_not_retained(
    connection: &Connection,
    job: &Job,
    commit: &thala_domain::ids::CommitId,
    reason: thala_domain::ids::NonEmptyString,
) -> io::Result<()> {
    let id = DecisionId::from(format!(
        "core-not-retained-{}",
        &Digest::of(&(&job.claim, &job.r#ref, commit)).to_string()[..16]
    ));
    let recorded: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM decisions WHERE decision_id = ?1)",
            rusqlite::params![id.as_ref()],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    if recorded {
        return Ok(());
    }
    let next_seq: i64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .map_err(store_error)?;
    let decision = Decision {
        id,
        claim: Some(job.claim.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: commit.clone(),
            job: job.r#ref.clone(),
            reason,
        },
        seq: Seq(u64::try_from(next_seq).map_err(|_| invalid_data("facts sequence 超出範圍"))?),
    };
    thala_store::write::insert_decision(connection, &decision).map_err(store_error)
}

// 每個 JSON 值及結束符號單獨一行，讓 serde 的行號對應至該值或物件。
fn planner_invalid_path(value: &serde_json::Value) -> Option<String> {
    fn emit(
        value: &serde_json::Value,
        path: &str,
        lines: &mut Vec<String>,
        paths: &mut Vec<String>,
    ) {
        let mut push = |line: String, pointer: String| {
            lines.push(line);
            paths.push(pointer);
        };
        match value {
            serde_json::Value::Object(map) => {
                push("{".into(), path.into());
                for (index, (key, child)) in map.iter().enumerate() {
                    let pointer = format!("{}/{}", path, key.replace('~', "~0").replace('/', "~1"));
                    lines.push(format!(
                        "{}:",
                        serde_json::to_string(key).expect("JSON key")
                    ));
                    paths.push(pointer.clone());
                    emit(child, &pointer, lines, paths);
                    if index + 1 != map.len() {
                        lines.push(",".into());
                        paths.push(path.into());
                    }
                }
                lines.push("}".into());
                paths.push(path.into());
            }
            serde_json::Value::Array(items) => {
                push("[".into(), path.into());
                for (index, child) in items.iter().enumerate() {
                    let pointer = format!("{path}/{index}");
                    emit(child, &pointer, lines, paths);
                    if index + 1 != items.len() {
                        lines.push(",".into());
                        paths.push(path.into());
                    }
                }
                lines.push("]".into());
                paths.push(path.into());
            }
            _ => push(
                serde_json::to_string(value).expect("JSON value"),
                path.into(),
            ),
        }
    }
    let mut lines = Vec::new();
    let mut paths = Vec::new();
    emit(value, "", &mut lines, &mut paths);
    let error = serde_json::from_str::<Plan>(&lines.join("\n")).err()?;
    let mut path = paths
        .get(error.line().saturating_sub(1))
        .cloned()
        .unwrap_or_default();
    let message = error.to_string();
    if let Some(field) = message
        .strip_prefix("missing field `")
        .and_then(|s| s.split('`').next())
    {
        path.push('/');
        path.push_str(field);
    }
    let mut safe = String::new();
    for segment in path.split('/').skip(1) {
        let mut chars = segment.bytes();
        let mut valid = true;
        while let Some(c) = chars.next() {
            if !(c.is_ascii_alphanumeric()
                || c == b'_'
                || c == b'-'
                || (c == b'~' && matches!(chars.next(), Some(b'0' | b'1'))))
            {
                valid = false;
                break;
            }
        }
        if !valid || safe.len() + segment.len() + 1 > 256 {
            break;
        }
        safe.push('/');
        safe.push_str(segment);
    }
    Some(safe)
}

/// builder 回報阻塞時不得同時交付檔案變更。仍由 Core 核對既有 evidence 及 finding，
/// 只保留可交主 agent 決定的理由，無效回報走原本的輸出錯誤處理。
fn validate_builder_blocker(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    outcome: &mut JobOutcome,
    tree_unchanged: bool,
) {
    let Some(blocker) = outcome.builder_blocker().filter(|blocker| {
        tree_unchanged
            && thala_domain::next_step::builder_blocker_is_applicable(facts, job, blocker)
    }) else {
        *outcome = JobOutcome::Failed(FailureClass::OutputInvalid);
        return;
    };
    if let JobOutcome::Completed { payload } = outcome {
        let mut reason = crate::feedback::scrub(blocker.reason.as_str().trim(), &BTreeMap::new());
        crate::feedback::truncate(&mut reason, 2_000);
        payload["blocker"]["reason"] = serde_json::Value::String(reason);
    }
}

/// Validate the builder's detached HEAD again at collection time, then persist its commit through
/// a Core-owned branch ref and an accepted job-output candidate. A builder that left no new commit
/// records `CandidateNotRetained` instead.
// M4 WP0b：匯入掛點需要 paths 與逾時（§13.6 第 27 列）；參數數量超過 clippy 門檻屬預期。
#[allow(clippy::too_many_arguments)]
fn builder_candidate_at_harvest(
    connection: &Connection,
    git: &thala_git::cli::GitCli,
    paths: &crate::config::RuntimePaths,
    object_import_timeout_secs: u64,
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    terminal: Option<&TerminalRecord>,
    result: &mut JobResult,
) -> io::Result<(Option<Candidate>, Option<BTreeSet<String>>)> {
    if job.persona != thala_domain::persona::Persona::Builder {
        return Ok((None, None));
    }
    let result_accepted = matches!(result.outcome, JobOutcome::Completed { .. })
        && matches!(
            thala_domain::agent::harvest_acceptance(job, result),
            thala_domain::job::ResultAcceptance::Applied
        );
    if !result_accepted {
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    }
    let Some(lineage) =
        builder_candidate_lineage(facts, job.input.ship_candidate_input.as_ref(), &job.r#ref)
    else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let Some(worktree_path) = launch.worktree_path.as_deref().map(Path::new) else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let Some(launch_commit) = launch.launch_commit.as_ref() else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let Some(check) = terminal.and_then(|terminal| terminal.workspace_check.as_ref()) else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let Some(head) = check.head_commit.as_ref() else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let reports_blocker = matches!(&result.outcome, JobOutcome::Completed { payload }
        if payload.get("blocker").is_some());
    // HEAD 或 tree 相同仍可能有未提交的修改。baseline 只涵蓋 tracked 檔案，
    // 另沿用啟動時的檢查找出新增檔案。任一量測缺失都不能採信回報。
    let blocker_worktree_unchanged = || {
        launch.checkout_baseline_digest.is_some()
            && terminal
                .and_then(|t| t.build_location.as_ref())
                .is_some_and(|location| location.tracked_matches_baseline)
            && git
                .worktree_untracked_or_ignored(worktree_path)
                .is_ok_and(|paths| paths.is_empty())
    };
    if head == launch_commit {
        if reports_blocker {
            validate_builder_blocker(
                facts,
                job,
                &mut result.outcome,
                blocker_worktree_unchanged(),
            );
        }
        record_candidate_not_retained(connection, job, head)?;
        return Ok((None, None));
    }
    if !crate::objects_import::import_attempt(
        connection,
        git,
        paths,
        object_import_timeout_secs,
        &job.r#ref,
        launch,
    )? {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    }

    let base = match job.input.candidate_input.as_ref() {
        Some(input_candidate) => {
            let Some(input) = facts
                .candidates
                .iter()
                .find(|candidate| &candidate.id == input_candidate)
            else {
                result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
                record_unretained_builder_output(connection, job, launch, terminal)?;
                return Ok((None, None));
            };
            match &input.identity {
                CandidateIdentity::Git { base, .. } => base,
                CandidateIdentity::Blob { .. } => {
                    result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
                    record_unretained_builder_output(connection, job, launch, terminal)?;
                    return Ok((None, None));
                }
            }
        }
        None => launch_commit,
    };

    // The LaunchRecord stores the display form of the worktree path (on Windows the canonical
    // spelling), while the intent keeps the path it was created under. Compare both in one form.
    let launch_worktree_display = launch
        .worktree_path
        .as_deref()
        .map(comparable_worktree_path);
    let stored_worktree = facts.worktrees.iter().find(|record| {
        record.intent.job == job.r#ref
            && launch_worktree_display
                .as_deref()
                .is_some_and(|launch_path| {
                    comparable_worktree_path(&record.intent.path) == launch_path
                })
    });
    let Some(branch) = stored_worktree.and_then(|record| record.intent.branch.as_ref()) else {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    };
    let actual_head = git.head_commit(worktree_path).map_err(git_io)?;
    let actual_branch = git.head_branch(worktree_path).map_err(git_io)?;
    let registered = git
        .worktree_list()
        .map_err(git_io)?
        .into_iter()
        .find(|record| crate::worktree::worktree_path_matches(&record.path, worktree_path));
    let current_is_consistent = actual_head.as_ref() == Some(head)
        && actual_branch == check.head_branch
        && check.head_branch == check.registered_branch
        && check.head_descends_from_launch
        && registered.as_ref().is_some_and(|record| {
            record.detached && record.branch.is_none() && record.head.as_ref() == Some(head)
        })
        && git.commit_is_ancestor(launch_commit, head)
        && git.commit_is_ancestor(base, head);
    if !current_is_consistent {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    }

    if reports_blocker {
        // 只改 commit 訊息不會產生新的檔案內容或 candidate。
        let unchanged = git.tree_id_of(head).map_err(git_io)?
            == git.tree_id_of(launch_commit).map_err(git_io)?;
        validate_builder_blocker(
            facts,
            job,
            &mut result.outcome,
            unchanged && blocker_worktree_unchanged(),
        );
        record_candidate_not_retained(connection, job, head)?;
        return Ok((None, None));
    }

    let identity = git
        .candidate_identity_of(&job.claim, head, base)
        .map_err(git_io)?;
    if !matches!(&identity, CandidateIdentity::Git { .. }) {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    }
    // m5-owner-R58（issue #40）：integration_repair 的結果與 claim 既有 candidate 的 tree＋base 相同時，
    // candidate id 由 (claim, tree, base) 決定，重複寫入會撞 candidates 的 UNIQUE 而令 harvest 每個 tick
    // 失敗。沿用既有 candidate，這次 attempt 與「builder 沒有新 commit」同語意：記 CandidateNotRetained、
    // 不寫新列也不建新 ref，job 照常收為 terminal 並計一次重試。
    if let CandidateIdentity::Git {
        tree: new_tree,
        base: new_base,
        ..
    } = &identity
    {
        let held = facts.candidates.iter().find(|existing| {
            matches!(
                &existing.identity,
                CandidateIdentity::Git { tree, base, .. } if tree == new_tree && base == new_base
            )
        });
        if let Some(held) = held {
            // 審查意見只要求改 commit 訊息時，再派也不會有新內容，直接交主 agent 決定。
            if job.input.candidate_input.as_ref() == Some(&held.id) && blocker_worktree_unchanged()
            {
                if let Some(blocker) = thala_domain::next_step::unchanged_repair_blocker(facts, job)
                {
                    result.outcome = JobOutcome::Completed {
                        payload: serde_json::json!({ "blocker": blocker }),
                    };
                }
            }
            record_not_retained(
                connection,
                job,
                head,
                thala_domain::next_step::same_content_reason(&held.id),
            )?;
            return Ok((None, None));
        }
    }
    let comparison_base = match repair_comparison_base(
        git,
        facts,
        &lineage.origin,
        job.input.candidate_input.as_ref(),
        head,
    ) {
        Ok(found) => found.unwrap_or_else(|| base.clone()),
        Err(reason) => {
            // 刻意的 fail-safe：查詢失敗時用原 base，範圍只會變大。
            report_repair_base_failure(&job.claim, None, &reason);
            base.clone()
        }
    };
    let touched_paths = git.touched_paths(head, &comparison_base).map_err(git_io)?;
    let reference = format!("refs/heads/{branch}");
    if !ensure_builder_branch_ref(git, &reference, head)? {
        result.outcome = JobOutcome::Failed(FailureClass::BranchMutation);
        record_unretained_builder_output(connection, job, launch, terminal)?;
        return Ok((None, None));
    }
    let accepted = AcceptanceRecord::new(
        Some(job.r#ref.clone()),
        None,
        Seq(0),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .map_err(|error| invalid_data(&format!("builder candidate checks are invalid: {error}")))?;
    let candidate = Candidate::new(
        job.claim.clone(),
        identity,
        // 建置依據是 claim 當下的 spec。收取前若已提交新版，產出仍屬於舊版。
        facts.spec.version,
        lineage,
        Some(accepted),
    );
    Ok((Some(candidate), Some(touched_paths)))
}

/// 沿 lineage 往上找修補比較基準的層數上限（同時防循環）。
const REPAIR_BASE_MAX_DEPTH: usize = 32;

// 測試用診斷紀錄以 thread-local 保存：測試在各自的執行緒內同步呼叫 launch／harvest，
// 不會被平行的其他測試消耗。
#[cfg(feature = "test-support")]
thread_local! {
    pub static REPAIR_BASE_DIAGNOSTICS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 查詢失敗時的診斷：Core stderr 一行。每次收取或啟動嘗試印一次；持續失敗而重試時會再印（不去重）。
/// reason 的換行與控制字元換成空白並截斷到 200 字元，確保實體輸出只有一行。
pub(crate) fn report_repair_base_failure(
    claim: &thala_domain::ids::ClaimId,
    candidate: Option<&thala_domain::ids::CandidateId>,
    reason: &str,
) {
    let reason = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect::<String>();
    let line = format!(
        "[thala] 修補比較基準查詢失敗，改用較大的原 base 範圍（fail-safe）：claim={claim} candidate={} 原因={reason}",
        candidate.map_or_else(|| "unknown".to_owned(), ToString::to_string)
    );
    eprintln!("{line}");
    #[cfg(feature = "test-support")]
    REPAIR_BASE_DIAGNOSTICS.with(|log| log.borrow_mut().push(line));
}

/// 衝突修補 candidate（含其後續 builder 產出）的檢查範圍比較基準（touched_paths、changed-crates）。
/// 修補 builder 依指示把 target tip 合併進工作分支；若 ship candidate 的 expected_target commit 是
/// `head` 的祖先，這張 claim 自己的變更就是「target → 解完後」的差異，繼承自 target 的內容不算進來。
/// 從 `origin` 起沿受信任的 store 紀錄（lineage parent；JobOutput 則取該 job 的 input candidate）
/// 往上找最近的 ConflictResolution 祖先，最多 `REPAIR_BASE_MAX_DEPTH` 層；遇到 Resync 即停
/// （其 base 已是新 tip）。`Ok(None)`＝確定不適用（維持原 base）；`Err`＝Git 查詢失敗，
/// 呼叫端刻意退回較大的原 base 範圍（只會多測，不會少測）。lineage 與 candidate 的 base 契約不變。
pub(crate) fn repair_comparison_base(
    git: &thala_git::cli::GitCli,
    facts: &thala_domain::facts::ClaimFacts,
    origin: &CandidateOrigin,
    first_hop: Option<&thala_domain::ids::CandidateId>,
    head: &thala_domain::ids::CommitId,
) -> Result<Option<thala_domain::ids::CommitId>, String> {
    let mut origin = origin.clone();
    let mut hop = first_hop.cloned();
    for _ in 0..REPAIR_BASE_MAX_DEPTH {
        match &origin {
            CandidateOrigin::ConflictResolution { ship_candidate, .. } => {
                let Some(ship) = facts
                    .ship_candidates
                    .iter()
                    .find(|ship| &ship.id == ship_candidate && ship.claim == facts.claim.id)
                else {
                    return Ok(None);
                };
                let target = &ship.expected_target.commit;
                return git
                    .commit_is_ancestor_checked(target, head, std::time::Duration::from_secs(30))
                    .map(|is_ancestor| is_ancestor.then(|| target.clone()))
                    .map_err(|error| error.to_string());
            }
            CandidateOrigin::Resync { .. } => return Ok(None),
            _ => {}
        }
        let Some(id) = hop.take() else {
            return Ok(None);
        };
        let Some(candidate) = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == id && candidate.claim == facts.claim.id)
        else {
            return Ok(None);
        };
        origin = candidate.lineage.origin.clone();
        hop = candidate.lineage.parent.clone().or_else(|| match &origin {
            CandidateOrigin::JobOutput(job) => facts
                .jobs
                .iter()
                .find(|record| &record.r#ref == job)
                .and_then(|record| record.input.candidate_input.clone()),
            _ => None,
        });
    }
    Ok(None)
}

pub(crate) fn builder_candidate_lineage(
    facts: &thala_domain::facts::ClaimFacts,
    ship_candidate_input: Option<&thala_domain::ids::ShipCandidateId>,
    job: &thala_domain::job::JobRef,
) -> Option<Lineage> {
    let Some(ship_candidate_id) = ship_candidate_input else {
        return Some(Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(job.clone()),
        });
    };
    let ship = facts
        .ship_candidates
        .iter()
        .find(|ship| &ship.id == ship_candidate_id)?;
    let parent = Some(ship.source.clone());
    if ship.conflict.is_some() {
        facts
            .candidates
            .iter()
            .any(|candidate| candidate.id == ship.source)
            .then(|| Lineage {
                parent: parent.clone(),
                origin: CandidateOrigin::ConflictResolution {
                    from: ship.source.clone(),
                    ship_candidate: ship.id.clone(),
                },
            })
    } else {
        Some(Lineage {
            parent,
            origin: CandidateOrigin::JobOutput(job.clone()),
        })
    }
}

fn record_unretained_builder_output(
    connection: &Connection,
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    terminal: Option<&TerminalRecord>,
) -> io::Result<()> {
    if let Some(commit) = terminal
        .and_then(|terminal| terminal.workspace_check.as_ref())
        .and_then(|check| check.head_commit.as_ref())
        .or(launch.launch_commit.as_ref())
    {
        record_candidate_not_retained(connection, job, commit)?;
    }
    Ok(())
}

fn ensure_builder_branch_ref(
    git: &thala_git::cli::GitCli,
    reference: &str,
    head: &thala_domain::ids::CommitId,
) -> io::Result<bool> {
    let existing = || -> io::Result<Option<thala_domain::ids::CommitId>> {
        Ok(git
            .for_each_ref(reference)
            .map_err(git_io)?
            .into_iter()
            .find_map(|(name, commit)| (name == reference).then_some(commit)))
    };
    if let Some(commit) = existing()? {
        return Ok(&commit == head);
    }
    if git.update_ref_cas(reference, head, None).map_err(git_io)? {
        return Ok(true);
    }
    // A Core crash can happen after the ref update but before the harvest transaction commits.
    // Retrying may adopt the ref only when it already names this exact measured commit.
    Ok(existing()?.as_ref() == Some(head))
}

fn git_io(error: thala_git::cli::GitCliError) -> io::Error {
    io::Error::other(error)
}

fn registered_worktrees_for_job<F>(
    connection: &Connection,
    job: &thala_domain::job::JobRef,
    mut is_path_present: F,
) -> io::Result<BTreeSet<String>>
where
    F: FnMut(&str) -> io::Result<bool>,
{
    // launch_pending_seq precedes spawn and remains on the launched row. Direct
    // launches use the durable ledger Bind instead of the earlier Ready creation.
    // Without either boundary, only still-live registrations are authoritative.
    // Exit observation bounds the terminal interval even if collection is delayed.
    let mut statement = connection
        .prepare(
            "SELECT w.path, w.deleted_seq,
                    (SELECT observed_seq FROM process_tree_exits WHERE job_id = j.job_id AND attempt = j.attempt)
             FROM worktrees w JOIN jobs j ON j.job_id = ?1 AND j.attempt = ?2
             JOIN claims current_claim ON current_claim.claim_id = j.claim_id
             JOIN claims registered_claim ON registered_claim.claim_id = w.claim_id
             WHERE registered_claim.repo = current_claim.repo
               AND (w.deleted_seq IS NULL OR w.deleted_seq > COALESCE(j.launch_pending_seq,
                   (SELECT MIN(seq) FROM budget_ledger
                    WHERE job_id = j.job_id AND attempt = j.attempt AND kind = 'bind')))
               AND w.created_seq <= COALESCE(
                   (SELECT observed_seq FROM process_tree_exits WHERE job_id = j.job_id AND attempt = j.attempt),
                   (SELECT next - 1 FROM sequence WHERE name = 'facts'))",
        )
        .map_err(store_error)?;
    let rows = statement
        .query_map(rusqlite::params![job.job.as_ref(), job.attempt], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        })
        .map_err(store_error)?;

    let mut live_paths = BTreeSet::new();
    let mut deleted_paths = Vec::new();
    for row in rows {
        let (path, deleted_seq, observed_seq) = row.map_err(store_error)?;
        let comparable = comparable_worktree_path(&path);
        // Deleted requests physical cleanup; it does not prove the path is gone.
        // A later request cannot invalidate a registration live at observation.
        // Without a durable exit boundary, retain the existing presence check.
        if deleted_seq.is_none()
            || deleted_seq
                .zip(observed_seq)
                .is_some_and(|(deleted, observed)| deleted > observed)
        {
            live_paths.insert(comparable);
        } else {
            deleted_paths.push((path, comparable));
        }
    }

    let mut registered = live_paths;
    for (original_path, comparable) in deleted_paths {
        if registered.contains(&comparable) {
            continue;
        }
        if !is_path_present(&original_path)? {
            registered.insert(comparable);
        }
    }
    Ok(registered)
}

fn read_planner_skeleton(runtime_dir: &Path) -> io::Result<serde_json::Value> {
    let bytes = match read_limited_nofollow(
        &runtime_dir.join("planner-skeleton.json"),
        TERMINAL_LIMIT,
    ) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let prompt = read_limited_nofollow(&runtime_dir.join("prompt.md"), TERMINAL_LIMIT)?;
            let prompt =
                std::str::from_utf8(&prompt).map_err(|_| invalid_data("planner prompt invalid"))?;
            let (_, tail) = prompt
                    .rsplit_once("\n預填 Plan JSON；完成規劃後將整個 object 寫入 payload 檔：\n<!-- plan-json -->\n")
                    .ok_or_else(|| invalid_data("planner prompt skeleton missing"))?;
            let (skeleton, _) = tail
                .split_once("\n<!-- /plan-json -->\n")
                .ok_or_else(|| invalid_data("planner prompt skeleton missing"))?;
            skeleton.as_bytes().to_vec()
        }
        Err(error) => return Err(error),
    };
    serde_json::from_slice(&bytes).map_err(|_| invalid_data("planner skeleton invalid"))
}

fn complete_planner_owned_fields(
    payload: &mut serde_json::Value,
    skeleton: &serde_json::Value,
) -> io::Result<()> {
    let payload = payload
        .as_object_mut()
        .ok_or_else(|| invalid_data("planner payload invalid"))?;
    let skeleton = skeleton
        .as_object()
        .ok_or_else(|| invalid_data("planner skeleton invalid"))?;
    for field in [
        "skill_list_digest",
        "id",
        "claim",
        "revision",
        "spec_version",
        "workflow",
        "gate_pins",
    ] {
        let expected = skeleton
            .get(field)
            .ok_or_else(|| invalid_data("planner skeleton field missing"))?;
        match payload.get(field) {
            // gate_pins 是集合：planner 只改了順序時不算不一致，改回骨架的順序。
            Some(value) if field == "gate_pins" && same_gate_pin_set(value, expected) => {
                payload.insert(field.to_owned(), expected.clone());
            }
            Some(value) if value != expected => {
                return Err(invalid_data("planner owned field mismatch"))
            }
            Some(_) => {}
            None => {
                payload.insert(field.to_owned(), expected.clone());
            }
        }
    }
    Ok(())
}

fn same_gate_pin_set(value: &serde_json::Value, expected: &serde_json::Value) -> bool {
    let (Some(value), Some(expected)) = (value.as_array(), expected.as_array()) else {
        return false;
    };
    let canonical = |items: &Vec<serde_json::Value>| {
        let mut keys = items
            .iter()
            .map(|item| item.to_string())
            .collect::<Vec<_>>();
        keys.sort_unstable();
        keys
    };
    value.len() == expected.len() && canonical(value) == canonical(expected)
}

fn planner_plan_output(
    claim: &thala_domain::ids::ClaimId,
    job: &Job,
    result: &JobResult,
) -> Result<Option<Plan>, PlannerPlanError> {
    if job.persona != thala_domain::persona::Persona::Planner
        || !matches!(
            thala_domain::agent::harvest_acceptance(job, result),
            thala_domain::job::ResultAcceptance::Applied
        )
    {
        return Ok(None);
    }
    let JobOutcome::Completed { payload } = &result.outcome else {
        return Ok(None);
    };
    // Never include payload bytes or serde's error text: either may contain
    // credentials from an untrusted harness. Keep collection/settlement intact;
    // the caller reports this error only after the harvest has committed.
    let invalid = |code| PlannerPlanError {
        job: job.r#ref.clone(),
        code,
    };
    if payload.is_null() {
        return Err(invalid(PlannerPlanErrorCode::PayloadMissing));
    }
    if !payload.is_object() {
        return Err(invalid(PlannerPlanErrorCode::PayloadNotObject));
    }
    let plan = <Plan as serde::Deserialize>::deserialize(payload)
        .map_err(|_| invalid(PlannerPlanErrorCode::PlanParseFailed))?;
    if &plan.claim != claim || plan.claim != job.claim {
        return Err(invalid(PlannerPlanErrorCode::PlanClaimMismatch));
    }
    Ok(Some(plan))
}

/// 由同一份 snapshot 重建 planner 與 BuildId 量測診斷，不依賴已清理的 job 目錄。
pub(crate) fn job_output_doctor_entries(
    connection: &Connection,
) -> Result<Vec<thala_domain::projection::DoctorEntry>, thala_store::connection::StoreError> {
    use thala_domain::job::JobState;
    use thala_domain::persona::Persona;
    use thala_domain::projection::{DoctorEntry, DoctorKind};
    use thala_store::facts;

    let mut entries = Vec::new();
    let mut diagnostics = Vec::new();
    for claim in facts::load_open_claims(connection)? {
        let mut jobs = Vec::new();
        let mut measured = BTreeMap::new();
        facts::visit_jobs(connection, &claim.id, &mut |job| {
            if !matches!(job.state, JobState::Terminal { collected: true }) {
                return;
            }
            if job.input.expected_build.is_some() {
                measured.insert(job.r#ref.clone(), job.stage.clone());
            }
            if job.persona == Persona::Planner {
                jobs.push(job);
            }
        })?;
        let mut pending: Vec<_> = jobs
            .iter()
            .enumerate()
            .map(|(index, job)| (&job.r#ref, Some(index)))
            .collect();
        pending.sort_unstable_by_key(|&(reference, _)| reference);
        let mut errors = Vec::new();
        let mut latest = None;
        let mut failed_measurements = BTreeMap::new();
        // 每個 job 只採用第一筆結果，後續結果仍須解碼。序號相同時取最後建立的 job。
        facts::visit_job_results(connection, &claim.id, &mut |result| {
            if let Some(stage) = measured.get(&result.binding.job) {
                // 同一 stage 後來已有新結果時，不再提示先前的量測失敗。
                if result.failed_to_measure_build() {
                    failed_measurements.insert(stage, result.binding.job.clone());
                } else {
                    failed_measurements.remove(stage);
                }
            }
            let Ok(at) =
                pending.binary_search_by(|(reference, _)| (*reference).cmp(&result.binding.job))
            else {
                return;
            };
            let Some(index) = pending[at].1.take() else {
                return;
            };
            if let Err(error) = planner_plan_output(&claim.id, &jobs[index], &result) {
                errors.push((index, error));
            }
            let invalid = matches!(
                result.outcome,
                JobOutcome::Failed(FailureClass::OutputInvalid)
            );
            latest = latest.max(Some((result.result_seq, index, invalid)));
        })?;
        for job in failed_measurements.into_values() {
            diagnostics.push(DoctorEntry {
                kind: DoctorKind::JobUndetermined,
                claim: Some(claim.id.clone()),
                job: Some(job),
                detail: thala_domain::job::BUILD_MEASUREMENT_BLOCK_REASON.into(),
            });
        }
        errors.sort_unstable_by_key(|(index, _)| *index);
        for (_, error) in errors {
            entries.push(DoctorEntry {
                kind: DoctorKind::JobUndetermined,
                claim: Some(claim.id.clone()),
                detail: format!("error: planner plan 採納失敗；{error}；需主 agent 處理"),
                job: Some(error.job),
            });
        }
        if let Some((_, index, true)) = latest {
            let job = &jobs[index].r#ref;
            if let Some(path) = facts::planner_output_diagnostic(connection, job)? {
                diagnostics.push(DoctorEntry {
                    kind: DoctorKind::JobUndetermined,
                    claim: Some(claim.id),
                    job: Some(job.clone()),
                    detail: format!(
                        "planner 輸出無效；出錯欄位 path: {}",
                        if path.is_empty() {
                            "無法定位"
                        } else {
                            &path
                        }
                    ),
                });
            }
        }
    }
    entries.extend(diagnostics);
    Ok(entries)
}

fn adopt_planner_plan(
    connection: &Connection,
    facts: &thala_domain::facts::ClaimFacts,
    plan: Plan,
    git: &thala_git::cli::GitCli,
) -> Result<bool, thala_store::connection::StoreError> {
    if thala_domain::next_step::plan_review::sizing_blocks_adoption(facts, &plan) {
        return Ok(false);
    }
    let auth = thala_domain::child_claim::effective_authorization(facts);
    // 重播高風險 plan 時核對已綁定的 decision，避免重新挑選 evidence。
    let replay = facts.plan_adoption_authorization.is_some() && facts.plan.as_ref() == Some(&plan);
    if !(replay || plan.planning_risk.is_high() && auth.require_plan_review_on_risk) {
        let adopted: Option<Option<String>> = connection
            .query_row(
                "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
                rusqlite::params![plan.id.as_ref(), plan.revision],
                |row| row.get(0),
            )
            .optional()?;
        adopt_planner_plan_without_review(connection, facts, plan, git)?;
        return Ok(!matches!(adopted, Some(Some(_))));
    }
    adopt_reviewed_planner_plan(connection, facts, plan, git)
}

// 免審仍先提交 decision，採納交易再核對收取時的授權版本。
fn adopt_planner_plan_without_review(
    connection: &Connection,
    facts: &thala_domain::facts::ClaimFacts,
    plan: Plan,
    git: &thala_git::cli::GitCli,
) -> Result<(), thala_store::connection::StoreError> {
    let review = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && evidence.subject
                    == (EvidenceSubject::Plan {
                        plan: plan.id.clone(),
                        revision: plan.revision,
                    })
                && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
                && matches!(evidence.verdict, EvidenceVerdict::Pass)
        })
        .max_by_key(|evidence| facts.evidence_seq.get(&evidence.id).map_or(0, |seq| seq.0))
        .map(|evidence| evidence.id.clone());
    let existing_plan: Option<(String, String)> = connection
        .query_row(
            "SELECT claim_id, content_json FROM plans WHERE plan_id = ?1 AND revision = ?2",
            rusqlite::params![plan.id.as_ref(), plan.revision],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((claim, content)) = existing_plan {
        let existing: Plan = serde_json::from_str(&content)?;
        if claim != plan.claim.as_ref() || existing != plan {
            return Err(thala_store::connection::StoreError::InvalidData(
                "planner plan id/revision 已存在但內容不一致".into(),
            ));
        }
    } else {
        thala_store::write::insert_plan(connection, &plan)?;
    }
    let plan_id = plan.id.clone();
    let revision = plan.revision;
    let next_seq: i64 = connection.query_row(
        "SELECT next FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )?;
    let next_seq = u64::try_from(next_seq).map_err(|_| {
        thala_store::connection::StoreError::InvalidData(
            "facts sequence 超出 SQLite INTEGER 範圍".into(),
        )
    })?;
    let decision = Decision {
        id: DecisionId::from(format!(
            "core-plan-{}",
            &Digest::of(&(&plan.claim, &plan.id, plan.revision)).to_string()[..16]
        )),
        claim: Some(plan.claim.clone()),
        kind: DecisionKind::PlanAdopted {
            plan: plan_id.clone(),
            revision,
            plan_review: review.clone(),
        },
        seq: Seq(next_seq),
    };
    let existing_decision: Option<(Option<String>, String)> = connection
        .query_row(
            "SELECT claim_id, content_json FROM decisions WHERE decision_id = ?1",
            [decision.id.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((claim, content)) = existing_decision {
        // insert_decision stores only the externally tagged kind in content_json;
        // the claim belongs to the relational column, not to that JSON document.
        let existing: DecisionKind = serde_json::from_str(&content)?;
        if claim.as_deref() != Some(plan.claim.as_ref()) || existing != decision.kind {
            return Err(thala_store::connection::StoreError::InvalidData(
                "planner adoption decision id 已存在但內容不一致".into(),
            ));
        }
    } else {
        thala_store::write::insert_decision(connection, &decision)?;
    }
    let on_target = |commit: &thala_domain::ids::CommitId| {
        thala_domain::ports::GitHistoryPort::contains(
            git,
            &facts.claim.repo,
            &facts.claim.target_branch,
            commit,
        )
    };
    let adopted_decision: Option<String> = connection
        .query_row(
            "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
            rusqlite::params![plan_id.as_ref(), revision],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    match adopted_decision {
        Some(existing) if existing == decision.id.as_ref() => Ok(()),
        Some(_) => Err(thala_store::connection::StoreError::InvalidData(
            "planner plan revision 已由另一個 decision 採納".into(),
        )),
        None => thala_store::write::adopt_plan_with_review(
            connection,
            &plan,
            &decision.id,
            review.as_ref(),
            facts.authorization_latest_version,
            &on_target,
        ),
    }
}

fn adopt_reviewed_planner_plan(
    connection: &Connection,
    facts: &thala_domain::facts::ClaimFacts,
    plan: Plan,
    git: &thala_git::cli::GitCli,
) -> Result<bool, thala_store::connection::StoreError> {
    let existing_plan: Option<(String, String)> = connection
        .query_row(
            "SELECT claim_id, content_json FROM plans WHERE plan_id = ?1 AND revision = ?2",
            rusqlite::params![plan.id.as_ref(), plan.revision],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((claim, content)) = existing_plan {
        let existing: Plan = serde_json::from_str(&content)?;
        if claim != plan.claim.as_ref() || existing != plan {
            return Err(thala_store::connection::StoreError::InvalidData(
                "planner plan id/revision 已存在但內容不一致".into(),
            ));
        }
    } else {
        thala_store::write::insert_plan(connection, &plan)?;
    }
    let id = DecisionId::from(format!(
        "core-plan-{}",
        &Digest::of(&(&plan.claim, &plan.id, plan.revision)).to_string()[..16]
    ));
    let adopted: Option<String> = connection.query_row(
        "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
        rusqlite::params![plan.id.as_ref(), plan.revision],
        |row| row.get(0),
    )?;
    let review = if let Some(adopted) = &adopted {
        let content: String = connection.query_row(
            "SELECT content_json FROM decisions WHERE decision_id = ?1",
            [adopted],
            |row| row.get(0),
        )?;
        match serde_json::from_str::<DecisionKind>(&content)? {
            DecisionKind::PlanAdopted {
                plan: ref original,
                revision,
                plan_review,
            } if original == &plan.id && revision == plan.revision => plan_review,
            _ => {
                return Err(thala_store::connection::StoreError::InvalidData(
                    "planner adoption decision 與 plan 不一致".into(),
                ))
            }
        }
    } else {
        let review = thala_domain::next_step::plan_review::latest_review(facts, &plan)
            .filter(|e| matches!(e.verdict, EvidenceVerdict::Pass));
        let auth = thala_domain::child_claim::effective_authorization(facts);
        if thala_domain::plan::validate_plan_review(&plan, auth, review).is_err() {
            return Ok(false); // Saved, awaiting a separate review; not an adoption error.
        }
        review.map(|e| e.id.clone())
    };
    let on_target = |commit: &thala_domain::ids::CommitId| {
        thala_domain::ports::GitHistoryPort::contains(
            git,
            &facts.claim.repo,
            &facts.claim.target_branch,
            commit,
        )
    };
    // 免審 decision 提交後才收緊授權時，保留舊紀錄，另以固定 id 綁定審查。
    let id = if review.is_some() && facts.decisions.iter().any(|d| {
        d.id == id && d.claim.as_ref() == Some(&plan.claim) &&
        matches!(&d.kind, DecisionKind::PlanAdopted { plan: p, revision, plan_review: None } if p == &plan.id && *revision == plan.revision)
    }) {
        DecisionId::from(format!("{id}-review"))
    } else {
        id
    };
    thala_store::write::adopt_plan_with_review(
        connection,
        &plan,
        &id,
        review.as_ref(),
        facts.authorization_latest_version,
        &on_target,
    )?;
    Ok(adopted.is_none())
}

/// M4 介面（M4 測試直接呼叫）：視為真 job，維持 M4 行為。
#[cfg(test)]
fn capability_after_job(
    current: Option<&SnapshotBody>,
    model: &thala_domain::authorization::AgentModel,
    outcome: &JobOutcome,
    now: u64,
) -> Option<SnapshotBody> {
    capability_after_job_checked(current, model, outcome, now, true)
}

/// G1（11-09 編排者裁決）：copilot 沒有非互動登入查詢，登入證據改以真 job 收取為準。
/// 四種 harness 的登入失敗持續標記；copilot 真 job 成功時解除標記，fake job 與 pi 不推得登入狀態。
fn capability_after_job_checked(
    current: Option<&SnapshotBody>,
    model: &thala_domain::authorization::AgentModel,
    outcome: &JobOutcome,
    now: u64,
    real_job: bool,
) -> Option<SnapshotBody> {
    let harness = match model.harness.as_str() {
        "codex" => HarnessKind::Codex,
        "claude" => HarnessKind::Claude,
        "agy" => HarnessKind::Agy,
        "copilot" if real_job => HarnessKind::Copilot,
        _ => return None,
    };
    let (available, mut discovered) = match current {
        Some(SnapshotBody::AgentCapability {
            available,
            discovered,
        }) => (available.clone(), discovered.clone()),
        _ => (Vec::new(), Vec::new()),
    };
    let record = if let Some(record) = discovered
        .iter_mut()
        .find(|record| record.harness == harness)
    {
        record
    } else {
        let mut record = crate::discovery::empty_discovery(harness);
        record.observed_unix = now;
        discovered.push(record);
        discovered
            .last_mut()
            .expect("a newly inserted discovery record exists")
    };
    match outcome {
        JobOutcome::Failed(FailureClass::Auth) => {
            thala_domain::agent::mark_login_required(record, now);
        }
        JobOutcome::Completed { .. } => {
            record.signals.insert(DiscoverySignalKind::RealJobResult);
            if harness == HarnessKind::Copilot {
                record.cli_present = true;
                record.login = LoginState::LoggedIn;
                record.login_failure_valid_until_unix = None;
                if thala_domain::agent::is_login_required(record) {
                    record.unavailable_reason = None;
                }
            }
        }
        _ => return None,
    }
    record.observed_unix = now;
    let available = if record.login == LoginState::LoggedOut {
        available
            .into_iter()
            .filter(|available_model| available_model.harness != model.harness)
            .collect()
    } else {
        available
    };
    Some(SnapshotBody::AgentCapability {
        available,
        discovered,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchSourceVerification {
    Real,
    Fake,
    Unknown,
}

/// Fake CI harnesses are root-owned launch executables whose generated wrappers exec the
/// immutable fake harness binary. Keep the persisted launch identity (`argv[0]`) as the source
/// of truth; if that source cannot be read at harvest time, do not infer a real launch.
fn launch_source_verification(
    launch: &thala_domain::job::LaunchRecord,
) -> LaunchSourceVerification {
    if let Some(fake) = launch.env.get("THALA_FAKE_AS") {
        return if fake == &launch.agent_model.harness {
            LaunchSourceVerification::Fake
        } else {
            LaunchSourceVerification::Unknown
        };
    }
    let Some(executable) = launch.argv.first() else {
        return LaunchSourceVerification::Unknown;
    };
    let Ok(source) = read_limited_nofollow(Path::new(executable), 64 * 1024) else {
        return LaunchSourceVerification::Unknown;
    };
    if source
        .windows(b"/opt/harness/libexec/thala-fake-harness".len())
        .any(|window| window == b"/opt/harness/libexec/thala-fake-harness")
    {
        LaunchSourceVerification::Fake
    } else {
        LaunchSourceVerification::Real
    }
}

fn prepare_harvest_evidence(
    mut result: JobResult,
    mut evidence: Option<Evidence>,
) -> (JobResult, Option<Evidence>) {
    if evidence
        .as_ref()
        .is_some_and(|value| !evidence_representable(value))
    {
        result.outcome = JobOutcome::Failed(FailureClass::OutputInvalid);
        evidence = None;
    }
    (result, evidence)
}

/// GS1（編排者 10-29）：selector／comparison job 的 reviewer payload 不合輸出契約（缺推薦欄位，或推薦的
/// candidate 不在 seed_inputs、不是 pair 的一端）時判 OutputInvalid；build_evidence 因此不組 evidence。
fn invalidate_selection_output(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    result: &mut JobResult,
) {
    let JobOutcome::Completed { payload } = &result.outcome else {
        return;
    };
    if matches!(launch.kind, thala_domain::job::LaunchKind::Harness)
        && job.persona == thala_domain::persona::Persona::Reviewer
        && (matches!(selection_evidence_source(facts, job, payload), Some(None))
            || (thala_domain::next_step::plan_review::plan_for_stage(facts, &job.stage).is_some()
                && plan_review_evidence(facts, job, launch, result).is_none()))
    {
        result.outcome = JobOutcome::Failed(FailureClass::OutputInvalid);
    }
}

/// M5 出關 P1（B-11）：planner 把有效授權以外的 closing op 寫進 plan 時，收取階段就判 OutputInvalid，
/// 走既有 SemanticRepair 交回同一模型的 planner。否則要等 merge 之後才出現沒有回答入口的
/// RejectOrAdjustAuthorization。格式錯誤已在收取時判為輸出無效；
/// 有效授權取 latest 或 current，與 `adopt_planner_plan` 相同。
fn invalidate_unauthorized_closing_operations(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    result: &mut JobResult,
) {
    let Ok(Some(plan)) = planner_plan_output(&facts.claim.id, job, result) else {
        return;
    };
    let authorization = facts
        .latest_authorization
        .as_ref()
        .unwrap_or(&facts.authorization);
    if !plan
        .required_closing_operations
        .is_subset(&authorization.allowed_git_operations)
    {
        result.outcome = JobOutcome::Failed(FailureClass::OutputInvalid);
    }
}

fn invalid_output_result(
    launch: &thala_domain::job::LaunchRecord,
    runtime: &RuntimeRecord,
) -> JobResult {
    JobResult {
        binding: JobResultBinding {
            job: launch.job.clone(),
            stage_contract_digest: launch.stage_contract_digest,
            input_manifest_digest: launch.input_manifest_digest,
            runtime_instance_id: runtime.envelope.runtime_instance_id.clone(),
            resolved_agent_model: runtime.resolved_agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Failed(FailureClass::OutputInvalid),
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: None,
    }
}

fn merge_unregistered_worktrees(
    terminal: Option<&mut TerminalRecord>,
    runtime_dir: &Path,
) -> io::Result<()> {
    let path = runtime_dir.join("unregistered-worktrees.json");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(invalid_data(
                "unregistered-worktrees observation is not a regular file",
            ));
        }
        Ok(_) => {}
    }
    let bytes = read_limited_nofollow(&path, 1024 * 1024)?;
    let parsed: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        invalid_data(&format!("unregistered-worktrees JSON is invalid: {error}"))
    })?;
    let entries = parsed
        .as_array()
        .or_else(|| parsed.get("paths").and_then(serde_json::Value::as_array))
        .ok_or_else(|| invalid_data("unregistered-worktrees JSON has no paths array"))?;
    let mut paths = Vec::with_capacity(entries.len());
    for entry in entries {
        let path = entry
            .as_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| invalid_data("unregistered-worktrees paths must be nonempty strings"))?;
        paths.push(path.to_owned());
    }
    if paths.is_empty() {
        return Ok(());
    }
    let check = terminal
        .and_then(|terminal| terminal.workspace_check.as_mut())
        .ok_or_else(|| invalid_data("terminal lacks workspace check for unregistered worktrees"))?;
    for path in paths {
        check.worktrees_after.insert(path);
    }
    Ok(())
}

/// The form in which a worktree path is compared with another one. On Windows the wrapper reports
/// canonical display paths, while the launch record and the store keep the configured spelling,
/// which can use 8.3 short names (`RUNNER~1`) and forward slashes. Each side is canonicalized
/// first; a path that cannot be canonicalized keeps its text.
fn comparable_worktree_path(path: &str) -> String {
    #[cfg(windows)]
    {
        crate::config::canonical_windows_path_for_display(Path::new(path))
            .map(|canonical| canonical.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_owned())
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

/// Puts the terminal's worktree set in the comparison form. Entries added from
/// `unregistered-worktrees.json` arrive as the raw text the job wrote.
fn comparable_workspace_worktrees(terminal: &mut TerminalRecord) {
    let Some(check) = terminal.workspace_check.as_mut() else {
        return;
    };
    check.worktrees_after = check
        .worktrees_after
        .iter()
        .map(|path| comparable_worktree_path(path))
        .collect();
}

/// A failed or unreadable trusted checkout baseline never counts as an unchanged tracked tree.
fn invalidate_unverified_baseline(
    terminal: Option<&mut TerminalRecord>,
    launch: &thala_domain::job::LaunchRecord,
    runtime_dir: &Path,
) -> bool {
    if launch.checkout_baseline_digest.is_none() {
        return false;
    }
    let digest = crate::envelope_io::read_baseline_json(runtime_dir)
        .map(|baseline| Digest::of_slice(&baseline));
    if baseline_digest_matches(launch.checkout_baseline_digest, digest) {
        return false;
    }
    if let Some(location) = terminal.and_then(|t| t.build_location.as_mut()) {
        location.tracked_matches_baseline = false;
    }
    true
}

fn baseline_digest_matches(expected: Option<Digest>, actual: io::Result<Digest>) -> bool {
    expected.is_none() || actual.is_ok_and(|actual| Some(actual) == expected)
}

fn harness_contract<'a>(
    config: &'a DaemonConfig,
    launch: &thala_domain::job::LaunchRecord,
) -> (&'a [(String, String)], bool) {
    let thala_domain::job::LaunchKind::Harness = launch.kind else {
        return (&[], false);
    };
    let table = config
        .harness_tables
        .iter()
        .find(|table| harness_name(table.harness) == launch.agent_model.harness);
    table.map_or((&[], false), |table| {
        (table.model_aliases.as_slice(), table.skill_usage_reporting)
    })
}

fn harness_name(harness: thala_domain::agent::HarnessKind) -> &'static str {
    match harness {
        thala_domain::agent::HarnessKind::Codex => "codex",
        thala_domain::agent::HarnessKind::Claude => "claude",
        thala_domain::agent::HarnessKind::Agy => "agy",
        thala_domain::agent::HarnessKind::Pi => "pi",
        thala_domain::agent::HarnessKind::Copilot => "copilot",
    }
}

fn load_cancel_intent(
    connection: &Connection,
    job: &thala_domain::job::JobRef,
) -> io::Result<Option<CancelIntent>> {
    let row = connection
        .query_row(
            "SELECT reason_kind, detail, origin FROM job_cancel_requests
             WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.job.as_ref(), job.attempt],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(store_error)?;
    let Some((reason, detail, origin)) = row else {
        return Ok(None);
    };
    let reason = match reason.as_str() {
        "claim_rejected" => CancelReason::ClaimRejected,
        "timeout" => CancelReason::Timeout,
        "authorization_tightened" => CancelReason::AuthorizationTightened,
        "stale_attempt" => CancelReason::StaleAttempt,
        _ => return Err(invalid_data("unknown cancel reason")),
    };
    let origin = match origin.as_str() {
        "core" => DecisionOrigin::Core,
        "main_agent_cli" => DecisionOrigin::MainAgentCli,
        "manual_recovery" => DecisionOrigin::ManualRecovery,
        _ => return Err(invalid_data("unknown cancel origin")),
    };
    let detail = thala_domain::ids::NonEmptyString::new(&detail)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    Ok(Some(CancelIntent {
        job: job.clone(),
        reason,
        detail,
        origin,
    }))
}

pub(crate) fn settlement_entries(
    connection: &Connection,
    job: &Job,
) -> io::Result<(Option<LedgerEntry>, Option<LedgerEntry>)> {
    let facts =
        thala_store::facts::load_claim_facts(connection, &job.claim).map_err(store_error)?;
    let history: Vec<_> = facts
        .ledger
        .iter()
        .filter(|entry| entry.reservation == job.reservation)
        .collect();
    let last = history.iter().max_by_key(|entry| entry.seq.0).copied();
    let Some(last) = last else {
        return Ok((None, None));
    };
    if !matches!(last.kind, LedgerKind::Bind | LedgerKind::Usage) {
        return Ok((None, None));
    }
    let budget = facts
        .budgets
        .iter()
        .find(|budget| budget.id == last.budget)
        .ok_or_else(|| invalid_data("harvest reservation budget missing"))?;
    let reserve = history
        .iter()
        .find(|entry| entry.kind == LedgerKind::Reserve)
        .ok_or_else(|| invalid_data("harvest reservation has no Reserve"))?;
    let amount = reserve.amount;
    let settle = LedgerEntry {
        id: LedgerEntryId::from(format!(
            "{}:{}:terminal-settle",
            job.r#ref.job, job.r#ref.attempt
        )),
        budget: budget.id.clone(),
        reservation: job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount,
        job: Some(job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new(format!(
            "{}:{}:terminal",
            job.r#ref.job, job.r#ref.attempt
        ))),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from(format!(
            "{}:{}:terminal-release",
            job.r#ref.job, job.r#ref.attempt
        )),
        budget: budget.id.clone(),
        reservation: job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(0),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    Ok((Some(settle), Some(release)))
}

fn fill_gate_findings(
    evidence: Option<&mut Evidence>,
    launch: &thala_domain::job::LaunchRecord,
    runtime_dir: &Path,
    environment: &BTreeMap<String, String>,
) {
    let Some(Evidence {
        producer: EvidenceProducer::Gate { .. },
        verdict: EvidenceVerdict::Fail { findings },
        ..
    }) = evidence
    else {
        return;
    };
    // Both streams are trusted runtime paths, but never follow a substituted symlink.
    // Scan from the start: a later successful artifact must not hide an earlier failure.
    // Bound memory per line; an oversized line is consumed without allocating its remainder.
    use std::io::{BufRead, BufReader, Read};
    const FAILED: &str = " FAILED";
    const PANIC: &str = "panicked at ";
    for name in ["stdout.log", "stderr.log"] {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let Ok(file) = options.open(runtime_dir.join(name)) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let mut reader = BufReader::new(file);
        let mut bytes = Vec::new();
        let mut panic_message = false;
        let mut pem = crate::feedback::PemStream::default();
        let mut previous_len = 0;
        loop {
            // 新讀入的完整行若無診斷標記，一次掃描這些行的 PEM 狀態。
            // 不完整的尾行和 panic 後第一個非空行仍由下方逐行處理。
            let available = reader.buffer();
            if !panic_message && available.len() > previous_len {
                if let Some(end) = memchr::memrchr(b'\n', available) {
                    let lines = &available[..=end];
                    if memchr::memmem::find(lines, FAILED.as_bytes()).is_none()
                        && memchr::memmem::find(lines, PANIC.as_bytes()).is_none()
                    {
                        pem.observe(lines);
                        reader.consume(end + 1);
                    }
                }
            }
            previous_len = reader.buffer().len();
            bytes.clear();
            match Read::take(&mut reader, 64 * 1024).read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let mut sensitive = pem.observe(&bytes);
            if bytes.len() == 64 * 1024 && !bytes.ends_with(b"\n") {
                // Discard text, but keep recognizing PEM markers across buffers and lines.
                while let Ok(available) = reader.fill_buf() {
                    if available.is_empty() {
                        break;
                    }
                    let newline = memchr::memchr(b'\n', available);
                    let count = newline.map_or(available.len(), |index| index + 1);
                    sensitive |= pem.observe(&available[..count]);
                    reader.consume(count);
                    if newline.is_some() {
                        break;
                    }
                }
            }
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim();
            let is_test = line.starts_with("test ") && line.ends_with(FAILED);
            let is_panic = line.contains(PANIC);
            let message = panic_message && !line.is_empty();
            if (is_test || is_panic || message) && findings.len() < 20 {
                // 所有行都要追蹤 PEM 狀態，只為可能收錄的診斷建立遮蔽後的字串。
                let mut id = if sensitive {
                    "[REDACTED]".to_owned()
                } else {
                    crate::feedback::scrub_stream(line, environment, &launch.env, &mut None)
                };
                crate::feedback::truncate(&mut id, 512);
                let finding = Finding {
                    id,
                    disposition: thala_domain::evidence::FindingDisposition::Repair,
                };
                if !findings.contains(&finding) {
                    findings.push(finding);
                    if serde_json::to_vec(&findings).map_or(true, |bytes| bytes.len() > 2048) {
                        findings.pop();
                    }
                }
            }
            if !line.is_empty() {
                panic_message = is_panic && line.ends_with(':');
            }
        }
    }
}

fn plan_review_evidence(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    result: &JobResult,
) -> Option<Evidence> {
    use thala_domain::next_step::plan_review;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Payload {
        #[serde(default)]
        subject: Option<EvidenceSubject>,
        verdict: String,
        reason: String,
    }
    let plan = plan_review::plan_for_job(facts, job)?;
    let (_, planner) = plan_review::plan_for_stage(facts, &job.stage)?;
    if !matches!(launch.kind, thala_domain::job::LaunchKind::Harness)
        || !plan_review::independent(facts, &planner.agent_model, &job.agent_model)
    {
        return None;
    }
    let JobOutcome::Completed { payload } = &result.outcome else {
        return None;
    };
    // Missing is optional; explicit null or any supplied non-matching subject remains invalid.
    let supplied_subject = payload.get("subject");
    if supplied_subject.is_some_and(serde_json::Value::is_null) {
        return None;
    }
    let payload: Payload = serde_json::from_value(payload.clone()).ok()?;
    let subject = payload
        .subject
        .unwrap_or_else(|| plan_review::subject(&plan));
    if subject != plan_review::subject(&plan) || payload.reason.trim().is_empty() {
        return None;
    }
    let verdict = match payload.verdict.as_str() {
        "pass" => EvidenceVerdict::Pass,
        "fail" => EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: payload.reason,
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            }],
        },
        _ => return None,
    };
    Evidence::new(
        Evidence {
            id: EvidenceId::from(format!(
                "e-{}",
                &Digest::of(&(&job.r#ref, &subject, result.terminal_exit)).to_string()[..16]
            )),
            claim: job.claim.clone(),
            subject,
            producer: EvidenceProducer::Reviewer {
                round: job.r#ref.attempt,
            },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict,
            origin: job.r#ref.clone(),
            provenance: Provenance {
                agent_model: job.agent_model.clone(),
                persona: job.persona,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        },
        job.persona,
    )
    .ok()
}

pub(crate) fn build_evidence(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    result: &JobResult,
) -> Option<Evidence> {
    if !matches!(result.outcome, JobOutcome::Completed { .. })
        || job.persona == thala_domain::persona::Persona::Builder
    {
        return None;
    }
    if thala_domain::next_step::plan_review::plan_for_stage(facts, &job.stage).is_some() {
        return plan_review_evidence(facts, job, launch, result);
    }
    let (subject, candidate_origin, producer, required_surfaces, verdict) = match &launch.kind {
        thala_domain::job::LaunchKind::Gate { gate, .. } => {
            let (subject, surfaces, candidate_origin) = evidence_source(facts, job)?;
            let mut required = facts
                .gates
                .iter()
                .find(|definition| definition.identity() == *gate)
                .map(|definition| definition.evidence_surfaces.clone())?;
            // GS2（編排者 10-29）：ship candidate 的身分本身綁定 base，其 gate evidence 一律帶 Base 面
            // （integration 適用性要求 IntegrationTree 與 Base；只記 gate 宣告的面會無界重派 integration gate）。
            if matches!(subject, EvidenceSubject::ShipCandidate(_)) {
                required.insert(Surface::Base);
            }
            let required_surfaces = select_surfaces(&surfaces, &required)?;
            (
                subject,
                candidate_origin,
                EvidenceProducer::Gate { identity: *gate },
                required_surfaces,
                gate_verdict_from_exit(result.terminal_exit, Vec::new()),
            )
        }
        thala_domain::job::LaunchKind::Harness
            if job.persona == thala_domain::persona::Persona::Reviewer =>
        {
            let payload = match &result.outcome {
                JobOutcome::Completed { payload } => payload,
                JobOutcome::Failed(_) => return None,
            };
            let (subject, candidate_origin, required_surfaces, verdict) =
                if let Some(selection) = selection_evidence_source(facts, job, payload) {
                    let (subject, required_surfaces, candidate_origin, verdict) = selection?;
                    (subject, candidate_origin, required_surfaces, verdict)
                } else {
                    let findings = serde_json::from_value(payload.get("findings")?.clone()).ok()?;
                    let (subject, surfaces, candidate_origin) = evidence_source(facts, job)?;
                    let failed = job.input.candidate_input.as_ref().map_or(0, |candidate| {
                        thala_domain::review::failed_reviews(facts, candidate)
                    });
                    let findings = thala_domain::review::blocking_findings(findings, failed);
                    let required_surfaces = surfaces.surfaces.clone();
                    let verdict = if findings.is_empty() {
                        EvidenceVerdict::Pass
                    } else {
                        EvidenceVerdict::Fail { findings }
                    };
                    (subject, candidate_origin, required_surfaces, verdict)
                };
            (
                subject,
                candidate_origin,
                EvidenceProducer::Reviewer {
                    round: job.r#ref.attempt,
                },
                required_surfaces,
                verdict,
            )
        }
        _ => return None,
    };
    let criteria = match (&producer, selector_selection(facts, job)) {
        // M2 §6.4 第 2 點：selector evidence 的 criteria 為 SelectionContract.criteria 中對得到 spec 驗收標準者；
        // 對不到者略過（推導另記 SelectionCriterionUnmapped）。
        (EvidenceProducer::Reviewer { .. }, Some(selection)) => selection
            .criteria
            .iter()
            .filter(|criterion| {
                facts
                    .spec
                    .acceptance_criteria
                    .iter()
                    .any(|spec_criterion| &spec_criterion.id == *criterion)
            })
            .cloned()
            .collect(),
        (EvidenceProducer::Gate { identity }, _) => facts
            .gates
            .iter()
            .find(|gate| gate.identity() == *identity)
            .map(|gate| {
                facts
                    .spec
                    .acceptance_criteria
                    .iter()
                    .filter(|criterion| {
                        matches!(&criterion.verification, VerificationKind::MachineGate { gate: id } if id == &gate.id)
                    })
                    .map(|criterion| criterion.id.clone())
                    .collect()
            })?,
        (EvidenceProducer::Reviewer { .. }, None) => {
            let plan = facts.plan.as_ref()?;
            let stage = plan.stages.iter().find(|stage| {
                stage.id == job.stage
                    && stage.persona == job.persona
                    && stage.outputs.contains(&StageOutput::Review)
            })?;
            facts
                .spec
                .acceptance_criteria
                .iter()
                .filter(|criterion| {
                    matches!(criterion.verification, VerificationKind::Review { .. })
                        && matches!(
                            plan.acceptance_mapping.get(&criterion.id),
                            Some(AcceptanceProducer::Stage(stage_id)) if thala_domain::plan::review_stage_serves(&facts.workflow, stage_id, &stage.id)
                        )
                })
                .map(|criterion| criterion.id.clone())
                .collect()
        }
    };
    let id = EvidenceId::from(format!(
        "e-{}",
        &Digest::of(&(&job.r#ref, &subject, &producer, result.terminal_exit)).to_string()[..16]
    ));
    let value = Evidence {
        id,
        claim: job.claim.clone(),
        subject,
        producer,
        criteria,
        required_surfaces,
        verdict,
        origin: job.r#ref.clone(),
        provenance: Provenance {
            agent_model: job.agent_model.clone(),
            persona: job.persona,
            workflow_kind: facts.workflow.kind,
            candidate_origin,
        },
        freshness: None,
        accepted: true,
    };
    Evidence::new(value, job.persona).ok()
}

/// §10.4 第 2～3 點：從 reviewer 輸出的 quality 區塊解析並組建 review_quality 列。與 build_evidence
/// 的 reviewer 分支同條件（Harness + Reviewer + Completed）；quality 解析永不失敗（一律回 Missing），
/// 因此绝不改变 verdict 或让 harvest 失敗。builder 由受審 candidate 的 origin job 推得（查不到為
/// None）。recorded_seq 由 store 寫入時分配，這裡填 0。
fn build_reviewer_quality_record(
    jobs: &[Job],
    job: &Job,
    launch: &thala_domain::job::LaunchRecord,
    result: &JobResult,
    evidence: &Evidence,
    quality_prompt_revision: &str,
) -> Option<ReviewQualityRecord> {
    if !matches!(launch.kind, thala_domain::job::LaunchKind::Harness) {
        return None;
    }
    if evidence.provenance.persona != thala_domain::persona::Persona::Reviewer {
        return None;
    }
    let payload = match &result.outcome {
        JobOutcome::Completed { payload } => payload,
        _ => return None,
    };
    let capture = parse_quality_block(payload);
    Some(ReviewQualityRecord {
        evidence: evidence.id.clone(),
        claim: evidence.claim.clone(),
        stage: job.stage.clone(),
        reviewer: evidence.provenance.agent_model.clone(),
        builder: candidate_origin_builder(&evidence.provenance.candidate_origin, jobs),
        capture,
        prompt_revision: quality_prompt_revision.to_owned(),
        recorded_seq: Seq(0),
    })
}

/// 從 candidate origin job 的 JobRef 推得 builder agent＋model；在 jobs 查不到則為 None。
fn candidate_origin_builder(
    origin: &Option<thala_domain::candidate::CandidateOrigin>,
    jobs: &[Job],
) -> Option<AgentModel> {
    match origin {
        Some(thala_domain::candidate::CandidateOrigin::JobOutput(job_ref)) => jobs
            .iter()
            .find(|job| job.r#ref == *job_ref)
            .map(|job| job.agent_model.clone()),
        _ => None,
    }
}

fn evidence_source(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
) -> Option<(
    EvidenceSubject,
    SubjectSurfaces,
    Option<thala_domain::candidate::CandidateOrigin>,
)> {
    // job 依 claim 當下的 spec 執行。收取前若已提交新版，不能把結果算成新版的 evidence。
    let spec_digest = facts.spec.content_digest();
    if let Some(id) = &job.input.ship_candidate_input {
        let ship = facts.ship_candidates.iter().find(|ship| &ship.id == id)?;
        let candidate = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == ship.source)?;
        return Some((
            EvidenceSubject::ShipCandidate(id.clone()),
            ship.surfaces(candidate, spec_digest),
            Some(candidate.lineage.origin.clone()),
        ));
    }
    if let Some(id) = &job.input.candidate_input {
        let candidate = facts
            .candidates
            .iter()
            .find(|candidate| &candidate.id == id)?;
        return Some((
            EvidenceSubject::Candidate(id.clone()),
            candidate.surfaces(spec_digest),
            Some(candidate.lineage.origin.clone()),
        ));
    }
    None
}

/// GS1（編排者 10-29）：selector／comparison job 以 `StageInput::Spec` 派出，候選 candidate 只經 seed_inputs
/// 交給它（M2 §6.4 第 2、3 點），沒有 candidate／ship candidate 輸入。
fn spec_input_job(job: &Job) -> bool {
    job.input.candidate_input.is_none() && job.input.ship_candidate_input.is_none()
}

/// GS1：GenerateSelect 的 selector job（`SelectionContract.selector` stage）所屬的 selection 契約；其他 job 回 None。
pub(crate) fn selector_selection<'a>(
    facts: &'a thala_domain::facts::ClaimFacts,
    job: &Job,
) -> Option<&'a SelectionContract> {
    match (&facts.workflow.kind, &facts.workflow.params) {
        (WorkflowKind::GenerateSelect, KindParams::GenerateSelect { selection, .. })
            if job.stage.0 == selection.selector && spec_input_job(job) =>
        {
            Some(selection)
        }
        _ => None,
    }
}

/// GS1：selector job 的 seed（candidate id → BuildId）所指的 candidate；id 不在 seed_inputs 或 BuildId 不符回 None
/// （與 `evidence_admissible` 的 selector 路徑同一比對）。
pub(crate) fn selector_seed_candidate<'a>(
    facts: &'a thala_domain::facts::ClaimFacts,
    job: &Job,
    id: &str,
) -> Option<&'a Candidate> {
    let build = job.input.seed_inputs.get(id)?;
    facts.candidates.iter().find(|candidate| {
        candidate.id.as_ref() == id && BuildId::of_candidate(&candidate.identity).0 == *build
    })
}

/// GS1：CompareTournament 的 comparison job（plan 第一個輸出 Review 的 reviewer stage）seed 的 `left`／`right`
/// 兩端 candidate；其他 job 回 None。seed 的 BuildId 對不到唯一 candidate（本 claim、現行 spec、已採信）的一端為 None。
pub(crate) fn comparison_seed_pair<'a>(
    facts: &'a thala_domain::facts::ClaimFacts,
    job: &Job,
) -> Option<[Option<&'a Candidate>; 2]> {
    let stage = facts.plan.as_ref()?.stages.iter().find(|stage| {
        stage.persona == thala_domain::persona::Persona::Reviewer
            && stage.outputs.contains(&StageOutput::Review)
    })?;
    if !matches!(
        (&facts.workflow.kind, &facts.workflow.params),
        (
            WorkflowKind::CompareTournament,
            KindParams::CompareTournament { .. }
        )
    ) || job.stage != stage.id
        || !spec_input_job(job)
    {
        return None;
    }
    let side = |key: &str| {
        let build = job.input.seed_inputs.get(key)?;
        let mut matches = facts.candidates.iter().filter(|candidate| {
            candidate.claim == facts.claim.id
                && thala_domain::next_step::candidate_serves_spec(facts, candidate)
                && candidate.accepted.is_some()
                && BuildId::of_candidate(&candidate.identity).0 == *build
        });
        let candidate = matches.next()?;
        matches.next().is_none().then_some(candidate)
    };
    Some([side("left"), side("right")])
}

/// GS1（編排者 10-29 輸出契約）：selector／comparison job 的 evidence 來源。selector 的 payload 帶
/// `recommended: <CandidateId>` 且須在 seed_inputs 之內 → subject 為被推薦 candidate、verdict Pass；comparison 的
/// payload 帶 `preferred: <CandidateId>` 且須是 seed 的 left／right 之一 → subject 為 CandidatePair、verdict
/// Preferred。不是這兩種 job 回 None；payload 不合契約回 Some(None)，harvest 判 OutputInvalid。
#[allow(clippy::type_complexity)]
fn selection_evidence_source(
    facts: &thala_domain::facts::ClaimFacts,
    job: &Job,
    payload: &serde_json::Value,
) -> Option<
    Option<(
        EvidenceSubject,
        BTreeMap<Surface, Digest>,
        Option<CandidateOrigin>,
        EvidenceVerdict,
    )>,
> {
    let spec_digest = facts.spec.content_digest();
    if selector_selection(facts, job).is_some() {
        let recommended = payload
            .get("recommended")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| selector_seed_candidate(facts, job, id));
        return Some(recommended.map(|candidate| {
            (
                EvidenceSubject::Candidate(candidate.id.clone()),
                candidate.surfaces(spec_digest).surfaces,
                Some(candidate.lineage.origin.clone()),
                EvidenceVerdict::Pass,
            )
        }));
    }
    let [left, right] = comparison_seed_pair(facts, job)?;
    let preferred = payload.get("preferred").and_then(serde_json::Value::as_str);
    Some(left.zip(right).and_then(|(left, right)| {
        let winner = [left, right]
            .into_iter()
            .find(|candidate| Some(candidate.id.as_ref()) == preferred)?;
        let subject = EvidenceSubject::candidate_pair(left.id.clone(), right.id.clone()).ok()?;
        let (first, second) = if left.id < right.id {
            (left, right)
        } else {
            (right, left)
        };
        // 與 next_step 的 pair surfaces 同形：Spec，加上兩端皆為 Git 時依 pair 順序的 WorkDiff。
        let mut surfaces = BTreeMap::from([(Surface::Spec, spec_digest)]);
        if let (
            CandidateIdentity::Git {
                work_diff: first_diff,
                ..
            },
            CandidateIdentity::Git {
                work_diff: second_diff,
                ..
            },
        ) = (&first.identity, &second.identity)
        {
            surfaces.insert(Surface::WorkDiff, Digest::of(&(first_diff, second_diff)));
        }
        Some((
            subject,
            surfaces,
            None,
            EvidenceVerdict::Preferred {
                winner: winner.id.clone(),
            },
        ))
    }))
}

fn select_surfaces(
    surfaces: &SubjectSurfaces,
    required: &BTreeSet<thala_domain::candidate::Surface>,
) -> Option<BTreeMap<thala_domain::candidate::Surface, Digest>> {
    required
        .iter()
        .map(|surface| {
            surfaces
                .surfaces
                .get(surface)
                .copied()
                .map(|digest| (*surface, digest))
        })
        .collect()
}

struct StdoutQuota<'a> {
    launched_unix: u64,
    rollout: &'a [QuotaWindowRecord],
    harness: &'a str,
    stdout: &'a [u8],
    outcome: &'a JobOutcome,
    markers: &'a BTreeSet<thala_domain::agent::FailureMarker>,
    now: u64,
    weekly_ttl_secs: u64,
    retry_after_secs: Option<u64>,
}

#[allow(clippy::too_many_arguments)] // Collection time and launch lower bound have different semantics.
fn quota_after_job(
    facts: &thala_domain::facts::ClaimFacts,
    launch: &thala_domain::job::LaunchRecord,
    terminal: Option<&TerminalRecord>,
    result: &JobResult,
    now: u64,
    stdout: &[u8],
    weekly_ttl_secs: u64,
    launched_unix: u64,
) -> Option<SubscriptionAvailability> {
    if !matches!(launch.kind, thala_domain::job::LaunchKind::Harness) {
        return None;
    }
    // pi 的額度不寫 Quota snapshot，即使 stdout 帶有訂閱事件或 job 以額度錯誤結束。
    if launch.agent_model.harness == "pi" {
        return None;
    }
    let mut matches = facts
        .resources
        .subscriptions
        .iter()
        .filter(|availability| availability.agent_model == launch.agent_model);
    let previous = matches.next()?;
    // Job and launch identities do not carry the selected subscription, so writing to one of
    // several same-model subscriptions would attribute the provider result without evidence.
    if matches.next().is_some() {
        return None;
    }
    let markers = terminal
        .map(|record| record.failure_markers.clone())
        .unwrap_or_default();
    quota_snapshot_after_stdout(
        previous,
        &StdoutQuota {
            harness: &launch.agent_model.harness,
            stdout,
            outcome: &result.outcome,
            markers: &markers,
            now,
            weekly_ttl_secs,
            retry_after_secs: terminal.and_then(|record| record.rate_limit_retry_after_secs),
            launched_unix,
            rollout: terminal.map_or(&[], |record| record.quota_windows.as_slice()),
        },
    )
}

fn quota_snapshot_after_stdout(
    previous: &SubscriptionAvailability,
    observation: &StdoutQuota<'_>,
) -> Option<SubscriptionAvailability> {
    if observation.harness == "pi" {
        return None;
    }
    let mut base = if observation.rollout.is_empty() {
        previous.clone()
    } else {
        merge_quota_windows(
            previous,
            observation.rollout,
            observation.now,
            observation.weekly_ttl_secs,
        )
    };
    let mut has_window = !observation.rollout.is_empty();
    for value in json_values(observation.stdout) {
        let reliable = event_time(&value).is_some();
        for mut window in
            quota_windows_from_event(observation.harness, &value, observation.launched_unix)
        {
            if window.used_pct.is_none() {
                continue;
            }
            has_window = true;
            if !reliable {
                // No event clock: a concurrent job's launch time cannot order observations.
                // Until the current reset/expiry, only deplete and retain its expiry anchor.
                let current =
                    merge_quota_windows(&base, &[], observation.now, observation.weekly_ttl_secs);
                let (used, reset, observed) = match window.window {
                    QuotaWindowKind::Weekly => (
                        current.weekly_remaining_pct.map(|pct| 100 - pct),
                        current.weekly_reset_unix,
                        current.weekly_observed_unix,
                    ),
                    QuotaWindowKind::FiveHour => (
                        current
                            .five_hour_observed_unix
                            .filter(|_| {
                                current
                                    .five_hour_reset_unix
                                    .map_or(true, |reset| reset > observation.now)
                            })
                            .map(|_| if current.five_hour_exhausted { 100 } else { 0 }),
                        current.five_hour_reset_unix,
                        current.five_hour_observed_unix,
                    ),
                };
                // Even after TTL expiry, an untimed event cannot be ordered by launch.
                // Reuse the previous clock so depletion upgrades survive without renewing TTL.
                window.observed_unix = observed
                    .unwrap_or(window.observed_unix)
                    .max(window.observed_unix);
                if let Some(used) = used {
                    if window
                        .resets_at_unix
                        .is_some_and(|reset| reset <= observation.now)
                    {
                        continue;
                    }
                    window.used_pct = Some(used.max(window.used_pct.unwrap()));
                    window.resets_at_unix = reset;
                    window.observed_unix = observed.unwrap_or(window.observed_unix);
                }
            }
            base = merge_quota_windows(
                &base,
                &[window],
                observation.now,
                observation.weekly_ttl_secs,
            );
        }
    }
    match quota_from_observation(
        &base,
        observation.outcome,
        observation.markers,
        observation.now,
        observation.retry_after_secs,
        observation.weekly_ttl_secs,
    ) {
        Some(failed) => Some(failed),
        None if has_window && base != *previous => Some(base),
        None => None,
    }
}

#[cfg(test)]
fn read_job_stdout(runtime_dir: &Path) -> Vec<u8> {
    compact_job_events(&runtime_dir.join("stdout.log"), 0).unwrap()
}

// Only bounded, relevant observations survive; the total log length is unrestricted.
fn compact_job_events(path: &Path, fallback_time: u64) -> io::Result<Vec<u8>> {
    let mut retained = BTreeMap::<String, (u64, serde_json::Value)>::new();
    let mut pi_usage_events = 0_u64;
    stream_job_events(path, |value| {
        if !value.is_object() {
            return;
        }
        let time = event_time(&value).unwrap_or(fallback_time);
        for harness in ["codex", "claude", "pi", "agy"] {
            let job = thala_domain::job::JobRef {
                job: thala_domain::ids::JobId::from("observation"),
                attempt: 1,
            };
            let model = thala_domain::authorization::AgentModel {
                harness: harness.into(),
                model: String::new(),
            };
            if harness == "pi" {
                // pi 每次 API 呼叫各有一則 usage 事件；job usage 是總和，所以全部保留
                // （含欄位不合法者，讓總和判為不可觀測而不是少算）。
                if crate::agents::pi::is_usage_event(&value) {
                    retained.insert(
                        format!("usage:pi:{pi_usage_events:020}"),
                        (time, value.clone()),
                    );
                    pi_usage_events = pi_usage_events.saturating_add(1);
                }
            } else if usage_from_event(harness, &job, &model, &value).is_some() {
                retained.insert(format!("usage:{harness}"), (time, value.clone()));
            }
            for window in quota_windows_from_event(harness, &value, fallback_time) {
                // Preserve the strongest untimed observation separately from timed events.
                // Launch time is a lower bound, not an event ordering key.
                let reliable = event_time(&value).is_some();
                let key = format!("{harness}:{:?}:{reliable}", window.window);
                let rank = if reliable {
                    time
                } else {
                    u64::from(window.used_pct.unwrap_or(0))
                };
                if retained.get(&key).map_or(true, |(old, _)| rank >= *old) {
                    retained.insert(key, (rank, value.clone()));
                }
            }
        }
        if value.get("type").and_then(serde_json::Value::as_str) == Some("thread.started") {
            if let Some(id) = value.get("thread_id").and_then(serde_json::Value::as_str) {
                // Keep at most two identities: ambiguity is terminal for rollout attribution.
                let key = format!("thread:{id}");
                if retained
                    .keys()
                    .filter(|key| key.starts_with("thread:"))
                    .count()
                    < 2
                {
                    retained.insert(key, (time, value));
                }
            }
        }
    })?;
    let mut bytes = Vec::new();
    for (_, value) in retained.into_values() {
        serde_json::to_writer(&mut bytes, &value)
            .map_err(|error| invalid_data(&error.to_string()))?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

/// Called only by the wrapper while it still has job HOME access.
/// No transcript, identity, or credential bytes cross into the terminal observation.
pub(crate) fn rollout_quota_windows(
    runtime_dir: &Path,
    launch: &thala_domain::job::LaunchRecord,
    launched_unix: u64,
) -> Vec<QuotaWindowRecord> {
    if launch.agent_model.harness != "codex"
        || !matches!(launch.kind, thala_domain::job::LaunchKind::Harness)
    {
        return Vec::new();
    }
    match read_job_output(runtime_dir, launch, launched_unix) {
        Ok(bytes) => json_values(&bytes)
            .iter()
            .filter(|event| event_time(event).is_some())
            .flat_map(|event| quota_windows_from_event("codex", event, launched_unix))
            .collect(),
        Err(error) => {
            eprintln!("rollout quota 觀測無法讀取：{error}");
            Vec::new()
        }
    }
}

fn read_job_output(
    runtime_dir: &Path,
    launch: &thala_domain::job::LaunchRecord,
    launched_unix: u64,
) -> io::Result<Vec<u8>> {
    let mut stdout = compact_job_events(&runtime_dir.join("stdout.log"), launched_unix)?;
    if launch.agent_model.harness != "codex" {
        return Ok(stdout);
    }
    let ids: BTreeSet<_> = json_values(&stdout)
        .iter()
        .filter(|event| {
            event.get("type").and_then(serde_json::Value::as_str) == Some("thread.started")
        })
        .filter_map(|event| {
            event
                .get("thread_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    let Some(id) = ids.iter().next().filter(|_| ids.len() == 1) else {
        return Ok(stdout);
    };
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Ok(stdout);
    }
    let home = launch
        .env
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("CODEX_HOME"))
        .map(|(_, value)| std::path::PathBuf::from(value))
        .unwrap_or_else(|| Path::new(&launch.job_home).join(".codex"));
    if !home.is_absolute() {
        return Ok(stdout);
    }
    for ancestor in home.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        if let Ok(metadata) = fs::symlink_metadata(ancestor) {
            if metadata.file_type().is_symlink() {
                return Err(invalid_data("CODEX_HOME contains a symlink"));
            }
        }
    }
    let mut matching = Vec::new();
    collect_job_rollouts(&home.join("sessions"), id, 0, &mut matching)?;
    if matching.len() == 1 {
        stdout.extend(compact_job_events(&matching[0], launched_unix)?);
    }
    Ok(stdout)
}

fn collect_job_rollouts(
    directory: &Path,
    id: &str,
    depth: usize,
    matching: &mut Vec<std::path::PathBuf>,
) -> io::Result<()> {
    if depth > 4 || matching.len() > 1 {
        return Ok(());
    }
    match fs::symlink_metadata(directory) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Ok(_) => return Err(invalid_data("rollout directory is not a regular directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let suffix = format!("-{id}.jsonl");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_job_rollouts(&entry.path(), id, depth + 1, matching)?;
        } else if kind.is_file() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(&suffix) {
                matching.push(entry.path());
            }
        }
        if matching.len() > 1 {
            break;
        }
    }
    Ok(())
}

pub(crate) fn stream_job_events(
    path: &Path,
    mut visit: impl FnMut(serde_json::Value),
) -> io::Result<()> {
    use std::io::BufRead;
    let file = match open_job_stream(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(invalid_data("job output is not a regular file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if file.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(invalid_data("job output is a reparse point"));
        }
    }
    let mut reader = io::BufReader::new(file);
    let mut line = Vec::new();
    let mut pending = Vec::new();
    let mut oversized = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if !oversized && !line.is_empty() {
                visit_job_line(&line, &mut pending, &mut visit);
            }
            break;
        }
        let newline = buf.iter().position(|b| *b == b'\n');
        let count = newline.map_or(buf.len(), |i| i + 1);
        if line.len().saturating_add(count) > STDOUT_LIMIT {
            oversized = true;
            line.clear();
            pending.clear();
        }
        if !oversized {
            line.extend_from_slice(&buf[..count]);
        }
        reader.consume(count);
        if newline.is_some() {
            if !oversized {
                visit_job_line(&line, &mut pending, &mut visit);
            }
            line.clear();
            oversized = false;
        }
    }
    Ok(())
}

fn visit_job_line(line: &[u8], pending: &mut Vec<u8>, visit: &mut impl FnMut(serde_json::Value)) {
    // A JSONL event or a new pretty response starts at column zero. Recover there after a
    // truncated event; indented continuation lines may complete a bounded pretty response.
    if line.first() == Some(&b'{') {
        pending.clear();
    }
    if pending.len().saturating_add(line.len()) > STDOUT_LIMIT {
        pending.clear();
        return;
    }
    pending.extend_from_slice(line);
    match serde_json::from_slice(pending) {
        Ok(value) => {
            visit(value);
            pending.clear();
        }
        Err(error) if error.is_eof() => {}
        Err(_) => pending.clear(),
    }
}

fn open_job_stream(path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        // Anchoring a lookup requires search permission, not directory listing.
        // Core crosses root-owned 0711 parents in UID-separated deployments.
        let directory_flags = libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY;
        #[cfg(target_os = "linux")]
        let directory_flags = directory_flags | libc::O_PATH;
        let mut directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(directory_flags)
            .open(if path.is_absolute() { "/" } else { "." })?;
        let components = path.components().collect::<Vec<_>>();
        for (index, component) in components.iter().enumerate() {
            let name = match component {
                std::path::Component::Normal(name) => *name,
                std::path::Component::RootDir => continue,
                _ => return Err(invalid_data("job output path has a non-normal component")),
            };
            let last = index + 1 == components.len();
            // /proc/self/fd anchors each lookup to the directory handle already held. Only
            // that kernel-managed fd link is followed; O_NOFOLLOW rejects every job component.
            let anchored = Path::new("/proc/self/fd")
                .join(directory.as_raw_fd().to_string())
                .join(name);
            directory = fs::OpenOptions::new()
                .read(true)
                .custom_flags(if last {
                    libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK
                } else {
                    directory_flags
                })
                .open(anchored)?;
        }
        Ok(directory)
    }
    #[cfg(not(unix))]
    {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000);
        }
        options.open(path)
    }
}

// SP4 rollout timestamps are UTC RFC3339. Missing/unusable timestamps use launch time,
// never harvest time, so delayed collection cannot refresh an old quota observation.
fn event_time(value: &serde_json::Value) -> Option<u64> {
    let value = value.get("timestamp")?;
    unix_timestamp(value).or_else(|| utc_timestamp(value.as_str()?))
}

pub(crate) fn utc_timestamp(text: &str) -> Option<u64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let date = date
        .split('-')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let time = time
        .split('.')
        .next()?
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if date.len() != 3 || time.len() != 3 {
        return None;
    }
    let (year, month, day) = (date[0], date[1], date[2]);
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || time[0] > 23
        || time[1] > 59
        || time[2] > 59
    {
        return None;
    }
    let leap = |y: u64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let mut months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if leap(year) {
        months[1] = 29;
    }
    if day == 0 || day > months[(month - 1) as usize] {
        return None;
    }
    let days: u64 = (1970..year)
        .map(|y| if leap(y) { 366 } else { 365 })
        .sum::<u64>()
        + months[..(month - 1) as usize].iter().sum::<u64>()
        + day
        - 1;
    Some(days * 86400 + time[0] * 3600 + time[1] * 60 + time[2])
}

#[cfg(test)]
fn quota_windows_from_stdout(
    harness: &str,
    bytes: &[u8],
    observed_unix: u64,
) -> Vec<QuotaWindowRecord> {
    let mut windows = Vec::new();
    for value in json_values(bytes) {
        windows.extend(quota_windows_from_event(harness, &value, observed_unix));
    }
    windows
}

fn usage_from_stdout(
    harness: &str,
    job: &thala_domain::job::JobRef,
    agent_model: &thala_domain::authorization::AgentModel,
    bytes: &[u8],
) -> Option<UsageRecord> {
    if harness == "pi" {
        let usage = crate::agents::pi::sum_usage(&json_values(bytes))?;
        return Some(UsageRecord {
            job: job.clone(),
            agent_model: agent_model.clone(),
            source: UsageSourceKind::ApiResponse,
            input_tokens: usage.input,
            output_tokens: usage.output,
            cache_read_tokens: usage.cache_read,
            cache_write_tokens: usage.cache_write,
            cost_micros: None,
        });
    }
    let mut found = None;
    for value in json_values(bytes) {
        if let Some(usage) = usage_from_event(harness, job, agent_model, &value) {
            found = Some(usage);
        }
    }
    if found.is_none() {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) {
            found = usage_from_event(harness, job, agent_model, &value);
        }
    }
    found
}

fn json_values(bytes: &[u8]) -> Vec<serde_json::Value> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let line = trim_ascii(line);
            if line.is_empty() {
                None
            } else {
                serde_json::from_slice(line).ok()
            }
        })
        .collect()
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(start, |index| index + 1);
    &bytes[start..end]
}

fn quota_windows_from_event(
    harness: &str,
    value: &serde_json::Value,
    observed_unix: u64,
) -> Vec<QuotaWindowRecord> {
    let observed_unix = event_time(value).unwrap_or(observed_unix);
    match harness {
        "claude" => claude_quota_windows(value, observed_unix),
        "codex" => codex_quota_windows(value, observed_unix),
        _ => Vec::new(),
    }
}

fn claude_quota_windows(value: &serde_json::Value, observed_unix: u64) -> Vec<QuotaWindowRecord> {
    let Some(event) = claude_rate_limit_event(value) else {
        return Vec::new();
    };
    let Some(windows) = event.pointer("/rate_limit_info/unifiedWindows") else {
        return Vec::new();
    };
    let mut records = Vec::new();
    if let Some(window) = windows.get("seven_day") {
        push_claude_window(&mut records, QuotaWindowKind::Weekly, window, observed_unix);
    }
    if let Some(window) = windows.get("five_hour") {
        push_claude_window(
            &mut records,
            QuotaWindowKind::FiveHour,
            window,
            observed_unix,
        );
    }
    records
}

fn claude_rate_limit_event(value: &serde_json::Value) -> Option<&serde_json::Value> {
    if value.get("type").and_then(serde_json::Value::as_str) == Some("rate_limit_event") {
        return Some(value);
    }
    let payload = value.get("payload")?;
    (payload.get("type").and_then(serde_json::Value::as_str) == Some("rate_limit_event"))
        .then_some(payload)
}

fn push_claude_window(
    records: &mut Vec<QuotaWindowRecord>,
    kind: QuotaWindowKind,
    window: &serde_json::Value,
    observed_unix: u64,
) {
    let Some(used_pct) = utilization_pct(window) else {
        return;
    };
    records.push(QuotaWindowRecord {
        window: kind,
        used_pct: Some(used_pct),
        resets_at_unix: window.get("resetsAt").and_then(unix_timestamp),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix,
    });
}

fn codex_quota_windows(value: &serde_json::Value, observed_unix: u64) -> Vec<QuotaWindowRecord> {
    match named_codex_rate_limits(value) {
        Some(Some(limits)) => codex_windows_from_limits(limits, observed_unix),
        Some(None) => Vec::new(),
        None => Vec::new(),
    }
}

fn named_codex_rate_limits(value: &serde_json::Value) -> Option<Option<&serde_json::Value>> {
    if value.get("type").and_then(serde_json::Value::as_str) == Some("token_count") {
        return Some(object_field(value, "rate_limits"));
    }
    if value.get("type").and_then(serde_json::Value::as_str) == Some("event_msg") {
        let payload = value.get("payload")?;
        if payload.get("type").and_then(serde_json::Value::as_str) == Some("token_count") {
            return Some(object_field(payload, "rate_limits"));
        }
    }
    None
}

fn object_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    value.get(key).filter(|field| field.is_object())
}

fn codex_windows_from_limits(
    limits: &serde_json::Value,
    observed_unix: u64,
) -> Vec<QuotaWindowRecord> {
    if limits
        .get("limit_id")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|id| id != "codex")
    {
        return Vec::new();
    }
    let mut records = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(window) = limits.get(key).filter(|value| value.is_object()) else {
            continue;
        };
        let Some(kind) = codex_window_kind(window) else {
            continue;
        };
        let Some(used_pct) = used_percent(window) else {
            continue;
        };
        records.push(QuotaWindowRecord {
            window: kind,
            used_pct: Some(used_pct),
            resets_at_unix: window.get("resets_at").and_then(unix_timestamp),
            source: QuotaSourceKind::RealJobEvent,
            observed_unix,
        });
    }
    records
}

fn codex_window_kind(window: &serde_json::Value) -> Option<QuotaWindowKind> {
    match nonneg_u64(window.get("window_minutes")?)? {
        10_080 => Some(QuotaWindowKind::Weekly),
        300 => Some(QuotaWindowKind::FiveHour),
        _ => None,
    }
}

fn utilization_pct(window: &serde_json::Value) -> Option<u8> {
    let number = window.get("utilization")?.as_f64()?;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    percent_u8(number * 100.0)
}

fn used_percent(window: &serde_json::Value) -> Option<u8> {
    percent_u8(window.get("used_percent")?.as_f64()?)
}

fn percent_u8(number: f64) -> Option<u8> {
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    let rounded = number.round();
    if !rounded.is_finite() {
        return None;
    }
    Some(rounded.min(100.0) as u8)
}

fn unix_timestamp(value: &serde_json::Value) -> Option<u64> {
    if let Some(number) = value.as_u64() {
        return Some(number);
    }
    if let Some(number) = value.as_i64() {
        return u64::try_from(number).ok();
    }
    if let Some(number) = value.as_f64() {
        if number.is_finite() && number >= 0.0 && number <= u64::MAX as f64 {
            return Some(number.trunc() as u64);
        }
        return None;
    }
    value.as_str().and_then(|text| text.parse().ok())
}

fn usage_from_event(
    harness: &str,
    job: &thala_domain::job::JobRef,
    agent_model: &thala_domain::authorization::AgentModel,
    value: &serde_json::Value,
) -> Option<UsageRecord> {
    let (source, usage) = match harness {
        "pi" => (UsageSourceKind::ApiResponse, pi_usage(value)?),
        "agy" => {
            if value.get("event")?.as_str()? != "result" {
                return None;
            }
            let usage = value.pointer("/result/usage")?;
            if usage.get("input_tokens").is_none() && usage.get("output_tokens").is_none() {
                return None;
            }
            (
                UsageSourceKind::HarnessEvents,
                (
                    token_field(usage, "input_tokens")?,
                    token_field(usage, "output_tokens")?,
                    token_field(usage, "cache_read_tokens")?,
                    0,
                    None,
                ),
            )
        }
        "claude" => (
            UsageSourceKind::HarnessEvents,
            claude_or_codex_usage(value, "result", true)?,
        ),
        "codex" => (
            UsageSourceKind::HarnessEvents,
            claude_or_codex_usage(value, "turn.completed", false)?,
        ),
        _ => return None,
    };
    Some(UsageRecord {
        job: job.clone(),
        agent_model: agent_model.clone(),
        source,
        input_tokens: usage.0,
        output_tokens: usage.1,
        cache_read_tokens: usage.2,
        cache_write_tokens: usage.3,
        cost_micros: usage.4,
    })
}

/// 單一 pi usage 事件；job 層的總和由 `usage_from_stdout` 以 `pi::sum_usage` 計算。
fn pi_usage(value: &serde_json::Value) -> Option<(u64, u64, u64, u64, Option<u64>)> {
    let usage = crate::agents::pi::parse_usage_event(value)?;
    Some((
        usage.input,
        usage.output,
        usage.cache_read,
        usage.cache_write,
        None,
    ))
}

fn claude_or_codex_usage(
    value: &serde_json::Value,
    event_type: &str,
    claude: bool,
) -> Option<(u64, u64, u64, u64, Option<u64>)> {
    let event = typed_event(value, event_type)?;
    let usage = event.get("usage")?;
    let (input_key, output_key) = ("input_tokens", "output_tokens");
    if usage.get(input_key).is_none() && usage.get(output_key).is_none() {
        return None;
    }
    let input = token_field(usage, input_key)?;
    let output = token_field(usage, output_key)?;
    let (input, cache_read, cache_write) = if claude {
        (
            input,
            token_field(usage, "cache_read_input_tokens")?,
            token_field(usage, "cache_creation_input_tokens")?,
        )
    } else {
        // Codex 的 input_tokens 已包含快取讀取。分開記錄，總量不變。
        let cached = token_field(usage, "cached_input_tokens")?.min(input);
        (input - cached, cached, 0)
    };
    Some((input, output, cache_read, cache_write, cost_micros(event)))
}

fn typed_event<'a>(
    value: &'a serde_json::Value,
    event_type: &str,
) -> Option<&'a serde_json::Value> {
    if value.get("type").and_then(serde_json::Value::as_str) == Some(event_type) {
        return Some(value);
    }
    let payload = value.get("payload")?;
    (payload.get("type").and_then(serde_json::Value::as_str) == Some(event_type)).then_some(payload)
}

fn token_field(usage: &serde_json::Value, key: &str) -> Option<u64> {
    match usage.get(key) {
        None => Some(0),
        Some(value) => nonneg_u64(value),
    }
}

fn nonneg_u64(value: &serde_json::Value) -> Option<u64> {
    if let Some(number) = value.as_u64() {
        return Some(number);
    }
    if let Some(number) = value.as_i64() {
        return u64::try_from(number).ok();
    }
    let number = value.as_f64()?;
    if number.is_finite() && number >= 0.0 && number.fract() == 0.0 && number <= u64::MAX as f64 {
        Some(number as u64)
    } else {
        None
    }
}

fn cost_micros(event: &serde_json::Value) -> Option<u64> {
    let usd = event.get("total_cost_usd")?.as_f64()?;
    if !usd.is_finite() || usd < 0.0 {
        return None;
    }
    let micros = (usd * 1_000_000.0).round();
    if !micros.is_finite() || micros > u64::MAX as f64 {
        return None;
    }
    Some(micros as u64)
}

fn quota_from_observation(
    previous: &SubscriptionAvailability,
    outcome: &JobOutcome,
    markers: &BTreeSet<thala_domain::agent::FailureMarker>,
    observed_unix: u64,
    retry_after_secs: Option<u64>,
    weekly_ttl_secs: u64,
) -> Option<SubscriptionAvailability> {
    use thala_domain::agent::FailureMarker;
    // The M3 projection resets both windows. WP7 projects only the failed dimension.
    let (window, used_pct) = match outcome {
        JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted) => (QuotaWindowKind::Weekly, 100),
        JobOutcome::Failed(FailureClass::WeeklyQuotaLow) => (
            QuotaWindowKind::Weekly,
            previous
                .weekly_remaining_pct
                .map_or(91, |pct| (100 - pct).max(91)),
        ),
        JobOutcome::Failed(FailureClass::ModelUnavailable)
            if markers.contains(&FailureMarker::FiveHourExhausted) =>
        {
            (QuotaWindowKind::FiveHour, 100)
        }
        // F-COP4（審查 #3）：429 後卡住的 job 會被 wrapper 逾時，job 分類仍為 Timeout；
        // 限流冷卻只看 marker，與 RateLimited 同一投影（classify_failure 不改）。
        // 審查 #2：Timeout 投影冷卻只限 copilot；其他 harness 的 Timeout 維持 M4 行為（不投影）。
        JobOutcome::Failed(FailureClass::RateLimited | FailureClass::Timeout)
            if markers.contains(&FailureMarker::RateLimited)
                && (matches!(outcome, JobOutcome::Failed(FailureClass::RateLimited))
                    || previous.agent_model.harness == "copilot") =>
        {
            let mut updated = merge_quota_windows(previous, &[], observed_unix, weekly_ttl_secs);
            let retry = retry_after_secs.unwrap_or(3600);
            updated.rate_limited_retry_after_secs = Some(retry);
            updated.observed_unix = Some(observed_unix);
            let deadline = observed_unix.saturating_add(retry);
            updated.valid_until_unix = Some(
                updated
                    .valid_until_unix
                    .map_or(deadline, |quota| quota.min(deadline)),
            );
            return Some(updated);
        }
        _ => return None,
    };
    let reset = match window {
        QuotaWindowKind::Weekly => previous.weekly_reset_unix,
        QuotaWindowKind::FiveHour => previous.five_hour_reset_unix,
    }
    .filter(|reset| *reset > observed_unix);
    Some(merge_quota_windows(
        previous,
        &[QuotaWindowRecord {
            window,
            used_pct: Some(used_pct),
            resets_at_unix: reset,
            source: QuotaSourceKind::RealJobEvent,
            observed_unix,
        }],
        observed_unix,
        weekly_ttl_secs,
    ))
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn store_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thala_domain::agent::BuildInputKind;
    use thala_domain::agent::SkillSupport;
    use thala_domain::authorization::AgentModel;
    use thala_domain::candidate::CandidateOrigin;
    use thala_domain::evidence::{EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance};
    use thala_domain::evidence::{QualityCaptureKind, QualityMissingReason};
    use thala_domain::ids::ReservationId;
    use thala_domain::ids::{CandidateId, ClaimId, JobId, StageId};
    use thala_domain::job::JobRef;
    use thala_domain::job::{InputManifest, LaunchKind, LaunchRecord};
    use thala_domain::job::{JobState, Shell};
    use thala_domain::persona::Persona;
    use thala_domain::workflow::WorkflowKind;

    #[test]
    fn planner_failure_codes_preserve_messages_and_io_kind() {
        let job = JobRef {
            job: JobId::from("planner"),
            attempt: 2,
        };
        for (code, cause, reason) in [
            (
                PlannerPlanErrorCode::PayloadMissing,
                PlannerAdoptionCause::Parse,
                "payload_missing",
            ),
            (
                PlannerPlanErrorCode::PayloadNotObject,
                PlannerAdoptionCause::Parse,
                "payload_not_object",
            ),
            (
                PlannerPlanErrorCode::PlanParseFailed,
                PlannerAdoptionCause::Parse,
                "plan_parse_failed",
            ),
            (
                PlannerPlanErrorCode::PlanClaimMismatch,
                PlannerAdoptionCause::Validation,
                "plan_claim_mismatch",
            ),
        ] {
            let error = PlannerPlanError {
                job: job.clone(),
                code,
            };
            let expected = format!("planner job planner@2: {reason}");
            assert_eq!(error.to_string(), expected);
            let failure: PlannerAdoptionFailure = error.into();
            assert_eq!(failure.cause, cause);
            assert_eq!(failure.job, Some(job.clone()));
            let io_error: io::Error = failure.into();
            assert_eq!(io_error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(io_error.to_string(), expected);
        }
    }

    #[test]
    fn planner_facts_failure_has_no_job() {
        let connection = Connection::open_in_memory().unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .arg("init")
            .arg(dir.path())
            .status()
            .unwrap()
            .success());
        let git = thala_git::cli::GitCli::open(dir.path()).unwrap();
        let failure =
            resume_planner_adoptions(&connection, &git, &ClaimId::from("missing")).unwrap_err();
        assert!(matches!(failure, PlannerResumeError::Facts(_)));
    }

    fn m5_t0_pfix_worktree_observation_fixture() -> (Connection, LaunchRecord) {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("
            CREATE TABLE claims(claim_id TEXT, repo TEXT);
            CREATE TABLE jobs(job_id TEXT, attempt INTEGER, created_seq INTEGER,
                              launch_pending_seq INTEGER, claim_id TEXT);
            CREATE TABLE process_tree_exits(job_id TEXT, attempt INTEGER, observed_seq INTEGER);
            CREATE TABLE budget_ledger(job_id TEXT, attempt INTEGER, kind TEXT, seq INTEGER);
            CREATE TABLE sequence(name TEXT, next INTEGER);
            CREATE TABLE worktrees(path TEXT, created_seq INTEGER, deleted_seq INTEGER, claim_id TEXT);
            INSERT INTO claims VALUES('current-claim', 'example/current');
            INSERT INTO claims VALUES('concurrent-claim', 'example/current');
            INSERT INTO claims VALUES('other-repo-claim', 'example/other');
            INSERT INTO jobs VALUES('current', 1, 10, 20, 'current-claim');
            INSERT INTO process_tree_exits VALUES('current', 1, 30);
            INSERT INTO budget_ledger VALUES('current', 1, 'bind', 20);
            INSERT INTO sequence VALUES('facts', 100);
        ").unwrap();
        let (_, mut launch, _) = reviewer_scenario("current-claim", serde_json::Value::Null);
        launch.job = JobRef {
            job: JobId::from("current"),
            attempt: 1,
        };
        launch.persona = Persona::Builder;
        launch.launch_commit = Some("launch".into());
        (connection, launch)
    }

    fn m5_t0_pfix_worktree_violation(
        connection: &Connection,
        launch: &LaunchRecord,
        path: &str,
    ) -> Option<FailureClass> {
        let registered = registered_worktrees_for_job(connection, &launch.job, |path| {
            Ok(Path::new(path).exists())
        })
        .unwrap();
        let check = thala_domain::job::WorkspaceCheckFacts {
            head_branch: None,
            head_commit: Some("builder-output".into()),
            head_descends_from_launch: true,
            registered_branch: None,
            // Match harvest's normalization of wrapper observations on Windows.
            worktrees_after: BTreeSet::from([comparable_worktree_path(path)]),
            seed_digests_after: BTreeMap::new(),
        };
        thala_domain::agent::workspace_violation(launch, Some(&check), &registered)
    }

    #[test]
    fn m5_t0_pfix_concurrent_claim_worktree_registered_during_job_is_accepted() {
        let (connection, launch) = m5_t0_pfix_worktree_observation_fixture();
        connection
            .execute(
                "INSERT INTO worktrees VALUES(?1, 25, NULL, 'concurrent-claim')",
                ["peer"],
            )
            .unwrap();
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, "peer"),
            None
        );
    }

    #[test]
    fn m5_t0_pfix_deleted_after_observation_still_present_at_harvest_is_accepted() {
        let (connection, launch) = m5_t0_pfix_worktree_observation_fixture();
        let worktree = tempfile::tempdir().unwrap();
        let path = worktree.path().to_str().unwrap();
        connection
            .execute(
                "INSERT INTO worktrees VALUES(?1, 25, 35, 'concurrent-claim')",
                [path],
            )
            .unwrap();
        assert!(
            worktree.path().exists(),
            "Deleted is persisted before physical removal"
        );
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, path),
            None
        );
    }

    #[test]
    fn m5_t0_pfix_unregistered_worktree_is_branch_mutation() {
        let (connection, launch) = m5_t0_pfix_worktree_observation_fixture();
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, "unregistered"),
            Some(FailureClass::BranchMutation)
        );
    }

    #[test]
    fn m5_t0_pfix_other_repo_registration_is_branch_mutation() {
        let (connection, launch) = m5_t0_pfix_worktree_observation_fixture();
        connection
            .execute(
                "INSERT INTO worktrees VALUES(?1, 25, NULL, 'other-repo-claim')",
                ["peer"],
            )
            .unwrap();
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, "peer"),
            Some(FailureClass::BranchMutation)
        );
    }

    #[test]
    fn m5_t0_pfix_registration_after_observation_is_branch_mutation() {
        let (connection, launch) = m5_t0_pfix_worktree_observation_fixture();
        connection
            .execute(
                "INSERT INTO worktrees VALUES(?1, 31, NULL, 'concurrent-claim')",
                ["peer"],
            )
            .unwrap();
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, "peer"),
            Some(FailureClass::BranchMutation)
        );
        // The same registration is valid for a later observation; harvest's current seq=99
        // must never replace the durable exit observation at seq=30.
        connection
            .execute("UPDATE process_tree_exits SET observed_seq = 32", [])
            .unwrap();
        assert_eq!(
            m5_t0_pfix_worktree_violation(&connection, &launch, "peer"),
            None
        );
    }

    #[test]
    fn c6_subset_historical_worktree_recreated_after_launch_is_not_registered() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("
            CREATE TABLE claims(claim_id TEXT, repo TEXT);
            CREATE TABLE jobs(job_id TEXT, attempt INTEGER, created_seq INTEGER, launch_pending_seq INTEGER, claim_id TEXT);
            CREATE TABLE process_tree_exits(job_id TEXT, attempt INTEGER, observed_seq INTEGER);
            CREATE TABLE budget_ledger(job_id TEXT, attempt INTEGER, kind TEXT, seq INTEGER);
            CREATE TABLE sequence(name TEXT, next INTEGER);
            CREATE TABLE worktrees(path TEXT, created_seq INTEGER, deleted_seq INTEGER, claim_id TEXT);
            INSERT INTO claims VALUES('current-claim', 'example/current');
            INSERT INTO jobs VALUES('current', 1, 10, 20, 'current-claim');
            INSERT INTO process_tree_exits VALUES('current', 1, 30);
            INSERT INTO budget_ledger VALUES('current', 1, 'bind', 20);
            INSERT INTO sequence VALUES('facts', 100);
            INSERT INTO worktrees VALUES('historical-recreated', 2, 15, 'current-claim');
            INSERT INTO worktrees VALUES('deleted-while-ready', 11, 19, 'current-claim');
            INSERT INTO worktrees VALUES('overlapping', 12, NULL, 'current-claim');
            INSERT INTO worktrees VALUES('cleaned-after-observation', 22, 35, 'current-claim');
            INSERT INTO worktrees VALUES('cleaned-during-job', 21, 25, 'current-claim');
            INSERT INTO worktrees VALUES('created-after-observation', 31, NULL, 'current-claim');
        ").unwrap();
        let job = JobRef {
            job: JobId::from("current"),
            attempt: 1,
        };
        // When deleted worktrees have already been cleaned up and are absent at harvest time,
        // they are recognized as legitimate transient worktrees and accepted.
        let registered_absent =
            registered_worktrees_for_job(&connection, &job, |_| Ok(false)).unwrap();
        assert!(
            !registered_absent.contains("historical-recreated"),
            "{registered_absent:?}"
        );
        assert!(
            !registered_absent.contains("deleted-while-ready"),
            "{registered_absent:?}"
        );
        assert!(
            !registered_absent.contains("created-after-observation"),
            "{registered_absent:?}"
        );
        for path in [
            "overlapping",
            "cleaned-after-observation",
            "cleaned-during-job",
        ] {
            assert!(registered_absent.contains(path), "{registered_absent:?}");
        }
        connection
            .execute("UPDATE jobs SET launch_pending_seq = NULL", [])
            .unwrap();
        assert_eq!(
            registered_worktrees_for_job(&connection, &job, |_| Ok(false)).unwrap(),
            registered_absent,
            "a direct launch must use its Bind boundary, not Ready creation"
        );

        use thala_domain::job::{
            JobIsolation, LaunchKind, LaunchRecord, Shell, WorkspaceCheckFacts,
        };
        let launch = LaunchRecord {
            format_version: 1,
            job: job.clone(),
            claim: ClaimId::from("current-claim"),
            stage: thala_domain::ids::StageId::from("unit-gate"),
            persona: Persona::Reviewer,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "fixture".into(),
            },
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: Digest::of(&"stage"),
            input_manifest_digest: Digest::of(&"input"),
            skill_list_digest: Digest::of(&"skills"),
            materialized_skills: Vec::new(),
            skill_mount: "skills".into(),
            runtime_instance_id: "instance".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: "home".into(),
            argv: Vec::new(),
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };

        // When `cleaned-during-job` still exists at harvest, it must NOT be registered -> BranchMutation
        let registered_during_present =
            registered_worktrees_for_job(&connection, &job, |p| Ok(p == "cleaned-during-job"))
                .unwrap();
        assert!(!registered_during_present.contains("cleaned-during-job"));
        assert!(registered_during_present.contains("overlapping"));

        let check_during = WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::from(["cleaned-during-job".into()]),
            seed_digests_after: BTreeMap::new(),
        };
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_during),
                &registered_during_present
            ),
            Some(FailureClass::BranchMutation)
        );
        // But if `cleaned-during-job` is absent at harvest, it is accepted (transient worktree cleaned up by Thala)
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_during),
                &registered_absent
            ),
            None
        );

        // R31: registration live at exit observation is accepted even while cleanup is pending.
        let registered_after_present = registered_worktrees_for_job(&connection, &job, |p| {
            Ok(p == "cleaned-after-observation")
        })
        .unwrap();
        assert!(registered_after_present.contains("cleaned-after-observation"));
        let check_after = WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::from(["cleaned-after-observation".into()]),
            seed_digests_after: BTreeMap::new(),
        };
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_after),
                &registered_after_present
            ),
            None
        );
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_after),
                &registered_absent
            ),
            None
        );

        // Counterexample 2: Inspection failure fails closed (returns Err)
        let inspection_err = registered_worktrees_for_job(&connection, &job, |_| {
            Err(std::io::Error::other("git worktree list failed"))
        });
        assert!(inspection_err.is_err());

        // Counterexample 3: Historical worktree deleted before launch is never authorized, even if absent
        let check_historical = WorkspaceCheckFacts {
            head_branch: None,
            head_commit: None,
            head_descends_from_launch: true,
            registered_branch: None,
            worktrees_after: BTreeSet::from(["historical-recreated".into()]),
            seed_digests_after: BTreeMap::new(),
        };
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_historical),
                &registered_absent
            ),
            Some(FailureClass::BranchMutation)
        );
        connection
            .execute(
                "INSERT INTO worktrees VALUES('historical-recreated', 23, NULL, 'current-claim')",
                [],
            )
            .unwrap();
        assert!(
            registered_worktrees_for_job(&connection, &job, |_| Ok(false))
                .unwrap()
                .contains("historical-recreated")
        );
        assert_eq!(
            thala_domain::agent::workspace_violation(
                &launch,
                Some(&check_historical),
                &registered_worktrees_for_job(&connection, &job, |_| Ok(false)).unwrap()
            ),
            None
        );
    }

    #[test]
    fn m3_wp10_r12_conflict_builder_output_is_accepted_with_conflict_resolution_lineage() {
        use thala_domain::candidate::{Candidate, CandidateIdentity};
        use thala_domain::ids::{CommitId, JobId, Seq, TreeId, WorkDiffId};
        use thala_domain::ship_candidate::{
            ConflictHunk, ConflictInfo, MergeStrategy, ShipCandidate, TargetTip,
        };
        use thala_testkit::builders::ClaimFactsBuilder;

        let mut facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("wp10-r12-conflict-source", "T0")
            .build();
        let source = facts.candidates[0].clone();
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T1"),
            },
            MergeStrategy::MergeCommit,
            TreeId::from("conflict-result-tree"),
            Some(ConflictInfo {
                hunks: vec![ConflictHunk {
                    file: "source.rs".into(),
                    start: 1,
                    end: 5,
                }],
            }),
            Seq(100),
        );
        facts.ship_candidates.push(ship.clone());
        let job = JobRef {
            job: JobId::from("wp10-r12-conflict-builder"),
            attempt: 1,
        };

        let lineage = builder_candidate_lineage(&facts, Some(&ship.id), &job)
            .expect("persisted conflicting ship has a source candidate");
        let candidate = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolved-result-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("resolved-work-diff"),
            },
            facts.spec.version,
            lineage,
            Some(
                AcceptanceRecord::new(
                    Some(job.clone()),
                    None,
                    Seq(101),
                    CandidateChecks {
                        commit_exists: true,
                        lineage_ok: true,
                        within_allowed_scope: true,
                        branch_rules_ok: true,
                        terminal_collected: true,
                    },
                )
                .expect("accepted conflict builder result has one producer"),
            ),
        );

        assert_eq!(candidate.accepted.as_ref().unwrap().by_job, Some(job));
        assert_eq!(candidate.lineage.parent, Some(source.id.clone()));
        assert_eq!(
            candidate.lineage.origin,
            CandidateOrigin::ConflictResolution {
                from: source.id,
                ship_candidate: ship.id,
            }
        );
    }

    #[test]
    fn c4_379_gate_nonzero_exit_is_completed_with_fail_verdict() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::candidate::CandidateIdentity;
        use thala_domain::ids::{BuildId, JobId, ReservationId, StageId};
        use thala_domain::job::{
            InputManifest, JobIsolation, JobRef, JobResult, JobResultBinding, JobState, LaunchKind,
            LaunchRecord, Shell,
        };
        use thala_domain::persona::Persona;
        use thala_testkit::builders::ClaimFactsBuilder;

        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("core-harvest-gate", "T0")
            .build();
        let candidate = facts.candidates.first().expect("fixture candidate");
        if !matches!(&candidate.identity, CandidateIdentity::Git { .. }) {
            panic!("fixture candidate is a Git candidate");
        }
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .expect("fixture unit gate stage")
            .clone();
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.id.as_ref() == "unit")
            .expect("fixture unit gate")
            .clone();
        let job_ref = JobRef {
            job: JobId::from("job-core-gate-verdict"),
            attempt: 1,
        };
        let model = AgentModel::local_gate();
        let input = InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: stage.required_skill_digests.clone(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(candidate.id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: Some(BuildId::of_candidate(&candidate.identity)),
            child_inputs: BTreeMap::new(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: Persona::Reviewer,
            agent_model: model.clone(),
            shell: if cfg!(windows) {
                Shell::PowerShell
            } else {
                Shell::Bash
            },
            stage_contract_digest: stage.contract_digest(),
            input: input.clone(),
            reservation: ReservationId::from("reservation-core-gate-verdict"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let launch = LaunchRecord {
            format_version: 1,
            job: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id,
            persona: Persona::Reviewer,
            kind: LaunchKind::Gate {
                gate: gate.identity(),
                command: "false; echo done".into(),
                required_environment: gate.required_environment.clone(),
                runner: None,
            },
            agent_model: model.clone(),
            shell: job.shell,
            shell_program: if cfg!(windows) { "pwsh" } else { "bash" }.into(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            skill_list_digest: input.skill_list_digest,
            materialized_skills: Vec::new(),
            skill_mount: "skills".into(),
            runtime_instance_id: "ri-core-gate-verdict".into(),
            nonce: "nonce-core-gate-verdict".into(),
            isolation: JobIsolation::SameUidOptIn,
            worktree_path: Some("worktree".into()),
            job_home: "home".into(),
            argv: Vec::new(),
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: Some(BuildInputKind::CurrentCandidate),
        };
        let result = JobResult {
            binding: JobResultBinding {
                job: job_ref,
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: input.digest(),
                runtime_instance_id: launch.runtime_instance_id.clone(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(1),
        };

        let evidence = build_evidence(&facts, &job, &launch, &result)
            .expect("completed local gate result produces evidence");
        assert!(matches!(result.outcome, JobOutcome::Completed { .. }));
        assert!(matches!(
            evidence.verdict,
            EvidenceVerdict::Fail { ref findings } if findings.is_empty()
        ));
    }

    #[test]
    fn c4_379_unrepresentable_harvest_evidence_becomes_output_invalid_without_evidence() {
        let job = JobRef {
            job: JobId::from("job-harvest-test"),
            attempt: 1,
        };
        let result: JobResult = serde_json::from_value(serde_json::json!({
            "binding": {
                "job": job,
                "stage_contract_digest": Digest::of(&"contract"),
                "input_manifest_digest": Digest::of(&"input"),
                "runtime_instance_id": "ri-test",
                "resolved_agent_model": {"harness": "codex", "model": "m-a"},
                "actual_build": null
            },
            "outcome": {"completed": {"payload": null}},
            "used_skills": [],
            "result_seq": 0,
            "terminal_exit": 0
        }))
        .expect("valid initial result");
        let evidence = Evidence {
            id: EvidenceId::from("e-invalid-shape"),
            claim: ClaimId::from("claim-harvest-test"),
            subject: EvidenceSubject::CandidatePair {
                left: CandidateId::from("candidate-a"),
                right: CandidateId::from("candidate-b"),
            },
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::new(),
            verdict: EvidenceVerdict::Pass,
            origin: job,
            provenance: Provenance {
                agent_model: AgentModel {
                    harness: "codex".into(),
                    model: "m-a".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: Some(CandidateOrigin::Imported),
            },
            freshness: None,
            accepted: true,
        };

        let (result, evidence) = prepare_harvest_evidence(result, Some(evidence));

        assert_eq!(
            result.outcome,
            JobOutcome::Failed(FailureClass::OutputInvalid)
        );
        assert!(evidence.is_none());
    }

    #[test]
    fn m3_wp5_baseline_digest_error_is_a_tracked_mismatch() {
        let expected = Some(Digest::of(&"trusted baseline"));

        assert!(!baseline_digest_matches(
            expected,
            Err(io::Error::other("baseline digest unavailable")),
        ));
        assert!(baseline_digest_matches(
            None,
            Err(io::Error::other("unused"))
        ));
    }

    #[test]
    fn f_a9_harvest_quota_observation_uses_terminal_markers_and_retry_after() {
        let previous = thala_domain::resource::SubscriptionAvailability {
            subscription: "codex".into(),
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "m-test".into(),
            },
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        let mut markers = BTreeSet::new();
        markers.insert(thala_domain::agent::FailureMarker::RateLimited);

        let updated = quota_from_observation(
            &previous,
            &JobOutcome::Failed(FailureClass::RateLimited),
            &markers,
            1_000,
            Some(30),
            21600,
        )
        .expect("rate-limit marker updates quota");

        assert_eq!(updated.rate_limited_retry_after_secs, Some(30));
        assert_eq!(updated.observed_unix, Some(1_000));
        assert_eq!(updated.valid_until_unix, Some(1_030));
    }

    #[test]
    fn s17_1_timeout_with_rate_limit_marker_projects_cooldown_without_changing_class() {
        // 審查 #3（F-COP4）：wrapper 逾時的 job 分類仍為 Timeout，但 429 marker 必須寫入限流冷卻；
        // 沒有 429 marker 的逾時不得投影冷卻。
        let previous = thala_domain::resource::SubscriptionAvailability {
            subscription: "copilot".into(),
            agent_model: AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        let mut rate_limited = BTreeSet::new();
        rate_limited.insert(thala_domain::agent::FailureMarker::RateLimited);
        let updated = quota_from_observation(
            &previous,
            &JobOutcome::Failed(FailureClass::Timeout),
            &rate_limited,
            1_000,
            None,
            21600,
        )
        .expect("429 marker on a timed-out job projects a cooldown");
        assert_eq!(updated.rate_limited_retry_after_secs, Some(3600));
        assert_eq!(updated.observed_unix, Some(1_000));
        assert_eq!(updated.valid_until_unix, Some(4_600));

        let mut unparseable = BTreeSet::new();
        unparseable.insert(thala_domain::agent::FailureMarker::OutputUnparseable);
        assert!(
            quota_from_observation(
                &previous,
                &JobOutcome::Failed(FailureClass::Timeout),
                &unparseable,
                1_000,
                None,
                21600,
            )
            .is_none(),
            "a plain timeout without a rate-limit marker must not cool the subscription"
        );
    }

    #[test]
    fn s17_1_timeout_with_rate_limit_marker_does_not_cool_non_copilot_harness() {
        // 審查 #2：Timeout 的 429 冷卻投影只限 copilot；其他 harness 與 M4 行為相同（不寫冷卻）。
        let previous = thala_domain::resource::SubscriptionAvailability {
            subscription: "claude".into(),
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            },
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        };
        let mut rate_limited = BTreeSet::new();
        rate_limited.insert(thala_domain::agent::FailureMarker::RateLimited);
        assert!(
            quota_from_observation(
                &previous,
                &JobOutcome::Failed(FailureClass::Timeout),
                &rate_limited,
                1_000,
                None,
                21600,
            )
            .is_none(),
            "a timeout on a non-copilot harness must not project a rate-limit cooldown"
        );
    }

    fn capability_fixture() -> (SnapshotBody, AgentModel) {
        let model = AgentModel {
            harness: "codex".into(),
            model: "m-test".into(),
        };
        let mut signals = BTreeSet::new();
        signals.insert(DiscoverySignalKind::CliVersion);
        (
            SnapshotBody::AgentCapability {
                available: vec![model.clone()],
                discovered: vec![thala_domain::agent::DiscoveryRecord {
                    harness: HarnessKind::Codex,
                    unavailable_reason: None,
                    cli_present: true,
                    version: Some("test".into()),
                    available_models: vec![model.model.clone()],
                    login: LoginState::LoggedIn,
                    quota_readable: false,
                    skill_support: SkillSupport::MaterializedDirectory,
                    signals,
                    observed_unix: 10,
                    login_failure_valid_until_unix: None,
                }],
            },
            model,
        )
    }

    #[test]
    fn capability_after_fake_copilot_job_does_not_create_real_job_evidence() {
        let copilot = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };

        assert!(capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_000,
            false,
        )
        .is_none());
    }

    #[test]
    fn capability_after_container_fake_copilot_wrapper_does_not_create_real_job_evidence() {
        use thala_domain::ids::{ClaimId, StageId};
        use thala_domain::job::{JobIsolation, LaunchKind, LaunchRecord, Shell};

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("copilot");
        // This is the immutable wrapper body produced by docker/generate-ci-harness-wrappers.py.
        // It sets THALA_FAKE_AS only in the child process, after launch.env was persisted.
        fs::write(
            &executable,
            "#!/bin/sh\nset -eu\nname=copilot\nexport THALA_FAKE_AS=\"$name\"\nexec /opt/harness/libexec/thala-fake-harness \"$@\"\n",
        )
        .unwrap();
        let copilot = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };
        let launch = LaunchRecord {
            format_version: 1,
            job: thala_domain::job::JobRef {
                job: thala_domain::ids::JobId::from("fake-copilot-container"),
                attempt: 1,
            },
            claim: ClaimId::from("fake-copilot-claim"),
            stage: StageId::from("build"),
            persona: thala_domain::persona::Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: copilot.clone(),
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: Digest::of(&"stage"),
            input_manifest_digest: Digest::of(&"input"),
            skill_list_digest: Digest::of(&"skills"),
            materialized_skills: Vec::new(),
            skill_mount: "skills".into(),
            runtime_instance_id: "fake-copilot-instance".into(),
            nonce: "fake-copilot-nonce".into(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: None,
            job_home: "home".into(),
            argv: vec![executable.to_string_lossy().into_owned()],
            env: BTreeMap::new(),
            uid_gid: Some((23000, 23000)),
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };

        assert_eq!(
            launch_source_verification(&launch),
            LaunchSourceVerification::Fake
        );
        assert!(capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_000,
            launch_source_verification(&launch) == LaunchSourceVerification::Real,
        )
        .is_none());

        let real_executable = directory.path().join("real-copilot");
        fs::write(&real_executable, "#!/bin/sh\nexec copilot \"$@\"\n").unwrap();
        let mut real_source = launch.clone();
        real_source.argv[0] = real_executable.to_string_lossy().into_owned();
        assert_eq!(
            launch_source_verification(&real_source),
            LaunchSourceVerification::Real
        );
        let real_evidence = capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_001,
            launch_source_verification(&real_source) == LaunchSourceVerification::Real,
        )
        .expect("verified real Copilot job records capability evidence");
        let SnapshotBody::AgentCapability { discovered, .. } = real_evidence else {
            panic!("expected capability evidence");
        };
        let copilot_record = discovered
            .iter()
            .find(|record| record.harness == HarnessKind::Copilot)
            .expect("verified Copilot discovery record");
        assert_eq!(copilot_record.login, LoginState::LoggedIn);
        assert!(copilot_record
            .signals
            .contains(&DiscoverySignalKind::RealJobResult));

        let mut missing_source = launch.clone();
        missing_source.argv[0] = directory
            .path()
            .join("removed-copilot-wrapper")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            launch_source_verification(&missing_source),
            LaunchSourceVerification::Unknown
        );
        assert!(capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_002,
            launch_source_verification(&missing_source) == LaunchSourceVerification::Real,
        )
        .is_none());

        let mut unreadable_source = launch;
        unreadable_source.argv[0] = directory.path().to_string_lossy().into_owned();
        assert_eq!(
            launch_source_verification(&unreadable_source),
            LaunchSourceVerification::Unknown
        );
        assert!(capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_003,
            launch_source_verification(&unreadable_source) == LaunchSourceVerification::Real,
        )
        .is_none());
    }

    #[test]
    fn capability_after_real_copilot_job_sets_login_and_survives_discovery() {
        let copilot = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };

        let harvested = capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_000,
            true,
        )
        .expect("a real completed copilot job updates capability");
        let SnapshotBody::AgentCapability { discovered, .. } = harvested else {
            unreachable!("capability update preserves its body kind")
        };
        let previous = discovered
            .into_iter()
            .find(|record| record.harness == HarnessKind::Copilot)
            .unwrap();
        assert_eq!(previous.login, LoginState::LoggedIn);
        assert!(previous
            .signals
            .contains(&DiscoverySignalKind::RealJobResult));

        let mut fresh = crate::discovery::empty_discovery(HarnessKind::Copilot);
        fresh.cli_present = true;
        fresh.version = Some("1.0.92".into());
        fresh.signals.insert(DiscoverySignalKind::CliVersion);
        let merged = thala_domain::agent::merge_discovery(Some(&previous), fresh, 1_600);
        assert_eq!(merged.login, LoginState::LoggedIn);
        assert!(merged.signals.contains(&DiscoverySignalKind::RealJobResult));
    }

    #[test]
    fn capability_after_real_auth_failure_downgrades_copilot_login() {
        let copilot = AgentModel {
            harness: "copilot".into(),
            model: "mai-code-1.1-flash".into(),
        };

        let successful = capability_after_job_checked(
            None,
            &copilot,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            900,
            true,
        )
        .expect("a real completed copilot job updates capability");
        let updated = capability_after_job_checked(
            Some(&successful),
            &copilot,
            &JobOutcome::Failed(FailureClass::Auth),
            1_000,
            true,
        )
        .expect("auth failure updates capability");
        let SnapshotBody::AgentCapability { discovered, .. } = updated else {
            unreachable!("capability update preserves its body kind")
        };
        assert_eq!(discovered[0].login, LoginState::LoggedOut);
        assert!(discovered[0]
            .signals
            .contains(&DiscoverySignalKind::RealJobResult));
    }

    #[test]
    fn capability_after_job_does_not_discover_pi_from_job_outcomes() {
        let pi = AgentModel {
            harness: "pi".into(),
            model: "api-model".into(),
        };

        assert_eq!(
            capability_after_job(
                None,
                &pi,
                &JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                },
                1_000,
            ),
            None
        );
    }

    #[test]
    fn login_required_completed_job_respects_owner_disabled() {
        use thala_domain::agent::UnavailableReasonKind;
        for (name, harness) in [
            ("codex", HarnessKind::Codex),
            ("claude", HarnessKind::Claude),
            ("agy", HarnessKind::Agy),
            ("copilot", HarnessKind::Copilot),
        ] {
            for reason in [
                UnavailableReasonKind::LoginRequired,
                UnavailableReasonKind::OwnerDisabled,
            ] {
                let (mut current, mut model) = capability_fixture();
                model.harness = name.into();
                if let SnapshotBody::AgentCapability { discovered, .. } = &mut current {
                    discovered[0].harness = harness;
                    discovered[0].login = LoginState::LoggedOut;
                    discovered[0].unavailable_reason = Some(reason);
                }
                let completed = JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                };
                if harness == HarnessKind::Copilot {
                    assert_eq!(
                        capability_after_job_checked(
                            Some(&current),
                            &model,
                            &completed,
                            100,
                            false
                        ),
                        None
                    );
                    assert_eq!(
                        capability_after_job_checked(
                            Some(&current),
                            &model,
                            &JobOutcome::Failed(FailureClass::Auth),
                            100,
                            false
                        ),
                        None
                    );
                }
                let SnapshotBody::AgentCapability { discovered, .. } =
                    capability_after_job_checked(Some(&current), &model, &completed, 100, true)
                        .unwrap()
                else {
                    unreachable!()
                };
                assert_eq!(
                    discovered[0].unavailable_reason,
                    if harness == HarnessKind::Copilot
                        && reason == UnavailableReasonKind::LoginRequired
                    {
                        None
                    } else {
                        Some(reason)
                    }
                );
                assert_eq!(
                    discovered[0].login,
                    if harness == HarnessKind::Copilot {
                        LoginState::LoggedIn
                    } else {
                        LoginState::LoggedOut
                    }
                );
            }
        }
    }

    #[test]
    fn login_required_auth_failure_preserves_supported_harnesses() {
        for (name, harness) in [
            ("codex", HarnessKind::Codex),
            ("claude", HarnessKind::Claude),
            ("agy", HarnessKind::Agy),
            ("copilot", HarnessKind::Copilot),
        ] {
            let (mut current, mut model) = capability_fixture();
            model.harness = name.into();
            if let SnapshotBody::AgentCapability {
                available,
                discovered,
            } = &mut current
            {
                available[0] = model.clone();
                available.push(AgentModel {
                    harness: name.into(),
                    model: "another".into(),
                });
                discovered[0].harness = harness;
            }
            let SnapshotBody::AgentCapability {
                available,
                discovered,
            } = capability_after_job(
                Some(&current),
                &model,
                &JobOutcome::Failed(FailureClass::Auth),
                1000,
            )
            .unwrap()
            else {
                unreachable!()
            };
            assert!(available.is_empty());
            let previous = &discovered[0];
            assert_eq!(previous.login, LoginState::LoggedOut);
            assert!(thala_domain::agent::is_login_required(previous));
            assert_eq!(previous.login_failure_valid_until_unix, None);
            for login in [LoginState::Unknown, LoginState::LoggedIn] {
                for cleared in [false, true] {
                    let mut fresh = crate::discovery::empty_discovery(harness);
                    fresh.login = login;
                    let mut merged =
                        thala_domain::agent::merge_discovery(Some(previous), fresh, 5000);
                    thala_domain::agent::preserve_login_required(
                        Some(previous),
                        &mut merged,
                        cleared,
                    );
                    assert_eq!(thala_domain::agent::is_login_required(&merged), !cleared);
                    assert_eq!(
                        merged.login,
                        if cleared {
                            login
                        } else {
                            LoginState::LoggedOut
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn f_a9_auth_harvest_marks_harness_logged_out_for_one_hour() {
        let (current, model) = capability_fixture();
        let updated = capability_after_job(
            Some(&current),
            &model,
            &JobOutcome::Failed(FailureClass::Auth),
            1_000,
        )
        .expect("Auth failure updates capability");
        let SnapshotBody::AgentCapability {
            available,
            discovered,
        } = updated
        else {
            unreachable!("capability update preserves its body kind")
        };
        assert!(available.is_empty());
        assert_eq!(discovered[0].login, LoginState::LoggedOut);
        // 測試名稱沿用基準。
        assert_eq!(discovered[0].login_failure_valid_until_unix, None);
        assert!(thala_domain::agent::is_login_required(&discovered[0]));
    }

    #[test]
    fn f_a6b_successful_real_job_adds_capability_signal() {
        let (current, model) = capability_fixture();
        let updated = capability_after_job(
            Some(&current),
            &model,
            &JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            1_000,
        )
        .expect("successful real job updates capability");
        let SnapshotBody::AgentCapability { discovered, .. } = updated else {
            unreachable!("capability update preserves its body kind")
        };
        assert!(discovered[0]
            .signals
            .contains(&DiscoverySignalKind::RealJobResult));
        assert_eq!(discovered[0].observed_unix, 1_000);
    }

    #[test]
    fn f_w10_unregistered_worktrees_are_included_in_workspace_check() {
        use thala_domain::ids::JobId;
        use thala_domain::job::{JobRef, WorkspaceCheckFacts};

        let runtime_dir = tempfile::tempdir().unwrap();
        let registered = runtime_dir.path().join("registered-worktree");
        let unregistered = runtime_dir.path().join("unregistered-worktree");
        let registered = registered.to_string_lossy().into_owned();
        let unregistered = unregistered.to_string_lossy().into_owned();
        fs::write(
            runtime_dir.path().join("unregistered-worktrees.json"),
            serde_json::to_vec(&vec![&unregistered]).unwrap(),
        )
        .unwrap();
        let mut terminal = TerminalRecord {
            format_version: 1,
            job: JobRef {
                job: JobId::from("f-w10-job"),
                attempt: 1,
            },
            runtime_instance_id: "ri-f-w10".into(),
            nonce: "nonce-f-w10".into(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
            observed_agent_model: None,
            payload: None,
            failure_markers: BTreeSet::new(),
            used_skills: Vec::new(),
            skill_usage_reported: false,
            skills_after: Vec::new(),
            build_location: None,
            workspace_check: Some(WorkspaceCheckFacts {
                head_branch: None,
                head_commit: None,
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: BTreeSet::from([registered.clone()]),
                seed_digests_after: BTreeMap::new(),
            }),
        };

        merge_unregistered_worktrees(Some(&mut terminal), runtime_dir.path()).unwrap();

        assert_eq!(
            terminal.workspace_check.unwrap().worktrees_after,
            BTreeSet::from([registered, unregistered])
        );
    }

    #[test]
    fn m3_wp12b_r7_unregistered_worktree_observation_errors_are_rejected() {
        #[cfg(unix)]
        let cases = ["directory", "unreadable", "invalid_json", "oversized"];
        #[cfg(not(unix))]
        let cases = ["directory", "invalid_json", "oversized"];
        for case in cases {
            let runtime_dir = tempfile::tempdir().unwrap();
            let path = runtime_dir.path().join("unregistered-worktrees.json");
            match case {
                "directory" => fs::create_dir(&path).unwrap(),
                #[cfg(unix)]
                "unreadable" => {
                    use std::os::unix::fs::PermissionsExt;

                    fs::write(&path, b"[]").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
                }
                "invalid_json" => fs::write(&path, b"{").unwrap(),
                "oversized" => fs::write(&path, vec![b'x'; 1024 * 1024 + 1]).unwrap(),
                _ => unreachable!(),
            }

            assert!(
                merge_unregistered_worktrees(None, runtime_dir.path()).is_err(),
                "an existing {case} observation must be treated as unknown"
            );
        }
    }

    #[test]
    fn m3_wp10_planner_output_is_persisted_and_adopted_against_live_target() {
        use std::process::Command;
        use thala_domain::ids::{BranchName, CommitId, PlanId};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        fn git(repo: &Path, args: &[&str]) -> String {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init"]);
        git(repo.path(), &["config", "user.name", "WP10 test"]);
        git(
            repo.path(),
            &["config", "user.email", "wp10@example.invalid"],
        );
        fs::write(repo.path().join("README.md"), "fixture\n").unwrap();
        git(repo.path(), &["add", "README.md"]);
        git(repo.path(), &["commit", "-m", "fixture"]);
        git(repo.path(), &["branch", "-M", "main"]);
        let target = CommitId::from(git(repo.path(), &["rev-parse", "HEAD"]));
        let git_cli = thala_git::cli::GitCli::open(repo.path()).unwrap();

        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target.clone();
        for gate in &facts.gates {
            facts.gate_sources.insert(gate.identity(), target.clone());
        }
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut plan = facts.plan.as_ref().unwrap().clone();
        plan.id = PlanId::from("wp10-planner-output");
        plan.revision = 2;

        adopt_planner_plan(&connection, &facts, plan.clone(), &git_cli)
            .expect("Core adopts a valid planner output on the target history");

        let adopted: Option<String> = connection
            .query_row(
                "SELECT adopted_decision_id FROM plans WHERE plan_id = ?1 AND revision = ?2",
                rusqlite::params![plan.id.as_ref(), plan.revision],
                |row| row.get(0),
            )
            .unwrap();
        let decision_origin: String = connection
            .query_row(
                "SELECT origin FROM decisions WHERE decision_id = ?1",
                [adopted.as_deref().unwrap()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(adopted.is_some());
        assert_eq!(decision_origin, "core");
    }

    #[test]
    fn c4_1302_repair_builder_build_id_from_launch_tree() {
        use std::process::Command;
        use thala_domain::agent::BuildInputKind;
        use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
        use thala_domain::ids::{
            BranchName, ClaimId, CommitId, JobId, ReservationId, Seq, StageId, WorktreeId,
        };
        use thala_domain::job::{
            InputManifest, Job, JobRef, JobResult, JobResultBinding, JobState, LaunchKind,
            LaunchRecord, RuntimeEnvelope, Shell, TerminalRecord, WorkspaceCheckFacts,
        };
        use thala_domain::persona::Persona;
        use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};
        use thala_testkit::builders::ClaimFactsBuilder;

        let repository = tempfile::tempdir().expect("temporary Git repository");
        let worktree = tempfile::tempdir().expect("temporary worktree parent");
        let git = |cwd: &Path, args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(cwd)
                .output()
                .expect("run Git fixture command");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout)
                .expect("Git fixture output is UTF-8")
                .trim()
                .to_owned()
        };
        git(repository.path(), &["init", "--quiet"]);
        git(repository.path(), &["config", "user.name", "WP10 test"]);
        git(
            repository.path(),
            &["config", "user.email", "wp10@example.invalid"],
        );
        fs::write(repository.path().join("base.txt"), "B\n").unwrap();
        git(repository.path(), &["add", "--all"]);
        git(repository.path(), &["commit", "--quiet", "-m", "B"]);
        let base = CommitId::from(git(repository.path(), &["rev-parse", "HEAD"]));
        git(repository.path(), &["branch", "-M", "main"]);
        fs::write(repository.path().join("candidate.txt"), "C\n").unwrap();
        git(repository.path(), &["add", "--all"]);
        git(repository.path(), &["commit", "--quiet", "-m", "C"]);
        let launch_commit = CommitId::from(git(repository.path(), &["rev-parse", "HEAD"]));
        let worktree_path = worktree.path().join("builder");
        git(
            repository.path(),
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                worktree_path.to_str().unwrap(),
                launch_commit.as_ref(),
            ],
        );
        fs::write(worktree_path.join("repair.txt"), "D\n").unwrap();
        git(&worktree_path, &["add", "--all"]);
        git(&worktree_path, &["commit", "--quiet", "-m", "D"]);
        let head = CommitId::from(git(&worktree_path, &["rev-parse", "HEAD"]));

        let claim = ClaimId::from("claim-wp10-bcd");
        let git_cli = thala_git::cli::GitCli::open(repository.path()).unwrap();
        let source = Candidate::new(
            claim.clone(),
            git_cli
                .candidate_identity_of(&claim, &launch_commit, &base)
                .expect("source candidate identity at C from B"),
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let mut facts = ClaimFactsBuilder::new(claim.as_ref()).build();
        facts.candidates.push(source.clone());
        let job_ref = JobRef {
            job: JobId::from("job-wp10-bcd-repair"),
            attempt: 1,
        };
        let model = facts.authorization.allowed_agent_models[0].clone();
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-wp10-bcd".into(),
            pid: 42,
            process_start_time: 84,
            process_group_id: 42,
            nonce: "nonce-wp10-bcd".into(),
        };
        let input = InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(source.id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: claim.clone(),
            stage: StageId::from("build"),
            persona: Persona::Builder,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"wp10-bcd-stage"),
            input: input.clone(),
            reservation: ReservationId::from("reservation-wp10-bcd"),
            generation: 1,
            state: JobState::Launched(envelope.clone()),
            last_runtime_envelope: Some(envelope.clone()),
            current: true,
        };
        let launch = LaunchRecord {
            format_version: 1,
            job: job_ref.clone(),
            claim: claim.clone(),
            stage: job.stage.clone(),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: model.clone(),
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: input.digest(),
            skill_list_digest: input.skill_list_digest,
            materialized_skills: Vec::new(),
            skill_mount: "skills".into(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            nonce: envelope.nonce.clone(),
            isolation: thala_domain::job::JobIsolation::SameUidOptIn,
            worktree_path: Some(worktree_path.to_string_lossy().into_owned()),
            job_home: "home".into(),
            argv: Vec::new(),
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: Some(launch_commit.clone()),
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: Some(BuildInputKind::CurrentCandidate),
        };
        let terminal = TerminalRecord {
            format_version: 1,
            job: job_ref.clone(),
            runtime_instance_id: envelope.runtime_instance_id.clone(),
            nonce: envelope.nonce.clone(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
            observed_agent_model: Some(model.clone()),
            payload: Some(serde_json::Value::Null),
            failure_markers: BTreeSet::new(),
            used_skills: Vec::new(),
            skill_usage_reported: true,
            skills_after: Vec::new(),
            build_location: None,
            workspace_check: Some(WorkspaceCheckFacts {
                head_branch: None,
                head_commit: Some(head.clone()),
                head_descends_from_launch: true,
                registered_branch: None,
                worktrees_after: BTreeSet::from([worktree_path.to_string_lossy().into_owned()]),
                seed_digests_after: BTreeMap::new(),
            }),
        };
        let mut result = JobResult {
            binding: JobResultBinding {
                job: job_ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(1),
            terminal_exit: Some(0),
        };
        let worktree_intent = WorktreeIntent {
            id: WorktreeId("job-wp10-bcd-repair@1".into()),
            job: job_ref,
            claim: claim.clone(),
            path: worktree_path.to_string_lossy().into_owned(),
            branch: Some(BranchName::from("thala/claim-wp10-bcd/build/1")),
            temp_ref: None,
        };
        facts.worktrees.push(WorktreeRecord {
            intent: worktree_intent,
            events: vec![
                (Seq(1), WorktreeEvent::Intended),
                (Seq(2), WorktreeEvent::Created),
            ],
        });

        let connection = thala_store::connection::open_in_memory().unwrap();
        let (candidate, touched_paths) = builder_candidate_at_harvest(
            &connection,
            &git_cli,
            &crate::config::runtime_paths_from(Path::new("/"), Path::new("/")),
            120,
            &facts,
            &job,
            &launch,
            Some(&terminal),
            &mut result,
        )
        .expect("Core harvest validates the real detached worktree");
        let candidate = candidate.expect("valid repair output is retained as a candidate");
        let CandidateIdentity::Git {
            base: candidate_base,
            ..
        } = &candidate.identity
        else {
            panic!("builder output has a Git identity");
        };
        assert_eq!(candidate_base, &base, "repair keeps input candidate base B");
        assert_eq!(
            touched_paths.unwrap(),
            BTreeSet::from(["candidate.txt".to_owned(), "repair.txt".to_owned()]),
            "repair touched paths are measured from B across C and D"
        );

        git(
            repository.path(),
            &["checkout", "--quiet", "--detach", base.as_ref()],
        );
        fs::write(repository.path().join("target.txt"), "E\n").unwrap();
        git(repository.path(), &["add", "--all"]);
        git(repository.path(), &["commit", "--quiet", "-m", "E"]);
        let next_base = CommitId::from(git(repository.path(), &["rev-parse", "HEAD"]));
        let (_, _, merge_base) = git_cli
            .resync_preview(&head, &next_base)
            .expect("later resync preview can replay D onto E");
        assert_eq!(
            merge_base, base,
            "the next Core resync uses the retained candidate's B base"
        );
    }

    #[test]
    fn planner_adoption_failure_identifies_job_and_output_codes() {
        use std::process::Command;
        use thala_domain::ids::{BranchName, CommitId, JobId, PlanId, ReservationId, Seq, StageId};
        use thala_domain::job::{
            InputManifest, Job, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
            Shell,
        };
        use thala_domain::persona::Persona;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init"]);
        git(&["config", "user.name", "WP10 test"]);
        git(&["config", "user.email", "wp10@example.invalid"]);
        fs::write(repo.path().join("README.md"), "fixture\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-m", "fixture"]);
        git(&["branch", "-M", "main"]);
        let target = CommitId::from(git(&["rev-parse", "HEAD"]));
        let git_cli = thala_git::cli::GitCli::open(repo.path()).unwrap();

        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target.clone();
        for gate in &facts.gates {
            facts.gate_sources.insert(gate.identity(), target.clone());
        }
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .unwrap()
            .clone();
        let original_plan = facts.plan.as_ref().unwrap().clone();
        let mut output_plan = original_plan.clone();
        output_plan.id = PlanId::from("wp10-resume-plan");
        output_plan.revision = 2;
        let job_ref = JobRef {
            job: JobId::from("wp10-resume-planner"),
            attempt: 1,
        };
        let runtime_envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-wp10-planner-resume".into(),
            pid: 10,
            process_start_time: 20,
            process_group_id: 10,
            nonce: "planner-resume-nonce".into(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: StageId::from("planning"),
            persona: Persona::Planner,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"planner-contract"),
            input: InputManifest {
                skill_list_digest: original_plan.skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("wp10-resume-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(runtime_envelope),
            current: true,
        };
        facts.jobs.push(job.clone());
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job_ref,
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "ri-wp10-planner-resume".into(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::to_value(&output_plan).unwrap(),
            },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0.saturating_add(10)),
            terminal_exit: Some(0),
        });

        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let persisted_job = persisted
            .jobs
            .iter()
            .find(|persisted_job| persisted_job.r#ref.job.as_ref() == "wp10-resume-planner")
            .unwrap();
        let persisted_result = persisted
            .pending_results
            .iter()
            .find(|result| result.binding.job == persisted_job.r#ref)
            .unwrap();
        assert!(
            planner_plan_output(&persisted.claim.id, persisted_job, persisted_result)
                .unwrap()
                .is_some()
        );
        connection
            .execute_batch(
                "CREATE TRIGGER interrupt_wp10_planner_decision
                 BEFORE INSERT ON decisions
                 WHEN NEW.decision_id LIKE 'core-plan-%'
                 BEGIN SELECT RAISE(FAIL, 'injected planner interruption'); END;",
            )
            .unwrap();

        let failure = resume_planner_adoptions(&connection, &git_cli, &facts.claim.id).unwrap_err();
        let PlannerResumeError::Adoption(failure) = failure else {
            panic!("expected adoption failure")
        };
        assert_eq!(failure.cause, PlannerAdoptionCause::Adoption);
        assert_eq!(failure.job, Some(persisted_job.r#ref.clone()));
        let message = failure.to_string();
        let error: io::Error = failure.into();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), message);

        for (payload, expected) in [
            (
                serde_json::Value::Null,
                PlannerPlanErrorCode::PayloadMissing,
            ),
            (
                serde_json::json!([]),
                PlannerPlanErrorCode::PayloadNotObject,
            ),
            (serde_json::json!({}), PlannerPlanErrorCode::PlanParseFailed),
            (
                {
                    let mut plan = output_plan.clone();
                    plan.claim = ClaimId::from("other");
                    serde_json::to_value(plan).unwrap()
                },
                PlannerPlanErrorCode::PlanClaimMismatch,
            ),
        ] {
            let mut result = persisted_result.clone();
            result.outcome = JobOutcome::Completed { payload };
            let error = planner_plan_output(&facts.claim.id, persisted_job, &result).unwrap_err();
            assert_eq!(error.code, expected);
            let message = error.to_string();
            let io_error: io::Error = error.into();
            assert_eq!(io_error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(io_error.to_string(), message);
        }
    }

    #[test]
    fn m3_wp10_collected_planner_adoption_resumes_after_decision_insert_interruption() {
        use std::process::Command;
        use thala_domain::ids::{BranchName, CommitId, JobId, PlanId, ReservationId, Seq, StageId};
        use thala_domain::job::{
            InputManifest, Job, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
            Shell,
        };
        use thala_domain::persona::Persona;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init"]);
        git(&["config", "user.name", "WP10 test"]);
        git(&["config", "user.email", "wp10@example.invalid"]);
        fs::write(repo.path().join("README.md"), "fixture\n").unwrap();
        git(&["add", "README.md"]);
        git(&["commit", "-m", "fixture"]);
        git(&["branch", "-M", "main"]);
        let target = CommitId::from(git(&["rev-parse", "HEAD"]));
        let git_cli = thala_git::cli::GitCli::open(repo.path()).unwrap();

        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.claim.target_branch = BranchName::from("main");
        facts.merge_queue.current_tip = target.clone();
        for gate in &facts.gates {
            facts.gate_sources.insert(gate.identity(), target.clone());
        }
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .unwrap()
            .clone();
        let original_plan = facts.plan.as_ref().unwrap().clone();
        let mut output_plan = original_plan.clone();
        output_plan.id = PlanId::from("wp10-resume-plan");
        output_plan.revision = 2;
        let job_ref = JobRef {
            job: JobId::from("wp10-resume-planner"),
            attempt: 1,
        };
        let runtime_envelope = RuntimeEnvelope {
            runtime_instance_id: "ri-wp10-planner-resume".into(),
            pid: 10,
            process_start_time: 20,
            process_group_id: 10,
            nonce: "planner-resume-nonce".into(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: StageId::from("planning"),
            persona: Persona::Planner,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"planner-contract"),
            input: InputManifest {
                skill_list_digest: original_plan.skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("wp10-resume-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(runtime_envelope),
            current: true,
        };
        facts.jobs.push(job.clone());
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job_ref,
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "ri-wp10-planner-resume".into(),
                resolved_agent_model: model,
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::to_value(&output_plan).unwrap(),
            },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0.saturating_add(10)),
            terminal_exit: Some(0),
        });

        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let persisted_job = persisted
            .jobs
            .iter()
            .find(|persisted_job| persisted_job.r#ref.job.as_ref() == "wp10-resume-planner")
            .unwrap();
        let persisted_result = persisted
            .pending_results
            .iter()
            .find(|result| result.binding.job == persisted_job.r#ref)
            .unwrap();
        assert!(
            planner_plan_output(&persisted.claim.id, persisted_job, persisted_result)
                .unwrap()
                .is_some()
        );
        connection
            .execute_batch(
                "CREATE TRIGGER interrupt_wp10_planner_decision
                 BEFORE INSERT ON decisions
                 WHEN NEW.decision_id LIKE 'core-plan-%'
                 BEGIN SELECT RAISE(FAIL, 'injected planner interruption'); END;",
            )
            .unwrap();

        assert!(resume_planner_adoptions(&connection, &git_cli, &facts.claim.id).is_err());
        let (plan_exists, adopted, decision_count): (i64, Option<String>, i64) = connection
            .query_row(
                "SELECT count(*), max(adopted_decision_id),
                        (SELECT count(*) FROM decisions WHERE decision_id LIKE 'core-plan-%')
                 FROM plans WHERE plan_id = 'wp10-resume-plan' AND revision = 2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            plan_exists, 1,
            "plan insertion committed before interruption"
        );
        assert_eq!(adopted, None, "interrupted plan is not adopted");
        assert_eq!(decision_count, 0, "the decision insert was interrupted");

        connection
            .execute_batch("DROP TRIGGER interrupt_wp10_planner_decision;")
            .unwrap();
        resume_planner_adoptions(&connection, &git_cli, &facts.claim.id)
            .expect("a later Core tick resumes the collected planner result");
        resume_planner_adoptions(&connection, &git_cli, &facts.claim.id)
            .expect("replaying the adoption tick is idempotent");
        let (adopted, decision_count, decision_origin): (String, i64, String) = connection
            .query_row(
                "SELECT p.adopted_decision_id,
                        (SELECT count(*) FROM decisions WHERE decision_id LIKE 'core-plan-%'),
                        (SELECT origin FROM decisions WHERE decision_id = p.adopted_decision_id)
                 FROM plans p WHERE p.plan_id = 'wp10-resume-plan' AND p.revision = 2",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(adopted.starts_with("core-plan-"));
        assert_eq!(decision_count, 1);
        assert_eq!(decision_origin, "core");
    }

    #[test]
    fn s11_6_builder_commit_accepted_through_wrapper_and_harvest_in_container_mode() {
        use std::process::Command;
        use thala_domain::ids::{BranchName, CommitId, ReservationId, StageId, WorktreeId};
        use thala_domain::job::{
            InputManifest, JobIsolation, JobOutcome, JobResult, JobResultBinding, JobState,
            LaunchKind, LaunchRecord, RuntimeEnvelope, Shell, TerminalRecord,
        };
        use thala_domain::worktree::{WorktreeEvent, WorktreeIntent, WorktreeRecord};
        use thala_git::cli::GitCli;
        use thala_testkit::builders::ClaimFactsBuilder;

        fn git(repo: &std::path::Path, args: &[&str]) -> std::process::Output {
            let output = Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        }

        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "thala@example.invalid"]);
        git(&repo, &["config", "user.name", "thala"]);
        fs::write(repo.join("README"), b"seed\n").unwrap();
        git(&repo, &["add", "README"]);
        git(&repo, &["commit", "-q", "-m", "seed"]);
        let launch_commit = CommitId::from(
            String::from_utf8(git(&repo, &["rev-parse", "HEAD"]).stdout)
                .unwrap()
                .trim(),
        );
        let shared = repo.join(".git").join("objects");
        let worktree = directory.path().join("work");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        let attempt = directory.path().join("attempt");
        fs::create_dir_all(&attempt).unwrap();
        let commit = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&worktree)
                .env("GIT_OBJECT_DIRECTORY", &attempt)
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &shared)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        fs::write(worktree.join("new.txt"), b"published\n").unwrap();
        commit(&["add", "new.txt"]);
        commit(&["commit", "-q", "-m", "attempt"]);
        let head = CommitId::from(
            String::from_utf8(commit(&["rev-parse", "HEAD"]).stdout)
                .unwrap()
                .trim(),
        );
        assert_ne!(head, launch_commit);

        let connection = thala_store::connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0,
                           3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);",
            )
            .unwrap();
        let job_ref = JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        };
        thala_store::write::mark_uid_processes_cleared(&connection, &job_ref).unwrap();

        let digest = Digest::of(&"iso19");
        let mut env = BTreeMap::new();
        env.insert(
            "GIT_OBJECT_DIRECTORY".to_owned(),
            attempt.display().to_string(),
        );
        env.insert(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_owned(),
            shared.display().to_string(),
        );
        let worktree_text = worktree.display().to_string();
        let launch = LaunchRecord {
            format_version: 1,
            job: job_ref.clone(),
            claim: ClaimId::from("claim-1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            kind: LaunchKind::Harness,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "model-x".into(),
            },
            shell: Shell::Bash,
            shell_program: "/bin/sh".into(),
            stage_contract_digest: digest,
            input_manifest_digest: digest,
            skill_list_digest: digest,
            materialized_skills: Vec::new(),
            skill_mount: "/skills".into(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            isolation: JobIsolation::UidSeparated,
            worktree_path: Some(worktree_text.clone()),
            job_home: directory.path().join("home").display().to_string(),
            argv: Vec::new(),
            env,
            uid_gid: Some((39999, 39999)),
            timeout_secs: 30,
            launch_commit: Some(launch_commit.clone()),
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: None,
        };
        let mut paths = crate::config::runtime_paths_from(directory.path(), directory.path());
        paths.import_quarantine_root = directory.path().join("quarantine").display().to_string();
        paths.state_dir = directory.path().join("state").display().to_string();
        let mut config = serde_json::from_value::<crate::config::DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": repo,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        config.paths = paths;
        let git_cli = GitCli::open(&repo).unwrap();
        let check = crate::wrapper::measure_workspace_check(
            &launch,
            &config,
            &git_cli,
            &worktree,
            directory.path(),
        )
        .unwrap();
        assert_eq!(check.head_commit.as_ref(), Some(&head));
        assert!(check.head_descends_from_launch);
        assert_eq!(check.head_branch, check.registered_branch);

        let envelope = RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 1,
            process_start_time: 1,
            process_group_id: 1,
            nonce: "nonce".into(),
        };
        let input = InputManifest {
            skill_list_digest: digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: ClaimId::from("claim-1"),
            stage: StageId::from("stage-1"),
            persona: Persona::Builder,
            agent_model: launch.agent_model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: digest,
            input: input.clone(),
            reservation: ReservationId::from("res-1"),
            generation: 0,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(envelope.clone()),
            current: true,
        };
        let mut result = JobResult {
            binding: JobResultBinding {
                job: job_ref.clone(),
                stage_contract_digest: digest,
                input_manifest_digest: input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(9),
            terminal_exit: Some(0),
        };
        let terminal = TerminalRecord {
            format_version: 1,
            job: job_ref.clone(),
            runtime_instance_id: "runtime".into(),
            nonce: "nonce".into(),
            exit_code: Some(0),
            timed_out: false,
            stragglers_killed: 0,
            rate_limit_retry_after_secs: None,
            quota_windows: Vec::new(),
            observed_agent_model: Some(job.agent_model.clone()),
            payload: None,
            failure_markers: BTreeSet::new(),
            used_skills: Vec::new(),
            skill_usage_reported: false,
            skills_after: Vec::new(),
            build_location: None,
            workspace_check: Some(check),
        };
        let mut facts = ClaimFactsBuilder::development_m3().build();
        facts.worktrees.push(WorktreeRecord {
            intent: WorktreeIntent {
                id: WorktreeId("job-1@1".into()),
                job: job_ref,
                claim: job.claim.clone(),
                path: worktree_text,
                branch: Some(BranchName("thala/iso19".into())),
                temp_ref: None,
            },
            events: vec![(Seq(1), WorktreeEvent::Intended)],
        });
        // 反例（隔離判定前移）：harvest 在 Leak／Diverged／Missing 時先把結果改為 Failed(Sandbox)，
        // 之後的匯入不得產生 candidate，也不得在 Core repo 建立 builder ref。
        let mut blocked = JobResult {
            outcome: JobOutcome::Failed(FailureClass::Sandbox),
            ..result.clone()
        };
        let (blocked_candidate, blocked_touched) = builder_candidate_at_harvest(
            &connection,
            &git_cli,
            &config.paths,
            30,
            &facts,
            &job,
            &launch,
            Some(&terminal),
            &mut blocked,
        )
        .unwrap();
        assert!(blocked_candidate.is_none() && blocked_touched.is_none());
        assert!(
            git_cli
                .for_each_ref("refs/heads/thala/iso19")
                .unwrap()
                .is_empty(),
            "失敗結果不得移動 builder ref"
        );
        let (candidate, touched) = builder_candidate_at_harvest(
            &connection,
            &git_cli,
            &config.paths,
            30,
            &facts,
            &job,
            &launch,
            Some(&terminal),
            &mut result,
        )
        .unwrap();
        assert!(
            matches!(result.outcome, JobOutcome::Completed { .. }),
            "harvest rejected the builder commit: {:?}",
            result.outcome
        );
        assert!(candidate.is_some());
        assert!(touched.is_some_and(|paths| paths.contains("new.txt")));
        assert_eq!(
            git_cli.head_commit(&worktree).unwrap().as_ref(),
            Some(&head),
            "the imported commit must be visible from the shared object store"
        );
    }

    fn quota_base(harness: &str) -> thala_domain::resource::SubscriptionAvailability {
        thala_domain::resource::SubscriptionAvailability {
            subscription: harness.to_owned(),
            agent_model: AgentModel {
                harness: harness.to_owned(),
                model: "m".into(),
            },
            weekly_remaining_pct: None,
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: None,
            credential_ok: true,
            cli_present: true,
            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }
    }

    fn observe<'a>(
        harness: &'a str,
        stdout: &'a [u8],
        outcome: &'a JobOutcome,
        markers: &'a BTreeSet<thala_domain::agent::FailureMarker>,
        now: u64,
    ) -> StdoutQuota<'a> {
        StdoutQuota {
            launched_unix: now,
            rollout: &[],
            harness,
            stdout,
            outcome,
            markers,
            now,
            weekly_ttl_secs: 21_600,
            retry_after_secs: None,
        }
    }

    #[test]
    fn agy_quota_reset_and_fallback_ttl() {
        use thala_domain::job::FailureClass;
        use thala_domain::resource::{decide_availability, AvailabilityDecision};
        let now = 1_700_000_000;
        let reset = now + 344_149;
        let windows = [QuotaWindowRecord {
            window: QuotaWindowKind::Weekly,
            used_pct: Some(100),
            resets_at_unix: Some(reset),
            source: QuotaSourceKind::RealJobEvent,
            observed_unix: now,
        }];
        let failed = JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted);
        let markers = BTreeSet::new();
        let mut observation = observe("agy", b"", &failed, &markers, now);
        observation.rollout = &windows;
        let updated = quota_snapshot_after_stdout(&quota_base("agy"), &observation).unwrap();
        let before = merge_quota_windows(&updated, &[], reset - 1, 21_600);
        let after = merge_quota_windows(&updated, &[], reset, 21_600);
        assert_eq!(
            decide_availability(&before),
            AvailabilityDecision::SkipToNext
        );
        assert_eq!(
            decide_availability(&after),
            AvailabilityDecision::AvailableQuotaUnknown
        );
        observation.rollout = &[];
        let fallback = quota_snapshot_after_stdout(&quota_base("agy"), &observation).unwrap();
        assert_eq!(
            decide_availability(&merge_quota_windows(&fallback, &[], now + 21_599, 21_600)),
            AvailabilityDecision::SkipToNext
        );
        assert_eq!(
            decide_availability(&merge_quota_windows(&fallback, &[], now + 21_600, 21_600)),
            AvailabilityDecision::AvailableQuotaUnknown
        );
    }

    #[test]
    fn s17_2_real_job_quota_event_updates_snapshot() {
        use thala_domain::resource::{decide_availability, AvailabilityDecision};
        let now = 1_700_000_000;
        let stdout = br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.93,"resetsAt":2000000000}}}}"#;
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        let updated = quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe("claude", stdout, &outcome, &markers, now),
        )
        .expect("real job quota event writes a snapshot");
        assert_eq!(updated.weekly_remaining_pct, Some(7));
        assert_eq!(
            decide_availability(&updated),
            AvailabilityDecision::SkipToNext
        );
    }

    #[test]
    fn s17_2_claude_rate_limit_event_parser_table() {
        let now = 1_700_000_000;
        let cases = [
            (
                br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.5,"resetsAt":42},"five_hour":{"utilization":1.0,"resetsAt":"99"}}}}"#.as_slice(),
                2,
            ),
            (
                br#"{"payload":{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.2}}}}}"#.as_slice(),
                1,
            ),
            (
                br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{}}}}"#.as_slice(),
                0,
            ),
            (
                br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":"0.5"}}}}"#.as_slice(),
                0,
            ),
            (
                br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":-1}}}}"#.as_slice(),
                0,
            ),
            (br#"not-json"#.as_slice(), 0),
        ];
        for (stdout, expected) in cases {
            assert_eq!(
                quota_windows_from_stdout("claude", stdout, now)
                    .iter()
                    .filter(|window| window.used_pct.is_some())
                    .count(),
                expected,
                "{}",
                String::from_utf8_lossy(stdout)
            );
        }
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        assert!(quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe(
                "claude",
                br#"{"utilization":"bad"}"#,
                &outcome,
                &markers,
                now
            ),
        )
        .is_none());
    }

    fn d3_fixture(name: &str) -> serde_json::Value {
        let text = match name {
            "claude" => include_str!("../tests/fixtures/m4_wp7/claude-stream-samples.json"),
            _ => include_str!("../tests/fixtures/m4_wp7/codex-token-count-samples.json"),
        };
        serde_json::from_str(text).unwrap()
    }

    fn d3_codex_stdout(rate_limits: &serde_json::Value) -> Vec<u8> {
        serde_json::json!({"type": "token_count", "rate_limits": rate_limits})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn shared_quota_codex_limit_id_filters_other_limits() {
        let samples = d3_fixture("codex");
        let mut limits = samples["rate_limits_variants"][0].clone();
        assert_eq!(codex_windows_from_limits(&limits, 100).len(), 1);
        limits["limit_id"] = serde_json::Value::Null;
        assert_eq!(codex_windows_from_limits(&limits, 100).len(), 1);
        limits.as_object_mut().unwrap().remove("limit_id");
        assert_eq!(codex_windows_from_limits(&limits, 100).len(), 1);
        for id in ["premium", "other"] {
            limits["limit_id"] = serde_json::json!(id);
            assert!(codex_windows_from_limits(&limits, 100).is_empty());
        }
        let stdout = serde_json::json!({"type":"rate_limit_event", "rate_limit_info":{"unifiedWindows":{"other":{"utilization":1.0}}}}).to_string();
        assert!(quota_windows_from_stdout("claude", stdout.as_bytes(), 100).is_empty());
    }

    #[test]
    fn d3_claude_fixture_event_parses_real_values_unchanged() {
        use thala_domain::resource::merge_quota_windows;
        let samples = d3_fixture("claude");
        let event = &samples["events"][0]["event"];
        let stdout = event.to_string().into_bytes();
        let windows = quota_windows_from_stdout("claude", &stdout, 1_792_000_000);
        let weekly = windows
            .iter()
            .find(|w| w.window == QuotaWindowKind::Weekly)
            .unwrap();
        assert_eq!(weekly.used_pct, Some(35));
        assert_eq!(weekly.resets_at_unix, Some(1_792_357_200));
        let five = windows
            .iter()
            .find(|w| w.window == QuotaWindowKind::FiveHour)
            .unwrap();
        assert_eq!(five.used_pct, Some(17));
        assert_eq!(five.resets_at_unix, Some(1_792_038_600));
        let merged = merge_quota_windows(&quota_base("claude"), &windows, 1_792_000_000, 21_600);
        assert_eq!(merged.weekly_remaining_pct, Some(65));
        assert_eq!(merged.weekly_reset_unix, Some(1_792_357_200));
        assert_eq!(merged.five_hour_reset_unix, Some(1_792_038_600));
        assert!(!merged.five_hour_exhausted);
    }

    #[test]
    fn d3_codex_fixture_variants_parse_real_values_unchanged() {
        use thala_domain::resource::merge_quota_windows;
        let samples = d3_fixture("codex");
        let variants = &samples["rate_limits_variants"];
        let windows =
            quota_windows_from_stdout("codex", &d3_codex_stdout(&variants[0]), 1_700_000_000);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].window, QuotaWindowKind::Weekly);
        let merged = merge_quota_windows(&quota_base("codex"), &windows, 1_700_000_000, 21_600);
        assert_eq!(merged.weekly_remaining_pct, Some(100));
        assert_eq!(merged.weekly_reset_unix, Some(1_800_000_000));

        let premium = &variants[1];
        assert_eq!(premium["limit_id"], "premium");
        assert!(premium["primary"].is_null() && premium["secondary"].is_null());
        let windows = quota_windows_from_stdout("codex", &d3_codex_stdout(premium), 1_700_000_000);
        assert!(windows.is_empty());
        let merged = merge_quota_windows(&quota_base("codex"), &windows, 1_700_000_000, 21_600);
        assert_eq!(merged.weekly_remaining_pct, None);
    }

    #[test]
    fn d3_codex_missing_or_invalid_fields_yield_no_window_and_keep_observation() {
        use thala_domain::resource::merge_quota_windows;
        let mut previous = quota_base("codex");
        previous.weekly_remaining_pct = Some(42);
        previous.weekly_reset_unix = Some(1_900_000_000);
        previous.observed_unix = Some(1_699_999_000);
        previous.valid_until_unix = Some(1_900_000_000);
        previous.weekly_observed_unix = Some(1_699_999_000);
        let cases = [
            (
                "missing used_percent",
                serde_json::json!({"window_minutes": 10080, "resets_at": 1800000000}),
            ),
            (
                "string used_percent",
                serde_json::json!({"used_percent": "10", "window_minutes": 10080, "resets_at": 1800000000}),
            ),
            (
                "unknown window_minutes",
                serde_json::json!({"used_percent": 10.0, "window_minutes": 60, "resets_at": 1800000000}),
            ),
            (
                "missing window_minutes",
                serde_json::json!({"used_percent": 10.0, "resets_at": 1800000000}),
            ),
        ];
        for (label, primary) in cases {
            let limits = serde_json::json!({"primary": primary, "secondary": null});
            let windows =
                quota_windows_from_stdout("codex", &d3_codex_stdout(&limits), 1_700_000_000);
            assert!(windows.is_empty(), "{label}");
            let merged = merge_quota_windows(&previous, &windows, 1_700_000_000, 21_600);
            // valid_until_unix 是由 TTL 重新推導的欄位，不屬於觀測值；觀測值本身不得被改寫。
            assert_eq!(merged.weekly_remaining_pct, Some(42), "{label}");
            assert_eq!(
                merged.weekly_reset_unix, previous.weekly_reset_unix,
                "{label}"
            );
            assert_eq!(
                merged.weekly_observed_unix, previous.weekly_observed_unix,
                "{label}"
            );
            assert_eq!(merged.observed_unix, previous.observed_unix, "{label}");
            assert_eq!(
                merged.five_hour_exhausted, previous.five_hour_exhausted,
                "{label}"
            );
            assert_eq!(merged.five_hour_reset_unix, None, "{label}");
        }
    }

    #[test]
    fn d3_counterexample_two_five_hour_low_remaining_still_dispatches() {
        use thala_domain::resource::{
            decide_availability, merge_quota_windows, AvailabilityDecision,
        };
        let window = |kind, used, reset| QuotaWindowRecord {
            window: kind,
            used_pct: Some(used),
            resets_at_unix: Some(reset),
            source: QuotaSourceKind::RealJobEvent,
            observed_unix: 1_000,
        };
        let base = quota_base("claude");
        // 週剩餘 50%、5 小時剩餘 5%（未耗盡）：仍可派工。
        let low = merge_quota_windows(
            &base,
            &[
                window(QuotaWindowKind::Weekly, 50, 500_000),
                window(QuotaWindowKind::FiveHour, 95, 5_000),
            ],
            1_100,
            21_600,
        );
        assert_eq!(low.weekly_remaining_pct, Some(50));
        assert!(!low.five_hour_exhausted);
        assert_eq!(decide_availability(&low), AvailabilityDecision::Available);
        // 5 小時已用 100% 且未到重置：不可派工；過重置時間後恢復。
        let windows = [
            window(QuotaWindowKind::Weekly, 50, 500_000),
            window(QuotaWindowKind::FiveHour, 100, 5_000),
        ];
        let before = merge_quota_windows(&base, &windows, 4_999, 21_600);
        assert_eq!(
            decide_availability(&before),
            AvailabilityDecision::TemporarilyUnavailable
        );
        let after = merge_quota_windows(&base, &windows, 5_000, 21_600);
        assert!(!after.five_hour_exhausted);
        assert_eq!(decide_availability(&after), AvailabilityDecision::Available);
    }

    #[test]
    fn s17_2_quota_unknown_codex_stays_available_until_real_quota_error() {
        use thala_domain::job::FailureClass;
        use thala_domain::resource::{decide_availability, AvailabilityDecision};
        let now = 1_700_000_000;
        let previous = quota_base("codex");
        assert_eq!(
            decide_availability(&previous),
            AvailabilityDecision::AvailableQuotaUnknown
        );
        let completed = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        assert!(quota_snapshot_after_stdout(
            &previous,
            &observe(
                "codex",
                br#"{"type":"token_count","rate_limits":null}"#,
                &completed,
                &markers,
                now
            ),
        )
        .is_none());
        let readable = br#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":20,"window_minutes":10080,"resets_at":1900000000},"secondary":null}}}"#;
        let updated = quota_snapshot_after_stdout(
            &previous,
            &observe("codex", readable, &completed, &markers, now),
        )
        .unwrap();
        assert_eq!(updated.weekly_remaining_pct, Some(80));
        assert_eq!(
            decide_availability(&updated),
            AvailabilityDecision::Available
        );
        let failed = JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted);
        let exhausted =
            quota_snapshot_after_stdout(&previous, &observe("codex", b"", &failed, &markers, now))
                .unwrap();
        assert_eq!(exhausted.weekly_remaining_pct, Some(0));
        assert_eq!(
            decide_availability(&exhausted),
            AvailabilityDecision::SkipToNext
        );
    }

    #[test]
    fn s17_2_pi_job_does_not_write_quota_snapshot() {
        use thala_domain::job::FailureClass;
        let now = 1_700_000_000;
        let stdout = br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.99}}}}"#;
        let failed = JobOutcome::Failed(FailureClass::WeeklyQuotaExhausted);
        let markers = BTreeSet::new();
        assert!(quota_snapshot_after_stdout(
            &quota_base("pi"),
            &observe("pi", stdout, &failed, &markers, now),
        )
        .is_none());
    }

    #[test]
    fn s12_settle_overrun_never_fails_harvest() {
        use thala_domain::budget::{usage_units, BudgetUnitKind, UsageSourceKind};
        let job = JobRef {
            job: JobId::from("pi-overrun"),
            attempt: 1,
        };
        let model = AgentModel {
            harness: "pi".into(),
            model: "m".into(),
        };
        let stdout = br#"{"type":"message_end","message":{"role":"assistant","model":"m","usage":{"input":250000,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":250000}}}"#;
        let usage = usage_from_stdout("pi", &job, &model, stdout).expect("pi usage");
        assert_eq!(usage.source, UsageSourceKind::ApiResponse);
        assert_eq!(usage.input_tokens, 250_000);
        assert_eq!(
            usage_units(BudgetUnitKind::KiloTokens, &usage),
            Some(thala_domain::budget::Units(250))
        );
        let claude = br#"{"type":"result","usage":{"input_tokens":1,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":4},"total_cost_usd":1.5}"#;
        let claude_usage = usage_from_stdout("claude", &job, &model, claude).unwrap();
        assert_eq!(claude_usage.cache_read_tokens, 3);
        assert_eq!(claude_usage.cache_write_tokens, 4);
        assert_eq!(claude_usage.cost_micros, Some(1_500_000));
        assert!(usage_from_stdout(
            "codex",
            &job,
            &model,
            br#"{"type":"turn.completed","usage":{}}"#
        )
        .is_none());
    }
    /// Codex 的 input_tokens 含快取讀取，分開記錄後總量與預算不變（#207）。
    #[test]
    fn codex_cached_tokens_are_recorded_separately() {
        use thala_domain::budget::{usage_units, BudgetUnitKind, Units};
        let job = JobRef {
            job: JobId::from("codex-cache"),
            attempt: 1,
        };
        let model = AgentModel {
            harness: "codex".into(),
            model: "m".into(),
        };
        for (cached, expected) in [
            (r#","cached_input_tokens":24448"#, (552, 24_448)),
            (r#","cached_input_tokens":0"#, (25_000, 0)),
            ("", (25_000, 0)),
            (r#","cached_input_tokens":30000"#, (0, 25_000)),
        ] {
            let event = format!(
                r#"{{"type":"turn.completed","usage":{{"input_tokens":25000,"output_tokens":1000{cached}}}}}"#
            );
            let usage = usage_from_stdout("codex", &job, &model, event.as_bytes()).unwrap();
            assert_eq!(
                (usage.input_tokens, usage.cache_read_tokens),
                expected,
                "{event}"
            );
            assert_eq!(
                usage_units(BudgetUnitKind::KiloTokens, &usage),
                Some(Units(26))
            );
        }
    }

    #[test]
    fn s17_2_quota_reverse_harvest_preserves_event_time_and_ttl() {
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        let older = br#"{"timestamp":1000,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":20,"window_minutes":10080,"resets_at":100000},"secondary":null}}}"#;
        let newer = br#"{"timestamp":2000,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":95,"window_minutes":10080,"resets_at":100000},"secondary":null}}}"#;
        let previous = quota_snapshot_after_stdout(
            &quota_base("codex"),
            &observe("codex", newer, &outcome, &markers, 3000),
        )
        .unwrap();
        let updated = quota_snapshot_after_stdout(
            &previous,
            &observe("codex", older, &outcome, &markers, 4000),
        )
        .unwrap_or(previous);
        assert_eq!(updated.weekly_remaining_pct, Some(5));
        assert_eq!(updated.weekly_observed_unix, Some(2000));
        let expired = quota_snapshot_after_stdout(
            &quota_base("codex"),
            &observe("codex", older, &outcome, &markers, 30000),
        )
        .unwrap();
        assert_eq!(
            expired.weekly_remaining_pct, None,
            "late harvest cannot renew TTL"
        );
    }

    #[test]
    fn s17_2_claude_untimed_reverse_observations_never_raise_remaining_or_extend_ttl() {
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        // Job A started at 1000, job B at 2000; B is collected first.
        let event = |used, five| {
            serde_json::to_vec(&serde_json::json!({
                "type":"rate_limit_event", "rate_limit_info":{"unifiedWindows":{
                    "seven_day":{"utilization":used,"resetsAt":100000},
                    "five_hour":{"utilization":five,"resetsAt":10000}
                }}
            }))
            .unwrap()
        };
        let b = event(0.35, 0.2);
        let previous = quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe("claude", &b, &outcome, &markers, 2000),
        )
        .unwrap();
        let a = event(0.95, 1.0);
        let updated = quota_snapshot_after_stdout(
            &previous,
            &observe("claude", &a, &outcome, &markers, 1000),
        )
        .unwrap_or(previous);
        assert_eq!(updated.weekly_remaining_pct, Some(5));
        assert!(updated.five_hour_exhausted);
        let later = event(0.1, 0.0);
        let still = quota_snapshot_after_stdout(
            &updated,
            &observe("claude", &later, &outcome, &markers, 4000),
        )
        .unwrap_or(updated);
        assert_eq!(still.weekly_remaining_pct, Some(5));
        assert!(still.five_hour_exhausted);
        assert_eq!(still.weekly_reset_unix, Some(100000));
        assert_eq!(still.five_hour_reset_unix, Some(10000));
        assert!(still.weekly_observed_unix.unwrap() <= 2000);
        let at_reset = merge_quota_windows(&still, &[], 100000, 21600);
        assert_eq!(at_reset.weekly_remaining_pct, None);
        assert!(!at_reset.five_hour_exhausted);
    }

    #[test]
    fn s17_2_configured_quota_ttl_persists_harvest_window() {
        use thala_domain::snapshot::Snapshot;
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        let event = br#"{"timestamp":1000,"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.35,"resetsAt":100000}}}}"#;
        for (ttl, now, remaining) in [(3600, 5000, None), (50000, 30000, Some(65))] {
            let connection = thala_store::connection::open_in_memory().unwrap();
            let facts = ClaimFactsBuilder::new("harvest-ttl").build();
            write_claim_facts_fixture(&connection, &facts).unwrap();
            let mut observation = observe("claude", event, &outcome, &markers, 1000);
            observation.weekly_ttl_secs = ttl;
            let quota = quota_snapshot_after_stdout(&quota_base("claude"), &observation).unwrap();
            assert_eq!(quota.valid_until_unix, Some(1000 + ttl));
            thala_store::write::insert_snapshot(
                &connection,
                &Snapshot::new(SnapshotKind::Quota, Seq(1000), SnapshotBody::Quota(quota)).unwrap(),
            )
            .unwrap();
            let reloaded = thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
                &connection,
                &facts.claim.id,
                "runtime",
                now,
                ttl,
            )
            .unwrap();
            assert_eq!(
                reloaded.resources.subscriptions[0].weekly_remaining_pct,
                remaining
            );
        }
    }

    #[test]
    fn s17_2_claude_untimed_depletion_after_previous_ttl_still_blocks() {
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        let b = br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.35,"resetsAt":100000}}}}"#;
        let previous = quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe("claude", b, &outcome, &markers, 2000),
        )
        .unwrap();
        // B has expired by collection; A started earlier but carries a depletion upgrade.
        let previous = merge_quota_windows(&previous, &[], 30000, 21600);
        assert_eq!(previous.weekly_remaining_pct, None);
        let a = br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.95,"resetsAt":100000}}}}"#;
        let mut observation = observe("claude", a, &outcome, &markers, 30000);
        observation.launched_unix = 1000;
        let updated = quota_snapshot_after_stdout(&previous, &observation).unwrap_or(previous);
        assert_eq!(updated.weekly_remaining_pct, Some(5));
        assert_eq!(updated.weekly_reset_unix, Some(100000));
        assert_eq!(updated.weekly_observed_unix, Some(2000));
        assert_eq!(
            merge_quota_windows(&updated, &[], 100000, 21600).weekly_remaining_pct,
            None
        );
    }

    #[test]
    fn s17_2_terminal_failure_preserves_other_quota_windows() {
        use thala_domain::agent::FailureMarker;
        let completed = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let empty = BTreeSet::new();
        let both = br#"{"timestamp":2000,"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.95,"resetsAt":100000},"five_hour":{"utilization":1.0,"resetsAt":10000}}}}"#;
        let previous = quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe("claude", both, &completed, &empty, 3000),
        )
        .unwrap();
        for (failure, marker) in [
            (FailureClass::RateLimited, Some(FailureMarker::RateLimited)),
            (FailureClass::WeeklyQuotaExhausted, None),
            (
                FailureClass::ModelUnavailable,
                Some(FailureMarker::FiveHourExhausted),
            ),
        ] {
            let outcome = JobOutcome::Failed(failure);
            let markers = marker.into_iter().collect();
            for (base, stdout) in [
                (&previous, b"".as_slice()),
                (&quota_base("claude"), both.as_slice()),
            ] {
                let mut observation = observe("claude", stdout, &outcome, &markers, 4000);
                observation.retry_after_secs = Some(30);
                let updated = quota_snapshot_after_stdout(base, &observation).unwrap();
                assert!(
                    updated.weekly_remaining_pct.is_some_and(|pct| pct <= 5),
                    "{failure:?}: {updated:?}"
                );
                assert!(updated.five_hour_exhausted, "{failure:?}: {updated:?}");
                assert_eq!(updated.weekly_reset_unix, Some(100000));
                assert_eq!(updated.five_hour_reset_unix, Some(10000));
                if failure == FailureClass::RateLimited {
                    assert_eq!(updated.weekly_observed_unix, Some(2000));
                    assert_eq!(updated.five_hour_observed_unix, Some(2000));
                    assert_eq!(updated.rate_limited_retry_after_secs, Some(30));
                }
                let after_rpm = merge_quota_windows(&updated, &[], 4030, 21600);
                assert!(after_rpm.weekly_remaining_pct.is_some_and(|pct| pct <= 5));
                assert!(after_rpm.five_hour_exhausted);
            }
        }
    }

    #[test]
    fn s17_2_claude_untimed_observation_keeps_existing_ttl_anchor() {
        let outcome = JobOutcome::Completed {
            payload: serde_json::json!({}),
        };
        let markers = BTreeSet::new();
        let event = br#"{"type":"rate_limit_event","rate_limit_info":{"unifiedWindows":{"seven_day":{"utilization":0.35,"resetsAt":100000}}}}"#;
        let previous = quota_snapshot_after_stdout(
            &quota_base("claude"),
            &observe("claude", event, &outcome, &markers, 1000),
        )
        .unwrap();
        let later = quota_snapshot_after_stdout(
            &previous,
            &observe("claude", event, &outcome, &markers, 2000),
        )
        .unwrap_or(previous);
        assert_eq!(later.weekly_observed_unix, Some(1000));
        assert_eq!(later.valid_until_unix, Some(22600));
        assert_eq!(
            merge_quota_windows(&later, &[], 22600, 21600).weekly_remaining_pct,
            None
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn s11_6_usage_reads_log_through_search_only_parent() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("search-only");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("stdout.log");
        fs::write(&path, b"{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1200,\"output_tokens\":800}}\n").unwrap();
        // Root-mode fixtures have a root-owned 0711 ancestor: Core can search it,
        // but cannot list it. Owner execute-only reproduces that boundary without root.
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o100)).unwrap();
        assert!(
            fs::read(&path).is_ok(),
            "ordinary pathname lookup needs only search permission"
        );
        let output = compact_job_events(&path, 0);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let output = output.expect("Core must read logs through searchable ancestors");
        let usage = usage_from_stdout(
            "codex",
            &JobRef {
                job: JobId::from("search-only"),
                attempt: 1,
            },
            &AgentModel {
                harness: "codex".into(),
                model: "gpt-6-luna".into(),
            },
            &output,
        )
        .expect("Core must retain the actual job usage");
        assert_eq!((usage.input_tokens, usage.output_tokens), (1200, 800));
    }

    #[test]
    #[cfg(unix)]
    fn s11_6_usage_rejects_symlink_in_log_or_parent() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("stdout.log"), b"{}\n").unwrap();
        symlink(&real, root.path().join("linked-parent")).unwrap();
        symlink(real.join("stdout.log"), root.path().join("linked-log")).unwrap();
        for path in [
            root.path().join("linked-parent/stdout.log"),
            root.path().join("linked-log"),
            real,
        ] {
            assert!(
                compact_job_events(&path, 0).is_err(),
                "unsafe job log: {}",
                path.display()
            );
        }
    }

    #[test]
    fn s12_usage_stream_keeps_pi_event_after_oversized_line() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let mut file = fs::File::create(root.path().join("stdout.log")).unwrap();
        file.write_all(&vec![b'x'; 16 * 1024 * 1024 + 1]).unwrap();
        writeln!(file).unwrap();
        writeln!(file, "{{\"unterminated\":").unwrap();
        writeln!(file, r#"{{"type":"message_end","message":{{"role":"assistant","model":"m","usage":{{"input":1200,"output":800,"cacheRead":0,"cacheWrite":0,"totalTokens":2000}}}}}}"#).unwrap();
        drop(file);
        let output = read_job_stdout(root.path());
        let usage = usage_from_stdout(
            "pi",
            &JobRef {
                job: JobId::from("pretty-response"),
                attempt: 1,
            },
            &AgentModel {
                harness: "pi".into(),
                model: "m".into(),
            },
            &output,
        )
        .expect("pi usage after an oversized line remains observable");
        assert_eq!((usage.input_tokens, usage.output_tokens), (1200, 800));
    }
    #[test]
    fn s12_settle_overrun_long_stdout_sums_every_pi_usage_event() {
        use std::io::Write;
        let event = |input: u64, output: u64| {
            format!(
                r#"{{"type":"message_end","message":{{"role":"assistant","model":"m","usage":{{"input":{input},"output":{output},"cacheRead":0,"cacheWrite":0,"totalTokens":{}}}}}}}"#,
                input + output
            )
        };
        let temp = tempfile::tempdir().unwrap();
        let mut file = fs::File::create(temp.path().join("stdout.log")).unwrap();
        writeln!(file, "{}", event(100_000, 0)).unwrap();
        for _ in 0..17000 {
            writeln!(file, "{}", "x".repeat(1024)).unwrap();
        }
        writeln!(file, "{}", event(150_000, 0)).unwrap();
        let bytes = read_job_stdout(temp.path());
        let job = JobRef {
            job: JobId::from("long-usage"),
            attempt: 1,
        };
        let model = AgentModel {
            harness: "pi".into(),
            model: "m".into(),
        };
        let usage = usage_from_stdout("pi", &job, &model, &bytes)
            .expect("every pi API call survives total log length");
        assert_eq!(usage.input_tokens, 250_000);

        // A malformed later usage makes the total unknowable: unobservable, never undercounted.
        writeln!(
            file,
            r#"{{"type":"message_end","message":{{"role":"assistant","model":"m","usage":{{}}}}}}"#
        )
        .unwrap();
        drop(file);
        let bytes = read_job_stdout(temp.path());
        assert!(usage_from_stdout("pi", &job, &model, &bytes).is_none());
    }

    // These fixtures run the real harvest entry point and real SQLite transactions. No harness
    // process or external endpoint is needed; a durable process-tree exit is already recorded.
    #[cfg(unix)]
    mod wp7_collection {
        include!("../tests/common/m4_wp7.rs");

        #[test]
        fn shared_quota_harvest_uses_other_models_observation() {
            for harness in ["claude", "agy"] {
                let (root, connection, config, job, launch) = fixture(harness);
                let mut other = quota_base(harness);
                other.agent_model.model = "other".into();
                other.weekly_remaining_pct = Some(65);
                other.weekly_reset_unix = Some(100000);
                other.observed_unix = Some(2000);
                other.weekly_observed_unix = Some(2000);
                thala_store::write::insert_snapshot(
                    &connection,
                    &thala_domain::snapshot::Snapshot::new(
                        SnapshotKind::Quota,
                        Seq(2000),
                        SnapshotBody::Quota(other),
                    )
                    .unwrap(),
                )
                .unwrap();
                let dir = root.path().join("job-wp7-collect@1");
                forward_wrapper_quota(&dir, &launch, 1000);
                let samples: serde_json::Value = serde_json::from_str(include_str!(
                    "../tests/fixtures/m4_wp7/claude-stream-samples.json"
                ))
                .unwrap();
                let mut event = samples["events"][0]["event"].clone();
                event["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"] =
                    0.95.into();
                event["rate_limit_info"]["unifiedWindows"]["seven_day"]["resetsAt"] = 100000.into();
                fs::write(dir.join("stdout.log"), serde_json::to_vec(&event).unwrap()).unwrap();
                collect(&connection, &config, &job, 4000);
                let facts = thala_store::facts::load_claim_facts_with_runtime(
                    &connection,
                    &job.claim,
                    "wp7-runtime",
                    4000,
                )
                .unwrap();
                let rows: Vec<_> = facts
                    .resources
                    .subscriptions
                    .iter()
                    .filter(|r| r.subscription == harness)
                    .collect();
                let other = rows
                    .iter()
                    .find(|r| r.agent_model.model == "other")
                    .unwrap();
                assert_eq!(
                    other.weekly_remaining_pct,
                    Some(if harness == "claude" { 5 } else { 65 })
                );
                if harness == "claude" {
                    let current = rows
                        .iter()
                        .find(|r| r.agent_model == job.agent_model)
                        .unwrap();
                    assert_eq!(current.weekly_remaining_pct, Some(5));
                    assert_eq!(current.weekly_observed_unix, Some(2000));
                }
            }
        }

        #[test]
        fn local_leased_harvest_waits_for_root_digest() {
            let (root, connection, config, job, mut launch) = fixture("codex");
            let worktree = root.path().join("worktree");
            fs::create_dir(&worktree).unwrap();
            launch.worktree_path = Some(worktree.display().to_string());
            crate::envelope_io::write_json_atomic(
                root.path().join("job-wp7-collect@1/launch.json"),
                &launch,
            )
            .unwrap();
            connection.execute(
                "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq) VALUES ('local-test:1', 'builder', 39999, 39999, ?1, 1, 4)",
                [job.r#ref.job.as_ref()],
            ).unwrap();
            thala_store::write::mark_uid_processes_cleared(&connection, &job.r#ref).unwrap();
            let git = thala_git::cli::GitCli::open(root.path()).unwrap();
            let process = crate::platform::unix::process_tree_port(BTreeMap::new());
            harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &process, 3000).unwrap();
            assert_eq!(
                thala_store::facts::latest_harvest_digest_request(&connection, &job.r#ref).unwrap(),
                Some(1)
            );
            let count: i64 = connection
                .query_row(
                    "SELECT count(*) FROM worktree_digests WHERE checkpoint = 'agent_exited'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 0);
            let collected: i64 = connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id = ?1",
                    [job.r#ref.job.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(collected, 0);
        }

        #[test]
        fn local_harvest_digest_responses_and_unleased_path() {
            for (leased, changed) in [(true, false), (true, true), (false, false)] {
                let (root, connection, config, job, mut launch) = fixture("codex");
                let worktree = root.path().join("worktree");
                fs::create_dir_all(worktree.join(".git")).unwrap();
                fs::write(worktree.join(".git/HEAD"), format!("{}\n", "a".repeat(40))).unwrap();
                fs::write(worktree.join("output"), b"result").unwrap();
                launch.worktree_path = Some(worktree.display().to_string());
                let dir = root.path().join("job-wp7-collect@1");
                crate::envelope_io::write_json_atomic(dir.join("launch.json"), &launch).unwrap();
                forward_wrapper_quota(&dir, &launch, 1000);
                let mut terminal: TerminalRecord =
                    crate::envelope_io::read_json(dir.join("terminal.json")).unwrap();
                terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
                    head_branch: None,
                    head_commit: None,
                    head_descends_from_launch: true,
                    registered_branch: None,
                    worktrees_after: BTreeSet::new(),
                    seed_digests_after: BTreeMap::new(),
                });
                crate::envelope_io::write_json_atomic(dir.join("terminal.json"), &terminal)
                    .unwrap();
                if leased {
                    connection.execute(
                        "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq) VALUES ('local-test:1', 'builder', 39999, 39999, ?1, 1, 4)",
                        [job.r#ref.job.as_ref()],
                    ).unwrap();
                    thala_store::write::mark_uid_processes_cleared(&connection, &job.r#ref)
                        .unwrap();
                    crate::worktree_digest::record_checkpoint(
                        &connection,
                        &job.r#ref,
                        thala_domain::intervention::JobCheckpointKind::AgentExited,
                        &worktree,
                        root.path(),
                        2999,
                    )
                    .unwrap();
                }
                let git = thala_git::cli::GitCli::open(root.path()).unwrap();
                let process = crate::platform::unix::process_tree_port(BTreeMap::new());
                harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &process, 3000)
                    .unwrap();
                let request =
                    thala_store::facts::latest_harvest_digest_request(&connection, &job.r#ref)
                        .unwrap();
                if leased {
                    assert_eq!(request, Some(1));
                    assert!(
                        thala_store::facts::load_job_results(&connection, &job.claim)
                            .unwrap()
                            .is_empty()
                    );
                    if changed {
                        fs::write(worktree.join("output"), b"changed").unwrap();
                    }
                    crate::worktree_digest::answer_harvest_request(
                        &connection,
                        &job.r#ref,
                        1,
                        Ok(&worktree),
                        root.path(),
                        3001,
                    )
                    .unwrap();
                    harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &process, 3002)
                        .unwrap();
                } else {
                    assert_eq!(request, None);
                    let count: i64 = connection.query_row(
                        "SELECT count(*) FROM worktree_digests WHERE checkpoint IN ('agent_exited', 'before_harvest')",
                        [], |row| row.get(0)).unwrap();
                    assert_eq!(count, 2);
                }
                let results =
                    thala_store::facts::load_job_results(&connection, &job.claim).unwrap();
                let result = results
                    .iter()
                    .find(|result| result.binding.job == job.r#ref)
                    .unwrap();
                if changed {
                    assert!(matches!(
                        result.outcome,
                        JobOutcome::Failed(FailureClass::Sandbox)
                    ));
                    let detections: i64 = connection
                        .query_row("SELECT count(*) FROM interventions", [], |row| row.get(0))
                        .unwrap();
                    assert_eq!(detections, 1);
                } else {
                    assert!(
                        matches!(result.outcome, JobOutcome::Completed { .. }),
                        "{:?}",
                        result.outcome
                    );
                }
            }
        }

        fn fixture_builder(
            harness: &str,
        ) -> (
            tempfile::TempDir,
            thala_store::connection::StoreConnectionReceipt,
            DaemonConfig,
            Job,
            LaunchRecord,
        ) {
            let root = tempfile::tempdir().unwrap();
            let git_config = root.path().join("gitconfig");
            fs::write(&git_config, b"").unwrap();
            assert!(std::process::Command::new("git")
                .env_clear()
                .env("HOME", root.path())
                .env("GIT_CONFIG_GLOBAL", git_config)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root.path())
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success());
            let connection =
                thala_store::connection::open_path(&root.path().join("state.db")).unwrap();
            let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp7-harvest").build();
            let model = AgentModel {
                harness: harness.into(),
                model: "m".into(),
            };
            facts.authorization.allowed_agent_models.push(model.clone());
            facts.authorization.max_concurrent_jobs_per_subscription = 3;
            facts.authorization.max_concurrent_jobs_global = 8;
            facts.authorization.api_fallback =
                thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
            thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
            let config: DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": { "state_dir": root.path(), "state_db": root.path().join("state.db"),
            "runtime_root":root.path(),"worktree_root":root.path(),"isolation_root":root.path(),
            "job_home_root":root.path(),"skill_mount_root":root.path(),"skills_root":root.path(),
            "skill_cache_root":root.path(),"credential_source_home":root.path(),"monitor_endpoint":root.path().join("monitor.sock") },
        "repo_dir":root.path(),"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,
        "discovery_concurrency":1,"launch_quota_max_age_secs":3600,"job_timeout_secs":{},"gate_timeout_secs":1,
        "straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":8,
        "job_git_identity":["test","test@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{}
    })).unwrap();
            let budget = Budget::new(
                BudgetId::from("wp7-claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(100),
            )
            .unwrap();
            write::insert_budget(&connection, &budget).unwrap();
            if harness == "pi" {
                write::insert_budget(
                    &connection,
                    &Budget::new(
                        BudgetId::from("api:pi:p:v1"),
                        BudgetScope::Api,
                        BudgetOwner::Api {
                            provider: "pi:p".into(),
                        },
                        Units(200),
                    )
                    .unwrap(),
                )
                .unwrap();
            } else {
                write::insert_snapshot(
                    &connection,
                    &thala_domain::snapshot::Snapshot::new(
                        SnapshotKind::Quota,
                        Seq(1),
                        SnapshotBody::Quota(quota_base(harness)),
                    )
                    .unwrap(),
                )
                .unwrap();
            }
            let stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.persona == Persona::Builder)
                .unwrap();
            let mut job = Job {
                r#ref: JobRef {
                    job: JobId::from("wp7-builder"),
                    attempt: 1,
                },
                claim: facts.claim.id.clone(),
                stage: stage.id.clone(),
                persona: stage.persona,
                agent_model: model.clone(),
                shell: Shell::Bash,
                stage_contract_digest: stage.contract_digest(),
                input: InputManifest {
                    skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                    required_skill_digests: BTreeSet::new(),
                    seed_inputs: BTreeMap::new(),
                    candidate_input: None,
                    ship_candidate_input: None,
                    memory_bundle: None,
                    expected_build: None,
                    child_inputs: BTreeMap::new(),
                },
                reservation: ReservationId::from("wp7-reserve"),
                generation: 0,
                state: JobState::Ready,
                last_runtime_envelope: None,
                current: true,
            };
            let ledger = |id: &str, kind| LedgerEntry {
                id: LedgerEntryId::from(id),
                budget: budget.id.clone(),
                reservation: job.reservation.clone(),
                kind,
                amount: Units(1),
                job: None,
                settlement_key: None,
                seq: Seq(0),
            };
            let record = DispatchRecord {
                job: job.clone(),
                estimate: ledger("wp7-estimate", LedgerKind::Estimate),
                reserve: ledger("wp7-reserve", LedgerKind::Reserve),
            };
            let trace = thala_domain::resource::fallback_trace(
                std::slice::from_ref(&model),
                &thala_domain::resource::ResourceFacts {
                    subscriptions: vec![],
                    api_budget_remaining: Units(200),
                    running_jobs_global: 0,
                    running_jobs_per_subscription: BTreeMap::new(),
                    workspace_capacity: 8,
                    subscription_reservations: vec![],
                    concurrency_limits: None,
                    running_jobs_per_provider: Default::default(),
                    provider_of_model: Default::default(),
                    capability_tiers: None,
                    reviewer_tier_rule: Default::default(),
                    reservation_quota_pct: Default::default(),
                    policy_slot_caps: Default::default(),
                },
                thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions,
                Units(100),
            );
            assert_eq!(
                write::dispatch_job_with_api_budget_and_trace(
                    &connection,
                    &record,
                    8,
                    1000,
                    (harness == "pi").then_some("p"),
                    (harness == "pi").then_some(Units(100)),
                    Some(&trace),
                    &pi_provider_mapping(&record.job.agent_model),
                )
                .unwrap(),
                write::DispatchOutcome::Dispatched
            );
            let envelope = RuntimeEnvelope {
                runtime_instance_id: "wp7-runtime".into(),
                pid: 99999999,
                process_start_time: 1,
                process_group_id: 99999999,
                nonce: "wp7-nonce".into(),
            };
            connection.execute(
                "UPDATE jobs SET state = 'launched', runtime_instance_id = ?1, pid = ?2, process_start_time = ?3, process_group_id = ?4, nonce = ?5, launched_unix = 1000 WHERE job_id = ?6 AND attempt = ?7",
                rusqlite::params![envelope.runtime_instance_id, envelope.pid, envelope.process_start_time, envelope.process_group_id, envelope.nonce, job.r#ref.job.as_ref(), job.r#ref.attempt],
            ).unwrap();
            connection.execute("INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq) VALUES (?1, ?2, 'wp7-runtime', 'daemon', 'tree_exited', 1000)", rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt]).unwrap();
            job.state = JobState::Launched(envelope.clone());
            job.last_runtime_envelope = Some(envelope.clone());
            let home = root.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let launch = LaunchRecord {
                format_version: 1,
                job: job.r#ref.clone(),
                claim: job.claim.clone(),
                stage: job.stage.clone(),
                persona: job.persona,
                kind: LaunchKind::Harness,
                agent_model: model,
                shell: Shell::Bash,
                shell_program: "bash".into(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                skill_list_digest: job.input.skill_list_digest,
                materialized_skills: vec![],
                skill_mount: home.to_string_lossy().into(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                nonce: envelope.nonce.clone(),
                isolation: JobIsolation::UidSeparated,
                worktree_path: None,
                job_home: home.to_string_lossy().into(),
                argv: vec![],
                env: BTreeMap::new(),
                uid_gid: None,
                timeout_secs: 60,
                launch_commit: None,
                worktrees_before: BTreeSet::new(),
                seed_digests: BTreeMap::new(),
                checkout_baseline_digest: None,
                build_input: None,
            };
            let runtime = RuntimeRecord {
                format_version: 1,
                job: job.r#ref.clone(),
                envelope: envelope.clone(),
                resolved_agent_model: job.agent_model.clone(),
                process_tree: ProcessTreeRef::ProcessGroup {
                    pgid: envelope.process_group_id,
                },
                isolation: JobIsolation::UidSeparated,
                launched_unix: 1000,
            };
            let dir = root.path().join("job-wp7-builder@1");
            fs::create_dir_all(&dir).unwrap();
            crate::envelope_io::write_json_atomic(dir.join("launch.json"), &launch).unwrap();
            crate::envelope_io::write_json_atomic(dir.join("runtime.json"), &runtime).unwrap();
            (root, connection, config, job, launch)
        }

        #[test]
        fn local_builder_harvest_uses_root_digest() {
            use thala_domain::ids::CommitId;
            for changed in [false, true] {
                let (root, connection, mut config, job, mut launch) = fixture_builder("codex");
                let run_git = |path: &Path, args: &[&str]| {
                    let output = std::process::Command::new("git")
                        .env_remove("GIT_OBJECT_DIRECTORY")
                        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                        .env("HOME", root.path())
                        .env("GIT_CONFIG_NOSYSTEM", "1")
                        .env("GIT_CONFIG_GLOBAL", root.path().join("gitconfig"))
                        .arg("-C")
                        .arg(path)
                        .args(args)
                        .output()
                        .unwrap();
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    String::from_utf8(output.stdout).unwrap().trim().to_owned()
                };
                run_git(
                    root.path(),
                    &["config", "user.email", "test@example.invalid"],
                );
                run_git(root.path(), &["config", "user.name", "test"]);
                fs::write(root.path().join("seed"), b"seed").unwrap();
                run_git(root.path(), &["add", "seed"]);
                run_git(root.path(), &["commit", "-qm", "seed"]);
                let base = run_git(root.path(), &["rev-parse", "HEAD"]);
                let worktree = root.path().join("worktree");
                run_git(
                    root.path(),
                    &[
                        "worktree",
                        "add",
                        "--detach",
                        worktree.to_str().unwrap(),
                        "HEAD",
                    ],
                );
                fs::write(worktree.join("output"), b"result").unwrap();
                run_git(&worktree, &["add", "output"]);
                run_git(&worktree, &["commit", "-qm", "result"]);
                let head = run_git(&worktree, &["rev-parse", "HEAD"]);
                launch.persona = Persona::Builder;
                launch.worktree_path = Some(worktree.display().to_string());
                launch.launch_commit = Some(CommitId::from(base));
                config.paths.import_quarantine_root =
                    root.path().join("quarantine").display().to_string();
                connection.execute("INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, branch, created_seq) VALUES ('local-builder@1', ?1, ?2, ?3, ?4, 'thala/local-builder', 1001)", rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt, job.claim.as_ref(), worktree.display().to_string()]).unwrap();
                connection.execute("INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('local-builder@1', 1001, 'intended')", []).unwrap();
                let dir = root.path().join("job-wp7-builder@1");
                crate::envelope_io::write_json_atomic(dir.join("launch.json"), &launch).unwrap();
                forward_wrapper_quota(&dir, &launch, 1000);
                let mut terminal: TerminalRecord =
                    crate::envelope_io::read_json(dir.join("terminal.json")).unwrap();
                terminal.workspace_check = Some(thala_domain::job::WorkspaceCheckFacts {
                    head_branch: None,
                    head_commit: Some(CommitId::from(head)),
                    head_descends_from_launch: true,
                    registered_branch: None,
                    worktrees_after: BTreeSet::new(),
                    seed_digests_after: BTreeMap::new(),
                });
                crate::envelope_io::write_json_atomic(dir.join("terminal.json"), &terminal)
                    .unwrap();
                connection.execute("INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq) VALUES ('local-test:1', 'builder', 39999, 39999, ?1, 1, 4)", [job.r#ref.job.as_ref()]).unwrap();
                thala_store::write::mark_uid_processes_cleared(&connection, &job.r#ref).unwrap();
                crate::worktree_digest::record_checkpoint(
                    &connection,
                    &job.r#ref,
                    thala_domain::intervention::JobCheckpointKind::AgentExited,
                    &worktree,
                    root.path(),
                    2999,
                )
                .unwrap();
                let git = thala_git::cli::GitCli::open(root.path()).unwrap();
                let process = crate::platform::unix::process_tree_port(BTreeMap::new());
                harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &process, 3000)
                    .unwrap();
                assert_eq!(
                    thala_store::facts::latest_harvest_digest_request(&connection, &job.r#ref)
                        .unwrap(),
                    Some(1)
                );
                assert!(
                    thala_store::facts::load_job_results(&connection, &job.claim)
                        .unwrap()
                        .is_empty()
                );
                if changed {
                    fs::write(worktree.join("output"), b"changed").unwrap();
                }
                crate::worktree_digest::answer_harvest_request(
                    &connection,
                    &job.r#ref,
                    1,
                    Ok(&worktree),
                    root.path(),
                    3001,
                )
                .unwrap();
                harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &process, 3002)
                    .unwrap();
                let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
                let result = facts
                    .pending_results
                    .iter()
                    .find(|result| result.binding.job == job.r#ref)
                    .unwrap();
                if changed {
                    assert!(matches!(
                        result.outcome,
                        JobOutcome::Failed(FailureClass::Sandbox)
                    ));
                    assert!(facts.candidates.is_empty());
                } else {
                    assert!(
                        matches!(result.outcome, JobOutcome::Completed { .. }),
                        "{:?}",
                        result.outcome
                    );
                    assert!(facts
                        .candidates
                        .iter()
                        .any(|candidate| candidate.accepted.is_some()));
                }
            }
        }

        #[test]
        fn s11_6_unreadable_stdout_is_diagnosed_once_without_blocking_harvest() {
            let (root, connection, config, job, _) = fixture("codex");
            let stdout = root.path().join("job-wp7-collect@1/stdout.log");
            fs::create_dir(&stdout).unwrap();
            collect(&connection, &config, &job, 3000);
            let path = root.path().join("core.log");
            let diagnostic =
                fs::read_to_string(&path).expect("Core records the actual read failure");
            assert_eq!(diagnostic.matches("job usage 觀測無法讀取").count(), 1);
            assert!(diagnostic.contains("wp7-collect@1"));
            let git = thala_git::cli::GitCli::open(root.path()).unwrap();
            let port = crate::platform::unix::process_tree_port(BTreeMap::new());
            harvest_ready_jobs(&connection, &config, "wp7-runtime", &git, &port, 3001).unwrap();
            assert_eq!(fs::read_to_string(path).unwrap(), diagnostic);
        }
    }

    /// 共同（F-RQ1／F-RQ8）：一座 reviewer + Harness 情境，供 quality 相關單元測試复用。
    /// payload 直接喂給 JobResult 的 Completed 資料；evidence 以「含 findings 的 Fail」
    /// 建模（findings 決定 verdict，quality 不影響）。
    pub(super) fn reviewer_scenario(
        claim_id: &str,
        payload: serde_json::Value,
    ) -> (Job, LaunchRecord, JobResult) {
        let claim = ClaimId::from(claim_id);
        let job_ref = JobRef {
            job: JobId::from("job-rq-scenario"),
            attempt: 1,
        };
        let model = AgentModel {
            harness: "codex".into(),
            model: "m-r".into(),
        };
        let input = InputManifest {
            skill_list_digest: Digest::of(&"input"),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(CandidateId::from("c0")),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        };
        let job = Job {
            r#ref: job_ref.clone(),
            claim: claim.clone(),
            stage: StageId::from("review-1"),
            persona: Persona::Reviewer,
            agent_model: model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: Digest::of(&"stage"),
            input: input.clone(),
            reservation: ReservationId::from("reservation-rq"),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let launch = LaunchRecord {
            format_version: 1,
            job: job_ref.clone(),
            claim: claim.clone(),
            stage: job.stage.clone(),
            persona: Persona::Reviewer,
            kind: LaunchKind::Harness,
            agent_model: model.clone(),
            shell: Shell::Bash,
            shell_program: "bash".into(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: Digest::of(&"input"),
            skill_list_digest: Digest::of(&"input"),
            materialized_skills: Vec::new(),
            skill_mount: "skills".into(),
            runtime_instance_id: "ri-rq".into(),
            nonce: "nonce-rq".into(),
            isolation: thala_domain::job::JobIsolation::SameUidOptIn,
            worktree_path: None,
            job_home: "home".into(),
            argv: Vec::new(),
            env: BTreeMap::new(),
            uid_gid: None,
            timeout_secs: 60,
            launch_commit: None,
            worktrees_before: BTreeSet::new(),
            seed_digests: BTreeMap::new(),
            checkout_baseline_digest: None,
            build_input: Some(BuildInputKind::CurrentCandidate),
        };
        let result: JobResult = serde_json::from_value(serde_json::json!({
            "binding": {
                "job": job_ref,
                "stage_contract_digest": "0000000000000000000000000000000000000000000000000000000000000000",
                "input_manifest_digest": "0000000000000000000000000000000000000000000000000000000000000000",
                "runtime_instance_id": "ri-rq",
                "resolved_agent_model": {"harness": "codex", "model": "m-r"},
                "actual_build": null
            },
            "outcome": {"completed": {"payload": payload}},
            "used_skills": [],
            "result_seq": 0,
            "terminal_exit": 0
        }))
        .expect("valid result");
        (job, launch, result)
    }

    /// Build a valid reviewer evidence source for the quality fixtures. The candidate origin points
    /// at a builder job which is intentionally absent from `facts.jobs`, so its quality builder is
    /// correctly unresolved (`None`).
    fn reviewer_facts(job: &mut Job, launch: &mut LaunchRecord) -> thala_domain::facts::ClaimFacts {
        use thala_domain::plan::StageOutput;
        use thala_testkit::builders::ClaimFactsBuilder;

        let mut facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("tree-rq", "T0")
            .build();
        let candidate = facts
            .candidates
            .first()
            .expect("reviewer fixture has a candidate")
            .id
            .clone();
        let stage = facts
            .plan
            .as_ref()
            .and_then(|plan| {
                plan.stages.iter().find(|stage| {
                    stage.persona == Persona::Reviewer
                        && stage.outputs.contains(&StageOutput::Review)
                })
            })
            .expect("development fixture has a reviewer stage")
            .clone();

        job.claim = facts.claim.id.clone();
        job.input.candidate_input = Some(candidate);
        job.stage = stage.id.clone();
        job.stage_contract_digest = stage.contract_digest();
        launch.claim = job.claim.clone();
        launch.stage = job.stage.clone();
        launch.stage_contract_digest = job.stage_contract_digest;
        launch.input_manifest_digest = Digest::of(&job.input);
        facts.jobs.clear();
        facts
    }

    #[test]
    fn r23_missing_quality_keeps_verdict_unchanged() {
        // 共同（F-RQ1）：相同 findings 分別搭配有 quality 與無 quality 的 payload；兩者皆經
        // 真實 build_evidence 推導 verdict，避免用手工預設的 verdict 形成同義反覆斷言。
        let (mut job, mut launch, result_without_quality) = reviewer_scenario(
            "claim-r23",
            serde_json::json!({
                "findings": [{"id": "finding-1", "disposition": "repair"}]
            }),
        );
        let facts = reviewer_facts(&mut job, &mut launch);
        let mut result_with_quality = result_without_quality.clone();
        let JobOutcome::Completed { payload } = &mut result_with_quality.outcome else {
            panic!("reviewer scenario completes with a payload");
        };
        payload["quality"] = serde_json::json!({
            "correctness": 5,
            "maintainability": 4,
            "scope_discipline": 3,
            "test_change_quality": 2
        });

        let evidence_without_quality =
            build_evidence(&facts, &job, &launch, &result_without_quality)
                .expect("findings produce reviewer evidence without quality");
        let evidence_with_quality = build_evidence(&facts, &job, &launch, &result_with_quality)
            .expect("findings produce reviewer evidence with quality");
        assert_eq!(
            evidence_without_quality.verdict, evidence_with_quality.verdict,
            "quality must not change the findings-derived verdict"
        );
        assert!(matches!(
            &evidence_without_quality.verdict,
            EvidenceVerdict::Fail { findings }
                if findings.len() == 1 && findings[0].id == "finding-1"
        ));

        let record = build_reviewer_quality_record(
            &facts.jobs,
            &job,
            &launch,
            &result_without_quality,
            &evidence_without_quality,
            "m5-quality-1",
        )
        .expect("harvest records a review_quality row even without quality");
        assert_eq!(
            record.capture,
            QualityCaptureKind::Missing {
                reason: QualityMissingReason::Absent
            }
        );
        assert_eq!(record.builder, None);
        assert_eq!(record.prompt_revision, "m5-quality-1");

        // 沒有 findings 的 payload 仍產生 Pass evidence；quality 缺漏不讓 harvest 回傳 None。
        let (mut pass_job, mut pass_launch, pass_result) =
            reviewer_scenario("claim-r23-pass", serde_json::json!({ "findings": [] }));
        let pass_facts = reviewer_facts(&mut pass_job, &mut pass_launch);
        let pass_evidence = build_evidence(&pass_facts, &pass_job, &pass_launch, &pass_result)
            .expect("reviewer payload without findings still produces evidence");
        assert_eq!(pass_evidence.verdict, EvidenceVerdict::Pass);
        let pass_record = build_reviewer_quality_record(
            &pass_facts.jobs,
            &pass_job,
            &pass_launch,
            &pass_result,
            &pass_evidence,
            "m5-quality-1",
        )
        .expect("missing quality does not make harvest omit its quality record");
        assert_eq!(
            pass_record.capture,
            QualityCaptureKind::Missing {
                reason: QualityMissingReason::Absent
            }
        );
    }

    #[test]
    fn r23_builder_bound_from_candidate_origin_job() {
        let (mut reviewer_job, mut reviewer_launch, result) =
            reviewer_scenario("claim-r23-builder", serde_json::json!({ "findings": [] }));
        let mut facts = reviewer_facts(&mut reviewer_job, &mut reviewer_launch);
        let mut evidence = build_evidence(&facts, &reviewer_job, &reviewer_launch, &result)
            .expect("reviewer scenario produces evidence");

        let builder_ref = JobRef {
            job: JobId::from("job-r23-builder"),
            attempt: 2,
        };
        let builder_model = AgentModel {
            harness: "claude".into(),
            model: "claude-haiku-5-5".into(),
        };
        let mut builder_job = reviewer_job.clone();
        builder_job.r#ref = builder_ref.clone();
        builder_job.persona = Persona::Builder;
        builder_job.agent_model = builder_model.clone();
        facts.jobs.push(builder_job);
        evidence.provenance.candidate_origin = Some(CandidateOrigin::JobOutput(builder_ref));

        let record = build_reviewer_quality_record(
            &facts.jobs,
            &reviewer_job,
            &reviewer_launch,
            &result,
            &evidence,
            "m5-quality-1",
        )
        .expect("completed reviewer evidence records quality");
        assert_eq!(record.builder, Some(builder_model));
        assert_eq!(record.reviewer, reviewer_job.agent_model);
        assert_ne!(record.builder, Some(record.reviewer.clone()));

        let non_job_origins = [
            CandidateOrigin::Imported,
            CandidateOrigin::Resync {
                from: CandidateId::from("candidate-parent"),
                new_base: "base-commit".into(),
            },
            CandidateOrigin::ConflictResolution {
                from: CandidateId::from("candidate-parent"),
                ship_candidate: "ship-parent".into(),
            },
            CandidateOrigin::ChildOutput(ClaimId::from("claim-child")),
            CandidateOrigin::Archive {
                from: CandidateId::from("candidate-parent"),
            },
        ];
        for origin in non_job_origins {
            evidence.provenance.candidate_origin = Some(origin);
            let record = build_reviewer_quality_record(
                &facts.jobs,
                &reviewer_job,
                &reviewer_launch,
                &result,
                &evidence,
                "m5-quality-1",
            )
            .expect("completed reviewer evidence records quality");
            assert_eq!(record.builder, None);
        }

        for origin in [
            Some(CandidateOrigin::JobOutput(JobRef {
                job: JobId::from("missing-builder"),
                attempt: 2,
            })),
            None,
        ] {
            evidence.provenance.candidate_origin = origin;
            let record = build_reviewer_quality_record(
                &facts.jobs,
                &reviewer_job,
                &reviewer_launch,
                &result,
                &evidence,
                "m5-quality-1",
            )
            .expect("completed reviewer evidence records quality");
            assert_eq!(record.builder, None);
        }
    }

    #[test]
    fn r23_quality_block_errors_are_recorded_not_fatal_in_harvest() {
        // 共同（F-RQ8）：quality 區塊格式錯誤時，build_reviewer_quality_record 把對應 reason
        // 寫入 capture，永不 panic、永不改變 verdict，harvest 因此不會失敗。
        let cases: &[(&str, serde_json::Value, bool)] = &[
            (
                "malformed-non-integer",
                serde_json::json!({
                    "findings": [],
                    "quality": {"correctness": "high", "maintainability": 2, "scope_discipline": 3, "test_change_quality": 1}
                }),
                true,
            ),
            (
                "out-of-range",
                serde_json::json!({
                    "findings": [],
                    "quality": {"correctness": 6, "maintainability": 2, "scope_discipline": 3, "test_change_quality": 1}
                }),
                true,
            ),
            (
                "incomplete-three-dims",
                serde_json::json!({
                    "findings": [],
                    "quality": {"correctness": 5, "maintainability": 4, "scope_discipline": 3}
                }),
                true,
            ),
            ("missing-key", serde_json::json!({"findings": []}), true),
            (
                "reported-four-dims",
                serde_json::json!({
                    "findings": [],
                    "quality": {"correctness": 5, "maintainability": 4, "scope_discipline": 3, "test_change_quality": 1}
                }),
                false,
            ),
        ];
        for (name, payload, is_missing) in cases {
            let (mut job, mut launch, result) =
                reviewer_scenario(&format!("claim-{name}"), payload.clone());
            let facts = reviewer_facts(&mut job, &mut launch);
            let evidence = build_evidence(&facts, &job, &launch, &result)
                .unwrap_or_else(|| panic!("{name}: reviewer evidence must not fail"));
            let record = build_reviewer_quality_record(
                &facts.jobs,
                &job,
                &launch,
                &result,
                &evidence,
                "m5-quality-1",
            )
            .unwrap_or_else(|| panic!("{name}: build_reviewer_quality_record must not fail"));
            match &record.capture {
                QualityCaptureKind::Missing { .. } => {
                    assert!(*is_missing, "{name}: expected Missing")
                }
                QualityCaptureKind::Reported { .. } => {
                    assert!(!*is_missing, "{name}: expected Reported")
                }
            }
        }
    }

    /// GS1（編排者 10-29）：selector／comparison job 情境。development_m3 加三個已採信 candidate，workflow 改為
    /// `kind`；job 走 `review` stage、以 `StageInput::Spec` 派出（無 candidate 輸入），seed_inputs 依 M2 §6.4：
    /// selector 為全部 candidate 的 id → BuildId，comparison 為 id 排序最前兩個的 `left`／`right` → BuildId。
    fn selection_scenario(
        kind: WorkflowKind,
        payload: serde_json::Value,
    ) -> (
        thala_domain::facts::ClaimFacts,
        Vec<Candidate>,
        Job,
        LaunchRecord,
        JobResult,
    ) {
        use thala_domain::ids::{AcceptanceCriterionId, BuildId};
        use thala_domain::workflow::{ComparisonSchedule, KindParams, SelectionContract};
        use thala_testkit::builders::ClaimFactsBuilder;

        let mut facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("tree-gs1-a", "T0")
            .accepted_candidate("tree-gs1-b", "T0")
            .accepted_candidate("tree-gs1-c", "T0")
            .build();
        facts.workflow.kind = kind;
        facts.workflow.params = match kind {
            WorkflowKind::GenerateSelect => KindParams::GenerateSelect {
                generators: 3,
                selection: SelectionContract {
                    selector: "review".into(),
                    criteria: vec![
                        AcceptanceCriterionId::from("AC-2"),
                        AcceptanceCriterionId::from("AC-unmapped"),
                    ],
                },
            },
            WorkflowKind::CompareTournament => KindParams::CompareTournament {
                comparisons: ComparisonSchedule::RoundRobin,
            },
            other => panic!("selection scenario does not cover {other:?}"),
        };
        let mut candidates = facts.candidates.clone();
        candidates.sort_by(|left, right| left.id.cmp(&right.id));
        let build = |candidate: &Candidate| BuildId::of_candidate(&candidate.identity).0;
        let seed_inputs = if kind == WorkflowKind::GenerateSelect {
            candidates
                .iter()
                .map(|candidate| (candidate.id.0.clone(), build(candidate)))
                .collect()
        } else {
            BTreeMap::from([
                ("left".to_owned(), build(&candidates[0])),
                ("right".to_owned(), build(&candidates[1])),
            ])
        };
        let stage = facts
            .plan
            .as_ref()
            .and_then(|plan| {
                plan.stages
                    .iter()
                    .find(|stage| stage.id == StageId::from("review"))
            })
            .expect("development fixture has a review stage")
            .clone();
        let (mut job, mut launch, result) = reviewer_scenario("claim-gs1", payload);
        job.claim = facts.claim.id.clone();
        job.stage = stage.id.clone();
        job.stage_contract_digest = stage.contract_digest();
        job.input.candidate_input = None;
        job.input.seed_inputs = seed_inputs;
        launch.claim = job.claim.clone();
        launch.stage = job.stage.clone();
        launch.stage_contract_digest = job.stage_contract_digest;
        launch.input_manifest_digest = job.input.digest();
        launch.seed_digests = job.input.seed_inputs.clone();
        launch.build_input = Some(BuildInputKind::NoCandidate);
        facts.jobs.push(job.clone());
        (facts, candidates, job, launch, result)
    }

    /// production 收取順序：先依輸出契約判 OutputInvalid，再組 evidence。
    fn harvest_selection(
        facts: &thala_domain::facts::ClaimFacts,
        job: &Job,
        launch: &LaunchRecord,
        mut result: JobResult,
    ) -> (JobResult, Option<Evidence>) {
        invalidate_selection_output(facts, job, launch, &mut result);
        let evidence = build_evidence(facts, job, launch, &result);
        (result, evidence)
    }

    fn spec_digest(facts: &thala_domain::facts::ClaimFacts) -> Digest {
        facts
            .latest_spec
            .as_ref()
            .unwrap_or(&facts.spec)
            .content_digest()
    }

    #[test]
    fn gs1_selector_recommendation_in_seed_inputs_builds_admissible_selection_evidence() {
        use thala_domain::evidence::{evidence_admissible, evidence_applicability, Applicability};
        use thala_domain::ids::AcceptanceCriterionId;
        use thala_domain::job::ResultAcceptance;

        let (facts, candidates, job, launch, result) =
            selection_scenario(WorkflowKind::GenerateSelect, serde_json::Value::Null);
        let recommended = &candidates[1];
        let mut result = result;
        result.outcome = JobOutcome::Completed {
            payload: serde_json::json!({"findings": [], "recommended": recommended.id}),
        };

        let (result, evidence) = harvest_selection(&facts, &job, &launch, result);
        assert!(
            matches!(result.outcome, JobOutcome::Completed { .. }),
            "a recommendation inside seed_inputs keeps the result completed: {:?}",
            result.outcome
        );
        let evidence = evidence.expect(
            "selector job（StageInput::Spec、seed_inputs 列出候選）的推薦必須組出 selection evidence",
        );
        let subject = EvidenceSubject::Candidate(recommended.id.clone());
        assert_eq!(evidence.subject, subject);
        assert_eq!(evidence.verdict, EvidenceVerdict::Pass);
        assert_eq!(
            evidence.producer,
            EvidenceProducer::Reviewer {
                round: job.r#ref.attempt
            }
        );
        assert_eq!(
            evidence.criteria,
            BTreeSet::from([AcceptanceCriterionId::from("AC-2")]),
            "criteria 為 SelectionContract.criteria 中對得到 spec 驗收標準者（AC-unmapped 略過）"
        );
        assert_eq!(
            evidence.provenance.candidate_origin,
            Some(recommended.lineage.origin.clone())
        );
        assert!(evidence.accepted);
        assert_eq!(
            evidence_admissible(
                &evidence,
                &job,
                &[(result.clone(), ResultAcceptance::Applied)],
                &facts.gates,
                &facts.candidates,
            ),
            Ok(()),
            "store 收取時的 admission 必須接受 selector evidence"
        );
        assert_eq!(
            evidence_applicability(
                &evidence,
                &subject,
                &recommended.surfaces(spec_digest(&facts)),
                &[],
            ),
            Applicability::Applicable,
            "Core 的 selector evidence 判定以被推薦 candidate 的現行 surfaces 檢查"
        );
    }

    #[test]
    fn gs1_selector_recommendation_outside_seed_inputs_or_missing_is_output_invalid() {
        let (facts, candidates, job, launch, result) =
            selection_scenario(WorkflowKind::GenerateSelect, serde_json::Value::Null);
        let mut narrowed_job = job.clone();
        narrowed_job
            .input
            .seed_inputs
            .remove(candidates[2].id.as_ref());
        let cases = [
            (
                "recommended candidate not listed in seed_inputs",
                &narrowed_job,
                serde_json::json!({"findings": [], "recommended": candidates[2].id}),
            ),
            (
                "recommended id is not a candidate",
                &job,
                serde_json::json!({"findings": [], "recommended": "candidate-unknown"}),
            ),
            (
                "recommended field missing",
                &job,
                serde_json::json!({"findings": []}),
            ),
            (
                "recommended is not a candidate id string",
                &job,
                serde_json::json!({"findings": [], "recommended": 7}),
            ),
            ("payload is not an object", &job, serde_json::Value::Null),
        ];
        for (name, job, payload) in cases {
            let mut result = result.clone();
            result.outcome = JobOutcome::Completed { payload };
            let (result, evidence) = harvest_selection(&facts, job, &launch, result);
            assert_eq!(
                result.outcome,
                JobOutcome::Failed(FailureClass::OutputInvalid),
                "{name}: selector 輸出不合契約必須判 OutputInvalid"
            );
            assert!(evidence.is_none(), "{name}: OutputInvalid 不留 evidence");
        }
    }

    #[test]
    fn gs1_comparison_preferred_in_pair_builds_preferred_evidence_counted_by_domain() {
        use thala_domain::evidence::evidence_admissible;
        use thala_domain::job::ResultAcceptance;
        use thala_domain::projection::{workflow_progress, WorkflowProgress};

        let (mut facts, candidates, job, launch, result) =
            selection_scenario(WorkflowKind::CompareTournament, serde_json::Value::Null);
        let (left, right) = (&candidates[0], &candidates[1]);
        let mut result = result;
        result.outcome = JobOutcome::Completed {
            payload: serde_json::json!({"findings": [], "preferred": right.id}),
        };

        let (result, evidence) = harvest_selection(&facts, &job, &launch, result);
        assert!(
            matches!(result.outcome, JobOutcome::Completed { .. }),
            "a winner inside the pair keeps the result completed: {:?}",
            result.outcome
        );
        let evidence = evidence.expect(
            "comparison job（seed_inputs 為 left／right）的 preferred 必須組出 Preferred evidence",
        );
        assert_eq!(
            evidence.subject,
            EvidenceSubject::CandidatePair {
                left: left.id.clone(),
                right: right.id.clone(),
            }
        );
        assert_eq!(
            evidence.verdict,
            EvidenceVerdict::Preferred {
                winner: right.id.clone()
            }
        );
        assert!(matches!(
            evidence.producer,
            EvidenceProducer::Reviewer { .. }
        ));
        assert!(evidence_representable(&evidence));
        assert_eq!(
            evidence_admissible(
                &evidence,
                &job,
                &[(result.clone(), ResultAcceptance::Applied)],
                &facts.gates,
                &facts.candidates,
            ),
            Ok(()),
            "store 收取時的 admission 必須接受 comparison evidence"
        );

        let done = |facts: &thala_domain::facts::ClaimFacts| match workflow_progress(
            &facts.workflow,
            facts,
        ) {
            WorkflowProgress::Comparisons { done, .. } => done,
            other => panic!("compare tournament progress expected, got {other:?}"),
        };
        assert_eq!(done(&facts), 0);
        facts.evidence.push(evidence);
        assert_eq!(
            done(&facts),
            1,
            "domain 的 preferred_winner 必須把 harvest 的 Preferred evidence 視為 applicable"
        );
    }

    #[test]
    fn gs1_comparison_preferred_outside_pair_or_missing_is_output_invalid() {
        let (facts, candidates, job, launch, result) =
            selection_scenario(WorkflowKind::CompareTournament, serde_json::Value::Null);
        let mut one_sided_job = job.clone();
        one_sided_job.input.seed_inputs.remove("right");
        let cases = [
            (
                "preferred candidate outside the pair",
                &job,
                serde_json::json!({"findings": [], "preferred": candidates[2].id}),
            ),
            (
                "preferred field missing",
                &job,
                serde_json::json!({"findings": []}),
            ),
            (
                "preferred is not a candidate id string",
                &job,
                serde_json::json!({"findings": [], "preferred": ["left"]}),
            ),
            (
                "seed_inputs lack the right side of the pair",
                &one_sided_job,
                serde_json::json!({"findings": [], "preferred": candidates[0].id}),
            ),
        ];
        for (name, job, payload) in cases {
            let mut result = result.clone();
            result.outcome = JobOutcome::Completed { payload };
            let (result, evidence) = harvest_selection(&facts, job, &launch, result);
            assert_eq!(
                result.outcome,
                JobOutcome::Failed(FailureClass::OutputInvalid),
                "{name}: comparison 輸出不合契約必須判 OutputInvalid"
            );
            assert!(evidence.is_none(), "{name}: OutputInvalid 不留 evidence");
        }
    }

    #[test]
    fn gs1_candidate_review_jobs_keep_the_findings_contract() {
        // 帶 candidate 輸入的 review job 不是 selector／comparison：沒有推薦欄位也不判 OutputInvalid。
        for kind in [
            WorkflowKind::GenerateSelect,
            WorkflowKind::CompareTournament,
        ] {
            let (facts, candidates, mut job, mut launch, result) =
                selection_scenario(kind, serde_json::json!({"findings": []}));
            job.input.candidate_input = Some(candidates[0].id.clone());
            job.input.seed_inputs.clear();
            launch.input_manifest_digest = job.input.digest();
            launch.seed_digests.clear();
            let (result, evidence) = harvest_selection(&facts, &job, &launch, result);
            assert!(
                matches!(result.outcome, JobOutcome::Completed { .. }),
                "{kind:?}: candidate review job stays completed: {:?}",
                result.outcome
            );
            let evidence = evidence.expect("candidate review job keeps its reviewer evidence");
            assert_eq!(
                evidence.subject,
                EvidenceSubject::Candidate(candidates[0].id.clone())
            );
            assert_eq!(evidence.verdict, EvidenceVerdict::Pass);
        }
        let (mut job, mut launch, result) =
            reviewer_scenario("claim-gs1-plain", serde_json::json!({"findings": []}));
        let facts = reviewer_facts(&mut job, &mut launch);
        let (result, evidence) = harvest_selection(&facts, &job, &launch, result);
        assert!(matches!(result.outcome, JobOutcome::Completed { .. }));
        assert_eq!(
            evidence.expect("plain review evidence").verdict,
            EvidenceVerdict::Pass
        );
    }

    /// GS2（編排者 10-29）：gate job 情境。development_m3 加一個已採信 candidate，`gate_id` 的 gate 改為只宣告
    /// `declared`；`ship` 時另建以 merge queue tip 為目標的 ship candidate 並以它為 job 輸入，否則以 candidate
    /// 為輸入。job 以退出碼 0 完成。
    fn gate_scenario(
        stage_id: &str,
        gate_id: &str,
        declared: &[Surface],
        ship: bool,
    ) -> (
        thala_domain::facts::ClaimFacts,
        Job,
        LaunchRecord,
        JobResult,
    ) {
        use thala_domain::ids::TreeId;
        use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
        use thala_testkit::builders::ClaimFactsBuilder;

        let mut facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("tree-gs2", "T0")
            .build();
        let gate = facts
            .gates
            .iter_mut()
            .find(|gate| gate.id.as_ref() == gate_id)
            .expect("development fixture gate");
        gate.evidence_surfaces = declared.iter().copied().collect();
        let gate = gate.clone();
        let candidate = facts.candidates[0].id.clone();
        let (mut job, mut launch, result) = reviewer_scenario("claim-gs2", serde_json::Value::Null);
        job.claim = facts.claim.id.clone();
        job.stage = StageId::from(stage_id);
        if ship {
            let ship = ShipCandidate::new(
                facts.claim.id.clone(),
                candidate,
                TargetTip {
                    repo: facts.claim.repo.clone(),
                    branch: facts.claim.target_branch.clone(),
                    commit: facts.merge_queue.current_tip.clone(),
                },
                MergeStrategy::MergeCommit,
                TreeId::from("integration-gs2"),
                None,
                Seq(facts.observed_seq.0 + 1),
            );
            job.input.candidate_input = None;
            job.input.ship_candidate_input = Some(ship.id.clone());
            facts.ship_candidates.push(ship);
        } else {
            job.input.candidate_input = Some(candidate);
        }
        launch.claim = job.claim.clone();
        launch.stage = job.stage.clone();
        launch.input_manifest_digest = job.input.digest();
        launch.kind = LaunchKind::Gate {
            gate: gate.identity(),
            command: gate.how_to_execute.clone(),
            required_environment: gate.required_environment.clone(),
            runner: None,
        };
        (facts, job, launch, result)
    }

    #[test]
    fn gs2_ship_gate_declaring_only_integration_tree_evidence_binds_base() {
        use thala_domain::evidence::evidence_admissible;
        use thala_domain::job::ResultAcceptance;

        // ship candidate 的身分本身綁定 base：只宣告 IntegrationTree 的 ship gate，evidence 仍帶 Base 面，
        // 兩面皆為 ship candidate 的現行面（`ship_eligibility` 的 integration 適用性要求兩者，缺 Base 會無界重派）。
        let (facts, job, launch, result) = gate_scenario(
            "integration-gate",
            "integration",
            &[Surface::IntegrationTree],
            true,
        );
        let ship = &facts.ship_candidates[0];
        let evidence = build_evidence(&facts, &job, &launch, &result)
            .expect("completed ship gate result produces evidence");
        assert_eq!(
            evidence.subject,
            EvidenceSubject::ShipCandidate(ship.id.clone())
        );
        assert_eq!(evidence.verdict, EvidenceVerdict::Pass);
        let current = ship
            .surfaces(&facts.candidates[0], spec_digest(&facts))
            .surfaces;
        assert_eq!(
            evidence.required_surfaces,
            BTreeMap::from([
                (Surface::IntegrationTree, Digest::of(&ship.result_tree)),
                (Surface::Base, Digest::of(&ship.expected_target.commit)),
            ]),
            "ship gate evidence 一律帶 Base 面，不依 gate 是否宣告 Base"
        );
        for surface in [Surface::IntegrationTree, Surface::Base] {
            assert_eq!(
                evidence.required_surfaces.get(&surface),
                current.get(&surface),
                "{surface:?} 必須是 ship candidate 的現行面"
            );
        }
        assert_eq!(
            evidence_admissible(
                &evidence,
                &job,
                &[(result, ResultAcceptance::Applied)],
                &facts.gates,
                &facts.candidates,
            ),
            Ok(()),
            "store 收取時的 admission 必須接受多帶 Base 的 ship gate evidence"
        );
    }

    #[test]
    fn gs2_candidate_gate_evidence_keeps_declared_surfaces_without_base() {
        // 反例：subject 為 candidate 的 gate evidence 不補 Base，只記 gate 宣告的面。
        let (facts, job, launch, result) = gate_scenario(
            "unit-gate",
            "unit",
            &[Surface::WorkDiff, Surface::Spec],
            false,
        );
        let candidate = &facts.candidates[0];
        let evidence = build_evidence(&facts, &job, &launch, &result)
            .expect("completed candidate gate result produces evidence");
        assert_eq!(
            evidence.subject,
            EvidenceSubject::Candidate(candidate.id.clone())
        );
        assert_eq!(
            evidence
                .required_surfaces
                .keys()
                .copied()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([Surface::WorkDiff, Surface::Spec]),
            "candidate gate evidence 只記 gate 宣告的面"
        );
    }

    #[test]
    fn m5_fixpkg_c_gate_failure_findings_reach_builder_prompt_and_pass_clears_them() {
        use thala_domain::job::JobState;
        let (mut facts, gate_job, launch, mut result) = gate_scenario(
            "unit-gate",
            "unit",
            &[Surface::WorkDiff, Surface::Spec],
            false,
        );
        result.terminal_exit = Some(101);
        let logs = tempfile::tempdir().unwrap();
        fs::write(logs.path().join("stdout.log"), "test f_chd12_expectations ... FAILED\nthread 'f_chd12_expectations' panicked at fixture.rs:7:3:\nF-CHD12 missing allowance\nsecret detail never copied\n").unwrap();
        fs::write(
            logs.path().join("stderr.log"),
            "thread 'other' panicked at fixture.rs:8:3: one-line failure\n",
        )
        .unwrap();
        let mut evidence = build_evidence(&facts, &gate_job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
        let EvidenceVerdict::Fail { findings } = &evidence.verdict else {
            panic!("gate fails");
        };
        assert!(
            findings
                .iter()
                .any(|f| f.id.contains("test f_chd12_expectations ... FAILED")),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.id.contains("F-CHD12 missing allowance")),
            "{findings:?}"
        );
        assert!(
            findings.iter().any(|f| f.id.contains("one-line failure")),
            "{findings:?}"
        );
        assert!(!format!("{findings:?}").contains("secret detail never copied"));
        let mut builder = gate_job.clone();
        builder.r#ref = match &facts.candidates[0].lineage.origin {
            CandidateOrigin::JobOutput(job) => job.clone(),
            _ => panic!("job candidate"),
        };
        builder.stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|s| s.persona == Persona::Builder)
            .unwrap()
            .id
            .clone();
        builder.persona = Persona::Builder;
        builder.state = JobState::Terminal { collected: true };
        facts.jobs.push(builder.clone());
        facts.evidence.push(evidence.clone());
        let mut review = evidence.clone();
        review.id = "fixpkg-review".into();
        review.producer = EvidenceProducer::Reviewer { round: 1 };
        review.verdict = EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: "review: register exact allowance".into(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            }],
        };
        facts.evidence.push(review);
        fixpkg_seq_in_push_order(&mut facts);
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|s| s.id == builder.stage)
            .unwrap();
        let mut prompt = String::new();
        crate::launch::r44_test_prompt(&mut prompt, &facts, stage);
        assert!(prompt.contains("f_chd12_expectations"), "{prompt}");
        assert!(prompt.contains("review: register exact allowance"));
        assert!(prompt.contains(builder.r#ref.job.as_ref()));
        // A passing rerun cannot retain any failure summary.
        result.terminal_exit = Some(0);
        let mut pass = build_evidence(&facts, &gate_job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut pass), &launch, logs.path(), &BTreeMap::new());
        assert_eq!(pass.verdict, EvidenceVerdict::Pass);
    }

    /// M5 出關 P7：修復意見依同一 gate／reviewer 的最新 evidence 判定，正式 store 為每份 evidence 依寫入
    /// 順序發 `evidence_seq`。fixture 依 push 順序補上序號，讓測試加入的 Fail 晚於 `accepted_candidate`
    /// 預置的 Pass（缺序號時 next_step 改以 evidence id 排序，與時間無關）。
    fn fixpkg_seq_in_push_order(facts: &mut thala_domain::facts::ClaimFacts) {
        for (index, evidence) in facts.evidence.iter().enumerate() {
            facts
                .evidence_seq
                .entry(evidence.id.clone())
                .or_insert(Seq(index as u64 + 1));
        }
    }

    fn fixpkg_repair_prompt(facts: &mut thala_domain::facts::ClaimFacts, job: &Job) -> String {
        fixpkg_seq_in_push_order(facts);
        let mut builder = job.clone();
        builder.r#ref = match &facts.candidates[0].lineage.origin {
            CandidateOrigin::JobOutput(job) => job.clone(),
            _ => panic!("fixture requires original builder candidate"),
        };
        builder.stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|s| s.persona == Persona::Builder)
            .unwrap()
            .id
            .clone();
        builder.persona = Persona::Builder;
        builder.state = thala_domain::job::JobState::Terminal { collected: true };
        facts.jobs.push(builder.clone());
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|s| s.id == builder.stage)
            .unwrap();
        let mut prompt = String::new();
        crate::launch::r44_test_prompt(&mut prompt, facts, stage);
        prompt
    }

    fn fixpkg_long_pem_log(header_offset: usize, terminated: bool) -> String {
        let begin = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let end = ["-----END ", "PRIVATE KEY-----"].concat();
        let mut raw = "thread 'long_pem' panicked at ".to_owned();
        let colon = header_offset.min(64 * 1024) - 1;
        raw.push_str(&" ".repeat(colon - raw.len()));
        raw.push(':');
        raw.push_str(&" ".repeat(header_offset - raw.len()));
        raw.push_str(&begin);
        raw.push_str(&" ".repeat(8192));
        raw.push_str("\ntest SYNTHETIC_PEM_BODY_SENTINEL ... FAILED\n");
        // END crosses a later BufReader boundary inside another discarded tail.
        if terminated {
            let end_start = ((raw.len() + 64 * 1024) / 8192 + 1) * 8192 - 7;
            raw.push_str(&" ".repeat(end_start - raw.len()));
            raw.push_str(&end);
            raw.push('\n');
        }
        raw.push_str("test after_pem ... FAILED\n");
        raw
    }

    fn fixpkg_assert_long_pem_redacted(header_offset: usize, terminated: bool) {
        let (mut facts, job, launch, mut result) =
            gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
        result.terminal_exit = Some(101);
        let logs = tempfile::tempdir().unwrap();
        for stream in ["stdout.log", "stderr.log"] {
            fs::write(
                logs.path().join(stream),
                fixpkg_long_pem_log(header_offset, terminated),
            )
            .unwrap();
        }
        let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
        let findings = serde_json::to_string(&evidence.verdict).unwrap();
        facts.evidence.push(evidence);
        let prompt = fixpkg_repair_prompt(&mut facts, &job);
        for text in [&findings, &prompt] {
            assert!(
                !text.contains("SYNTHETIC_PEM_BODY_SENTINEL"),
                "PEM body leaked at header offset {header_offset}, terminated={terminated}"
            );
            assert_eq!(
                text.contains("after_pem"),
                terminated,
                "matching END must restore diagnostics; missing END must keep redacting"
            );
            assert!(text.contains("[REDACTED]"));
        }
    }

    #[test]
    fn m5_fixpkg_scrub_pem_header_before_line_limit() {
        fixpkg_assert_long_pem_redacted(64 * 1024 - 64, true);
    }

    #[test]
    fn m5_fixpkg_scrub_pem_header_after_line_limit() {
        fixpkg_assert_long_pem_redacted(64 * 1024 + 16, true);
        // Split every byte of BEGIN at a subsequent reader-buffer boundary.
        for split in 1..["-----BEGIN ", "PRIVATE KEY-----"].concat().len() {
            fixpkg_assert_long_pem_redacted(64 * 1024 + 8192 - split, true);
        }
    }

    #[test]
    fn m5_fixpkg_scrub_pem_header_across_line_limit() {
        for split in 1..["-----BEGIN ", "PRIVATE KEY-----"].concat().len() {
            fixpkg_assert_long_pem_redacted(64 * 1024 - split, true);
        }
    }

    #[test]
    fn m5_fixpkg_scrub_pem_missing_end_keeps_discarded_header_state() {
        for offset in [64 * 1024 - 64, 64 * 1024 - 4, 64 * 1024 + 16] {
            fixpkg_assert_long_pem_redacted(offset, false);
        }
    }

    #[test]
    fn m5_fixpkg_scrub_tokens_truncated_in_discarded_tail() {
        for prefix in ["sk-", "ghp_", "github_pat_", "AQ.", "AIza"] {
            for offset in [40, 480, 64 * 1024 - 2, 64 * 1024 + 8] {
                let (mut facts, job, launch, mut result) =
                    gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
                result.terminal_exit = Some(101);
                let logs = tempfile::tempdir().unwrap();
                let mut raw = "thread 'long_token' panicked at ".to_owned();
                raw.push_str(&" ".repeat(offset - raw.len()));
                raw.push_str(prefix);
                raw.push_str(&"Q".repeat(128 * 1024));
                raw.push_str("\ntest after_token ... FAILED\n");
                fs::write(logs.path().join("stdout.log"), raw).unwrap();
                let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
                fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
                let findings = serde_json::to_string(&evidence.verdict).unwrap();
                facts.evidence.push(evidence);
                let prompt = fixpkg_repair_prompt(&mut facts, &job);
                for text in [&findings, &prompt] {
                    assert!(
                        !text.contains(&format!("{prefix}QQQQ")),
                        "usable token fragment leaked for {prefix} at {offset}"
                    );
                    assert!(text.contains("after_token"));
                }
            }
        }
    }

    #[test]
    fn m5_fixpkg_review_pem_entire_body_scrubbed_in_findings_and_prompt() {
        let begin = ["-----BEGIN ", "PRIVATE KEY-----"].concat();
        let end = ["-----END ", "PRIVATE KEY-----"].concat();
        for newline in ["\n", "\\n", "\\r\\n"] {
            for terminated in [false, true] {
                let body = "SYNTHETIC_PEM_BODY_SENTINEL";
                // Looks like diagnostics to ensure multiline stream parsing cannot leak it.
                let pem = format!("{begin}{newline}test {body} ... FAILED{newline}thread '{body}' panicked at sentinel.rs:1:1:{newline}{}",
                    if terminated { end.as_str() } else { "" });
                let (mut facts, job, launch, mut result) =
                    gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
                result.terminal_exit = Some(101);
                let logs = tempfile::tempdir().unwrap();
                fs::write(logs.path().join("stdout.log"), format!(
                    "test pem_failure ... FAILED\nthread 'pem_failure' panicked at fixture.rs:1:2:\n{pem}\n")).unwrap();
                let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
                fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
                let findings = serde_json::to_string(&evidence.verdict).unwrap();
                assert!(findings.contains("pem_failure"));
                assert!(!findings.contains(body), "PEM body leaked into findings");
                // Reviewer findings are structured input, bypassing gate-log scrubbing.
                let mut review = evidence.clone();
                review.id = "pem-review".into();
                review.producer = EvidenceProducer::Reviewer { round: 1 };
                review.verdict = EvidenceVerdict::Fail {
                    findings: vec![Finding {
                        id: pem,
                        disposition: thala_domain::evidence::FindingDisposition::Repair,
                    }],
                };
                facts.evidence.extend([evidence, review]);
                let prompt = fixpkg_repair_prompt(&mut facts, &job);
                assert!(prompt.contains("pem_failure"));
                assert!(
                    !prompt.contains(body),
                    "PEM body leaked into builder prompt"
                );
            }
        }
    }

    #[test]
    fn m5_fixpkg_review_credentials_scrubbed_in_findings_and_prompt() {
        let credentials = [
            ["sk-", &"S".repeat(48)].concat(),
            ["ghp_", &"H".repeat(40)].concat(),
            ["github_pat_", &"P".repeat(82)].concat(),
            ["AIza", &"A".repeat(35)].concat(),
            ["AQ.", &"Q".repeat(80)].concat(),
        ];
        for credential in credentials {
            let (mut facts, job, launch, mut result) =
                gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
            result.terminal_exit = Some(101);
            let logs = tempfile::tempdir().unwrap();
            fs::write(
                logs.path().join("stdout.log"),
                format!("thread 'credential_failure' panicked at fixture.rs:1:2: {credential}\n"),
            )
            .unwrap();
            let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
            fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
            assert!(
                !serde_json::to_string(&evidence.verdict)
                    .unwrap()
                    .contains(&credential),
                "credential leaked into findings"
            );
            let mut review = evidence.clone();
            review.id = "credential-review".into();
            review.producer = EvidenceProducer::Reviewer { round: 1 };
            review.verdict = EvidenceVerdict::Fail {
                findings: vec![Finding {
                    id: format!("review: {credential}"),
                    disposition: thala_domain::evidence::FindingDisposition::Repair,
                }],
            };
            facts.evidence.extend([evidence, review]);
            let prompt = fixpkg_repair_prompt(&mut facts, &job);
            assert!(
                !prompt.contains(&credential),
                "credential leaked into builder prompt"
            );
        }
    }

    #[test]
    fn m5_fixpkg_review_resync_and_ship_failures_reach_latest_builder_only() {
        use thala_domain::candidate::{Candidate, CandidateIdentity, Lineage};
        let (mut facts, job, launch, mut result) =
            gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], true);
        result.terminal_exit = Some(101);
        let original = facts.candidates[0].clone();
        let mut acceptance = original.accepted.clone().unwrap();
        acceptance.by_job = None;
        acceptance.by_operation = Some("resync-operation".into());
        let child = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: "resync-tree".into(),
                base: "resync-base".into(),
                work_diff: "resync-diff".into(),
            },
            original.spec_version,
            Lineage {
                parent: Some(original.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: original.id.clone(),
                    new_base: "resync-base".into(),
                },
            },
            Some(acceptance),
        );
        facts.candidates.push(child.clone());
        facts.ship_candidates[0].source = child.id.clone();
        let mut gate = build_evidence(&facts, &job, &launch, &result).unwrap();
        let failure = |id: &str| EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: id.into(),
                disposition: thala_domain::evidence::FindingDisposition::Repair,
            }],
        };
        gate.subject = EvidenceSubject::Candidate(child.id.clone());
        gate.verdict = failure("resync-unit-failure");
        let mut review = gate.clone();
        review.id = "resync-review".into();
        review.producer = EvidenceProducer::Reviewer { round: 1 };
        review.verdict = failure("resync-review-failure");
        let mut ship = gate.clone();
        ship.id = "resync-ship".into();
        ship.subject = EvidenceSubject::ShipCandidate(facts.ship_candidates[0].id.clone());
        ship.verdict = failure("resync-ship-gate-failure");
        facts.evidence.extend([gate, review, ship]);
        let prompt = fixpkg_repair_prompt(&mut facts, &job);
        for expected in [
            "resync-unit-failure",
            "resync-review-failure",
            "resync-ship-gate-failure",
        ] {
            assert!(prompt.contains(expected), "missing {expected}");
        }
        let source_job = facts.jobs.last().unwrap().clone();
        let builder_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|s| s.id == source_job.stage)
            .unwrap();
        // M5 出關 P7（R73）：較新的 attempt 沒有產出 candidate（CandidateNotRetained）時，修復意見仍綁在
        // 原 candidate 上，`builder attempt:` 標出產出該 candidate 的 attempt。
        let mut unchanged = facts.clone();
        let mut newer = source_job.clone();
        newer.r#ref.attempt += 1;
        unchanged.jobs.push(newer);
        let mut prompt = String::new();
        crate::launch::r44_test_prompt(&mut prompt, &unchanged, builder_stage);
        for expected in [
            "resync-unit-failure",
            "resync-review-failure",
            "resync-ship-gate-failure",
        ] {
            assert!(
                prompt.contains(expected),
                "unchanged attempt hid {expected}"
            );
        }
        assert!(prompt.contains(&format!(
            "builder attempt: {}@{}\n",
            source_job.r#ref.job, source_job.r#ref.attempt
        )));
        for invalid in [
            "other-claim",
            "other-stage",
            "newer-candidate",
            "unaccepted",
            "wrong-parent",
            "cycle",
            "imported",
            "foreign-ship",
        ] {
            let mut bad = facts.clone();
            match invalid {
                "other-claim" => bad.candidates[0].claim = "foreign-claim".into(),
                "other-stage" => {
                    for j in &mut bad.jobs {
                        j.stage = "foreign-stage".into();
                    }
                }
                // 較新的 attempt 產出了自己的 candidate：舊 candidate 的 findings 不再帶入。
                "newer-candidate" => {
                    let mut newer = source_job.clone();
                    newer.r#ref.attempt += 1;
                    let mut acceptance = original.accepted.clone().unwrap();
                    acceptance.by_job = Some(newer.r#ref.clone());
                    bad.candidates.push(Candidate::new(
                        bad.claim.id.clone(),
                        CandidateIdentity::Git {
                            tree: "newer-tree".into(),
                            base: "newer-base".into(),
                            work_diff: "newer-diff".into(),
                        },
                        original.spec_version,
                        Lineage {
                            parent: None,
                            origin: CandidateOrigin::JobOutput(newer.r#ref.clone()),
                        },
                        Some(acceptance),
                    ));
                    bad.jobs.push(newer);
                }
                "unaccepted" => bad.candidates[1].accepted = None,
                "wrong-parent" => {
                    bad.candidates[1].lineage.parent = Some("unrelated-parent".into())
                }
                "cycle" => {
                    let id = bad.candidates[1].id.clone();
                    bad.candidates[1].lineage.parent = Some(id.clone());
                    bad.candidates[1].lineage.origin = CandidateOrigin::Resync {
                        from: id,
                        new_base: "resync-base".into(),
                    };
                }
                "imported" => bad.candidates[1].lineage.origin = CandidateOrigin::Imported,
                "foreign-ship" => {
                    bad.ship_candidates[0].claim = "foreign-claim".into();
                }
                _ => unreachable!(),
            }
            let stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|s| s.id == source_job.stage)
                .unwrap();
            let mut prompt = String::new();
            crate::launch::r44_test_prompt(&mut prompt, &bad, stage);
            assert!(
                !prompt.contains("resync-ship-gate-failure"),
                "crossed {invalid}"
            );
            if invalid != "foreign-ship" {
                assert!(!prompt.contains("resync-unit-failure"), "crossed {invalid}");
            }
        }
    }

    #[test]
    fn gate_findings_keep_launch_overrides_and_panic_messages_across_ordinary_lines() {
        let (facts, job, mut launch, mut result) =
            gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
        result.terminal_exit = Some(101);
        let logs = tempfile::tempdir().unwrap();
        let environment = BTreeMap::from([
            ("GH_TOKEN".to_owned(), "host-one".to_owned()),
            ("GITHUB_TOKEN".to_owned(), "host-two".to_owned()),
            ("VERTEX_API_KEY".to_owned(), "host-three".to_owned()),
        ]);
        launch.env.insert("GH_TOKEN".into(), "job-one".into());
        launch.env.insert("GITHUB_TOKEN".into(), String::new());
        let mut text = "ordinary status - ok\n".repeat(1024);
        text.push_str("test host-one job-one host-two host-three ... FAILED\n");
        text.push_str("thread panicked at src:1:2:\n \n\t  \n  job-one failed\n");
        text.push_str("ordinary status - ok\ntest job-one ... FAILED\n");
        text.push_str("-----BEGIN EXAMPLE-----\n");
        text.push_str(&"ordinary status - ok\n".repeat(1024));
        text.push_str("test inside ... FAILED\n");
        text.push_str(&"ordinary status - ok\n".repeat(1024));
        text.push_str("-----END EXAMPLE-----\n");
        text.push_str(&"ordinary status - ok\n".repeat(1024));
        text.push_str("test after ... FAILED\n");
        fs::write(logs.path().join("stdout.log"), text).unwrap();
        let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &environment);
        let EvidenceVerdict::Fail { findings } = &evidence.verdict else {
            panic!("gate 應失敗");
        };
        let ids = findings
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "test host-one [REDACTED] host-two [REDACTED] ... FAILED",
                "thread panicked at src:1:2:",
                "[REDACTED] failed",
                "test [REDACTED] ... FAILED",
                "[REDACTED]",
                "test after ... FAILED",
            ]
        );
    }

    #[test]
    fn m5_fixpkg_c_findings_are_bounded_scrubbed_and_nofollow() {
        let (facts, job, mut launch, mut result) =
            gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
        launch
            .env
            .insert("GH_TOKEN".into(), "synthetic-exact-secret".into());
        result.terminal_exit = Some(101);
        let logs = tempfile::tempdir().unwrap();
        let pem = concat!("-----BEGIN ", "PRIVATE KEY-----");
        let mut raw = format!("test sk-synthetic123 ghp_SYNTHETIC123 github_pat_SYNTHETIC123 synthetic-exact-secret ... FAILED\nthread 'x' panicked at file.rs:1:2:\n{pem}\n");
        raw.push_str(
            &(0..40)
                .map(|i| format!("test many_{i}_{} ... FAILED\n", "長".repeat(100)))
                .collect::<String>(),
        );
        fs::write(logs.path().join("stdout.log"), raw).unwrap();
        let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
        let EvidenceVerdict::Fail { findings } = &evidence.verdict else {
            panic!("failed gate");
        };
        let json = serde_json::to_string(findings).unwrap();
        assert!(!findings.is_empty());
        assert!(
            findings.len() <= 20 && json.len() <= 2048,
            "{} {}",
            findings.len(),
            json.len()
        );
        for secret in [
            "sk-synthetic123",
            "ghp_SYNTHETIC123",
            "github_pat_SYNTHETIC123",
            "synthetic-exact-secret",
            pem,
        ] {
            assert!(!json.contains(secret), "secret copied into findings");
        }
        assert!(json.contains("[REDACTED]"));
        #[cfg(unix)]
        {
            let outside = tempfile::NamedTempFile::new().unwrap();
            fs::write(outside.path(), "test outside ... FAILED\n").unwrap();
            fs::remove_file(logs.path().join("stdout.log")).unwrap();
            std::os::unix::fs::symlink(outside.path(), logs.path().join("stdout.log")).unwrap();
            let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
            fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
            assert!(!format!("{:?}", evidence.verdict).contains("outside"));
        }
    }

    #[test]
    fn m5_fixpkg_c_preserves_early_failure_before_large_success_output() {
        let (facts, job, launch, mut result) =
            gate_scenario("unit-gate", "unit", &[Surface::WorkDiff], false);
        result.terminal_exit = Some(101);
        let logs = tempfile::tempdir().unwrap();
        let output = format!("test early_failure ... FAILED\nthread 'early_failure' panicked at fixture.rs:1:2:\nearly panic message\n{}", "successful output\n".repeat(80_000));
        fs::write(logs.path().join("stdout.log"), output).unwrap();
        let mut evidence = build_evidence(&facts, &job, &launch, &result).unwrap();
        fill_gate_findings(Some(&mut evidence), &launch, logs.path(), &BTreeMap::new());
        let EvidenceVerdict::Fail { findings } = &evidence.verdict else {
            panic!("failed gate");
        };
        assert!(
            findings
                .iter()
                .any(|f| f.id.contains("test early_failure ... FAILED")),
            "{findings:?}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f.id.contains("early panic message")),
            "{findings:?}"
        );
    }
}

/// M5 WP8：I-WSD 的 store 判定（§6.6 第 6 點）；doctor 條目由 `isolation_run::store_derived_doctor_entries` 每輪從 store 推導，不再讀改寫共用 `daemon-doctor.json`。
mod m5_worktree_harvest {
    use std::collections::BTreeSet;
    use std::io;

    use thala_domain::ids::{ClaimId, NonEmptyString, Seq};
    use thala_domain::intervention::{
        detection_key_for, worktree_digest_verdict, InterventionActionKind, InterventionKind,
        InterventionRecord, InterventionSourceKind, JobCheckpointKind, WitnessVerdict,
    };
    use thala_domain::job::JobRef;
    use thala_domain::measurement::TAXONOMY_REVISION;

    /// 本 Core 行程發出（或在答覆前接手）的 harvest 前摘要請求 `(job, attempt, request_seq)`。
    static OWN_REQUESTS: std::sync::Mutex<BTreeSet<(String, u32, u32)>> =
        std::sync::Mutex::new(BTreeSet::new());

    /// rv5 #2：容器部署的 harvest 前 worktree 判定（Core 不讀 worktree）。
    ///
    /// 每次實際 harvest（含重試）都要一筆新的摘要答覆：最新請求已被採用或尚無請求 → 寫新請求並回 `None`（本輪提前返回，
    /// 等 root daemon 重算）；請求尚待計算 → `None`；答覆 `done` → 與 `AgentExited` 基線比對；答覆 `failed` → 直接判
    /// `WorktreeChanged`（拒收成果，不再等待）。判定後寫 `consumed`，下一次 harvest 需要新序號。
    /// `WorktreeChanged` 並寫 `BreakGlass(DirectWorkspace)` 偵測列（`detection_key` 去重）。
    pub(super) fn stored_verdicts(
        connection: &rusqlite::Connection,
        job: &JobRef,
        claim: &ClaimId,
        now: u64,
    ) -> io::Result<Option<Vec<WitnessVerdict>>> {
        let store =
            |error: thala_store::connection::StoreError| io::Error::other(error.to_string());
        let own = |seq: u32| (job.job.to_string(), job.attempt, seq);
        let open = match thala_store::facts::latest_harvest_digest_request(connection, job)
            .map_err(store)?
        {
            Some(seq)
                if !thala_store::facts::harvest_digest_consumed(connection, job, seq)
                    .map_err(store)? =>
            {
                Some(seq)
            }
            _ => None,
        };
        // 只接受本 Core 行程自己發出（或在答覆前接手）的請求：Core 暫停／重啟前留下、已被答覆卻未採用的答覆是舊摘要，
        // 不得沿用——標記已採用（作廢）並改發新請求。
        let adopted = open.filter(|seq| {
            let mut mine = OWN_REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
            if mine.contains(&own(*seq)) {
                return true;
            }
            let answered = thala_store::facts::harvest_digest_answer(connection, job, *seq)
                .ok()
                .flatten()
                .is_some();
            if !answered {
                mine.insert(own(*seq));
            }
            !answered
        });
        let Some(request) = adopted else {
            if let Some(stale) = open {
                eprintln!(
                    "[thala] discarding stale harvest digest answer {stale} for {}@{}",
                    job.job, job.attempt
                );
                thala_store::write::consume_harvest_digest(connection, job, stale, now)
                    .map_err(store)?;
            }
            let fresh =
                thala_store::write::request_harvest_digest(connection, job, now).map_err(store)?;
            OWN_REQUESTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(own(fresh));
            return Ok(None);
        };
        let Some(answer) =
            thala_store::facts::harvest_digest_answer(connection, job, request).map_err(store)?
        else {
            return Ok(None);
        };
        let mut rows: Vec<_> = thala_store::facts::load_worktree_digests(connection, Some(job))
            .map_err(store)?
            .into_iter()
            .filter(|row| row.checkpoint == JobCheckpointKind::AgentExited)
            .collect();
        let verdicts = match answer {
            Ok((head_commit, tree_digest)) => {
                rows.push(thala_domain::intervention::WorktreeDigestRecord {
                    job: job.clone(),
                    checkpoint: JobCheckpointKind::BeforeHarvest,
                    head_commit,
                    tree_digest,
                    recorded_unix: now,
                    recorded_seq: Seq(0),
                });
                worktree_digest_verdict(&rows)
            }
            Err(detail) => {
                eprintln!(
                    "[thala] harvest digest request {request} failed for {}@{}: {detail}",
                    job.job, job.attempt
                );
                vec![WitnessVerdict::WorktreeChanged {
                    job: job.clone(),
                    from: JobCheckpointKind::AgentExited,
                    to: JobCheckpointKind::BeforeHarvest,
                }]
            }
        };
        for verdict in &verdicts {
            if matches!(verdict, WitnessVerdict::WorktreeChanged { .. }) {
                let record = InterventionRecord {
                    id: String::new(),
                    claim: Some(claim.clone()),
                    freeze: None,
                    taxonomy_revision: TAXONOMY_REVISION.into(),
                    kind: InterventionKind::BreakGlass,
                    source: InterventionSourceKind::DetectedByWitness,
                    actions: BTreeSet::from([InterventionActionKind::DirectWorkspace]),
                    detail: NonEmptyString::new(
                        "worktree 摘要不一致：AgentExited 與 BeforeHarvest 不同或缺列（M5 §6.6 第 6 點）",
                    )
                    .map_err(|error| io::Error::other(error.to_string()))?,
                    decision: None,
                    op_id: None,
                    signoff: None,
                    detection_key: detection_key_for(verdict, 0, None), // WorktreeChanged 的鍵不含 witness epoch
                    occurred_unix: now,
                    recorded_unix: now,
                    recorded_seq: Seq(0),
                };
                thala_store::write::record_intervention(connection, &record, None)
                    .map_err(|error| io::Error::other(error.to_string()))?;
            }
        }
        thala_store::write::consume_harvest_digest(connection, job, request, now).map_err(store)?;
        Ok(Some(verdicts))
    }
}

/// M5 WP8-3c：harvest 端 `AgentExited` 探針與隔離判定（規格 §9.1 第 2 點、§13.4「agent 結束後檢查點」）。
///
/// Core 在 harvest 交易開始前只讀 store 的 `BeforeAgent`／`AgentExited` 兩列（由 root daemon 寫入；
/// Core 非 root，讀不到 0700 job HOME，故不執行探針），呼叫
/// [`crate::isolation_run::job_isolation_verdict`] 比對：缺列 → `Missing`、不一致 → `Diverged`、兩側都
/// 洩漏 → `Leak`、一致 → `Clean`。非 Clean 標記失敗、清除成果、衍生 IsolationLeak doctor，使 claim 進 blocked（§9.1 第 6 點、F-ISO5）。
///
/// 探針接沿用 `isolation_run`（unix-only 的 fork＋setuid＋pipe 模型），故整個子模組為 `#[cfg(unix)]`。
#[cfg(unix)]
pub(crate) mod m5_probe_harvest {
    #[cfg(any(test, feature = "test-support"))]
    use std::io;
    #[cfg(any(test, feature = "test-support"))]
    use std::path::Path;

    #[cfg(any(test, feature = "test-support"))]
    use thala_domain::intervention::JobCheckpointKind;
    use thala_domain::job::JobRef;
    #[cfg(any(test, feature = "test-support"))]
    use thala_domain::trial::IsolationProbeRecord;
    use thala_domain::trial::IsolationVerdict;

    #[cfg(any(test, feature = "test-support"))]
    use crate::config::DaemonConfig;
    #[cfg(any(test, feature = "test-support"))]
    use crate::isolation_run::{self, record_probe, ProbeError, ProbeSpec};

    /// §13.4 agent 結束後檢查點（WP8）：harvest 交易開始前調用。
    ///
    /// 只讀 store 的 `BeforeAgent`／`AgentExited` 兩列（由 root daemon 寫入；Core 非 root，不執行探針、
    /// 不遍歷 job HOME，缺列→`Missing`），呼叫 [`crate::isolation_run::job_isolation_verdict`] 判定；非 Clean 只記
    /// stderr。rv5 #5：Core 不讀改寫共用 `daemon-doctor.json`；`IsolationLeak` 由 daemon 每輪以
    /// `isolation_run::store_derived_doctor_entries` 從同一批 store 事實重建（§9.1 第 6 點、F-ISO5）。
    pub(crate) fn run_agent_exited_isolation(
        connection: &rusqlite::Connection,
        job: &JobRef,
    ) -> IsolationVerdict {
        let verdict = crate::isolation_run::job_isolation_verdict(connection, job);
        if !matches!(verdict, IsolationVerdict::Clean) {
            eprintln!(
                "[thala] agent-exited isolation verdict for {}@{}: {verdict:?}",
                job.job, job.attempt
            );
        }
        verdict
    }

    /// 組建 `AgentExited` 探針的 [`ProbeSpec`]（共用可信 manifest，並以 BeforeAgent 列歸因新成果）。
    /// 無有效租約 UID（非容器模式）是輸入錯誤：返回 `Input`，harvest 不對它跑探針、不留下 Missing 噪音。
    #[cfg(any(test, feature = "test-support"))]
    fn agent_exited_spec(
        connection: &rusqlite::Connection,
        config: &DaemonConfig,
        job: &JobRef,
    ) -> Result<ProbeSpec, ProbeError> {
        isolation_run::checkpoint_spec(connection, config, job, JobCheckpointKind::AgentExited)
    }

    /// 測試用接線（WP8-3c F-ISO10 端到端 fixture）：與 [`record_agent_exited_probe`] 同路徑，但可注入
    /// 假探針的二進位且 `drop_privileges=false`（非 root 測試環境無法 setuid）；錯誤以 `io::Error` 回傳。
    #[cfg(any(test, feature = "test-support"))]
    pub fn run_agent_exited_probe_for_test(
        connection: &rusqlite::Connection,
        config: &DaemonConfig,
        job: &JobRef,
        binary: &Path,
    ) -> io::Result<IsolationProbeRecord> {
        let mut spec = agent_exited_spec(connection, config, job)
            .map_err(|error| io::Error::other(error.to_string()))?;
        spec.binary = binary.to_path_buf();
        spec.drop_privileges = false;
        record_probe(connection, job, JobCheckpointKind::AgentExited, &spec)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::Path;

        use thala_domain::ids::JobId;

        use crate::isolation_run::job_isolation_verdict;
        use crate::isolation_run::tests::{fake_probe, SCRIPT_LOCK};

        fn job_of(id: &str) -> JobRef {
            JobRef {
                job: JobId::from(id),
                attempt: 1,
            }
        }

        /// 建一個含單一 job 列與對應租約的 in-memory store（`isolation_probes` 外鍵需要 jobs 列）。
        fn seeded_connection() -> rusqlite::Connection {
            let connection = thala_store::connection::open_in_memory().expect("store");
            connection
                .execute_batch(
                    "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                target_branch, spec_id, spec_version, workflow_identity,
                                authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0,
                           3);
             INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-2', 0, 'launched', 1, 0,
                           4);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                                    processes_cleared_seq, released_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4, 8, NULL);
             INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                                    processes_cleared_seq, released_seq)
                   VALUES ('job-2:1', 'builder', 39998, 39998, 'job-2', 1, 4, 8, NULL);",
                )
                .expect("seed");
            connection
        }

        #[test]
        fn local_lease_controls_core_worktree_access() {
            use crate::config::DeploymentKind;
            let connection = seeded_connection();
            let leased = job_of("job-1");
            let absent = job_of("absent");
            assert!(!super::super::core_reads_worktree(
                &connection,
                DeploymentKind::Container,
                &leased
            )
            .unwrap());
            assert!(!super::super::core_reads_worktree(
                &connection,
                DeploymentKind::Container,
                &absent
            )
            .unwrap());
            assert!(!super::super::core_reads_worktree(
                &connection,
                DeploymentKind::Local,
                &leased
            )
            .unwrap());
            assert!(
                super::super::core_reads_worktree(&connection, DeploymentKind::Local, &absent)
                    .unwrap()
            );
            connection.execute_batch("DROP TABLE uid_leases").unwrap();
            assert!(
                super::super::core_reads_worktree(&connection, DeploymentKind::Local, &leased)
                    .is_err()
            );
        }

        fn probe_row(
            connection: &rusqlite::Connection,
            job: &JobRef,
            checkpoint: JobCheckpointKind,
            denied: u32,
        ) {
            thala_store::write::record_isolation_probe(
                connection,
                &IsolationProbeRecord {
                    job: job.clone(),
                    checkpoint,
                    uid: 39999,
                    attempts: 2,
                    denied,
                    leaked: Vec::new(),
                    residue_found: 0,
                },
            )
            .expect("probe row");
        }

        fn peer_config(root: &Path) -> DaemonConfig {
            let mut paths = crate::config::runtime_paths_from(root, root);
            paths.state_dir = root.join("state").display().to_string();
            paths.job_home_root = root.join("homes").display().to_string();
            paths.worktree_root = root.join("worktrees").display().to_string();
            serde_json::from_value::<DaemonConfig>(serde_json::json!({
                "paths": paths,
                "repo_dir": root.join("repo"),
                "harness_tables": [],
                "persona_uids": {},
                "core_uid": null,
                "same_uid_execution_enabled": false,
                "discovery_concurrency": 1,
                "launch_quota_max_age_secs": 60,
                "job_timeout_secs": {},
                "gate_timeout_secs": 60,
                "straggler_grace_secs": 0,
                "kill_grace_secs": 1,
                "retention_secs": 60,
                "tick_interval_ms": 10,
                "worktree_capacity": 2,
                "job_git_identity": ["thala", "thala@example.invalid"],
                "powershell_bin": "pwsh",
                "inherited_env": {},
                "toolchain_executables": {},
                "deployment": "container"
            }))
            .expect("config")
        }

        fn digest_row(
            connection: &rusqlite::Connection,
            job: &JobRef,
            checkpoint: JobCheckpointKind,
            tree: &str,
        ) {
            thala_store::write::record_worktree_digest(
                connection,
                &thala_domain::intervention::WorktreeDigestRecord {
                    job: job.clone(),
                    checkpoint,
                    head_commit: "a".repeat(40),
                    tree_digest: tree.into(),
                    recorded_unix: 10,
                    recorded_seq: thala_domain::ids::Seq(0),
                },
            )
            .expect("digest row");
        }

        fn changed(verdicts: &[thala_domain::intervention::WitnessVerdict]) -> bool {
            verdicts.iter().any(|v| {
                matches!(
                    v,
                    thala_domain::intervention::WitnessVerdict::WorktreeChanged { .. }
                )
            })
        }

        fn answer_ok(connection: &rusqlite::Connection, job: &JobRef, seq: u32, tree: &str) {
            assert!(thala_store::write::answer_harvest_digest(
                connection,
                job,
                seq,
                Ok((&"a".repeat(40), tree)),
                30
            )
            .expect("answer"));
        }

        /// rv5 #2：容器部署下 Core 只讀 store，且每次實際 harvest 都要新的答覆：
        /// 無請求 → 寫請求並回 None（冪等）；答覆一致 → 空判定並標記已採用；重試 → 新序號、重算；答覆不同 → WorktreeChanged。
        #[test]
        fn m5_ws2b2_core_harvest_requests_fresh_digest_per_attempt() {
            let connection = seeded_connection();
            let claim = thala_domain::ids::ClaimId::from("claim-1");
            let job = job_of("job-1");
            let now = 20;
            let gate = || {
                super::super::m5_worktree_harvest::stored_verdicts(&connection, &job, &claim, now)
                    .expect("gate")
            };
            digest_row(
                &connection,
                &job,
                JobCheckpointKind::AgentExited,
                &"1".repeat(64),
            );

            assert!(gate().is_none(), "尚無請求：寫請求並等待");
            assert!(gate().is_none(), "請求尚待計算：繼續等待");
            let requests = |c: &rusqlite::Connection| {
                thala_store::facts::latest_harvest_digest_request(c, &job).unwrap()
            };
            assert_eq!(requests(&connection), Some(1), "等待期間不重複寫請求");

            answer_ok(&connection, &job, 1, &"1".repeat(64));
            let verdicts = gate().expect("答覆已到");
            assert!(verdicts.is_empty(), "{verdicts:?}");
            assert!(thala_store::facts::harvest_digest_consumed(&connection, &job, 1).unwrap());

            // harvest 交易失敗後重試：舊答覆不得重用，須新序號。
            assert!(gate().is_none(), "重試須等新的摘要");
            assert_eq!(requests(&connection), Some(2));
            answer_ok(&connection, &job, 2, &"2".repeat(64));
            let verdicts = gate().expect("重試答覆已到");
            assert!(changed(&verdicts), "摘要完成後改檔：{verdicts:?}");
            let detections: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM interventions WHERE claim_id = 'claim-1'",
                    [],
                    |row| row.get(0),
                )
                .expect("count");
            assert_eq!(detections, 1, "WorktreeChanged 須寫一列偵測列");
        }

        /// rv5 #2：Core 暫停／重啟前留下、已答覆卻未採用的答覆是舊摘要——不得沿用，須作廢並改發新請求。
        #[test]
        fn m5_ws2b2_stale_unconsumed_answer_from_previous_core_is_discarded() {
            let connection = seeded_connection();
            let claim = thala_domain::ids::ClaimId::from("claim-1");
            let job = job_of("job-2");
            digest_row(
                &connection,
                &job,
                JobCheckpointKind::AgentExited,
                &"1".repeat(64),
            );
            // 不經本行程的 gate 發出（模擬前一個 Core 行程的請求），答覆與基線相同。
            // 行程內的 OWN_REQUESTS 以 (job, attempt, seq) 為鍵、跨測試共用：先燒掉前幾個序號，避開其他測試用過的 1～2。
            for _ in 0..5 {
                let seq = thala_store::write::request_harvest_digest(&connection, &job, 4).unwrap();
                answer_ok(&connection, &job, seq, &"1".repeat(64));
                thala_store::write::consume_harvest_digest(&connection, &job, seq, 4).unwrap();
            }
            let stale = thala_store::write::request_harvest_digest(&connection, &job, 5).unwrap();
            answer_ok(&connection, &job, stale, &"1".repeat(64));

            let gate = || {
                super::super::m5_worktree_harvest::stored_verdicts(&connection, &job, &claim, 20)
                    .expect("gate")
            };
            assert!(gate().is_none(), "舊答覆不得放行");
            assert!(thala_store::facts::harvest_digest_consumed(&connection, &job, stale).unwrap());
            assert_eq!(
                thala_store::facts::latest_harvest_digest_request(&connection, &job).unwrap(),
                Some(stale + 1)
            );
            answer_ok(&connection, &job, stale + 1, &"3".repeat(64));
            assert!(
                changed(&gate().expect("新答覆")),
                "新答覆反映摘要完成後的改動"
            );
        }

        /// rv5 #2：摘要計算失敗為持久化的明確狀態——直接判 WorktreeChanged（拒收成果），不再等待；缺 AgentExited 同判。
        #[test]
        fn m5_ws2b2_failed_digest_answer_is_worktree_changed_not_a_wait() {
            let connection = seeded_connection();
            let claim = thala_domain::ids::ClaimId::from("claim-1");
            let (failed, no_baseline) = (job_of("job-1"), job_of("job-2"));
            let gate = |job: &JobRef| {
                super::super::m5_worktree_harvest::stored_verdicts(&connection, job, &claim, 20)
                    .expect("gate")
            };
            digest_row(
                &connection,
                &failed,
                JobCheckpointKind::AgentExited,
                &"1".repeat(64),
            );
            assert!(gate(&failed).is_none());
            assert!(thala_store::write::answer_harvest_digest(
                &connection,
                &failed,
                1,
                Err("I/O 錯誤：EACCES"),
                30
            )
            .unwrap());
            let verdicts = gate(&failed).expect("失敗答覆須立即判定");
            assert!(changed(&verdicts), "{verdicts:?}");

            assert!(gate(&no_baseline).is_none());
            answer_ok(&connection, &no_baseline, 1, &"1".repeat(64));
            let verdicts = gate(&no_baseline).expect("缺 AgentExited 基線");
            assert!(changed(&verdicts), "{verdicts:?}");
        }

        /// Core 只讀 store：沒有 root daemon 寫的 AgentExited 列時判 Missing，且不自行執行探針補列。
        /// rv5 #5：Core 不建立或改寫共用 `daemon-doctor.json`；同一個 Missing 由 store 推導的 doctor 呈現
        /// （租約已寫 processes_cleared）。
        #[test]
        fn m5_iso10_core_harvest_reads_rows_only_missing_without_agent_exited() {
            use thala_domain::projection::DoctorKind;
            let root = tempfile::tempdir().expect("tempdir");
            let config = peer_config(root.path());
            let connection = seeded_connection();
            probe_row(
                &connection,
                &job_of("job-1"),
                JobCheckpointKind::BeforeAgent,
                2,
            );
            let verdict = super::run_agent_exited_isolation(&connection, &job_of("job-1"));
            assert!(
                matches!(verdict, IsolationVerdict::Missing { .. }),
                "{verdict:?}"
            );
            let rows: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM isolation_probes WHERE checkpoint = 'agent_exited'",
                    [],
                    |row| row.get(0),
                )
                .expect("count");
            assert_eq!(rows, 0);
            assert!(
                !Path::new(&config.paths.state_dir)
                    .join("daemon-doctor.json")
                    .exists(),
                "Core 不得讀改寫共用 daemon-doctor.json"
            );
            let doctor = crate::isolation_run::store_derived_doctor_entries(&connection);
            assert!(
                doctor
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::IsolationLeak
                        && entry.job.as_ref() == Some(&job_of("job-1"))
                        && entry.detail.contains("缺少隔離探針檢查點紀錄")),
                "{doctor:?}"
            );
        }

        /// F-ISO10（daemon 層，WP8-3c 的 harvest 前置接線）：agent 結束後經 harvest 接線 `run_agent_exited_probe_for_test`
        /// 跑 AgentExited 探針（注入假探針、drop_privileges=false），與 BeforeAgent 列 `denied` 不同 → `Diverged`、
        /// 一致 → `Clean`。
        #[test]
        fn m5_iso10_harvest_agent_exited_probe_runs_and_verdicts() {
            let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let root = tempfile::tempdir().expect("tempdir");
            let config = peer_config(root.path());
            let connection = seeded_connection();
            for id in ["job-1", "job-2"] {
                crate::isolation_run::tests::write_probe_launch(&config, &job_of(id));
                // launch 前也保存探針目標；結束後不得用當下 peer 重建基線。
                crate::isolation_run::before_agent_spec(&connection, &config, &job_of(id))
                    .expect("before-agent targets");
            }

            // BeforeAgent 列由 launch 接線負責；本處以 store 直接寫入，模擬 agent 啟動前的基線。
            // `isolation_probes` 是 append-only，故用兩筆獨立 job 分別驗證 Clean／Diverged。
            probe_row(
                &connection,
                &job_of("job-1"),
                JobCheckpointKind::BeforeAgent,
                2,
            );
            probe_row(
                &connection,
                &job_of("job-2"),
                JobCheckpointKind::BeforeAgent,
                2,
            );

            // job-1：AgentExited（denied=2）與 BeforeAgent 一致 → Clean。
            {
                let body = r#"{"attempts":2,"denied":2,"leaked":[],"residue_found":0}"#;
                let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{body}'"));
                let after = super::run_agent_exited_probe_for_test(
                    &connection,
                    &config,
                    &job_of("job-1"),
                    &binary,
                )
                .expect("agent-exited row");
                assert_eq!(after.checkpoint, JobCheckpointKind::AgentExited);
                assert_eq!(
                    job_isolation_verdict(&connection, &job_of("job-1")),
                    IsolationVerdict::Clean
                );
            }

            // job-2：AgentExited（denied=1）與 BeforeAgent 不同 → Diverged（agent 期間 peer／自身權限被改）。
            {
                let body = r#"{"attempts":2,"denied":1,"leaked":[],"residue_found":0}"#;
                let binary = fake_probe(root.path(), &format!("cat >/dev/null; echo '{body}'"));
                let _after = super::run_agent_exited_probe_for_test(
                    &connection,
                    &config,
                    &job_of("job-2"),
                    &binary,
                )
                .expect("agent-exited row");
                assert_eq!(
                    job_isolation_verdict(&connection, &job_of("job-2")),
                    IsolationVerdict::Diverged {
                        job: job_of("job-2")
                    }
                );
            }
        }
    }
}

mod throttle;

pub(crate) use throttle::{
    classified_provider, provider_throttle_deadlines, provider_throttle_states,
    suspend_after_throttle,
};

#[cfg(all(test, unix))]
pub(crate) use throttle::tests::{harvest_fixture, run_and_harvest_job, throttle_freeze};

#[cfg(test)]
#[path = "../tests/m5_r103_fix_lineage/harvest_lineage_tests.rs"]
mod r103_lineage_tests;

#[cfg(test)]
#[path = "../tests/m7_builder_blocker/harvest.rs"]
mod builder_blocker_tests;

#[cfg(test)]
#[path = "planner_skeleton_tests.rs"]
mod planner_skeleton_tests;

#[cfg(test)]
mod agy_usage_tests {
    #[test]
    fn records_result_usage_without_counting_step_updates() {
        use thala_domain::{authorization::AgentModel, ids::JobId, job::JobRef};
        let job = JobRef {
            job: JobId::from("agy-test"),
            attempt: 1,
        };
        let model = AgentModel {
            harness: "agy".into(),
            model: "gemini-4-neon-high".into(),
        };
        let events = br#"{"event":"step_update","usage":{"input_tokens":99}}
{"event":"result","result":{"status":"SUCCESS","usage":{"input_tokens":12,"output_tokens":7,"cache_read_tokens":3}}}"#;
        let usage = super::usage_from_stdout("agy", &job, &model, events).unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens
            ),
            (12, 7, 3)
        );
    }
}
