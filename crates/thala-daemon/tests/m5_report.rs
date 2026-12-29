//! M5 WP6-5 report fixtures: real store writes through the real CLI, all state in tempdir.

#[cfg(all(unix, feature = "test-support"))]
mod common;
#[path = "common/migrated_store.rs"]
mod migrated_store;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::child_claim::{child_spawn_evaluation, ChildClaimAllowanceRecord};
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::digest::Digest;
use thala_domain::forge::{ForgeObjectKey, ForgeRefreshVerdict, ForgeResponseKind};
use thala_domain::ids::{
    BudgetId, BuildId, ChildName, ClaimId, DecisionId, NonEmptyString, Seq, SpecId,
};
use thala_domain::intervention::{
    counted_intervention_kinds, follow_up_issue_marker, FollowUpIssueVerdict, ForgeIssueRecord,
    InterventionActionKind, InterventionKind, InterventionRecord, InterventionSourceKind,
    OperatorActionRecord, OperatorAuditVerdict,
};
use thala_domain::measurement::{
    freeze_digest, CohortItemKey, CohortReportView, LaneKind, MeasurementFreezeRecord,
    PriceTableRecord, RegisteredIssueRecord, RouteVersionKind, StatDefinitionKind,
    SuspensionClockKind, WallClockPolicyKind, TAXONOMY_REVISION,
};
use thala_domain::projection::{SubmitPlacementRecord, SubmitRecord};
use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord};
use thala_domain::workflow::{ChildClaimDeclaration, Workflow};
use thala_store::connection::{open_path, StoreConnectionReceipt};
use thala_store::{facts, write};
use thala_testkit::builders::ClaimFactsBuilder;

fn sample_freeze(repo: &str) -> MeasurementFreezeRecord {
    let mut freeze = MeasurementFreezeRecord {
        measurement_input: None,
        freeze_digest: Digest([0; 32]),
        schema_version: 1,
        source_repo: "owner/repo".into(),
        rc_build_id: BuildId(Digest([9; 32])),
        target_repo: repo.into(),
        trial_branch: "m5-trial".into(),
        inject_branch: "m5-inject".into(),
        evidence_branch: "m5-evidence".into(),
        base_commit: "a".repeat(40),
        issue_registry_digest: Digest([1; 32]),
        taxonomy_revision: TAXONOMY_REVISION.into(),
        counted_kinds: counted_intervention_kinds(),
        min_cohort_items: 5,
        wall_limit_secs: 172_800,
        wall_clock_policy: WallClockPolicyKind::ExcludeFinalApprovalWait,
        suspension_clock: SuspensionClockKind::ExcludeSuspended,
        approval_wait_cap_secs: 43_200,
        deduction_total_cap_secs: 86_400,
        mean_intervention_max_milli: 1_000,
        zero_intervention_min_milli: 750,
        cost_ratio_max_milli: 1_500,
        statistic: StatDefinitionKind::NearestRank,
        regression_window_secs: 0,
        parallel_window_secs: 1_800,
        parallel_min_active_claims: 3,
        parallel_gap_tolerance_secs: 300,
        price_table_digest: Digest([2; 32]),
        control_group_schema_revision: "m5-control-1".into(),
        size_rule_revision: "m5-size-1".into(),
        route_version: RouteVersionKind::Full,
        tier_set_revision: "tier-1".into(),
        tier_set_digest: Digest([3; 32]),
        command_map: Vec::new(),
        envelope: TrialEnvelopeRecord {
            tokens_per_job_p90: None,
            tokens_per_job_p90_by_route: None,
            claude_kilo_tokens_per_basis_point: Default::default(),
            per_harness: vec![HarnessEnvelopeRecord {
                harness: thala_domain::agent::HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
                share_basis_points: None,
            }],
            per_claim_job_max: 24,
            warn_basis_points: 8_000,
            suspend_basis_points: 10_000,
            max_consecutive_429: 6,
            cooldown_secs: 300,
            throttle_suspend_secs: 7_200,
        },
        lane_caps: BTreeMap::from([(LaneKind::Coverage, 6), (LaneKind::FaultInjection, 14)]),
        skip_cap: 1,
        break_glass_readiness_threshold: 2,
        rc_subset_fixtures: vec!["F-RC1".into()],
        follow_up_issue_authors: BTreeSet::from(["owner".to_owned()]),
        follow_up_check_max_age_secs: 86_400,
        break_glass_event_gap_secs: 1_800,
        child_allowance_cap: None,
        judgment_outbound_revision: "m5-outbound-1".into(),
    };
    let mut input = thala_testkit::m5_input::legacy_trial();
    let extra = thala_testkit::m5_input::claim_builder();
    for entry in extra.tier_set.entries {
        if !input.required_routes.contains(&entry.agent_model) {
            input.planners.push(entry.agent_model.clone());
            input.required_routes.push(entry.agent_model.clone());
            input.tier_set.entries.push(entry);
        }
    }
    input.tier_set.revision = "report-fixture".into();
    thala_testkit::m5_input::attach(&mut freeze, input);
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

/// 凍結的 issue 登記（`issues.json` 內容）。
fn registry(repo: &str) -> Vec<RegisteredIssueRecord> {
    (12..=16)
        .map(|issue| RegisteredIssueRecord {
            issue: CohortItemKey {
                repo: repo.into(),
                issue: issue.to_string(),
            },
            title: "report fixture".into(),
            created_date: "2026-10-26".into(),
            base_commit: "a".repeat(40),
            reproduction: NonEmptyString::new("reproduce").unwrap(),
        })
        .collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// 見 `Fixture::settle_daemon_clock`：可容忍的牆鐘倒退幅度上限（秒）。
const DAEMON_CLOCK_MARGIN_SECS: u64 = 2;

#[test]
fn report_store_copies_keep_the_schema_audit_and_independent_writes() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let reference = open_path(&a.path().join("fresh.sqlite")).unwrap();
    let first = migrated_store::open(&a.path().join("state.sqlite"));
    let second = migrated_store::open(&b.path().join("state.sqlite"));
    for key in [
        "journal_mode",
        "foreign_keys",
        "recursive_triggers",
        "synchronous",
        "schema_version",
        "user_version",
        "busy_timeout",
    ] {
        let value = |db: &rusqlite::Connection| {
            db.pragma_query_value(None, key, |row| row.get::<_, rusqlite::types::Value>(0))
                .unwrap()
        };
        assert_eq!(value(&first), value(&reference), "{key}");
        assert_eq!(value(&second), value(&reference), "{key}");
    }
    let count =
        |db: &rusqlite::Connection, sql| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    let audit = "SELECT count(*) FROM mutation_audit WHERE table_name = 'dispatch_gates'";
    for connection in [&reference, &first] {
        connection.execute("INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq) VALUES ('report', 'intake_closed', 'installer', 'check', 1)", []).unwrap();
        assert_eq!(count(connection, audit), 2);
    }
    assert_eq!(count(&second, audit), 0);
    assert_eq!(count(&second, "SELECT count(*) FROM dispatch_gates"), 0);
}

struct Fixture {
    root: TempDir,
    store: StoreConnectionReceipt,
    freeze: MeasurementFreezeRecord,
}

impl Fixture {
    fn new() -> Self {
        Self::with_freeze(|_| {})
    }

    /// 凍結的 issues digest 等於 `registry()`，定稿的 (l) 才可能通過。
    fn for_finalize() -> Self {
        Self::with_freeze(|freeze| {
            freeze.issue_registry_digest = Digest::of(&registry(&freeze.target_repo));
        })
    }

    fn for_formal_host_finalize() -> Self {
        Self::with_freeze(|freeze| {
            freeze.issue_registry_digest = Digest::of(&registry(&freeze.target_repo));
            freeze
                .command_map
                .push(thala_domain::intervention::CommandClassRecord {
                    command: "exec report".into(),
                    flag_names: vec!["--finalize".into()],
                    kinds: BTreeSet::new(),
                });
        })
    }

    /// 安裝前先調整凍結內容（bypass audit 需要真實的 `base_commit`）。
    fn with_freeze(edit: impl FnOnce(&mut MeasurementFreezeRecord)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = migrated_store::open(&root.path().join("state.sqlite"));
        let mut freeze = sample_freeze("owner/repo");
        edit(&mut freeze);
        if freeze.route_version == RouteVersionKind::NoCopilot {
            let mut input = freeze.measurement_input.take().unwrap();
            input.planners.retain(|m| m.harness != "copilot");
            input.builders.retain(|m| m.harness != "copilot");
            input.reviewers.retain(|m| m.harness != "copilot");
            input.required_routes.retain(|m| m.harness != "copilot");
            input
                .tier_set
                .entries
                .retain(|e| e.agent_model.harness != "copilot");
            thala_testkit::m5_input::attach(&mut freeze, input);
        }
        let table = PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-26".into(),
            currency: "USD".into(),
            entries: vec![thala_domain::measurement::PriceRecord {
                agent_model: thala_domain::authorization::AgentModel {
                    harness: "claude".into(),
                    model: "haiku".into(),
                },
                input_micros_per_mtok: 1,
                output_micros_per_mtok: 1,
                cache_read_micros_per_mtok: 1,
                cache_write_micros_per_mtok: 1,
                per_request_micros: None,
            }],
        };
        freeze.price_table_digest = Digest::of(&table);
        freeze.freeze_digest = freeze_digest(&freeze);
        write::install_measurement_freeze(&store, &freeze, 500).unwrap();
        fs::write(
            root.path().join("price-table.json"),
            serde_json::to_vec(&table).unwrap(),
        )
        .unwrap();
        let path = root.path();
        let mut paths = serde_json::Map::new();
        for name in [
            "state_dir",
            "state_db",
            "runtime_root",
            "worktree_root",
            "isolation_root",
            "job_home_root",
            "skill_mount_root",
            "skills_root",
            "skill_cache_root",
            "credential_source_home",
            "monitor_endpoint",
        ] {
            paths.insert(name.into(), serde_json::json!(path));
        }
        paths.insert(
            "state_db".into(),
            serde_json::json!(path.join("state.sqlite")),
        );
        let config = serde_json::json!({
            "paths": paths, "repo_dir": path, "harness_tables": [], "persona_uids": {},
            "core_uid": null, "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 0, "job_timeout_secs": {}, "gate_timeout_secs": 0,
            "straggler_grace_secs": 0, "kill_grace_secs": 0, "retention_secs": 0,
            "tick_interval_ms": 1, "worktree_capacity": 1, "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
        });
        fs::write(
            path.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        Self {
            root,
            store,
            freeze,
        }
    }

    fn submission(&self, id: &str, issue: &str, workflow: &Workflow) -> SubmitRecord {
        let facts = ClaimFactsBuilder::new(id).build();
        let mut spec = facts.spec;
        spec.id = SpecId::from(format!("spec-{id}"));
        let mut authorization = facts.authorization;
        authorization.measurement_freeze = Some(self.freeze.freeze_digest);
        SubmitRecord {
            claim: ClaimId::from(id),
            issue: Some(issue.into()),
            repo: self.freeze.target_repo.clone(),
            target_branch: self.freeze.trial_branch.clone(),
            spec,
            authorization,
            budget: Budget::new(
                BudgetId::from(format!("budget-{id}")),
                BudgetScope::Claim,
                BudgetOwner::Claim(ClaimId::from(id)),
                Units(100),
            )
            .unwrap(),
            workflow: workflow.kind,
        }
    }

    fn submit(&self, record: &SubmitRecord, workflow: &Workflow) {
        write::submit_claim_m5(
            &self.store,
            record,
            workflow,
            &SubmitPlacementRecord::default(),
            &registry(&self.freeze.target_repo),
            now() - 10,
        )
        .unwrap();
    }

    /// `job_result_clock.terminal_unix` 由 `accept_job_result` 當下的牆鐘寫入（表有不可改寫 trigger，
    /// fixture 無法指定），定稿鎖則把晚於報表 now 的 terminal 視為無效 job 視窗。牆鐘不保證單調：
    /// 時間同步會把它往回調（WSL2 實測約每 31.6 秒倒退約 0.9 秒），倒退落在寫入 terminal 與報表讀 now
    /// 之間時，(q)(t) 會整批誤報。因此等牆鐘越過最大 terminal 至少 `DAEMON_CLOCK_MARGIN_SECS` 秒，
    /// 之後報表即使再遇到小於此幅度的倒退，讀到的 now 也不早於已記錄的 terminal。條件式等待，不是重試。
    fn settle_daemon_clock(&self) {
        let latest: Option<u64> = self
            .store
            .query_row(
                "SELECT MAX(terminal_unix) FROM job_result_clock",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let Some(latest) = latest else {
            return;
        };
        let target = latest + DAEMON_CLOCK_MARGIN_SECS;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while now() < target {
            assert!(
                std::time::Instant::now() < deadline,
                "牆鐘 30 秒內未越過 terminal_unix {latest} + {DAEMON_CLOCK_MARGIN_SECS}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn intervene(&self, claim: &str) {
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: Some(ClaimId::from(claim)),
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::ForcedReconcile,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::new(),
                detail: NonEmptyString::new("report intervention").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: now() - 5,
                recorded_unix: now() - 5,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
    }

    fn output(&self, format: &str, priced: bool) -> String {
        let before: u64 = self
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let output = self.run_cli(&["report", "--cohort", "--format", format], priced, None);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let after: u64 = self
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(before, after, "report must not write facts");
        String::from_utf8(output.stdout).unwrap()
    }

    fn run_cli(&self, args: &[&str], priced: bool, stdin: Option<&[u8]>) -> std::process::Output {
        let temp = self.root.path().join("tmp");
        let _ = fs::create_dir_all(&temp);
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("TMPDIR", &temp)
            .env("TMP", &temp)
            .env("TEMP", &temp);
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        command
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(args);
        if priced {
            command
                .arg("--price-table")
                .arg(self.root.path().join("price-table.json"));
        }
        let upgraded_input = if args == ["trial", "egress-verdict"] {
            stdin.and_then(|bytes| {
                let mut value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
                let path = self
                    .root
                    .path()
                    .join("evidence/docs/m5-exit/host-egress/t2.jsonl.integrity.json");
                value["integrity"] = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
                value["integrity"]["events_digest"] =
                    serde_json::json!(Digest::of(&value["events"]));
                serde_json::to_vec(&value).ok()
            })
        } else {
            None
        };
        let stdin = upgraded_input.as_deref().or(stdin);
        if let Some(input) = stdin {
            command
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let mut child = command.spawn().unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            child.wait_with_output().unwrap()
        } else {
            command.output().unwrap()
        }
    }

    fn report(&self) -> CohortReportView {
        serde_json::from_str(&self.output("json", true)).unwrap()
    }

    fn report_with_ops(&self, ops: Option<&[u8]>) -> CohortReportView {
        let mut args = vec!["report", "--cohort", "--format", "json"];
        if ops.is_some() {
            args.push("--ops-stdin");
        }
        let output = self.run_cli(&args, true, ops);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn record_manual_not_counted(&self, claim: &str, op_id: &str, kind: InterventionKind) {
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: Some(ClaimId::from(claim)),
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind,
                source: InterventionSourceKind::ClassifiedFromOperatorAction,
                actions: BTreeSet::new(),
                detail: NonEmptyString::new("owner classified not-counted action").unwrap(),
                decision: None,
                op_id: Some(op_id.into()),
                signoff: Some("owner-signoff".into()),
                detection_key: None,
                occurred_unix: now(),
                recorded_unix: now(),
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
    }

    fn break_glass(
        &self,
        claim: Option<&str>,
        source: InterventionSourceKind,
        occurred: u64,
    ) -> InterventionRecord {
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: claim.map(ClaimId::from),
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source,
                actions: BTreeSet::from([InterventionActionKind::CliOnly]),
                detail: NonEmptyString::new("follow-up fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: (source == InterventionSourceKind::DetectedByWitness)
                    .then(|| format!("triggers:fixture:{occurred}")),
                occurred_unix: occurred,
                recorded_unix: occurred,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap()
    }

    fn follow_up(&self, intervention: &InterventionRecord, number: &str) -> CohortItemKey {
        let issue = CohortItemKey {
            repo: self.freeze.source_repo.clone(),
            issue: number.into(),
        };
        write::record_intervention_follow_up(&self.store, &intervention.id, &issue, now()).unwrap();
        issue
    }

    fn forge_response(
        &self,
        issue: &CohortItemKey,
        response: ForgeResponseKind,
        detail: Option<&ForgeIssueRecord>,
        checked: u64,
    ) {
        let key = ForgeObjectKey(format!("issue:{}#{}", issue.repo, issue.issue));
        let request = facts::load_forge_refresh_requests(&self.store, true)
            .unwrap()
            .into_iter()
            .find(|request| request.key == key)
            .unwrap();
        assert_eq!(
            write::reserve_forge_api_request(&self.store, checked, 100, 3_600).unwrap(),
            ForgeRefreshVerdict::Allowed
        );
        write::record_forge_issue_response(
            &self.store,
            &key,
            request.requested_seq,
            checked / 3_600 * 3_600,
            checked,
            100,
            3_600,
            &response,
            None,
            detail,
        )
        .unwrap();
    }

    fn follow_up_output(&self, format: &str) -> String {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path());
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        let output = command
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args([
                "report",
                "--cohort",
                "--forge-wait-secs",
                "0",
                "--format",
                format,
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn follow_up_report(&self) -> CohortReportView {
        serde_json::from_str(&self.follow_up_output("json")).unwrap()
    }
}

fn ops_jsonl(entries: &[(&str, &str, Option<&str>)]) -> String {
    let mut previous = "0".repeat(64);
    let mut lines = Vec::new();
    for (index, (op_id, command, purpose)) in entries.iter().enumerate() {
        let at_unix_ms = now() * 1_000 + index as u64;
        let mut payload = serde_json::json!({
            "at_unix_ms": at_unix_ms,
            "claim": null,
            "command": command,
            "declared_purpose": purpose,
            "flag_names": [],
            "mutating": true,
            "op_id": op_id,
            "prev_hash": previous.clone(),
        });
        let canonical = serde_json::to_string(&payload).unwrap();
        let mut hash = sha2::Sha256::new();
        use sha2::Digest as _;
        hash.update(previous.as_bytes());
        hash.update(b"\n");
        hash.update(canonical.as_bytes());
        let current = format!("{:x}", hash.finalize());
        payload["hash"] = serde_json::Value::String(current.clone());
        lines.push(serde_json::to_string(&payload).unwrap());
        previous = current;
    }
    format!("{}\n", lines.join("\n"))
}

fn report_with_gate_scopes() -> (Fixture, CohortReportView) {
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::{JobId, ReservationId, StageId};
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, Shell,
    };
    use thala_domain::projection::InspectView;

    let fixture = Fixture::new();
    let workflow = workflow();
    let record = fixture.submission("report-gate-scope", "12", &workflow);
    fixture.submit(&record, &workflow);
    let baseline = fixture.report();
    let skills = thala_domain::skill::SkillListSnapshot {
        entries: Vec::new(),
        scanned_seq: Seq(1),
        source: None,
    };
    write::insert_snapshot(
        &fixture.store,
        &thala_domain::snapshot::Snapshot::new(
            thala_domain::snapshot::SnapshotKind::SkillList,
            Seq(1),
            thala_domain::snapshot::SnapshotBody::SkillList(skills.clone()),
        )
        .unwrap(),
    )
    .unwrap();
    for (name, scope) in [
        (
            "selected",
            serde_json::json!({"requested":"changed-crates","selection":"packages","packages":["scope-selected-package"],"fallback_reason":null}),
        ),
        (
            "fallback",
            serde_json::json!({"requested":"changed-crates","selection":"workspace","packages":["scope-selected-package","other"],"fallback_reason":"docs-only scope fallback"}),
        ),
    ] {
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(format!("scope-{name}")),
                attempt: 1,
            },
            claim: record.claim.clone(),
            stage: StageId::from("build"),
            persona: thala_domain::persona::Persona::Builder,
            agent_model: AgentModel::local_gate(),
            shell: Shell::Bash,
            stage_contract_digest: Digest([6; 32]),
            input: InputManifest {
                child_inputs: Default::default(),
                skill_list_digest: skills.list_digest(),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from(format!("scope-{name}")),
            generation: 0,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: true,
        };
        write::insert_job(&fixture.store, &job).unwrap();
        write::accept_job_result(
            &fixture.store,
            &job,
            &JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: format!("scope-runtime-{name}"),
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: None,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::json!({"gate_scope": scope}),
                },
                used_skills: Vec::new(),
                result_seq: Seq(0),
                terminal_exit: Some(0),
            },
        )
        .unwrap();
        let output = fixture.run_cli(
            &[
                "inspect",
                "--claim",
                record.claim.as_ref(),
                &format!("{}@1", job.r#ref.job),
            ],
            false,
            None,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let InspectView::Job { results, .. } =
            serde_json::from_slice::<InspectView>(&output.stdout).unwrap()
        else {
            panic!("gate result must be inspectable");
        };
        assert!(results.iter().any(|result| matches!(&result.outcome, JobOutcome::Completed { payload } if payload["gate_scope"] == scope)));
    }
    (fixture, baseline)
}

#[test]
fn m5_report_nonempty_gate_scopes_preserve_json_contract_text_and_inspect() {
    let (fixture, baseline) = report_with_gate_scopes();
    let text = fixture.output("text", true);
    assert!(text.contains("CargoTest 範圍"));
    assert!(text.contains("scope-selected-package"));
    assert!(text.contains("docs-only scope fallback"));
    // Existing consumers reject unknown fields; scopes must not change the report schema.
    let json = fixture.output("json", true);
    let report: CohortReportView = serde_json::from_str(&json).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(value.get("gate_scopes").is_none());
    assert_eq!(value, serde_json::to_value(&report).unwrap());
    assert_eq!(report.denominator, baseline.denominator);
}

#[test]
fn m5_report_discards_only_the_affected_claim_on_a_late_result_error() {
    let (fixture, _) = report_with_gate_scopes();
    let connection = &fixture.store;
    let claim = ClaimId::from("report-gate-scope");
    let mut job = facts::load_jobs(connection, &claim).unwrap().remove(0);
    let mut result = facts::load_job_results(connection, &claim)
        .unwrap()
        .remove(0);
    let workflow = workflow();
    let record = fixture.submission("report-earlier", "13", &workflow);
    fixture.submit(&record, &workflow);
    job.claim = record.claim;
    job.r#ref.job = "earlier".into();
    job.reservation = "earlier".into();
    write::insert_job(connection, &job).unwrap();
    result.binding.job = job.r#ref.clone();
    result.outcome = thala_domain::job::JobOutcome::Completed {
        payload: serde_json::json!({"gate_scope":"keep-earlier"}),
    };
    write::accept_job_result(connection, &job, &result).unwrap();

    // 另一個 attempt 雖有同名 job，不得套用已知 attempt 的 gate 身分。
    connection.execute_batch(
        "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,acceptance)
         SELECT job_id,attempt,result_seq+1000,json_set(binding_json,'$.job.attempt',2),
                'completed',json_object('gate_scope','wrong-attempt'),'history_only'
         FROM job_results WHERE job_id='earlier';",
    ).unwrap();
    let before = fixture.output("text", true);
    assert_eq!(before.matches("CargoTest 範圍").count(), 3);
    assert!(!before.contains("wrong-attempt"));

    // 第二個 claim 先讀到兩筆有效結果，末筆 binding 無法解碼，前兩筆也要撤回。
    connection.execute_batch(
        "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,failure_class,acceptance)
         VALUES ('scope-fallback',1,99999,'null','failed','auth','history_only');",
    ).unwrap();
    let after = fixture.output("text", true);
    assert_eq!(after.matches("CargoTest 範圍").count(), 1);
    assert!(after.contains("keep-earlier"));
    assert!(after.contains("登入失效 無資料"));
}

/// 報表在同一份唯讀交易、同一個 now 讀入並行視窗、預留對帳與 queue 事實。
#[test]
fn m5_report_loads_parallel_reservation_and_queue_facts() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey};
    use thala_domain::git_operation::{GitOperation, GitOperationKind};
    use thala_domain::ids::{
        BranchName, CommitId, JobId, LedgerEntryId, OperationId, RepoId, ReservationId, StageId,
    };
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    };
    use thala_domain::measurement::{ParallelWindowView, QueueTelemetryView, ReservationAuditView};
    use thala_domain::ship_candidate::TargetTip;
    use thala_domain::skill::SkillListSnapshot;
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let fixture = Fixture::new();
    let workflow = workflow();
    let claim_ids = ["win-a", "win-b", "win-c"];
    for (claim, issue) in claim_ids.iter().zip(["12", "13", "14"]) {
        fixture.submit(&fixture.submission(claim, issue, &workflow), &workflow);
    }
    let skills = SkillListSnapshot {
        entries: vec![],
        scanned_seq: Seq(1),
        source: None,
    };
    write::insert_snapshot(
        &fixture.store,
        &Snapshot::new(
            SnapshotKind::SkillList,
            Seq(1),
            SnapshotBody::SkillList(skills.clone()),
        )
        .unwrap(),
    )
    .unwrap();
    let started = now().saturating_sub(2_400);
    let mut jobs = Vec::new();
    for (index, claim) in claim_ids.iter().enumerate() {
        let job = Job {
            r#ref: JobRef {
                job: JobId::from(format!("job-{claim}")),
                attempt: 1,
            },
            claim: ClaimId::from(*claim),
            stage: StageId::from("build"),
            persona: thala_domain::persona::Persona::Builder,
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: Digest([6; 32]),
            input: InputManifest {
                child_inputs: Default::default(),
                skill_list_digest: skills.list_digest(),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from(format!("job-res-{claim}")),
            generation: 0,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        write::insert_job(&fixture.store, &job).unwrap();
        write::launch_job(
            &fixture.store,
            &job.r#ref,
            &RuntimeEnvelope {
                runtime_instance_id: format!("window-{claim}"),
                pid: 400 + index as u64,
                process_start_time: 1,
                process_group_id: 400 + index as u64,
                nonce: format!("window-{claim}"),
            },
            started,
        )
        .unwrap();
        jobs.push(job);
    }
    for job in &jobs {
        let seq: u64 = fixture
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        write::accept_job_result(
            &fixture.store,
            job,
            &JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: format!("window-{}", job.claim),
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: None,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::json!({}),
                },
                used_skills: vec![],
                result_seq: Seq(seq),
                terminal_exit: Some(0),
            },
        )
        .unwrap();
    }
    let terminals: Vec<u64> = claim_ids
        .iter()
        .map(|claim| {
            fixture
                .store
                .query_row(
                    "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1",
                    [format!("job-{claim}")],
                    |row| row.get(0),
                )
                .unwrap()
        })
        .collect();
    let ended = terminals.iter().copied().min().unwrap();
    assert!(
        ended.saturating_sub(started) >= fixture.freeze.parallel_window_secs,
        "三張根 claim 的重疊必須蓋過凍結的並行視窗"
    );

    let next_seq = || -> Seq {
        Seq(fixture
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap())
    };
    let audit_job = jobs[0].r#ref.clone();
    for (id, kind, amount, key) in [
        ("e-reserve", LedgerKind::Reserve, 10, None),
        ("e-settle-1", LedgerKind::Settle, 4, Some("k1")),
        ("e-settle-2", LedgerKind::Settle, 4, Some("k2")),
    ] {
        write::insert_ledger_entry(
            &fixture.store,
            &LedgerEntry {
                id: LedgerEntryId::from(id),
                budget: BudgetId::from("budget-win-a"),
                reservation: ReservationId::from("res-1"),
                kind,
                amount: Units(amount),
                job: matches!(kind, LedgerKind::Settle).then(|| audit_job.clone()),
                settlement_key: key.map(SettlementKey::new),
                seq: next_seq(),
            },
        )
        .unwrap();
    }
    write::insert_budget(
        &fixture.store,
        &Budget::new(
            BudgetId::from("budget-api"),
            BudgetScope::Api,
            BudgetOwner::Api {
                provider: "vertex".into(),
            },
            Units(50),
        )
        .unwrap(),
    )
    .unwrap();
    write::insert_ledger_entry(
        &fixture.store,
        &LedgerEntry {
            id: LedgerEntryId::from("e-api-reserve"),
            budget: BudgetId::from("budget-api"),
            reservation: ReservationId::from("res-api"),
            kind: LedgerKind::Reserve,
            amount: Units(7),
            job: None,
            settlement_key: None,
            seq: next_seq(),
        },
    )
    .unwrap();
    write::insert_git_operation(
        &fixture.store,
        &GitOperation {
            id: OperationId::from("op-resync"),
            claim: ClaimId::from("win-a"),
            kind: GitOperationKind::Resync,
            expected_source: Some(CommitId::from("a".repeat(40))),
            expected_target: Some(TargetTip {
                repo: RepoId::from(fixture.freeze.target_repo.clone()),
                branch: BranchName::from(fixture.freeze.trial_branch.clone()),
                commit: CommitId::from(fixture.freeze.base_commit.clone()),
            }),
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: next_seq(),
            result: None,
        },
    )
    .unwrap();

    let observed_at = now();
    let mut windows =
        facts::load_parallel_windows(&fixture.store, &fixture.freeze, observed_at).unwrap();
    windows.sort_by(|left, right| {
        (&left.repo, left.start_unix, left.end_unix).cmp(&(
            &right.repo,
            right.start_unix,
            right.end_unix,
        ))
    });
    let mut audit = facts::load_reservation_audit(&fixture.store, observed_at).unwrap();
    audit.sort_by(|left, right| left.scope.cmp(&right.scope));
    let queue = facts::load_queue_telemetry(&fixture.store).unwrap();
    let expected_window = ParallelWindowView {
        repo: fixture.freeze.target_repo.clone(),
        start_unix: started,
        end_unix: ended,
        claims: claim_ids.into_iter().map(ClaimId::from).collect(),
        min_concurrent_claims: 3,
        gap_tolerance_secs: fixture.freeze.parallel_gap_tolerance_secs,
        // R22：三個 job 都沒有 worktree 紀錄，只計缺 isolation probe（每 job 1 筆），
        // 不再把「無 worktree 的 job 缺摘要」算成違規；舊值 6 是修正前的語意。
        isolation_violations: 3,
        certified: false,
    };
    assert_eq!(windows, vec![expected_window]);
    let shared = ReservationAuditView {
        scope: String::new(),
        reserved_total: 0,
        settled_total: 0,
        released_total: 0,
        open_total: 0,
        double_settled: Vec::new(),
        orphan_reservations: Vec::new(),
        budgets_over_limit: Vec::new(),
        open_holds: Vec::new(),
        stale_holds: Vec::new(),
        slots_peak: 3,
        limit: 2,
    };
    assert_eq!(
        audit,
        vec![
            ReservationAuditView {
                scope: "claim".into(),
                reserved_total: 10,
                settled_total: 8,
                open_total: 2,
                double_settled: vec!["res-1".into()],
                orphan_reservations: vec!["res-1".into()],
                ..shared.clone()
            },
            ReservationAuditView {
                scope: "vertex".into(),
                reserved_total: 7,
                open_total: 7,
                ..shared
            },
        ]
    );
    assert_eq!(
        queue,
        vec![QueueTelemetryView {
            repo: fixture.freeze.target_repo.clone(),
            target_branch: fixture.freeze.trial_branch.clone(),
            head_merged_events: 0,
            resync_operations: 1,
            reused_approvals: 0,
            re_approvals: 0,
            conflict_flows: 0,
            max_queue_wait_secs: None,
        }]
    );

    let ops = ops_jsonl(&[("fact-op", "exec submit", Some("fixed purpose"))]);
    let output = fixture.run_cli(
        &["report", "--cohort", "--ops-stdin", "--format", "json"],
        false,
        Some(ops.as_bytes()),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: CohortReportView = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report.parallel_windows, windows,
        "parallel_windows 應為 store 並行視窗"
    );
    assert_eq!(
        report.reservation_audit, audit,
        "reservation_audit 應為 store 預留對帳"
    );
    assert_eq!(report.queue, queue, "queue 應為 store queue 觀測");
}

fn verified_issue(intervention: &InterventionRecord, number: u64) -> ForgeIssueRecord {
    ForgeIssueRecord {
        http_status: 200,
        repository_url: Some("https://api.github.com/repos/owner/repo".into()),
        number: Some(number),
        is_pull_request: Some(false),
        created_unix: Some(intervention.occurred_unix),
        author_login: Some("owner".into()),
        state: Some("open".into()),
        markers: BTreeSet::from([follow_up_issue_marker(&intervention.id)]),
        body_digest: Some(Digest([4; 32])),
    }
}

/// F-INT7 報表半邊：missing 阻擋、Verified 放行，只有已沖銷的自動列免 follow-up。
#[test]
fn s17d_6_break_glass_without_verified_follow_up_issue_blocks_finalize() {
    let fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(&fixture.submission("follow-up", "12", &workflow), &workflow);
    let bound = fixture.break_glass(
        Some("follow-up"),
        InterventionSourceKind::MainAgentDeclared,
        now(),
    );
    let unbound = fixture.break_glass(None, InterventionSourceKind::MainAgentDeclared, now());
    let witness = fixture.break_glass(None, InterventionSourceKind::DetectedByWitness, now());
    let mut ids = vec![bound.id.clone(), unbound.id.clone(), witness.id.clone()];
    ids.sort();
    let report = fixture.follow_up_report();
    assert_eq!(report.break_glass_without_follow_up, ids);
    assert_eq!(report.follow_up_issues.len(), 3);
    assert!(
        report
            .follow_up_issues
            .iter()
            .all(|(_, issue, verdict, _)| issue.is_none()
                && *verdict == FollowUpIssueVerdict::Missing)
    );

    let issue = fixture.follow_up(&bound, "42");
    fixture.forge_response(
        &issue,
        ForgeResponseKind::Fresh,
        Some(&verified_issue(&bound, 42)),
        now(),
    );
    write::retract_intervention(
        &fixture.store,
        &witness.id,
        "owner-signoff",
        "false positive",
        now(),
    )
    .unwrap();
    let report = fixture.follow_up_report();
    assert_eq!(report.break_glass_without_follow_up, [unbound.id]);
    let row = report
        .follow_up_issues
        .iter()
        .find(|row| row.0 == bound.id)
        .unwrap();
    assert_eq!(row.1.as_ref(), Some(&issue));
    assert_eq!(row.2, FollowUpIssueVerdict::Verified);
    let check = facts::load_follow_up_issue_checks(&fixture.store)
        .unwrap()
        .pop()
        .unwrap();
    assert!(row.3.as_ref().unwrap().contains(&check.check_id));
    assert!(!report.finalizable, "本子任務尚未交付完整定稿鎖");
}

/// F-AUD9 相容欄位：自動分類 op-id 與人工分類 tuple 分開序列化，舊報表仍可讀。
#[test]
fn m5_aud9_auto_ops_schema_round_trip_and_legacy_default() {
    let fixture = Fixture::new();
    let mut report: serde_json::Value =
        serde_json::from_str(&fixture.output("json", true)).unwrap();
    report["not_counted_auto_ops"] = serde_json::json!(["auto-1", "auto-2"]);
    report["not_counted_ops"] = serde_json::json!([["manual-1", "manual_retry"]]);

    let parsed: CohortReportView = serde_json::from_value(report.clone()).unwrap();
    let serialized = serde_json::to_value(parsed).unwrap();
    assert_eq!(
        serialized["not_counted_auto_ops"],
        serde_json::json!(["auto-1", "auto-2"])
    );
    assert_eq!(
        serialized["not_counted_ops"],
        serde_json::json!([["manual-1", "manual_retry"]])
    );

    let mut legacy = report;
    legacy
        .as_object_mut()
        .unwrap()
        .remove("not_counted_auto_ops");
    let parsed_legacy: CohortReportView = serde_json::from_value(legacy).unwrap();
    let serialized_legacy = serde_json::to_value(parsed_legacy).unwrap();
    assert!(!serialized_legacy
        .as_object()
        .unwrap()
        .contains_key("not_counted_auto_ops"));

    let empty: serde_json::Value = serde_json::from_str(&fixture.output("json", true)).unwrap();
    assert!(!empty
        .as_object()
        .unwrap()
        .contains_key("not_counted_auto_ops"));
}

#[test]
fn m5_aud9_report_lists_all_not_counted_op_ids() {
    let fixture = Fixture::new();
    let workflow = workflow();
    let claim = fixture.submission("manual-classifications", "12", &workflow);
    fixture.submit(&claim, &workflow);
    let auto_ids = ["auto-1", "auto-2", "auto-3"];
    let manual_ids = ["manual-1", "manual-2"];
    fixture.record_manual_not_counted(
        "manual-classifications",
        manual_ids[0],
        InterventionKind::Submission,
    );
    fixture.record_manual_not_counted(
        "manual-classifications",
        manual_ids[1],
        InterventionKind::SpecQuestionAnswer,
    );
    // 未結案 claim 的 raw／adjusted wall 以報表當下牆鐘計算，兩次執行跨秒就會不同；
    // 結案後改由已存的 closure_unix 決定，bytes 比對才只取決於 store 事實。
    write::close_claim(
        &fixture.store,
        &claim.claim,
        &Closure::Reject {
            reason: NonEmptyString::new("closed for deterministic wall clock").unwrap(),
            decided_by: DecisionId::from("reject-manual-classifications"),
        },
        now() as i64,
        0,
    )
    .unwrap();
    let entries = [
        (auto_ids[0], "exec submit", Some("fixed purpose")),
        (auto_ids[1], "exec submit", Some("fixed purpose")),
        (auto_ids[2], "exec submit", Some("fixed purpose")),
        (manual_ids[0], "custom action", None),
        (manual_ids[1], "custom action", None),
    ];
    let input = ops_jsonl(&entries).into_bytes();
    let args = ["report", "--cohort", "--ops-stdin", "--format", "json"];
    let first_output = fixture.run_cli(&args, true, Some(&input));
    let second_output = fixture.run_cli(&args, true, Some(&input));
    assert!(first_output.status.success());
    assert!(second_output.status.success());
    assert_eq!(
        first_output.stdout, second_output.stdout,
        "原始 JSON 報表 bytes 應完全一致"
    );
    let first: CohortReportView = serde_json::from_slice(&first_output.stdout).unwrap();
    let second: CohortReportView = serde_json::from_slice(&second_output.stdout).unwrap();
    assert_eq!(
        first.not_counted_auto_ops,
        auto_ids.map(str::to_owned),
        "自動不計入清單應恰有三筆並依 op-id 排序"
    );
    assert_eq!(first.not_counted_ops.len(), 2);
    assert_eq!(
        first
            .not_counted_ops
            .iter()
            .map(|(op_id, _)| op_id.as_str())
            .collect::<Vec<_>>(),
        manual_ids
    );
    assert_eq!(
        first.not_counted_ops,
        vec![
            (manual_ids[0].to_owned(), InterventionKind::Submission),
            (
                manual_ids[1].to_owned(),
                InterventionKind::SpecQuestionAnswer
            ),
        ]
    );
    assert_eq!(
        first.not_counted_auto_ops.len() + first.not_counted_ops.len(),
        5
    );
    assert_eq!(
        first.not_counted_ops, second.not_counted_ops,
        "兩次 report 的人工分類列值應一致"
    );
    let text = fixture.run_cli(
        &["report", "--cohort", "--format", "text", "--ops-stdin"],
        true,
        Some(&input),
    );
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    for op_id in auto_ids.into_iter().chain(manual_ids) {
        assert!(text.contains(op_id), "文字報表漏列 {op_id}");
    }
}

#[test]
fn m5_aud9_cli_ops_input_fail_closed() {
    let omitted = Fixture::new().report_with_ops(None);
    assert_eq!(omitted.operator_audit, OperatorAuditVerdict::Missing);

    for input in [b"".as_slice(), b"{bad json}\n".as_slice()] {
        let report = Fixture::new().report_with_ops(Some(input));
        assert_eq!(report.operator_audit, OperatorAuditVerdict::Missing);
    }

    let broken = ops_jsonl(&[("broken", "anything", Some("fixed purpose"))]);
    let mut value: serde_json::Value =
        serde_json::from_str(broken.lines().next().unwrap()).unwrap();
    value["hash"] = serde_json::Value::String("f".repeat(64));
    let broken = format!("{}\n", serde_json::to_string(&value).unwrap());
    let report = Fixture::new().report_with_ops(Some(broken.as_bytes()));
    assert!(matches!(
        report.operator_audit,
        OperatorAuditVerdict::ChainBroken { .. }
    ));

    let fixture = Fixture::new();
    let active_workflow = workflow();
    let record = fixture.submission("active-claim", "12", &active_workflow);
    fixture.submit(&record, &active_workflow);
    let unclassified = ops_jsonl(&[("unclassified", "unknown command", None)]);
    let report = fixture.report_with_ops(Some(unclassified.as_bytes()));
    assert!(matches!(
        report.operator_audit,
        OperatorAuditVerdict::Unclassified { .. }
    ));

    let valid = ops_jsonl(&[("classified", "exec submit", Some("fixed purpose"))]);
    let report = Fixture::new().report_with_ops(Some(valid.as_bytes()));
    assert_eq!(report.operator_audit, OperatorAuditVerdict::Clean);

    let finalize_refuses = |input: Option<Vec<u8>>, enabled: bool, active_claim: bool| {
        let fixture = Fixture::new();
        if active_claim {
            let workflow = workflow();
            let record = fixture.submission("active-finalize", "12", &workflow);
            fixture.submit(&record, &workflow);
        }
        let out = fixture.root.path().join("finalize-out");
        let out = out.to_str().unwrap().to_owned();
        let mut args = vec![
            "report",
            "--finalize",
            "--out",
            &out,
            "--forge-wait-secs",
            "0",
        ];
        if enabled {
            args.push("--ops-stdin");
        }
        let output = fixture.run_cli(&args, false, input.as_deref());
        assert_eq!(output.status.code(), Some(3));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("(c) operator_audit="), "{stderr}");
    };
    finalize_refuses(None, false, false);
    finalize_refuses(Some(Vec::new()), true, false);
    finalize_refuses(Some(b"{bad json}\n".to_vec()), true, false);
    finalize_refuses(Some(broken.into_bytes()), true, false);
    finalize_refuses(Some(unclassified.into_bytes()), true, true);
}

#[test]
fn m5_aud9_cli_receipt_mismatch_blocks_finalize() {
    let fixture = Fixture::new();
    let matching = ops_jsonl(&[("receipt-op", "exec submit", Some("fixed purpose"))]);
    let matching_line = matching.lines().next().unwrap();
    let matching_action: OperatorActionRecord = serde_json::from_str(matching_line).unwrap();
    write::record_ops_chain_receipt(
        &fixture.store,
        &matching_action.op_id,
        &matching_action.hash,
        now(),
    )
    .unwrap();

    let out_path = fixture.root.path().join("finalize-out");
    let out = out_path.to_str().unwrap().to_owned();
    let args = [
        "report",
        "--finalize",
        "--out",
        out.as_str(),
        "--forge-wait-secs",
        "0",
        "--ops-stdin",
    ];
    let matching_output = fixture.run_cli(&args, false, Some(matching.as_bytes()));
    let matching_stderr = String::from_utf8_lossy(&matching_output.stderr);
    assert!(
        !matching_stderr.contains("OpsReceiptMismatch"),
        "{matching_stderr}"
    );
    assert!(
        !matching_stderr.contains("(d) witness_mismatches"),
        "{matching_stderr}"
    );

    let mismatch = ops_jsonl(&[("receipt-op", "changed action", Some("fixed purpose"))]);
    let mismatch_output = fixture.run_cli(&args, false, Some(mismatch.as_bytes()));
    assert_eq!(mismatch_output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&mismatch_output.stderr);
    assert!(stderr.contains("(s) OpsReceiptMismatch"), "{stderr}");
    assert!(stderr.contains("(d) witness_mismatches"), "{stderr}");
}

#[test]
fn m5_report_stdin_audit_receipts_and_witness_are_observable() {
    use thala_domain::intervention::WitnessVerdict;

    // 1. 有效鏈
    {
        let fixture = Fixture::new();
        let valid_ops = ops_jsonl(&[("op-valid-1", "exec submit", Some("fixed purpose"))]);
        let valid_action: OperatorActionRecord =
            serde_json::from_str(valid_ops.lines().next().unwrap()).unwrap();
        write::record_ops_chain_receipt(
            &fixture.store,
            &valid_action.op_id,
            &valid_action.hash,
            now(),
        )
        .unwrap();

        let report = fixture.report_with_ops(Some(valid_ops.as_bytes()));
        assert_eq!(report.operator_audit, OperatorAuditVerdict::Clean);
        assert!(report.witness.is_empty(), "{:?}", report.witness);

        let out_dir = fixture.root.path().join("finalize-out-valid");
        fs::create_dir_all(&out_dir).unwrap();
        let args = [
            "report",
            "--finalize",
            "--out",
            out_dir.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
        ];
        let output = fixture.run_cli(&args, false, Some(valid_ops.as_bytes()));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("(c) operator_audit="), "{stderr}");
        assert!(!stderr.contains("(d) witness_mismatches"), "{stderr}");
        assert!(!stderr.contains("(s) "), "{stderr}");
    }

    // 2. 缺輸入
    {
        let fixture = Fixture::new();
        // 未提供 --ops-stdin
        let report_omitted = fixture.report_with_ops(None);
        assert_eq!(report_omitted.operator_audit, OperatorAuditVerdict::Missing);

        let out_dir_missing = fixture.root.path().join("finalize-out-missing");
        fs::create_dir_all(&out_dir_missing).unwrap();
        let args_missing = [
            "report",
            "--finalize",
            "--out",
            out_dir_missing.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
        ];
        let output_missing = fixture.run_cli(&args_missing, false, None);
        assert_eq!(output_missing.status.code(), Some(3));
        let stderr_missing = String::from_utf8_lossy(&output_missing.stderr);
        assert!(
            stderr_missing.contains("(c) operator_audit=Missing"),
            "{stderr_missing}"
        );
        assert!(
            !out_dir_missing.join("manifest.json").exists(),
            "blocker 存在時不得新增定稿 evidence"
        );

        // 有 --ops-stdin 但傳入空 stdin
        let out_dir_empty = fixture.root.path().join("finalize-out-empty");
        fs::create_dir_all(&out_dir_empty).unwrap();
        let args_empty = [
            "report",
            "--finalize",
            "--out",
            out_dir_empty.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
        ];
        let output_empty = fixture.run_cli(&args_empty, false, Some(b""));
        assert_eq!(output_empty.status.code(), Some(3));
        let stderr_empty = String::from_utf8_lossy(&output_empty.stderr);
        assert!(
            stderr_empty.contains("(c) operator_audit=Missing"),
            "{stderr_empty}"
        );
        assert!(
            !out_dir_empty.join("manifest.json").exists(),
            "blocker 存在時不得新增定稿 evidence"
        );
    }

    // 3. 壞鏈
    {
        let fixture = Fixture::new();
        let broken = ops_jsonl(&[("op-broken-chain-42", "exec submit", Some("fixed purpose"))]);
        let mut value: serde_json::Value =
            serde_json::from_str(broken.lines().next().unwrap()).unwrap();
        value["hash"] = serde_json::Value::String("f".repeat(64));
        let broken_payload = format!("{}\n", serde_json::to_string(&value).unwrap());

        let report = fixture.report_with_ops(Some(broken_payload.as_bytes()));
        assert_eq!(
            report.operator_audit,
            OperatorAuditVerdict::ChainBroken {
                at_op_id: "op-broken-chain-42".into()
            }
        );

        let out_dir_broken = fixture.root.path().join("finalize-out-broken");
        fs::create_dir_all(&out_dir_broken).unwrap();
        let args_broken = [
            "report",
            "--finalize",
            "--out",
            out_dir_broken.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
        ];
        let output = fixture.run_cli(&args_broken, false, Some(broken_payload.as_bytes()));
        assert_eq!(output.status.code(), Some(3));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("(c) operator_audit=ChainBroken { at_op_id: \"op-broken-chain-42\" }"),
            "{stderr}"
        );
        assert!(
            !out_dir_broken.join("manifest.json").exists(),
            "blocker 存在時不得新增定稿 evidence"
        );
    }

    // 4. receipt mismatch
    {
        let fixture = Fixture::new();
        let mismatch_ops = ops_jsonl(&[(
            "op-receipt-mismatch-7",
            "exec submit",
            Some("fixed purpose"),
        )]);
        let mismatch_action: OperatorActionRecord =
            serde_json::from_str(mismatch_ops.lines().next().unwrap()).unwrap();
        let expected_hash = "9".repeat(64);
        write::record_ops_chain_receipt(
            &fixture.store,
            &mismatch_action.op_id,
            &expected_hash,
            now(),
        )
        .unwrap();

        let report = fixture.report_with_ops(Some(mismatch_ops.as_bytes()));
        assert_eq!(report.operator_audit, OperatorAuditVerdict::Clean);
        assert_eq!(
            report.witness,
            vec![WitnessVerdict::OpsReceiptMismatch {
                op_id: "op-receipt-mismatch-7".into(),
            }]
        );

        let out_dir_mismatch = fixture.root.path().join("finalize-out-receipt-mismatch");
        fs::create_dir_all(&out_dir_mismatch).unwrap();
        let args_mismatch = [
            "report",
            "--finalize",
            "--out",
            out_dir_mismatch.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
        ];
        let output = fixture.run_cli(&args_mismatch, false, Some(mismatch_ops.as_bytes()));
        assert_eq!(output.status.code(), Some(3));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("(d) witness_mismatches=1"), "{stderr}");
        assert!(stderr.contains("(s) OpsReceiptMismatch"), "{stderr}");
        assert!(!stderr.contains("(c) operator_audit="), "{stderr}");
        assert!(
            !out_dir_mismatch.join("manifest.json").exists(),
            "blocker 存在時不得新增定稿 evidence"
        );
    }

    // 5. store witness 不一致
    {
        let fixture = Fixture::new();
        let valid_ops = ops_jsonl(&[("op-store-witness-1", "exec submit", Some("fixed purpose"))]);
        let valid_action: OperatorActionRecord =
            serde_json::from_str(valid_ops.lines().next().unwrap()).unwrap();
        write::record_ops_chain_receipt(
            &fixture.store,
            &valid_action.op_id,
            &valid_action.hash,
            now(),
        )
        .unwrap();

        let workflow = workflow();
        let record = fixture.submission("claim-witness-drift", "12", &workflow);
        fixture.submit(&record, &workflow);
        fixture.direct_update_claim("claim-witness-drift", "drifted");

        let report = fixture.report_with_ops(Some(valid_ops.as_bytes()));
        assert_eq!(report.operator_audit, OperatorAuditVerdict::Clean);
        assert!(
            report.witness.iter().any(|v| matches!(
                v,
                WitnessVerdict::UnattestedMutation { table, .. } if table == "claims"
            )),
            "{:?}",
            report.witness
        );

        let out_dir_witness = fixture.root.path().join("finalize-out-witness-drift");
        fs::create_dir_all(&out_dir_witness).unwrap();
        let args_witness = [
            "report",
            "--finalize",
            "--out",
            out_dir_witness.to_str().unwrap(),
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
        ];
        let output = fixture.run_cli(&args_witness, false, Some(valid_ops.as_bytes()));
        assert_eq!(output.status.code(), Some(3));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("(d) witness_mismatches="), "{stderr}");
        assert!(stderr.contains("(s) UnattestedMutation"), "{stderr}");
        assert!(!stderr.contains("(c) operator_audit="), "{stderr}");
        assert!(
            !out_dir_witness.join("manifest.json").exists(),
            "blocker 存在時不得新增定稿 evidence"
        );
    }
}

#[test]
fn m5_report_follow_up_writes_only_refresh_request() {
    let fixture = Fixture::new();
    let intervention = fixture.break_glass(None, InterventionSourceKind::MainAgentDeclared, now());
    let issue = fixture.follow_up(&intervention, "42");
    // Registration already queues a request. Serve it before asking report for a fresh read.
    fixture.forge_response(&issue, ForgeResponseKind::NotFound, None, now());
    let requests_before = facts::load_forge_refresh_requests(&fixture.store, false).unwrap();
    let checks_before = facts::load_follow_up_issue_checks(&fixture.store).unwrap();
    let report = fixture.follow_up_report();
    let requests_after = facts::load_forge_refresh_requests(&fixture.store, false).unwrap();
    assert_eq!(requests_after.len(), requests_before.len() + 1);
    let pending = facts::load_forge_refresh_requests(&fixture.store, true).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].key.0, "issue:owner/repo#42");
    assert_eq!(
        pending[0].reason,
        thala_domain::forge::ForgeRefreshReason::Manual
    );
    assert_eq!(
        facts::load_follow_up_issue_checks(&fixture.store).unwrap(),
        checks_before
    );
    assert!(report.follow_up_issues[0]
        .3
        .as_ref()
        .unwrap()
        .contains("pending"));
    // An existing pending request is reused, and text output also exposes pending status.
    assert!(fixture.follow_up_output("text").contains("pending"));
    assert_eq!(
        facts::load_forge_refresh_requests(&fixture.store, false)
            .unwrap()
            .len(),
        requests_after.len()
    );
    assert_eq!(
        facts::load_follow_up_issue_checks(&fixture.store).unwrap(),
        checks_before
    );
}

/// F-INT12 報表半邊：暫時故障不能覆蓋仍新鮮的 HTTP 回應。
#[test]
fn m5_report_follow_up_uses_latest_http_response() {
    let fixture = Fixture::new();
    let intervention = fixture.break_glass(
        None,
        InterventionSourceKind::MainAgentDeclared,
        now() - 7_201,
    );
    let issue = fixture.follow_up(&intervention, "42");
    fixture.forge_response(
        &issue,
        ForgeResponseKind::Fresh,
        Some(&verified_issue(&intervention, 42)),
        now() - 7_200,
    );
    let verified_check = facts::load_follow_up_issue_checks(&fixture.store)
        .unwrap()
        .pop()
        .unwrap();
    write::request_follow_up_issue_refresh(&fixture.store, &issue).unwrap();
    fixture.forge_response(&issue, ForgeResponseKind::Transport, None, now());
    let report = fixture.follow_up_report();
    assert_eq!(report.follow_up_issues[0].2, FollowUpIssueVerdict::Verified);
    assert!(report.follow_up_issues[0]
        .3
        .as_ref()
        .unwrap()
        .contains(&verified_check.check_id));
    assert!(report.break_glass_without_follow_up.is_empty());
}

#[test]
fn m5_report_follow_up_pending_shows_store_doctor_without_credentials() {
    for (limit, expected) in [(1, "ForgeBudgetExhausted"), (100, "ForgeDegraded")] {
        let fixture = Fixture::new();
        let intervention =
            fixture.break_glass(None, InterventionSourceKind::MainAgentDeclared, now());
        let issue = fixture.follow_up(&intervention, "42");
        if limit == 1 {
            assert_eq!(
                write::reserve_forge_api_request(&fixture.store, now(), 1, 3_600).unwrap(),
                ForgeRefreshVerdict::Allowed
            );
        } else {
            fixture.forge_response(
                &issue,
                ForgeResponseKind::TooManyRequests {
                    retry_after_secs: Some(600),
                    reset_unix: None,
                },
                None,
                now(),
            );
        }
        let config_path = fixture.root.path().join("config.json");
        let mut config: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config["forge"] = serde_json::json!({
            "repo_slug": "owner/repo", "token_file": "missing/token",
            "hourly_request_limit": limit, "periodic_secs": 600,
        });
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let checks = facts::load_follow_up_issue_checks(&fixture.store).unwrap();
        let report = fixture.follow_up_report();
        let row = &report.follow_up_issues[0];
        assert_eq!(row.2, FollowUpIssueVerdict::Unverifiable);
        assert_eq!(report.break_glass_without_follow_up, [intervention.id]);
        let note = row.3.as_ref().unwrap();
        assert!(note.contains("pending"), "{note}");
        assert!(note.contains(expected), "{note}");
        assert!(
            note.contains("憑證狀態未由 report 檢查（report 不持有 token）"),
            "{note}"
        );
        assert!(
            !note.contains("credential unavailable"),
            "report must not infer credential health: {note}"
        );
        assert_eq!(
            facts::load_follow_up_issue_checks(&fixture.store).unwrap(),
            checks
        );
        assert!(!fixture.root.path().join("missing/token").exists());
    }
}

fn workflow() -> Workflow {
    serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap()
}

/// F-RPT5: Unmeasurable work items remain in the zero-intervention-rate denominator.
#[test]
fn x2_zero_intervention_pct_denominator_is_all_items() {
    let fixture = Fixture::new();
    let workflow = workflow();
    for (id, issue) in [("measured", "12"), ("unmeasurable", "13")] {
        fixture.submit(&fixture.submission(id, issue, &workflow), &workflow);
        let submitted: i64 = fixture
            .store
            .query_row(
                "SELECT submitted_unix FROM claim_clock WHERE claim_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        write::close_claim(
            &fixture.store,
            &ClaimId::from(id),
            &Closure::Done(DoneRecord {
                ship_candidate: thala_domain::ids::ShipCandidateId::from("ship"),
                merge_operation: thala_domain::ids::OperationId::from("merge"),
                merge_commit: thala_domain::ids::CommitId::from("commit"),
                closing_operations: Vec::new(),
            }),
            submitted + 10,
            0,
        )
        .unwrap();
    }

    // Model a cohort row whose closure timestamp is missing while retaining its M5 claim clock.
    let direct = rusqlite::Connection::open(fixture.root.path().join("state.sqlite")).unwrap();
    assert_eq!(
        direct
            .execute(
                "UPDATE claims SET closure_unix = NULL WHERE claim_id = 'unmeasurable'",
                [],
            )
            .unwrap(),
        1
    );

    let report = fixture.report();
    assert_eq!(report.denominator, 2);
    assert_eq!(
        report.items[1].outcome,
        thala_domain::measurement::CohortOutcomeKind::Unmeasurable
    );
    assert_eq!(report.zero_intervention_milli, 500);
}

/// F-RPT11: only Merged items with zero counted interventions enter the numerator.
#[test]
fn x2_zero_intervention_numerator_merged_only() {
    use thala_domain::measurement::CohortOutcomeKind;

    let fixture = Fixture::new();
    let workflow = workflow();
    for issue in 17..=19 {
        issue_event(
            &fixture,
            &issue.to_string(),
            thala_domain::measurement::CohortIssueEventKind::RcDefectAdded,
        );
    }

    for issue in 12..=19 {
        let id = format!("rpt11-{issue}");
        fixture.submit(
            &fixture.submission(&id, &issue.to_string(), &workflow),
            &workflow,
        );
        let submitted: i64 = fixture
            .store
            .query_row(
                "SELECT submitted_unix FROM claim_clock WHERE claim_id = ?1",
                [&id],
                |row| row.get(0),
            )
            .unwrap();
        let closure = if issue == 15 {
            Closure::Reject {
                reason: NonEmptyString::new("rejected").unwrap(),
                decided_by: DecisionId::from(format!("reject-{issue}")),
            }
        } else if issue == 16 {
            Closure::Reject {
                reason: NonEmptyString::new("timed out").unwrap(),
                decided_by: DecisionId::from(format!("timeout-{issue}")),
            }
        } else {
            Closure::Done(DoneRecord {
                ship_candidate: thala_domain::ids::ShipCandidateId::from(format!("ship-{issue}")),
                merge_operation: thala_domain::ids::OperationId::from(format!("merge-{issue}")),
                merge_commit: thala_domain::ids::CommitId::from(format!("commit-{issue}")),
                closing_operations: Vec::new(),
            })
        };
        if issue >= 17 {
            fixture.intervene(&id);
        }
        let closed = if issue == 16 {
            submitted + fixture.freeze.wall_limit_secs as i64 + 1
        } else {
            now() as i64 + 10
        };
        write::close_claim(
            &fixture.store,
            &ClaimId::from(id.as_str()),
            &closure,
            closed,
            0,
        )
        .unwrap();
    }

    let report = fixture.report();
    assert_eq!(report.denominator, 8);
    assert_eq!(
        report
            .items
            .iter()
            .filter(
                |item| item.outcome == CohortOutcomeKind::Merged && item.counted_interventions == 0
            )
            .count(),
        3
    );
    assert_eq!(
        report
            .items
            .iter()
            .filter(|item| item.outcome == CohortOutcomeKind::Rejected)
            .count(),
        1
    );
    assert_eq!(
        report
            .items
            .iter()
            .filter(|item| item.outcome == CohortOutcomeKind::Timeout)
            .count(),
        1
    );
    assert_eq!(report.zero_intervention_milli, 375);
}

/// F-LNE7 report half: losing issue normalization would double the denominator.
#[test]
fn s18_1_reopened_issue_merges_into_one_cohort_item() {
    let fixture = Fixture::new();
    let workflow = workflow();
    let first = fixture.submission("first", "#12", &workflow);
    fixture.submit(&first, &workflow);
    fixture.intervene("first");
    write::close_claim(
        &fixture.store,
        &first.claim,
        &Closure::Reject {
            reason: NonEmptyString::new("reopen").unwrap(),
            decided_by: DecisionId::from("reject-first"),
        },
        (now() - 4) as i64,
        0,
    )
    .unwrap();
    fixture.submit(&fixture.submission("second", "12", &workflow), &workflow);
    fixture.intervene("second");
    let report = fixture.report();
    assert_eq!(report.denominator, 1);
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].item.issue, "12");
    assert_eq!(
        report.items[0].claims,
        [ClaimId::from("first"), ClaimId::from("second")]
    );
    assert_eq!(report.items[0].counted_interventions, 2);
    assert_eq!(report.items[0].reopen_count, 1);
    let text = fixture.output("text", false);
    assert!(text.contains("平均 2.000，最差 2"));
    assert!(!text.contains("p90"));
    assert_eq!(
        (report.interventions.n, report.interventions.mean_milli),
        (1, 2000)
    );
}

/// F-CHD11 report half: children stay in the root item and contribute interventions.
#[test]
fn m5_chd11_child_claims_merge_into_root_work_item() {
    let fixture = Fixture::new();
    let research: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    write::insert_workflow(&fixture.store, &research).unwrap();
    let mut workflow = workflow();
    let mut spec = ClaimFactsBuilder::new("template").build().spec;
    spec.id = SpecId::from("{parent_claim}~{child_name}");
    let template = serde_json::to_string(&spec).unwrap();
    workflow.children = ["research", "other"]
        .into_iter()
        .map(|name| ChildClaimDeclaration {
            name: ChildName::from(name),
            workflow: research.identity(),
            spec_template: template.clone(),
        })
        .collect();
    let mut record = fixture.submission("parent", "12", &workflow);
    record.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::from([ChildName::from("research"), ChildName::from("other")]),
        budget_units_per_child: Units(40),
        total_budget_units: Units(80),
        max_children: 2,
    });
    fixture.submit(&record, &workflow);
    let tip = thala_domain::snapshot::Snapshot::new(
        thala_domain::snapshot::SnapshotKind::GitTargetTip,
        Seq(1),
        thala_domain::snapshot::SnapshotBody::GitTargetTip(
            thala_domain::ship_candidate::TargetTip {
                repo: thala_domain::ids::RepoId::from(fixture.freeze.target_repo.clone()),
                branch: thala_domain::ids::BranchName::from(fixture.freeze.trial_branch.clone()),
                commit: thala_domain::ids::CommitId::from("T0"),
            },
        ),
    )
    .unwrap();
    write::insert_snapshot(&fixture.store, &tip).unwrap();
    for name in ["research", "other"] {
        let facts = facts::load_claim_facts(&fixture.store, &record.claim).unwrap();
        let intent = child_spawn_evaluation(&facts, &ChildName::from(name)).unwrap();
        let spawned = write::spawn_child_claim(&fixture.store, &intent, now() - 8)
            .unwrap()
            .unwrap();
        fixture.intervene(spawned.child.as_ref());
    }
    let report = fixture.report();
    assert_eq!(report.denominator, 1);
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].claims, [ClaimId::from("parent")]);
    let children: BTreeSet<_> = report.items[0].child_claims.iter().cloned().collect();
    assert_eq!(report.items[0].child_claims.len(), 2);
    assert_eq!(
        children,
        BTreeSet::from([
            ClaimId::from("parent+research"),
            ClaimId::from("parent+other")
        ])
    );
    assert_eq!(report.items[0].counted_interventions, 2);
    assert_eq!(report.interventions.mean_milli, 2000);
}

/// F-MIG6 report half: a legacy claim without claim_clock is excluded, not Unmeasurable.
#[test]
fn s17c_9_v5_rows_without_clock_excluded_from_cohort() {
    let fixture = Fixture::new();
    let workflow = workflow();
    // The pre-M5 insert API creates a genuine claim row without claim_clock.
    let mut legacy = ClaimFactsBuilder::new("legacy").build();
    legacy.claim.issue = Some("12".into());
    legacy.claim.repo = thala_domain::ids::RepoId::from(fixture.freeze.target_repo.clone());
    write::insert_spec(&fixture.store, &legacy.spec).unwrap();
    write::insert_workflow(&fixture.store, &legacy.workflow).unwrap();
    write::insert_claim(&fixture.store, &legacy.claim).unwrap();
    assert_eq!(
        facts::load_claim_clock(&fixture.store, &legacy.claim.id).unwrap(),
        None
    );
    fixture.submit(&fixture.submission("current", "12", &workflow), &workflow);
    let report = fixture.report();
    assert_eq!(report.denominator, 1);
    assert_eq!(report.items[0].claims, [ClaimId::from("current")]);
}

#[test]
fn m5_report_empty_cohort_has_zero_statistics_and_text_no_data() {
    let fixture = Fixture::new();
    let report = fixture.report();
    assert_eq!(report.freeze, fixture.freeze.freeze_digest);
    assert_eq!(report.denominator, 0);
    assert!(report.items.is_empty());
    assert_eq!(report.raw_wall_secs.n, 0);
    assert!(!report.finalizable);
    assert!(
        !report
            .signoff_gaps
            .contains(&"credential_scope:vertex".to_owned()),
        "缺 CredentialScope 紀錄不應單獨形成報表缺口"
    );
    assert!(fixture.output("text", false).contains("無資料"));
    assert_eq!(fixture.output("json", false), fixture.output("json", false));
    let json = fixture.output("json", false);
    assert!(json.find("\"freeze\"").unwrap() < json.find("\"denominator\"").unwrap());
    assert!(json.find("\"denominator\"").unwrap() < json.find("\"interventions\"").unwrap());
}

impl Fixture {
    /// `report --cohort` 的原始 stdout（帶價格表、不等 forge worker）。有 follow-up 時 report 會登記讀回請求
    /// （唯一寫入例外），所以這裡不檢查 facts 序號。
    fn cohort_bytes(&self, format: &str) -> Vec<u8> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path());
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        let output = command
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(["report", "--cohort", "--forge-wait-secs", "0"])
            .arg("--price-table")
            .arg(self.root.path().join("price-table.json"))
            .args(["--format", format])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn intervene_at(&self, claim: Option<&str>, kind: InterventionKind, unix: u64) {
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: claim.map(ClaimId::from),
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind,
                source: InterventionSourceKind::MainAgentDeclared,
                actions: BTreeSet::new(),
                detail: NonEmptyString::new("determinism intervention").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: None,
                occurred_unix: unix,
                recorded_unix: unix,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
    }
}

/// F-RPT3 的一個 DB。`reversed` 時 claim 提交（含同 item 的兩張根 claim）、lane 成員與結案都以相反順序寫入。
/// 介入、lane、issue 事件、follow-up 與 check 的 id 由全域 seq 產生，seq 本身是事實：兩庫的這些列落在相同的
/// seq，不同的是資料表內的列序，以及它們與哪一張 claim 的結案交錯。時間戳全由呼叫端給定，item 全部已結
/// （Open 的 wall time 依目前時間）。
fn equivalent_cohort(reversed: bool, base: u64) -> Fixture {
    use thala_domain::measurement::CohortIssueEventKind;
    let fixture = Fixture::new();
    let cohort = workflow();
    let coverage: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    // RcDefectAdded 讓 cohort claim 不受登記順序限制，才能反序提交。
    for issue in 20..=25 {
        issue_event(
            &fixture,
            &issue.to_string(),
            CohortIssueEventKind::RcDefectAdded,
        );
    }
    let lane = write::open_measurement_lane(
        &fixture.store,
        LaneKind::Coverage,
        "coverage reason",
        None,
        "so-cov",
        base,
    )
    .unwrap();
    // (claim, issue, 提交位移, 結案位移, decided_by)；d23 的 raw wall 超過 wall_limit_secs → Timeout。
    let mut claims = vec![
        ("d20", "20", 0, 100, "reject-d20"),
        ("d21a", "21", 10, 200, "reject-d21a"),
        ("d21b", "21", 300, 500, "cancel-d21b"),
        ("d22", "22", 20, 140, "reject-d22"),
        ("d23", "23", 30, 200_030, "reject-d23"),
        ("d24", "24", 40, 90, "reject-d24"),
        ("d25", "25", 50, 60, "reject-d25"),
    ];
    let mut lane_claims = vec![("lane-a", "coverage-a", 60), ("lane-b", "coverage-b", 70)];
    if reversed {
        claims.reverse();
        lane_claims.reverse();
    }
    let submit_lane = |fixture: &Fixture| {
        for (id, issue, offset) in &lane_claims {
            write::submit_claim_m5(
                &fixture.store,
                &fixture.submission(id, issue, &coverage),
                &coverage,
                &SubmitPlacementRecord {
                    lane: Some(lane.lane_id.clone()),
                    ..Default::default()
                },
                &[],
                base + offset,
            )
            .unwrap();
        }
    };
    if reversed {
        submit_lane(&fixture);
    }
    for (id, issue, offset, _, _) in &claims {
        write::submit_claim_m5(
            &fixture.store,
            &fixture.submission(id, issue, &cohort),
            &cohort,
            &SubmitPlacementRecord::default(),
            &registry(&fixture.freeze.target_repo),
            base + offset,
        )
        .unwrap();
    }
    if !reversed {
        submit_lane(&fixture);
    }
    // 每次結案（各占一個 seq）後接一個帶 seq 的寫入；兩庫的第 i 個寫入都落在第 i 次結案之後。
    let mut follow_up = None;
    for (step, (id, _, _, closed, decided_by)) in claims.iter().enumerate() {
        write::close_claim(
            &fixture.store,
            &ClaimId::from(*id),
            &Closure::Reject {
                reason: NonEmptyString::new("closed").unwrap(),
                decided_by: DecisionId::from(*decided_by),
            },
            (base + closed) as i64,
            0,
        )
        .unwrap();
        match step {
            0 => fixture.intervene_at(Some("d20"), InterventionKind::ForcedReconcile, base + 50),
            1 => fixture.intervene_at(Some("d22"), InterventionKind::ForcedReconcile, base + 60),
            2 => fixture.intervene_at(Some("d22"), InterventionKind::ForcedReconcile, base + 70),
            3 => {
                let intervention = fixture.break_glass(
                    None,
                    InterventionSourceKind::MainAgentDeclared,
                    base + 200_100,
                );
                follow_up = Some((fixture.follow_up(&intervention, "40"), intervention));
            }
            4 => {
                let (issue, intervention) = follow_up.as_ref().unwrap();
                fixture.forge_response(
                    issue,
                    ForgeResponseKind::Fresh,
                    Some(&verified_issue(intervention, 40)),
                    base + 200_110,
                );
            }
            5 => write::close_measurement_lane(&fixture.store, &lane.lane_id, base + 200_200)
                .unwrap(),
            _ => fixture.intervene_at(Some("d21b"), InterventionKind::ForcedReconcile, base + 400),
        }
    }
    fixture
}

/// F-RPT3：兩個 tempdir DB 以不同插入順序寫入等價資料（claim、介入、lane、check 列），各跑 `--format json`
/// 與 text（report.md 同一份渲染）→ 兩兩位元一致；同一 DB 重跑也一致（反例：清單沿用列序或含執行期變數）。
#[test]
fn x2_report_is_byte_deterministic() {
    // follow-up 讀回在凍結的 max_age 內：判定 Verified，而非依目前時間變成 Stale。
    let base = now() - 230_000;
    let ascending = equivalent_cohort(false, base);
    let descending = equivalent_cohort(true, base);
    let mut outputs = BTreeMap::new();
    for (name, fixture) in [("ascending", &ascending), ("descending", &descending)] {
        for format in ["json", "text"] {
            outputs.insert((format, name), fixture.cohort_bytes(format));
        }
    }
    let report: CohortReportView =
        serde_json::from_slice(&outputs[&("json", "ascending")]).unwrap();
    assert_eq!(report.denominator, 6);
    assert_eq!(
        report.items[1].claims,
        [ClaimId::from("d21a"), ClaimId::from("d21b")]
    );
    assert_eq!(report.lanes.len(), 1);
    assert_eq!(report.lanes[0].1, 2);
    assert_eq!(
        report.follow_up_issues[0].2,
        FollowUpIssueVerdict::Verified,
        "{:?}",
        report.follow_up_issues
    );
    for format in ["json", "text"] {
        let left = String::from_utf8(outputs[&(format, "ascending")].clone()).unwrap();
        let right = String::from_utf8(outputs[&(format, "descending")].clone()).unwrap();
        assert_eq!(left, right, "{format}：不同插入順序的輸出不一致");
        assert_eq!(
            ascending.cohort_bytes(format),
            outputs[&(format, "ascending")],
            "{format}：同一 DB 重跑不一致"
        );
    }
    let text = String::from_utf8(outputs[&("text", "ascending")].clone()).unwrap();
    for runtime in [
        ascending.root.path().to_string_lossy().into_owned(),
        descending.root.path().to_string_lossy().into_owned(),
    ] {
        assert!(!text.contains(&runtime), "text 含執行期路徑：{runtime}");
    }
}

/// m5-owner-46：每個 item 一列明細，每個指標附平均與最差一筆，不報 p90 與 median（StatSummaryView 的 JSON
/// 仍保留 p90 欄）。
#[test]
fn m5_report_markdown_has_no_p90_and_lists_each_item() {
    let fixture = Fixture::new();
    let workflow = workflow();
    issue_event(
        &fixture,
        "17",
        thala_domain::measurement::CohortIssueEventKind::RcDefectAdded,
    );
    for issue in 12..=17 {
        let id = format!("item-{issue}");
        fixture.submit(
            &fixture.submission(&id, &issue.to_string(), &workflow),
            &workflow,
        );
        if issue == 14 {
            fixture.intervene(&id);
            fixture.intervene(&id);
        }
    }
    let report = fixture.report();
    assert_eq!(report.denominator, 6);
    assert_eq!(report.interventions.p90, 2, "JSON 仍保留 p90 欄");
    let text = fixture.output("text", true);
    let rows: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("| owner/repo#"))
        .collect();
    assert_eq!(rows.len(), 6, "{text}");
    for (row, issue) in rows.iter().zip(12..=17) {
        assert!(row.starts_with(&format!("| owner/repo#{issue} |")), "{row}");
    }
    assert!(
        text.lines()
            .any(|line| line.contains("介入：n=6，平均 0.333，最差 2（owner/repo#14）")),
        "{text}"
    );
    for label in [
        "raw wall（秒）：",
        "adjusted wall（秒）：",
        "成本（micros）：",
    ] {
        assert!(
            text.lines()
                .any(|line| line.contains(label) && line.contains("平均") && line.contains("最差")),
            "{label}: {text}"
        );
    }
    for forbidden in ["p90", "P90", "median", "中位數"] {
        assert!(!text.contains(forbidden), "{forbidden}: {text}");
    }
}

fn issue_event(
    fixture: &Fixture,
    issue: &str,
    kind: thala_domain::measurement::CohortIssueEventKind,
) -> thala_domain::measurement::CohortIssueEventRecord {
    use thala_domain::measurement::{
        CohortIssueEventKind, CohortIssueEventRecord, IssueSkipReason,
    };
    write::record_cohort_issue_event(
        &fixture.store,
        &CohortIssueEventRecord {
            freeze: fixture.freeze.freeze_digest,
            issue: CohortItemKey {
                repo: "owner/repo".into(),
                issue: issue.into(),
            },
            kind,
            reason: NonEmptyString::new(&format!("issue {issue} event")).unwrap(),
            skip_reason: (kind == CohortIssueEventKind::Skip).then_some(IssueSkipReason::Duplicate),
            evidence: Some(format!("evidence-{issue}")),
            signoff: Some(format!("signoff-{issue}")),
            recorded_unix: 600,
            recorded_seq: Seq(0),
        },
    )
    .unwrap()
}

/// F-LNE5: omitting lanes, sorting by creation order, or counting children would misreport coverage.
#[test]
fn m5_lne5_all_lanes_listed_in_report() {
    use thala_domain::measurement::CohortIssueEventKind;
    use thala_domain::trial::InjectionKind;
    let fixture = Fixture::new();
    // Put the two lane ids on opposite sides of a decimal boundary: lane-10 sorts before lane-9.
    for issue in 80..87 {
        issue_event(
            &fixture,
            &issue.to_string(),
            CohortIssueEventKind::RcDefectAdded,
        );
    }
    let coverage = write::open_measurement_lane(
        &fixture.store,
        LaneKind::Coverage,
        "coverage reason",
        None,
        "so-cov",
        600,
    )
    .unwrap();
    let fault = write::open_measurement_lane(
        &fixture.store,
        LaneKind::FaultInjection,
        "fault reason",
        Some(InjectionKind::CoreKill),
        "so-fault",
        600,
    )
    .unwrap();
    assert_eq!((&*coverage.lane_id, &*fault.lane_id), ("lane-9", "lane-10"));
    let mut research: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
    ))
    .unwrap();
    let child_workflow = research.clone();
    write::insert_workflow(&fixture.store, &child_workflow).unwrap();
    let mut spec = ClaimFactsBuilder::new("template").build().spec;
    spec.id = SpecId::from("{parent_claim}~{child_name}");
    research.children = vec![ChildClaimDeclaration {
        name: ChildName::from("research"),
        workflow: child_workflow.identity(),
        spec_template: serde_json::to_string(&spec).unwrap(),
    }];
    let mut parent = fixture.submission("lane-parent", "coverage-claim", &research);
    parent.authorization.child_claim_allowance = Some(ChildClaimAllowanceRecord {
        allowed_children: BTreeSet::from([ChildName::from("research")]),
        budget_units_per_child: Units(40),
        total_budget_units: Units(40),
        max_children: 1,
    });
    write::submit_claim_m5(
        &fixture.store,
        &parent,
        &research,
        &SubmitPlacementRecord {
            lane: Some(coverage.lane_id.clone()),
            ..Default::default()
        },
        &[],
        now() - 10,
    )
    .unwrap();
    let tip = thala_domain::snapshot::Snapshot::new(
        thala_domain::snapshot::SnapshotKind::GitTargetTip,
        Seq(1),
        thala_domain::snapshot::SnapshotBody::GitTargetTip(
            thala_domain::ship_candidate::TargetTip {
                repo: thala_domain::ids::RepoId::from("owner/repo"),
                branch: thala_domain::ids::BranchName::from("m5-trial"),
                commit: thala_domain::ids::CommitId::from("T0"),
            },
        ),
    )
    .unwrap();
    write::insert_snapshot(&fixture.store, &tip).unwrap();
    let parent_facts = facts::load_claim_facts(&fixture.store, &parent.claim).unwrap();
    let intent = child_spawn_evaluation(&parent_facts, &ChildName::from("research")).unwrap();
    write::spawn_child_claim(&fixture.store, &intent, now() - 8)
        .unwrap()
        .unwrap();
    let mut injection = fixture.submission("lane-fault", "inject/INJ-01", &child_workflow);
    injection.target_branch = "m5-inject".into();
    write::submit_claim_m5(
        &fixture.store,
        &injection,
        &child_workflow,
        &SubmitPlacementRecord {
            lane: Some(fault.lane_id.clone()),
            ..Default::default()
        },
        &[],
        now() - 8,
    )
    .unwrap();
    write::close_measurement_lane(&fixture.store, &coverage.lane_id, now() - 2).unwrap();
    let report = fixture.report();
    assert_eq!(
        report.lanes,
        vec![
            (fault, 1),
            (
                facts::load_measurement_lane(&fixture.store, &coverage.lane_id)
                    .unwrap()
                    .unwrap(),
                1
            )
        ]
    );
    assert_eq!(report.denominator, 0);
}

/// F-FRZ4: superseding a freeze must retain its cohort without adding it to current statistics.
#[test]
fn s18_1_supersede_keeps_old_cohort_listed() {
    let mut fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(&fixture.submission("old", "12", &workflow), &workflow);
    fixture.intervene("old");
    // 前輪 claim 先結案，保留原始凍結歸屬；F10 不允許帶未結案的舊授權安裝新輪。
    write::close_claim(
        &fixture.store,
        &ClaimId::from("old"),
        &Closure::Reject {
            reason: NonEmptyString::new("previous trial closed").unwrap(),
            decided_by: DecisionId::from("close-previous-trial"),
        },
        now() as i64,
        0,
    )
    .unwrap();
    let old = fixture.freeze.freeze_digest;
    write::supersede_measurement_freeze(&fixture.store, "replace RC").unwrap();
    fixture.freeze.rc_build_id = BuildId(Digest([8; 32]));
    fixture.freeze.freeze_digest = freeze_digest(&fixture.freeze);
    write::install_measurement_freeze(&fixture.store, &fixture.freeze, 501).unwrap();
    fixture.submit(&fixture.submission("current", "12", &workflow), &workflow);
    let report = fixture.report();
    assert_eq!(report.superseded_freezes, [old]);
    let json = serde_json::to_value(&report).unwrap();
    let cohorts = json["superseded_cohorts"]
        .as_array()
        .expect("superseded cohorts must be retained");
    assert_eq!(cohorts.len(), 1);
    assert_eq!(cohorts[0]["freeze"], serde_json::to_value(old).unwrap());
    assert_eq!(cohorts[0]["reason"], "replace RC");
    assert!(cohorts[0]["superseded_seq"].as_u64().unwrap() > 0);
    assert_eq!(cohorts[0]["items"][0]["claims"], serde_json::json!(["old"]));
    assert_eq!(cohorts[0]["items"][0]["counted_interventions"], 1);
    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].claims, [ClaimId::from("current")]);
    assert_eq!(report.denominator, 1);
    assert_eq!(report.interventions.mean_milli, 0);
    assert_eq!(report.build_cohorts.len(), 1);
    assert_eq!(
        report.build_cohorts[0].items,
        [report.items[0].item.clone()]
    );
    // Backward-compatible read of the previous report shape.
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("superseded_cohorts");
    serde_json::from_value::<CohortReportView>(legacy).unwrap();
}

fn promote_build(fixture: &Fixture, build: BuildId, linked_request: bool) {
    use thala_domain::release::*;
    let release = ReleaseId(format!("build-{}", build.0));
    let digest = Digest::of(&release);
    write::record_release_manifest(
        &fixture.store,
        &ReleaseManifestRecord {
            format_version: 1,
            release: release.clone(),
            source_tree: Some(build),
            binary_sha256: digest,
            schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
            daemon_protocol: 1,
            monitor_wire: 1,
            envelope_format: 1,
            terminal_contract: 1,
            stage_contract: 1,
            build_flavor: BuildFlavorKind::Release,
        },
    )
    .unwrap();
    write::record_image_builtin_release(&fixture.store, &build, &release).unwrap();
    let id = if linked_request {
        let request = write::insert_release_request(
            &fixture.store,
            &ReleaseRequestRecord {
                kind: ReleaseRequestKind::Promote,
                release: Some(release.clone()),
                source_path: None,
                expect_source_tree: Some(build),
                approved_sha256: Some(digest),
                origin: "test".into(),
                requested_seq: Seq(0),
            },
            200,
        )
        .unwrap();
        // Deliberately older than all claim wall times: membership must use facts sequences.
        write::complete_release_request(&fixture.store, request.requested_seq, 300, "done", None)
            .unwrap();
        PromotionId(format!("promotion-{}", request.requested_seq.0))
    } else {
        PromotionId(format!("unlinked-{}", build.0))
    };
    write::insert_release_promotion(
        &fixture.store,
        &ReleasePromotionRecord {
            id: id.clone(),
            from: None,
            to: release,
            approved_sha256: digest,
            origin: "test".into(),
            state: PromotionStateKind::Requested,
            backup: None,
            backup_sha256: None,
            reason: None,
            requested_seq: Seq(0),
            updated_seq: Seq(0),
        },
    )
    .unwrap();
    for event in [
        PromotionEvent::CompatEvaluated(ReleaseCompatVerdict::HotSwitch),
        PromotionEvent::CurrentSwitched,
        PromotionEvent::CoreHealthy { build: Some(build) },
    ] {
        write::advance_release_promotion(&fixture.store, &id, &event, None).unwrap();
    }
}

/// F-RPT14：依 build 分組；定稿只看最後一個 build 的 `<out>/rc-subset/<build>.json`——缺檔、只有前一個
/// build 通過、`build` 欄不符或 `passed=false` → (r)；最後一個 build PASS → 不擋（反例：放行或分組錯）。
#[test]
fn m5_rpt14_report_groups_cohort_by_build_and_requires_last_build_subset() {
    let fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(
        &fixture.submission("before-promote", "12", &workflow),
        &workflow,
    );
    let promoted = BuildId(Digest([7; 32]));
    promote_build(&fixture, promoted, true);
    issue_event(
        &fixture,
        "13",
        thala_domain::measurement::CohortIssueEventKind::RcDefectAdded,
    );
    fixture.submit(
        &fixture.submission("after-promote", "13", &workflow),
        &workflow,
    );
    let report = fixture.report();
    assert_eq!(report.rc_build_ids, [fixture.freeze.rc_build_id, promoted]);
    assert_eq!(report.build_cohorts.len(), 2);
    for (group, issue, unix) in [(0, "12", 500), (1, "13", 300)] {
        assert_eq!(
            report.build_cohorts[group].items,
            [CohortItemKey {
                repo: "owner/repo".into(),
                issue: issue.into()
            }]
        );
        assert_eq!(report.build_cohorts[group].promoted_unix, unix);
        assert_eq!(report.build_cohorts[group].rc_subset_passed, None);
    }

    let evidence = Evidence::new(&fixture);
    let blocks_r = |fixture: &Fixture| {
        fixture
            .finalize_refused(&evidence.out)
            .iter()
            .any(|blocker| blocker.starts_with("(r)"))
    };
    assert!(blocks_r(&fixture), "最後一個 build 缺子集檔");
    evidence.rc_subset(fixture.freeze.rc_build_id, true);
    assert!(blocks_r(&fixture), "只有前一個 build 通過");
    evidence.write(
        &format!("rc-subset/{}.json", promoted.0),
        &serde_json::json!({"build": fixture.freeze.rc_build_id.0.to_string(), "passed": true}),
    );
    assert!(blocks_r(&fixture), "子集檔的 build 欄不符");
    evidence.rc_subset(promoted, false);
    assert!(blocks_r(&fixture), "最後一個 build 子集 FAIL");
    evidence.rc_subset(promoted, true);
    assert!(!blocks_r(&fixture), "最後一個 build 子集 PASS 不得阻擋");
}

#[test]
fn m5_report_unlinked_promotion_still_groups_items_with_unknown_display_time() {
    let fixture = Fixture::new();
    let workflow = workflow();
    let build = BuildId(Digest([6; 32]));
    promote_build(&fixture, build, false);
    fixture.submit(&fixture.submission("unlinked", "12", &workflow), &workflow);
    let report = fixture.report();
    assert_eq!(report.rc_build_ids, [fixture.freeze.rc_build_id, build]);
    assert!(report.build_cohorts[0].items.is_empty());
    assert_eq!(report.build_cohorts[1].promoted_unix, 0);
    assert_eq!(
        report.build_cohorts[1].items,
        [report.items[0].item.clone()]
    );
}

/// F-ISS3：skip 照列報表、不入分母；cap 1 時 skip 2 次 → `--finalize` 以 (h) 拒（反例：cap 內 1 次出 (h)）。
#[test]
fn m5_iss3_skip_cap_blocks_finalize() {
    use thala_domain::measurement::CohortIssueEventKind;
    let fixture = Fixture::new();
    let evidence = Evidence::new(&fixture);
    let first = issue_event(&fixture, "12", CohortIssueEventKind::Skip);
    let blockers = fixture.finalize_refused(&evidence.out);
    assert!(
        !blockers.iter().any(|blocker| blocker.starts_with("(h)")),
        "{blockers:?}"
    );
    let second = issue_event(&fixture, "13", CohortIssueEventKind::Skip);
    let report = fixture.report();
    assert_eq!(report.issue_events, [first, second]);
    assert_eq!(report.denominator, 0);
    let blockers = fixture.finalize_refused(&evidence.out);
    assert!(
        blockers.contains(&"(h) skips=2 > 1".to_owned()),
        "{blockers:?}"
    );
}

/// M5 出關整合修正包 P8b：作廢凍結（v4）的 skip 不佔重新凍結（v5）的 skip_cap。舊凍結 skip 一張、新凍結
/// skip 一張，cap 1 時 `--finalize` 不得出 (h)；歷史 skip 仍留在報表，文字報表列在該作廢 cohort 之下。
/// 反例：新凍結再 skip 一張即超過 cap。
#[test]
fn m5_exit_p8b_superseded_freeze_skip_does_not_count_against_new_skip_cap() {
    use thala_domain::measurement::CohortIssueEventKind;
    let mut fixture = Fixture::new();
    assert_eq!(fixture.freeze.skip_cap, 1);
    let old_skip = issue_event(&fixture, "12", CohortIssueEventKind::Skip);
    let old = fixture.freeze.freeze_digest;
    write::supersede_measurement_freeze(&fixture.store, "v4 作廢，重新凍結").unwrap();
    fixture.freeze.rc_build_id = BuildId(Digest([8; 32]));
    fixture.freeze.freeze_digest = freeze_digest(&fixture.freeze);
    write::install_measurement_freeze(&fixture.store, &fixture.freeze, 501).unwrap();
    let evidence = Evidence::new(&fixture);
    let new_skip = issue_event(&fixture, "13", CohortIssueEventKind::Skip);
    assert_eq!(old_skip.freeze, old);
    assert_eq!(new_skip.freeze, fixture.freeze.freeze_digest);

    // 報表 JSON 照列兩筆（契約不變，歷史事件不丟）。
    let report = fixture.report();
    assert_eq!(report.freeze, fixture.freeze.freeze_digest);
    assert_eq!(report.superseded_freezes, [old]);
    assert_eq!(report.issue_events, [old_skip.clone(), new_skip.clone()]);
    let blockers = fixture.finalize_refused(&evidence.out);
    assert!(
        !blockers.iter().any(|blocker| blocker.starts_with("(h)")),
        "作廢凍結的 skip 不得計入新凍結的 skip_cap：{blockers:?}"
    );

    // 文字報表：歷史 skip 列在作廢 cohort 之下，標明不計入；目前凍結的 skip 列在 issue 事件段。
    let text = fixture.output("text", true);
    let lines: Vec<&str> = text.lines().collect();
    let cohort = lines
        .iter()
        .position(|line| line.starts_with("- 作廢 cohort：") && line.contains(&old.to_string()))
        .unwrap_or_else(|| panic!("缺作廢 cohort 列：{text}"));
    assert!(
        lines[cohort + 1].contains("owner/repo#12") && lines[cohort + 1].contains("不計入"),
        "作廢凍結的 skip 須列在該作廢 cohort 之下：{text}"
    );
    let section = lines
        .iter()
        .position(|line| *line == "### issue 事件")
        .unwrap_or_else(|| panic!("缺 issue 事件段：{text}"));
    let current: Vec<&&str> = lines[section + 1..]
        .iter()
        .skip_while(|line| line.is_empty())
        .take_while(|line| line.starts_with("- "))
        .collect();
    assert_eq!(current.len(), 1, "issue 事件段只列目前凍結的事件：{text}");
    assert!(current[0].contains("owner/repo#13"), "{text}");

    // 反例：目前凍結再 skip 一張 → 2 > 1。
    issue_event(&fixture, "14", CohortIssueEventKind::Skip);
    let blockers = fixture.finalize_refused(&evidence.out);
    assert!(
        blockers.contains(&"(h) skips=2 > 1".to_owned()),
        "{blockers:?}"
    );
}

/// `--out` 所在的 evidence checkout：`docs/m5-exit` 放凍結檔、價格表與 issues 登記（皆照凍結寫出）。
/// 測試自己的 git：不讀使用者的全域或系統設定。
struct Evidence {
    home: std::path::PathBuf,
    repo: std::path::PathBuf,
    out: std::path::PathBuf,
}

impl Evidence {
    fn new(fixture: &Fixture) -> Self {
        let home = fixture.root.path().to_path_buf();
        let repo = home.join("evidence");
        let out = repo.join("docs").join("m5-exit");
        fs::create_dir_all(&out).unwrap();
        fs::write(home.join("empty-gitconfig"), b"").unwrap();
        let evidence = Self { home, repo, out };
        evidence.git(&["-c", "init.defaultBranch=m5-evidence", "init", "-q"]);
        evidence.git(&["commit", "-q", "--allow-empty", "-m", "evidence"]);
        evidence.write("freeze.json", &fixture.freeze);
        fs::copy(
            fixture.root.path().join("price-table.json"),
            evidence.out.join("price-table.json"),
        )
        .unwrap();
        evidence.write("issues.json", &registry(&fixture.freeze.target_repo));
        evidence
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(&self.repo)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("empty-gitconfig"))
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("GIT_AUTHOR_NAME", "Thala Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Thala Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// 切換 checkout 的 HEAD（不存在就從目前 commit 建立）；未追蹤的 evidence 檔留在原處。
    fn checkout(&self, branch: &str) {
        self.git(&["checkout", "-q", "-B", branch]);
    }

    fn write(&self, name: &str, value: &impl serde::Serialize) {
        self.write_bytes(name, &serde_json::to_vec_pretty(value).unwrap());
    }

    fn write_bytes(&self, name: &str, bytes: &[u8]) {
        let path = self.out.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        // P13: fixtures explicitly seal the captured source; assertions remain unchanged.
        if name == "host-egress/t2.jsonl" || name == "egress/summary.json" {
            let raw = self.out.join("host-egress/t2.jsonl");
            let summary = self.out.join("egress/summary.json");
            if raw.is_file() && summary.is_file() {
                if let Ok(value) =
                    serde_json::from_slice::<serde_json::Value>(&fs::read(summary).unwrap())
                {
                    if let Some(window) = value.get("window_ms") {
                        use sha2::{Digest as _, Sha256};
                        let receipt = serde_json::json!({
                            "version":1,"session":"t2","boot_id":"fixture-boot","container_id":"fixture-container","container_ip":"10.0.0.2",
                            "processes":[[100,"1000"]],"started_unix_ms":window[0],"checked_unix_ms":window[1],"ended_unix_ms":window[1],"invalid":[],
                            "events_digest":Digest::of(&std::str::from_utf8(&fs::read(&raw).unwrap()).unwrap().lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).collect::<Vec<_>>()),
                            "events_sha256":format!("{:x}",Sha256::digest(fs::read(&raw).unwrap()))
                        });
                        fs::write(
                            raw.with_extension("jsonl.integrity.json"),
                            receipt.to_string(),
                        )
                        .unwrap();
                        for source in ["conntrack", "docker0"] {
                            fs::write(raw.with_extension(format!("jsonl.{source}.stderr")), b"")
                                .unwrap();
                        }
                    }
                }
            }
        }
    }

    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.out.join(name)).unwrap()
    }

    /// 編排者裁決（缺口 9）：`<out>/rc-subset/<build>.json` = {"build": String, "passed": bool}。
    fn rc_subset(&self, build: BuildId, passed: bool) {
        self.write(
            &format!("rc-subset/{}.json", build.0),
            &serde_json::json!({"build": build.0.to_string(), "passed": passed}),
        );
    }
}

impl Fixture {
    /// `thala report --finalize --out <out>`；定稿自己跑 git，只帶 PATH 與暫存目錄。
    fn finalize_output(&self, out: &std::path::Path) -> std::process::Output {
        let temp = self.root.path().join("tmp");
        fs::create_dir_all(&temp).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path())
            .env("TMPDIR", &temp)
            .env("TMP", &temp)
            .env("TEMP", &temp);
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        command
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(["report", "--finalize", "--forge-wait-secs", "0", "--out"])
            .arg(out)
            .output()
            .unwrap()
    }

    /// 定稿鎖必拒：退出 3、首行 `REFUSED`，其後每行一個 blocker；定稿不寫 facts。
    fn finalize_refused(&self, out: &std::path::Path) -> Vec<String> {
        let next = |fixture: &Fixture| -> u64 {
            fixture
                .store
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let before = next(self);
        let output = self.finalize_output(out);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(3), "{stderr}");
        let mut lines = stderr.lines().map(str::to_owned);
        assert_eq!(lines.next().as_deref(), Some("REFUSED"), "{stderr}");
        assert_eq!(before, next(self), "finalize must not write facts");
        lines.collect()
    }
}

/// blocker 的 §7.2 字母：`(x) …` 取 x。
fn blocker_letter(blocker: &str) -> char {
    blocker
        .strip_prefix('(')
        .and_then(|rest| rest.chars().next())
        .unwrap_or('?')
}

impl Fixture {
    fn break_glass_actions(
        &self,
        claim: Option<&str>,
        source: InterventionSourceKind,
        occurred: u64,
        actions: &[InterventionActionKind],
    ) -> InterventionRecord {
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: claim.map(ClaimId::from),
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source,
                actions: actions.iter().copied().collect(),
                detail: NonEmptyString::new("follow-up fixture").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: (source == InterventionSourceKind::DetectedByWitness)
                    .then(|| format!("triggers:fixture-actions:{occurred}")),
                occurred_unix: occurred,
                recorded_unix: occurred,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap()
    }
}

fn plain_issue(number: u64, created: u64, markers: BTreeSet<String>) -> ForgeIssueRecord {
    ForgeIssueRecord {
        http_status: 200,
        repository_url: Some("https://api.github.com/repos/owner/repo".into()),
        number: Some(number),
        is_pull_request: Some(false),
        created_unix: Some(created),
        author_login: Some("owner".into()),
        state: Some("open".into()),
        markers,
        body_digest: Some(Digest([4; 32])),
    }
}

/// F-INT6：break-glass 含 Direct* 動作，不論 claim 有無都列入 direct_rescue_violations。
#[test]
fn x3_break_glass_direct_action_fails_x3() {
    let fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(&fixture.submission("direct", "12", &workflow), &workflow);
    let bound = fixture.break_glass_actions(
        Some("direct"),
        InterventionSourceKind::MainAgentDeclared,
        now(),
        &[InterventionActionKind::DirectDb],
    );
    let unbound = fixture.break_glass_actions(
        None,
        InterventionSourceKind::MainAgentDeclared,
        now(),
        &[InterventionActionKind::DirectDb],
    );
    let clean = fixture.break_glass_actions(
        None,
        InterventionSourceKind::MainAgentDeclared,
        now(),
        &[InterventionActionKind::CliOnly],
    );
    let report = fixture.follow_up_report();
    let mut expected = vec![bound.id.clone(), unbound.id.clone()];
    expected.sort();
    assert_eq!(report.direct_rescue_violations, expected);
    assert!(!report.direct_rescue_violations.contains(&clean.id));
}

/// F-INT11 報表半邊：未綁定 claim 的 break-glass 只列不計。
#[test]
fn m5_int11_unbound_break_glass_listed_unattributed_never_counted() {
    let fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(&fixture.submission("first", "12", &workflow), &workflow);
    fixture.submit(&fixture.submission("second", "13", &workflow), &workflow);
    let before = fixture.follow_up_report();
    let counted: Vec<_> = before
        .items
        .iter()
        .map(|item| item.counted_interventions)
        .collect();
    let direct = fixture.break_glass_actions(
        None,
        InterventionSourceKind::MainAgentDeclared,
        now(),
        &[InterventionActionKind::DirectDb],
    );
    let report = fixture.follow_up_report();
    assert_eq!(
        report
            .items
            .iter()
            .map(|item| item.counted_interventions)
            .collect::<Vec<_>>(),
        counted
    );
    assert_eq!(report.unattributed_break_glass.len(), 1);
    assert_eq!(report.unattributed_break_glass[0].intervention, direct.id);
    assert!(report.unattributed_break_glass[0].direct);
    assert_eq!(report.unattributed_non_direct, 0);
    assert_eq!(
        report.direct_rescue_violations,
        std::slice::from_ref(&direct.id)
    );

    let cli_only = fixture.break_glass_actions(
        None,
        InterventionSourceKind::MainAgentDeclared,
        now() + 10_000,
        &[InterventionActionKind::CliOnly],
    );
    let report = fixture.follow_up_report();
    assert_eq!(report.unattributed_break_glass.len(), 2);
    assert_eq!(report.unattributed_non_direct, 1);
    assert_eq!(report.direct_rescue_violations, [direct.id]);
    assert!(report
        .unattributed_break_glass
        .iter()
        .any(|row| row.intervention == cli_only.id && !row.direct));
    assert_eq!(
        report
            .items
            .iter()
            .map(|item| item.counted_interventions)
            .collect::<Vec<_>>(),
        counted
    );
}

/// F-INT8：相隔超過 gap 的兩次事件觸發 readiness FAIL；同一事件拆多列只算一次。
#[test]
fn s17d_6_repeated_break_glass_flags_self_host_readiness() {
    let fixture = Fixture::new();
    let base = now() - 100_000;
    for offset in [0, 10, 20] {
        fixture.break_glass(
            None,
            InterventionSourceKind::MainAgentDeclared,
            base + offset,
        );
    }
    let report = fixture.follow_up_report();
    assert_eq!(report.break_glass_events, 1);
    assert!(!fixture
        .follow_up_output("text")
        .contains("self-host readiness: FAIL"));

    fixture.break_glass(
        None,
        InterventionSourceKind::MainAgentDeclared,
        base + 1_800 + 21,
    );
    let report = fixture.follow_up_report();
    assert_eq!(report.break_glass_events, 2);
    assert!(fixture
        .follow_up_output("text")
        .contains("self-host readiness: FAIL events=2 threshold=2"));
}

/// F-INT17 報表半邊：已沖銷的自動列不計入 readiness 事件。
#[test]
fn m5_int17_break_glass_event_granularity() {
    let fixture = Fixture::new();
    let base = now() - 100_000;
    fixture.break_glass(None, InterventionSourceKind::MainAgentDeclared, base);
    let witness = fixture.break_glass(
        None,
        InterventionSourceKind::DetectedByWitness,
        base + 10_000,
    );
    assert_eq!(fixture.follow_up_report().break_glass_events, 2);
    write::retract_intervention(&fixture.store, &witness.id, "owner-signoff", "false", now())
        .unwrap();
    let report = fixture.follow_up_report();
    assert_eq!(report.break_glass_events, 1);
    assert!(!fixture
        .follow_up_output("text")
        .contains("self-host readiness: FAIL"));
}

/// F-INT15 定稿前半：各種竄改的 follow-up issue 都是 MarkerMissing 並列入缺 follow-up。
#[test]
fn m5_int15_follow_up_issue_tamper_cases() {
    let fixture = Fixture::new();
    let base = now() - 100_000;
    let mut cases = Vec::new();
    for index in 0..6_u64 {
        cases.push(fixture.break_glass(
            None,
            InterventionSourceKind::MainAgentDeclared,
            base + index * 10_000,
        ));
    }
    let issue = |index: usize| fixture.follow_up(&cases[index], &format!("{}", 50 + index));
    // 0: empty body.
    let empty = issue(0);
    fixture.forge_response(
        &empty,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(50, cases[0].occurred_unix, BTreeSet::new())),
        now(),
    );
    // 1: another intervention's marker.
    let other = issue(1);
    fixture.forge_response(
        &other,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(
            51,
            cases[1].occurred_unix,
            BTreeSet::from([follow_up_issue_marker(&cases[0].id)]),
        )),
        now(),
    );
    // 2 and 3 share one issue that only marks case 2.
    let shared = issue(2);
    write::record_intervention_follow_up(&fixture.store, &cases[3].id, &shared, now()).unwrap();
    fixture.forge_response(
        &shared,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(
            52,
            cases[3].occurred_unix,
            BTreeSet::from([follow_up_issue_marker(&cases[2].id)]),
        )),
        now(),
    );
    // 4: created 240 seconds before the event, without a marker.
    let early = issue(4);
    fixture.forge_response(
        &early,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(
            54,
            cases[4].occurred_unix - 240,
            BTreeSet::new(),
        )),
        now(),
    );
    // 5: marker present at first, removed after registration.
    let edited = issue(5);
    fixture.forge_response(
        &edited,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(
            55,
            cases[5].occurred_unix,
            BTreeSet::from([follow_up_issue_marker(&cases[5].id)]),
        )),
        now() - 10,
    );
    write::request_follow_up_issue_refresh(&fixture.store, &edited).unwrap();
    fixture.forge_response(
        &edited,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(55, cases[5].occurred_unix, BTreeSet::new())),
        now(),
    );
    let report = fixture.follow_up_report();
    let verdict = |index: usize| {
        report
            .follow_up_issues
            .iter()
            .find(|row| row.0 == cases[index].id)
            .unwrap()
            .2
    };
    assert_eq!(verdict(2), FollowUpIssueVerdict::Verified);
    for index in [0, 1, 3, 4, 5] {
        assert_eq!(
            verdict(index),
            FollowUpIssueVerdict::MarkerMissing,
            "{index}"
        );
        assert!(report
            .break_glass_without_follow_up
            .contains(&cases[index].id));
    }
    assert!(!report.break_glass_without_follow_up.contains(&cases[2].id));

    // 定稿後半：以這份報表與同一份讀回寫出定稿快照（定稿鎖本身由 F-RPT6 測）。
    use thala_daemon::cli_m5::report::output::write_evidence;
    let evidence = Evidence::new(&fixture);
    let checks = facts::load_follow_up_issue_checks(&fixture.store).unwrap();
    write_evidence(&evidence.out, &report, &checks, "report text").unwrap();
    let snapshot = evidence.read("follow-up-issues.json");
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&snapshot).unwrap();
    assert_eq!(rows.len(), cases.len());
    let row = |index: usize| {
        rows.iter()
            .find(|row| row["intervention"] == cases[index].id.as_str())
            .unwrap()
    };
    let used = |issue: &CohortItemKey| {
        checks
            .iter()
            .filter(|check| &check.issue == issue)
            .max_by_key(|check| check.recorded_seq)
            .unwrap()
    };
    let verified = row(2);
    assert_eq!(
        verified
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "intervention",
            "issue",
            "verdict",
            "check_id",
            "created_unix",
            "author_login",
            "state",
            "markers",
            "body_digest",
        ]),
        "快照不含 title／body 原文"
    );
    assert_eq!(verified["issue"], serde_json::to_value(&shared).unwrap());
    assert_eq!(
        verified["verdict"],
        serde_json::to_value(FollowUpIssueVerdict::Verified).unwrap()
    );
    assert_eq!(verified["check_id"], used(&shared).check_id.as_str());
    assert_eq!(verified["created_unix"], cases[3].occurred_unix);
    assert_eq!(verified["author_login"], "owner");
    assert_eq!(verified["state"], "open");
    assert_eq!(
        verified["markers"],
        serde_json::json!([follow_up_issue_marker(&cases[2].id)])
    );
    assert_eq!(verified["body_digest"], Digest([4; 32]).to_string());
    // 登記後被編輯的那筆：快照記的是判定所用的最後一筆讀回。
    assert_eq!(
        row(5)["verdict"],
        serde_json::to_value(FollowUpIssueVerdict::MarkerMissing).unwrap()
    );
    assert_eq!(row(5)["check_id"], used(&edited).check_id.as_str());
    assert_eq!(row(5)["markers"], serde_json::json!([]));

    // 定稿後 issue 被編輯移除標記：下一次讀回 MarkerMissing、再次定稿拒絕，快照位元不變（反例：定稿後重判）。
    write::request_follow_up_issue_refresh(&fixture.store, &shared).unwrap();
    fixture.forge_response(
        &shared,
        ForgeResponseKind::Fresh,
        Some(&plain_issue(52, cases[3].occurred_unix, BTreeSet::new())),
        now(),
    );
    let after = fixture.follow_up_report();
    assert_eq!(
        after
            .follow_up_issues
            .iter()
            .find(|row| row.0 == cases[2].id)
            .unwrap()
            .2,
        FollowUpIssueVerdict::MarkerMissing
    );
    let blockers = fixture.finalize_refused(&evidence.out);
    assert!(
        blockers.iter().any(|blocker| blocker.starts_with("(i)")),
        "{blockers:?}"
    );
    assert_eq!(evidence.read("follow-up-issues.json"), snapshot);
    let checks = facts::load_follow_up_issue_checks(&fixture.store).unwrap();
    let refusal = write_evidence(&evidence.out, &after, &checks, "report text").unwrap_err();
    assert!(
        refusal
            .iter()
            .any(|line| line.contains("follow-up-issues.json")),
        "{refusal:?}"
    );
    assert_eq!(evidence.read("follow-up-issues.json"), snapshot);
}

impl Fixture {
    /// 以另開的連線直接改受稽核表；該連線沒有 store 的 TEMP 觸發器，所以只留下 observed。
    fn direct_update_claim(&self, claim: &str, value: &str) {
        let direct = rusqlite::Connection::open(self.root.path().join("state.sqlite")).unwrap();
        let changed = direct
            .execute(
                "UPDATE claims SET issue_ref = ?1 WHERE claim_id = ?2",
                [value, claim],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }

    /// 為 claims 某列寫一列 mutation 偵測介入（鍵格式見 §6.6 第 4 點）。
    fn mutation_detection(&self, claim: &str) -> InterventionRecord {
        let row_id: i64 = self
            .store
            .query_row(
                "SELECT rowid FROM claims WHERE claim_id = ?1",
                [claim],
                |row| row.get(0),
            )
            .unwrap();
        let last = write::last_unpaired_observed_audit_id(&self.store, "claims", row_id)
            .unwrap()
            .expect("應有未成對 observed");
        write::record_intervention(
            &self.store,
            &InterventionRecord {
                id: String::new(),
                claim: None,
                freeze: Some(self.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::BreakGlass,
                source: InterventionSourceKind::DetectedByWitness,
                actions: BTreeSet::from([InterventionActionKind::DirectDb]),
                detail: NonEmptyString::new("mutation detection").unwrap(),
                decision: None,
                op_id: None,
                signoff: None,
                detection_key: Some(format!("mutation:claims:{row_id}:{last}")),
                occurred_unix: now() - 5,
                recorded_unix: now() - 5,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap()
    }
}

fn unattested_rows(report: &CohortReportView) -> usize {
    report
        .witness
        .iter()
        .filter(|verdict| {
            matches!(
                verdict,
                thala_domain::intervention::WitnessVerdict::UnattestedMutation { .. }
            )
        })
        .count()
}

fn blocks_on_witness(fixture: &Fixture, report: &CohortReportView) -> bool {
    thala_domain::measurement::finalize_blockers(report, &fixture.freeze, now())
        .iter()
        .any(|blocker| blocker.starts_with("(d)"))
}

/// F-WIT7 報表半邊：沖銷的 witness 自動列不計入 X3，報表另列已沖銷且原列仍在。
#[test]
fn m5_wit7_owner_retraction_excludes_false_positive_from_x3() {
    let fixture = Fixture::new();
    let witness = fixture.break_glass_actions(
        None,
        InterventionSourceKind::DetectedByWitness,
        now() - 10,
        &[InterventionActionKind::DirectDb],
    );
    let before = fixture.follow_up_report();
    assert!(before.direct_rescue_violations.contains(&witness.id));
    assert!(!fixture.follow_up_output("text").contains("已沖銷"));
    write::retract_intervention(&fixture.store, &witness.id, "owner-signoff", "false", now())
        .unwrap();
    let after = fixture.follow_up_report();
    assert!(!after.direct_rescue_violations.contains(&witness.id));
    let text = fixture.follow_up_output("text");
    assert!(text.contains("已沖銷"), "{text}");
    assert!(text.contains(&witness.id), "{text}");
    assert!(facts::load_intervention(&fixture.store, &witness.id)
        .unwrap()
        .is_some());
}

/// F-MUT6 定稿部分：沖銷只扣已沖銷列的殘差；未沖銷者仍阻擋，沖銷後原列仍在。
#[test]
fn m5_mut6_retraction_clears_residual_unretracted_still_blocks() {
    let fixture = Fixture::new();
    let workflow = workflow();
    fixture.submit(&fixture.submission("mut-a", "12", &workflow), &workflow);
    fixture.submit(&fixture.submission("mut-b", "13", &workflow), &workflow);
    assert_eq!(unattested_rows(&fixture.follow_up_report()), 0);

    fixture.direct_update_claim("mut-a", "a");
    fixture.direct_update_claim("mut-b", "b");
    let report = fixture.follow_up_report();
    assert_eq!(unattested_rows(&report), 2, "{:?}", report.witness);
    assert!(blocks_on_witness(&fixture, &report));

    let first = fixture.mutation_detection("mut-a");
    write::retract_intervention(&fixture.store, &first.id, "so-1", "owner retract", now()).unwrap();
    let report = fixture.follow_up_report();
    assert_eq!(unattested_rows(&report), 1, "{:?}", report.witness);
    assert!(blocks_on_witness(&fixture, &report));

    let second = fixture.mutation_detection("mut-b");
    write::retract_intervention(&fixture.store, &second.id, "so-2", "owner retract", now())
        .unwrap();
    let report = fixture.follow_up_report();
    assert_eq!(unattested_rows(&report), 0, "{:?}", report.witness);
    assert!(!blocks_on_witness(&fixture, &report));
    let text = fixture.follow_up_output("text");
    assert!(text.contains("已沖銷") && text.contains(&first.id) && text.contains(&second.id));
    assert!(facts::load_intervention(&fixture.store, &first.id)
        .unwrap()
        .is_some());

    // 沖銷後同列再被直連 → 殘差重新出現。
    fixture.direct_update_claim("mut-a", "c");
    let report = fixture.follow_up_report();
    assert_eq!(unattested_rows(&report), 1, "{:?}", report.witness);
    assert!(blocks_on_witness(&fixture, &report));
}

/// F-X3-2：C8 runtime instance 變更前 launched 的 job 無後續 → 計 1；confirmed absent 後有新
/// attempt → 0（反例）。
#[cfg(unix)]
#[test]
fn x3_restart_lost_job_count_from_c8_events() {
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::{JobId, ReservationId, StageId};
    use thala_domain::job::{
        InputManifest, Job, JobRef, JobState, RuntimeEnvelope, RuntimeInstanceSource, Shell,
    };
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

    let fixture = Fixture::new();
    let workflow = workflow();
    let record = fixture.submission("x3-restart", "12", &workflow);
    fixture.submit(&record, &workflow);
    let skills = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "x3-restart".into(),
            description: "restart fixture".into(),
            digest: Digest::of("skill:x3-restart"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    };
    let snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        Seq(1),
        SnapshotBody::SkillList(skills.clone()),
    )
    .unwrap();
    write::insert_snapshot(&fixture.store, &snapshot).unwrap();
    let before = write::record_runtime_instance(
        &fixture.store,
        RuntimeInstanceSource::Injected,
        "x3-epoch-before",
        now(),
    )
    .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: before.runtime_instance_id.clone(),
        pid: 51,
        process_start_time: 52,
        process_group_id: 51,
        nonce: "x3-restart-nonce".into(),
    };
    let job = |attempt, generation, state, last_runtime_envelope| Job {
        r#ref: JobRef {
            job: JobId::from("x3-restart-builder"),
            attempt,
        },
        claim: record.claim.clone(),
        stage: StageId::from("build"),
        persona: thala_domain::persona::Persona::Builder,
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "haiku".into(),
        },
        shell: Shell::Bash,
        stage_contract_digest: Digest([6; 32]),
        input: InputManifest {
            child_inputs: Default::default(),
            skill_list_digest: skills.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
        },
        reservation: ReservationId::from(format!("x3-restart-{attempt}")),
        generation,
        state,
        last_runtime_envelope,
        current: true,
    };
    let launched = job(
        1,
        0,
        JobState::Launched(envelope.clone()),
        Some(envelope.clone()),
    );
    write::insert_job(&fixture.store, &launched).unwrap();
    assert_eq!(fixture.report().restart_lost_jobs, 0, "尚未重啟");

    // C8：daemon 先確認舊 instance 的 process tree 不在，再記錄新的 runtime instance。
    write::record_process_tree_exit(
        &fixture.store,
        &launched.r#ref,
        &before.runtime_instance_id,
        "runtime_instance_changed",
    )
    .unwrap();
    let after = write::record_runtime_instance(
        &fixture.store,
        RuntimeInstanceSource::Injected,
        "x3-epoch-after",
        now(),
    )
    .unwrap();
    assert_ne!(after.runtime_instance_id, before.runtime_instance_id);
    assert_eq!(fixture.report().restart_lost_jobs, 1);
    let text = fixture.output("text", true);
    assert!(
        text.contains("restart 丟 job：1") && text.contains("未交付"),
        "{text}"
    );

    // 反例：confirmed absent 後的新 attempt（generation +1）→ 0。
    write::insert_job(&fixture.store, &job(2, 1, JobState::Ready, None)).unwrap();
    let report = fixture.report();
    assert_eq!(report.restart_lost_jobs, 0);
    assert_eq!(report.target_identity_mismatches, 0);
}

/// 文字報表「量測附帶明細」小節的各列（到下一個標題為止）。
fn side_metric_rows(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|line| !line.starts_with("### 量測附帶明細"))
        .skip(1)
        .take_while(|line| !line.starts_with('#'))
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// F-RPT10（§7.3 第 5 點）：附錄逐列列出各 provider 的限流次數與 retry_after 累計（含 github）、暫停秒數（依原因）、
/// 錯誤換訂閱、憑證失效與主機 load；只量測、不判定。`--cohort` 沒有 watch.jsonl 來源，load 寫無資料、不當 0。
#[test]
fn m5_rpt10_throttle_suspension_and_side_metrics_in_appendix() {
    use thala_domain::agent::HarnessKind;
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::{JobId, ReservationId, StageId};
    use thala_domain::job::{
        CredentialGrantId, CredentialGrantStateKind, FailureClass, InputManifest, Job, JobOutcome,
        JobRef, JobResult, JobResultBinding, JobState, Shell,
    };
    use thala_domain::resource::{AvailabilityDecision, FallbackSkipRecord, FallbackTrace};
    use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::trial::{ProviderKind, ProviderThrottleRecord, SuspensionCauseKind};

    let fixture = Fixture::new();
    let workflow = workflow();
    let record = fixture.submission("rpt10", "12", &workflow);
    fixture.submit(&record, &workflow);

    // 來源可讀但沒有事件 → 各列為 0；load 沒有來源 → 無資料（反例：漏列或把無資料當 0）。
    let empty = side_metric_rows(&fixture.output("text", true));
    for expected in [
        "- provider 限流：0 次",
        "- 暫停總秒數：0（0 段，進行中 0 段）",
        "- 錯誤換訂閱（job_selection_traces 中依 quota 判定的 skip）：0 次",
        "- 憑證失效：attempt 內憑證更新 0 次；登入失效 0 次",
        "- 主機 load 取樣：無資料（--cohort 不讀 watch.jsonl）",
    ] {
        assert!(
            empty.iter().any(|row| row == expected),
            "{expected}: {empty:?}"
        );
    }

    let throttle = |provider, observed_unix, retry_after_secs| {
        write::record_provider_throttle(
            &fixture.store,
            &ProviderThrottleRecord {
                id: String::new(),
                provider,
                observed_unix,
                retry_after_secs,
                job: None,
            },
        )
        .unwrap();
    };
    throttle(ProviderKind::Anthropic, now() - 100, Some(30));
    throttle(ProviderKind::Github, now() - 90, None);
    // 反例：凍結安裝（unix 500）之前的限流不屬於 cohort 期間。
    throttle(ProviderKind::Anthropic, 100, Some(45));
    let span = write::start_suspension(
        &fixture.store,
        SuspensionCauseKind::ProviderThrottle,
        "限流冷卻累計",
        1_000,
    )
    .unwrap();
    write::end_suspension(&fixture.store, &span, "冷卻結束", None, 1_600).unwrap();

    let skills = SkillListSnapshot {
        entries: vec![SkillListEntry {
            name: "rpt10".into(),
            description: "side metrics fixture".into(),
            digest: Digest::of("skill:rpt10"),
            validation: SkillValidation::Valid,
        }],
        scanned_seq: Seq(1),
        source: None,
    };
    write::insert_snapshot(
        &fixture.store,
        &Snapshot::new(
            SnapshotKind::SkillList,
            Seq(1),
            SnapshotBody::SkillList(skills.clone()),
        )
        .unwrap(),
    )
    .unwrap();
    let model = AgentModel {
        harness: "claude".into(),
        model: "haiku".into(),
    };
    let job = |attempt| Job {
        r#ref: JobRef {
            job: JobId::from("rpt10-builder"),
            attempt,
        },
        claim: record.claim.clone(),
        stage: StageId::from("build"),
        persona: thala_domain::persona::Persona::Builder,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: Digest([6; 32]),
        input: InputManifest {
            child_inputs: Default::default(),
            skill_list_digest: skills.list_digest(),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
        },
        reservation: ReservationId::from(format!("rpt10-{attempt}")),
        generation: attempt - 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: None,
        current: true,
    };
    let skip = |subscription: &str, decision| FallbackSkipRecord {
        agent_model: model.clone(),
        subscription: subscription.into(),
        decision,
        effective_weekly_remaining_pct: Some(5),
        reset_unix: None,
    };
    for (attempt, failure, refreshed) in [
        (1, FailureClass::Auth, true),
        // 反例：非 auth 失敗與未更新的授予不算憑證失效。
        (2, FailureClass::RateLimited, false),
    ] {
        let job = job(attempt);
        write::insert_job(&fixture.store, &job).unwrap();
        let grant = CredentialGrantId(format!("rpt10-grant-{attempt}"));
        write::create_credential_grant(
            &fixture.store,
            &grant,
            &job.r#ref,
            HarnessKind::Claude,
            &[".claude/fixture.json".to_owned()],
        )
        .unwrap();
        write::transition_credential_grant(
            &fixture.store,
            &grant,
            CredentialGrantStateKind::Revoked,
            Some(refreshed),
        )
        .unwrap();
        let result_seq: u64 = fixture
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        write::accept_job_result(
            &fixture.store,
            &job,
            &JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: Digest([7; 32]),
                    runtime_instance_id: "rpt10-runtime".into(),
                    resolved_agent_model: model.clone(),
                    actual_build: None,
                },
                outcome: JobOutcome::Failed(failure),
                used_skills: Vec::new(),
                result_seq: Seq(result_seq),
                terminal_exit: None,
            },
        )
        .unwrap();
    }
    // 依 quota 判定的 skip 計 2；waiting 與 doctor 不可用不是換訂閱（反例）。
    write::record_job_selection_trace(
        &fixture.store,
        &job(1).r#ref,
        &FallbackTrace {
            candidates: Vec::new(),
            excluded: Vec::new(),
            reason: None,
            skipped: vec![
                skip("weekly-low", AvailabilityDecision::SkipToNext),
                skip("five-hour", AvailabilityDecision::TemporarilyUnavailable),
                skip("logged-out", AvailabilityDecision::UnavailableDoctor),
                skip(
                    "rate-limited",
                    AvailabilityDecision::WaitingOnly {
                        retry_after_secs: Some(30),
                    },
                ),
            ],
            selected: None,
            entered_api: false,
            api_budget_remaining: None,
            api_estimate: None,
            refusal: None,
            tier: None,
            quota_gate_notes: Vec::new(),
            scheduling: None,
        },
    )
    .unwrap();

    let report = fixture.report();
    assert_eq!(report.throttle_events, 2, "cohort 期間的兩筆（含 github）");
    assert_eq!(report.suspended_secs_total, 600);
    let rows = side_metric_rows(&fixture.output("text", true));
    for expected in [
        "- provider 限流：2 次",
        "  - anthropic：1 次，retry_after 累計 30 秒，未附 retry_after 0 次",
        "  - github：1 次，retry_after 累計 0 秒，未附 retry_after 1 次",
        "- 暫停總秒數：600（1 段，進行中 0 段）",
        "  - provider_throttle：600 秒",
        "- 錯誤換訂閱（job_selection_traces 中依 quota 判定的 skip）：2 次",
        "- 憑證失效：attempt 內憑證更新 1 次；登入失效 1 次",
        "- 主機 load 取樣：無資料（--cohort 不讀 watch.jsonl）",
    ] {
        assert!(
            rows.iter().any(|row| row == expected),
            "{expected}: {rows:?}"
        );
    }
    assert_eq!(rows.len(), 8, "{rows:?}");
}

#[cfg(test)]
mod x7_report_fixture_tests {
    use super::*;
    use thala_daemon::cli_m5::report::x7::{x7_summary, X7DirectionKind};
    use thala_domain::measurement::{CohortItemView, ControlSampleRecord, NormalizedCostRecord};

    #[allow(clippy::too_many_arguments)]
    fn x7_item(
        issue: &str,
        outcome: &str,
        raw_wall_secs: u64,
        first_review_pass: bool,
        rework_attempts: u32,
        counted_interventions: u32,
        cost_micros: u64,
        unpriced_jobs: u32,
    ) -> CohortItemView {
        serde_json::from_value(serde_json::json!({
            "item": {"repo": "owner/repo", "issue": issue},
            "claims": [],
            "child_claims": [],
            "outcome": outcome,
            "first_claim_outcome": outcome,
            "reopen_count": 0,
            "clocks": [],
            "raw_wall_secs": raw_wall_secs,
            "adjusted_wall_secs": raw_wall_secs,
            "interventions": [],
            "counted_interventions": counted_interventions,
            "distinct_counted_kinds": 0,
            "first_review_pass": first_review_pass,
            "review_rounds": 0,
            "rework_attempts": rework_attempts,
            "cost": {"micros": cost_micros, "estimated_jobs": 0, "unpriced_jobs": unpriced_jobs},
            "regression_found": null
        }))
        .unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn x7_control(
        issue: &str,
        started_unix: u64,
        finished_unix: u64,
        scratch_merged: bool,
        first_review_passed: bool,
        rework_rounds: u32,
        interventions: u32,
        cost_micros: u64,
    ) -> (ControlSampleRecord, NormalizedCostRecord) {
        (
            serde_json::from_value(serde_json::json!({
                "pair": {"repo": "owner/repo", "issue": issue},
                "control_issue": 10,
                "arm": "direct_subagent",
                "agent_model": {"harness": "claude", "model": "haiku"},
                "reviewer": {"harness": "claude", "model": "haiku"},
                "usage_source": "harness_events",
                "raw_usage_digest": "abc",
                "size_bucket": "small",
                "harness_version": "v1",
                "image_id": "img",
                "base_commit": "a".repeat(40),
                "started_unix": started_unix,
                "finished_unix": finished_unix,
                "input_tokens": 1,
                "output_tokens": 1,
                "cache_read_tokens": 0,
                "cache_write_tokens": 0,
                "requests": 1,
                "first_review_passed": first_review_passed,
                "mergeable": true,
                "integration_gate_passed": true,
                "scratch_merged": scratch_merged,
                "regression_found": null,
                "rework_rounds": rework_rounds,
                "interventions": interventions,
                "load_avg_start_milli": 0,
                "notes": ""
            }))
            .unwrap(),
            NormalizedCostRecord {
                micros: cost_micros,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
        )
    }

    #[test]
    fn x7_cost_ratio_threshold_and_m6_strict_flag() {
        let freeze = sample_freeze("owner/repo");
        let summary = x7_summary(
            &[x7_item("9", "merged", 120, true, 1, 2, 1_400, 0)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, Some(1_400));
        assert!(summary.cost_side_passed);
        assert!(!summary.m6_target_met);
        assert!(summary.text.contains("未達 M6 <1.0"), "{}", summary.text);

        let summary = x7_summary(
            &[x7_item("9", "merged", 120, true, 1, 2, 1_600, 0)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, Some(1_600));
        assert!(!summary.cost_side_passed);
    }

    #[test]
    fn x7_unpriced_model_blocks_cost_side() {
        let freeze = sample_freeze("owner/repo");
        let summary = x7_summary(
            &[x7_item("9", "merged", 120, true, 1, 2, 2_000, 1)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.cost_ratio_milli, None);
        assert!(summary.text.contains("成本面不可判"), "{}", summary.text);
    }

    #[test]
    fn m5_jpv11_report_lists_judgment_provider_cost() {
        let freeze = sample_freeze("owner/repo");
        let summary = x7_summary(
            &[x7_item("9", "merged", 120, true, 1, 2, 1_400, 0)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            250,
        );
        assert_eq!(summary.judgment_provider_cost_micros, 250);
        assert_eq!(summary.cost_ratio_milli, Some(1_400));
        assert_eq!(summary.cost_ratio_with_judgment_milli, Some(1_650));
    }

    #[test]
    fn x7_withdrawn_counts_as_merge_failure() {
        let freeze = sample_freeze("owner/repo");
        let summary = x7_summary(
            &[x7_item("9", "withdrawn", 120, false, 3, 2, 1_000, 0)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.completion, X7DirectionKind::Worse);
    }

    #[test]
    fn x7_quality_dimensions_reported_separately_without_total() {
        let freeze = sample_freeze("owner/repo");
        let summary = x7_summary(
            &[x7_item("9", "merged", 120, false, 3, 2, 1_500, 0)],
            &[x7_control("9", 100, 200, true, true, 2, 1, 1_000)],
            &freeze,
            0,
        );
        assert_eq!(summary.quality_dimensions.len(), 3);
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "first_review_passed"));
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "regression_found"));
        assert!(summary
            .quality_dimensions
            .iter()
            .any(|dimension| dimension.name == "rework_rounds"));
    }

    #[test]
    fn x7_pairs_below_min_marks_missing_evidence() {
        let mut freeze = sample_freeze("owner/repo");
        freeze.min_cohort_items = 5;
        let items = [
            x7_item("9", "merged", 120, true, 1, 2, 1_200, 0),
            x7_item("10", "merged", 110, true, 1, 1, 1_100, 0),
            x7_item("11", "merged", 130, false, 2, 3, 1_300, 0),
            x7_item("12", "merged", 140, false, 2, 4, 1_400, 0),
        ];
        let control = [
            x7_control("9", 100, 200, true, true, 2, 1, 1_000),
            x7_control("10", 100, 200, true, true, 2, 1, 1_000),
            x7_control("11", 100, 200, true, true, 2, 1, 1_000),
            x7_control("12", 100, 200, true, true, 2, 1, 1_000),
        ];
        let summary = x7_summary(&items, &control, &freeze, 0);
        assert!(summary.missing_evidence);
        assert!(
            summary.text.contains("實作完成、缺實證"),
            "{}",
            summary.text
        );
    }
}

/// WP6-12 bypass audit（§7.5 第二列、§8.5；F-BYP1～F-BYP4、F-BYP6）：tempdir 內 bare repo 當 origin
/// （扮演 GitHub 的 trial 分支）、受管 repo 為其 clone；merge_intents 只經 store API 寫入。
mod bypass_audit_fixture_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use thala_domain::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationKind, GitOperationResult,
    };
    use thala_domain::ids::{CommitId, OperationId, TreeId, WorkDiffId};
    use thala_domain::measurement::{finalize_blockers, MergeBypassVerdict};
    use thala_domain::merge_queue::MergeIntentRecord;
    use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};

    const TRIAL: &str = "refs/heads/m5-trial";

    /// `origin.git`（bare）與其 clone `managed`（受管 repo）；commit 一律以 plumbing 建立，不動 checkout。
    struct TrialRepos {
        dir: TempDir,
        base: String,
    }

    impl TrialRepos {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("empty-gitconfig"), b"").unwrap();
            let mut repos = Self {
                dir,
                base: String::new(),
            };
            let (origin, managed) = (repos.origin(), repos.managed());
            repos.git(repos.dir.path(), &["init", "--bare", path_text(&origin)]);
            repos.git(
                repos.dir.path(),
                &["clone", path_text(&origin), path_text(&managed)],
            );
            repos.base = repos.commit(&managed, &[], "base");
            repos.git(&managed, &["update-ref", TRIAL, &repos.base]);
            repos.push(TRIAL);
            repos
        }

        fn origin(&self) -> PathBuf {
            self.dir.path().join("origin.git")
        }

        fn managed(&self) -> PathBuf {
            self.dir.path().join("managed")
        }

        /// 測試自己的 git：不讀使用者的全域或系統設定。
        fn git(&self, repo: &Path, args: &[&str]) -> String {
            let output = Command::new("git")
                .current_dir(repo)
                .args(["-c", "init.defaultBranch=main"])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", self.dir.path().join("empty-gitconfig"))
                .env("HOME", self.dir.path())
                .env("XDG_CONFIG_HOME", self.dir.path())
                .env("GIT_AUTHOR_NAME", "Thala Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
                .env("GIT_COMMITTER_NAME", "Thala Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        }

        fn commit(&self, repo: &Path, parents: &[&str], message: &str) -> String {
            let tree = self.git(repo, &["mktree"]);
            let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
            for parent in parents {
                args.extend(["-p", parent]);
            }
            self.git(repo, &args)
        }

        fn tip(&self, repo: &Path, reference: &str) -> String {
            self.git(repo, &["rev-parse", reference])
        }

        /// 受管 repo 上一次 Thala merge 的形狀（`--no-ff`：feature commit 不在 first-parent 鏈上）；
        /// 回傳 (merge 前的 trial tip, merge 結果 commit)。
        fn thala_merge(&self, name: &str) -> (String, String) {
            let managed = self.managed();
            let old = self.tip(&managed, TRIAL);
            let feature = self.commit(&managed, &[&old], &format!("feature {name}"));
            let merged = self.commit(&managed, &[&old, &feature], &format!("Thala merge {name}"));
            self.git(&managed, &["update-ref", TRIAL, &merged, &old]);
            (old, merged)
        }

        /// host 端把受管 repo 的 ref 原樣（fast-forward）推到 origin。
        fn push(&self, reference: &str) {
            self.git(
                &self.managed(),
                &["push", "origin", &format!("{reference}:{reference}")],
            );
        }

        fn audit_refs(&self) -> String {
            self.git(&self.managed(), &["for-each-ref", "refs/thala/audit/"])
        }

        /// Simulate the authorized host step: copy the fetched trial tip into its audit ref.
        fn host_audit_ref(&self, sequence: u64) -> String {
            let reference = format!("refs/thala/audit/{sequence}");
            self.git(
                &self.managed(),
                &[
                    "fetch",
                    "--no-tags",
                    "origin",
                    &format!("{TRIAL}:{reference}"),
                ],
            );
            reference
        }
    }

    fn path_text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    fn facts_seq(fixture: &Fixture) -> u64 {
        fixture
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    impl Fixture {
        /// 凍結的 base_commit 取 origin 上 trial 分支的起點，受管 repo 指向 `repos.managed()`。
        fn for_trial(repos: &TrialRepos) -> Self {
            let fixture = Self::with_freeze(|freeze| freeze.base_commit = repos.base.clone());
            let path = fixture.root.path().join("config.json");
            let mut config: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            config["repo_dir"] = serde_json::json!(repos.managed());
            fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
            let workflow = workflow();
            fixture.submit(&fixture.submission("trial-a", "12", &workflow), &workflow);
            let tip = thala_domain::snapshot::Snapshot::new(
                thala_domain::snapshot::SnapshotKind::GitTargetTip,
                Seq(1),
                thala_domain::snapshot::SnapshotBody::GitTargetTip(TargetTip {
                    repo: thala_domain::ids::RepoId::from(fixture.freeze.target_repo.clone()),
                    branch: thala_domain::ids::BranchName::from(
                        fixture.freeze.trial_branch.clone(),
                    ),
                    commit: CommitId::from(repos.base.clone()),
                }),
            )
            .unwrap();
            write::insert_snapshot(&fixture.store, &tip).unwrap();
            fixture
        }

        /// 以 store API 寫一次 Thala merge：candidate → FormShipCandidate 結果（含 ship candidate）
        /// → merge 操作 → merge intent（planned_commit＝受管 repo 的 merge 結果 commit）。
        fn record_thala_merge(&self, claim: &str, name: &str, old: &str, planned: &str) {
            let claim_id = ClaimId::from(claim);
            let facts = facts::load_claim_facts(&self.store, &claim_id).unwrap();
            let candidate = Candidate::new(
                claim_id.clone(),
                CandidateIdentity::Git {
                    tree: TreeId::from(format!("{name}-source-tree")),
                    base: CommitId::from(old),
                    work_diff: WorkDiffId::from(format!("{name}-diff")),
                },
                facts.spec.version,
                Lineage {
                    parent: None,
                    origin: CandidateOrigin::Imported,
                },
                None,
            );
            write::insert_candidate(&self.store, &candidate).unwrap();
            let target = TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from(old),
            };
            let seq = facts_seq(self);
            let ship = ShipCandidate::new(
                claim_id.clone(),
                candidate.id.clone(),
                target.clone(),
                MergeStrategy::MergeCommit,
                TreeId::from(format!("{name}-result-tree")),
                None,
                Seq(seq),
            );
            let source = CommitId::from(format!("{name}-source"));
            let form = GitOperation {
                id: OperationId::from(format!("{name}-form")),
                claim: claim_id.clone(),
                kind: GitOperationKind::FormShipCandidate,
                expected_source: Some(source.clone()),
                expected_target: Some(target.clone()),
                strategy: Some(MergeStrategy::MergeCommit),
                expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
                ship_candidate: None,
                candidate: Some(candidate.id.clone()),
                child_candidate: None,
                requested_seq: Seq(seq),
                result: None,
            };
            write::insert_git_operation(&self.store, &form).unwrap();
            write::record_git_operation_result_with_ship_candidate(
                &self.store,
                &form.id,
                &GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: Some(ship.id.clone()),
                    pr_number: None,
                    resync: None,
                    archive: None,
                    completed_seq: Seq(seq + 1),
                },
                Some(&ship),
            )
            .unwrap();
            let merge = GitOperation {
                id: OperationId::from(format!("{name}-merge")),
                kind: GitOperationKind::Merge,
                ship_candidate: Some(ship.id.clone()),
                candidate: None,
                requested_seq: Seq(seq + 2),
                ..form
            };
            write::insert_git_operation(&self.store, &merge).unwrap();
            write::record_merge_intent(
                &self.store,
                &MergeIntentRecord {
                    operation: merge.id,
                    planned_commit: CommitId::from(planned),
                    planned_tree: ship.result_tree,
                    expected_old: CommitId::from(old),
                    strategy: MergeStrategy::MergeCommit,
                    created_seq: Seq(seq + 3),
                },
            )
            .unwrap();
        }

        fn bypass_run(&self, target_ref: Option<&str>) -> Output {
            self.bypass_command(target_ref).output().unwrap()
        }

        /// `thala report --cohort --bypass-audit`；report 自己跑 git，只帶 PATH 與暫存目錄。
        fn bypass_command(&self, target_ref: Option<&str>) -> Command {
            let temp = self.root.path().join("tmp");
            fs::create_dir_all(&temp).unwrap();
            let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
            command
                .env_clear()
                .env("HOME", self.root.path())
                .env("USERPROFILE", self.root.path())
                .env("TMPDIR", &temp)
                .env("TMP", &temp)
                .env("TEMP", &temp);
            if let Some(path) = std::env::var_os("PATH") {
                command.env("PATH", path);
            }
            #[cfg(windows)]
            if let Some(system_root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", system_root);
            }
            command
                .current_dir(self.root.path())
                .arg("--config")
                .arg(self.root.path().join("config.json"))
                .args([
                    "report",
                    "--cohort",
                    "--format",
                    "json",
                    "--forge-wait-secs",
                    "0",
                    "--bypass-audit",
                ]);
            if let Some(target_ref) = target_ref {
                command.args(["--target-ref", target_ref]);
            }
            command
        }

        fn bypass_report(&self) -> CohortReportView {
            self.bypass_report_for("m5-trial")
        }

        fn bypass_report_for(&self, target_ref: &str) -> CohortReportView {
            let before = facts_seq(self);
            let output = self.bypass_run(Some(target_ref));
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(before, facts_seq(self), "bypass audit must not write facts");
            serde_json::from_slice(&output.stdout).unwrap()
        }
    }

    fn blocks_on_bypass(fixture: &Fixture, report: &CohortReportView) -> bool {
        finalize_blockers(report, &fixture.freeze, now())
            .iter()
            .any(|blocker| blocker.starts_with("(m)"))
    }

    /// F-BYP1：trial 鏈上每個 commit 都是 merge_intents 結果 → Clean；只數 first-parent 鏈
    /// （feature commit 不是 merge 結果、也不在鏈上，數進去就是誤判）。
    #[test]
    fn m5_byp1_audit_clean_when_every_commit_is_a_merge_intent_result() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        assert_eq!(
            fixture.bypass_report().bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 0 })
        );
        for name in ["first", "second"] {
            let (old, merged) = repos.thala_merge(name);
            fixture.record_thala_merge("trial-a", name, &old, &merged);
        }
        repos.push(TRIAL);
        let report = fixture.bypass_report();
        assert_eq!(
            report.bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 2 })
        );
        assert!(!blocks_on_bypass(&fixture, &report));
        // 沒跑 bypass audit 也不得當 Clean：報表欄為 None，定稿鎖 (m) 阻擋。
        let report = fixture.report();
        assert_eq!(report.bypass, None);
        assert!(blocks_on_bypass(&fixture, &report));
    }

    /// F-BYP2：host 將 trial tip 放入 audit ref 後，report 能偵測非 Thala first-parent commit。
    #[test]
    fn x3_merge_bypass_verdict_rejects_foreign_first_parent() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        repos.push(TRIAL);
        let origin = repos.origin();
        let manual = repos.commit(&origin, &[&merged], "manual push");
        repos.git(&origin, &["update-ref", TRIAL, &manual, &merged]);
        assert_eq!(repos.tip(&repos.managed(), TRIAL), merged);

        let audit_ref = repos.host_audit_ref(1);
        let report = fixture.bypass_report_for(&audit_ref);
        assert_eq!(
            report.bypass,
            Some(MergeBypassVerdict::Bypassed {
                foreign_commits: vec![manual.clone()]
            })
        );
        assert!(blocks_on_bypass(&fixture, &report));
        // 之後的 Thala merge 不會洗掉鏈上較早的手動 commit。
        let next = repos.commit(&origin, &[&manual], "Thala merge second");
        fixture.record_thala_merge("trial-a", "second", &manual, &next);
        repos.git(&origin, &["update-ref", TRIAL, &next, &manual]);
        repos.host_audit_ref(1);
        assert_eq!(
            fixture.bypass_report_for(&audit_ref).bypass,
            Some(MergeBypassVerdict::Bypassed {
                foreign_commits: vec![manual]
            })
        );
    }

    /// F-BYP3（host 邊界）：report 不建立或刪除 audit ref；host 負責清理暫存 ref。
    #[test]
    fn m5_byp3_audit_ref_deleted_and_counted_in_cleanup() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        repos.push(TRIAL);
        assert!(matches!(
            fixture.bypass_report().bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 1 })
        ));
        assert_eq!(repos.audit_refs(), "");

        let origin = repos.origin();
        let manual = repos.commit(&origin, &[&merged], "manual push");
        repos.git(&origin, &["update-ref", TRIAL, &manual, &merged]);
        let audit_ref = repos.host_audit_ref(1);
        assert!(matches!(
            fixture.bypass_report_for(&audit_ref).bypass,
            Some(MergeBypassVerdict::Bypassed { .. })
        ));
        assert!(repos.audit_refs().contains(&audit_ref));
        repos.git(&repos.managed(), &["update-ref", "-d", &audit_ref]);
        assert_eq!(repos.audit_refs(), "");

        repos.git(&repos.managed(), &["update-ref", "-d", TRIAL]);
        assert_eq!(
            fixture.bypass_report().bypass,
            Some(MergeBypassVerdict::TargetUnreadable)
        );
        assert_eq!(repos.audit_refs(), "");
    }

    /// F-BYP4：local trial ref 或 host audit ref 不存在 → TargetUnreadable，定稿鎖 (m) 阻擋。
    #[test]
    fn m5_byp4_target_unreadable_is_not_clean() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        repos.push(TRIAL);
        repos.git(&repos.managed(), &["update-ref", "-d", TRIAL]);
        let report = fixture.bypass_report();
        assert_eq!(report.bypass, Some(MergeBypassVerdict::TargetUnreadable));
        assert!(blocks_on_bypass(&fixture, &report));

        repos.git(&repos.managed(), &["remote", "remove", "origin"]);
        let report = fixture.bypass_report_for("refs/thala/audit/1");
        assert_eq!(report.bypass, Some(MergeBypassVerdict::TargetUnreadable));
        assert!(blocks_on_bypass(&fixture, &report));
        assert_eq!(repos.audit_refs(), "");
    }

    /// Host-fetched audit refs are the container's only input for bypass history; report must not
    /// depend on an origin remote being configured or reachable.
    #[test]
    fn m5_bypass_audit_reads_host_fetched_ref_without_remote_access() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        let managed = repos.managed();
        repos.git(&managed, &["update-ref", "refs/thala/audit/1", &merged]);
        repos.git(&managed, &["remote", "remove", "origin"]);

        let output = fixture.bypass_run(Some("refs/thala/audit/1"));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: CohortReportView = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report.bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 1 })
        );
    }

    /// An allowed but absent host audit ref is unreadable, even when the frozen local trial ref exists.
    #[test]
    fn m5_bypass_audit_missing_host_ref_fails_closed() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);

        let output = fixture.bypass_run(Some("refs/thala/audit/2"));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: CohortReportView = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.bypass, Some(MergeBypassVerdict::TargetUnreadable));
    }

    /// F-BYP6：證據 commit 在獨立的 evidence 分支 → trial 鏈全為 merge 結果、Clean；
    /// 把同一個證據 commit 推進 trial → Bypassed。
    #[test]
    fn m5_byp6_trial_branch_contains_only_thala_merges_evidence_on_separate_branch() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        let managed = repos.managed();
        let evidence = repos.commit(&managed, &[&merged], "m5 evidence");
        repos.git(
            &managed,
            &["update-ref", "refs/heads/m5-evidence", &evidence],
        );
        repos.push(TRIAL);
        repos.push("refs/heads/m5-evidence");
        assert_eq!(
            fixture.bypass_report().bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 1 })
        );

        repos.git(&managed, &["update-ref", TRIAL, &evidence, &merged]);
        repos.push(TRIAL);
        let report = fixture.bypass_report();
        assert_eq!(
            report.bypass,
            Some(MergeBypassVerdict::Bypassed {
                foreign_commits: vec![evidence]
            })
        );
        assert!(blocks_on_bypass(&fixture, &report));
    }

    /// report 對 host audit ref 只讀；即使 git wrapper 拒絕刪除，稽核仍成功且 ref 保留。
    #[cfg(unix)]
    #[test]
    fn m5_report_bypass_delete_failure_keeps_verdict_and_reports() {
        use std::os::unix::fs::PermissionsExt;
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        let (old, merged) = repos.thala_merge("first");
        fixture.record_thala_merge("trial-a", "first", &old, &merged);
        repos.push(TRIAL);
        let audit_ref = repos.host_audit_ref(1);
        let git = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        assert!(git.status.success());
        let wrapper = repos.dir.path().join("git-no-delete");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \" $* \" in *\" update-ref -d \"*) exit 1;; esac\nexec '{}' \"$@\"\n",
                String::from_utf8(git.stdout).unwrap().trim()
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let output = fixture
            .bypass_command(Some(&audit_ref))
            .env("THALA_GIT_BIN", &wrapper)
            .output()
            .unwrap();
        assert!(output.status.success());
        let report: CohortReportView = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report.bypass,
            Some(MergeBypassVerdict::Clean { checked_commits: 1 })
        );
        let residual = repos.audit_refs();
        assert!(
            residual.starts_with(&merged) && residual.contains(&audit_ref),
            "{residual}"
        );
    }

    /// `--target-ref` 只接受凍結的 trial_branch：inject／evidence 分支 → REFUSED，不 fetch、不寫任何列。
    #[test]
    fn m5_report_bypass_target_ref_must_be_trial_branch() {
        let repos = TrialRepos::new();
        let fixture = Fixture::for_trial(&repos);
        // 登記時排入的讀回請求先服務掉，否則 report 會沿用它、看不出 REFUSED 之前是否已寫入。
        let intervention =
            fixture.break_glass(None, InterventionSourceKind::MainAgentDeclared, now());
        let issue = fixture.follow_up(&intervention, "42");
        fixture.forge_response(&issue, ForgeResponseKind::NotFound, None, now());
        let requests = facts::load_forge_refresh_requests(&fixture.store, false)
            .unwrap()
            .len();
        let before = facts_seq(&fixture);
        for target_ref in ["m5-inject", "m5-evidence", "refs/heads/m5-trial"] {
            let output = fixture.bypass_run(Some(target_ref));
            assert_eq!(output.status.code(), Some(3), "{target_ref}");
            assert!(output.stdout.is_empty(), "{target_ref}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("REFUSED"),
                "{target_ref}"
            );
        }
        let output = fixture.bypass_run(None);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(before, facts_seq(&fixture));
        assert_eq!(
            facts::load_forge_refresh_requests(&fixture.store, false)
                .unwrap()
                .len(),
            requests
        );
        assert_eq!(repos.audit_refs(), "");
        assert_eq!(
            repos.git(&repos.managed(), &["for-each-ref", "--format=%(refname)"]),
            "refs/heads/m5-trial\nrefs/remotes/origin/m5-trial"
        );
        // 對照：凍結的 trial 分支才會走到唯一的寫入例外（follow-up 讀回請求）。
        assert!(fixture.bypass_run(Some("m5-trial")).status.success());
        assert_eq!(
            facts::load_forge_refresh_requests(&fixture.store, false)
                .unwrap()
                .len(),
            requests + 1
        );
    }
}

mod signoff_fixture_tests {
    use super::*;
    use std::path::Path;
    use thala_daemon::cli_m5::report::signoffs::{author_gaps, withdrawal_blocker};
    use thala_daemon::cli_m5::report::x7::{x7_summary, X7DirectionKind};
    use thala_domain::measurement::{
        finalize_blockers, CohortIssueEventKind, CohortOutcomeKind, ControlSampleRecord,
        NormalizedCostRecord, OwnerSignoffRecord,
    };
    use thala_domain::trial::SuspensionCauseKind;

    const OWNER: &str = "owner@example.invalid";
    const AGENT: &str = "agent@example.invalid";

    fn signoff(id: &str, subject: &str, subject_ref: &str) -> serde_json::Value {
        serde_json::json!({
            "signoff_id": id,
            "subject": subject,
            "subject_ref": subject_ref,
            "note": "owner batch",
            "signed_date": "2026-10-28"
        })
    }

    impl Fixture {
        /// 以 `--signoffs` 跑 cohort 報表（None＝不帶簽註檔）；缺簽不得讓 --cohort 失敗。
        fn signoff_output(&self, format: &str, signoffs: Option<&serde_json::Value>) -> String {
            let before = facts_seq(self);
            let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
            command
                .env_clear()
                .env("HOME", self.root.path())
                .env("USERPROFILE", self.root.path());
            // Windows has no Unix default executable search path after env_clear.
            #[cfg(windows)]
            if let Some(path) = std::env::var_os("PATH") {
                command.env("PATH", path);
            }
            #[cfg(windows)]
            if let Some(system_root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", system_root);
            }
            command
                .current_dir(self.root.path())
                .arg("--config")
                .arg(self.root.path().join("config.json"))
                .args([
                    "report",
                    "--cohort",
                    "--forge-wait-secs",
                    "0",
                    "--format",
                    format,
                ]);
            if let Some(records) = signoffs {
                let path = self.root.path().join("signoffs.json");
                fs::write(&path, serde_json::to_vec_pretty(records).unwrap()).unwrap();
                command.arg("--signoffs").arg(path);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(before, facts_seq(self), "report must not write facts");
            String::from_utf8(output.stdout).unwrap()
        }

        fn signoff_report(&self, signoffs: Option<&serde_json::Value>) -> CohortReportView {
            serde_json::from_str(&self.signoff_output("json", signoffs)).unwrap()
        }

        fn set_owner_git_identities(&self, identities: &[&str]) {
            let path = self.root.path().join("config.json");
            let mut config: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            config["owner_git_identities"] = serde_json::json!(identities);
            fs::write(path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
        }
    }

    fn facts_seq(fixture: &Fixture) -> u64 {
        fixture
            .store
            .query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn scratch_merged_control(issue: &str) -> (ControlSampleRecord, NormalizedCostRecord) {
        (
            serde_json::from_value(serde_json::json!({
                "pair": {"repo": "owner/repo", "issue": issue},
                "control_issue": 10,
                "arm": "direct_subagent",
                "agent_model": {"harness": "claude", "model": "haiku"},
                "reviewer": {"harness": "claude", "model": "haiku"},
                "usage_source": "harness_events",
                "raw_usage_digest": "abc",
                "size_bucket": "small",
                "harness_version": "v1",
                "image_id": "img",
                "base_commit": "a".repeat(40),
                "started_unix": 100,
                "finished_unix": 200,
                "input_tokens": 1,
                "output_tokens": 1,
                "cache_read_tokens": 0,
                "cache_write_tokens": 0,
                "requests": 1,
                "first_review_passed": true,
                "mergeable": true,
                "integration_gate_passed": true,
                "scratch_merged": true,
                "regression_found": null,
                "rework_rounds": 0,
                "interventions": 0,
                "load_avg_start_milli": 0,
                "notes": ""
            }))
            .unwrap(),
            NormalizedCostRecord {
                micros: 1,
                estimated_jobs: 0,
                unpriced_jobs: 0,
            },
        )
    }

    /// F-RPT13：Withdrawn 缺 `Withdrawal` 簽註 → signoff_gaps、定稿 (o)(p) 阻擋；補簽後不在缺口，
    /// X7 完成度仍判失敗（反例：放行定稿或把撤回當成功）。
    #[test]
    fn m5_rpt13_withdrawn_without_signoff_blocks_finalize_and_fails_x7() {
        let fixture = Fixture::new();
        let workflow = workflow();
        fixture.submit(&fixture.submission("withdrawn", "12", &workflow), &workflow);
        write::cancel_claim(
            &fixture.store,
            &ClaimId::from("withdrawn"),
            "operator withdrew",
            i64::try_from(now()).unwrap(),
            60,
        )
        .unwrap();
        let standing = [
            signoff("so-2", "credential_scope", "vertex"),
            signoff("so-3", "branch_protection", "m5-trial"),
        ];

        let report = fixture.signoff_report(Some(&serde_json::json!(standing)));
        assert_eq!(report.items.len(), 1);
        assert_eq!(report.items[0].outcome, CohortOutcomeKind::Withdrawn);
        assert!(
            report
                .signoff_gaps
                .contains(&"withdrawal:owner/repo#12".to_owned()),
            "{:?}",
            report.signoff_gaps
        );
        let blockers = finalize_blockers(&report, &fixture.freeze, now());
        assert!(
            blockers.iter().any(|blocker| blocker.starts_with("(o)")
                && blocker.contains("withdrawal:owner/repo#12")),
            "{blockers:?}"
        );
        assert_eq!(
            withdrawal_blocker(&report).as_deref(),
            Some("(p) withdrawn_without_signoff=owner/repo#12")
        );
        assert!(!report.finalizable);

        let mut signed = vec![signoff("so-1", "withdrawal", "owner/repo#12")];
        signed.extend(standing);
        let report = fixture.signoff_report(Some(&serde_json::json!(signed)));
        // owner 身分來源尚未接上：簽註列一律 author_unverified（fail-closed），主題缺口已補齊。
        assert_eq!(
            report.signoff_gaps,
            [
                "author_unverified:so-1".to_string(),
                "author_unverified:so-2".to_string(),
                "author_unverified:so-3".to_string(),
                format!("measurement_routes:{}", fixture.freeze.freeze_digest)
            ]
        );
        assert_eq!(withdrawal_blocker(&report), None);
        assert_eq!(report.items[0].outcome, CohortOutcomeKind::Withdrawn);
        assert_eq!(report.merged_first_claim, 0);
        let summary = x7_summary(
            &report.items,
            &[scratch_merged_control("12")],
            &fixture.freeze,
            0,
        );
        assert_eq!(summary.pairs_used, 1);
        assert_eq!(summary.completion, X7DirectionKind::Worse);
    }

    /// WP6 review1 #2: a configured owner author validates a batched signoff for lock (o);
    /// an empty identity list leaves the same row unverified and blocks finalization.
    #[test]
    fn m5_report_owner_identity_controls_withdrawal_signoff_lock() {
        let fixture = Fixture::for_finalize();
        let workflow = workflow();
        fixture.submit(
            &fixture.submission("withdrawn-owner", "12", &workflow),
            &workflow,
        );
        write::cancel_claim(
            &fixture.store,
            &ClaimId::from("withdrawn-owner"),
            "operator withdrew",
            i64::try_from(now()).unwrap(),
            60,
        )
        .unwrap();

        let evidence = serde_json::json!([
            signoff("so-withdrawal", "withdrawal", "owner/repo#12"),
            signoff("so-branch", "branch_protection", "m5-trial"),
            signoff("so-credential", "credential_scope", "vertex"),
            signoff(
                "so-routes",
                "measurement_routes",
                &fixture.freeze.freeze_digest.to_string()
            ),
        ]);
        fs::write(fixture.root.path().join("empty-gitconfig"), b"").unwrap();
        git(fixture.root.path(), fixture.root.path(), OWNER, &["init"]);
        fs::write(
            fixture.root.path().join("signoffs.json"),
            serde_json::to_vec_pretty(&evidence).unwrap(),
        )
        .unwrap();
        git(
            fixture.root.path(),
            fixture.root.path(),
            OWNER,
            &["add", "signoffs.json"],
        );
        git(
            fixture.root.path(),
            fixture.root.path(),
            OWNER,
            &["commit", "-m", "owner signoff batch"],
        );

        fixture.set_owner_git_identities(&[OWNER]);
        let report = fixture.signoff_report(Some(&evidence));
        assert!(!report
            .signoff_gaps
            .iter()
            .any(|gap| gap.starts_with("author_unverified:")));
        assert!(
            !finalize_blockers(&report, &fixture.freeze, now())
                .iter()
                .any(|blocker| blocker.starts_with("(o)")),
            "signoff gaps: {:?}; blockers: {:?}",
            report.signoff_gaps,
            report.blockers
        );

        fixture.set_owner_git_identities(&[]);
        let report = fixture.signoff_report(Some(&evidence));
        assert_eq!(
            report.signoff_gaps,
            [
                "author_unverified:so-branch",
                "author_unverified:so-credential",
                "author_unverified:so-routes",
                "author_unverified:so-withdrawal"
            ]
        );
        assert!(finalize_blockers(&report, &fixture.freeze, now())
            .iter()
            .any(|blocker| blocker.starts_with("(o)")
                && blocker.contains("author_unverified:so-withdrawal")));
    }

    /// D-9：新切的專用 trial 分支（m5-trial）不要求 BranchProtection 簽註；既有分支要求，簽註齊全即補上。
    #[test]
    fn m5_report_d9_fresh_trial_branch_needs_no_branch_protection_signoff() {
        let fresh = Fixture::new();
        let report = fresh.signoff_report(Some(&serde_json::json!([])));
        assert!(
            !report
                .signoff_gaps
                .iter()
                .any(|gap| gap.starts_with("branch_protection:")),
            "{:?}",
            report.signoff_gaps
        );

        let existing = Fixture::with_freeze(|freeze| {
            freeze.trial_branch = "release".into();
        });
        let report = existing.signoff_report(Some(&serde_json::json!([])));
        assert!(
            report
                .signoff_gaps
                .contains(&"branch_protection:release".to_owned()),
            "{:?}",
            report.signoff_gaps
        );
    }

    /// m5-owner-51：缺簽只記待簽（pending_batch），--cohort 照常退出 0。CLI 帶的 signoff_id 只驗存在與
    /// 主題（引用不存在或主題不符即缺口），其餘以 subject_ref 對應；缺口 `<subject>:<ref>` 依字典序。
    #[test]
    fn m5_report_signoff_gaps_pending_batch_do_not_block_cohort() {
        let fixture = Fixture::with_freeze(|freeze| {
            freeze.route_version = RouteVersionKind::NoCopilot;
        });
        let workflow = workflow();
        let signed_lane = write::open_measurement_lane(
            &fixture.store,
            LaneKind::Coverage,
            "planned coverage",
            None,
            "so-1",
            now(),
        )
        .unwrap();
        let mislabelled_lane = write::open_measurement_lane(
            &fixture.store,
            LaneKind::Coverage,
            "unplanned coverage",
            None,
            "so-2",
            now(),
        )
        .unwrap();
        issue_event(&fixture, "12", CohortIssueEventKind::Skip);
        issue_event(&fixture, "13", CohortIssueEventKind::Skip);
        let unsigned_span = write::start_suspension(
            &fixture.store,
            SuspensionCauseKind::Manual,
            "manual pause",
            now(),
        )
        .unwrap();
        write::end_suspension(&fixture.store, &unsigned_span, "resume", None, now()).unwrap();
        let batch_span = write::start_suspension(
            &fixture.store,
            SuspensionCauseKind::Manual,
            "manual pause",
            now(),
        )
        .unwrap();
        write::end_suspension(&fixture.store, &batch_span, "resume", None, now()).unwrap();
        let dangling_span = write::start_suspension(
            &fixture.store,
            SuspensionCauseKind::Manual,
            "manual pause",
            now(),
        )
        .unwrap();
        write::end_suspension(
            &fixture.store,
            &dangling_span,
            "resume",
            Some("so-404"),
            now(),
        )
        .unwrap();
        let automatic = write::start_suspension(
            &fixture.store,
            SuspensionCauseKind::EnvelopeTrialUsage,
            "envelope",
            now(),
        )
        .unwrap();
        write::end_suspension(&fixture.store, &automatic, "refilled", None, now()).unwrap();
        fixture.submit(
            &fixture.submission("classified", "12", &workflow),
            &workflow,
        );
        write::record_intervention(
            &fixture.store,
            &InterventionRecord {
                id: String::new(),
                claim: Some(ClaimId::from("classified")),
                freeze: Some(fixture.freeze.freeze_digest),
                taxonomy_revision: TAXONOMY_REVISION.into(),
                kind: InterventionKind::Submission,
                source: InterventionSourceKind::ClassifiedFromOperatorAction,
                actions: BTreeSet::new(),
                detail: NonEmptyString::new("classified submission").unwrap(),
                decision: None,
                op_id: Some("op-7".into()),
                signoff: Some("so-7".into()),
                detection_key: None,
                occurred_unix: now() - 5,
                recorded_unix: now() - 5,
                recorded_seq: Seq(0),
            },
            None,
        )
        .unwrap();
        let detected = fixture.break_glass(None, InterventionSourceKind::DetectedByWitness, now());
        write::retract_intervention(
            &fixture.store,
            &detected.id,
            "so-8",
            "false positive",
            now(),
        )
        .unwrap();
        let records = serde_json::json!([
            signoff("so-1", "lane_open", "planned coverage lane"),
            signoff("so-2", "issue_skip", &mislabelled_lane.lane_id),
            signoff("signoff-12", "issue_skip", "owner/repo#12"),
            signoff("so-4", "manual_suspension", &batch_span),
            signoff("so-5", "manual_suspension", &dangling_span),
            signoff("so-6", "credential_scope", "vertex"),
            signoff("so-7", "witness_retraction", "op-7"),
            signoff("so-8", "witness_retraction", &detected.id),
        ]);

        let report = fixture.signoff_report(Some(&records));
        let mut expected: Vec<String> = [
            "signoff-12",
            "so-1",
            "so-2",
            "so-4",
            "so-5",
            "so-6",
            "so-7",
            "so-8",
        ]
        .iter()
        .map(|id| format!("author_unverified:{id}"))
        .collect();
        expected.extend([
            "copilot_route_waiver:copilot".to_owned(),
            "issue_skip:owner/repo#13".to_owned(),
            format!("lane_open:{}", mislabelled_lane.lane_id),
            format!("manual_suspension:{dangling_span}"),
            format!("manual_suspension:{unsigned_span}"),
            "not_counted_classification:op-7".to_owned(),
            format!("measurement_routes:{}", fixture.freeze.freeze_digest),
        ]);
        expected.sort();
        assert_eq!(report.signoff_gaps, expected);
        assert!(!report
            .signoff_gaps
            .iter()
            .any(|gap| gap.contains(&signed_lane.lane_id)
                || gap.contains(&batch_span)
                || gap.contains(&automatic)
                || gap.contains(&detected.id)));
        assert!(
            report
                .blockers
                .iter()
                .any(|blocker| blocker.starts_with("pending_batch")),
            "{:?}",
            report.blockers
        );
        assert!(!report.finalizable);
        assert!(finalize_blockers(&report, &fixture.freeze, now())
            .iter()
            .any(|blocker| blocker.starts_with("(o)")));
        let text = fixture.signoff_output("text", Some(&records));
        assert!(text.contains("pending_batch"), "{text}");
        assert!(text.contains("not_counted_classification:op-7"), "{text}");

        // 未帶簽註檔：CredentialScope 缺紀錄仍開跑；其他需簽對象仍列缺口。
        let report = fixture.signoff_report(None);
        assert!(report
            .signoff_gaps
            .contains(&format!("lane_open:{}", signed_lane.lane_id)));
        assert!(!report
            .signoff_gaps
            .contains(&"credential_scope:vertex".to_owned()));
        assert!(!report
            .signoff_gaps
            .iter()
            .any(|gap| gap.starts_with("author_unverified:")));

        // 有 CredentialScope 簽註時仍驗 subject_ref 形狀；vertex 以外的簽註不能滿足需求。
        let malformed_scope = serde_json::json!([signoff("so-9", "credential_scope", "copilot")]);
        let report = fixture.signoff_report(Some(&malformed_scope));
        assert!(
            report
                .signoff_gaps
                .contains(&"credential_scope:vertex".to_owned()),
            "已提供但形狀錯誤的 CredentialScope 應保留缺口：{:?}",
            report.signoff_gaps
        );
    }

    /// 測試自己的 git：不讀使用者的全域或系統設定；作者與 committer 由參數指定。
    fn git(home: &Path, repo: &Path, author: &str, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(repo)
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join("empty-gitconfig"))
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("GIT_AUTHOR_NAME", "Signer")
            .env("GIT_AUTHOR_EMAIL", author)
            .env("GIT_COMMITTER_NAME", "Signer")
            .env("GIT_COMMITTER_EMAIL", author)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// §5.10 第 1、3 點：只認 owner 身分 commit 加入的列。注入身分 A、列由身分 B commit → 缺口；
    /// 非 owner 改寫 owner 的列、未 commit 的列、未設定身分 → 一律缺口；身分值不寫入缺口字串。
    #[test]
    fn m5_report_signoff_by_non_owner_commit_is_gap() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join("empty-gitconfig"), b"").unwrap();
        let repo = home.path().join("evidence");
        fs::create_dir_all(repo.join("docs").join("m5-exit")).unwrap();
        git(home.path(), &repo, OWNER, &["init"]);
        let path = repo.join("docs").join("m5-exit").join("signoffs.json");
        let commit = |author: &str, rows: &[&serde_json::Value]| {
            fs::write(&path, serde_json::to_vec_pretty(rows).unwrap()).unwrap();
            git(
                home.path(),
                &repo,
                author,
                &["add", "docs/m5-exit/signoffs.json"],
            );
            git(home.path(), &repo, author, &["commit", "-m", "signoffs"]);
        };
        let records = |rows: &[&serde_json::Value]| -> Vec<OwnerSignoffRecord> {
            serde_json::from_value(serde_json::json!(rows)).unwrap()
        };
        let owners = [OWNER.to_owned()];
        let owner_row = signoff("so-1", "credential_scope", "vertex");
        let agent_row = signoff("so-2", "branch_protection", "m5-trial");

        commit(OWNER, &[&owner_row]);
        commit(AGENT, &[&owner_row, &agent_row]);
        let current = records(&[&owner_row, &agent_row]);
        assert_eq!(
            author_gaps(&path, &current, Some(&owners)),
            ["author_unverified:so-2"]
        );
        let all = ["author_unverified:so-1", "author_unverified:so-2"];
        assert_eq!(author_gaps(&path, &current, None), all);
        assert_eq!(author_gaps(&path, &current, Some(&[])), all);
        assert_eq!(
            author_gaps(&path, &current, Some(&[AGENT.to_owned()])),
            ["author_unverified:so-1"]
        );

        // 主 agent 改寫 owner 的列：內容已不是 owner 加入的那一列。
        let tampered = signoff("so-1", "credential_scope", "copilot");
        commit(AGENT, &[&tampered, &agent_row]);
        assert_eq!(
            author_gaps(&path, &records(&[&tampered, &agent_row]), Some(&owners)),
            all
        );

        // owner 以自己的 commit 改回原列 → 驗證；工作區未 commit 的新列 → 缺口。
        commit(OWNER, &[&owner_row, &agent_row]);
        let pending = signoff("so-3", "lane_open", "lane-1");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&[&owner_row, &agent_row, &pending]).unwrap(),
        )
        .unwrap();
        let gaps = author_gaps(
            &path,
            &records(&[&owner_row, &agent_row, &pending]),
            Some(&owners),
        );
        assert_eq!(gaps, ["author_unverified:so-2", "author_unverified:so-3"]);
        assert!(!gaps
            .iter()
            .any(|gap| gap.contains(OWNER) || gap.contains(AGENT)));

        // 不在 git 裡的簽註檔：讀不到作者 → 每列缺口。
        let loose = home.path().join("loose-signoffs.json");
        fs::write(&loose, serde_json::to_vec_pretty(&[&owner_row]).unwrap()).unwrap();
        assert_eq!(
            author_gaps(&loose, &records(&[&owner_row]), Some(&owners)),
            ["author_unverified:so-1"]
        );
    }
}

/// WP6-14：定稿鎖的報表外事實 (e)(l)(n)(r)(s)(u) 與 `--out` checkout 檢查（§7.2；F-RPT6、F-FRZ5、F-BYP7）。
mod finalize_fixture_tests {
    use super::*;
    use sha2::{Digest as _, Sha256};
    use thala_daemon::cli_m5::report::finalize::lock_blockers;
    use thala_daemon::cli_m5::report::output::{secret_scan, write_evidence};
    use thala_domain::capability::ShadowAuditView;
    use thala_domain::ids::JobId;
    use thala_domain::intervention::{JobCheckpointKind, WitnessMismatchKind, WitnessVerdict};
    use thala_domain::job::JobRef;
    use thala_domain::measurement::{
        CohortIssueEventKind, CohortIssueEventRecord, CohortOutcomeKind, ControlSampleRecord,
        IssueSkipReason, MeasurementLaneRecord, MergeBypassVerdict, ParallelWindowView,
    };

    /// 對照臂原始事件檔（claude stream-json 的 result 列），與 `control_sample()` 的用量相符。
    const RAW: &[u8] = b"{\"type\":\"result\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2,\"cache_read_input_tokens\":1,\"cache_creation_input_tokens\":0},\"num_turns\":1}\n";
    const RAW_PATH: &str = "control-group/raw/owner#repo#12.direct-subagent.jsonl";

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut text = String::new();
        for byte in Sha256::digest(bytes) {
            text.push_str(&format!("{byte:02x}"));
        }
        text
    }

    fn control_sample() -> ControlSampleRecord {
        serde_json::from_value(serde_json::json!({
            "pair": {"repo": "owner/repo", "issue": "12"},
            "control_issue": 20,
            "arm": "direct_subagent",
            "agent_model": {"harness": "claude", "model": "haiku"},
            "reviewer": {"harness": "claude", "model": "haiku"},
            "usage_source": "harness_events",
            "raw_usage_digest": sha256_hex(RAW),
            "size_bucket": "small",
            "harness_version": "v1",
            "image_id": "img",
            "base_commit": "a".repeat(40),
            "started_unix": 100,
            "finished_unix": 200,
            "input_tokens": 3,
            "output_tokens": 2,
            "cache_read_tokens": 1,
            "cache_write_tokens": 0,
            "requests": 1,
            "first_review_passed": true,
            "mergeable": true,
            "integration_gate_passed": true,
            "scratch_merged": true,
            "regression_found": false,
            "rework_rounds": 0,
            "interventions": 0,
            "load_avg_start_milli": 0,
            "notes": ""
        }))
        .unwrap()
    }

    fn shadow_pending() -> ShadowAuditView {
        serde_json::from_value(serde_json::json!({
            "point": "claim_or_skip",
            "decisions_total": 1,
            "inputs_recorded": 1,
            "missing_inputs": 0,
            "results_recorded": 0,
            "agreements": 0,
            "disagreements": 0,
            "unavailable": 0,
            "missing_results": {},
            "pending_results": 1,
            "pending_by_deferral": {},
            "inputs_dropped": 0,
            "expired_by_deferral": {},
            "provider_calls": 0,
            "provider_cost_micros": 0,
            "qualification_keys": []
        }))
        .unwrap()
    }

    /// 「全部通過」基準：5 個已結（Rejected）item、有效 ops stdin、out 檔照凍結寫出、checkout 在
    /// m5-evidence、最後一個 build 子集 PASS、一個原始檔 digest 相符的對照樣本。(j)(m) 仍由本測試組裝，
    /// 因並行視窗與 bypass 需要其他來源。
    fn passing_baseline(fixture: &Fixture, evidence: &Evidence) -> CohortReportView {
        baseline_with(fixture, evidence, AcceptanceFaults::default())
    }

    #[derive(Default)]
    struct AcceptanceFaults {
        reviewer: bool,
        no_samples: bool,
        leaked: bool,
        disjoint: bool,
        /// WP18-05：不寫該序號 job 的 AgentExited 探針（缺組合探針）。
        skip_after_probe: Option<usize>,
        /// WP18-09：`FullWithCodex` 下不產生 codex 路由的探針／egress 證據（缺 codex 組合證據）。
        without_codex: bool,
        /// WP18 修 #6：每路由另有較新的 job，但較新者 UID 全部相同（不構成互異組合）；只有舊 job 重疊且 UID 互異。
        stale_overlap: bool,
    }

    fn baseline_with(
        fixture: &Fixture,
        evidence: &Evidence,
        faults: AcceptanceFaults,
    ) -> CohortReportView {
        let workflow = workflow();
        for issue in 12..=16 {
            let record =
                fixture.submission(&format!("closed-{issue}"), &issue.to_string(), &workflow);
            fixture.submit(&record, &workflow);
            write::close_claim(
                &fixture.store,
                &record.claim,
                &Closure::Reject {
                    reason: NonEmptyString::new("rejected").unwrap(),
                    decided_by: DecisionId::from(format!("reject-{issue}")),
                },
                (now() - 4) as i64,
                0,
            )
            .unwrap();
        }
        let ops_input = ops_jsonl(&[("baseline-op", "exec submit", Some("fixed purpose"))]);
        let mut report = fixture.report_with_ops(Some(ops_input.as_bytes()));
        assert_eq!(report.items.len(), 5);
        assert!(report
            .items
            .iter()
            .all(|item| item.outcome == CohortOutcomeKind::Rejected));
        report.parallel_windows = vec![ParallelWindowView {
            repo: fixture.freeze.target_repo.clone(),
            start_unix: 100,
            // (q) 的重疊必須落在認證視窗內：視窗涵蓋 fixture 的實際 job 時間（now() 附近）。
            end_unix: now() + 1_900,
            claims: report
                .items
                .iter()
                .flat_map(|item| item.claims.clone())
                .collect(),
            min_concurrent_claims: 3,
            gap_tolerance_secs: 300,
            isolation_violations: 0,
            certified: true,
        }];
        report.bypass = Some(MergeBypassVerdict::Clean { checked_commits: 1 });
        report.signoff_gaps.clear();
        report.control = vec![control_sample()];
        evidence.write_bytes(RAW_PATH, RAW);
        evidence.rc_subset(report.build_cohorts.last().unwrap().build, true);
        trial_acceptance(fixture, evidence, &faults);
        report
    }

    fn with(base: &CohortReportView, edit: impl FnOnce(&mut CohortReportView)) -> CohortReportView {
        let mut report = base.clone();
        edit(&mut report);
        report
    }

    /// 合成探針／host evidence，只驗 report 消費端；root／Docker／真 harness 由 owner 驗收。
    fn trial_acceptance(fixture: &Fixture, evidence: &Evidence, faults: &AcceptanceFaults) {
        trial_acceptance_at(fixture, evidence, faults, now() - 8);
    }

    fn trial_acceptance_at(
        fixture: &Fixture,
        evidence: &Evidence,
        faults: &AcceptanceFaults,
        start: u64,
    ) {
        trial_acceptance_at_runtime(fixture, evidence, faults, start, "acceptance");
    }

    fn trial_acceptance_at_runtime(
        fixture: &Fixture,
        evidence: &Evidence,
        faults: &AcceptanceFaults,
        start: u64,
        runtime_instance_id: &str,
    ) {
        use thala_domain::authorization::AgentModel;
        use thala_domain::ids::{ReservationId, StageId};
        use thala_domain::job::{
            InputManifest, Job, JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
            Shell,
        };
        use thala_domain::skill::SkillListSnapshot;
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
        use thala_domain::trial::{
            EgressHostEventRecord, EgressResolutionRecord, EgressSampleRecord, IsolationProbeRecord,
        };
        let skills = SkillListSnapshot {
            entries: vec![],
            scanned_seq: Seq(1),
            source: None,
        };
        write::insert_snapshot(
            &fixture.store,
            &Snapshot::new(
                SnapshotKind::SkillList,
                Seq(1),
                SnapshotBody::SkillList(skills.clone()),
            )
            .unwrap(),
        )
        .unwrap();
        let input = fixture.freeze.measurement_input.as_ref().unwrap();
        let mut routes = vec![
            ("pi", "gemini-4-argon"),
            ("claude", "claude-haiku-5-5"),
            ("copilot", "mai-code-1.1-flash"),
        ];
        routes.retain(|(harness, model)| {
            input
                .required_routes
                .iter()
                .any(|m| m.harness == *harness && m.model == *model)
        });
        for model in &input.required_routes {
            let route = (model.harness.as_str(), model.model.as_str());
            if !routes.contains(&route) {
                routes.push(route);
            }
        }
        if faults.reviewer && !routes.contains(&("claude", "claude-sonnet-5-5")) {
            routes.push(("claude", "claude-sonnet-5-5"));
        }
        if faults.without_codex {
            routes.retain(|(harness, _)| *harness != "codex");
        }
        let base_routes = routes.len();
        if faults.stale_overlap {
            routes.extend(routes.clone());
        }
        let mut uid_rows = vec![];
        let mut job_rows: Vec<serde_json::Value> = vec![];
        let mut events = vec![];
        for (index, (harness, model)) in routes.iter().enumerate() {
            let newer = index >= base_routes;
            let start = if faults.disjoint && index > 0 {
                job_rows.last().unwrap()["window_ms"][1].as_u64().unwrap() / 1000
            } else if newer {
                start + 1
            } else {
                start
            };
            let agent_model = AgentModel {
                harness: (*harness).into(),
                model: (*model).into(),
            };
            let job = Job {
                r#ref: JobRef {
                    job: JobId::from(format!("acceptance-{index}")),
                    attempt: 1,
                },
                claim: ClaimId::from(format!("closed-{}", 12 + index % 5)),
                stage: StageId::from("build"),
                persona: if *model == "claude-sonnet-5-5" {
                    thala_domain::persona::Persona::Reviewer
                } else {
                    thala_domain::persona::Persona::Builder
                },
                agent_model: agent_model.clone(),
                shell: Shell::Bash,
                stage_contract_digest: Digest([6; 32]),
                input: InputManifest {
                    child_inputs: Default::default(),
                    skill_list_digest: skills.list_digest(),
                    required_skill_digests: BTreeSet::new(),
                    seed_inputs: BTreeMap::new(),
                    candidate_input: None,
                    ship_candidate_input: None,
                    memory_bundle: None,
                    expected_build: None,
                },
                reservation: ReservationId::from(format!("acceptance-{index}")),
                generation: 0,
                state: JobState::Ready,
                last_runtime_envelope: None,
                current: true,
            };
            write::insert_job(&fixture.store, &job).unwrap();
            let runtime = RuntimeEnvelope {
                runtime_instance_id: runtime_instance_id.into(),
                pid: 100 + index as u64,
                process_start_time: 1,
                process_group_id: 100 + index as u64,
                nonce: format!("acceptance-{index}"),
            };
            write::launch_job(&fixture.store, &job.r#ref, &runtime, start).unwrap();
            let seq: u64 = fixture
                .store
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            write::accept_job_result(
                &fixture.store,
                &job,
                &JobResult {
                    binding: JobResultBinding {
                        job: job.r#ref.clone(),
                        stage_contract_digest: job.stage_contract_digest,
                        input_manifest_digest: job.input.digest(),
                        runtime_instance_id: runtime.runtime_instance_id,
                        resolved_agent_model: agent_model.clone(),
                        actual_build: None,
                    },
                    outcome: JobOutcome::Completed {
                        payload: serde_json::json!({}),
                    },
                    used_skills: vec![],
                    result_seq: Seq(seq),
                    terminal_exit: Some(0),
                },
            )
            .unwrap();
            let end: u64 = fixture
                .store
                .query_row(
                    "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1",
                    [job.r#ref.job.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            let uid = if newer { 24_300 } else { 24_100 + index as u32 };
            let before = IsolationProbeRecord {
                job: job.r#ref.clone(),
                checkpoint: JobCheckpointKind::BeforeAgent,
                uid,
                attempts: 4,
                denied: 4,
                leaked: if faults.leaked {
                    vec!["peer/input".into()]
                } else {
                    vec![]
                },
                residue_found: 0,
            };
            let after = IsolationProbeRecord {
                checkpoint: JobCheckpointKind::AgentExited,
                ..before.clone()
            };
            write::record_isolation_probe(&fixture.store, &before).unwrap();
            if faults.skip_after_probe != Some(index) {
                write::record_isolation_probe(&fixture.store, &after).unwrap();
            }
            write::record_worktree_digest(
                &fixture.store,
                &thala_domain::intervention::WorktreeDigestRecord {
                    job: job.r#ref.clone(),
                    checkpoint: JobCheckpointKind::AgentExited,
                    head_commit: "a".repeat(40),
                    tree_digest: "b".repeat(64),
                    recorded_unix: start + 3,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
            write::record_worktree_digest(
                &fixture.store,
                &thala_domain::intervention::WorktreeDigestRecord {
                    job: job.r#ref.clone(),
                    checkpoint: JobCheckpointKind::BeforeHarvest,
                    head_commit: "a".repeat(40),
                    tree_digest: "b".repeat(64),
                    recorded_unix: start + 4,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
            uid_rows.push(serde_json::json!({"agent_model": agent_model, "job": job.r#ref, "window_ms": [start*1000, end*1000], "before": before, "after": after}));
            let local = format!("10.0.0.2:{}", 40_000 + index);
            let host = match *harness {
                "pi" => "vertex.example",
                "copilot" => "copilot.example",
                _ => "anthropic.example",
            };
            write::record_egress_resolution(
                &fixture.store,
                &EgressResolutionRecord {
                    job: job.r#ref.clone(),
                    harness: serde_json::from_value(serde_json::json!(harness)).unwrap(),
                    hosts: BTreeSet::from([host.into()]),
                    ips: BTreeSet::new(),
                    unresolved: vec![],
                    recorded_unix: start,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
            if !faults.no_samples {
                write::record_egress_samples(
                    &fixture.store,
                    &[EgressSampleRecord {
                        job: Some(job.r#ref.clone()),
                        proto: "tcp".into(),
                        socket_state: "ESTABLISHED".into(),
                        observed_unix_ms: (start + 2) * 1000,
                        remote_addr: "203.0.113.9:443".into(),
                        uid: Some(uid),
                        local_addr: Some(local.clone()),
                    }],
                )
                .unwrap();
            }
            events.push(EgressHostEventRecord {
                observed_unix_ms: (start + 2) * 1000,
                container_addr: local,
                remote_addr: "203.0.113.9:443".into(),
                proto: "tcp".into(),
                sni: Some(host.into()),
                dns_qname: None,
                session: "t2".into(),
            });
            job_rows.push(serde_json::json!({"agent_model": agent_model, "job": job.r#ref, "window_ms": [start*1000, end*1000], "verdict": "clean"}));
        }
        let end = job_rows
            .iter()
            .map(|row| row["window_ms"][1].as_u64().unwrap())
            .max()
            .unwrap();
        evidence.write(
            "uid-recheck.json",
            &serde_json::json!({"freeze": fixture.freeze.freeze_digest, "routes": uid_rows}),
        );
        let mut bytes = vec![];
        for event in &events {
            bytes.extend(serde_json::to_vec(event).unwrap());
            bytes.push(b'\n');
        }
        evidence.write_bytes("host-egress/t2.jsonl", &bytes);
        let installed = facts::load_active_measurement_freeze(&fixture.store)
            .unwrap()
            .map(|(_, unix)| unix)
            .unwrap_or(500);
        let last_closure: Option<u64> = fixture
            .store
            .query_row(
                "SELECT MAX(c.closure_unix) FROM claims c JOIN claim_clock cc USING(claim_id)
                 WHERE c.repo = ?1 AND cc.submitted_unix >= ?2",
                rusqlite::params![fixture.freeze.target_repo, installed],
                |row| row.get(0),
            )
            .unwrap();
        let end = end.max(last_closure.unwrap_or(installed).saturating_mul(1000));
        evidence.write("egress/summary.json", &serde_json::json!({"freeze": fixture.freeze.freeze_digest, "window_ms": [installed * 1000, end], "host_events_digest": Digest::of(&events), "jobs": job_rows, "container": ["clean"]}));
        // terminal_unix 是 store 寫入時的牆鐘；之後的報表（CLI 或 lock_blockers）必須不早於它。
        fixture.settle_daemon_clock();
    }

    fn evidence_json(evidence: &Evidence, name: &str) -> serde_json::Value {
        serde_json::from_slice(&evidence.read(name)).unwrap()
    }

    fn acceptance_lock(
        fixture: &Fixture,
        evidence: &Evidence,
        base: &CohortReportView,
    ) -> Vec<String> {
        lock_blockers(
            &evidence.out,
            &fixture.freeze,
            &mut base.clone(),
            now(),
            &fixture.store,
            Some(&evidence.out.join("host-egress")),
        )
    }

    fn has(blockers: &[String], letter: char) -> bool {
        blockers.iter().any(|b| blocker_letter(b) == letter)
    }

    #[test]
    fn m5_rpt15_finalize_requires_trial_harness_acceptance_per_route() {
        for route_version in [RouteVersionKind::Full, RouteVersionKind::NoCopilot] {
            let fixture = Fixture::with_freeze(|f| {
                f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
                f.route_version = route_version;
            });
            let evidence = Evidence::new(&fixture);
            let base = passing_baseline(&fixture, &evidence);
            assert_eq!(
                acceptance_lock(&fixture, &evidence, &base),
                Vec::<String>::new(),
                "route complete, no codex evidence required"
            );
            let original = evidence_json(&evidence, "uid-recheck.json");
            let mut missing = original.clone();
            missing["routes"].as_array_mut().unwrap().pop();
            evidence.write("uid-recheck.json", &missing);
            assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
            evidence.write("uid-recheck.json", &original);
            let summary = evidence_json(&evidence, "egress/summary.json");
            let mut missing = summary.clone();
            missing["jobs"].as_array_mut().unwrap().pop();
            evidence.write("egress/summary.json", &missing);
            assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
        }
    }

    #[test]
    fn m5_rpt15_dispatched_reviewer_requires_its_own_acceptance() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                reviewer: true,
                ..Default::default()
            },
        );
        assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
        let uid = evidence_json(&evidence, "uid-recheck.json");
        let mut missing = uid.clone();
        missing["routes"].as_array_mut().unwrap().pop();
        evidence.write("uid-recheck.json", &missing);
        assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
        evidence.write("uid-recheck.json", &uid);
        let mut summary = evidence_json(&evidence, "egress/summary.json");
        summary["jobs"].as_array_mut().unwrap().pop();
        evidence.write("egress/summary.json", &summary);
        assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
    }

    /// WP18-09：`FullWithCodex` 的必要組合為 pi、claude、copilot 與 codex；`Full` 仍排除 codex。
    #[test]
    fn m5_wp18_finalize_required_set_full_with_codex() {
        let fixture = Fixture::with_freeze(|f| {
            f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
            f.route_version = RouteVersionKind::FullWithCodex;
        });
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                without_codex: true,
                ..Default::default()
            },
        );
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 'q'), "{blockers:?}");

        let fixture = Fixture::with_freeze(|f| {
            f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
            f.route_version = RouteVersionKind::FullWithCodex;
        });
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        assert_eq!(
            acceptance_lock(&fixture, &evidence, &base),
            Vec::<String>::new(),
            "FullWithCodex with codex and copilot evidence has no (q)"
        );
    }

    /// WP18-09：`Full` 凍結下必要組合不變（含 copilot、不含 codex）。
    #[test]
    fn m5_wp18_finalize_required_set_full_unchanged() {
        let fixture = Fixture::with_freeze(|f| {
            f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
            f.route_version = RouteVersionKind::Full;
        });
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        assert_eq!(
            acceptance_lock(&fixture, &evidence, &base),
            Vec::<String>::new()
        );
        let fixture = Fixture::with_freeze(|f| {
            f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
            f.route_version = RouteVersionKind::Full;
        });
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                without_codex: true,
                ..Default::default()
            },
        );
        assert!(
            has(&acceptance_lock(&fixture, &evidence, &base), 'q'),
            "Full 標籤不能略過凍結 required 中的 Codex"
        );
    }

    #[test]
    fn m5_iso8_report_refuses_real_probe_leak_or_nonconcurrent_jobs() {
        for faults in [
            AcceptanceFaults {
                leaked: true,
                ..Default::default()
            },
            AcceptanceFaults {
                disjoint: true,
                ..Default::default()
            },
        ] {
            let fixture = Fixture::for_finalize();
            let evidence = Evidence::new(&fixture);
            let base = baseline_with(&fixture, &evidence, faults);
            let blockers = acceptance_lock(&fixture, &evidence, &base);
            assert!(has(&blockers, 'q'), "{blockers:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn p13_capture_kill_and_stop_tail_rejected_by_loader_and_finalize() {
        for mode in ["kill", "tail"] {
            let fixture = Fixture::for_finalize();
            let evidence = Evidence::new(&fixture);
            let base = passing_baseline(&fixture, &evidence);
            assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let raw = evidence.out.join("host-egress/t2.jsonl");
            let output = Command::new("python3")
                .arg(root.join("scripts/tests/p13_capture_stop_fixture.py"))
                .arg(root.join("scripts/container/thala-ctl.d/capture-integrity.py"))
                .arg(&raw)
                .arg(mode)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let summary = evidence_json(&evidence, "egress/summary.json");
            let window = serde_json::from_value(summary["window_ms"].clone()).unwrap();
            assert!(
                thala_daemon::trial_sampler::load_host_events_checked(
                    raw.parent().unwrap(),
                    window
                )
                .is_err(),
                "{mode} accepted by loader"
            );
            let blockers = acceptance_lock(&fixture, &evidence, &base);
            assert!(
                has(&blockers, 'q') && has(&blockers, 't'),
                "{mode}: {blockers:?}"
            );
            let cli_blockers = fixture.finalize_refused(&evidence.out);
            assert!(
                has(&cli_blockers, 'q') && has(&cli_blockers, 't'),
                "{mode}: {cli_blockers:?}"
            );
        }
    }

    /// R101-F15：把 fixture 的單一 session `t2` 拆成「舊容器 t1（空）＋ 新容器 t2」，空檔夾在第一個 job 之前。
    /// 回傳空檔 `[from_ms, to_ms]`；DB 的 Drain 與 job 由呼叫端決定。
    fn r101_f15_split_into_chain(fixture: &Fixture, evidence: &Evidence) -> [u64; 2] {
        use sha2::{Digest as _, Sha256};
        let summary = evidence_json(evidence, "egress/summary.json");
        let window: [u64; 2] = serde_json::from_value(summary["window_ms"].clone()).unwrap();
        let first_start: u64 = fixture
            .store
            .query_row(
                "SELECT MIN(launched_unix) FROM jobs WHERE launched_unix IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let gap = [window[0] + 1_000, window[0] + 2_000];
        assert!(
            gap[1] < first_start * 1000,
            "fixture 的第一個 job 必須晚於空檔：window={window:?} first_start={first_start}"
        );
        let dir = evidence.out.join("host-egress");
        let seal = |name: &str,
                    container: &str,
                    range: [u64; 2],
                    raw: &[u8],
                    events: &[serde_json::Value]| {
            let receipt = serde_json::json!({
                "version":1,"session":name,"boot_id":"fixture-boot","container_id":container,
                "container_ip":"10.0.0.2","processes":[[100,"1000"]],"started_unix_ms":range[0],
                "checked_unix_ms":range[1],"ended_unix_ms":range[1],"invalid":[],
                "events_digest":Digest::of(&events),
                "events_sha256":format!("{:x}",Sha256::digest(raw))
            });
            fs::write(
                dir.join(format!("{name}.jsonl.integrity.json")),
                receipt.to_string(),
            )
            .unwrap();
            for source in ["conntrack", "docker0"] {
                fs::write(dir.join(format!("{name}.jsonl.{source}.stderr")), b"").unwrap();
            }
        };
        let raw = fs::read(dir.join("t2.jsonl")).unwrap();
        let events: Vec<serde_json::Value> = std::str::from_utf8(&raw)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        fs::write(dir.join("t1.jsonl"), b"").unwrap();
        seal("t1", "old-container", [window[0], gap[0]], b"", &[]);
        seal("t2", "new-container", [gap[1], window[1]], &raw, &events);
        fs::write(
            dir.join("t2.jsonl.chain.json"),
            serde_json::json!({
                "version":1,"reason":"upgrade-image","previous_session":"t1",
                "previous_ended_unix_ms":gap[0],"previous_container_id":"old-container",
                "session":"t2","started_unix_ms":gap[1],"container_id":"new-container",
                "drain_basis":{},"recorded_unix_ms":gap[1]
            })
            .to_string(),
        )
        .unwrap();
        gap
    }

    fn r101_f15_drain(fixture: &Fixture, opened_unix: i64, closed_unix: Option<i64>) {
        let seq: i64 = fixture
            .store
            .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let (open_seq, close_seq) = (seq + 1_000_000, seq + 1_000_001);
        fixture
            .store
            .execute(
                "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq, closed_seq)
                 VALUES ('drain:f15', 'drain', 'upgrade', 'fixture', ?1, ?2)",
                rusqlite::params![open_seq, closed_unix.map(|_| close_seq)],
            )
            .unwrap();
        for (seq, unix) in [(open_seq, Some(opened_unix)), (close_seq, closed_unix)] {
            if let Some(unix) = unix {
                fixture
                    .store
                    .execute(
                        "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
                         VALUES (NULL, 'dispatch_gate_changed', ?1, ?2, ?3)",
                        rusqlite::params![seq, format!("f15-{seq}"), unix],
                    )
                    .unwrap();
            }
        }
    }

    #[test]
    fn r101_f15_finalize_accepts_chained_sessions_only_with_drain_proof() {
        // 有排空證明：定稿鎖通過，CLI 的 evidence-draft 路徑也使用同一個載入器。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
        let gap = r101_f15_split_into_chain(&fixture, &evidence);
        r101_f15_drain(&fixture, (gap[0] / 1000) as i64 - 5, None);
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(blockers.is_empty(), "{blockers:?}");

        // Drain 在空檔中途才開 → 拒絕。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let gap = r101_f15_split_into_chain(&fixture, &evidence);
        r101_f15_drain(&fixture, (gap[1] / 1000) as i64, None);
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't'), "{blockers:?}");

        // 空檔中有（凍結範圍外的）job 在 launched 狀態 → 仍拒絕：排空證明看全部 jobs。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let gap = r101_f15_split_into_chain(&fixture, &evidence);
        r101_f15_drain(&fixture, (gap[0] / 1000) as i64 - 5, None);
        fixture
            .store
            .execute_batch(&format!(
                "INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                     spec_version, workflow_identity, authorization_version, created_seq)
                 SELECT 'f15-other', 'f15-other', 'other/repo', target_branch, spec_id,
                     spec_version, workflow_identity, authorization_version, created_seq
                 FROM claims LIMIT 1;
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                     agent_model, shell, stage_contract_digest, input_manifest_digest,
                     input_manifest_json, skill_list_digest, reservation_id, generation, state,
                     is_current, terminal_collected, created_seq, launched_unix)
                 VALUES ('f15-straddler', 1, 'f15-other', 'stage', 'builder', 'codex', 'model',
                     'bash', 'stage', 'input', '{{}}', 'skills', 'f15-res', 0, 'launched', 1, 0,
                     999999, {});",
                gap[0] / 1000 + 1
            ))
            .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't'), "{blockers:?}");
    }

    #[test]
    fn m5_egr9_report_no_samples_and_sticky_violation_cannot_pass_as_clean() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                no_samples: true,
                ..Default::default()
            },
        );
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 'q') && has(&blockers, 't'), "{blockers:?}");

        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let summary = evidence_json(&evidence, "egress/summary.json");
        let job: JobRef = serde_json::from_value(summary["jobs"][0]["job"].clone()).unwrap();
        write::record_egress_verdicts(
            &fixture.store,
            &[thala_domain::trial::EgressVerdictRecord {
                session: "t2".into(),
                job: Some(job),
                egress_suspect: true,
                verdict: thala_domain::trial::EgressVerdict::Clean,
                recorded_unix: now(),
                recorded_seq: Seq(0),
            }],
        )
        .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 'q') && has(&blockers, 't'), "{blockers:?}");
    }

    #[test]
    fn m5_iso8_report_verifies_probes_identity_and_concurrent_window() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let original = evidence_json(&evidence, "uid-recheck.json");
        for (field, value) in [
            ("freeze", serde_json::json!(Digest([0; 32]))),
            ("routes", serde_json::json!([])),
        ] {
            let mut wrong = original.clone();
            wrong[field] = value;
            evidence.write("uid-recheck.json", &wrong);
            assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
        }
        for (field, value) in [
            ("attempts", 0),
            ("denied", 0),
            ("residue_found", 1),
            ("uid", 0),
        ] {
            let mut wrong = original.clone();
            wrong["routes"][0]["before"][field] = serde_json::json!(value);
            evidence.write("uid-recheck.json", &wrong);
            assert!(
                has(&acceptance_lock(&fixture, &evidence, &base), 'q'),
                "{field}"
            );
        }
        for field in ["agent_model", "job", "after"] {
            let mut wrong = original.clone();
            wrong["routes"][0][field] = original["routes"][1][field].clone();
            evidence.write("uid-recheck.json", &wrong);
            assert!(
                has(&acceptance_lock(&fixture, &evidence, &base), 'q'),
                "{field}"
            );
        }
        let mut shifted = original.clone();
        shifted["routes"][0]["window_ms"][0] =
            serde_json::json!(original["routes"][0]["window_ms"][0].as_u64().unwrap() + 1000);
        evidence.write("uid-recheck.json", &shifted);
        assert!(has(&acceptance_lock(&fixture, &evidence, &base), 'q'));
        evidence.write("uid-recheck.json", &original);
        assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
    }

    #[test]
    fn m5_egr9_report_recomputes_host_verdicts_and_requires_complete_summary() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let summary = evidence_json(&evidence, "egress/summary.json");
        let raw = evidence.read("host-egress/t2.jsonl");
        for raw in [b"".as_slice(), b"{broken}\n".as_slice()] {
            evidence.write_bytes("host-egress/t2.jsonl", raw);
            let blockers = acceptance_lock(&fixture, &evidence, &base);
            assert!(has(&blockers, 'q') && has(&blockers, 't'), "{blockers:?}");
        }
        // Even a recomputed digest with a forged Clean summary must fail on raw violations.
        let mut events: Vec<thala_domain::trial::EgressHostEventRecord> = std::str::from_utf8(&raw)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        events[0].sni = Some("third-party.example".into());
        let bytes = events
            .iter()
            .map(|e| serde_json::to_string(e).unwrap() + "\n")
            .collect::<String>();
        evidence.write_bytes("host-egress/t2.jsonl", bytes.as_bytes());
        let mut forged = summary.clone();
        forged["host_events_digest"] = serde_json::json!(Digest::of(&events));
        evidence.write("egress/summary.json", &forged);
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 'q') && has(&blockers, 't'), "{blockers:?}");
        evidence.write_bytes("host-egress/t2.jsonl", &raw);
        evidence.write("egress/summary.json", &summary);
        assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
        let mut duplicate = summary.clone();
        duplicate["jobs"][0] = duplicate["jobs"][1].clone();
        evidence.write("egress/summary.json", &duplicate);
        assert!(has(&acceptance_lock(&fixture, &evidence, &base), 't'));
        evidence.write("egress/summary.json", &summary);
        let blockers = lock_blockers(
            &evidence.out,
            &fixture.freeze,
            &mut base.clone(),
            now(),
            &fixture.store,
            None,
        );
        assert!(has(&blockers, 'q') && has(&blockers, 't'));
    }

    #[test]
    fn m5_rpt15_cli_host_egress_source_and_read_only_facts() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let _base = passing_baseline(&fixture, &evidence);
        let next = || {
            fixture
                .store
                .query_row("SELECT next FROM sequence WHERE name = 'facts'", [], |r| {
                    r.get::<_, u64>(0)
                })
                .unwrap()
        };
        let before = next();
        let host = evidence.out.join("host-egress");
        let run = |host: &std::path::Path| {
            fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--out",
                    evidence.out.to_str().unwrap(),
                    "--host-egress",
                    host.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                ],
                false,
                None,
            )
        };
        let valid = run(&host);
        let stderr = String::from_utf8(valid.stderr).unwrap();
        assert_eq!(valid.status.code(), Some(3)); // Other locks still refuse the synthetic report.
                                                  // R63：(q) 的重疊須落在認證並行視窗內；此 fixture 的 store 沒有真並行視窗，(q) 隨 (j) 一併擋下。
        assert!(stderr.contains("(j)") && stderr.contains("(q)"), "{stderr}");
        assert!(!stderr.contains("(t)"), "{stderr}");
        let missing = run(&host.join("absent"));
        let stderr = String::from_utf8(missing.stderr).unwrap();
        assert!(stderr.contains("(q)") && stderr.contains("(t)"), "{stderr}");
        assert_eq!(
            before,
            next(),
            "report evidence evaluation must not write facts"
        );
    }

    #[test]
    fn m5_egr13_report_detects_judgment_proxy_bypass_from_store_samples() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        write::record_egress_samples(
            &fixture.store,
            &[thala_domain::trial::EgressSampleRecord {
                job: None,
                proto: "tcp".into(),
                socket_state: "ESTABLISHED".into(),
                observed_unix_ms: 600_000,
                remote_addr: "203.0.113.9:443".into(),
                uid: Some(23013),
                local_addr: Some("10.0.0.2:50000".into()),
            }],
        )
        .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't') && !has(&blockers, 'q'), "{blockers:?}");
    }

    #[test]
    fn m5_egr13_report_recomputes_container_egress_for_whole_trial() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let mut events: Vec<thala_domain::trial::EgressHostEventRecord> =
            std::str::from_utf8(&evidence.read("host-egress/t2.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        let mut outside = events[0].clone();
        outside.observed_unix_ms = 600_000;
        outside.sni = Some("outside-job.example".into());
        events.push(outside);
        evidence.write_bytes(
            "host-egress/t2.jsonl",
            events
                .iter()
                .map(|e| serde_json::to_string(e).unwrap() + "\n")
                .collect::<String>()
                .as_bytes(),
        );
        let mut summary = evidence_json(&evidence, "egress/summary.json");
        summary["host_events_digest"] = serde_json::json!(Digest::of(&events));
        evidence.write("egress/summary.json", &summary);
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't') && !has(&blockers, 'q'), "{blockers:?}");
        // The real CLI must consume --host-egress as well (no changes to the DB).
        let output = fixture.run_cli(
            &[
                "report",
                "--finalize",
                "--out",
                evidence.out.to_str().unwrap(),
                "--host-egress",
                evidence.out.join("host-egress").to_str().unwrap(),
                "--forge-wait-secs",
                "0",
            ],
            false,
            None,
        );
        assert_eq!(output.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&output.stderr).contains("(t)"));
    }

    /// 出關整合修正包 P6（F9）：有生效中的凍結時，正式入口 `trial egress-verdict` 的容器時窗與 finalize 相同
    /// （[installed, end]）。凍結前的白名單外事件不得以執行當下的時間寫成凍結期間的容器層 Violation（否則 (t)
    /// 永久擋住）；凍結後、job 時窗外的白名單外事件仍是容器層 Violation。
    #[test]
    fn m5_p6_f9_egress_verdict_cli_container_window_matches_finalize() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let _base = passing_baseline(&fixture, &evidence);
        let mut events: Vec<thala_domain::trial::EgressHostEventRecord> =
            std::str::from_utf8(&evidence.read("host-egress/t2.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        let installed = facts::load_active_measurement_freeze(&fixture.store)
            .unwrap()
            .unwrap()
            .1;
        let mut before_install = events[0].clone();
        before_install.observed_unix_ms = installed * 1000 - 100_000;
        before_install.container_addr = "10.0.0.2:49000".into();
        before_install.sni = Some("before-install.example".into());
        let mut during_trial = events[0].clone();
        during_trial.observed_unix_ms = installed * 1000 + 100_000;
        during_trial.container_addr = "10.0.0.2:49001".into();
        during_trial.sni = Some("outside-job.example".into());
        events.push(before_install);
        events.push(during_trial);
        let input = serde_json::json!({"session": "t2", "events": events}).to_string();
        let output = fixture.run_cli(&["trial", "egress-verdict"], false, Some(input.as_bytes()));
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let rows = facts::load_egress_verdicts(&fixture.store, Some("t2")).unwrap();
        let container: Vec<_> = rows.iter().filter(|row| row.job.is_none()).collect();
        assert_eq!(container.len(), 1, "{rows:?}");
        assert_eq!(
            container[0].verdict,
            thala_domain::trial::EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["203.0.113.9:443".into()],
                hosts: vec!["outside-job.example".into()],
            },
            "凍結前的事件不屬凍結期間的容器層判定"
        );
        // job 範圍：只判凍結範圍內的試跑 job，且都 Clean。
        let jobs: Vec<_> = rows.iter().filter(|row| row.job.is_some()).collect();
        assert!(!jobs.is_empty());
        for row in jobs {
            assert!(
                row.job
                    .as_ref()
                    .is_some_and(|job| job.job.as_ref().starts_with("acceptance-")),
                "{row:?}"
            );
            assert_eq!(row.verdict, thala_domain::trial::EgressVerdict::Clean);
        }
    }

    /// 讀回 fixture 的 host 事件。
    fn host_events(evidence: &Evidence) -> Vec<thala_domain::trial::EgressHostEventRecord> {
        std::str::from_utf8(&evidence.read("host-egress/t2.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn write_host_events(
        evidence: &Evidence,
        events: &[thala_domain::trial::EgressHostEventRecord],
    ) {
        evidence.write_bytes(
            "host-egress/t2.jsonl",
            events
                .iter()
                .map(|event| serde_json::to_string(event).unwrap() + "\n")
                .collect::<String>()
                .as_bytes(),
        );
    }

    /// 以正式 `report --evidence-draft`（與 finalize 同源）重算摘要，換掉手寫的 `egress/summary.json`；
    /// 回傳草稿的 stdout 與摘要。
    fn redraft_summary(
        fixture: &Fixture,
        evidence: &Evidence,
        name: &str,
    ) -> (String, serde_json::Value) {
        let draft = evidence.home.join(name);
        let output = draft_run(fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::copy(
            draft.join("egress/summary.json"),
            evidence.out.join("egress/summary.json"),
        )
        .unwrap();
        (
            String::from_utf8(output.stdout).unwrap(),
            evidence_json(evidence, "egress/summary.json"),
        )
    }

    fn summary_row<'a>(summary: &'a serde_json::Value, job: &str) -> &'a serde_json::Value {
        summary["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["job"]["job"] == job)
            .unwrap()
    }

    /// M5 出關整合修正包 P8a（owner R84）：模型外連（job 與容器層、不含 docker API 目標的 Violation）不擋定稿鎖
    /// (t)，也不讓 (q) 的路由外連證據失效；evidence-draft、正式入口 `trial egress-verdict` 與定稿都把它列為揭露。
    /// 正式入口先寫入的歷史判定（job suspect、容器層 Violation）同樣只揭露。摘要與重算不符仍擋（證據完整性）。
    #[test]
    fn m5_p8a_r84_model_egress_is_disclosed_not_blocking_finalize() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let installed = facts::load_active_measurement_freeze(&fixture.store)
            .unwrap()
            .unwrap()
            .1;
        let mut events = host_events(&evidence);
        // job：acceptance-0 自己持有的 socket 帶第三方 SNI → 依該 job 白名單判 Violation。
        events[0].sni = Some("third-party.example".into());
        // 容器層：凍結後、所有 job 時窗外、無人持有的白名單外連線。
        let mut outside = events[1].clone();
        outside.observed_unix_ms = installed * 1000 + 100_000;
        outside.container_addr = "10.0.0.2:49001".into();
        outside.sni = Some("outside-job.example".into());
        events.push(outside);
        write_host_events(&evidence, &events);
        let (draft_stdout, summary) = redraft_summary(&fixture, &evidence, "draft-r84-model");
        assert_eq!(
            summary_row(&summary, "acceptance-0")["verdict"]["violation"]["hosts"],
            serde_json::json!(["third-party.example"])
        );
        assert_eq!(
            summary["container"][0]["violation"]["hosts"],
            serde_json::json!(["outside-job.example"])
        );

        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(blockers.is_empty(), "R84：模型外連不擋定稿 {blockers:?}");

        assert!(
            draft_stdout.contains("揭露 (t)：job acceptance-0@1：外連")
                && draft_stdout.contains("third-party.example"),
            "{draft_stdout}"
        );
        assert!(
            draft_stdout.contains("揭露 (t)：容器層：外連")
                && draft_stdout.contains("outside-job.example"),
            "{draft_stdout}"
        );
        assert!(!draft_stdout.contains("阻擋 (t)"), "{draft_stdout}");

        // 正式入口：退出碼不變（非 Clean 仍是 3），輸出分開列 disclosed／blocking，並寫入歷史判定。
        let input = serde_json::json!({"session": "t2", "events": events}).to_string();
        let output = fixture.run_cli(&["trial", "egress-verdict"], false, Some(input.as_bytes()));
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["blocking"], serde_json::json!([]), "{report}");
        let disclosed = report["disclosed"].to_string();
        assert!(
            disclosed.contains("third-party.example") && disclosed.contains("outside-job.example"),
            "{report}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("只有揭露的模型外連"),
            "{output:?}"
        );
        let rows = facts::load_egress_verdicts(&fixture.store, Some("t2")).unwrap();
        assert!(
            rows.iter().any(|row| row.egress_suspect
                && matches!(
                    row.verdict,
                    thala_domain::trial::EgressVerdict::Violation { .. }
                )),
            "{rows:?}"
        );
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(blockers.is_empty(), "歷史中的模型外連只揭露 {blockers:?}");

        // 證據完整性：摘要宣稱 Clean、重算是 Violation → 仍擋 (t)，該路由也不算 (q) 證據。
        let mut forged = summary.clone();
        for row in forged["jobs"].as_array_mut().unwrap() {
            if row["job"]["job"] == "acceptance-0" {
                row["verdict"] = serde_json::json!("clean");
            }
        }
        evidence.write("egress/summary.json", &forged);
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't') && has(&blockers, 'q'), "{blockers:?}");
    }

    /// R84：docker API（遠端 2375／2376）屬 host 保護，job 持有、容器層無主或只在歷史判定中出現，都仍擋 (t)；
    /// 證據缺漏（NoSamples）也仍擋。
    #[test]
    fn m5_p8a_r84_docker_api_egress_still_blocks_finalize() {
        // job 自己持有連到 docker API 的 socket，摘要與重算相符。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let mut events = host_events(&evidence);
        let mut docker = events[0].clone();
        docker.container_addr = "10.0.0.2:41500".into();
        docker.remote_addr = "10.0.0.1:2375".into();
        docker.sni = None;
        events.push(docker.clone());
        write_host_events(&evidence, &events);
        write::record_egress_samples(
            &fixture.store,
            &[thala_domain::trial::EgressSampleRecord {
                job: Some(JobRef {
                    job: JobId::from("acceptance-0"),
                    attempt: 1,
                }),
                proto: "tcp".into(),
                socket_state: "SYN_SENT".into(),
                observed_unix_ms: docker.observed_unix_ms,
                remote_addr: docker.remote_addr.clone(),
                uid: Some(24_100),
                local_addr: Some(docker.container_addr.clone()),
            }],
        )
        .unwrap();
        let (draft_stdout, _) = redraft_summary(&fixture, &evidence, "draft-r84-docker-job");
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers.iter().any(|blocker| blocker
                .starts_with("(t) job acceptance-0@1 host 保護違規（docker API）")
                && blocker.contains("10.0.0.1:2375")),
            "{blockers:?}"
        );
        assert!(
            draft_stdout.contains("阻擋 (t)：job acceptance-0@1：host 保護違規（docker API）"),
            "{draft_stdout}"
        );

        // 容器層：job 時窗外、沒有探針樣本的閘道 2375。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let installed = facts::load_active_measurement_freeze(&fixture.store)
            .unwrap()
            .unwrap()
            .1;
        let mut events = host_events(&evidence);
        let mut gateway = events[0].clone();
        gateway.observed_unix_ms = installed * 1000 + 100_000;
        gateway.container_addr = "10.0.0.2:49002".into();
        gateway.remote_addr = "10.0.0.1:2376".into();
        gateway.sni = None;
        events.push(gateway);
        write_host_events(&evidence, &events);
        redraft_summary(&fixture, &evidence, "draft-r84-docker-container");
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker.starts_with("(t) F-EGR13")
                    && blocker.contains("host 保護違規")
                    && blocker.contains("10.0.0.1:2376")),
            "{blockers:?}"
        );

        // 歷史：重算已是 Clean，但正式入口曾記下 docker API 的 Violation → 黏著，仍擋。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        assert!(acceptance_lock(&fixture, &evidence, &base).is_empty());
        let job = JobRef {
            job: JobId::from("acceptance-1"),
            attempt: 1,
        };
        write::record_egress_verdicts(
            &fixture.store,
            &[thala_domain::trial::EgressVerdictRecord {
                session: "t2".into(),
                job: Some(job.clone()),
                egress_suspect: true,
                verdict: thala_domain::trial::EgressVerdict::Violation {
                    job: Some(job),
                    remote_addrs: vec!["172.17.0.1:2375".into()],
                    hosts: Vec::new(),
                },
                recorded_unix: now(),
                recorded_seq: Seq(0),
            }],
        )
        .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker
                    .starts_with("(t) job acceptance-1@1 host 保護違規（docker API）")),
            "{blockers:?}"
        );

        // 證據缺漏仍擋。
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                no_samples: true,
                ..Default::default()
            },
        );
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 't') && has(&blockers, 'q'), "{blockers:?}");
    }

    /// M5 出關整合修正包 P10a（sol 審查 D）：evidence-draft 與 finalize 用同一份歷史範圍與分類函式。job 歷史有
    /// docker API 違規、本次重算為 Clean 時，草稿列出「阻擋 (t)」，finalize 也擋 (t)；另一個 job 歷史只有一般
    /// 模型外連時，兩邊都只揭露。摘要檔格式不變（草稿摘要照舊等於手寫樣本）。
    #[test]
    fn m5_p10a_evidence_draft_lists_history_like_finalize() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let history = |job: &str, remote: &str| {
            let job = JobRef {
                job: JobId::from(job),
                attempt: 1,
            };
            thala_domain::trial::EgressVerdictRecord {
                session: "t2-earlier".into(),
                job: Some(job.clone()),
                egress_suspect: true,
                verdict: thala_domain::trial::EgressVerdict::Violation {
                    job: Some(job),
                    remote_addrs: vec![remote.into()],
                    hosts: Vec::new(),
                },
                recorded_unix: now(),
                recorded_seq: Seq(0),
            }
        };
        write::record_egress_verdicts(
            &fixture.store,
            &[
                history("acceptance-1", "172.17.0.1:2375"),
                history("acceptance-0", "198.51.100.8:443"),
            ],
        )
        .unwrap();
        let draft = evidence.home.join("draft-p10a");
        let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains("阻擋 (t)：job acceptance-1@1：歷史判定含擋出關項目")
                && stdout.contains("172.17.0.1:2375"),
            "{stdout}"
        );
        assert!(
            stdout.contains("揭露 (t)：job acceptance-0@1：外連 remote_addrs=198.51.100.8:443")
                && stdout.contains("歷史判定"),
            "{stdout}"
        );
        assert!(!stdout.contains("阻擋 (t)：job acceptance-0@1"), "{stdout}");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(
                &fs::read(draft.join("egress/summary.json")).unwrap()
            )
            .unwrap(),
            evidence_json(&evidence, "egress/summary.json"),
            "摘要檔格式與內容不變"
        );
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker
                    .starts_with("(t) job acceptance-1@1 host 保護違規（docker API）")),
            "{blockers:?}"
        );
        assert!(
            !blockers
                .iter()
                .any(|blocker| blocker.starts_with("(t) job acceptance-0@1")),
            "{blockers:?}"
        );
    }

    /// sol 審查 F3（P8a 第二輪）：同一凍結期間的容器層歷史判定（job 為 None），正式入口 `trial egress-verdict`
    /// 與定稿鎖 (t) 給出相同答案。docker API 違規的歷史：本次輸入全 Clean，正式入口仍列入 `blocking` 並退出 3，
    /// 定稿擋 (t)。一般模型外連的歷史：兩邊都只揭露（`blocking` 空、退出 0、定稿不擋）。
    #[test]
    fn m5_p8a_r84_container_history_is_consistent_between_cli_and_finalize() {
        let container_history = |fixture: &Fixture, remote: &str| {
            write::record_egress_verdicts(
                &fixture.store,
                &[thala_domain::trial::EgressVerdictRecord {
                    session: "t2-earlier".into(),
                    job: None,
                    egress_suspect: true,
                    verdict: thala_domain::trial::EgressVerdict::Violation {
                        job: None,
                        remote_addrs: vec![remote.into()],
                        hosts: Vec::new(),
                    },
                    recorded_unix: now(),
                    recorded_seq: Seq(0),
                }],
            )
            .unwrap();
        };
        let run_cli = |fixture: &Fixture, evidence: &Evidence| {
            let input =
                serde_json::json!({"session": "t2", "events": host_events(evidence)}).to_string();
            let output =
                fixture.run_cli(&["trial", "egress-verdict"], false, Some(input.as_bytes()));
            let report: serde_json::Value = serde_json::from_slice(&output.stdout)
                .unwrap_or_else(|_| panic!("stdout 必須是判定 JSON：{output:?}"));
            (output.status.code(), report)
        };

        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        container_history(&fixture, "172.17.0.1:2375");
        let (code, report) = run_cli(&fixture, &evidence);
        assert_eq!(
            report["container"],
            serde_json::json!(["clean"]),
            "{report}"
        );
        assert!(
            report["blocking"]
                .to_string()
                .contains("容器層：歷史判定含擋出關項目"),
            "{report}"
        );
        assert_eq!(code, Some(3), "blocking 非空即退出 3：{report}");
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker.starts_with("(t) F-EGR13")
                    && blocker.contains("172.17.0.1:2375")),
            "{blockers:?}"
        );

        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        container_history(&fixture, "198.51.100.8:443");
        let (code, report) = run_cli(&fixture, &evidence);
        assert_eq!(report["blocking"], serde_json::json!([]), "{report}");
        assert!(
            report["disclosed"]
                .to_string()
                .contains("容器層：歷史判定有揭露的模型外連"),
            "{report}"
        );
        assert_eq!(code, Some(0), "{report}");
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(blockers.is_empty(), "{blockers:?}");
    }

    /// F-RPT6：基準放行；(a)～(v) 逐一製造單一違反 → 皆 REFUSED（blockers 非空），且
    /// blockers 恰為該字母、依字母排序。(p) 含於 (o)、(s) 含於 (d)（§7.2），這兩案兩字母並列（反例：任一放行）。
    #[test]
    fn m5_rpt6_finalize_lock_each_blocker_refuses() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let lock = |report: &CohortReportView| {
            let mut report = report.clone();
            lock_blockers(
                &evidence.out,
                &fixture.freeze,
                &mut report,
                now(),
                &fixture.store,
                Some(&evidence.out.join("host-egress")),
            )
        };
        assert_eq!(lock(&base), Vec::<String>::new(), "全部通過的基準");
        let refuses = |case: &str, expected: &str, report: &CohortReportView| {
            let blockers = lock(report);
            let letters: BTreeSet<char> = blockers.iter().map(|b| blocker_letter(b)).collect();
            assert_eq!(
                letters,
                expected.chars().collect::<BTreeSet<_>>(),
                "{case}: {blockers:?}"
            );
            assert!(
                blockers
                    .windows(2)
                    .all(|pair| blocker_letter(&pair[0]) <= blocker_letter(&pair[1])),
                "{case}: 依字母排序 {blockers:?}"
            );
        };

        refuses(
            "(a) open item",
            "a",
            &with(&base, |report| {
                let mut open = report.items[0].clone();
                open.item.issue = "99".into();
                open.outcome = CohortOutcomeKind::Open;
                // 只製造 Open；回歸欄另由 (g) 判。
                open.regression_found = Some(false);
                report.items.push(open);
            }),
        );
        refuses(
            "(b) closed items < min_cohort_items",
            "b",
            &with(&base, |report| {
                report.items.pop();
            }),
        );
        refuses(
            "(c) operator audit",
            "c",
            &with(&base, |report| {
                report.operator_audit = fixture.report_with_ops(None).operator_audit
            }),
        );
        refuses(
            "(d) witness mismatch",
            "d",
            &with(&base, |report| {
                report.witness = vec![WitnessVerdict::Mismatch {
                    table: "claims".into(),
                    kind: WitnessMismatchKind::RowsAdded,
                    expected: 1,
                    actual: 2,
                }]
            }),
        );
        let mut drifted = fixture.freeze.clone();
        drifted.skip_cap += 1;
        evidence.write("freeze.json", &drifted);
        refuses("(e) repo freeze drift", "e", &base);
        evidence.write("freeze.json", &fixture.freeze);
        refuses(
            "(f) unpriced job",
            "f",
            &with(&base, |report| report.items[0].cost.unpriced_jobs = 1),
        );
        refuses(
            "(g) regression unobserved",
            "g",
            &with(&base, |report| report.items[0].regression_found = None),
        );
        let skip = |issue: &str| CohortIssueEventRecord {
            freeze: fixture.freeze.freeze_digest,
            issue: CohortItemKey {
                repo: "owner/repo".into(),
                issue: issue.into(),
            },
            kind: CohortIssueEventKind::Skip,
            reason: NonEmptyString::new("duplicate").unwrap(),
            skip_reason: Some(IssueSkipReason::Duplicate),
            evidence: Some("evidence".into()),
            signoff: Some(format!("signoff-{issue}")),
            recorded_unix: 600,
            recorded_seq: Seq(1),
        };
        refuses(
            "(h) skips over cap",
            "h",
            &with(&base, |report| {
                report.issue_events = vec![skip("17"), skip("18")]
            }),
        );
        refuses(
            "(i) break-glass without follow-up",
            "i",
            &with(&base, |report| {
                report.break_glass_without_follow_up = vec!["int-1".into()]
            }),
        );
        // R63：(q) 的重疊須落在認證並行視窗內，沒有認證視窗時 (q) 隨 (j) 一併擋下。
        refuses(
            "(j) no certified window",
            "jq",
            &with(&base, |report| report.parallel_windows[0].certified = false),
        );
        let lane = MeasurementLaneRecord {
            lane_id: "lane-1".into(),
            freeze: fixture.freeze.freeze_digest,
            kind: LaneKind::Coverage,
            reason: NonEmptyString::new("coverage").unwrap(),
            scenario: None,
            signoff: "so-1".into(),
            opened_unix: 600,
            opened_seq: Seq(1),
            closed_unix: None,
        };
        refuses(
            "(k) lane over cap",
            "k",
            &with(&base, |report| report.lanes = vec![(lane, 7)]),
        );
        let price = evidence.read("price-table.json");
        let mut table: PriceTableRecord = serde_json::from_slice(&price).unwrap();
        table.effective_date = "2026-10-27".into();
        evidence.write("price-table.json", &table);
        refuses("(l) price table digest", "l", &base);
        evidence.write_bytes("price-table.json", &price);
        let mut issues = registry(&fixture.freeze.target_repo);
        issues.pop();
        evidence.write("issues.json", &issues);
        refuses("(l) issues digest", "l", &base);
        evidence.write("issues.json", &registry(&fixture.freeze.target_repo));
        refuses(
            "(m) bypass audit not run",
            "m",
            &with(&base, |report| report.bypass = None),
        );
        refuses(
            "(m) bypassed",
            "m",
            &with(&base, |report| {
                report.bypass = Some(MergeBypassVerdict::Bypassed {
                    foreign_commits: vec!["f".repeat(40)],
                })
            }),
        );
        evidence.checkout("scratch");
        refuses("(n) out checkout not evidence", "n", &base);
        evidence.checkout("m5-evidence");
        refuses(
            "(o) signoff gap",
            "o",
            &with(&base, |report| {
                report.signoff_gaps = vec!["lane_open:lane-1".into()]
            }),
        );
        refuses(
            "(p) withdrawn without signoff",
            "op",
            &with(&base, |report| {
                report.signoff_gaps = vec!["withdrawal:owner/repo#12".into()]
            }),
        );
        let uid = evidence.read("uid-recheck.json");
        evidence.write_bytes("uid-recheck.json", b"{}");
        refuses("(q) invalid UID evidence", "q", &base);
        evidence.write_bytes("uid-recheck.json", &uid);
        let summary = evidence_json(&evidence, "egress/summary.json");
        let mut bad_container = summary.clone();
        bad_container["container"] = serde_json::json!(["no_host_evidence"]);
        evidence.write("egress/summary.json", &bad_container);
        refuses("(t) invalid container evidence", "t", &base);
        evidence.write("egress/summary.json", &summary);
        let last = base.build_cohorts.last().unwrap().build;
        fs::remove_file(evidence.out.join(format!("rc-subset/{}.json", last.0))).unwrap();
        refuses("(r) last build subset missing", "r", &base);
        evidence.rc_subset(last, false);
        refuses("(r) last build subset failed", "r", &base);
        evidence.rc_subset(last, true);
        for verdict in [
            WitnessVerdict::UnattestedMutation {
                table: "claims".into(),
                row_id: 1,
                observed: 2,
                attested: 1,
                retracted: 0,
            },
            WitnessVerdict::TriggerSetDrift {
                missing: vec!["claims_mutation_audit".into()],
                unexpected: Vec::new(),
            },
            WitnessVerdict::WorktreeChanged {
                job: JobRef {
                    job: JobId::from("job-1"),
                    attempt: 1,
                },
                from: JobCheckpointKind::AgentExited,
                to: JobCheckpointKind::BeforeHarvest,
            },
        ] {
            let case = format!("(s) {verdict:?}");
            refuses(
                &case,
                "ds",
                &with(&base, |report| report.witness = vec![verdict]),
            );
        }
        let matching = ops_jsonl(&[("rpt6-receipt", "exec submit", Some("fixed purpose"))]);
        let matching_action: OperatorActionRecord =
            serde_json::from_str(matching.lines().next().unwrap()).unwrap();
        write::record_ops_chain_receipt(
            &fixture.store,
            &matching_action.op_id,
            &matching_action.hash,
            now(),
        )
        .unwrap();
        let mismatch = ops_jsonl(&[("rpt6-receipt", "changed action", Some("fixed purpose"))]);
        let mismatch_report = fixture.report_with_ops(Some(mismatch.as_bytes()));
        assert!(mismatch_report.witness.iter().any(|verdict| matches!(
            verdict,
            WitnessVerdict::OpsReceiptMismatch { op_id } if op_id == "rpt6-receipt"
        )));
        refuses(
            "(s) receipt mismatch from signed action",
            "ds",
            &with(&base, |report| {
                report.witness = mismatch_report.witness.clone()
            }),
        );
        evidence.write_bytes(RAW_PATH, b"tampered\n");
        refuses("(u) raw usage digest mismatch", "u", &base);
        evidence.write_bytes(RAW_PATH, RAW);
        refuses(
            "(u) raw usage digest missing",
            "u",
            &with(&base, |report| report.control[0].raw_usage_digest.clear()),
        );
        refuses(
            "(v) shadow pending",
            "v",
            &with(&base, |report| report.shadow = vec![shadow_pending()]),
        );
        assert_eq!(lock(&base), Vec::<String>::new(), "每個違反都已還原");
    }

    /// WP6 review1 #1: an empty loaded control arm must not skip lock (u).
    #[test]
    fn m5_rpt6_finalize_lock_u_refuses_empty_control_when_pairs_are_expected() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let mut report = base;
        report.control.clear();

        let blockers = lock_blockers(
            &evidence.out,
            &fixture.freeze,
            &mut report,
            now(),
            &fixture.store,
            Some(&evidence.out.join("host-egress")),
        );
        assert!(
            blockers.iter().any(|blocker| blocker.starts_with("(u)")),
            "空 control 不得略過 raw digest 鎖：(u) missing control samples; got {blockers:?}"
        );
    }

    /// WP6 review1 #1: --control-group is loaded into the report and the X7 pairing.
    #[test]
    fn m5_report_control_group_argument_loads_samples_and_x7_pair() {
        let fixture = Fixture::for_finalize();
        let workflow = workflow();
        let record = fixture.submission("control-pair", "12", &workflow);
        fixture.submit(&record, &workflow);
        write::close_claim(
            &fixture.store,
            &record.claim,
            &Closure::Reject {
                reason: NonEmptyString::new("fixture close").unwrap(),
                decided_by: DecisionId::from("control-pair-reject"),
            },
            (now() - 1) as i64,
            0,
        )
        .unwrap();

        let input_root = fixture.root.path().join("control-input");
        let control_dir = input_root.join("control-group");
        let raw_dir = control_dir.join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::write(
            input_root.join("issues.json"),
            serde_json::to_vec(&registry(&fixture.freeze.target_repo)).unwrap(),
        )
        .unwrap();
        fs::write(
            control_dir.join("12.json"),
            serde_json::to_vec(&control_sample()).unwrap(),
        )
        .unwrap();
        fs::write(raw_dir.join("owner#repo#12.direct-subagent.jsonl"), RAW).unwrap();

        let control_path = control_dir.to_str().unwrap();
        let output = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "json",
                "--control-group",
                control_path,
            ],
            true,
            None,
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: CohortReportView = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report.control.len(), 1, "--control-group 樣本必須進報表");

        let output = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "text",
                "--control-group",
                control_path,
            ],
            true,
            None,
        );
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("配對 1 組"),
            "X7 必須使用已載入的 control 樣本：{}",
            String::from_utf8_lossy(&output.stdout)
        );

        let missing = fixture.root.path().join("missing-control-group");
        let missing_path = missing.to_str().unwrap();
        let output = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "json",
                "--control-group",
                missing_path,
            ],
            true,
            None,
        );
        assert!(!output.status.success(), "指定目錄讀取失敗必須拒絕");
    }

    /// WP6 review2 #1: report JSON and Markdown use snapshot judgment cost and the same X7 ratios.
    #[test]
    fn m5_report_x7_cost_ratios_match_markdown_and_include_judgment_cost() {
        use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
        use thala_domain::judgment_provider::{
            JudgmentCallOutcomeKind, JudgmentProviderCallRecord, JudgmentProviderKind,
        };
        use thala_domain::persona::Persona;

        let fixture = Fixture::for_finalize();
        let workflow = workflow();
        let record = fixture.submission("report-cost-pair", "12", &workflow);
        fixture.submit(&record, &workflow);
        write::close_claim(
            &fixture.store,
            &record.claim,
            &Closure::Reject {
                reason: NonEmptyString::new("fixture close").unwrap(),
                decided_by: DecisionId::from("report-cost-pair-reject"),
            },
            (now() - 1) as i64,
            0,
        )
        .unwrap();

        let request = JudgmentRequest {
            point: JudgmentPoint::AgentModelSelection,
            claim: Some(record.claim.clone()),
            input: JudgmentInput::AgentSelection {
                persona: Persona::Builder,
                eligible: vec![thala_domain::authorization::AgentModel {
                    harness: "claude".into(),
                    model: "haiku".into(),
                }],
            },
        };
        let shadow = write::record_shadow_input(
            &fixture.store,
            &thala_domain::capability::ShadowInputRecord {
                id: String::new(),
                claim: record.claim.clone(),
                job: None,
                request_digest: Digest::of(&request),
                request,
                actual: serde_json::json!("claude/haiku"),
                feature_schema_revision: "f1".into(),
                recorded_unix: now(),
                recorded_seq: Seq(0),
            },
        )
        .unwrap()
        .unwrap();
        write::record_judgment_provider_call(
            &fixture.store,
            &JudgmentProviderCallRecord {
                call_id: String::new(),
                provider_id: "jev".into(),
                kind: JudgmentProviderKind::Jev,
                shadow: shadow.id,
                attempt: 1,
                outcome: JudgmentCallOutcomeKind::Timeout,
                http_status: None,
                started_unix_ms: 1_000,
                finished_unix_ms: 1_001,
                local_addr: None,
                proxy_event: None,
                endpoint_host: "api.typesafe.ai".into(),
                model: "jev-latest".into(),
                input_tokens: None,
                output_tokens: None,
                cost_micros: 250,
                cost_estimated: true,
                deferral: None,
                recorded_seq: Seq(0),
            },
        )
        .unwrap();

        let input_root = fixture.root.path().join("control-input");
        let control_dir = input_root.join("control-group");
        let raw_dir = control_dir.join("raw");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::write(
            input_root.join("issues.json"),
            serde_json::to_vec(&registry(&fixture.freeze.target_repo)).unwrap(),
        )
        .unwrap();
        fs::write(
            control_dir.join("12.json"),
            serde_json::to_vec(&control_sample()).unwrap(),
        )
        .unwrap();
        fs::write(raw_dir.join("owner#repo#12.direct-subagent.jsonl"), RAW).unwrap();

        let control_path = control_dir.to_str().unwrap();
        let json = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "json",
                "--control-group",
                control_path,
            ],
            true,
            None,
        );
        assert!(
            json.status.success(),
            "{}",
            String::from_utf8_lossy(&json.stderr)
        );
        let report: CohortReportView = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(report.judgment_provider_cost_micros, 250);
        assert_eq!(report.cost_ratio_milli, Some(0));
        assert_eq!(report.cost_ratio_with_judgment_milli, Some(250_000));

        let markdown = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "text",
                "--control-group",
                control_path,
            ],
            true,
            None,
        );
        assert!(
            markdown.status.success(),
            "{}",
            String::from_utf8_lossy(&markdown.stderr)
        );
        let markdown = String::from_utf8(markdown.stdout).unwrap();
        assert!(
            markdown.contains("成本比值（不含 judgment）：0.000×"),
            "{markdown}"
        );
        assert!(
            markdown.contains("judgment provider 成本（只報不判，不進 X7 判定比值）：250 micros；含 judgment 的比值 250.000×"),
            "{markdown}"
        );
    }

    /// WP6 review1 #1: finalize loads its snapshot control-group directory before lock (u).
    #[test]
    fn m5_report_finalize_loads_control_group_snapshot_for_lock_u() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        evidence.write("control-group/12.json", &control_sample());
        evidence.write_bytes(RAW_PATH, RAW);

        let valid = fixture.finalize_output(&evidence.out);
        let valid_stderr = String::from_utf8_lossy(&valid.stderr);
        assert_eq!(valid.status.code(), Some(3), "其他未滿足的鎖仍會拒絕定稿");
        assert!(
            !valid_stderr.lines().any(|line| line.starts_with("(u)")),
            "有效 snapshot control 不應被視為空或 raw digest 失敗：{valid_stderr}"
        );

        evidence.write_bytes(RAW_PATH, b"tampered\n");
        let tampered = fixture.finalize_output(&evidence.out);
        let tampered_stderr = String::from_utf8_lossy(&tampered.stderr);
        assert!(
            tampered_stderr.contains("(u) control owner/repo#12: raw_usage_digest"),
            "定稿必須從 snapshot 載入樣本並驗 raw digest：{tampered_stderr}"
        );
    }

    /// WP6 4/6：owner 對照樣本與 raw 事件檔進入正式 report（--cohort --control-group）與定稿驗證（--finalize）。
    #[test]
    fn m5_report_owner_control_raw_reaches_finalize_validation() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::budget::{LedgerEntry, LedgerKind, UsageRecord, UsageSourceKind};
        use thala_domain::ids::{LedgerEntryId, ReservationId, StageId};
        use thala_domain::job::{InputManifest, Job, JobState, Shell};
        use thala_domain::measurement::PriceRecord;
        use thala_domain::skill::SkillListSnapshot;
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

        let mut fixture = Fixture::for_finalize();
        // 設定含三種模型單價的凍結價格表，使四類 token 與 Unobservable 預留上限的計價皆可精確驗證。
        let price_table = PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-26".into(),
            currency: "USD".into(),
            entries: vec![
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "claude".into(),
                        model: "haiku".into(),
                    },
                    input_micros_per_mtok: 1_000_000,
                    output_micros_per_mtok: 5_000_000,
                    cache_read_micros_per_mtok: 2_000_000,
                    cache_write_micros_per_mtok: 3_000_000,
                    per_request_micros: None,
                },
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "pi".into(),
                        model: "gemini-4-argon".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 4_000,
                    cache_read_micros_per_mtok: 500,
                    cache_write_micros_per_mtok: 2_000,
                    per_request_micros: None,
                },
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "copilot".into(),
                        model: "mai-code-1.1-flash".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 2_000,
                    cache_read_micros_per_mtok: 500,
                    cache_write_micros_per_mtok: 1_000,
                    per_request_micros: None,
                },
            ],
        };
        write::supersede_measurement_freeze(&fixture.store, "install control price table").unwrap();
        fixture.freeze.price_table_digest = Digest::of(&price_table);
        fixture.freeze.freeze_digest = freeze_digest(&fixture.freeze);
        write::install_measurement_freeze(&fixture.store, &fixture.freeze, 501).unwrap();
        let freeze = fixture.freeze.clone();
        fs::write(
            fixture.root.path().join("price-table.json"),
            serde_json::to_vec_pretty(&price_table).unwrap(),
        )
        .unwrap();

        // 在 config.json 配置 vertex API profile（reserve_units_per_job = 32），供 Unobservable 對照樣本以既有預留上限計價。
        let config_path = fixture.root.path().join("config.json");
        let mut config_json: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config_json["api_profiles"] = serde_json::json!([
            {
                "profile": "vertex",
                "endpoint": "google_vertex",
                "base_url": "https://vertex.example.invalid",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 32,
                "budget_version": 1,
                "provider_env": {}
            }
        ]);
        fs::write(&config_path, serde_json::to_vec(&config_json).unwrap()).unwrap();

        // 建立 cohort item owner/repo#12 與其 job_usage（成本 = 38*1 + 14*5 + 22*2 + 10*3 = 182 micros）。
        let workflow = workflow();
        let mut sub_12 = fixture.submission("owner-ctrl-12", "12", &workflow);
        sub_12.authorization.measurement_freeze = Some(freeze.freeze_digest);
        fixture.submit(&sub_12, &workflow);
        let skills = SkillListSnapshot {
            entries: vec![],
            scanned_seq: Seq(1),
            source: None,
        };
        write::insert_snapshot(
            &fixture.store,
            &Snapshot::new(
                SnapshotKind::SkillList,
                Seq(1),
                SnapshotBody::SkillList(skills.clone()),
            )
            .unwrap(),
        )
        .unwrap();
        let job_12 = Job {
            r#ref: JobRef {
                job: JobId::from("job-owner-ctrl-12"),
                attempt: 1,
            },
            claim: sub_12.claim.clone(),
            stage: StageId::from("build"),
            persona: thala_domain::persona::Persona::Builder,
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: Digest([6; 32]),
            input: InputManifest {
                child_inputs: Default::default(),
                skill_list_digest: skills.list_digest(),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from("res-owner-ctrl-12"),
            generation: 0,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        write::insert_job(&fixture.store, &job_12).unwrap();
        let reserve_seq = Seq(facts_next(&fixture));
        write::insert_ledger_entry(
            &fixture.store,
            &LedgerEntry {
                id: LedgerEntryId::from("ledger-reserve-12"),
                budget: BudgetId::from("budget-owner-ctrl-12"),
                reservation: job_12.reservation.clone(),
                kind: LedgerKind::Reserve,
                amount: Units(1),
                job: Some(job_12.r#ref.clone()),
                settlement_key: None,
                seq: reserve_seq,
            },
        )
        .unwrap();
        write::record_job_usage(
            &fixture.store,
            &UsageRecord {
                job: job_12.r#ref.clone(),
                agent_model: job_12.agent_model.clone(),
                source: UsageSourceKind::HarnessEvents,
                input_tokens: 38,
                output_tokens: 14,
                cache_read_tokens: 22,
                cache_write_tokens: 10,
                cost_micros: None,
            },
            Units(1),
            Units(0),
        )
        .unwrap();
        write::close_claim(
            &fixture.store,
            &sub_12.claim,
            &Closure::Reject {
                reason: NonEmptyString::new("closed for control validation").unwrap(),
                decided_by: DecisionId::from("decide-owner-ctrl-12"),
            },
            (now() - 2) as i64,
            0,
        )
        .unwrap();

        // 在 tempdir 建立與 owner 交付相同目錄形狀（docs/m5-exit/{freeze.json,price-table.json,issues.json,control-group/{*.json,raw/*.direct-subagent.jsonl}}）。
        let evidence = Evidence::new(&fixture);
        evidence.write("freeze.json", &freeze);
        evidence.write("price-table.json", &price_table);
        evidence.write("issues.json", &registry(&freeze.target_repo));

        let claude_raw = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-haiku-5-5\"}\n",
            "{\"type\":\"result\",\"num_turns\":1,\"usage\":{\"input_tokens\":2,\"output_tokens\":1,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}\n",
            "{\"type\":\"result\",\"num_turns\":2,\"usage\":{\"input_tokens\":19,\"output_tokens\":7,\"cache_read_input_tokens\":11,\"cache_creation_input_tokens\":5}}\n"
        )
        .as_bytes();
        let claude_raw_rel = "control-group/raw/owner#repo#12.direct-subagent.jsonl";
        let claude_sample_rel = "control-group/owner#repo#12.json";
        let claude_sample_json = serde_json::json!({
            "pair": {"repo": "owner/repo", "issue": "12"},
            "control_issue": 11,
            "arm": "direct_subagent",
            "agent_model": {"harness": "claude", "model": "haiku"},
            "reviewer": {"harness": "claude", "model": "sonnet"},
            "usage_source": "harness_events",
            "raw_usage_digest": sha256_hex(claude_raw),
            "size_bucket": "small",
            "harness_version": "1.0.0",
            "image_id": "sha256:fixture",
            "base_commit": "a".repeat(40),
            "started_unix": 100,
            "finished_unix": 190,
            "input_tokens": 19,
            "output_tokens": 7,
            "cache_read_tokens": 11,
            "cache_write_tokens": 5,
            "requests": 2,
            "first_review_passed": true,
            "mergeable": true,
            "integration_gate_passed": true,
            "scratch_merged": true,
            "regression_found": false,
            "rework_rounds": 0,
            "interventions": 0,
            "load_avg_start_milli": 400,
            "notes": "adjacent pair 12->11"
        });
        // 核對樣本符合 docs/m5-control-group.schema.json (m5-control-1)。
        let schema: serde_json::Value = serde_json::from_slice(
            &fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../docs/m5-control-group-v1.schema.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(schema["$id"].as_str().unwrap().contains("m5-control-1"));
        assert_eq!(
            schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<BTreeSet<_>>(),
            claude_sample_json
                .as_object()
                .unwrap()
                .keys()
                .collect::<BTreeSet<_>>()
        );

        evidence.write(claude_sample_rel, &claude_sample_json);
        evidence.write_bytes(claude_raw_rel, claude_raw);

        // 1. 經真 report --cohort --control-group 斷言樣本、四類 token、價格成本與相鄰 issue pair 進 JSON（且唯讀不寫 store）。
        let control_dir = evidence.out.join("control-group");
        let facts_before_cohort = facts_next(&fixture);
        let evidence_before_cohort = evidence_rows(&fixture);
        let cohort_out = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "json",
                "--forge-wait-secs",
                "0",
                "--control-group",
                control_dir.to_str().unwrap(),
            ],
            true,
            None,
        );
        assert!(
            cohort_out.status.success(),
            "{}",
            String::from_utf8_lossy(&cohort_out.stderr)
        );
        assert_eq!(facts_next(&fixture), facts_before_cohort, "report 必須唯讀");
        assert_eq!(
            evidence_rows(&fixture),
            evidence_before_cohort,
            "report 不得寫 evidence"
        );
        let cohort_val: serde_json::Value = serde_json::from_slice(&cohort_out.stdout).unwrap();
        assert_eq!(
            cohort_val["control"][0]["pair"],
            serde_json::json!({"repo": "owner/repo", "issue": "12"})
        );
        assert_eq!(cohort_val["control"][0]["control_issue"], 11);
        let cohort_report: CohortReportView = serde_json::from_slice(&cohort_out.stdout).unwrap();
        assert_eq!(cohort_report.control.len(), 1);
        let loaded_claude = &cohort_report.control[0];
        assert_eq!(
            loaded_claude.pair,
            CohortItemKey {
                repo: "owner/repo".into(),
                issue: "12".into(),
            }
        );
        assert_eq!(loaded_claude.control_issue, Some(11));
        assert_eq!(loaded_claude.raw_usage_digest, sha256_hex(claude_raw));
        assert_eq!(
            (
                loaded_claude.input_tokens,
                loaded_claude.output_tokens,
                loaded_claude.cache_read_tokens,
                loaded_claude.cache_write_tokens,
                loaded_claude.requests,
            ),
            (19, 7, 11, 5, 2)
        );
        // Thala 臂成本 = 182 micros；對照臂成本 = 19*1 + 7*5 + 11*2 + 5*3 = 91 micros → 比值 = 2000 milli (2.000x)。
        assert_eq!(cohort_report.items.len(), 1);
        assert_eq!(cohort_report.items[0].cost.micros, 182);
        assert_eq!(cohort_report.cost_ratio_milli, Some(2_000));
        assert_eq!(cohort_report.cost_ratio_with_judgment_milli, Some(2_000));

        // 2. 從 finalize 固定快照路徑讀取：正常狀態不觸發 (u)；分別破壞 raw 位元、raw_usage_digest、樣本 token → 退出 3、對應 (u)、不新增定稿 evidence。
        let assert_no_evidence_written =
            |files_before: &BTreeSet<String>, facts_before: u64, ev_before: i64| {
                assert_eq!(&out_files(&evidence.out), files_before);
                for generated in [
                    "report.json",
                    "report.md",
                    "follow-up-issues.json",
                    "manifest.json",
                ] {
                    assert!(
                        !evidence.out.join(generated).exists(),
                        "定稿拒絕不得寫出 {generated}"
                    );
                }
                assert_eq!(facts_next(&fixture), facts_before);
                assert_eq!(evidence_rows(&fixture), ev_before);
            };

        let files_baseline = out_files(&evidence.out);
        let valid_finalize = fixture.finalize_output(&evidence.out);
        let valid_stderr = String::from_utf8_lossy(&valid_finalize.stderr);
        assert_eq!(valid_finalize.status.code(), Some(3), "{valid_stderr}");
        assert!(
            !valid_stderr.lines().any(|line| line.starts_with("(u)")),
            "合法樣本與 raw 不得觸發 (u)：{valid_stderr}"
        );
        assert_no_evidence_written(&files_baseline, facts_before_cohort, evidence_before_cohort);

        // (2a) 破壞 raw 位元
        let mut corrupted_raw = claude_raw.to_vec();
        corrupted_raw[0] ^= 0x01;
        evidence.write_bytes(claude_raw_rel, &corrupted_raw);
        let raw_tampered = fixture.finalize_refused(&evidence.out);
        assert!(
            raw_tampered
                .iter()
                .any(|line| line == "(u) control owner/repo#12: raw_usage_digest"),
            "破壞 raw 位元必須報 (u) raw_usage_digest：{raw_tampered:?}"
        );
        assert_no_evidence_written(&files_baseline, facts_before_cohort, evidence_before_cohort);
        evidence.write_bytes(claude_raw_rel, claude_raw);

        // (2b) 破壞 raw_usage_digest
        let mut bad_digest_sample = claude_sample_json.clone();
        bad_digest_sample["raw_usage_digest"] = serde_json::json!("0".repeat(64));
        evidence.write(claude_sample_rel, &bad_digest_sample);
        let digest_tampered = fixture.finalize_refused(&evidence.out);
        assert!(
            digest_tampered
                .iter()
                .any(|line| line == "(u) control owner/repo#12: raw_usage_digest"),
            "破壞 raw_usage_digest 必須報 (u) raw_usage_digest：{digest_tampered:?}"
        );
        assert_no_evidence_written(&files_baseline, facts_before_cohort, evidence_before_cohort);
        evidence.write(claude_sample_rel, &claude_sample_json);

        // (2c) 破壞樣本四類 token（raw 與 digest 維持一致，但樣本 token 與 stream-json 解析結果不符）
        for (token_field, tampered_val) in [
            ("input_tokens", 20_u64),
            ("output_tokens", 8_u64),
            ("cache_read_tokens", 12_u64),
            ("cache_write_tokens", 6_u64),
        ] {
            let mut bad_token_sample = claude_sample_json.clone();
            bad_token_sample[token_field] = serde_json::json!(tampered_val);
            evidence.write(claude_sample_rel, &bad_token_sample);
            let token_tampered = fixture.finalize_refused(&evidence.out);
            assert!(
                token_tampered
                    .iter()
                    .any(|line| line == "(u) control owner/repo#12: control usage mismatch"),
                "破壞 {token_field} 必須報 (u) control usage mismatch：{token_tampered:?}"
            );
            assert_no_evidence_written(
                &files_baseline,
                facts_before_cohort,
                evidence_before_cohort,
            );
        }
        evidence.write(claude_sample_rel, &claude_sample_json);

        // 3. 未知 harness 格式（Pi／Copilot）：禁止猜測事件格式或把自述當用量；沿用 Unobservable 與既有預留上限。
        let mut sub_13 = fixture.submission("owner-ctrl-13", "13", &workflow);
        sub_13.authorization.measurement_freeze = Some(freeze.freeze_digest);
        fixture.submit(&sub_13, &workflow);
        write::close_claim(
            &fixture.store,
            &sub_13.claim,
            &Closure::Reject {
                reason: NonEmptyString::new("closed for unobservable control").unwrap(),
                decided_by: DecisionId::from("decide-owner-ctrl-13"),
            },
            (now() - 1) as i64,
            0,
        )
        .unwrap();

        let unknown_raw =
            b"{\"event\":\"turn_end\",\"usage\":{\"input_tokens\":5,\"output_tokens\":5}}\n";
        let unknown_raw_rel = "control-group/raw/owner#repo#13.direct-subagent.jsonl";
        let unknown_sample_rel = "control-group/owner#repo#13.json";
        evidence.write_bytes(unknown_raw_rel, unknown_raw);
        let files_with_13 = out_files(&evidence.out);
        let facts_after_13 = facts_next(&fixture);
        let evidence_after_13 = evidence_rows(&fixture);

        for (harness, model) in [("pi", "gemini-4-argon"), ("copilot", "mai-code-1.1-flash")] {
            let mut self_reported = claude_sample_json.clone();
            self_reported["pair"] = serde_json::json!({"repo": "owner/repo", "issue": "13"});
            self_reported["control_issue"] = serde_json::json!(10);
            self_reported["agent_model"] = serde_json::json!({"harness": harness, "model": model});
            self_reported["usage_source"] = serde_json::json!("harness_events");
            self_reported["raw_usage_digest"] = serde_json::json!(sha256_hex(unknown_raw));
            self_reported["input_tokens"] = serde_json::json!(5);
            self_reported["output_tokens"] = serde_json::json!(5);
            self_reported["cache_read_tokens"] = serde_json::json!(0);
            self_reported["cache_write_tokens"] = serde_json::json!(0);
            self_reported["requests"] = serde_json::json!(1);
            evidence.write(unknown_sample_rel, &self_reported);
            let files_expected = out_files(&evidence.out);
            assert_eq!(files_expected.len(), files_with_13.len() + 1);

            let refused_lines = fixture.finalize_refused(&evidence.out);
            assert!(
                refused_lines
                    .iter()
                    .any(|line| line == "(u) control owner/repo#13: control usage unobservable"),
                "{harness} 自述或未驗證事件格式必須被 (u) 拒絕：{refused_lines:?}"
            );
            assert_no_evidence_written(&files_expected, facts_after_13, evidence_after_13);
        }

        // 改為 Unobservable：finalize 不觸發 (u)，report --cohort --control-group 以 vertex 預留上限（32 * 4_000 = 128 micros）計價。
        let mut unobservable_pi = claude_sample_json.clone();
        unobservable_pi["pair"] = serde_json::json!({"repo": "owner/repo", "issue": "13"});
        unobservable_pi["control_issue"] = serde_json::json!(10);
        unobservable_pi["agent_model"] =
            serde_json::json!({"harness": "pi", "model": "gemini-4-argon"});
        unobservable_pi["usage_source"] = serde_json::json!("unobservable");
        unobservable_pi["raw_usage_digest"] = serde_json::json!(sha256_hex(unknown_raw));
        unobservable_pi["input_tokens"] = serde_json::json!(0);
        unobservable_pi["output_tokens"] = serde_json::json!(0);
        unobservable_pi["cache_read_tokens"] = serde_json::json!(0);
        unobservable_pi["cache_write_tokens"] = serde_json::json!(0);
        unobservable_pi["requests"] = serde_json::json!(0);
        evidence.write(unknown_sample_rel, &unobservable_pi);

        let cohort_both = fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--format",
                "json",
                "--forge-wait-secs",
                "0",
                "--control-group",
                control_dir.to_str().unwrap(),
            ],
            true,
            None,
        );
        assert!(
            cohort_both.status.success(),
            "{}",
            String::from_utf8_lossy(&cohort_both.stderr)
        );
        let report_both: CohortReportView = serde_json::from_slice(&cohort_both.stdout).unwrap();
        assert_eq!(report_both.control.len(), 2);
        let pi_loaded = report_both
            .control
            .iter()
            .find(|sample| sample.pair.issue == "13")
            .unwrap();
        assert_eq!(pi_loaded.usage_source, UsageSourceKind::Unobservable);
        assert_eq!(pi_loaded.control_issue, Some(10));
        assert!(
            pi_loaded
                .notes
                .contains("reserve_units_per_job=32; profile=vertex"),
            "{}",
            pi_loaded.notes
        );
        // 兩組配對：Thala 總成本 = 182 + 0 = 182 micros；對照臂總成本 = 91 + 128 = 219 micros → 182_000 / 219 = 831 milli。
        assert_eq!(report_both.cost_ratio_milli, Some(831));

        let files_expected = out_files(&evidence.out);
        let valid_both = fixture.finalize_output(&evidence.out);
        let valid_both_stderr = String::from_utf8_lossy(&valid_both.stderr);
        assert_eq!(valid_both.status.code(), Some(3), "{valid_both_stderr}");
        assert!(
            !valid_both_stderr
                .lines()
                .any(|line| line.starts_with("(u)")),
            "Unobservable 且 raw digest 相符時不得出 (u)：{valid_both_stderr}"
        );
        assert_no_evidence_written(&files_expected, facts_after_13, evidence_after_13);
    }

    /// F-FRZ5：repo 凍結檔被改一欄（含重算 freeze_digest、只改 digest 欄、無法解析）→ (e) FreezeDrift、
    /// `--finalize` 拒；與凍結一致時不出 (e)（反例：照常定稿）。
    #[test]
    fn m5_frz5_repo_freeze_drift_blocks_finalize() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let drift = |fixture: &Fixture| {
            fixture
                .finalize_refused(&evidence.out)
                .iter()
                .any(|blocker| blocker == "(e) FreezeDrift")
        };
        let blockers = fixture.finalize_refused(&evidence.out);
        assert!(
            !blockers
                .iter()
                .any(|blocker| matches!(blocker_letter(blocker), 'e' | 'l')),
            "{blockers:?}"
        );
        let mut drifted = fixture.freeze.clone();
        drifted.skip_cap += 1;
        evidence.write("freeze.json", &drifted);
        assert!(drift(&fixture), "改一欄");
        drifted.freeze_digest = freeze_digest(&drifted);
        evidence.write("freeze.json", &drifted);
        assert!(drift(&fixture), "重算 digest 也不得蓋過庫內");
        let mut relabelled = fixture.freeze.clone();
        relabelled.freeze_digest = Digest([5; 32]);
        evidence.write("freeze.json", &relabelled);
        assert!(drift(&fixture), "只改 digest 欄");
        evidence.write_bytes("freeze.json", b"{");
        assert!(drift(&fixture), "無法解析");
        evidence.write("freeze.json", &fixture.freeze);
        assert!(!drift(&fixture), "還原後不得出 (e)");
    }

    /// F-BYP7：`--out` 所在 checkout HEAD＝m5-trial／m5-inject → 退出 3、只列 (n)、不組報表；＝m5-evidence →
    /// 通過此項（其餘鎖照常判）；其他分支或不在 git checkout → 組報表並以 (n) 阻擋（反例：寫進 trial）。
    #[test]
    fn m5_byp7_finalize_out_dir_refused_on_trial_or_inject_checkout() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        for branch in ["m5-trial", "m5-inject"] {
            evidence.checkout(branch);
            let blockers = fixture.finalize_refused(&evidence.out);
            assert_eq!(blockers.len(), 1, "{branch}: {blockers:?}");
            assert!(
                blockers[0].starts_with("(n)") && blockers[0].contains(branch),
                "{blockers:?}"
            );
        }
        evidence.checkout("m5-evidence");
        let blockers = fixture.finalize_refused(&evidence.out);
        assert!(
            !blockers.iter().any(|blocker| blocker.starts_with("(n)")),
            "{blockers:?}"
        );
        assert!(
            blockers.iter().any(|blocker| blocker.starts_with("(b)")),
            "{blockers:?}"
        );
        evidence.checkout("scratch");
        let blockers = fixture.finalize_refused(&evidence.out);
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker.starts_with("(n)") && blocker.contains("scratch")),
            "{blockers:?}"
        );
        assert!(
            blockers.iter().any(|blocker| blocker.starts_with("(b)")),
            "{blockers:?}"
        );
        let loose = fixture.root.path().join("loose");
        fs::create_dir_all(&loose).unwrap();
        let blockers = fixture.finalize_refused(&loose);
        assert!(
            blockers.iter().any(|blocker| blocker.starts_with("(n)")),
            "{blockers:?}"
        );
    }

    /// 定稿鎖全數通過的報表，與 `report --finalize` 寫出前相同：blockers 清空、finalizable。
    fn finalizable(fixture: &Fixture, evidence: &Evidence) -> CohortReportView {
        let mut report = passing_baseline(fixture, evidence);
        report.blockers = lock_blockers(
            &evidence.out,
            &fixture.freeze,
            &mut report,
            now(),
            &fixture.store,
            Some(&evidence.out.join("host-egress")),
        );
        assert_eq!(report.blockers, Vec::<String>::new());
        report.finalizable = true;
        report
    }

    /// 測試端獨立走訪：out 目錄下所有一般檔（遞迴、不跟 symlink）的相對路徑（`/` 分隔）→ 內容。
    fn regular_files(out: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(directory: &std::path::Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                let relative = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                let metadata = fs::symlink_metadata(entry.path()).unwrap();
                if metadata.is_dir() {
                    walk(&entry.path(), &relative, files);
                } else if metadata.is_file() {
                    files.insert(relative, fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(out, "", &mut files);
        files
    }

    /// 逐檔重算 sha256（頂層 manifest.json 自身除外）。
    fn recompute(out: &std::path::Path) -> BTreeMap<String, String> {
        regular_files(out)
            .into_iter()
            .filter(|(path, _)| path != "manifest.json")
            .map(|(path, bytes)| (path, sha256_hex(&bytes)))
            .collect()
    }

    /// manifest 與重算不符的相對路徑（任一邊缺少也算），依路徑排序。
    fn manifest_mismatches(out: &std::path::Path) -> Vec<String> {
        let manifest: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(out.join("manifest.json")).unwrap()).unwrap();
        let actual = recompute(out);
        manifest
            .keys()
            .chain(actual.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|path| manifest.get(*path) != actual.get(*path))
            .cloned()
            .collect()
    }

    /// F-RPT7：定稿寫出 report.json、report.md、follow-up-issues.json 與 manifest.json；manifest＝out 目錄所有一般
    /// 檔（含主 agent 放入的巢狀檔；symlink 與 manifest 自身除外）依路徑排序的 sha256，逐檔重算相符；改一檔或多一
    /// 檔即不符（反例：不符仍通過）；再次定稿拒絕且位元不變。
    #[test]
    fn manifest_write_failure_is_retryable() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let report = finalizable(&fixture, &evidence);
        fs::create_dir(evidence.out.join(".manifest.json.tmp")).unwrap();
        assert!(write_evidence(&evidence.out, &report, &[], "report text").is_err());
        fs::remove_dir(evidence.out.join(".manifest.json.tmp")).unwrap();
        assert!(write_evidence(&evidence.out, &report, &[], "report text").is_ok());
    }

    #[test]
    fn completed_finalize_is_immutable() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let report = finalizable(&fixture, &evidence);
        write_evidence(&evidence.out, &report, &[], "report text").unwrap();
        fs::remove_file(evidence.out.join("follow-up-issues.json")).unwrap();
        assert!(write_evidence(&evidence.out, &report, &[], "replacement").is_err());
        assert_eq!(evidence.read("report.md"), b"report text\n");
    }

    #[test]
    fn m5_rpt7_output_dir_manifest_digests_match() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let report = finalizable(&fixture, &evidence);
        evidence.write_bytes("egress/t2-job.jsonl", b"{\"verdict\":\"clean\"}\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            evidence.out.join("freeze.json"),
            evidence.out.join("linked.json"),
        )
        .unwrap();
        let files = write_evidence(&evidence.out, &report, &[], "report text").unwrap();

        let manifest_bytes = evidence.read("manifest.json");
        let manifest: BTreeMap<String, String> = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(
            manifest_bytes,
            [
                serde_json::to_vec_pretty(&manifest).unwrap(),
                b"\n".to_vec()
            ]
            .concat(),
            "依路徑排序、結尾換行"
        );
        assert_eq!(manifest.len(), files);
        assert_eq!(manifest, recompute(&evidence.out));
        for name in [
            "report.json",
            "report.md",
            "follow-up-issues.json",
            "freeze.json",
            "price-table.json",
            "issues.json",
            RAW_PATH,
            "egress/t2-job.jsonl",
        ] {
            assert!(manifest.contains_key(name), "{name}: {manifest:?}");
        }
        assert!(manifest.keys().any(|path| path.starts_with("rc-subset/")));
        assert!(!manifest.contains_key("manifest.json"));
        assert!(!manifest.contains_key("linked.json"), "symlink 不列入");
        let json = evidence.read("report.json");
        assert_eq!(
            json,
            [serde_json::to_vec_pretty(&report).unwrap(), b"\n".to_vec()].concat()
        );
        assert_eq!(
            serde_json::from_slice::<CohortReportView>(&json).unwrap(),
            report
        );
        assert_eq!(evidence.read("report.md"), b"report text\n");
        assert_eq!(evidence.read("follow-up-issues.json"), b"[]\n");
        assert_eq!(manifest_mismatches(&evidence.out), Vec::<String>::new());

        let freeze = evidence.read("freeze.json");
        evidence.write_bytes("freeze.json", &[freeze.as_slice(), b" "].concat());
        assert_eq!(manifest_mismatches(&evidence.out), ["freeze.json"]);
        evidence.write_bytes("freeze.json", &freeze);
        evidence.write_bytes("faults/late.jsonl", b"{}\n");
        assert_eq!(manifest_mismatches(&evidence.out), ["faults/late.jsonl"]);
        fs::remove_file(evidence.out.join("faults/late.jsonl")).unwrap();
        assert_eq!(manifest_mismatches(&evidence.out), Vec::<String>::new());

        let before = regular_files(&evidence.out);
        let refusal = write_evidence(&evidence.out, &report, &[], "other text").unwrap_err();
        assert!(
            refusal
                .iter()
                .any(|line| line.contains("follow-up-issues.json")),
            "{refusal:?}"
        );
        assert_eq!(regular_files(&evidence.out), before, "定稿後不重判、不改寫");
    }

    /// F-SEC1（報表部分）：out 目錄任一檔、要寫出的內容或檔名命中憑證／個人絕對路徑樣式 → 拒絕、一個檔都不寫，
    /// 拒絕訊息只有檔名與樣式代號；正常定稿輸出 0 命中；本包的 tests fixture 檔與對照組 schema 0 命中（反例：命中
    /// 仍寫出、拒絕訊息含命中內容）。合成值皆以拼接產生，本檔自身因此掃描乾淨。
    #[test]
    fn m5_sec1_no_credential_material_in_reports_logs_fixtures() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let report = finalizable(&fixture, &evidence);
        let none_written = |case: &str| {
            for name in [
                "report.json",
                "report.md",
                "follow-up-issues.json",
                "manifest.json",
            ] {
                assert!(!evidence.out.join(name).exists(), "{case}: {name} 不得寫出");
            }
        };
        let windows_profile = ["C:", "\\", "Us", "ers\\", "someone"].concat();
        let samples = [
            ("R01", ["sk", "-ant-", "fixture"].concat()),
            ("R02", ["SK", "-proj-", "fixture"].concat()),
            ("R03", ["sk", "-", &"a1_-".repeat(4)].concat()),
            ("R04", ["Authorization: ", "Bear", "er fixture"].concat()),
            ("R05", ["gh", "p_", "fixture"].concat()),
            ("R06", ["github", "_pat_", "fixture"].concat()),
            ("R07", ["-----", "BEGIN ", "CERTIFICATE-----"].concat()),
            ("R08", ["/ho", "me/", "someone/work"].concat()),
            ("R08", ["/Us", "ers/", "someone/work"].concat()),
            ("R08", windows_profile.clone()),
        ];
        for (code, secret) in &samples {
            assert_eq!(secret_scan(secret.as_bytes()), [*code], "{code}");
            // Debug 跳脫與 JSON 相同：反斜線成對出現。
            evidence.write_bytes(
                "faults/leak.jsonl",
                format!("{{\"note\":{secret:?}}}\n").as_bytes(),
            );
            let refusal = write_evidence(&evidence.out, &report, &[], "report text").unwrap_err();
            assert_eq!(
                refusal,
                [format!("secret_scan faults/leak.jsonl: {code}")],
                "{code}"
            );
            assert!(!refusal.iter().any(|line| line.contains(secret.as_str())));
            none_written(code);
        }
        fs::remove_file(evidence.out.join("faults/leak.jsonl")).unwrap();
        // 字詞邊界與長度：不足 16 字元的 sk 前綴、黏在字詞中的授權字樣、相對路徑都不算命中。
        for clean in [
            ["sk", "-short"].concat(),
            ["un", "bear", "erable"].concat(),
            ["docs/", "us", "ers/guide"].concat(),
        ] {
            assert_eq!(secret_scan(clean.as_bytes()), Vec::<&str>::new(), "{clean}");
        }

        // 要寫出的內容本身命中：report.json（JSON 跳脫後的反斜線）與 report.md。
        let leaky = with(&report, |report| {
            report.signoff_gaps = vec![windows_profile.clone()]
        });
        let refusal = write_evidence(&evidence.out, &leaky, &[], "report text").unwrap_err();
        assert_eq!(refusal, ["secret_scan report.json: R08"]);
        none_written("report.json");
        let refusal = write_evidence(&evidence.out, &report, &[], &samples[0].1).unwrap_err();
        assert_eq!(refusal, ["secret_scan report.md: R01"]);
        none_written("report.md");

        // 檔名本身命中：不印檔名，manifest 因列入該路徑也命中。
        let token = ["gh", "p_", "name"].concat();
        let named = format!("faults/{token}.jsonl");
        evidence.write_bytes(&named, format!("{token}\n").as_bytes());
        let refusal = write_evidence(&evidence.out, &report, &[], "report text").unwrap_err();
        assert_eq!(refusal.len(), 2, "{refusal:?}");
        assert!(!refusal.iter().any(|line| line.contains(&token)));
        assert!(refusal.contains(&"secret_scan manifest.json: R05".to_owned()));
        none_written("file name");
        fs::remove_file(evidence.out.join(&named)).unwrap();

        // 正常定稿：每個輸出檔與相對路徑都 0 命中。
        write_evidence(&evidence.out, &report, &[], "report text").unwrap();
        for (path, bytes) in regular_files(&evidence.out) {
            assert_eq!(secret_scan(&bytes), Vec::<&str>::new(), "{path}");
            assert_eq!(secret_scan(path.as_bytes()), Vec::<&str>::new(), "{path}");
        }

        // 本包的 tests fixture 檔與對照組 schema。
        let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for path in [
            crate_dir.join("tests").join("m5_report.rs"),
            crate_dir
                .join("..")
                .join("..")
                .join("docs")
                .join("m5-control-group.schema.json"),
        ] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(
                secret_scan(&fs::read(&path).unwrap()),
                Vec::<&str>::new(),
                "{name}"
            );
        }
    }

    const FORMAL_OWNER: &str = "owner@example.invalid";

    fn formal_signoff(id: &str, subject: &str, subject_ref: &str) -> serde_json::Value {
        serde_json::json!({
            "signoff_id": id,
            "subject": subject,
            "subject_ref": subject_ref,
            "note": "owner batch",
            "signed_date": "2026-10-28"
        })
    }

    pub(crate) struct FormalFinalizeFixture {
        pub(crate) fixture: Fixture,
        pub(crate) evidence: Evidence,
        pub(crate) signoffs_path: std::path::PathBuf,
        pub(crate) host_egress_dir: std::path::PathBuf,
        pub(crate) control_dir: std::path::PathBuf,
        pub(crate) ops_input: String,
        pub(crate) base_commit: String,
        pub(crate) files_baseline: BTreeSet<String>,
        pub(crate) file_bytes_baseline: BTreeMap<String, Vec<u8>>,
    }

    /// 子項 5／6 私有正式路徑 fixture 建立函式：
    /// 重用 Fixture::with_freeze、Evidence、trial_acceptance_at 與子項 1 的 store 並行視窗資料。
    /// 建立真本機 git base／trial／evidence 分支及既有 host-fetched audit ref，凍結 base_commit 與它一致；
    /// 所有定稿需要的 cohort、並行探針／摘要、ops 簽收、價格表、對照 raw、最後 build 子集與簽註均由既有 store API
    /// 或既有 evidence 格式準備。不修改 CLI 回傳的 CohortReportView，不清 blockers，不把 helper 計算結果當 CLI 成功。
    fn setup_formal_finalize_fixture() -> FormalFinalizeFixture {
        setup_formal_finalize_fixture_with_preflight(|_| {})
    }

    #[cfg(all(unix, feature = "test-support"))]
    fn observe_daemon_witness_scan(fixture: &Fixture) -> Result<(), String> {
        use std::thread;
        use std::time::{Duration, Instant};
        use thala_domain::intervention::InterventionSourceKind;

        // Run before synthetic launched jobs are installed. The daemon uses this report's actual
        // store, and the intact runtime epoch guard remains part of the acceptance.
        // This witness fixture has no trial/control jobs yet; report its actual zero usage.
        let mut report_connection = open_path(&fixture.root.path().join("state.sqlite"))
            .map_err(|error| error.to_string())?;
        write::record_control_group_report(
            &mut report_connection,
            0,
            thala_domain::trial::EnvelopeCondition::Within,
            now(),
        )
        .map_err(|error| error.to_string())?;
        drop(report_connection);
        let runtime = common::TestRuntime::new().map_err(|error| error.to_string())?;
        let mut config = common::daemon_config(&runtime).map_err(|error| error.to_string())?;
        let state_db = fixture.root.path().join("state.sqlite");
        config.paths.state_db = state_db.to_string_lossy().into_owned();
        let state_dir = std::path::PathBuf::from(&config.paths.state_dir);
        let mut daemon = common::daemon::spawn_daemon(&runtime, &config)
            .map_err(|error| format!("spawn real daemon and Core: {error}"))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let doctor_path = state_dir.join("daemon-doctor.json");
        let mut first_doctor_write = None;
        loop {
            if let Some(status) = daemon.try_wait().map_err(|error| error.to_string())? {
                return Err(format!(
                    "daemon exited before a tick: {status}; {}",
                    common::daemon::stderr_text(&daemon)
                ));
            }
            let ready = state_dir.join("daemon-ready.json").is_file();
            let core = state_dir.join("core-runtime.json").is_file();
            let doctor_modified = fs::metadata(&doctor_path)
                .and_then(|metadata| metadata.modified())
                .ok();
            if ready && core {
                if let Some(modified) = doctor_modified {
                    match first_doctor_write {
                        None => first_doctor_write = Some(modified),
                        Some(first) if modified > first => break,
                        _ => {}
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "daemon tick/Core readiness timed out: {}",
                    common::daemon::core_restart_diagnostic(&mut daemon, &runtime)
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
        let witness_conn = open_path(&state_db).map_err(|error| error.to_string())?;
        let verdicts = facts::witness_check(&witness_conn).map_err(|error| error.to_string())?;
        if !verdicts.is_empty() {
            return Err(format!(
                "daemon witness result must be consistent: {verdicts:?}"
            ));
        }
        let interventions =
            facts::load_interventions(&witness_conn).map_err(|error| error.to_string())?;
        if interventions
            .iter()
            .any(|row| row.source == InterventionSourceKind::DetectedByWitness)
        {
            return Err(
                "consistent daemon witness scan wrote a detected-by-witness intervention".into(),
            );
        }
        drop(witness_conn);
        drop(daemon);
        Ok(())
    }

    fn setup_formal_finalize_fixture_with_preflight(
        preflight: impl FnOnce(&Fixture),
    ) -> FormalFinalizeFixture {
        use thala_domain::authorization::AgentModel;
        use thala_domain::budget::{
            Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, SettlementKey, Units,
        };
        use thala_domain::closure::Closure;
        use thala_domain::git_operation::{GitOperation, GitOperationKind};
        use thala_domain::ids::{
            BranchName, BudgetId, ClaimId, CommitId, DecisionId, LedgerEntryId, OperationId,
            RepoId, ReservationId, Seq,
        };
        use thala_domain::job::JobRef;
        use thala_domain::measurement::{freeze_digest, PriceRecord, PriceTableRecord};
        use thala_domain::ship_candidate::TargetTip;
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};

        let mut fixture = Fixture::for_formal_host_finalize();
        preflight(&fixture);

        // 1. 真本機 git target repo（config.repo_dir）：base, m5-trial, m5-evidence 分支與 host audit ref。
        let repo_dir = fixture.root.path().join("managed");
        fs::create_dir_all(&repo_dir).unwrap();
        let empty_gitconfig = fixture.root.path().join("empty-gitconfig");
        fs::write(&empty_gitconfig, b"").unwrap();
        let git = |args: &[&str]| -> String {
            let output = Command::new("git")
                .current_dir(&repo_dir)
                .args(["-c", "init.defaultBranch=main"])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &empty_gitconfig)
                .env("HOME", fixture.root.path())
                .env("XDG_CONFIG_HOME", fixture.root.path())
                .env("GIT_AUTHOR_NAME", "Thala Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
                .env("GIT_COMMITTER_NAME", "Thala Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init"]);
        git(&["commit", "--allow-empty", "-m", "base"]);
        let base_commit = git(&["rev-parse", "HEAD"]);
        git(&["branch", "base"]);
        git(&["branch", "m5-trial"]);
        git(&["branch", "m5-evidence"]);
        git(&["update-ref", "refs/thala/audit/1", &base_commit]);

        // 2. 凍結價格表（涵蓋測試四種模型單價）與 base_commit，重新安裝凍結。
        let price_table = PriceTableRecord {
            revision: "m5-price-1".into(),
            effective_date: "2026-10-26".into(),
            currency: "USD".into(),
            entries: vec![
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "claude".into(),
                        model: "claude-haiku-5-5".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 5_000,
                    cache_read_micros_per_mtok: 2_000,
                    cache_write_micros_per_mtok: 3_000,
                    per_request_micros: None,
                },
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "claude".into(),
                        model: "haiku".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 5_000,
                    cache_read_micros_per_mtok: 2_000,
                    cache_write_micros_per_mtok: 3_000,
                    per_request_micros: None,
                },
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "pi".into(),
                        model: "gemini-4-argon".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 4_000,
                    cache_read_micros_per_mtok: 500,
                    cache_write_micros_per_mtok: 2_000,
                    per_request_micros: None,
                },
                PriceRecord {
                    agent_model: AgentModel {
                        harness: "copilot".into(),
                        model: "mai-code-1.1-flash".into(),
                    },
                    input_micros_per_mtok: 1_000,
                    output_micros_per_mtok: 2_000,
                    cache_read_micros_per_mtok: 500,
                    cache_write_micros_per_mtok: 1_000,
                    per_request_micros: None,
                },
            ],
        };
        write::supersede_measurement_freeze(
            &fixture.store,
            "install formal price table and base commit",
        )
        .unwrap();
        fixture.freeze.base_commit = base_commit.clone();
        fixture.freeze.price_table_digest = Digest::of(&price_table);
        fixture.freeze.issue_registry_digest = Digest::of(&registry(&fixture.freeze.target_repo));
        fixture.freeze.freeze_digest = freeze_digest(&fixture.freeze);
        write::install_measurement_freeze(&fixture.store, &fixture.freeze, 500).unwrap();
        fs::write(
            fixture.root.path().join("price-table.json"),
            serde_json::to_vec_pretty(&price_table).unwrap(),
        )
        .unwrap();

        // 3. 配置 config.json（指向真 git 目錄、owner 識別與 vertex profile）
        let config_path = fixture.root.path().join("config.json");
        let mut config_json: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config_json["repo_dir"] = serde_json::json!(repo_dir);
        config_json["owner_git_identities"] = serde_json::json!([FORMAL_OWNER]);
        config_json["api_profiles"] = serde_json::json!([
            {
                "profile": "vertex",
                "endpoint": "google_vertex",
                "base_url": "https://vertex.example.invalid",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": 32,
                "budget_version": 1,
                "provider_env": {}
            }
        ]);
        fs::write(
            &config_path,
            serde_json::to_vec_pretty(&config_json).unwrap(),
        )
        .unwrap();

        // 4. Evidence 目錄初始化（在真 git checkout 分支 m5-evidence）
        let evidence = Evidence::new(&fixture);
        evidence.rc_subset(fixture.freeze.rc_build_id, true);

        // 5. 對照組樣本與 raw 事件檔
        let claude_raw = concat!(
            "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-haiku-5-5\"}\n",
            "{\"type\":\"result\",\"num_turns\":1,\"usage\":{\"input_tokens\":2,\"output_tokens\":1,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}\n",
            "{\"type\":\"result\",\"num_turns\":2,\"usage\":{\"input_tokens\":19,\"output_tokens\":7,\"cache_read_input_tokens\":11,\"cache_creation_input_tokens\":5}}\n"
        )
        .as_bytes();
        let claude_sample_json = serde_json::json!({
            "pair": {"repo": "owner/repo", "issue": "12"},
            "control_issue": 11,
            "arm": "direct_subagent",
            "agent_model": {"harness": "claude", "model": "haiku"},
            "reviewer": {"harness": "claude", "model": "sonnet"},
            "usage_source": "harness_events",
            "raw_usage_digest": sha256_hex(claude_raw),
            "size_bucket": "small",
            "harness_version": "1.0.0",
            "image_id": "sha256:fixture",
            "base_commit": base_commit.clone(),
            "started_unix": 100,
            "finished_unix": 190,
            "input_tokens": 19,
            "output_tokens": 7,
            "cache_read_tokens": 11,
            "cache_write_tokens": 5,
            "requests": 2,
            "first_review_passed": true,
            "mergeable": true,
            "integration_gate_passed": true,
            "scratch_merged": true,
            "regression_found": false,
            "rework_rounds": 0,
            "interventions": 0,
            "load_avg_start_milli": 400,
            "notes": "adjacent pair 12->11"
        });
        evidence.write("control-group/owner#repo#12.json", &claude_sample_json);
        evidence.write_bytes(
            "control-group/raw/owner#repo#12.direct-subagent.jsonl",
            claude_raw,
        );

        // 6. Cohort items 12..=16（5 closed items 滿足 min_cohort_items）
        // 若 preflight/daemon 週期將 intake 關閉（如缺乏對照臂回報），依 §5 營運開放 intake 後再收件。
        let _ = thala_store::write::set_dispatch_gate_checked(
            &fixture.store,
            thala_domain::release::DispatchGateReason::IntakeClosed,
            "operator",
            "operator opened intake",
            false,
        );
        let workflow = workflow();
        for issue in 12..=16 {
            let mut record =
                fixture.submission(&format!("closed-{issue}"), &issue.to_string(), &workflow);
            record.authorization.measurement_freeze = Some(fixture.freeze.freeze_digest);
            fixture.submit(&record, &workflow);
            write::close_claim(
                &fixture.store,
                &record.claim,
                &Closure::Reject {
                    reason: NonEmptyString::new("rejected").unwrap(),
                    decided_by: DecisionId::from(format!("reject-{issue}")),
                },
                (now() - 4) as i64,
                0,
            )
            .unwrap();
        }

        // 7. 並行探針、egress summary 與 host egress evidence（重用 trial_acceptance_at，started 跨過 2400 秒）
        let started = now().saturating_sub(2_400);
        let runtime_instance_id: String = fixture
            .store
            .query_row(
                "SELECT coalesce((SELECT runtime_instance_id FROM runtime_instances ORDER BY created_seq DESC LIMIT 1), 'acceptance')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        trial_acceptance_at_runtime(
            &fixture,
            &evidence,
            &AcceptanceFaults::default(),
            started,
            &runtime_instance_id,
        );

        // 8. 重用子項 1 的 store 並行視窗、預留對帳、queue telemetry 與 git target tip 事實
        let next_seq = || -> Seq {
            Seq(fixture
                .store
                .query_row(
                    "SELECT next FROM sequence WHERE name = 'facts'",
                    [],
                    |row| row.get(0),
                )
                .unwrap())
        };
        let audit_job = JobRef {
            job: JobId::from("acceptance-0"),
            attempt: 1,
        };
        for (id, kind, amount, key) in [
            ("e-reserve", LedgerKind::Reserve, 10, None),
            ("e-settle-1", LedgerKind::Settle, 4, Some("k1")),
            ("e-settle-2", LedgerKind::Settle, 4, Some("k2")),
        ] {
            write::insert_ledger_entry(
                &fixture.store,
                &LedgerEntry {
                    id: LedgerEntryId::from(id),
                    budget: BudgetId::from("budget-closed-12"),
                    reservation: ReservationId::from("acceptance-0"),
                    kind,
                    amount: Units(amount),
                    job: matches!(kind, LedgerKind::Settle).then(|| audit_job.clone()),
                    settlement_key: key.map(SettlementKey::new),
                    seq: next_seq(),
                },
            )
            .unwrap();
        }
        write::insert_budget(
            &fixture.store,
            &Budget::new(
                BudgetId::from("budget-api"),
                BudgetScope::Api,
                BudgetOwner::Api {
                    provider: "vertex".into(),
                },
                Units(50),
            )
            .unwrap(),
        )
        .unwrap();
        write::insert_ledger_entry(
            &fixture.store,
            &LedgerEntry {
                id: LedgerEntryId::from("e-api-reserve"),
                budget: BudgetId::from("budget-api"),
                reservation: ReservationId::from("res-api"),
                kind: LedgerKind::Reserve,
                amount: Units(7),
                job: None,
                settlement_key: None,
                seq: next_seq(),
            },
        )
        .unwrap();
        write::insert_git_operation(
            &fixture.store,
            &GitOperation {
                id: OperationId::from("op-resync"),
                claim: ClaimId::from("closed-12"),
                kind: GitOperationKind::Resync,
                expected_source: Some(CommitId::from("a".repeat(40))),
                expected_target: Some(TargetTip {
                    repo: RepoId::from(fixture.freeze.target_repo.clone()),
                    branch: BranchName::from(fixture.freeze.trial_branch.clone()),
                    commit: CommitId::from(fixture.freeze.base_commit.clone()),
                }),
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: next_seq(),
                result: None,
            },
        )
        .unwrap();
        let tip = Snapshot::new(
            SnapshotKind::GitTargetTip,
            Seq(1),
            SnapshotBody::GitTargetTip(TargetTip {
                repo: RepoId::from(fixture.freeze.target_repo.clone()),
                branch: BranchName::from(fixture.freeze.trial_branch.clone()),
                commit: CommitId::from(fixture.freeze.base_commit.clone()),
            }),
        )
        .unwrap();
        write::insert_snapshot(&fixture.store, &tip).unwrap();

        // 9. 簽註檔（由 OWNER 透過 git commit 認證加入）
        let signoffs_repo = fixture.root.path().join("signoffs_repo");
        fs::create_dir_all(&signoffs_repo).unwrap();
        let signoffs_git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(&signoffs_repo)
                .args(["-c", "init.defaultBranch=main"])
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &empty_gitconfig)
                .env("HOME", fixture.root.path())
                .env("XDG_CONFIG_HOME", fixture.root.path())
                .env("GIT_AUTHOR_NAME", "Owner")
                .env("GIT_AUTHOR_EMAIL", FORMAL_OWNER)
                .env("GIT_COMMITTER_NAME", "Owner")
                .env("GIT_COMMITTER_EMAIL", FORMAL_OWNER)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "signoffs git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        signoffs_git(&["init"]);
        let signoffs_json = serde_json::json!([
            formal_signoff("so-branch", "branch_protection", "m5-trial"),
            formal_signoff("so-credential", "credential_scope", "vertex"),
            formal_signoff(
                "so-routes",
                "measurement_routes",
                &fixture.freeze.freeze_digest.to_string()
            ),
        ]);
        let signoffs_path = signoffs_repo.join("signoffs.json");
        fs::write(
            &signoffs_path,
            serde_json::to_vec_pretty(&signoffs_json).unwrap(),
        )
        .unwrap();
        signoffs_git(&["add", "signoffs.json"]);
        signoffs_git(&["commit", "-m", "owner signoffs"]);

        // 10. Ops input & store receipt
        let ops_input = ops_jsonl(&[("baseline-op", "exec submit", Some("fixed purpose"))]);
        let action: OperatorActionRecord =
            serde_json::from_str(ops_input.lines().next().unwrap()).unwrap();
        write::record_ops_chain_receipt(&fixture.store, &action.op_id, &action.hash, now())
            .unwrap();

        let host_egress_dir = evidence.out.join("host-egress");
        let control_dir = evidence.out.join("control-group");
        let files_baseline = out_files(&evidence.out);
        let file_bytes_baseline: BTreeMap<String, Vec<u8>> = files_baseline
            .iter()
            .map(|rel| (rel.clone(), fs::read(evidence.out.join(rel)).unwrap()))
            .collect();

        FormalFinalizeFixture {
            fixture,
            evidence,
            signoffs_path,
            host_egress_dir,
            control_dir,
            ops_input,
            base_commit,
            files_baseline,
            file_bytes_baseline,
        }
    }

    /// WP6 5/6：經真 report --cohort --ops-stdin 讀回資料，再真 report --finalize --ops-stdin --bypass-audit --target-ref m5-trial --host-egress DIR。
    /// 斷言退出 0、report.json 的 finalizable=true／blockers 空，並獨立重算 manifest 全部 digest，含 control-group 樣本、raw、report.json、report.md、follow-up-issues.json。
    #[test]
    fn m5_report_cli_finalize_writes_manifest_from_store_facts() {
        let f = setup_formal_finalize_fixture();
        let facts_before = facts_next(&f.fixture);
        let evidence_before = evidence_rows(&f.fixture);

        // 1. 經真 report --cohort --ops-stdin 讀回資料
        let cohort_output = f.fixture.run_cli(
            &[
                "report",
                "--cohort",
                "--ops-stdin",
                "--format",
                "json",
                "--forge-wait-secs",
                "0",
                "--signoffs",
                f.signoffs_path.to_str().unwrap(),
                "--control-group",
                f.control_dir.to_str().unwrap(),
            ],
            true,
            Some(f.ops_input.as_bytes()),
        );
        let cohort_stderr = String::from_utf8_lossy(&cohort_output.stderr);
        assert!(
            cohort_output.status.success(),
            "cohort 執行失敗：{cohort_stderr}"
        );
        assert_eq!(
            facts_next(&f.fixture),
            facts_before,
            "report --cohort 必須唯讀"
        );
        assert_eq!(
            evidence_rows(&f.fixture),
            evidence_before,
            "report --cohort 不得寫入 evidence"
        );
        let cohort_report: CohortReportView =
            serde_json::from_slice(&cohort_output.stdout).unwrap();
        assert_eq!(cohort_report.items.len(), 5);
        assert_eq!(cohort_report.control.len(), 1);
        assert_eq!(cohort_report.control[0].base_commit, f.base_commit);
        assert!(cohort_report.parallel_windows.iter().any(|w| w.certified));
        assert!(
            cohort_report.signoff_gaps.is_empty(),
            "signoff_gaps: {:?}",
            cohort_report.signoff_gaps
        );

        // 2. 真 report --finalize --ops-stdin --bypass-audit --target-ref m5-trial --host-egress DIR
        let finalize_output = f.fixture.run_cli(
            &[
                "report",
                "--finalize",
                "--ops-stdin",
                "--bypass-audit",
                "--target-ref",
                "m5-trial",
                "--host-egress",
                f.host_egress_dir.to_str().unwrap(),
                "--signoffs",
                f.signoffs_path.to_str().unwrap(),
                "--forge-wait-secs",
                "0",
                "--out",
                f.evidence.out.to_str().unwrap(),
            ],
            false,
            Some(f.ops_input.as_bytes()),
        );
        let finalize_stderr = String::from_utf8_lossy(&finalize_output.stderr);
        assert!(
            finalize_output.status.success(),
            "定稿必須退出 0（成功），got stderr:\n{finalize_stderr}"
        );
        let stdout_text = String::from_utf8_lossy(&finalize_output.stdout);
        assert!(
            stdout_text.contains("定稿完成：manifest.json 列"),
            "stdout: {stdout_text}"
        );

        // 3. 斷言 report.json 的 finalizable=true、blockers 空
        let report_file = f.evidence.out.join("report.json");
        assert!(report_file.exists(), "report.json 必須產生");
        let report_bytes = fs::read(&report_file).unwrap();
        let report_view: CohortReportView = serde_json::from_slice(&report_bytes).unwrap();
        assert!(
            report_view.finalizable,
            "report.json finalizable 必須為 true"
        );
        assert!(
            report_view.blockers.is_empty(),
            "report.json blockers 必須為空，got: {:?}",
            report_view.blockers
        );

        // 4. 斷言 report.md 與 follow-up-issues.json 產生且格式正確
        let md_file = f.evidence.out.join("report.md");
        assert!(md_file.exists(), "report.md 必須產生");
        let md_text = String::from_utf8(fs::read(&md_file).unwrap()).unwrap();
        assert!(
            md_text.contains("X3 bypass audit：Clean"),
            "report.md 應含 Clean bypass 稽核：{md_text}"
        );
        // P8a（owner R84）：定稿報表一律帶外連揭露段；本 fixture 全為 Clean，揭露為「無」。
        assert!(
            md_text.contains("外連揭露（owner R84：模型外連只記錄、揭露，不擋定稿；host 保護違規仍由定稿鎖 (t) 阻擋）：無"),
            "report.md 應含外連揭露段：{md_text}"
        );

        let fu_file = f.evidence.out.join("follow-up-issues.json");
        assert!(fu_file.exists(), "follow-up-issues.json 必須產生");
        let fu_val: serde_json::Value =
            serde_json::from_slice(&fs::read(&fu_file).unwrap()).unwrap();
        assert_eq!(fu_val, serde_json::json!([]));

        // 5. 獨立重算 manifest 全部 digest，含 control-group 樣本、raw、report.json、report.md、follow-up-issues.json
        let manifest_file = f.evidence.out.join("manifest.json");
        assert!(manifest_file.exists(), "manifest.json 必須產生");
        let manifest: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(&manifest_file).unwrap()).unwrap();
        assert!(
            !manifest.contains_key("manifest.json"),
            "manifest.json 不得收錄自己"
        );

        for expected in [
            "control-group/owner#repo#12.json",
            "control-group/raw/owner#repo#12.direct-subagent.jsonl",
            "report.json",
            "report.md",
            "follow-up-issues.json",
            "freeze.json",
            "price-table.json",
            "issues.json",
            "uid-recheck.json",
            "egress/summary.json",
            "host-egress/t2.jsonl",
        ] {
            assert!(
                manifest.contains_key(expected),
                "manifest.json 缺少 {expected}，現有清單：{manifest:?}"
            );
        }
        assert!(
            manifest.keys().any(|k| k.starts_with("rc-subset/")),
            "manifest 必須包含 rc-subset"
        );

        for (rel_path, expected_digest) in &manifest {
            let actual_bytes = fs::read(f.evidence.out.join(rel_path))
                .unwrap_or_else(|e| panic!("檔案 {rel_path} 讀取失敗: {e}"));
            let computed_digest = sha256_hex(&actual_bytes);
            assert_eq!(
                expected_digest, &computed_digest,
                "manifest digest 不符: {rel_path}"
            );
        }

        // 6. 唯讀 store 驗證：facts sequence 與表列未改，禁止加入 store 定稿紀錄
        assert_eq!(
            facts_next(&f.fixture),
            facts_before,
            "finalize 必須對 store 唯讀"
        );
        assert_eq!(
            evidence_rows(&f.fixture),
            evidence_before,
            "finalize 不得新增 store evidence 列"
        );
    }

    /// WP6 子項 13/14：正式 host `thala-ctl exec report`→stdin→候選 binary→finalize 全鏈。
    #[cfg(all(unix, feature = "test-support"))]
    #[test]
    fn m5_report_host_ops_to_daemon_finalize_end_to_end() {
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        use std::process::Stdio;
        let mut daemon_scan = None;
        let f = setup_formal_finalize_fixture_with_preflight(|fixture| {
            daemon_scan = Some(observe_daemon_witness_scan(fixture));
        });

        // Docker adapter 僅在 tempdir；它保留 Docker argv/stdin/exit contract，並把呼叫交給真候選 thala。
        let host_temp = tempfile::tempdir().expect("host transport tempdir");
        let root = host_temp.path();
        let bin = root.join("host-bin");
        fs::create_dir_all(&bin).unwrap();
        let docker_log = root.join("docker-argv.log");
        let stdin_capture = root.join("report-stdin.jsonl");
        let docker = bin.join("docker");
        fs::write(
            &docker,
            r##"#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
[[ "${1:-}" == exec ]] || exit 125
shift
interactive=0
while (($#)); do
  case "$1" in
    -i) interactive=1; shift ;;
    -e|--user) shift 2 ;;
    --) shift; break ;;
    *) break ;;
  esac
done
[[ "${1:-}" == "$THALA_CONTAINER" ]] || exit 125
shift
[[ "${1:-}" == sh ]] || exit 125
shift
[[ "${1:-}" == -c ]] || exit 125
shift 2
shift # shell $0 (thala-ctl)
[[ "${1:-}" == thala ]] || exit 125
shift
if [[ " $* " == *" report "* ]]; then
  if (( interactive )); then
    if tee "$THALA_STDIN_CAPTURE" | env -u THALA_OPS_LOG "$THALA_TEST_BIN" --config "$THALA_TEST_CONFIG" "$@"; then status=0; else status=$?; fi
  else
    if env -u THALA_OPS_LOG "$THALA_TEST_BIN" --config "$THALA_TEST_CONFIG" "$@" </dev/null; then status=0; else status=$?; fi
  fi
else
  if env -u THALA_OPS_LOG "$THALA_TEST_BIN" --config "$THALA_TEST_CONFIG" "$@" </dev/null; then status=0; else status=$?; fi
fi
case "$status" in 0|1|2|3|4|5) exit $((100 + status));; *) exit 106;; esac
"##,
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();

        let host_root = root.join("host");
        let audit_dir = host_root.join("audit");
        fs::create_dir_all(&audit_dir).unwrap();
        let audit_path = audit_dir.join("ops.jsonl");
        fs::write(&audit_path, &f.ops_input).unwrap();
        fs::set_permissions(&audit_path, fs::Permissions::from_mode(0o600)).unwrap();
        let ctl = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container/thala-ctl");
        let test_bin = PathBuf::from(env!("CARGO_BIN_EXE_thala"));
        let test_config = f.fixture.root.path().join("config.json");

        let run_host_report = |arguments: &[&str], caller_stdin: &[u8]| {
            let mut child = Command::new("bash")
                .arg("-c")
                .arg("thala_disk_free_bytes() { printf '%s\\n' 100000000000; }; export -f thala_disk_free_bytes; exec \"$THALA_TEST_CTL\" \"$@\"")
                .arg("thala-ctl")
                .args(arguments)
                .current_dir(root)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("HOME", root)
                .env("THALA_TEST_CTL", &ctl)
                .env("THALA_TEST_BIN", &test_bin)
                .env("THALA_TEST_CONFIG", &test_config)
                .env("THALA_STDIN_CAPTURE", &stdin_capture)
                .env("THALA_HOST_ROOT", &host_root)
                .env("THALA_IMAGE", "thala-test:local")
                .env("THALA_CONTAINER", "thala-runtime")
                .env("THALA_HOST_ROOT_FSTYPE", "ext4")
                .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
                .env("THALA_HOST_DISK_CRITICAL_GIB", "100")
                .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
                .env("DOCKER_LOG", &docker_log)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn actual thala-ctl script");
            child.stdin.take().unwrap().write_all(caller_stdin).unwrap();
            child.wait_with_output().unwrap()
        };

        let before_evidence = evidence_rows(&f.fixture);
        let caller_data = b"CALLER-STDIN-MUST-NOT-REPLACE-HOST-AUDIT\n";
        let cohort = run_host_report(
            &[
                "exec",
                "report",
                "--cohort",
                "--format",
                "json",
                "--forge-wait-secs",
                "0",
                "--signoffs",
                f.signoffs_path.to_str().unwrap(),
                "--control-group",
                f.control_dir.to_str().unwrap(),
            ],
            caller_data,
        );
        let cohort_stdout = String::from_utf8_lossy(&cohort.stdout);
        assert!(
            cohort.status.success(),
            "host cohort report failed: {cohort_stdout} {}",
            String::from_utf8_lossy(&cohort.stderr)
        );
        let cohort_json = cohort_stdout
            .lines()
            .skip(1)
            .map(|line| line.strip_prefix("  ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        let cohort_report: CohortReportView =
            serde_json::from_str(&cohort_json).unwrap_or_else(|error| {
                panic!("host cohort output must contain report JSON: {error}: {cohort_stdout}")
            });
        assert_eq!(cohort_report.operator_audit, OperatorAuditVerdict::Clean);
        assert_eq!(cohort_report.items.len(), 5);
        assert_eq!(cohort_report.control.len(), 1);
        assert!(cohort_report.signoff_gaps.is_empty());
        assert_eq!(
            fs::read(&stdin_capture).unwrap(),
            fs::read(&audit_path).unwrap(),
            "report must consume host audit file via stdin"
        );
        assert!(
            !fs::read(&stdin_capture)
                .unwrap()
                .windows(caller_data.len())
                .any(|w| w == caller_data),
            "caller stdin must not replace host audit"
        );

        let finalize = run_host_report(
            &[
                "exec",
                "report",
                "--finalize",
                "--bypass-audit",
                "--target-ref",
                "m5-trial",
                "--host-egress",
                f.host_egress_dir.to_str().unwrap(),
                "--signoffs",
                f.signoffs_path.to_str().unwrap(),
                "--forge-wait-secs",
                "0",
                "--out",
                f.evidence.out.to_str().unwrap(),
            ],
            caller_data,
        );
        let finalize_stdout = String::from_utf8_lossy(&finalize.stdout);
        assert!(
            finalize.status.success(),
            "host finalize failed: {finalize_stdout} {}",
            String::from_utf8_lossy(&finalize.stderr)
        );
        assert!(
            finalize_stdout.contains("定稿完成：manifest.json 列"),
            "host finalize must expose success: {finalize_stdout}"
        );
        let host_ops = fs::read(&audit_path).unwrap();
        assert_eq!(
            fs::read(&stdin_capture).unwrap(),
            host_ops,
            "finalize must consume the current host audit file"
        );
        assert!(host_ops.starts_with(f.ops_input.as_bytes()));
        let transport = fs::read_to_string(&docker_log).unwrap();
        assert!(
            transport.contains("--ops-stdin"),
            "selector must append --ops-stdin: {transport}"
        );
        assert!(
            transport.contains("THALA_OPS_LOG="),
            "transport must clear container-side audit path: {transport}"
        );
        assert!(
            !transport.contains(host_root.to_string_lossy().as_ref()),
            "host audit path must not be mounted or passed into container: {transport}"
        );
        assert!(
            !transport.contains("-v ") && !transport.contains("--mount"),
            "host audit must not be mounted: {transport}"
        );

        let report_path = f.evidence.out.join("report.json");
        let report_bytes = fs::read(&report_path).unwrap();
        let report_view: CohortReportView = serde_json::from_slice(&report_bytes).unwrap();
        assert!(
            report_view.finalizable,
            "the real report must pass its lock"
        );
        assert!(
            report_view.blockers.is_empty(),
            "unexpected blockers: {:?}",
            report_view.blockers
        );
        assert_eq!(
            report_view.items.len(),
            5,
            "the frozen cohort is loaded from store"
        );
        assert_eq!(
            report_view.control.len(),
            1,
            "the control sample is preserved"
        );
        assert!(
            report_view.signoff_gaps.is_empty(),
            "batch signoffs must validate"
        );
        for required in [
            "control-group/owner#repo#12.json",
            "control-group/raw/owner#repo#12.direct-subagent.jsonl",
            "price-table.json",
            "report.json",
            "report.md",
            "follow-up-issues.json",
        ] {
            assert!(
                f.evidence.out.join(required).is_file(),
                "missing finalized report input/output {required}"
            );
        }
        let manifest: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(f.evidence.out.join("manifest.json")).unwrap())
                .unwrap();
        for (relative, digest) in manifest {
            assert_eq!(
                digest,
                sha256_hex(&fs::read(f.evidence.out.join(&relative)).unwrap()),
                "manifest digest mismatch for {relative}"
            );
        }
        assert_eq!(
            evidence_rows(&f.fixture),
            before_evidence,
            "host report/finalize must not add store evidence or a finalize record"
        );

        // 同一 host entry 的負例沿用此成功 fixture：錯誤 CredentialScope subject_ref 必須拒絕且不落定稿輸出。
        for name in [
            "report.json",
            "report.md",
            "follow-up-issues.json",
            "manifest.json",
        ] {
            fs::remove_file(f.evidence.out.join(name)).unwrap();
        }
        fs::write(
            &f.signoffs_path,
            serde_json::to_vec(&[formal_signoff(
                "so-wrong-scope",
                "credential_scope",
                "copilot",
            )])
            .unwrap(),
        )
        .unwrap();
        let refused = run_host_report(
            &[
                "exec",
                "report",
                "--finalize",
                "--bypass-audit",
                "--target-ref",
                "m5-trial",
                "--host-egress",
                f.host_egress_dir.to_str().unwrap(),
                "--signoffs",
                f.signoffs_path.to_str().unwrap(),
                "--forge-wait-secs",
                "0",
                "--out",
                f.evidence.out.to_str().unwrap(),
            ],
            caller_data,
        );
        let refused_stdout = String::from_utf8_lossy(&refused.stdout);
        assert_eq!(
            refused.status.code(),
            Some(3),
            "blocker must map to host REFUSED: {refused_stdout}"
        );
        assert!(
            refused_stdout.contains("REFUSED"),
            "host must report REFUSED: {refused_stdout}"
        );
        for name in [
            "report.json",
            "report.md",
            "follow-up-issues.json",
            "manifest.json",
        ] {
            assert!(
                !f.evidence.out.join(name).exists(),
                "blocker must not write {name}"
            );
        }
        assert_eq!(
            evidence_rows(&f.fixture),
            before_evidence,
            "refused finalize must not add evidence"
        );
        if let Err(error) = daemon_scan.expect("daemon witness result") {
            panic!("real daemon/Core tick and witness scan are required: {error}");
        }
    }

    /// WP6 5/6：以每案獨立的乾淨 evidence 目錄，分別製造 I-AUD、receipt／witness 不符、FreezeDrift、未定價與簽註缺口，
    /// 逐案斷言具體 blocker、退出 3／REFUSED，以及四個定稿輸出不存在、原輸入檔位元未變。不得因其他 blocker 同時存在就宣稱測到目標項。
    #[test]
    fn m5_report_cli_finalize_blockers_never_write_evidence() {
        let assert_outputs_do_not_exist = |out: &std::path::Path| {
            for name in [
                "report.json",
                "report.md",
                "follow-up-issues.json",
                "manifest.json",
            ] {
                assert!(!out.join(name).exists(), "{name} 不得在定稿失敗時寫出");
            }
        };

        // 1. I-AUD：傳入無法解析的 ops stdin（格式錯誤，產生 OperatorAuditVerdict::Missing）
        {
            let f = setup_formal_finalize_fixture();
            let before_facts = facts_next(&f.fixture);
            let before_ev = evidence_rows(&f.fixture);

            let bad_ops = b"{malformed json}\n";
            let output = f.fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--ops-stdin",
                    "--bypass-audit",
                    "--target-ref",
                    "m5-trial",
                    "--host-egress",
                    f.host_egress_dir.to_str().unwrap(),
                    "--signoffs",
                    f.signoffs_path.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                    "--out",
                    f.evidence.out.to_str().unwrap(),
                ],
                false,
                Some(bad_ops),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(3), "I-AUD 必須退出 3：{stderr}");
            assert!(
                stderr.starts_with("REFUSED"),
                "必須以 REFUSED 起首：{stderr}"
            );
            let blockers: Vec<&str> = stderr.lines().skip(1).collect();
            assert!(!blockers.is_empty(), "必須回報 blocker：{stderr}");
            assert!(
                blockers.iter().all(|line| line.starts_with("(c)")),
                "I-AUD 案不得受其他 blocker 混淆，got:\n{stderr}"
            );
            assert!(
                blockers
                    .iter()
                    .any(|line| line.starts_with("(c) operator_audit=")),
                "未包含 (c) operator_audit：{stderr}"
            );

            assert_outputs_do_not_exist(&f.evidence.out);
            assert_eq!(out_files(&f.evidence.out), f.files_baseline);
            for (rel, bytes) in &f.file_bytes_baseline {
                assert_eq!(
                    &fs::read(f.evidence.out.join(rel)).unwrap(),
                    bytes,
                    "輸入位元不得改寫: {rel}"
                );
            }
            assert_eq!(facts_next(&f.fixture), before_facts, "store 必須唯讀");
            assert_eq!(
                evidence_rows(&f.fixture),
                before_ev,
                "store evidence 列不得增加"
            );
        }

        // 2. receipt／witness 不符：在 store 登記多餘的簽收，但 host 未提供相應 action
        {
            let f = setup_formal_finalize_fixture();
            let before_ev = evidence_rows(&f.fixture);

            write::record_ops_chain_receipt(
                &f.fixture.store,
                "phantom-receipt-op",
                &"0".repeat(64),
                now(),
            )
            .unwrap();
            let facts_after_inject = facts_next(&f.fixture);

            let output = f.fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--ops-stdin",
                    "--bypass-audit",
                    "--target-ref",
                    "m5-trial",
                    "--host-egress",
                    f.host_egress_dir.to_str().unwrap(),
                    "--signoffs",
                    f.signoffs_path.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                    "--out",
                    f.evidence.out.to_str().unwrap(),
                ],
                false,
                Some(f.ops_input.as_bytes()),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(3),
                "receipt mismatch 必須退出 3：{stderr}"
            );
            assert!(
                stderr.starts_with("REFUSED"),
                "必須以 REFUSED 起首：{stderr}"
            );
            let blockers: Vec<&str> = stderr.lines().skip(1).collect();
            assert!(!blockers.is_empty(), "必須回報 blocker：{stderr}");
            assert!(
                blockers
                    .iter()
                    .all(|line| line.starts_with("(d)") || line.starts_with("(s)")),
                "receipt/witness 案不得受其他無關 blocker 混淆，got:\n{stderr}"
            );
            assert!(
                blockers
                    .iter()
                    .any(|line| line.starts_with("(d) witness_mismatches=")),
                "未包含 (d) witness_mismatches：{stderr}"
            );
            assert!(
                blockers
                    .iter()
                    .any(|line| line.starts_with("(s) OpsReceiptMismatch")),
                "未包含 (s) OpsReceiptMismatch：{stderr}"
            );

            assert_outputs_do_not_exist(&f.evidence.out);
            assert_eq!(out_files(&f.evidence.out), f.files_baseline);
            for (rel, bytes) in &f.file_bytes_baseline {
                assert_eq!(
                    &fs::read(f.evidence.out.join(rel)).unwrap(),
                    bytes,
                    "輸入位元不得改寫: {rel}"
                );
            }
            assert_eq!(
                facts_next(&f.fixture),
                facts_after_inject,
                "定稿過程 store 必須唯讀"
            );
            assert_eq!(
                evidence_rows(&f.fixture),
                before_ev,
                "store evidence 列不得增加"
            );
        }

        // 3. FreezeDrift：篡改 evidence.out 中的 freeze.json
        {
            let f = setup_formal_finalize_fixture();
            let before_facts = facts_next(&f.fixture);
            let before_ev = evidence_rows(&f.fixture);

            let freeze_path = f.evidence.out.join("freeze.json");
            let mut freeze_val: serde_json::Value =
                serde_json::from_slice(&fs::read(&freeze_path).unwrap()).unwrap();
            freeze_val["schema_version"] = serde_json::json!(999);
            fs::write(
                &freeze_path,
                serde_json::to_vec_pretty(&freeze_val).unwrap(),
            )
            .unwrap();
            let modified_freeze_bytes = fs::read(&freeze_path).unwrap();

            let output = f.fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--ops-stdin",
                    "--bypass-audit",
                    "--target-ref",
                    "m5-trial",
                    "--host-egress",
                    f.host_egress_dir.to_str().unwrap(),
                    "--signoffs",
                    f.signoffs_path.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                    "--out",
                    f.evidence.out.to_str().unwrap(),
                ],
                false,
                Some(f.ops_input.as_bytes()),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(3),
                "FreezeDrift 必須退出 3：{stderr}"
            );
            assert!(
                stderr.starts_with("REFUSED"),
                "必須以 REFUSED 起首：{stderr}"
            );
            let blockers: Vec<&str> = stderr.lines().skip(1).collect();
            assert!(!blockers.is_empty(), "必須回報 blocker：{stderr}");
            assert!(
                blockers.iter().all(|line| line.starts_with("(e)")),
                "FreezeDrift 案不得受其他無關 blocker 混淆，got:\n{stderr}"
            );
            assert!(
                blockers.contains(&"(e) FreezeDrift"),
                "未包含 (e) FreezeDrift：{stderr}"
            );

            assert_outputs_do_not_exist(&f.evidence.out);
            assert_eq!(out_files(&f.evidence.out), f.files_baseline);
            assert_eq!(fs::read(&freeze_path).unwrap(), modified_freeze_bytes);
            for (rel, bytes) in &f.file_bytes_baseline {
                if rel != "freeze.json" {
                    assert_eq!(
                        &fs::read(f.evidence.out.join(rel)).unwrap(),
                        bytes,
                        "輸入位元不得改寫: {rel}"
                    );
                }
            }
            assert_eq!(facts_next(&f.fixture), before_facts, "store 必須唯讀");
            assert_eq!(
                evidence_rows(&f.fixture),
                before_ev,
                "store evidence 列不得增加"
            );
        }

        // 4. 未定價：篡改 price-table.json 的日期使其 digest 與凍結不符
        {
            let f = setup_formal_finalize_fixture();
            let before_facts = facts_next(&f.fixture);
            let before_ev = evidence_rows(&f.fixture);

            let price_path = f.evidence.out.join("price-table.json");
            let mut price_val: serde_json::Value =
                serde_json::from_slice(&fs::read(&price_path).unwrap()).unwrap();
            price_val["effective_date"] = serde_json::json!("1999-01-01");
            fs::write(&price_path, serde_json::to_vec_pretty(&price_val).unwrap()).unwrap();
            let modified_price_bytes = fs::read(&price_path).unwrap();

            let output = f.fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--ops-stdin",
                    "--bypass-audit",
                    "--target-ref",
                    "m5-trial",
                    "--host-egress",
                    f.host_egress_dir.to_str().unwrap(),
                    "--signoffs",
                    f.signoffs_path.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                    "--out",
                    f.evidence.out.to_str().unwrap(),
                ],
                false,
                Some(f.ops_input.as_bytes()),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(3), "未定價必須退出 3：{stderr}");
            assert!(
                stderr.starts_with("REFUSED"),
                "必須以 REFUSED 起首：{stderr}"
            );
            let blockers: Vec<&str> = stderr.lines().skip(1).collect();
            assert!(!blockers.is_empty(), "必須回報 blocker：{stderr}");
            assert!(
                blockers
                    .iter()
                    .all(|line| line.starts_with("(f)") || line.starts_with("(l)")),
                "未定價案不得受其他無關 blocker 混淆，got:\n{stderr}"
            );
            assert!(
                blockers.contains(&"(l) price_table_digest"),
                "未包含 (l) price_table_digest：{stderr}"
            );

            assert_outputs_do_not_exist(&f.evidence.out);
            assert_eq!(out_files(&f.evidence.out), f.files_baseline);
            assert_eq!(fs::read(&price_path).unwrap(), modified_price_bytes);
            for (rel, bytes) in &f.file_bytes_baseline {
                if rel != "price-table.json" {
                    assert_eq!(
                        &fs::read(f.evidence.out.join(rel)).unwrap(),
                        bytes,
                        "輸入位元不得改寫: {rel}"
                    );
                }
            }
            assert_eq!(facts_next(&f.fixture), before_facts, "store 必須唯讀");
            assert_eq!(
                evidence_rows(&f.fixture),
                before_ev,
                "store evidence 列不得增加"
            );
        }

        // 5. 簽註缺口：CredentialScope 簽註存在但 subject_ref 錯誤，仍須拒絕定稿。
        {
            let f = setup_formal_finalize_fixture();
            let before_facts = facts_next(&f.fixture);
            let before_ev = evidence_rows(&f.fixture);

            let malformed_signoffs = f.fixture.root.path().join("malformed_signoffs.json");
            fs::write(
                &malformed_signoffs,
                serde_json::to_vec(&[formal_signoff(
                    "so-wrong-scope",
                    "credential_scope",
                    "copilot",
                )])
                .unwrap(),
            )
            .unwrap();

            let output = f.fixture.run_cli(
                &[
                    "report",
                    "--finalize",
                    "--ops-stdin",
                    "--bypass-audit",
                    "--target-ref",
                    "m5-trial",
                    "--host-egress",
                    f.host_egress_dir.to_str().unwrap(),
                    "--signoffs",
                    malformed_signoffs.to_str().unwrap(),
                    "--forge-wait-secs",
                    "0",
                    "--out",
                    f.evidence.out.to_str().unwrap(),
                ],
                false,
                Some(f.ops_input.as_bytes()),
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(3),
                "簽註缺口必須退出 3：{stderr}"
            );
            assert!(
                stderr.starts_with("REFUSED"),
                "必須以 REFUSED 起首：{stderr}"
            );
            let blockers: Vec<&str> = stderr.lines().skip(1).collect();
            assert!(!blockers.is_empty(), "必須回報 blocker：{stderr}");
            assert!(
                blockers.iter().all(|line| line.starts_with("(o)")),
                "簽註缺口案不得受其他無關 blocker 混淆，got:\n{stderr}"
            );
            assert!(
                blockers
                    .iter()
                    .any(|line| line.starts_with("(o) signoff_gaps=")),
                "未包含 (o) signoff_gaps：{stderr}"
            );

            assert_outputs_do_not_exist(&f.evidence.out);
            assert_eq!(out_files(&f.evidence.out), f.files_baseline);
            for (rel, bytes) in &f.file_bytes_baseline {
                assert_eq!(
                    &fs::read(f.evidence.out.join(rel)).unwrap(),
                    bytes,
                    "輸入位元不得改寫: {rel}"
                );
            }
            assert_eq!(facts_next(&f.fixture), before_facts, "store 必須唯讀");
            assert_eq!(
                evidence_rows(&f.fixture),
                before_ev,
                "store evidence 列不得增加"
            );
        }
    }
    // ---- WP18-05：`thala report --evidence-draft`（D-1） ----

    fn draft_run(
        fixture: &Fixture,
        out: &std::path::Path,
        host: &std::path::Path,
    ) -> std::process::Output {
        fixture.run_cli(
            &[
                "report",
                "--evidence-draft",
                "--out",
                out.to_str().unwrap(),
                "--host-egress",
                host.to_str().unwrap(),
            ],
            false,
            None,
        )
    }

    fn sorted_routes(mut value: serde_json::Value) -> serde_json::Value {
        let routes = value["routes"].as_array_mut().unwrap();
        routes.sort_by_key(|route| route["agent_model"].to_string());
        value
    }

    #[test]
    fn m5_wp18_evidence_draft_passes_finalize_recheck() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let draft = evidence.home.join("draft");
        let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // round-trip：產出與手寫樣本逐欄相等（routes 以組合排序）。
        let generated_uid: serde_json::Value =
            serde_json::from_slice(&fs::read(draft.join("uid-recheck.json")).unwrap()).unwrap();
        let generated_summary: serde_json::Value =
            serde_json::from_slice(&fs::read(draft.join("egress/summary.json")).unwrap()).unwrap();
        assert_eq!(
            sorted_routes(generated_uid),
            sorted_routes(evidence_json(&evidence, "uid-recheck.json"))
        );
        assert_eq!(
            generated_summary,
            evidence_json(&evidence, "egress/summary.json")
        );
        // 以產出取代手寫樣本後，finalize 的 (q)(t) 重算無 blocker。
        fs::copy(
            draft.join("uid-recheck.json"),
            evidence.out.join("uid-recheck.json"),
        )
        .unwrap();
        fs::copy(
            draft.join("egress/summary.json"),
            evidence.out.join("egress/summary.json"),
        )
        .unwrap();
        assert_eq!(
            acceptance_lock(&fixture, &evidence, &base),
            Vec::<String>::new()
        );
    }

    #[test]
    fn m5_wp18_evidence_draft_refuses_without_active_freeze() {
        let fixture = Fixture::for_finalize();
        let empty = fixture.root.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        open_path(&empty.join("state.sqlite")).unwrap();
        let mut config: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture.root.path().join("config.json")).unwrap())
                .unwrap();
        config["paths"]["state_db"] = serde_json::json!(empty.join("state.sqlite"));
        fs::write(
            empty.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let out = empty.join("out");
        let output = Command::new(env!("CARGO_BIN_EXE_thala"))
            .env_clear()
            .env("HOME", &empty)
            .current_dir(&empty)
            .arg("--config")
            .arg(empty.join("config.json"))
            .args(["report", "--evidence-draft", "--out"])
            .arg(&out)
            .arg("--host-egress")
            .arg(empty.join("host"))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&output.stderr).contains("REFUSED"));
        assert!(!out.exists(), "拒絕時不得建立輸出");
    }

    #[test]
    fn m5_wp18_evidence_draft_refuses_overwrite() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let _base = passing_baseline(&fixture, &evidence);
        let host = evidence.out.join("host-egress");
        let draft = evidence.home.join("draft");
        assert_eq!(draft_run(&fixture, &draft, &host).status.code(), Some(0));
        let before = fs::read(draft.join("uid-recheck.json")).unwrap();
        for victim in ["uid-recheck.json", "egress/summary.json"] {
            let other = evidence
                .home
                .join(format!("draft-{}", victim.replace('/', "-")));
            assert_eq!(draft_run(&fixture, &other, &host).status.code(), Some(0));
            fs::remove_file(other.join(victim)).unwrap();
            let kept = other.join(if victim == "uid-recheck.json" {
                "egress/summary.json"
            } else {
                "uid-recheck.json"
            });
            let kept_bytes = fs::read(&kept).unwrap();
            fs::write(other.join(victim), b"sentinel").unwrap();
            let output = draft_run(&fixture, &other, &host);
            assert_eq!(output.status.code(), Some(3), "{victim}");
            assert!(String::from_utf8_lossy(&output.stderr).contains("REFUSED"));
            assert_eq!(fs::read(other.join(victim)).unwrap(), b"sentinel");
            assert_eq!(fs::read(&kept).unwrap(), kept_bytes);
        }
        let output = draft_run(&fixture, &draft, &host);
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(fs::read(draft.join("uid-recheck.json")).unwrap(), before);
    }

    #[test]
    fn r101_f15_evidence_draft_accepts_chained_sessions_only_with_drain_proof() {
        for (drained, code) in [(true, 0), (false, 3)] {
            let fixture = Fixture::for_finalize();
            let evidence = Evidence::new(&fixture);
            let _base = passing_baseline(&fixture, &evidence);
            let gap = r101_f15_split_into_chain(&fixture, &evidence);
            if drained {
                r101_f15_drain(&fixture, (gap[0] / 1000) as i64 - 5, None);
            }
            let draft = evidence.home.join("draft");
            let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
            assert_eq!(
                output.status.code(),
                Some(code),
                "drained={drained}: {output:?}"
            );
        }
    }

    #[test]
    fn m5_wp18_evidence_draft_omits_missing_route_and_finalize_still_blocks() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let faults = AcceptanceFaults {
            skip_after_probe: Some(1),
            ..Default::default()
        };
        let base = baseline_with(&fixture, &evidence, faults);
        let draft = evidence.home.join("draft");
        let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(output.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("claude/claude-haiku-5-5"),
            "缺口須列於 stdout: {stdout}"
        );
        let uid: serde_json::Value =
            serde_json::from_slice(&fs::read(draft.join("uid-recheck.json")).unwrap()).unwrap();
        let routes = uid["routes"].as_array().unwrap();
        assert!(!routes.is_empty());
        assert!(routes
            .iter()
            .all(|route| route["agent_model"]["model"] != "claude-haiku-5-5"));
        fs::copy(
            draft.join("uid-recheck.json"),
            evidence.out.join("uid-recheck.json"),
        )
        .unwrap();
        fs::copy(
            draft.join("egress/summary.json"),
            evidence.out.join("egress/summary.json"),
        )
        .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(
            blockers.iter().any(|b| b.starts_with("(q) F-ISO8")),
            "{blockers:?}"
        );
    }

    /// M5 出關整合修正包 P8b（R63）：(q) 只認凍結 target repo 的認證並行視窗，且重疊的兩個 job 須屬於該視窗的
    /// claim。其他 repo 的認證視窗涵蓋目標 repo 的重疊、目標 repo 自己沒有合格視窗 → (q) 擋下。
    #[test]
    fn m5_exit_p8b_r63_other_repo_certified_window_does_not_satisfy_q() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        assert_eq!(
            acceptance_lock(&fixture, &evidence, &base),
            Vec::<String>::new(),
            "目標 repo 的認證視窗：通過"
        );
        let is_q = |blocker: &String| blocker.starts_with("(q) F-ISO8");

        // 唯一的認證視窗屬於其他 repo（同一時段、同一組 claim id）。
        let borrowed = with(&base, |report| {
            report.parallel_windows[0].repo = "other/repo".into();
        });
        let blockers = acceptance_lock(&fixture, &evidence, &borrowed);
        assert!(blockers.iter().any(is_q), "{blockers:?}");

        // 目標 repo 的同時段視窗未認證，其他 repo 的視窗已認證：仍擋下。
        let mixed = with(&base, |report| {
            let mut other = report.parallel_windows[0].clone();
            other.repo = "other/repo".into();
            report.parallel_windows[0].certified = false;
            report.parallel_windows.push(other);
        });
        let blockers = acceptance_lock(&fixture, &evidence, &mixed);
        assert!(blockers.iter().any(is_q), "{blockers:?}");

        // 目標 repo 的認證視窗不含試跑 job 的 claim（視窗識別保留到重疊判定）：擋下。
        let foreign_claims = with(&base, |report| {
            report.parallel_windows[0].claims = BTreeSet::from([ClaimId::from("unrelated-root")]);
        });
        let blockers = acceptance_lock(&fixture, &evidence, &foreign_claims);
        assert!(blockers.iter().any(is_q), "{blockers:?}");
    }

    /// M5 出關整合修正包 P8b（編排者裁決，與 (q) 一致）：(j) 只認凍結 target repo 的認證並行視窗。其他 repo
    /// 有認證視窗、目標 repo 沒有 → (j) 成立（(q) 一併成立）；反例：目標 repo 的視窗已認證 → 不出 (j)。
    #[test]
    fn m5_exit_p8b_j_other_repo_certified_window_does_not_satisfy_j() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = passing_baseline(&fixture, &evidence);
        let letters = |report: &CohortReportView| -> BTreeSet<char> {
            acceptance_lock(&fixture, &evidence, report)
                .iter()
                .map(|blocker| blocker_letter(blocker))
                .collect()
        };
        assert_eq!(letters(&base), BTreeSet::new(), "目標 repo 的認證視窗");

        // 唯一的認證視窗屬其他 repo。
        let other_only = with(&base, |report| {
            report.parallel_windows[0].repo = "other/repo".into();
        });
        assert_eq!(letters(&other_only), BTreeSet::from(['j', 'q']));
        let blockers =
            thala_domain::measurement::finalize_blockers(&other_only, &fixture.freeze, now());
        assert!(
            blockers.contains(&"(j) no_certified_parallel_window".to_owned()),
            "{blockers:?}"
        );

        // 目標 repo 的視窗未認證，其他 repo 的同時段視窗已認證。
        let target_uncertified = with(&base, |report| {
            let mut other = report.parallel_windows[0].clone();
            other.repo = "other/repo".into();
            report.parallel_windows[0].certified = false;
            report.parallel_windows.push(other);
        });
        assert_eq!(letters(&target_uncertified), BTreeSet::from(['j', 'q']));

        // 反例：目標 repo 的認證視窗之外另有其他 repo 的視窗 → 照常通過。
        let both = with(&base, |report| {
            let mut other = report.parallel_windows[0].clone();
            other.repo = "other/repo".into();
            report.parallel_windows.push(other);
        });
        assert_eq!(letters(&both), BTreeSet::new());
    }

    /// 修 #6：每路由多 job；草稿須選出每條路由都與不同 UID job 重疊的配對並通過 finalize（R63 放寬後不要求同一瞬間）。
    #[test]
    fn m5_wp18_evidence_draft_picks_concurrent_combination_among_many_jobs() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                stale_overlap: true,
                ..Default::default()
            },
        );
        let draft = evidence.home.join("draft");
        let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let uid: serde_json::Value =
            serde_json::from_slice(&fs::read(draft.join("uid-recheck.json")).unwrap()).unwrap();
        let routes = uid["routes"].as_array().unwrap();
        assert!(
            routes.len()
                <= fixture
                    .freeze
                    .measurement_input
                    .as_ref()
                    .unwrap()
                    .required_routes
                    .len()
                    + 1,
            "只收最小的重疊配對集合：{routes:?}"
        );
        // R63：每條路由都要和另一個不同 UID 的 job 時間重疊（不再要求同一瞬間全部路由 active）。
        assert!(
            routes.iter().all(|route| routes.iter().any(|other| {
                other["job"] != route["job"]
                    && other["before"]["uid"] != route["before"]["uid"]
                    && other["window_ms"][0].as_u64() < route["window_ms"][1].as_u64()
                    && route["window_ms"][0].as_u64() < other["window_ms"][1].as_u64()
            })),
            "每條路由須與不同 UID 的 job 重疊：{routes:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("缺口 (q)"));
        fs::copy(
            draft.join("uid-recheck.json"),
            evidence.out.join("uid-recheck.json"),
        )
        .unwrap();
        fs::copy(
            draft.join("egress/summary.json"),
            evidence.out.join("egress/summary.json"),
        )
        .unwrap();
        assert_eq!(
            acceptance_lock(&fixture, &evidence, &base),
            Vec::<String>::new()
        );
    }

    /// 修 #7：FullWithCodex 缺 codex 探針時，stdout 缺口須列出 codex；finalize 同樣 (q) 阻擋。
    #[test]
    fn m5_wp18_evidence_draft_lists_codex_gap_under_full_with_codex() {
        let fixture = Fixture::with_freeze(|f| {
            f.issue_registry_digest = Digest::of(&registry(&f.target_repo));
            f.route_version = RouteVersionKind::FullWithCodex;
        });
        let evidence = Evidence::new(&fixture);
        let base = baseline_with(
            &fixture,
            &evidence,
            AcceptanceFaults {
                without_codex: true,
                ..Default::default()
            },
        );
        let draft = evidence.home.join("draft");
        let output = draft_run(&fixture, &draft, &evidence.out.join("host-egress"));
        assert_eq!(output.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("codex/gpt-6-luna"),
            "缺口須列 codex: {stdout}"
        );
        assert!(
            !stdout.contains("copilot/mai-code-1.1-flash 無可用"),
            "{stdout}"
        );
        fs::copy(
            draft.join("uid-recheck.json"),
            evidence.out.join("uid-recheck.json"),
        )
        .unwrap();
        fs::copy(
            draft.join("egress/summary.json"),
            evidence.out.join("egress/summary.json"),
        )
        .unwrap();
        let blockers = acceptance_lock(&fixture, &evidence, &base);
        assert!(has(&blockers, 'q'), "{blockers:?}");
    }

    #[test]
    fn m5_wp18_evidence_draft_output_is_deterministic() {
        let fixture = Fixture::for_finalize();
        let evidence = Evidence::new(&fixture);
        let _base = passing_baseline(&fixture, &evidence);
        let host = evidence.out.join("host-egress");
        let first = evidence.home.join("draft-a");
        let second = evidence.home.join("draft-b");
        assert_eq!(draft_run(&fixture, &first, &host).status.code(), Some(0));
        assert_eq!(draft_run(&fixture, &second, &host).status.code(), Some(0));
        for name in ["uid-recheck.json", "egress/summary.json"] {
            assert_eq!(
                fs::read(first.join(name)).unwrap(),
                fs::read(second.join(name)).unwrap(),
                "{name}"
            );
        }
        let text = fs::read_to_string(first.join("uid-recheck.json")).unwrap();
        assert!(!text.contains(&evidence.home.to_string_lossy().to_string()));
    }
}

fn qualification_key() -> thala_domain::judgment::QualificationKey {
    thala_domain::judgment::QualificationKey {
        model_rev: "m".into(),
        criteria_rev: "c".into(),
        schema_rev: "s".into(),
        domain: "d".into(),
        dataset_rev: "x".into(),
    }
}

fn shadow_selection_input(
    claim: &ClaimId,
    index: usize,
) -> thala_domain::capability::ShadowInputRecord {
    use thala_domain::authorization::AgentModel;
    use thala_domain::judgment::{JudgmentInput, JudgmentPoint, JudgmentRequest};
    use thala_domain::persona::Persona;

    let request = JudgmentRequest {
        point: JudgmentPoint::AgentModelSelection,
        claim: Some(claim.clone()),
        input: JudgmentInput::AgentSelection {
            persona: Persona::Builder,
            eligible: vec![AgentModel {
                harness: "claude".into(),
                model: format!("haiku-{index}"),
            }],
        },
    };
    thala_domain::capability::ShadowInputRecord {
        id: String::new(),
        claim: claim.clone(),
        job: None,
        request_digest: Digest::of(&request),
        request,
        actual: serde_json::json!("haiku"),
        feature_schema_revision: "f1".into(),
        recorded_unix: 100,
        recorded_seq: Seq(0),
    }
}

fn record_converged_answer(store: &rusqlite::Connection, shadow: &str, index: usize) {
    use thala_domain::capability::ShadowResultRecord;
    use thala_domain::judgment::JudgmentReply;
    use thala_domain::judgment_provider::{
        JudgmentCallOutcomeKind, JudgmentProviderCallRecord, JudgmentProviderKind,
        JudgmentProxyEventRecord,
    };

    let event = write::record_judgment_proxy_event(
        store,
        &JudgmentProxyEventRecord {
            event_id: String::new(),
            peer_addr: format!("127.0.0.1:{}", 40_000 + index),
            peer_uid: Some(23_013),
            target: Some("api.typesafe.ai:443".into()),
            refusal: None,
            upstream_local_addr: Some("172.17.0.2:5000".into()),
            upstream_remote_addr: Some("1.2.3.4:443".into()),
            opened_unix_ms: 1_000,
            closed_unix_ms: 1_200,
            bytes_up: 1,
            bytes_down: 1,
            recorded_seq: Seq(0),
        },
    )
    .unwrap();
    let qualification = qualification_key();
    write::record_judgment_shadow_result(
        store,
        &JudgmentProviderCallRecord {
            call_id: String::new(),
            provider_id: "jev".into(),
            kind: JudgmentProviderKind::Jev,
            shadow: shadow.into(),
            attempt: 1,
            outcome: JudgmentCallOutcomeKind::Answer,
            http_status: Some(200),
            started_unix_ms: 1_000,
            finished_unix_ms: 1_100,
            local_addr: Some(event.peer_addr.clone()),
            proxy_event: Some(event.event_id),
            endpoint_host: "api.typesafe.ai".into(),
            model: "jev-latest".into(),
            input_tokens: None,
            output_tokens: None,
            cost_micros: 5,
            cost_estimated: true,
            deferral: None,
            recorded_seq: Seq(0),
        },
        &ShadowResultRecord {
            shadow: shadow.into(),
            provider_id: "jev".into(),
            final_call: String::new(),
            requested: qualification.clone(),
            reply: JudgmentReply::Answer {
                value: serde_json::json!("haiku"),
                qualification,
            },
            agrees: None,
            evaluated_unix: 200,
            recorded_seq: Seq(0),
        },
    )
    .unwrap();
}

/// `total` 個選模輸入，前 `converged` 個寫入結果；其餘維持 pending。
fn record_shadow_inputs(fixture: &Fixture, claim: &ClaimId, total: usize, converged: usize) {
    let mut ids = Vec::new();
    for index in 0..total {
        let input =
            write::record_shadow_input(&fixture.store, &shadow_selection_input(claim, index))
                .unwrap()
                .unwrap();
        ids.push(input.id);
    }
    for (index, shadow) in ids.iter().take(converged).enumerate() {
        record_converged_answer(&fixture.store, shadow, index);
    }
}

fn insert_origin_job(fixture: &Fixture, claim: &str) {
    // 來源 job 只滿足 evidence 外鍵。它不屬於 cohort，報表不會解析這份最小 manifest。
    fixture
        .store
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch,
               spec_id, spec_version, workflow_identity, authorization_version, created_seq)
             SELECT 'origin-claim', 'origin-claim', NULL, NULL, 'other/repo', 'main',
               spec_id, spec_version, workflow_identity, authorization_version, 40
             FROM claims WHERE claim_id = ?1",
            [claim],
        )
        .unwrap();
    fixture
        .store
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
               stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest,
               reservation_id, generation, state, is_current, terminal_collected, created_seq)
             VALUES ('job-review', 1, 'origin-claim', 'review', 'reviewer', 'copilot', 'mai-code-1.1-flash', 'bash',
               'd-stage', 'd-manifest', '{}', 'd-skills', 'res-review', 0, 'ready', 1, 0, 50)",
            [],
        )
        .unwrap();
}

fn insert_reviewer_evidence(
    fixture: &Fixture,
    id: &str,
    claim: &str,
    accepted_seq: i64,
    verdict: &str,
) {
    fixture
        .store
        .execute(
            "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, review_round,
               origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, provenance_json,
               accepted, created_seq, accepted_seq)
             VALUES (?1, ?2, 'candidate', 'cand-1', 'reviewer', 1, 'job-review', 1, '[]', '{}', ?3, '{}', 1, ?4, ?5)",
            rusqlite::params![id, claim, verdict, accepted_seq - 1, accepted_seq],
        )
        .unwrap();
}

fn record_reported_quality(fixture: &Fixture, evidence: &str, claim: &str, builder_model: &str) {
    use thala_domain::authorization::AgentModel;
    use thala_domain::evidence::{QualityCaptureKind, QualityDimensionKind, ReviewQualityRecord};
    use thala_domain::ids::{EvidenceId, StageId};

    write::record_review_quality(
        &fixture.store,
        &ReviewQualityRecord {
            evidence: EvidenceId::from(evidence),
            claim: ClaimId::from(claim),
            stage: StageId::from("review"),
            reviewer: AgentModel {
                harness: "copilot".into(),
                model: "mai-code-1.1-flash".into(),
            },
            builder: Some(AgentModel {
                harness: "claude".into(),
                model: builder_model.into(),
            }),
            capture: QualityCaptureKind::Reported {
                scores: BTreeMap::from([
                    (QualityDimensionKind::Correctness, 4),
                    (QualityDimensionKind::Maintainability, 3),
                    (QualityDimensionKind::ScopeDiscipline, 5),
                    (QualityDimensionKind::TestChangeQuality, 2),
                ]),
            },
            prompt_revision: "q1".into(),
            recorded_seq: Seq(0),
        },
    )
    .unwrap();
}

fn facts_next(fixture: &Fixture) -> u64 {
    fixture
        .store
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn evidence_rows(fixture: &Fixture) -> i64 {
    fixture
        .store
        .query_row("SELECT count(*) FROM evidence", [], |row| row.get(0))
        .unwrap()
}

fn out_files(dir: &std::path::Path) -> BTreeSet<String> {
    let mut files = BTreeSet::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((path, prefix)) = stack.pop() {
        for entry in fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if entry.file_type().unwrap().is_dir() {
                stack.push((entry.path(), relative));
            } else {
                files.insert(relative);
            }
        }
    }
    files
}

/// 真 CLI 必須載入 store 的 shadow pending 與依 builder 分組的第一份被接受 review。
#[test]
fn m5_report_loads_shadow_and_model_evidence_from_store() {
    use thala_domain::evidence::QualityDimensionKind;
    use thala_domain::judgment::JudgmentPoint;

    let fixture = Fixture::new();
    let workflow = workflow();
    let haiku = fixture.submission("me-haiku", "12", &workflow);
    let sonnet = fixture.submission("me-sonnet", "13", &workflow);
    fixture.submit(&haiku, &workflow);
    fixture.submit(&sonnet, &workflow);
    insert_origin_job(&fixture, "me-haiku");
    insert_reviewer_evidence(&fixture, "rv-1a", "me-haiku", 20, "fail");
    insert_reviewer_evidence(&fixture, "rv-1b", "me-haiku", 30, "pass");
    insert_reviewer_evidence(&fixture, "rv-2a", "me-sonnet", 21, "pass");
    insert_reviewer_evidence(&fixture, "rv-2b", "me-sonnet", 31, "pass");
    record_reported_quality(&fixture, "rv-1a", "me-haiku", "haiku");
    record_reported_quality(&fixture, "rv-1b", "me-haiku", "haiku");
    record_reported_quality(&fixture, "rv-2a", "me-sonnet", "sonnet");
    record_reported_quality(&fixture, "rv-2b", "me-sonnet", "sonnet");
    record_shadow_inputs(&fixture, &haiku.claim, 3, 1);

    let report = fixture.report();
    let selection = report
        .shadow
        .iter()
        .find(|view| view.point == JudgmentPoint::AgentModelSelection)
        .expect("選模 shadow 稽核必須出現在報表");
    assert_eq!(selection.inputs_recorded, 3);
    assert_eq!(selection.results_recorded, 1);
    assert_eq!(selection.pending_results, 2);
    assert!(report
        .shadow
        .iter()
        .filter(|view| view.point != JudgmentPoint::AgentModelSelection)
        .all(|view| view.pending_results == 0));

    assert_eq!(
        report.model_evidence.len(),
        2,
        "{:?}",
        report.model_evidence
    );
    let haiku_view = report
        .model_evidence
        .iter()
        .find(|view| view.builder.model == "haiku")
        .expect("haiku builder 分組");
    assert_eq!(haiku_view.builder.harness, "claude");
    assert_eq!(
        (
            haiku_view.first_reviews,
            haiku_view.reported,
            haiku_view.missing,
            haiku_view.first_review_pass
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(
        haiku_view
            .score_sums
            .get(&QualityDimensionKind::Correctness),
        Some(&4),
        "同 claim 的第二份 review 不得再計入分數"
    );
    let sonnet_view = report
        .model_evidence
        .iter()
        .find(|view| view.builder.model == "sonnet")
        .expect("sonnet builder 分組");
    assert_eq!(sonnet_view.builder.harness, "claude");
    assert_eq!(
        (
            sonnet_view.first_reviews,
            sonnet_view.first_review_pass,
            sonnet_view
                .score_sums
                .get(&QualityDimensionKind::Correctness)
        ),
        (1, 1, Some(&4))
    );
}

/// pending shadow 必須讓 `--finalize` 以 (v) 拒絕，且不寫定稿 evidence。
#[test]
fn m5_report_finalize_pending_shadow_is_blocker_v() {
    let fixture = Fixture::for_finalize();
    let workflow = workflow();
    let record = fixture.submission("pending-shadow", "12", &workflow);
    fixture.submit(&record, &workflow);
    record_shadow_inputs(&fixture, &record.claim, 1, 0);
    let evidence = Evidence::new(&fixture);
    let files_before = out_files(&evidence.out);
    let facts_before = facts_next(&fixture);
    let evidence_before = evidence_rows(&fixture);
    let ops = ops_jsonl(&[("pending-shadow-op", "exec submit", Some("fixed purpose"))]);
    let out = evidence.out.to_str().unwrap().to_owned();

    let output = fixture.run_cli(
        &[
            "report",
            "--finalize",
            "--forge-wait-secs",
            "0",
            "--ops-stdin",
            "--out",
            &out,
        ],
        false,
        Some(ops.as_bytes()),
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(stderr.starts_with("REFUSED"), "{stderr}");
    assert!(stderr.contains("(v) shadow_pending_results=1"), "{stderr}");
    assert_eq!(
        out_files(&evidence.out),
        files_before,
        "定稿拒絕不得新增 evidence 檔"
    );
    for name in [
        "report.json",
        "report.md",
        "follow-up-issues.json",
        "manifest.json",
    ] {
        assert!(!evidence.out.join(name).exists(), "{name}");
    }
    assert_eq!(facts_next(&fixture), facts_before, "finalize 不得寫 facts");
    assert_eq!(
        evidence_rows(&fixture),
        evidence_before,
        "finalize 不得新增 evidence 列"
    );
}

#[test]
fn superseded_lane_results_remain_visible() {
    let fixture = equivalent_cohort(false, now().saturating_sub(300000));
    write::supersede_measurement_freeze(&fixture.store, "replace RC").unwrap();
    let results = facts::load_lane_root_results(&fixture.store, now()).unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["claim"], "lane-a");
    assert_eq!(results[1]["claim"], "lane-b");
    assert!(results
        .iter()
        .all(|row| row["superseded"] == true && row["outcome"] == "timeout"));
}
