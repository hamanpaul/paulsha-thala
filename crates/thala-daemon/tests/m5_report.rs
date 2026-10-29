//! M5 WP6-5 report fixtures: real store writes through the real CLI, all state in tempdir.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::child_claim::{child_spawn_evaluation, ChildClaimAllowanceRecord};
use thala_domain::closure::Closure;
use thala_domain::digest::Digest;
use thala_domain::forge::{ForgeObjectKey, ForgeRefreshVerdict, ForgeResponseKind};
use thala_domain::ids::{
    BudgetId, BuildId, ChildName, ClaimId, DecisionId, NonEmptyString, Seq, SpecId,
};
use thala_domain::intervention::{
    counted_intervention_kinds, follow_up_issue_marker, FollowUpIssueVerdict, ForgeIssueRecord,
    InterventionActionKind, InterventionKind, InterventionRecord, InterventionSourceKind,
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
            per_harness: vec![HarnessEnvelopeRecord {
                harness: thala_domain::agent::HarnessKind::Pi,
                model: Some("gemini-4-argon".into()),
                profile: Some("vertex".into()),
                limit: EnvelopeLimitKind::KiloTokens(10_000),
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
    freeze.freeze_digest = freeze_digest(&freeze);
    freeze
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

struct Fixture {
    root: TempDir,
    store: StoreConnectionReceipt,
    freeze: MeasurementFreezeRecord,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = open_path(&root.path().join("state.sqlite")).unwrap();
        let mut freeze = sample_freeze("owner/repo");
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
        let registry = [RegisteredIssueRecord {
            issue: CohortItemKey {
                repo: self.freeze.target_repo.clone(),
                issue: "12".into(),
            },
            title: "report fixture".into(),
            created_date: "2026-10-26".into(),
            base_commit: "a".repeat(40),
            reproduction: NonEmptyString::new("reproduce").unwrap(),
        }];
        let mut registry = registry.to_vec();
        registry.push(RegisteredIssueRecord {
            issue: CohortItemKey {
                repo: self.freeze.target_repo.clone(),
                issue: "13".into(),
            },
            ..registry[0].clone()
        });
        write::submit_claim_m5(
            &self.store,
            record,
            workflow,
            &SubmitPlacementRecord::default(),
            &registry,
            now() - 10,
        )
        .unwrap();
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala"));
        command
            .env_clear()
            .env("HOME", self.root.path())
            .env("USERPROFILE", self.root.path());
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        command
            .current_dir(self.root.path())
            .arg("--config")
            .arg(self.root.path().join("config.json"))
            .args(["report", "--cohort", "--format", format]);
        if priced {
            command
                .arg("--price-table")
                .arg(self.root.path().join("price-table.json"));
        }
        let output = command.output().unwrap();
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

    fn report(&self) -> CohortReportView {
        serde_json::from_str(&self.output("json", true)).unwrap()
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
            ClaimId::from("parent~research"),
            ClaimId::from("parent~other")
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
    assert!(!report.blockers.is_empty());
    assert!(fixture.output("text", false).contains("無資料"));
    assert_eq!(fixture.output("json", false), fixture.output("json", false));
    let json = fixture.output("json", false);
    assert!(json.find("\"freeze\"").unwrap() < json.find("\"denominator\"").unwrap());
    assert!(json.find("\"denominator\"").unwrap() < json.find("\"interventions\"").unwrap());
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
            schema_version: 6,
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

/// F-RPT14 grouping half; finalization and the last-build subset lock are added by WP6-14.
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

/// F-ISS3 report half; skip-cap finalization refusal is added by WP6-14.
#[test]
fn m5_iss3_skip_cap_blocks_finalize() {
    use thala_domain::measurement::CohortIssueEventKind;
    let fixture = Fixture::new();
    let first = issue_event(&fixture, "12", CohortIssueEventKind::Skip);
    let second = issue_event(&fixture, "13", CohortIssueEventKind::Skip);
    let report = fixture.report();
    assert_eq!(report.issue_events, [first, second]);
    assert_eq!(report.denominator, 0);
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
    fn m5_jpv11_provider_cost_recorded_and_caps_enforced() {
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
