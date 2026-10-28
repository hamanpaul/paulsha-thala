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
use thala_domain::ids::{
    BudgetId, BuildId, ChildName, ClaimId, DecisionId, NonEmptyString, Seq, SpecId,
};
use thala_domain::intervention::{
    counted_intervention_kinds, InterventionKind, InterventionRecord, InterventionSourceKind,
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
