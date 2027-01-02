//! `ClaimFacts` 測試建構器與 T0／A／B／C 情境（§2.3 `builders.rs`）。
//!
//! 所有資料以確定性規則產生：同一呼叫序列得到位元相同的 facts。建構的 facts 滿足
//! `Spec::validate`、`validate_plan` 與 `Workflow::validate`，且 evidence 的 subject 皆指向
//! facts 內存在的 candidate。

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::authorization::{
    AgentModel, ApiFallback, Authorization, IndependenceRequirement,
};
use thala_domain::budget::Units;
use thala_domain::candidate::{
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin,
    CandidateRefRecord, Lineage, Surface,
};
use thala_domain::claim::Claim;
use thala_domain::decision::Decision;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::{Gate, GateIdentity, GateRecord};
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, CandidateId, ClaimId, CommitId, DecisionId, EvidenceId,
    GateId, GateRevision, JobId, PlanId, RepoId, ReservationId, Seq, SpecId, SpecVersionRef,
    StageId, TreeId, WorkDiffId,
};
use thala_domain::job::{
    generation_after, InputManifest, Job, JobRef, JobState, RuntimeEvent, Shell,
};
use thala_domain::merge_queue::MergeQueueView;
use thala_domain::persona::Persona;
use thala_domain::plan::{
    validate_plan, validate_plan_against_gates, AcceptanceProducer, GatePin, Plan, PlanValidation,
    PlanValidationError, PlanningRisk, Stage, StageInput, StageOutput,
};
use thala_domain::ports::{GitHistoryPort, JudgmentPort, MergePreview, Relation};
use thala_domain::resource::ResourceFacts;
use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::spec::{
    AcceptanceCriterion, JevTypedFields, SizingInputs, Spec, VerificationKind,
};
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, FanIn, FanInSet, KindParams, ProducerInput,
    ProducerOutput, ProducerRole, Workflow, WorkflowKind,
};
use thala_domain::worktree::WorktreeRecord;

#[path = "fixture_writer.rs"]
pub mod fixture_writer;
pub use fixture_writer::{
    write_claim_facts_fixture, write_claim_facts_fixture_with_gate_records,
    write_expiring_authorization_fixture,
};

const REPO: &str = "repo";
const BRANCH: &str = "main";
const OBSERVED_SEQ: u64 = 100;
const RUNTIME_INSTANCE: &str = "runtime-1";

struct FactsGit {
    tip: CommitId,
    /// §13.8 wp5-dev-05：facts 自洽的 target 歷史——記錄在 facts 裡的 gate 來源與 Git candidate 的 base
    /// 依 production 不變式都在 target 分支上；沒有外部 git 時以此回答 `contains`。
    target_history: BTreeSet<CommitId>,
    candidates: Vec<(CandidateIdentity, CommitId, Option<TreeId>)>,
    merge_results: Vec<(CommitId, TreeId)>,
    merge_parents: BTreeMap<CommitId, Vec<CommitId>>,
    resolution_diffs: BTreeMap<(TreeId, TreeId), thala_domain::ship_candidate::ResolutionDiff>,
}

impl FactsGit {
    fn new(facts: &ClaimFacts) -> Self {
        let candidates = facts
            .candidates
            .iter()
            .map(|candidate| {
                let commit =
                    CommitId::from(format!("candidate-{}", Digest::of(&candidate.identity)));
                let tree = match &candidate.identity {
                    CandidateIdentity::Git { tree, .. } => Some(tree.clone()),
                    CandidateIdentity::Blob { .. } => None,
                };
                (candidate.identity.clone(), commit, tree)
            })
            .collect();
        let merge_results = facts
            .git_operations
            .iter()
            .filter_map(|operation| match operation.result.as_ref() {
                Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: Some(receipt),
                    ..
                }) => Some((receipt.commit.clone(), receipt.tree.clone())),
                Some(thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: None,
                    ..
                }) => None,
                None | Some(thala_domain::git_operation::GitOperationResult::Failed { .. }) => None,
            })
            .collect();
        let merge_parents = facts
            .git_operations
            .iter()
            .filter_map(|operation| {
                let thala_domain::git_operation::GitOperationResult::Succeeded {
                    receipt: Some(receipt),
                    ..
                } = operation.result.as_ref()?
                else {
                    return None;
                };
                if operation.kind != GitOperationKind::Merge {
                    return None;
                }
                let target = operation.expected_target.as_ref()?.commit.clone();
                let mut parents = vec![target];
                if operation.strategy == Some(MergeStrategy::MergeCommit) {
                    parents.push(operation.expected_source.clone()?);
                }
                Some((receipt.commit.clone(), parents))
            })
            .collect();
        let mut resolution_diffs = BTreeMap::new();
        for judgment in &facts.judgments {
            let thala_domain::judgment::JudgmentInput::ConflictScope {
                ship_candidate,
                resolution,
                ..
            } = &judgment.request.input
            else {
                continue;
            };
            let Some(ship) = facts
                .ship_candidates
                .iter()
                .find(|ship| &ship.id == ship_candidate)
            else {
                continue;
            };
            for candidate in &facts.candidates {
                if matches!(
                    &candidate.lineage.origin,
                    CandidateOrigin::ConflictResolution { ship_candidate: candidate_ship, .. }
                        if candidate_ship == ship_candidate
                ) {
                    if let CandidateIdentity::Git { tree, .. } = &candidate.identity {
                        resolution_diffs
                            .insert((ship.result_tree.clone(), tree.clone()), resolution.clone());
                    }
                }
            }
        }
        Self {
            tip: facts.merge_queue.current_tip.clone(),
            target_history: facts
                .gate_sources
                .values()
                .cloned()
                .chain(
                    facts
                        .candidates
                        .iter()
                        .filter_map(|candidate| match &candidate.identity {
                            CandidateIdentity::Git { base, .. } => Some(base.clone()),
                            CandidateIdentity::Blob { .. } => None,
                        }),
                )
                .collect(),
            candidates,
            merge_results,
            merge_parents,
            resolution_diffs,
        }
    }
}

/// Construct the deterministic history port used by store integration tests.
pub fn facts_git_for_test(facts: &ClaimFacts) -> impl GitHistoryPort {
    FactsGit::new(facts)
}

/// Persist and reload fixture facts for assertions against SQLite-backed authorities.
pub fn persist_claim_facts_for_test(
    facts: &ClaimFacts,
) -> Result<ClaimFacts, thala_store::connection::StoreError> {
    let connection = thala_store::connection::open_in_memory()?;
    write_claim_facts_fixture(&connection, facts)
}

/// Persist prior skill snapshots before the current fixture, then perform the production digest
/// lookup used to recover a job's immutable launch-time skill list.
pub fn load_skill_list_by_digest_for_test(
    facts: &ClaimFacts,
    historical_snapshots: &[Snapshot],
    wanted: &Digest,
) -> Result<Option<SkillListSnapshot>, thala_store::connection::StoreError> {
    let connection = thala_store::connection::open_in_memory()?;
    for snapshot in historical_snapshots {
        thala_store::write::insert_snapshot(&connection, snapshot)?;
    }
    write_claim_facts_fixture(&connection, facts)?;
    thala_store::facts::load_skill_list_by_digest(&connection, wanted)
}

impl GitHistoryPort for FactsGit {
    fn tip(&self, _repo: &RepoId, _branch: &BranchName) -> CommitId {
        self.tip.clone()
    }

    fn contains(&self, _repo: &RepoId, _branch: &BranchName, commit: &CommitId) -> bool {
        commit == &self.tip
            || self.merge_results.iter().any(|(found, _)| found == commit)
            || self.target_history.contains(commit)
    }

    fn tree_of(&self, commit: &CommitId) -> Option<TreeId> {
        self.merge_results
            .iter()
            .find(|(found, _)| found == commit)
            .map(|(_, tree)| tree.clone())
            .or_else(|| {
                self.candidates
                    .iter()
                    .find(|(_, candidate_commit, _)| candidate_commit == commit)
                    .and_then(|(_, _, tree)| tree.clone())
            })
    }

    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>> {
        self.merge_parents.get(commit).cloned()
    }

    fn relation_to_tip(&self, _repo: &RepoId, _branch: &BranchName, commit: &CommitId) -> Relation {
        if commit == &self.tip {
            Relation::IsTip
        } else if self.merge_results.iter().any(|(found, _)| found == commit)
            || self.target_history.contains(commit)
        {
            Relation::Ancestor
        } else {
            Relation::NotInHistory
        }
    }

    fn merge_preview(
        &self,
        _target: &TargetTip,
        _source: &CommitId,
        _strategy: MergeStrategy,
    ) -> MergePreview {
        MergePreview {
            result_tree: TreeId::from("fixture-result"),
            conflicts: Vec::new(),
        }
    }

    fn find_by_expected_result(
        &self,
        _repo: &RepoId,
        _branch: &BranchName,
        expected_target: &CommitId,
        expected_source: Option<&CommitId>,
        strategy: MergeStrategy,
        expected: &thala_domain::git_operation::ExpectedResult,
    ) -> Option<CommitId> {
        self.merge_results
            .iter()
            .find(|(commit, tree)| {
                let matches_expected = match expected {
                    thala_domain::git_operation::ExpectedResult::MergeCommit(wanted) => {
                        commit == wanted
                    }
                    thala_domain::git_operation::ExpectedResult::ResultTree(wanted) => {
                        tree == wanted
                    }
                };
                let Some(parents) = self.merge_parents.get(commit) else {
                    return false;
                };
                let target_is_parent = parents.contains(expected_target);
                let source_is_parent =
                    expected_source.is_some_and(|source| parents.contains(source));
                let topology_matches = match strategy {
                    MergeStrategy::MergeCommit => target_is_parent && source_is_parent,
                    MergeStrategy::Squash => parents.as_slice() == [expected_target.clone()],
                    MergeStrategy::Rebase => target_is_parent,
                };
                matches_expected && topology_matches
            })
            .map(|(commit, _)| commit.clone())
    }

    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId> {
        self.candidates
            .iter()
            .find(|(identity, _, _)| identity == candidate)
            .map(|(_, commit, _)| commit.clone())
    }

    fn resolution_diff(
        &self,
        auto_merge: &TreeId,
        resolved: &TreeId,
    ) -> thala_domain::ship_candidate::ResolutionDiff {
        self.resolution_diffs
            .get(&(auto_merge.clone(), resolved.clone()))
            .cloned()
            .unwrap_or_else(|| thala_domain::ship_candidate::ResolutionDiff {
                regions: Vec::new(),
            })
    }
}

/// 測試用的 agent+model（builder 與 reviewer 刻意使用不同 model，滿足 DifferentAgentModel）。
pub fn builder_model() -> AgentModel {
    AgentModel {
        harness: "codex".into(),
        model: "gpt-6-luna".into(),
    }
}

/// 測試用的 reviewer agent+model。
pub fn reviewer_model() -> AgentModel {
    AgentModel {
        harness: "claude".into(),
        model: "haiku".into(),
    }
}

/// `satisfy_until_done` 工作流（與 `thala_domain` 測試用 fixture 同形）：build → review。
pub fn satisfy_until_done_workflow() -> Workflow {
    Workflow {
        kind: WorkflowKind::SatisfyUntilDone,
        version: 1,
        producers: vec![
            ProducerRole {
                name: "build".to_owned(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            },
            ProducerRole {
                name: "review".to_owned(),
                persona: Persona::Reviewer,
                input: ProducerInput::CandidateOf("build".to_owned()),
                output: ProducerOutput::Review,
            },
        ],
        children: Vec::new(),
        fan_in: FanIn::AllOf {
            of: BTreeSet::from([FanInSet::Producers]),
        },
        params: KindParams::SatisfyUntilDone {},
        bindings: vec![
            ArtifactEvidenceBinding {
                from: BindingSource::Producer("build".to_owned()),
                satisfies: vec![criterion_id("AC-1"), criterion_id("AC-3")],
            },
            ArtifactEvidenceBinding {
                from: BindingSource::Producer("review".to_owned()),
                satisfies: vec![criterion_id("AC-2")],
            },
        ],
    }
}

fn criterion_id(value: &str) -> AcceptanceCriterionId {
    AcceptanceCriterionId::from(value)
}

fn complete_jev_fields() -> JevTypedFields {
    JevTypedFields {
        task_class: Some(thala_domain::workflow::TaskClass::NormalDevelopment),
        sizing_inputs: Some(SizingInputs {
            criteria_count: 3,
            touched_areas: vec!["src".to_owned()],
        }),
        uncertainty: Some("low".to_owned()),
        candidate_context: Some("builder candidate".to_owned()),
        agent_model_context: vec![builder_model()],
    }
}

fn spec_for(claim: &str) -> Spec {
    Spec {
        id: SpecId::from(format!("spec-{claim}")),
        version: 1,
        goal: format!("goal of {claim}"),
        scope: "scope".to_owned(),
        non_goals: Vec::new(),
        constraints: Vec::new(),
        acceptance_criteria: vec![
            AcceptanceCriterion {
                id: criterion_id("AC-1"),
                statement: "unit gate passes".to_owned(),
                verification: VerificationKind::MachineGate {
                    gate: GateId::from("unit"),
                },
                gherkin: Vec::new(),
            },
            AcceptanceCriterion {
                id: criterion_id("AC-2"),
                statement: "independent review passes".to_owned(),
                verification: VerificationKind::Review {
                    independence: IndependenceRequirement::DifferentAgentModel,
                },
                gherkin: Vec::new(),
            },
            AcceptanceCriterion {
                id: criterion_id("AC-3"),
                statement: "integration gate passes".to_owned(),
                verification: VerificationKind::MachineGate {
                    gate: GateId::from("integration"),
                },
                gherkin: Vec::new(),
            },
        ],
        derived_from: None,
        jev_fields: complete_jev_fields(),
    }
}

fn gates() -> Vec<Gate> {
    vec![
        Gate {
            id: GateId::from("unit"),
            revision: GateRevision(1),
            how_to_execute: "cargo test".to_owned(),
            required_environment: "rust".to_owned(),
            evidence_surfaces: BTreeSet::from([Surface::WorkDiff, Surface::Base, Surface::Spec]),

            ship_required: false,
            implementation_paths: BTreeSet::new(),
        },
        Gate {
            id: GateId::from("integration"),
            revision: GateRevision(1),
            how_to_execute: "cargo test --workspace".to_owned(),
            required_environment: "rust".to_owned(),
            evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),

            ship_required: false,
            implementation_paths: BTreeSet::new(),
        },
    ]
}

fn plan_for(claim: &ClaimId, spec: &Spec, workflow: &Workflow) -> Plan {
    let stage = |id: &str, persona, inputs: Vec<StageInput>, outputs: Vec<StageOutput>| Stage {
        id: StageId::from(id),
        persona,
        inputs,
        outputs,
        required_skill_digests: BTreeSet::new(),

        required_skill_names: BTreeSet::new(),
    };
    Plan {
        id: PlanId::from(format!("plan-{}", claim.0)),
        claim: claim.clone(),
        revision: 1,
        spec_version: spec.version,
        workflow: workflow.identity(),
        stages: vec![
            stage(
                "build",
                Persona::Builder,
                vec![StageInput::Spec],
                vec![StageOutput::Candidate],
            ),
            stage(
                "review",
                Persona::Reviewer,
                vec![StageInput::CurrentCandidate],
                vec![StageOutput::Review],
            ),
            stage(
                "unit-gate",
                Persona::Reviewer,
                vec![StageInput::CurrentCandidate],
                vec![StageOutput::Evidence {
                    gate: GateId::from("unit"),
                }],
            ),
            stage(
                "integration-gate",
                Persona::Reviewer,
                vec![StageInput::ShipCandidate],
                vec![StageOutput::Evidence {
                    gate: GateId::from("integration"),
                }],
            ),
        ],
        gate_pins: vec![
            GatePin {
                gate: GateId::from("unit"),
                revision: GateRevision(1),
            },
            GatePin {
                gate: GateId::from("integration"),
                revision: GateRevision(1),
            },
        ],
        acceptance_mapping: BTreeMap::from([
            (
                criterion_id("AC-1"),
                AcceptanceProducer::Stage(StageId::from("unit-gate")),
            ),
            (
                criterion_id("AC-2"),
                AcceptanceProducer::Stage(StageId::from("review")),
            ),
            (
                criterion_id("AC-3"),
                AcceptanceProducer::Stage(StageId::from("integration-gate")),
            ),
        ]),
        merge_strategy: MergeStrategy::MergeCommit,
        required_closing_operations: BTreeSet::new(),
        tasks: Vec::new(),
        planning_risk: PlanningRisk {
            sizing_not_green: false,
            planner_uncertainty: false,
            privileged_git_operation: false,
            modifies_gate_infrastructure: false,
            crosses_repo_or_domain: false,
        },
        skill_list_digest: Digest::of("skill-list"),
    }
}

fn authorization() -> Authorization {
    Authorization {
        version: 1,
        allowed_agent_models: vec![builder_model(), reviewer_model()],
        retry_limit: 2,
        adversarial_review_limit: 8,
        allowed_git_operations: BTreeSet::from([
            GitOperationKind::FormShipCandidate,
            GitOperationKind::Merge,
            GitOperationKind::CreatePullRequest,
        ]),
        api_fallback: ApiFallback::Forbidden,
        auto_adopt_judgment: BTreeMap::new(),
        independence: IndependenceRequirement::DifferentAgentModel,
        max_concurrent_jobs_global: 2,
        max_concurrent_jobs_per_subscription: 1,
        cancel_running_on_tighten: false,
        require_plan_review_on_risk: false,
        blocked_ask_after_secs: None,
        same_uid_opt_in: false,
        measurement_freeze: None,
        child_claim_allowance: None,
        expiry: None,
    }
}

fn target_tip(commit: &str) -> TargetTip {
    TargetTip {
        repo: RepoId::from(REPO),
        branch: BranchName::from(BRANCH),
        commit: CommitId::from(commit),
    }
}

/// 建立一個尚無 candidate、無 evidence 的 open claim facts（所有欄位確定性）。
fn scaffold(claim: &str) -> ClaimFacts {
    let claim_id = ClaimId::from(claim);
    let spec = spec_for(claim);
    let workflow = satisfy_until_done_workflow();
    let mut plan = plan_for(&claim_id, &spec, &workflow);
    let tip = target_tip("T0");
    let skill_list = SkillListSnapshot {
        entries: Vec::new(),
        scanned_seq: Seq(OBSERVED_SEQ),
        source: None,
    };
    plan.skill_list_digest = skill_list.list_digest();
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        Seq(OBSERVED_SEQ),
        SnapshotBody::GitTargetTip(tip.clone()),
    )
    .expect("git target tip snapshot matches its kind");
    let skill_snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        Seq(OBSERVED_SEQ),
        SnapshotBody::SkillList(skill_list),
    )
    .expect("skill-list snapshot matches its kind");
    let spec_ref = SpecVersionRef {
        spec_id: spec.id.clone(),
        version: spec.version,
    };
    let gate_facts = gates();
    let gate_sources = gate_facts
        .iter()
        .map(|gate| (gate.identity(), tip.commit.clone()))
        .collect();
    let authorization = authorization();
    ClaimFacts {
        authorization_revisions: Vec::new(),
        scheduling: None,
        claim: Claim {
            id: claim_id.clone(),
            issue: None,
            root: claim_id.clone(),
            parent: None,
            repo: RepoId::from(REPO),
            target_branch: BranchName::from(BRANCH),
            spec: spec_ref,
            authorization_version: 1,
            workflow: workflow.identity(),
            closure: None,
        },
        spec,
        spec_latest_version: 1,
        latest_spec: None,
        authorization,
        authorization_latest_version: 1,
        latest_authorization: None,
        authorization_latest_seq: None,
        authorization_latest_automatic: false,
        plan_adoption_authorization: None,
        plan: Some(plan),
        workflow,
        gates: gate_facts,
        candidates: Vec::new(),
        ship_candidates: Vec::new(),
        evidence: Vec::new(),
        jobs: Vec::new(),
        pending_results: Vec::new(),
        git_operations: Vec::new(),
        snapshots: BTreeMap::from([
            (SnapshotKind::GitTargetTip, snapshot),
            (SnapshotKind::SkillList, skill_snapshot),
        ]),
        observed_seq: Seq(OBSERVED_SEQ),
        decisions: Vec::new(),
        judgments: Vec::new(),
        ledger: Vec::new(),
        budgets: Vec::new(),
        children: Vec::new(),
        merge_queue: MergeQueueView {
            position: None,
            is_head: false,
            ahead: Vec::new(),
            current_tip: CommitId::from("T0"),
        },
        resources: ResourceFacts {
            subscriptions: Vec::new(),
            api_budget_remaining: Units(0),
            running_jobs_global: 0,
            running_jobs_per_subscription: BTreeMap::new(),
            workspace_capacity: 2,
            subscription_reservations: Vec::new(),
            concurrency_limits: None,
            running_jobs_per_provider: Default::default(),
            provider_of_model: Default::default(),
            capability_tiers: None,
            reviewer_tier_rule: Default::default(),
            reservation_quota_pct: Default::default(),
            policy_slot_caps: Default::default(),
        },
        blocked_deadline_passed: false,
        current_runtime_instance_id: RUNTIME_INSTANCE.to_owned(),

        evidence_seq: BTreeMap::new(),
        candidate_touched_paths: BTreeMap::new(),
        gate_sources,
        worktrees: Vec::new(),
        candidate_refs: Vec::new(),
        cleanup_candidate_references: BTreeSet::new(),
        exited_process_trees: BTreeSet::new(),
        launch_pending_jobs: BTreeSet::new(),
        api_reserved_jobs: BTreeSet::new(),
        api_budget_models: None,
        adopted_skill_list: None,
        child_spawns: Vec::new(),
        spawn_record: None,
        child_outputs: BTreeMap::new(),
        parent_declares_child_output: None,
        unresolved_isolation_incidents: Vec::new(),
        isolation_retried_attempts: BTreeSet::new(),
    }
}

fn accepted_record(job: &str, seq: u64) -> AcceptanceRecord {
    AcceptanceRecord::new(
        Some(JobRef {
            job: JobId::from(job),
            attempt: 1,
        }),
        None,
        Seq(seq),
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        },
    )
    .expect("all five checks are true")
}

/// 情境用 facts 建構器。`ClaimFactsBuilder::t0()`、`scenario_a()`／`b()`／`c()` 一行建立對應情境。
pub struct ClaimFactsBuilder {
    facts: ClaimFacts,
    candidate_count: u64,
    evidence_count: u64,
    gate_records: BTreeMap<GateIdentity, GateRecord>,
    review_evidence_exclude_base: bool,
}

impl ClaimFactsBuilder {
    /// 以 `claim` 為 id 建立空白 open claim（無 candidate、位於 queue 首位）。
    pub fn new(claim: &str) -> Self {
        let mut builder = Self {
            facts: scaffold(claim),
            candidate_count: 0,
            evidence_count: 0,
            gate_records: BTreeMap::new(),
            review_evidence_exclude_base: false,
        };
        builder.facts.merge_queue = MergeQueueView {
            position: Some(0),
            is_head: true,
            ahead: Vec::new(),
            current_tip: CommitId::from("T0"),
        };
        builder
    }

    /// Load the reusable M2 development plan fixture and bind it to a deterministic claim.
    pub fn development_m2() -> Self {
        let mut builder = Self::new("claim-development-m2");
        let mut plan: Plan = serde_json::from_str(include_str!("../plans/development_m2.json"))
            .expect("development_m2 plan fixture is valid");
        plan.id = PlanId::from(format!("plan-{}", builder.facts.claim.id));
        plan.claim = builder.facts.claim.id.clone();
        plan.spec_version = builder.facts.spec.version;
        plan.workflow = builder.facts.workflow.identity();
        let skill_list = SkillListSnapshot {
            entries: vec![SkillListEntry {
                name: "paulsha-conventions".to_owned(),
                description: "Repository conventions and preflight guidance".to_owned(),
                digest: Digest::of("skill:paulsha-conventions"),
                validation: SkillValidation::Valid,
            }],
            scanned_seq: builder.facts.observed_seq,
            source: None,
        };
        plan.skill_list_digest = skill_list.list_digest();
        for stage in &mut plan.stages {
            stage.required_skill_digests = thala_domain::plan::resolve_required_skills(
                &stage.required_skill_names,
                &skill_list,
            )
            .expect("development_m2 required skills exist in its fixture snapshot");
        }
        builder.facts.snapshots.insert(
            SnapshotKind::SkillList,
            Snapshot::new(
                SnapshotKind::SkillList,
                skill_list.scanned_seq,
                SnapshotBody::SkillList(skill_list.clone()),
            )
            .expect("development_m2 skill-list snapshot matches its kind"),
        );
        for (id, statement, gate) in [
            ("AC-4", "conventions gate passes", "conventions"),
            ("AC-5", "preflight CI gate passes", "preflight-ci"),
        ] {
            builder
                .facts
                .spec
                .acceptance_criteria
                .push(AcceptanceCriterion {
                    id: criterion_id(id),
                    statement: statement.to_owned(),
                    verification: VerificationKind::MachineGate {
                        gate: GateId::from(gate),
                    },
                    gherkin: Vec::new(),
                });
        }
        builder.facts.plan = Some(plan);
        let source_commit = builder.facts.merge_queue.current_tip.clone();
        for (index, (id, paths)) in [
            (
                "conventions",
                BTreeSet::from([
                    ".project-policy.yml".to_owned(),
                    "scripts/gates.sh".to_owned(),
                ]),
            ),
            (
                "preflight-ci",
                BTreeSet::from([".github/workflows/".to_owned()]),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let gate = Gate {
                id: GateId::from(id),
                revision: GateRevision(1),
                how_to_execute: "paulsha-conventions policy_check".to_owned(),
                required_environment: String::new(),
                evidence_surfaces: BTreeSet::from([
                    Surface::IntegrationTree,
                    Surface::Base,
                    Surface::Spec,
                ]),
                ship_required: true,
                implementation_paths: paths,
            };
            builder = builder.with_gate_record(GateRecord {
                content_digest: Digest::of(&gate),
                gate,
                source_commit: source_commit.clone(),
                created_seq: Seq(OBSERVED_SEQ + index as u64 + 1),
            });
        }
        builder
    }

    /// M3 development scenario with review evidence surfaces `{WorkDiff, Spec}`.
    pub fn development_m3() -> Self {
        let mut builder = Self::development_m2();
        builder = builder.with_same_uid_opt_in(true);
        builder.review_evidence_exclude_base = true;
        for evidence in &mut builder.facts.evidence {
            if matches!(&evidence.producer, EvidenceProducer::Reviewer { .. }) {
                evidence.required_surfaces.remove(&Surface::Base);
            }
        }
        builder
    }

    pub fn with_exited_process_tree(mut self, job: JobRef) -> Self {
        self.facts.exited_process_trees.insert(job);
        self
    }

    pub fn with_adopted_skill_list(mut self, list: SkillListSnapshot) -> Self {
        self.facts.adopted_skill_list = Some(list);
        self
    }

    pub fn with_pending_ready_job(mut self, job: Job) -> Self {
        debug_assert!(matches!(job.state, JobState::Ready));
        self.facts.jobs.push(job);
        self
    }

    pub fn with_launch_pending_job(mut self, job: JobRef) -> Self {
        self.facts.launch_pending_jobs.insert(job);
        self
    }

    pub fn with_same_uid_opt_in(mut self, enabled: bool) -> Self {
        self.facts.authorization.same_uid_opt_in = enabled;
        self
    }

    pub fn with_gate_record(mut self, record: GateRecord) -> Self {
        let identity = record.gate.identity();
        if let Some(existing) = self
            .facts
            .gates
            .iter_mut()
            .find(|gate| gate.identity() == identity)
        {
            *existing = record.gate.clone();
        } else {
            self.facts.gates.push(record.gate.clone());
        }
        self.facts
            .gates
            .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
        self.facts
            .gate_sources
            .insert(identity, record.source_commit.clone());
        self.gate_records.insert(identity, record);
        self
    }

    pub fn with_worktree(mut self, record: WorktreeRecord) -> Self {
        self.facts.worktrees.push(record);
        self
    }

    pub fn with_candidate_ref(mut self, record: CandidateRefRecord) -> Self {
        self.facts.candidate_refs.push(record);
        self
    }

    pub fn with_evidence_seq(mut self, evidence: EvidenceId, seq: Seq) -> Self {
        self.facts.evidence_seq.insert(evidence, seq);
        self
    }

    pub fn with_touched_paths(mut self, candidate: CandidateId, paths: BTreeSet<String>) -> Self {
        self.facts.candidate_touched_paths.insert(candidate, paths);
        self
    }

    /// 加入一個已採信的 Git candidate（tree／base 決定 identity），並附上 AC-1、AC-2 的 Pass evidence。
    pub fn accepted_candidate(self, tree: &str, base: &str) -> Self {
        let identity = CandidateIdentity::Git {
            tree: TreeId::from(tree),
            base: CommitId::from(base),
            work_diff: WorkDiffId::from(format!("wd-{tree}")),
        };
        self.accepted_candidate_identity(identity)
    }

    /// 加入一個已採信的 candidate，identity 由呼叫端給定（例如由真實 commit 推得的 tree／base／work diff）。
    pub fn accepted_candidate_identity(mut self, identity: CandidateIdentity) -> Self {
        self.candidate_count += 1;
        let claim = self.facts.claim.id.clone();
        let lineage = Lineage {
            parent: None,
            origin: CandidateOrigin::JobOutput(JobRef {
                job: JobId::from(format!("job-build-{}", self.candidate_count)),
                attempt: 1,
            }),
        };
        let candidate = Candidate::new(
            claim,
            identity,
            self.facts.spec.version,
            lineage,
            Some(accepted_record(
                &format!("job-build-{}", self.candidate_count),
                self.facts.observed_seq.0,
            )),
        );
        let surfaces = candidate
            .surfaces(self.facts.spec.content_digest())
            .surfaces;
        let candidate_id = candidate.id.clone();
        let build_stage = self
            .facts
            .plan
            .as_ref()
            .and_then(|plan| {
                plan.stages
                    .iter()
                    .find(|stage| stage.id == StageId::from("build"))
            })
            .expect("fixture has a builder stage");
        self.facts.jobs.push(Job {
            r#ref: JobRef {
                job: JobId::from(format!("job-build-{}", self.candidate_count)),
                attempt: 1,
            },
            claim: self.facts.claim.id.clone(),
            stage: build_stage.id.clone(),
            persona: Persona::Builder,
            agent_model: builder_model(),
            shell: Shell::Bash,
            stage_contract_digest: build_stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: self.facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,

                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from(format!("reservation-build-{}", self.candidate_count)),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: true,
        });
        self.facts.candidates.push(candidate);
        self.push_pass_evidence(&candidate_id, &surfaces, "AC-1", "unit");
        self.push_pass_evidence(&candidate_id, &surfaces, "AC-2", "review");
        self
    }

    /// 設定 merge queue 的位置與前方的 claim；`position == 0` 即為 head。
    pub fn queue_position(mut self, position: usize, ahead: &[&str]) -> Self {
        self.facts.merge_queue = MergeQueueView {
            position: Some(position),
            is_head: position == 0,
            ahead: ahead.iter().map(|id| ClaimId::from(*id)).collect(),
            current_tip: CommitId::from("T0"),
        };
        self
    }

    /// 完成建構。
    pub fn build(self) -> ClaimFacts {
        self.build_with_gate_records().0
    }

    /// 完成建構並保留每個 gate record 的 persisted `created_seq`。
    pub fn build_with_gate_records(mut self) -> (ClaimFacts, Vec<GateRecord>) {
        for gate in &self.facts.gates {
            self.facts
                .gate_sources
                .entry(gate.identity())
                .or_insert_with(|| self.facts.merge_queue.current_tip.clone());
        }
        let mut records = self
            .facts
            .gates
            .iter()
            .enumerate()
            .map(|(index, gate)| {
                self.gate_records
                    .get(&gate.identity())
                    .cloned()
                    .unwrap_or_else(|| GateRecord {
                        gate: gate.clone(),
                        source_commit: self.facts.gate_sources[&gate.identity()].clone(),
                        content_digest: Digest::of(gate),
                        created_seq: Seq(index as u64 + 1),
                    })
            })
            .collect::<Vec<_>>();
        records.sort_by(|left, right| {
            (&left.gate.id, left.gate.revision).cmp(&(&right.gate.id, right.gate.revision))
        });
        (self.facts, records)
    }

    /// T0：單一 claim，已採信 candidate 位於 target tip T0，位於 queue 首位。
    pub fn t0() -> ClaimFacts {
        Self::new("claim-t0")
            .accepted_candidate("tree-t0", "T0")
            .queue_position(0, &[])
            .build()
    }

    /// A：三個 ready claim 中的第一個（queue head）。
    pub fn scenario_a() -> ClaimFacts {
        Self::new("claim-a")
            .accepted_candidate("tree-a", "T0")
            .queue_position(0, &[])
            .build()
    }

    /// B：queue 第二位，前方為 A。
    pub fn scenario_b() -> ClaimFacts {
        Self::new("claim-b")
            .accepted_candidate("tree-b", "T0")
            .queue_position(1, &["claim-a"])
            .build()
    }

    /// C：queue 第三位，前方為 A、B。
    pub fn scenario_c() -> ClaimFacts {
        Self::new("claim-c")
            .accepted_candidate("tree-c", "T0")
            .queue_position(2, &["claim-a", "claim-b"])
            .build()
    }

    fn push_pass_evidence(
        &mut self,
        candidate: &CandidateId,
        surfaces: &BTreeMap<Surface, Digest>,
        criterion: &str,
        kind: &str,
    ) {
        self.evidence_count += 1;
        let producer = if kind == "unit" {
            EvidenceProducer::Gate {
                identity: GatePin {
                    gate: GateId::from("unit"),
                    revision: GateRevision(1),
                }
                .identity(),
            }
        } else {
            EvidenceProducer::Reviewer { round: 1 }
        };
        let persona = Persona::Reviewer;
        let mut required_surfaces = surfaces.clone();
        if kind == "review" && self.review_evidence_exclude_base {
            required_surfaces.remove(&Surface::Base);
        }
        let evidence = Evidence {
            id: EvidenceId::from(format!("ev-{}-{}", kind, self.evidence_count)),
            claim: self.facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(candidate.clone()),
            producer,
            criteria: BTreeSet::from([criterion_id(criterion)]),
            required_surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from(format!("job-{kind}-{}", self.evidence_count)),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        };
        let evidence = Evidence::new(evidence, Persona::Reviewer)
            .expect("reviewer-origin evidence is accepted");
        self.facts.evidence.push(evidence);
    }
}

/// 把 facts 的不變式集中斷言（proptest 生成器與情境 fixture 共用）：
/// spec／workflow 有效、plan 不是 `Invalid`、evidence 與 ship candidate 指向存在的 candidate。
pub fn assert_facts_well_formed(facts: &ClaimFacts) {
    assert_facts_well_formed_with_plan_errors(facts, &[]);
}

fn assert_facts_well_formed_with_plan_errors(
    facts: &ClaimFacts,
    allowed_plan_errors: &[PlanValidationError],
) {
    assert!(
        facts.spec.validate().is_ok(),
        "spec invalid: {:?}",
        facts.spec.validate()
    );
    assert!(
        facts.workflow.validate().is_ok(),
        "workflow invalid: {:?}",
        facts.workflow.validate()
    );
    let plan = facts.plan.as_ref().expect("fixtures always carry a plan");
    match validate_plan(plan, &facts.spec, &facts.workflow) {
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. } => assert!(
            allowed_plan_errors.is_empty(),
            "expected plan validation errors {allowed_plan_errors:?}, got a valid plan"
        ),
        PlanValidation::Invalid(errors) => assert_eq!(
            errors, allowed_plan_errors,
            "plan validation errors must match the explicitly allowed fixture errors"
        ),
    }
    let candidate_ids: BTreeSet<&CandidateId> = facts
        .candidates
        .iter()
        .map(|candidate| &candidate.id)
        .collect();
    for evidence in &facts.evidence {
        match &evidence.subject {
            EvidenceSubject::Candidate(id) => assert!(
                candidate_ids.contains(id),
                "evidence {} points at missing candidate {id}",
                evidence.id
            ),
            EvidenceSubject::CandidatePair { left, right } => {
                assert!(
                    candidate_ids.contains(left),
                    "evidence {} has missing pair candidate {left}",
                    evidence.id
                );
                assert!(
                    candidate_ids.contains(right),
                    "evidence {} has missing pair candidate {right}",
                    evidence.id
                );
                assert!(
                    left < right,
                    "evidence {} pair must be ordered",
                    evidence.id
                );
                assert!(
                    matches!(
                        &evidence.verdict,
                        EvidenceVerdict::Preferred { winner } if winner == left || winner == right
                    ),
                    "evidence {} pair winner must be one of its candidates",
                    evidence.id
                );
            }
            EvidenceSubject::ShipCandidate(_)
            | EvidenceSubject::Spec(_)
            | EvidenceSubject::Plan { .. } => {}
        }
    }
    for ship in &facts.ship_candidates {
        assert!(
            candidate_ids.contains(&ship.source),
            "ship candidate {} points at missing source {}",
            ship.id,
            ship.source
        );
    }
}

/// Persist a newer spec revision and reload the claim facts after the store transition.
pub fn insert_spec_revision_and_reload(
    facts: &ClaimFacts,
    revised_spec: &Spec,
) -> Result<ClaimFacts, thala_store::connection::StoreError> {
    let connection = thala_store::connection::open_in_memory()?;
    write_claim_facts_fixture(&connection, facts)?;
    thala_store::write::insert_spec(&connection, revised_spec)?;
    thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
}

/// Apply a runtime event to a materialized fixture job using the domain generation rule.
/// Core and daemon restarts retain a launched job so derivation can reattach it.
pub fn apply_runtime_event(facts: &mut ClaimFacts, job_ref: &JobRef, event: RuntimeEvent) {
    let job = facts
        .jobs
        .iter_mut()
        .find(|job| &job.r#ref == job_ref)
        .expect("runtime event references a fixture job");
    job.generation = generation_after(job.generation, &event);
}

/// Adopt a plan revision in SQLite and reload facts after the persisted transition.
pub fn adopt_plan_revision_and_reload(
    facts: &ClaimFacts,
    revised_plan: &Plan,
) -> Result<ClaimFacts, thala_store::connection::StoreError> {
    let connection = thala_store::connection::open_in_memory()?;
    let previous = facts.plan.as_ref().ok_or_else(|| {
        thala_store::connection::StoreError::InvalidData("fixture 缺少初始 plan".into())
    })?;
    let mut fixture_facts = facts.clone();
    for pin in &revised_plan.gate_pins {
        if fixture_facts
            .gates
            .iter()
            .any(|gate| gate.id == pin.gate && gate.revision == pin.revision)
        {
            continue;
        }
        let mut gate = fixture_facts
            .gates
            .iter()
            .find(|gate| gate.id == pin.gate)
            .cloned()
            .ok_or_else(|| {
                thala_store::connection::StoreError::InvalidData(format!(
                    "fixture 缺少 plan gate {} 的可複製 revision",
                    pin.gate
                ))
            })?;
        let previous_identity = gate.identity();
        gate.revision = pin.revision;
        let source = fixture_facts
            .gate_sources
            .get(&previous_identity)
            .cloned()
            .unwrap_or_else(|| fixture_facts.merge_queue.current_tip.clone());
        fixture_facts.gate_sources.insert(gate.identity(), source);
        fixture_facts.gates.push(gate);
    }
    fixture_facts
        .gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    write_claim_facts_fixture(&connection, &fixture_facts)?;
    let mut history = fixture_facts
        .gate_sources
        .values()
        .cloned()
        .collect::<BTreeSet<_>>();
    history.remove(&fixture_facts.merge_queue.current_tip);
    let mut history = history.into_iter().collect::<Vec<_>>();
    history.push(fixture_facts.merge_queue.current_tip.clone());
    let mut git = crate::git_sim::SimGit::new();
    git.seed_branch_history(
        &fixture_facts.claim.repo,
        &fixture_facts.claim.target_branch,
        &history,
    );
    let on_target = |commit: &thala_domain::ids::CommitId| {
        git.contains(
            &fixture_facts.claim.repo,
            &fixture_facts.claim.target_branch,
            commit,
        )
    };
    let first_decision = Decision {
        id: DecisionId::from("matrix-plan-adoption-v1"),
        claim: Some(facts.claim.id.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: previous.id.clone(),
            revision: previous.revision,
            plan_review: None,
        },
        seq: Seq(facts.observed_seq.0 + 1),
    };
    thala_store::write::insert_decision(&connection, &first_decision)?;
    thala_store::write::adopt_plan(
        &connection,
        &previous.id,
        previous.revision,
        &first_decision.id,
        &on_target,
    )?;
    thala_store::write::insert_plan(&connection, revised_plan)?;
    let second_decision = Decision {
        id: DecisionId::from("matrix-plan-adoption-v2"),
        claim: Some(facts.claim.id.clone()),
        kind: thala_domain::decision::DecisionKind::PlanAdopted {
            plan: revised_plan.id.clone(),
            revision: revised_plan.revision,
            plan_review: None,
        },
        seq: Seq(facts.observed_seq.0 + 2),
    };
    thala_store::write::insert_decision(&connection, &second_decision)?;
    thala_store::write::adopt_plan(
        &connection,
        &revised_plan.id,
        revised_plan.revision,
        &second_decision.id,
        &on_target,
    )?;
    thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
}

/// Apply an admitted action through the store and return persisted decisions before and after.
pub fn admit_with_store_decision_rows(
    facts: &ClaimFacts,
    step: &thala_domain::next_step::NextStep,
    requested: &thala_domain::next_step::NextAction,
) -> Result<
    (
        Vec<thala_domain::decision::Decision>,
        Vec<thala_domain::decision::Decision>,
    ),
    thala_store::connection::StoreError,
> {
    let connection = thala_store::connection::open_in_memory()?;
    let materialized = write_claim_facts_fixture(&connection, facts)?;
    let before = thala_store::facts::load_decisions(&connection, &facts.claim.id)?;
    let requested = Ok(Box::new(requested.clone()));
    thala_store::write::admit(&connection, &materialized, step, &requested)?;
    let after = thala_store::facts::load_decisions(&connection, &facts.claim.id)?;
    Ok((before, after))
}

/// Compare derivation over materialized facts with derivation over SQLite-loaded facts (§11).
/// Caller-only configuration/runtime inputs are supplied to both paths where the schema has no
/// authoritative row; persisted fields remain asserted against the loaded values.
pub fn assert_both_paths(
    facts: &ClaimFacts,
    judgment: &dyn JudgmentPort,
) -> thala_domain::next_step::Derivation {
    assert_both_paths_inner(facts, judgment, None, &[], &[])
}

/// Compare both derivation paths for a fixture whose plan has a specifically expected M2 gate
/// validation error and only the listed M1 structural plan errors.
pub fn assert_both_paths_with_plan_validation_error(
    facts: &ClaimFacts,
    expected_gate_error: PlanValidationError,
    allowed_plan_errors: &[PlanValidationError],
    judgment: &dyn JudgmentPort,
) -> thala_domain::next_step::Derivation {
    let plan = facts.plan.as_ref().expect("fixtures always carry a plan");
    let skills = facts
        .snapshots
        .get(&SnapshotKind::SkillList)
        .and_then(|snapshot| match &snapshot.body {
            SnapshotBody::SkillList(skills) => Some(skills),
            _ => None,
        })
        .expect("fixtures always carry a skill-list snapshot");
    let errors = validate_plan_against_gates(
        plan,
        None,
        &facts.gates,
        &facts.gate_sources,
        &|_| true,
        skills,
        &facts.spec,
        &facts.workflow,
    )
    .expect_err("fixture must exercise an invalid gate definition");
    assert!(
        errors.contains(&expected_gate_error),
        "expected gate validation error {expected_gate_error:?} in {errors:?}"
    );
    assert_facts_well_formed_with_plan_errors(facts, allowed_plan_errors);
    assert_both_paths_inner(facts, judgment, None, &[], allowed_plan_errors)
}

/// Compare the pure-facts and SQLite-loaded derivations against the same external Git history.
/// This supports fixtures where `SimGit` has state not represented by a receipt in `ClaimFacts`.
pub fn assert_both_paths_with_git(
    facts: &ClaimFacts,
    git: &dyn GitHistoryPort,
    judgment: &dyn JudgmentPort,
) -> thala_domain::next_step::Derivation {
    assert_both_paths_inner(facts, judgment, Some(git), &[], &[])
}

/// Compare both paths while materializing historical snapshots referenced by immutable job input.
pub fn assert_both_paths_with_snapshot_history(
    facts: &ClaimFacts,
    historical_snapshots: &[thala_domain::snapshot::Snapshot],
    judgment: &dyn JudgmentPort,
) -> thala_domain::next_step::Derivation {
    assert_both_paths_inner(facts, judgment, None, historical_snapshots, &[])
}

/// §13.8 wp5-dev-05：M1 的 git-aware fixture 以 builder 佔位 tip（例如 "T0"）填 `gate_sources`，事後才把 tip／候選
/// 換成 SimGit 建立的 commit。推導前把 SimGit **不認識**的 gate source（`tree_of` 回 `None`）正規化為當前 target tip；
/// SimGit 認識的 commit 一律不動，C4 的「gate 定義取自 candidate tree」反例仍會被 `GateSourceNotOnTarget` 拒絕。
pub fn normalize_placeholder_gate_sources(
    facts: &ClaimFacts,
    git: Option<&dyn GitHistoryPort>,
) -> ClaimFacts {
    let Some(git) = git else {
        return facts.clone();
    };
    let mut normalized = facts.clone();
    let tip = git.tip(&facts.claim.repo, &facts.claim.target_branch);
    for source in normalized.gate_sources.values_mut() {
        if git.tree_of(source).is_none() {
            *source = tip.clone();
        }
    }
    normalized
}

fn assert_both_paths_inner(
    facts: &ClaimFacts,
    judgment: &dyn JudgmentPort,
    git_override: Option<&dyn GitHistoryPort>,
    historical_snapshots: &[thala_domain::snapshot::Snapshot],
    allowed_plan_errors: &[PlanValidationError],
) -> thala_domain::next_step::Derivation {
    assert_facts_well_formed_with_plan_errors(facts, allowed_plan_errors);
    // §13.8 wp5-dev-05：外部 SimGit 不認識的佔位 gate source 正規化為其 tip；沒有外部 git 時由 FactsGit
    // 把 facts 記錄的 gate 來源視為 target 歷史，不改 facts。
    let normalized = normalize_placeholder_gate_sources(facts, git_override);
    let facts = &normalized;
    let json = serde_json::to_string(facts).expect("facts serialize");
    let back: ClaimFacts = serde_json::from_str(&json).expect("facts deserialize");
    assert_eq!(&back, facts, "facts must round-trip through JSON unchanged");
    let connection =
        thala_store::connection::open_fixture_in_memory().expect("open in-memory store");
    for snapshot in historical_snapshots {
        thala_store::write::insert_snapshot(&connection, snapshot)
            .expect("insert immutable historical snapshot");
    }
    let mut expected = fixture_writer::write_claim_facts_fixture_for_both_paths(&connection, &back)
        .expect("write fixture facts");
    let mut stored = thala_store::facts::load_claim_facts(&connection, &expected.claim.id)
        .expect("load fixture facts");
    assert_eq!(stored.observed_seq, expected.observed_seq);
    assert_eq!(stored.spec, expected.spec);
    assert_eq!(stored.latest_spec, expected.latest_spec);
    assert_eq!(stored.authorization, expected.authorization);
    assert_eq!(stored.latest_authorization, expected.latest_authorization);
    let mut expected_gates = back.gates.clone();
    expected_gates
        .sort_by(|left, right| (&left.id, left.revision).cmp(&(&right.id, right.revision)));
    assert_eq!(
        stored.gates, expected_gates,
        "gates must come from fixture rows"
    );
    let expected_gate_sources = back
        .gates
        .iter()
        .map(|gate| {
            (
                gate.identity(),
                back.gate_sources
                    .get(&gate.identity())
                    .cloned()
                    .unwrap_or_else(|| back.merge_queue.current_tip.clone()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(stored.gate_sources, expected_gate_sources);
    let worktree_projection = |records: &[WorktreeRecord]| {
        let mut projected = records
            .iter()
            .map(|record| {
                (
                    record.intent.clone(),
                    record
                        .events
                        .iter()
                        .map(|(_, event)| event.clone())
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        projected.sort_by(|left, right| left.0.id.cmp(&right.0.id));
        projected
    };
    assert_eq!(
        worktree_projection(&stored.worktrees),
        worktree_projection(&back.worktrees),
        "worktree intents and event kinds must round-trip from input facts"
    );
    assert_eq!(stored.candidate_refs, back.candidate_refs);
    let evidence_rows = connection
        .prepare("SELECT evidence_id, created_seq FROM evidence WHERE claim_id = ?1")
        .unwrap()
        .query_map([back.claim.id.as_ref()], |row| {
            Ok((
                EvidenceId::from(row.get::<_, String>(0)?),
                Seq(row.get::<_, u64>(1)?),
            ))
        })
        .unwrap()
        .collect::<Result<std::collections::BTreeMap<_, _>, _>>()
        .expect("read evidence source rows");
    assert_eq!(
        stored.evidence_seq, evidence_rows,
        "evidence_seq must match evidence.created_seq rows"
    );
    // §6.3-1／§13.8 wp5-dev-02：evidence_seq 由 store 發號；pure 路的 facts 必須帶同一份 seq，
    // 否則 pure 走 M1 推定鏈、stored 走 seq，「最新 verdict」會分歧。
    expected.evidence_seq = evidence_rows.clone();
    assert_eq!(
        stored.candidate_touched_paths, back.candidate_touched_paths,
        "candidate touched paths must come from input facts"
    );
    assert_eq!(stored.merge_queue.position, expected.merge_queue.position);
    assert_eq!(stored.merge_queue.is_head, expected.merge_queue.is_head);
    assert_eq!(stored.merge_queue.ahead, expected.merge_queue.ahead);
    let persisted_tip = expected
        .snapshots
        .values()
        .find_map(|snapshot| match &snapshot.body {
            SnapshotBody::GitTargetTip(target)
                if target.repo == expected.claim.repo
                    && target.branch == expected.claim.target_branch =>
            {
                Some(target.commit.clone())
            }
            _ => None,
        })
        .expect("fixture includes the target-tip snapshot");
    assert_eq!(stored.merge_queue.current_tip, persisted_tip);
    let child_rows: i64 = connection
        .query_row(
            "SELECT count(*) FROM claims WHERE parent_claim_id = ?1",
            [expected.claim.id.as_ref()],
            |row| row.get(0),
        )
        .expect("count persisted child claims");
    if usize::try_from(child_rows).ok() == Some(expected.children.len()) {
        assert_eq!(stored.children, expected.children);
    } else if child_rows == 0 {
        // ChildClaimFact omits the child workflow definition needed to create its FK row.
        stored.children = expected.children.clone();
    } else {
        panic!(
            "fixture {} materialized {child_rows} child rows for {} child facts",
            expected.claim.id,
            expected.children.len()
        );
    }

    if expected
        .budgets
        .iter()
        .any(|budget| budget.scope == thala_domain::budget::BudgetScope::Api)
    {
        assert_eq!(
            stored.resources.api_budget_remaining,
            expected.resources.api_budget_remaining
        );
    } else {
        stored.resources.api_budget_remaining = expected.resources.api_budget_remaining;
    }
    assert_eq!(
        stored.resources.running_jobs_global,
        expected.resources.running_jobs_global
    );
    assert_eq!(
        stored.resources.running_jobs_per_subscription,
        expected.resources.running_jobs_per_subscription
    );
    if expected
        .snapshots
        .values()
        .any(|snapshot| snapshot.kind == SnapshotKind::Quota)
    {
        assert_eq!(
            stored.resources.subscriptions,
            expected.resources.subscriptions
        );
    } else {
        // Without quota snapshots there is no persisted subscription authority.
        stored.resources.subscriptions = expected.resources.subscriptions.clone();
    }
    let active_worktrees: u32 = connection
        .query_row(
            "SELECT count(*) FROM worktrees w
             WHERE w.deleted_seq IS NULL AND EXISTS (
                 SELECT 1 FROM worktree_events e
                 WHERE e.worktree_id = w.worktree_id AND e.kind = 'created'
             )",
            [],
            |row| row.get(0),
        )
        .expect("count active worktrees for workspace capacity");
    let expected_workspace_capacity = back
        .authorization
        .max_concurrent_jobs_global
        .saturating_sub(active_worktrees);
    assert_eq!(
        stored.resources.workspace_capacity,
        expected_workspace_capacity
    );
    assert_eq!(
        expected.resources.workspace_capacity, expected_workspace_capacity,
        "fixture writer must compute workspace capacity independently"
    );

    // These caller-supplied inputs have no authoritative store row.
    stored.resources.provider_of_model = expected.resources.provider_of_model.clone();
    stored.blocked_deadline_passed = expected.blocked_deadline_passed;
    stored.current_runtime_instance_id = expected.current_runtime_instance_id.clone();
    // The persisted target-tip snapshot remains a hint. Derivation reads the live Git tip from
    // the shared port, so do not rewrite the stored view before comparing both paths.
    // Version watermarks without a corresponding content row are the explicit WP11 schema gap.
    if expected.spec_latest_version > stored.spec_latest_version {
        stored.spec_latest_version = expected.spec_latest_version;
    } else {
        assert_eq!(stored.spec_latest_version, expected.spec_latest_version);
    }
    if expected.authorization_latest_version > stored.authorization_latest_version {
        stored.authorization_latest_version = expected.authorization_latest_version;
    } else {
        assert_eq!(
            stored.authorization_latest_version,
            expected.authorization_latest_version
        );
    }
    let default_git = git_override.is_none().then(|| FactsGit::new(&expected));
    let git: &dyn GitHistoryPort = git_override.unwrap_or_else(|| {
        default_git
            .as_ref()
            .expect("default Git history exists when no override is supplied")
    });
    // Git history is an external authority shared by both derivations.
    let pure = thala_domain::next_step::derive_next_step(&expected, git, judgment);
    let persisted = thala_domain::next_step::derive_next_step(&stored, git, judgment);
    assert_eq!(
        persisted, pure,
        "SQLite roundtrip must preserve derived next step"
    );
    pure
}

#[cfg(test)]
mod tests {
    use super::{
        assert_both_paths, assert_facts_well_formed, fixture_writer, reviewer_model,
        write_claim_facts_fixture, ClaimFactsBuilder,
    };
    use proptest::strategy::{Strategy, ValueTree};
    use proptest::test_runner::{Config, TestRunner};
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::authorization::{AgentModel, IndependenceRequirement};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
    use thala_domain::candidate::{
        Candidate, CandidateIdentity, CandidateOrigin, Lineage, SubjectSurfaces, Surface,
    };
    use thala_domain::claim::Claim;
    use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
    use thala_domain::evidence::{
        evidence_applicability, Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict,
        Provenance,
    };
    use thala_domain::facts::ClaimFacts;
    use thala_domain::git_operation::{
        ExpectedResult, GitOperation, GitOperationFailure, GitOperationKind, GitOperationResult,
        MergeReceipt,
    };
    use thala_domain::ids::{
        AcceptanceCriterionId, ClaimId, CommitId, DecisionId, EvidenceId, GateId, JobId,
        NonEmptyString, OperationId, ReservationId, Seq, StageId, TreeId, WorkDiffId,
    };
    use thala_domain::job::{
        FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding,
        JobState, RuntimeEnvelope, Shell,
    };
    use thala_domain::judgment::{
        AskReason, Judgment, JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply,
        JudgmentRequest, QualificationKey,
    };
    use thala_domain::merge_queue::MergeQueueEvent;
    use thala_domain::merge_queue::MergeQueueView;
    use thala_domain::next_step::{
        BlockedReason, Derivation, GitOperationIntent, NextAction, NextStep, ProduceReason,
        Producer, Question,
    };
    use thala_domain::persona::Persona;
    use thala_domain::plan::AcceptanceProducer;
    use thala_domain::ports::DeterministicFallback;
    use thala_domain::projection::{admit, next_step_view};
    use thala_domain::projection::{workflow_progress, WorkflowProgress};
    use thala_domain::resource::SubscriptionAvailability;
    use thala_domain::ship_candidate::{
        ConflictHunk, ConflictInfo, DiffRegion, MergeStrategy, ResolutionDiff, ShipCandidate,
        TargetTip,
    };
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_domain::spec::VerificationKind;
    use thala_domain::workflow::{KindParams, SelectionContract, Workflow, WorkflowKind};

    use crate::git_sim::SimGit;
    use crate::judgment_stub::JudgmentStub;

    #[test]
    fn scenarios_are_well_formed_and_pass_both_path_stub() {
        let stub = JudgmentStub::unavailable();
        for facts in [
            ClaimFactsBuilder::t0(),
            ClaimFactsBuilder::scenario_a(),
            ClaimFactsBuilder::scenario_b(),
            ClaimFactsBuilder::scenario_c(),
        ] {
            assert_facts_well_formed(&facts);
            assert_both_paths(&facts, &stub);
        }
    }

    #[test]
    fn development_m2_builder_loads_its_plan_fixture() {
        let (facts, gate_records) = ClaimFactsBuilder::development_m2().build_with_gate_records();
        let plan = facts.plan.as_ref().unwrap();
        let stage = |id: &str| {
            plan.stages
                .iter()
                .find(|stage| stage.id.as_ref() == id)
                .unwrap()
        };
        assert_eq!(
            stage("conventions-gate").inputs,
            vec![thala_domain::plan::StageInput::ShipCandidate]
        );
        assert_eq!(
            stage("conventions-gate").outputs,
            vec![thala_domain::plan::StageOutput::Evidence {
                gate: thala_domain::ids::GateId::from("conventions"),
            }]
        );
        assert_eq!(
            stage("preflight-ci-gate").outputs,
            vec![thala_domain::plan::StageOutput::Evidence {
                gate: thala_domain::ids::GateId::from("preflight-ci"),
            }]
        );
        assert!(stage("review")
            .required_skill_names
            .contains("paulsha-conventions"));
        assert_eq!(
            plan.required_closing_operations,
            BTreeSet::from([
                GitOperationKind::Archive,
                GitOperationKind::DeleteBranch,
                GitOperationKind::CreateCandidateRef,
            ])
        );
        for (id, path) in [
            ("conventions", ".project-policy.yml"),
            ("conventions", "scripts/gates.sh"),
            ("preflight-ci", ".github/workflows/"),
        ] {
            let gate = gate_records
                .iter()
                .find(|record| record.gate.id.as_ref() == id)
                .unwrap();
            assert!(gate.gate.ship_required);
            assert!(gate.gate.implementation_paths.contains(path));
        }
        assert!(gate_records
            .iter()
            .find(|record| record.gate.id.as_ref() == "conventions")
            .unwrap()
            .gate
            .evidence_surfaces
            .contains(&thala_domain::candidate::Surface::IntegrationTree));
    }

    #[test]
    fn wp6_dev_03_m3_review_surfaces_exclude_base() {
        let facts = ClaimFactsBuilder::development_m3()
            .accepted_candidate("m3-review-surfaces", "T0")
            .build();
        let review_evidence = facts
            .evidence
            .iter()
            .filter(|evidence| matches!(&evidence.producer, EvidenceProducer::Reviewer { .. }))
            .collect::<Vec<_>>();
        assert!(!review_evidence.is_empty());
        assert!(review_evidence.iter().all(|evidence| {
            evidence
                .required_surfaces
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>()
                == BTreeSet::from([Surface::WorkDiff, Surface::Spec])
        }));
    }

    #[test]
    fn development_m3_same_uid_opt_in_is_explicit_and_builder_configurable() {
        let default = ClaimFactsBuilder::development_m2().build();
        assert!(!default.authorization.same_uid_opt_in);

        let opted_in = ClaimFactsBuilder::development_m2()
            .with_same_uid_opt_in(true)
            .build();
        assert!(opted_in.authorization.same_uid_opt_in);

        let development = ClaimFactsBuilder::development_m3().build();
        assert!(development.authorization.same_uid_opt_in);

        let opted_out = ClaimFactsBuilder::development_m3()
            .with_same_uid_opt_in(false)
            .build();
        assert!(!opted_out.authorization.same_uid_opt_in);
    }

    #[test]
    fn development_m2_builder_additive_fact_setters_are_applied() {
        let seed = ClaimFactsBuilder::t0();
        let gate = seed.gates[0].clone();
        let gate_source = CommitId::from("builder-gate-source");
        let gate_record = thala_domain::gate::GateRecord {
            content_digest: thala_domain::digest::Digest::of(&gate),
            gate: gate.clone(),
            source_commit: gate_source.clone(),
            created_seq: Seq(150),
        };
        let worktree = thala_domain::worktree::WorktreeRecord {
            intent: thala_domain::worktree::WorktreeIntent {
                id: thala_domain::ids::WorktreeId("builder-worktree".into()),
                job: seed.jobs[0].r#ref.clone(),
                claim: seed.claim.id.clone(),
                path: "tmp/builder-worktree".into(),
                branch: None,
                temp_ref: None,
            },
            events: vec![(Seq(151), thala_domain::worktree::WorktreeEvent::Intended)],
        };
        let candidate_ref = thala_domain::candidate::CandidateRefRecord {
            claim: seed.claim.id.clone(),
            candidate: seed.candidates[0].id.clone(),
            ref_name: "refs/thala/candidates/builder".into(),
            created_by: thala_domain::ids::OperationId::from("builder-create-ref"),
            recycled_by: None,
            retain_until_unix: None,
        };
        let evidence_id = seed.evidence[0].id.clone();
        let candidate_id = seed.candidates[0].id.clone();
        let facts = ClaimFactsBuilder::new("claim-builder-setters")
            .with_gate_record(gate_record)
            .with_worktree(worktree.clone())
            .with_candidate_ref(candidate_ref.clone())
            .with_evidence_seq(evidence_id.clone(), Seq(152))
            .with_touched_paths(
                candidate_id.clone(),
                BTreeSet::from(["src/builder.rs".to_owned()]),
            )
            .build();

        assert_eq!(facts.gate_sources[&gate.identity()], gate_source);
        assert_eq!(facts.worktrees, [worktree]);
        assert_eq!(facts.candidate_refs, [candidate_ref]);
        assert_eq!(facts.evidence_seq[&evidence_id], Seq(152));
        assert_eq!(
            facts.candidate_touched_paths[&candidate_id],
            BTreeSet::from(["src/builder.rs".to_owned()])
        );
    }

    #[test]
    fn with_gate_record_preserves_created_seq_in_fixture_writer() {
        let gate = ClaimFactsBuilder::t0().gates[0].clone();
        let record = thala_domain::gate::GateRecord {
            content_digest: thala_domain::digest::Digest::of(&gate),
            gate: gate.clone(),
            source_commit: CommitId::from("created-seq-source"),
            created_seq: Seq(175),
        };
        let (facts, records) = ClaimFactsBuilder::new("claim-gate-sequence")
            .with_gate_record(record)
            .build_with_gate_records();
        assert_eq!(
            records
                .iter()
                .find(|record| record.gate.identity() == gate.identity())
                .unwrap()
                .created_seq,
            Seq(175)
        );

        let connection = thala_store::connection::open_in_memory().unwrap();
        super::write_claim_facts_fixture_with_gate_records(&connection, &facts, &records).unwrap();
        let created_seq: i64 = connection
            .query_row(
                "SELECT created_seq FROM gates WHERE gate_id = ?1 AND revision = ?2",
                (gate.id.as_ref(), gate.revision.0),
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(created_seq, 175);
    }

    #[test]
    fn queue_positions_follow_a_b_c_order() {
        let a = ClaimFactsBuilder::scenario_a();
        let b = ClaimFactsBuilder::scenario_b();
        let c = ClaimFactsBuilder::scenario_c();

        assert_eq!(
            a.merge_queue,
            MergeQueueView {
                position: Some(0),
                is_head: true,
                ahead: vec![],
                current_tip: CommitId::from("T0"),
            }
        );
        assert!(!b.merge_queue.is_head);
        assert_eq!(b.merge_queue.ahead, vec![ClaimId::from("claim-a")]);
        assert_eq!(
            c.merge_queue.ahead,
            vec![ClaimId::from("claim-a"), ClaimId::from("claim-b")]
        );
    }

    #[test]
    fn evidence_surfaces_equal_candidate_surfaces_so_it_is_applicable() {
        let facts = ClaimFactsBuilder::t0();
        let candidate = &facts.candidates[0];
        let surfaces = candidate.surfaces(facts.spec.content_digest()).surfaces;
        assert!(!facts.evidence.is_empty());
        for evidence in &facts.evidence {
            assert_eq!(
                evidence.subject,
                EvidenceSubject::Candidate(candidate.id.clone())
            );
            assert_eq!(evidence.required_surfaces, surfaces);
            assert!(evidence.required_surfaces.contains_key(&Surface::Spec));
        }
    }

    #[test]
    fn builders_are_deterministic() {
        assert_eq!(
            ClaimFactsBuilder::scenario_b(),
            ClaimFactsBuilder::scenario_b()
        );
        assert_eq!(ClaimFactsBuilder::t0(), ClaimFactsBuilder::t0());
    }

    #[test]
    fn scenario_workflow_is_satisfy_until_done_and_validates() {
        let facts = ClaimFactsBuilder::t0();
        let workflow: &Workflow = &facts.workflow;
        assert_eq!(workflow.kind, WorkflowKind::SatisfyUntilDone);
        assert!(workflow.validate().is_ok());
        assert_eq!(facts.claim.workflow, workflow.identity());
    }

    #[test]
    fn both_path_stub_accepts_a_judgment_port_with_any_answer() {
        let key = QualificationKey {
            model_rev: "m".into(),
            criteria_rev: "c".into(),
            schema_rev: "s".into(),
            domain: "d".into(),
            dataset_rev: "x".into(),
        };
        let stub = JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!(true),
            key,
        );
        assert_both_paths(&ClaimFactsBuilder::scenario_a(), &stub);
    }

    fn continue_step(name: &str, facts: &ClaimFacts) -> thala_domain::next_step::NextStep {
        continue_step_with_judgment(name, facts, &JudgmentStub::unavailable())
    }

    fn continue_step_with_judgment(
        name: &str,
        facts: &ClaimFacts,
        judgment: &dyn thala_domain::ports::JudgmentPort,
    ) -> thala_domain::next_step::NextStep {
        let derivation = assert_both_paths(facts, judgment);
        match derivation {
            Derivation::Continue(step) => step,
            Derivation::Close(closure) => panic!("{name} unexpectedly closed: {closure:?}"),
        }
    }

    #[test]
    fn pending_git_wait_does_not_suppress_unrelated_stage_producers() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        });
        add_claim_budget(&mut facts, 10);
        let operation_id = OperationId::from("pending-pr");
        facts.git_operations.push(GitOperation {
            id: operation_id.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0 + 1),
            result: None,
        });

        let step = continue_step("pending Git plus missing criterion", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::GitOperationPending(id))
                if id == &operation_id
        )));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("unit-gate")
        )));
    }

    #[test]
    fn missing_git_snapshot_does_not_block_ship_candidate_formation() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let criterion = AcceptanceCriterionId::from("AC-4");
        facts
            .spec
            .acceptance_criteria
            .push(thala_domain::spec::AcceptanceCriterion {
                id: criterion.clone(),
                statement: "pull request snapshot is available".into(),
                verification: thala_domain::spec::VerificationKind::GitSnapshot {
                    kind: thala_domain::snapshot::SnapshotKind::PullRequest,
                },
                gherkin: Vec::new(),
            });
        facts.plan.as_mut().unwrap().acceptance_mapping.insert(
            criterion,
            thala_domain::plan::AcceptanceProducer::GitSnapshot(
                thala_domain::snapshot::SnapshotKind::PullRequest,
            ),
        );
        let spec_digest = facts.spec.content_digest();
        for evidence in &mut facts.evidence {
            if evidence.required_surfaces.contains_key(&Surface::Spec) {
                evidence
                    .required_surfaces
                    .insert(Surface::Spec, spec_digest);
            }
        }
        add_claim_budget(&mut facts, 10);

        let step = continue_step("missing pull request snapshot", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::ExternalSnapshot(
                thala_domain::snapshot::SnapshotKind::PullRequest
            ))
        )));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )), "expected ship formation despite a missing post-merge snapshot; actions={:?}, criteria={:?}, producers={:?}, queue={:?}, diagnostics={:?}", step.actions(), step.trace.criteria, step.trace.producers, step.trace.queue_event, step.diagnostics);
    }

    #[test]
    fn running_job_with_reserved_budget_waits_and_late_result_is_history_only() {
        let facts = sampled(
            crate::strategies::arb_running_job_late_result(),
            &mut TestRunner::default(),
        );
        let running = facts
            .jobs
            .iter()
            .find(|job| {
                job.stage == StageId::from("unit-gate")
                    && job.current
                    && matches!(job.state, JobState::Launched(_))
            })
            .expect("fixture includes a current launched unit-gate job");
        let running_ref = running.r#ref.clone();
        assert!(facts
            .pending_results
            .iter()
            .any(|result| result.binding.job.attempt < running_ref.attempt));

        let step = continue_step("running job with late result", &facts);
        assert!(step.trace.reconciled.running_current.contains(&running_ref));
        assert!(step
            .trace
            .reconciled
            .history_only
            .iter()
            .any(|(job, _)| { job.job == running_ref.job && job.attempt < running_ref.attempt }));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::RunningJob(job))
                if job == &running_ref
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::BudgetExhausted(BudgetScope::Claim)
                    | BlockedReason::NoEligibleAgentModel
            }
        )));
    }

    #[test]
    fn agent_model_mismatch_rejects_attempt_candidate_and_evidence() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let build = facts
            .jobs
            .iter()
            .find(|job| job.stage == StageId::from("build"))
            .unwrap()
            .clone();
        let gate_evidence = facts
            .evidence
            .iter_mut()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap();
        gate_evidence.origin = build.r#ref.clone();
        gate_evidence.accepted = false;
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: build.r#ref.clone(),
                stage_contract_digest: build.stage_contract_digest,
                input_manifest_digest: build.input.digest(),
                runtime_instance_id: "runtime-1".into(),
                resolved_agent_model: reviewer_model(),

                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"candidate": "must-not-be-accepted"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0 + 1),

            terminal_exit: None,
        });
        add_claim_budget(&mut facts, 10);

        let step = continue_step("agent model mismatch", &facts);
        assert!(step
            .trace
            .reconciled
            .history_only
            .iter()
            .any(|(job, mismatches)| {
                job == &build.r#ref
                    && mismatches.contains(&thala_domain::job::BindingMismatch::AgentModel)
            }));
        assert_eq!(step.trace.reconciled.current_source, None);
        assert_eq!(
            step.trace
                .reconciled
                .retry_counts
                .get(&build.stage)
                .copied(),
            Some(1)
        );
        assert!(step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                reason: ProduceReason::SemanticRepair { failed_attempt },
                ..
            } if stage == &build.stage && failed_attempt == &build.r#ref
        )));
        assert!(step.trace.authorized.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::AuthorizedProducer::Stage {
                stage,
                agent_model,
                ..
            } if stage == &build.stage && agent_model == &build.agent_model
        )));
        assert!(step.trace.criteria.iter().any(|evaluation| {
            evaluation.id == AcceptanceCriterionId::from("AC-1")
                && evaluation.verdict == thala_domain::next_step::CriterionVerdict::Missing
        }));
    }

    #[test]
    fn spec_stale_does_not_make_acceptance_criteria_unknown() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.spec_latest_version += 1;

        let step = continue_step("stale spec criteria", &facts);
        assert!(step.trace.criteria.iter().all(|evaluation| {
            !matches!(
                evaluation.verdict,
                thala_domain::next_step::CriterionVerdict::Unknown(_)
            )
        }));
    }

    #[test]
    fn definition_block_is_always_reported_and_ask_is_deadline_gated() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.authorization.version += 1;
        facts.blocked_deadline_passed = false;

        let before_deadline = continue_step("definition block before deadline", &facts);
        assert!(before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::DefinitionUnresolved(_)
            }
        )));
        assert!(!before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
        )));

        facts.blocked_deadline_passed = true;
        let after_deadline = continue_step("definition block after deadline", &facts);
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::DefinitionUnresolved(_)
            }
        )));
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
        )));
    }

    #[test]
    fn any_plan_definition_problem_routes_to_the_planner_stage() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.spec_latest_version = facts.claim.spec.version + 1;
        facts.authorization.version += 1;
        add_claim_budget(&mut facts, 10);
        let step = continue_step("stale spec with another definition problem", &facts);
        assert!(step
            .trace
            .definitions
            .problems
            .contains(&thala_domain::next_step::DefinitionProblem::SpecStale));
        assert!(step
            .trace
            .definitions
            .problems
            .contains(&thala_domain::next_step::DefinitionProblem::AuthorizationVersionMismatch));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job)
                if job.stage == StageId::from(StageId::PLANNING)
        )));
    }

    fn current_surfaces(
        candidate: &thala_domain::candidate::Candidate,
        facts: &ClaimFacts,
    ) -> SubjectSurfaces {
        let projected = candidate.surfaces(facts.spec.content_digest());
        SubjectSurfaces::new(projected.surfaces, facts.observed_seq)
    }

    fn stage_failure_facts(failure: FailureClass) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let stage_id = if matches!(
            failure.recovery(),
            thala_domain::job::Recovery::Retry
                | thala_domain::job::Recovery::Reassign
                | thala_domain::job::Recovery::Semantic
                | thala_domain::job::Recovery::Wait(_)
        ) || failure == FailureClass::Auth
        {
            "review"
        } else {
            "unit-gate"
        };
        if failure == FailureClass::RateLimited {
            facts
                .resources
                .subscriptions
                .push(SubscriptionAvailability {
                    subscription: "reviewer-subscription".into(),
                    agent_model: reviewer_model(),
                    weekly_remaining_pct: Some(50),
                    five_hour_exhausted: false,
                    rate_limited_retry_after_secs: Some(30),
                    credential_ok: true,
                    cli_present: true,

                    weekly_reset_unix: None,
                    five_hour_reset_unix: None,
                    observed_unix: None,
                    valid_until_unix: None,
                    weekly_observed_unix: None,
                    five_hour_observed_unix: None,
                });
        }
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from(if stage_id == "review" {
                    "AC-2"
                } else {
                    "AC-1"
                }))
        });
        add_claim_budget(&mut facts, 10);
        facts.authorization.allowed_agent_models.push(AgentModel {
            harness: "claude".into(),
            model: "sonnet".into(),
        });
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from(stage_id))
            .unwrap()
            .clone();
        let input = InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: Default::default(),
            candidate_input: Some(facts.candidates[0].id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,

            expected_build: None,
            child_inputs: Default::default(),
        };
        let job_ref = JobRef {
            job: JobId::from("unit-gate-failed"),
            attempt: 1,
        };
        let envelope = RuntimeEnvelope {
            runtime_instance_id: facts.current_runtime_instance_id.clone(),
            pid: 100,
            process_start_time: 10,
            process_group_id: 100,
            nonce: "failed-attempt".into(),
        };
        let agent_model = if stage_id == "unit-gate" {
            AgentModel::local_gate()
        } else {
            reviewer_model()
        };
        facts.jobs.push(Job {
            r#ref: job_ref.clone(),
            claim: facts.claim.id.clone(),
            stage: stage.id.clone(),
            persona: stage.persona,
            agent_model: agent_model.clone(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: input.clone(),
            reservation: ReservationId::from("failed-attempt-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(envelope.clone()),
            current: true,
        });
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: job_ref,
                stage_contract_digest: stage.contract_digest(),
                input_manifest_digest: input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: agent_model,

                actual_build: None,
            },
            outcome: JobOutcome::Failed(failure),
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0 + 1),

            terminal_exit: None,
        });
        facts
    }

    fn check_no_legal_path(name: &str, facts: &ClaimFacts) {
        let step = continue_step(name, facts);
        let actions = step.actions();
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                NextAction::Blocked {
                    reason: BlockedReason::NoLegalPath { .. }
                }
            )),
            "{name} reached the NoLegalPath fallback"
        );
        let actionable = actions.iter().any(|action| {
            matches!(
                action,
                NextAction::ReadyJob(_)
                    | NextAction::GitOperation(_)
                    | NextAction::AskMainAgent(_)
                    | NextAction::Waiting(_)
            )
        });
        let deadline_gated_block = !facts.blocked_deadline_passed
            && !actions.is_empty()
            && actions.iter().all(|action| {
                matches!(
                    action,
                    NextAction::Blocked {
                        reason: BlockedReason::SpecContradiction(_)
                            | BlockedReason::DefinitionUnresolved(_)
                            | BlockedReason::JobRecoveryBlocked(_)
                            | BlockedReason::InputManifestUnavailable
                            | BlockedReason::AdversarialReviewExhausted { .. }
                            | BlockedReason::RetryExhausted(_)
                            | BlockedReason::AuthorizationInsufficient(_)
                            | BlockedReason::NoEligibleAgentModel
                            | BlockedReason::BudgetExhausted(_)
                            | BlockedReason::MergeResultMismatch(_)
                            | BlockedReason::RequiredSkillInvalid { .. }
                            | BlockedReason::RequiredSkillMissing { .. }
                    }
                )
            });
        if deadline_gated_block {
            let mut expired = facts.clone();
            expired.blocked_deadline_passed = true;
            let after_deadline = continue_step(name, &expired);
            assert!(
                after_deadline.actions().iter().any(|action| matches!(
                    action,
                    NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
                )),
                "{name} did not ask after its blocked deadline: {:?}",
                after_deadline.actions()
            );
        }
        assert!(
            actionable || deadline_gated_block,
            "{name} has neither an actionable producer/wait nor a valid blocker before its ask deadline: {actions:?}"
        );
    }

    fn sampled<S: Strategy>(strategy: S, runner: &mut TestRunner) -> S::Value {
        strategy
            .new_tree(runner)
            .expect("strategy produces a fixture")
            .current()
    }

    fn set_target_tip_hint(facts: &mut ClaimFacts, commit: CommitId) {
        let kind = SnapshotKind::GitTargetTip;
        let existing = facts
            .snapshots
            .get(&kind)
            .expect("fixture has a target-tip snapshot");
        let observed_seq = existing.observed_seq;
        let mut target = match existing.body.clone() {
            SnapshotBody::GitTargetTip(target) => target,
            _ => panic!("target-tip snapshot has the matching body"),
        };
        target.commit = commit.clone();
        facts.snapshots.insert(
            kind,
            Snapshot::new(kind, observed_seq, SnapshotBody::GitTargetTip(target))
                .expect("target-tip snapshot matches its kind"),
        );
        facts.merge_queue.current_tip = commit;
    }

    fn add_claim_budget(facts: &mut ClaimFacts, limit: u64) {
        facts.budgets.push(
            Budget::new(
                thala_domain::ids::BudgetId::from("claim-budget"),
                BudgetScope::Claim,
                BudgetOwner::Claim(facts.claim.id.clone()),
                Units(limit),
            )
            .unwrap(),
        );
    }

    fn ship_candidate(facts: &ClaimFacts, target: &str, suffix: &str) -> ShipCandidate {
        ShipCandidate::new(
            facts.claim.id.clone(),
            facts.candidates[0].id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from(target),
            },
            MergeStrategy::MergeCommit,
            TreeId::from(format!("result-{suffix}")),
            None,
            Seq(facts.observed_seq.0 + 1),
        )
    }

    fn integration_failure(facts: &mut ClaimFacts, ship: &ShipCandidate) {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .expect("fixture has an integration gate");
        let source = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == ship.source)
            .unwrap();
        let surfaces = ship.surfaces(source, facts.spec.content_digest()).surfaces;
        facts.evidence.push(Evidence {
            id: EvidenceId::from("integration-failure"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: gate.identity(),
            },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
            required_surfaces: surfaces,
            verdict: EvidenceVerdict::Fail {
                findings: Vec::new(),
            },
            origin: JobRef {
                job: JobId::from("integration-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
    }

    fn integration_pass(facts: &mut ClaimFacts, ship: &ShipCandidate) {
        let gate = facts
            .gates
            .iter()
            .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
            .expect("fixture has an integration gate");
        let source = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == ship.source)
            .unwrap();
        facts.evidence.push(Evidence {
            id: EvidenceId::from("integration-pass"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: gate.identity(),
            },
            criteria: BTreeSet::from([AcceptanceCriterionId::from("AC-3")]),
            required_surfaces: ship.surfaces(source, facts.spec.content_digest()).surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: JobRef {
                job: JobId::from("integration-job"),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
    }

    fn completed_merge_facts(with_close_operation: bool) -> ClaimFacts {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let ship = ship_candidate(&facts, "T0", "required-closing");
        let ship_id = ship.id.clone();
        integration_pass(&mut facts, &ship);
        facts.ship_candidates.push(ship.clone());
        facts
            .plan
            .as_mut()
            .unwrap()
            .required_closing_operations
            .insert(GitOperationKind::CloseIssue);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CloseIssue);
        let merge_commit = CommitId::from("merge-result");
        set_target_tip_hint(&mut facts, merge_commit.clone());
        let source = &facts.candidates[0];
        let work_diff = match &source.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("fixture candidate is Git"),
        };
        facts.decisions.push(Decision {
            id: DecisionId::from("final-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff,
                spec_version: facts.spec.version,
                source_candidate: source.id.clone(),
                ship_candidate_id: None,
            }),
            seq: Seq(facts.observed_seq.0 + 1),
        });
        facts.git_operations.push(GitOperation {
            id: OperationId::from("merge-done"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Merge,
            expected_source: Some(CommitId::from(format!(
                "candidate-{}",
                thala_domain::digest::Digest::of(&source.identity)
            ))),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T0"),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
            ship_candidate: Some(ship_id.clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0 + 2),
            result: Some(GitOperationResult::Succeeded {
                receipt: Some(MergeReceipt {
                    commit: merge_commit,
                    tree: ship.result_tree,
                    strategy_used: MergeStrategy::MergeCommit,
                }),
                ship_candidate: Some(ship_id.clone()),
                pr_number: None,
                archive: None,
                completed_seq: Seq(facts.observed_seq.0 + 3),

                resync: None,
            }),
        });
        if with_close_operation {
            facts.git_operations.push(GitOperation {
                id: OperationId::from("close-issue"),
                claim: facts.claim.id.clone(),
                kind: GitOperationKind::CloseIssue,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: Some(ship_id.clone()),
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(facts.observed_seq.0 + 4),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: Some(ship_id),
                    pr_number: None,
                    archive: None,
                    completed_seq: Seq(facts.observed_seq.0 + 5),

                    resync: None,
                }),
            });
        }
        facts
    }

    #[test]
    fn s7_2_next_step_nonempty() {
        let mut runner = TestRunner::new(Config::with_cases(128));
        runner
            .run(&crate::strategies::arb_open_claim_facts(), |facts| {
                assert!(!continue_step("generated scenario", &facts)
                    .actions()
                    .is_empty());
                Ok(())
            })
            .expect("128 generated open claim facts must have a next step");
    }

    #[test]
    fn s7_2_no_legal_path_unreachable_in_named_scenarios() {
        let mut property_runner = TestRunner::new(Config::with_cases(128));
        property_runner
            .run(&crate::strategies::arb_open_claim_facts(), |facts| {
                check_no_legal_path("generated open claim", &facts);
                Ok(())
            })
            .expect("128 generated open claim facts must not hit NoLegalPath");

        let mut runner = TestRunner::default();
        for (name, facts) in [
            (
                "definition invalid",
                sampled(crate::strategies::arb_definition_invalid(), &mut runner),
            ),
            (
                "evidence not applicable",
                sampled(
                    crate::strategies::arb_all_evidence_not_applicable(),
                    &mut runner,
                ),
            ),
            (
                "zero budget",
                sampled(crate::strategies::arb_zero_budget(), &mut runner),
            ),
            (
                "empty authorization",
                sampled(crate::strategies::arb_empty_authorization(), &mut runner),
            ),
            (
                "adversarial review exhausted",
                sampled(crate::strategies::arb_eight_rounds_exhausted(), &mut runner),
            ),
            (
                "running job and late result",
                sampled(
                    crate::strategies::arb_running_job_late_result(),
                    &mut runner,
                ),
            ),
            ("C7-A integration failure", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let ship = ship_candidate(&facts, "T0", "c7-a");
                integration_failure(&mut facts, &ship);
                facts.ship_candidates.push(ship);
                add_claim_budget(&mut facts, 10);
                facts
            }),
            ("C7-B target moved", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let ship = ship_candidate(&facts, "T1", "c7-b");
                let ship_id = ship.id.clone();
                facts.ship_candidates.push(ship);
                set_target_tip_hint(&mut facts, CommitId::from("T2"));
                facts.git_operations.push(GitOperation {
                    id: OperationId::from("merge-cas"),
                    claim: facts.claim.id.clone(),
                    kind: GitOperationKind::Merge,
                    expected_source: Some(CommitId::from("source")),
                    expected_target: Some(TargetTip {
                        repo: facts.claim.repo.clone(),
                        branch: facts.claim.target_branch.clone(),
                        commit: CommitId::from("T1"),
                    }),
                    strategy: Some(MergeStrategy::MergeCommit),
                    expected_result: Some(ExpectedResult::ResultTree(TreeId::from("result-c7-b"))),
                    ship_candidate: Some(ship_id),
                    candidate: None,
                    child_candidate: None,
                    requested_seq: Seq(facts.observed_seq.0),
                    result: Some(GitOperationResult::Failed {
                        failure: GitOperationFailure::ExpectedTargetMismatch {
                            actual: CommitId::from("T2"),
                        },
                        completed_seq: Seq(facts.observed_seq.0 + 1),
                    }),
                });
                facts
            }),
            ("V8-R2 unknown merge outcome", {
                let mut facts = ClaimFactsBuilder::scenario_c();
                facts.merge_queue.position = Some(0);
                facts.merge_queue.is_head = true;
                facts.merge_queue.ahead.clear();
                let ship = ship_candidate(&facts, "T0", "v8-r2");
                let ship_id = ship.id.clone();
                facts.ship_candidates.push(ship);
                facts.git_operations.push(GitOperation {
                    id: OperationId::from("merge-pending"),
                    claim: facts.claim.id.clone(),
                    kind: GitOperationKind::Merge,
                    expected_source: Some(CommitId::from("source")),
                    expected_target: Some(TargetTip {
                        repo: facts.claim.repo.clone(),
                        branch: facts.claim.target_branch.clone(),
                        commit: CommitId::from("T0"),
                    }),
                    strategy: Some(MergeStrategy::MergeCommit),
                    expected_result: Some(ExpectedResult::ResultTree(TreeId::from("result-v8-r2"))),
                    ship_candidate: Some(ship_id),
                    candidate: None,
                    child_candidate: None,
                    requested_seq: Seq(facts.observed_seq.0),
                    result: None,
                });
                facts
            }),
            ("SelectCandidate", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let mut workflow: Workflow = serde_json::from_str(include_str!(
                    "../../thala-domain/tests/fixtures/workflow/generate_select.json"
                ))
                .unwrap();
                workflow.producers[1].name = "review".into();
                workflow.params = KindParams::GenerateSelect {
                    generators: 1,
                    selection: SelectionContract {
                        selector: "review".into(),
                        criteria: vec![AcceptanceCriterionId::from("AC-2")],
                    },
                };
                facts.workflow = workflow.clone();
                facts.claim.workflow = workflow.identity();
                facts.plan.as_mut().unwrap().workflow = workflow.identity();
                let selector_evidence = facts
                    .evidence
                    .iter()
                    .find(|evidence| {
                        evidence
                            .criteria
                            .contains(&AcceptanceCriterionId::from("AC-2"))
                    })
                    .unwrap();
                let mut selector_job = facts.jobs[0].clone();
                selector_job.r#ref = selector_evidence.origin.clone();
                selector_job.stage = StageId::from("review");
                facts.jobs.push(selector_job);
                facts
            }),
            ("ApproveGateChange", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let candidate = facts.candidates[0].id.clone();
                facts
                    .gates
                    .iter_mut()
                    .find(|gate| gate.id == GateId::from("unit"))
                    .unwrap()
                    .implementation_paths = BTreeSet::from(["src/gate.rs".to_owned()]);
                facts
                    .candidate_touched_paths
                    .insert(candidate, BTreeSet::from(["src/gate.rs".to_owned()]));
                facts
            }),
            ("Resync", {
                let mut facts = ClaimFactsBuilder::development_m2()
                    .accepted_candidate("s7-2-resync", "T0")
                    .build();
                facts.merge_queue.current_tip = CommitId::from("T1");
                set_target_tip_hint(&mut facts, CommitId::from("T1"));
                facts
                    .authorization
                    .allowed_git_operations
                    .insert(GitOperationKind::Resync);
                facts
            }),
            ("comparison", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let workflow: Workflow = serde_json::from_str(include_str!(
                    "../../thala-domain/tests/fixtures/workflow/compare_tournament.json"
                ))
                .expect("comparison workflow fixture");
                facts.workflow = workflow.clone();
                facts.claim.workflow = workflow.identity();
                facts.plan.as_mut().unwrap().workflow = workflow.identity();
                facts
            }),
            ("CandidateSelected", {
                let mut facts = ClaimFactsBuilder::scenario_a();
                let workflow: Workflow = serde_json::from_str(include_str!(
                    "../../thala-domain/tests/fixtures/workflow/generate_select.json"
                ))
                .expect("generate-select workflow fixture");
                facts.workflow = workflow.clone();
                facts.claim.workflow = workflow.identity();
                facts.plan.as_mut().unwrap().workflow = workflow.identity();
                let selected = facts.candidates[0].id.clone();
                let selection_evidence = facts.evidence[0].id.clone();
                facts.decisions.push(Decision {
                    id: DecisionId::from("s7-2-selected-current-spec"),
                    claim: Some(facts.claim.id.clone()),
                    kind: thala_domain::decision::DecisionKind::CandidateSelected {
                        selected: selected.clone(),
                        considered: BTreeSet::from([selected]),
                        selection_evidence: BTreeSet::from([selection_evidence]),
                        spec_version: facts.spec.version,
                    },
                    seq: Seq(101),
                });
                facts
            }),
        ] {
            check_no_legal_path(name, &facts);
        }
    }

    #[test]
    fn c7_a_integration_failure_maps_to_builder_and_requeues_claim() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let ship = ship_candidate(&facts, "T0", "c7-a-asserted");
        integration_failure(&mut facts, &ship);
        facts.ship_candidates.push(ship);
        add_claim_budget(&mut facts, 10);

        let step = continue_step("C7-A", &facts);
        assert!(matches!(
            step.trace
                .criteria
                .iter()
                .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-3"))
                .map(|criterion| &criterion.verdict),
            Some(thala_domain::next_step::CriterionVerdict::Failed { evidence, .. })
                if evidence == &EvidenceId::from("integration-failure")
        ));
        assert!(
            step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Stage {
                    stage,
                    input: thala_domain::plan::StageInput::ShipCandidate,
                    reason: ProduceReason::IntegrationRepair { evidence },
                } if stage == &StageId::from("build")
                    && evidence == &EvidenceId::from("integration-failure")
            )),
            "unexpected producers: {:?}; diagnostics: {:?}",
            step.trace.producers,
            step.diagnostics
        );
        assert_eq!(
            step.trace.queue_event,
            Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
        );
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("build")
        )));
    }

    #[test]
    fn c7_b_target_move_forms_a_ship_candidate_for_the_new_tip() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let ship = ship_candidate(&facts, "T1", "c7-b-asserted");
        let ship_id = ship.id.clone();
        facts.ship_candidates.push(ship);
        set_target_tip_hint(&mut facts, CommitId::from("T2"));
        facts.git_operations.push(GitOperation {
            id: OperationId::from("merge-cas"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Merge,
            expected_source: Some(CommitId::from("source")),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T1"),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(
                "result-c7-b-asserted",
            ))),
            ship_candidate: Some(ship_id),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0),
            result: Some(GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch {
                    actual: CommitId::from("T2"),
                },
                completed_seq: Seq(facts.observed_seq.0 + 1),
            }),
        });

        let step = continue_step("C7-B", &facts);
        assert!(
            step.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Git(GitOperationIntent::FormShipCandidate { target, .. })
                    if target.commit == CommitId::from("T2")
            )),
            "unexpected producers: {:?}; diagnostics: {:?}",
            step.trace.producers,
            step.diagnostics
        );
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { target, .. })
                if target.commit == CommitId::from("T2")
        )));
    }

    #[test]
    fn c7_b_non_head_waits_before_forming_ship_candidate() {
        let mut facts = ClaimFactsBuilder::scenario_b();
        let ship = ship_candidate(&facts, "T1", "c7-b-non-head");
        let ship_id = ship.id.clone();
        facts.ship_candidates.push(ship);
        set_target_tip_hint(&mut facts, CommitId::from("T2"));
        facts.git_operations.push(GitOperation {
            id: OperationId::from("merge-cas-non-head"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Merge,
            expected_source: Some(CommitId::from("source")),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T1"),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(
                "result-c7-b-non-head",
            ))),
            ship_candidate: Some(ship_id),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0),
            result: Some(GitOperationResult::Failed {
                failure: GitOperationFailure::ExpectedTargetMismatch {
                    actual: CommitId::from("T2"),
                },
                completed_seq: Seq(facts.observed_seq.0 + 1),
            }),
        });

        let step = continue_step("target moved while not head", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::MergeQueueTurn { .. })
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )));
    }

    #[test]
    fn v8_r2_pending_merge_waits_without_reissuing_merge() {
        let mut facts = ClaimFactsBuilder::scenario_c();
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        facts.merge_queue.ahead.clear();
        let ship = ship_candidate(&facts, "T0", "v8-r2-asserted");
        let ship_id = ship.id.clone();
        facts.ship_candidates.push(ship);
        let operation_id = OperationId::from("merge-pending");
        facts.git_operations.push(GitOperation {
            id: operation_id.clone(),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::Merge,
            expected_source: Some(CommitId::from("source")),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T0"),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(TreeId::from(
                "result-v8-r2-asserted",
            ))),
            ship_candidate: Some(ship_id),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(facts.observed_seq.0),
            result: None,
        });

        let step = continue_step("V8-R2", &facts);
        assert!(step.actions().contains(&NextAction::Waiting(
            thala_domain::next_step::WaitingCondition::GitOperationPending(operation_id)
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Merge(_))
        )));
    }

    #[test]
    fn v8_r2_missing_receipt_and_unfindable_result_stays_pending() {
        let mut facts = completed_merge_facts(false);
        set_target_tip_hint(&mut facts, CommitId::from("T0"));
        let operation = facts
            .git_operations
            .iter_mut()
            .find(|operation| operation.kind == GitOperationKind::Merge)
            .unwrap();
        let ship = operation.ship_candidate.clone();
        operation.expected_result =
            Some(ExpectedResult::MergeCommit(CommitId::from("never-found")));
        operation.result = Some(GitOperationResult::Succeeded {
            receipt: None,
            ship_candidate: ship,
            pr_number: None,
            archive: None,
            completed_seq: Seq(facts.observed_seq.0 + 3),

            resync: None,
        });
        let operation_id = operation.id.clone();

        let step = continue_step("succeeded without receipt", &facts);
        assert!(step.actions().contains(&NextAction::Waiting(
            thala_domain::next_step::WaitingCondition::GitOperationPending(operation_id)
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::Merge(_))
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoLegalPath { .. }
            }
        )));
    }

    #[test]
    fn merge_result_mismatch_asks_immediately_without_waiting_for_deadline() {
        let mut facts = completed_merge_facts(true);
        facts.blocked_deadline_passed = false;
        let merge = facts
            .git_operations
            .iter_mut()
            .find(|operation| operation.kind == GitOperationKind::Merge)
            .unwrap();
        if let Some(GitOperationResult::Succeeded {
            receipt: Some(receipt),
            ..
        }) = merge.result.as_mut()
        {
            receipt.tree = TreeId::from("different-tree");
        }

        let step = continue_step("merge result mismatch", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ResolveBlocked(
                BlockedReason::MergeResultMismatch(_)
            ))
        )));
    }

    #[test]
    fn definitive_merge_failure_requeues_then_resumes_merge_after_ship_rebuild() {
        let mut facts = completed_merge_facts(false);
        set_target_tip_hint(&mut facts, CommitId::from("T0"));
        let failed_merge = facts
            .git_operations
            .iter_mut()
            .find(|operation| operation.kind == GitOperationKind::Merge)
            .unwrap();
        let failed_merge_id = failed_merge.id.clone();
        let failed_at = Seq(facts.observed_seq.0 + 3);
        failed_merge.result = Some(GitOperationResult::Failed {
            failure: GitOperationFailure::ProviderRejected {
                code: "rejected".into(),
                message: "try again after rebuilding".into(),
            },
            completed_seq: failed_at,
        });

        let retry = continue_step("definitive merge failure", &facts);
        assert_eq!(
            retry.trace.queue_event,
            Some(MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()))
        );
        assert!(retry.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::FormShipCandidate { .. })
        )));

        let ship = facts.ship_candidates[0].clone();
        let source = &facts.candidates[0];
        let source_commit = CommitId::from(format!(
            "candidate-{}",
            thala_domain::digest::Digest::of(&source.identity)
        ));
        facts.merge_queue.position = None;
        facts.merge_queue.is_head = false;
        facts.merge_queue.ahead.clear();
        facts.git_operations.push(GitOperation {
            id: OperationId::from("rebuild-ship"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source_commit),
            expected_target: Some(TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("T0"),
            }),
            strategy: Some(MergeStrategy::MergeCommit),
            expected_result: Some(ExpectedResult::ResultTree(ship.result_tree.clone())),
            ship_candidate: Some(ship.id.clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(failed_at.0 + 1),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: Some(ship.id),
                pr_number: None,
                archive: None,
                completed_seq: Seq(failed_at.0 + 2),

                resync: None,
            }),
        });
        facts.observed_seq = Seq(failed_at.0 + 2);

        let connection = thala_store::connection::open_in_memory().unwrap();
        let persisted_facts = write_claim_facts_fixture(&connection, &facts).unwrap();
        let reenqueue = continue_step("rebuild complete", &facts);
        assert_eq!(
            reenqueue.trace.queue_event,
            Some(MergeQueueEvent::ClaimReady {
                claim: facts.claim.id.clone(),
                seq: persisted_facts.observed_seq,
            })
        );
        assert!(!reenqueue.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoLegalPath { .. }
            }
        )));

        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        let resumed = continue_step("requeued after rebuild", &facts);
        assert!(
            resumed.actions().iter().any(|action| matches!(
                action,
                NextAction::GitOperation(GitOperationIntent::Merge(_))
            )),
            "claim did not return to merge eligibility: {:?}; failed merge: {failed_merge_id}",
            resumed.actions()
        );
    }

    #[test]
    fn blocked_is_always_reported_and_main_agent_is_asked_only_after_deadline() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        facts.authorization.allowed_agent_models.clear();
        facts.blocked_deadline_passed = false;
        let before_deadline = continue_step("blocked before deadline", &facts);
        assert!(before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(!before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
        )));

        facts.blocked_deadline_passed = true;
        let after_deadline = continue_step("blocked after deadline", &facts);
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(
                BlockedReason::NoEligibleAgentModel
            ))
        )));
    }

    #[test]
    fn unavailable_subscriptions_block_and_only_ask_after_deadline() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        add_claim_budget(&mut facts, 10);
        let initial = continue_step("identify selected model", &facts);
        let model = initial
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
                _ => None,
            })
            .expect("the missing criterion schedules an eligible model");
        facts.authorization.allowed_agent_models = vec![model.clone()];
        facts.resources.subscriptions = vec![SubscriptionAvailability {
            subscription: "weekly-empty".into(),
            agent_model: model,
            weekly_remaining_pct: Some(5),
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
        }];

        facts.blocked_deadline_passed = false;
        let before_deadline = continue_step("no eligible subscription", &facts);
        assert!(before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(!before_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
        )));

        facts.blocked_deadline_passed = true;
        let after_deadline = continue_step("deadline passed", &facts);
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )));
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(
                BlockedReason::NoEligibleAgentModel
            ))
        )));
    }

    #[test]
    fn resource_race_is_rederived_from_the_latest_snapshot() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        add_claim_budget(&mut facts, 10);
        facts.resources.subscriptions = vec![SubscriptionAvailability {
            subscription: "reviewer-subscription".into(),
            agent_model: reviewer_model(),
            weekly_remaining_pct: Some(50),
            five_hour_exhausted: false,
            rate_limited_retry_after_secs: Some(30),
            credential_ok: true,
            cli_present: true,

            weekly_reset_unix: None,
            five_hour_reset_unix: None,
            observed_unix: None,
            valid_until_unix: None,
            weekly_observed_unix: None,
            five_hour_observed_unix: None,
        }];
        let waiting = continue_step("rate limit snapshot", &facts);
        assert!(waiting.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
                    retry_after_secs: Some(30),
                    ..
                }
            )
        )));

        facts.resources.subscriptions[0].rate_limited_retry_after_secs = None;
        let scheduled = continue_step("refreshed resource snapshot", &facts);
        assert!(scheduled.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.agent_model == reviewer_model()
        )));
    }

    #[test]
    fn failure_recovery_selects_retry_reassign_wait_or_blocked() {
        let retry = continue_step(
            "retry recovery",
            &stage_failure_facts(FailureClass::Timeout),
        );
        assert!(retry.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                reason: ProduceReason::Retry,
                ..
            } if stage == &StageId::from("review")
        )));
        assert!(retry.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job)
                if job.stage == StageId::from("review") && job.attempt == 2
        )));

        let reassign = continue_step(
            "reassign recovery",
            &stage_failure_facts(FailureClass::WeeklyQuotaLow),
        );
        assert!(reassign.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                reason: ProduceReason::Reassign,
                ..
            } if stage == &StageId::from("review")
        )));
        assert!(reassign.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job)
                if job.stage == StageId::from("review")
                    && job.agent_model.model == "sonnet"
        )));

        let rate_limited = continue_step(
            "rate limit recovery",
            &stage_failure_facts(FailureClass::RateLimited),
        );
        assert!(rate_limited.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter { .. }
            )
        )));

        let capacity_facts = {
            let mut facts = stage_failure_facts(FailureClass::Capacity);
            facts.resources.running_jobs_global = facts.authorization.max_concurrent_jobs_global;
            let build_stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from("build"))
                .unwrap()
                .clone();
            for index in 0..facts.authorization.max_concurrent_jobs_global {
                let mut job = facts.jobs[0].clone();
                let envelope = RuntimeEnvelope {
                    runtime_instance_id: facts.current_runtime_instance_id.clone(),
                    pid: 200 + u64::from(index),
                    process_start_time: 20 + u64::from(index),
                    process_group_id: 200 + u64::from(index),
                    nonce: format!("capacity-running-{index}"),
                };
                job.r#ref = JobRef {
                    job: JobId::from(format!("capacity-running-{index}")),
                    attempt: 1,
                };
                job.stage = build_stage.id.clone();
                job.persona = build_stage.persona;
                job.stage_contract_digest = build_stage.contract_digest();
                job.reservation = ReservationId::from(format!("capacity-reservation-{index}"));
                job.state = JobState::Launched(envelope.clone());
                job.last_runtime_envelope = Some(envelope);
                facts.jobs.push(job);
            }
            facts
        };
        let capacity = continue_step("capacity recovery", &capacity_facts);
        assert!(capacity.actions().contains(&NextAction::Waiting(
            thala_domain::next_step::WaitingCondition::AgentCapacity
        )));

        let blocked = continue_step("blocked recovery", &stage_failure_facts(FailureClass::Auth));
        assert!(blocked
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::Blocked { .. })));
        assert!(blocked.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::JobRecoveryBlocked(FailureClass::Auth)
            }
        )));
        assert!(!blocked.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::NoLegalPath { .. }
            }
        )));
    }

    #[test]
    fn rate_limit_failure_is_retried_when_current_subscription_is_available() {
        let mut facts = stage_failure_facts(FailureClass::RateLimited);
        let subscription = facts
            .resources
            .subscriptions
            .iter_mut()
            .find(|subscription| subscription.agent_model == reviewer_model())
            .expect("rate limited subscription snapshot exists");
        subscription.rate_limited_retry_after_secs = None;

        let step = continue_step("cleared rate limit", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("review")
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter { .. }
            )
        )));
    }

    #[test]
    fn newer_successful_attempt_clears_wait_class_failure() {
        let mut facts = stage_failure_facts(FailureClass::RateLimited);
        if let Some(subscription) = facts
            .resources
            .subscriptions
            .iter_mut()
            .find(|subscription| subscription.agent_model == reviewer_model())
        {
            subscription.rate_limited_retry_after_secs = None;
        }
        let previous = facts.jobs.last().unwrap().clone();
        let mut newer = previous.clone();
        newer.r#ref.attempt = 2;
        newer.r#ref.job = JobId::from("unit-gate-newer");
        newer.reservation = ReservationId::from("unit-gate-newer-reservation");
        newer.state = JobState::Terminal { collected: true };
        if let Some(runtime) = newer.last_runtime_envelope.as_mut() {
            runtime.pid += 1;
            runtime.process_start_time += 1;
            runtime.process_group_id += 1;
            runtime.nonce.push_str("-newer");
        }
        facts.jobs.push(newer.clone());
        facts.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: newer.r#ref,
                stage_contract_digest: newer.stage_contract_digest,
                input_manifest_digest: newer.input.digest(),
                runtime_instance_id: facts.current_runtime_instance_id.clone(),
                resolved_agent_model: newer.agent_model,

                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(facts.observed_seq.0 + 2),

            terminal_exit: None,
        });

        let step = continue_step("newer success", &facts);
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter { .. }
                    | thala_domain::next_step::WaitingCondition::AgentCapacity
            )
        )));
    }

    #[test]
    fn semantic_repair_keeps_the_failed_attempt_agent_model() {
        for failure in [
            FailureClass::Unknown,
            FailureClass::OutputInvalid,
            FailureClass::InputMutation,
            FailureClass::BranchMutation,
            FailureClass::ContractViolation,
        ] {
            let mut facts = stage_failure_facts(failure);
            facts.authorization.allowed_agent_models.insert(
                0,
                AgentModel {
                    harness: "other".into(),
                    model: "first-choice".into(),
                },
            );
            let previous_model = facts.jobs.last().unwrap().agent_model.clone();
            let step = continue_step("semantic model continuity", &facts);
            let authorized = step
                .trace
                .authorized
                .iter()
                .find_map(|producer| match producer {
                    thala_domain::next_step::AuthorizedProducer::Stage {
                        stage,
                        agent_model,
                        ..
                    } if stage == &StageId::from("review") => Some(agent_model),
                    _ => None,
                });
            assert_eq!(authorized, Some(&previous_model), "failure={failure:?}");
        }
    }

    #[test]
    fn rate_limited_failure_without_subscription_snapshot_has_no_placeholder() {
        let mut facts = stage_failure_facts(FailureClass::RateLimited);
        facts.resources.subscriptions.clear();
        let step = continue_step("rate-limited job without subscription mapping", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("review")
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::Waiting(
                thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
                    subscription,
                    ..
                }
            ) if subscription == "agent subscription"
        )));
        assert!(!step
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic, thala_domain::next_step::Diagnostic::ResourcePolicy(message) if message.contains("agent subscription"))));
    }

    #[test]
    fn done_waits_for_required_closing_operation_then_closes() {
        let missing_close = continue_step("required close missing", &completed_merge_facts(false));
        assert!(missing_close
            .actions()
            .contains(&NextAction::GitOperation(GitOperationIntent::CloseIssue)));

        match assert_both_paths(&completed_merge_facts(true), &DeterministicFallback) {
            Derivation::Close(thala_domain::closure::Closure::Done(record)) => {
                assert!(record
                    .closing_operations
                    .contains(&OperationId::from("close-issue")));
            }
            other => panic!("required closing operation did not permit done: {other:?}"),
        }
    }

    #[test]
    fn required_pull_request_operation_is_scheduled_and_successful_kinds_satisfy_done() {
        let mut facts = completed_merge_facts(false);
        facts.plan.as_mut().unwrap().required_closing_operations =
            BTreeSet::from([GitOperationKind::CreatePullRequest]);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreatePullRequest);

        let missing = continue_step("required PR operation missing", &facts);
        assert!(missing.actions().iter().any(|action| matches!(
            action,
            NextAction::GitOperation(GitOperationIntent::CreatePullRequest { source })
                if source == &facts.ship_candidates[0].source
        )));

        for (kind, id) in [
            (GitOperationKind::CreatePullRequest, "required-pr"),
            (GitOperationKind::DeleteBranch, "required-delete-branch"),
        ] {
            let mut completed = facts.clone();
            completed.plan.as_mut().unwrap().required_closing_operations = BTreeSet::from([kind]);
            completed.git_operations.push(GitOperation {
                id: OperationId::from(id),
                claim: completed.claim.id.clone(),
                kind,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(completed.observed_seq.0 + 10),
                result: Some(GitOperationResult::Succeeded {
                    receipt: None,
                    ship_candidate: None,
                    pr_number: Some(17),
                    archive: None,
                    completed_seq: Seq(completed.observed_seq.0 + 11),

                    resync: None,
                }),
            });
            assert!(matches!(
                assert_both_paths(&completed, &DeterministicFallback),
                Derivation::Close(thala_domain::closure::Closure::Done(_))
            ));
        }
    }

    #[test]
    fn required_candidate_reference_and_branch_operations_have_intents() {
        for (kind, expected) in [
            (
                GitOperationKind::RecycleCandidateRef,
                GitOperationIntent::RecycleCandidateRef,
            ),
            (
                GitOperationKind::DeleteBranch,
                GitOperationIntent::DeleteBranch,
            ),
        ] {
            let mut facts = completed_merge_facts(false);
            facts.plan.as_mut().unwrap().required_closing_operations = BTreeSet::from([kind]);
            facts.authorization.allowed_git_operations.insert(kind);
            let step = continue_step("required closing intent", &facts);
            assert!(step.actions().contains(&NextAction::GitOperation(expected)));
        }

        let mut facts = completed_merge_facts(false);
        facts.plan.as_mut().unwrap().required_closing_operations =
            BTreeSet::from([GitOperationKind::CreateCandidateRef]);
        facts
            .authorization
            .allowed_git_operations
            .insert(GitOperationKind::CreateCandidateRef);
        let ship = facts.ship_candidates.first().unwrap();
        let source_commit = facts
            .git_operations
            .iter()
            .find(|operation| operation.kind == GitOperationKind::Merge)
            .and_then(|operation| operation.expected_source.clone())
            .unwrap();
        let expected = GitOperationIntent::CreateCandidateRef {
            candidate: ship.source.clone(),
            source_commit,
        };
        let step = continue_step("required candidate ref closing intent", &facts);
        assert!(step.actions().contains(&NextAction::GitOperation(expected)));
    }

    #[test]
    fn conflict_resolution_within_empty_reported_diff_still_schedules_reviewer() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut ship = ship_candidate(&facts, "T0", "conflict-flow");
        ship.conflict = Some(ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 1,
                end: 4,
            }],
        });
        let ship_id = ship.id.clone();
        integration_pass(&mut facts, &ship);
        facts.ship_candidates.push(ship);
        add_claim_budget(&mut facts, 10);

        let unresolved = continue_step("conflict requires resolution", &facts);
        assert!(unresolved.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                input: thala_domain::plan::StageInput::ShipCandidate,
                ..
            } if stage == &StageId::from("build")
        )));

        let source = facts.candidates[0].id.clone();
        facts.candidates.push(Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("resolution-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("resolution-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source,
                    ship_candidate: ship_id,
                },
            },
            None,
        ));
        let resolution_id = facts.candidates.last().unwrap().id.clone();
        let review = continue_step("conflict diff is within the reported hunks", &facts);
        assert!(review.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("review")
        )));
        assert!(review.trace.authorized.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::AuthorizedProducer::Stage {
                input_manifest,
                reason: ProduceReason::ConflictResolutionReview { .. },
                ..
            } if input_manifest.candidate_input.as_ref() == Some(&resolution_id)
        )));
        assert!(review.trace.judgments.is_empty());
    }

    #[test]
    fn conflict_resolution_outside_hunks_requires_final_approval_without_judgment() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut ship = ship_candidate(&facts, "T0", "outside-hunks");
        let conflict_hunks = vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 1,
            end: 4,
        }];
        ship.conflict = Some(ConflictInfo {
            hunks: conflict_hunks.clone(),
        });
        let ship_id = ship.id.clone();
        integration_pass(&mut facts, &ship);
        facts.ship_candidates.push(ship);
        let source = facts.candidates[0].id.clone();
        facts.candidates.push(Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("outside-resolution-tree"),
                base: CommitId::from("T0"),
                work_diff: WorkDiffId::from("outside-resolution-diff"),
            },
            facts.spec.version,
            Lineage {
                parent: Some(source.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: source,
                    ship_candidate: ship_id.clone(),
                },
            },
            None,
        ));
        facts.judgments.push(Judgment {
            id: thala_domain::ids::JudgmentId::from("outside-scope"),
            request: JudgmentRequest {
                point: JudgmentPoint::ConflictResolutionScope,
                claim: Some(facts.claim.id.clone()),
                input: JudgmentInput::ConflictScope {
                    ship_candidate: ship_id.clone(),
                    resolution: ResolutionDiff {
                        regions: vec![DiffRegion {
                            file: "src/lib.rs".into(),
                            start: 7,
                            end: 9,
                        }],
                    },
                    hunks: conflict_hunks,
                },
            },
            reply: JudgmentReply::Unavailable,
            outcome: JudgmentOutcome::AskMainAgent(AskReason::NoDeterministicRule),
            seq: Seq(facts.observed_seq.0 + 1),
        });

        let step = continue_step("outside-hunk resolution", &facts);
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval {
                ship_candidate_id: id,
                ..
            }) if id == &ship_id
        )));
        assert!(step.trace.judgments.is_empty());
        assert!(step.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            thala_domain::next_step::Diagnostic::ResourcePolicy(message)
                if message.contains("outside the original hunks")
        )));
    }

    #[test]
    fn conflict_resolution_reviewer_pass_records_judgment_and_derived_approval() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut ship = ship_candidate(&facts, "T0", "within-hunks");
        let conflict_hunks = vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 1,
            end: 4,
        }];
        ship.conflict = Some(ConflictInfo {
            hunks: conflict_hunks.clone(),
        });
        let ship_id = ship.id.clone();
        integration_pass(&mut facts, &ship);
        facts.ship_candidates.push(ship);
        let parent = facts.candidates[0].clone();
        let work_diff = match &parent.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("fixture candidate is Git"),
        };
        facts.decisions.push(Decision {
            id: DecisionId::from("conflict-final-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff: work_diff.clone(),
                spec_version: facts.spec.version,
                source_candidate: parent.id.clone(),
                ship_candidate_id: None,
            }),
            seq: Seq(facts.observed_seq.0 + 2),
        });
        let resolution = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("within-resolution-tree"),
                base: CommitId::from("T0"),
                work_diff,
            },
            facts.spec.version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: parent.id.clone(),
                    ship_candidate: ship_id.clone(),
                },
            },
            None,
        );
        let resolution_surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
        let resolution_id = resolution.id.clone();
        facts.candidates.push(resolution);
        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap()
            .clone();
        let review_job = JobRef {
            job: JobId::from("job-resolution-review"),
            attempt: 1,
        };
        facts.jobs.push(Job {
            r#ref: review_job.clone(),
            claim: facts.claim.id.clone(),
            stage: review_stage.id.clone(),
            persona: Persona::Reviewer,
            agent_model: reviewer_model(),
            shell: Shell::Bash,
            stage_contract_digest: review_stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: Some(resolution_id.clone()),
                ship_candidate_input: None,
                memory_bundle: None,

                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("resolution-review-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: false,
        });
        facts.evidence.push(Evidence {
            id: EvidenceId::from("resolution-review-pass"),
            claim: facts.claim.id.clone(),
            subject: thala_domain::evidence::EvidenceSubject::Candidate(resolution_id.clone()),
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: resolution_surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: review_job,
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
        let qualification = QualificationKey {
            model_rev: "m1".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "conflict-scope".into(),
            dataset_rev: "d1".into(),
        };
        facts.authorization.auto_adopt_judgment.insert(
            JudgmentPoint::ConflictResolutionScope,
            qualification.clone(),
        );
        facts.judgments.push(Judgment {
            id: thala_domain::ids::JudgmentId::from("diff-source"),
            request: JudgmentRequest {
                point: JudgmentPoint::ConflictResolutionScope,
                claim: Some(facts.claim.id.clone()),
                input: JudgmentInput::ConflictScope {
                    ship_candidate: ship_id,
                    resolution: ResolutionDiff {
                        regions: vec![DiffRegion {
                            file: "src/lib.rs".into(),
                            start: 2,
                            end: 3,
                        }],
                    },
                    hunks: conflict_hunks,
                },
            },
            reply: JudgmentReply::Unavailable,
            outcome: JudgmentOutcome::AskMainAgent(AskReason::NoDeterministicRule),
            seq: Seq(facts.observed_seq.0 + 3),
        });
        add_claim_budget(&mut facts, 10);
        let stub = JudgmentStub::answer(
            JudgmentPoint::ConflictResolutionScope,
            serde_json::json!({"scope_unchanged": true}),
            qualification,
        );

        let step = continue_step_with_judgment("within-hunk resolution", &facts, &stub);
        assert!(matches!(
            step.trace.derived_approval,
            Some(DecisionKind::DerivedApproval { ref new_source, .. }) if new_source == &resolution_id
        ));
        assert_eq!(step.trace.judgments.len(), 1);
        assert_eq!(
            step.trace.judgments[0].request.input,
            facts.judgments[0].request.input
        );
        assert!(step.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Git(GitOperationIntent::FormShipCandidate { source, .. })
                if source == &resolution_id
        )));
        assert_eq!(step.trace.reconciled.adversarial_rounds, 0);

        let fallback = continue_step("scope judgment unavailable", &facts);
        assert!(fallback.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ConflictScopeNeedsApproval { .. })
        )));
        assert_eq!(fallback.trace.judgments.len(), 1);
        assert!(fallback.trace.derived_approval.is_none());

        let review = facts
            .evidence
            .iter_mut()
            .find(|evidence| evidence.id == EvidenceId::from("resolution-review-pass"))
            .unwrap();
        review.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        let failed_review =
            continue_step_with_judgment("conflict resolution review failure", &facts, &stub);
        assert_eq!(failed_review.trace.reconciled.adversarial_rounds, 1);
        assert!(failed_review
            .trace
            .producers
            .iter()
            .any(|producer| matches!(
                producer,
                Producer::Stage {
                    stage,
                    input: thala_domain::plan::StageInput::ShipCandidate,
                    ..
                } if stage == &StageId::from("build")
            )));
        assert!(failed_review
            .trace
            .judgments
            .iter()
            .all(|judgment| judgment.request.point != JudgmentPoint::ConflictResolutionScope));
    }

    #[test]
    fn placeholder_gate_sources_are_normalized_only_when_sim_git_does_not_know_them() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut git = SimGit::new();
        let _base = git.create_branch(&facts.claim.repo, &facts.claim.target_branch, "target");
        let tip = git.advance(&facts.claim.repo, &facts.claim.target_branch, "advanced");
        let identities = facts.gate_sources.keys().cloned().collect::<Vec<_>>();
        assert!(identities.len() >= 2, "scenario has at least two gates");
        // SimGit 認識但不在 target 歷史的 commit（C4 反例的形狀）：不得被改。
        let foreign = git.commit(&[], thala_domain::ids::TreeId::from("foreign-tree"));
        facts.gate_sources.insert(identities[0], foreign.clone());
        // builder 佔位 "T0"：SimGit 不認識，正規化為當前 tip。
        facts
            .gate_sources
            .insert(identities[1], thala_domain::ids::CommitId::from("T0"));
        let normalized = super::normalize_placeholder_gate_sources(&facts, Some(&git));
        assert_eq!(normalized.gate_sources[&identities[0]], foreign);
        assert_eq!(normalized.gate_sources[&identities[1]], tip);
        assert_eq!(
            super::normalize_placeholder_gate_sources(&facts, None),
            facts
        );
    }

    #[test]
    fn conflict_resolution_uses_sim_git_and_runs_reviewer_then_jev_without_preloaded_judgment() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut git = SimGit::new();
        let base = git.create_branch(&facts.claim.repo, &facts.claim.target_branch, "target");
        set_target_tip_hint(&mut facts, base.clone());
        // §13.8 wp5-dev-05：直接用 SimGit 推導時，gate 來源必須是 SimGit 歷史上的 commit。
        for source in facts.gate_sources.values_mut() {
            *source = base.clone();
        }
        let mut ship = ship_candidate(&facts, "T0", "sim-git-conflict");
        ship.expected_target.commit = base.clone();
        ship.conflict = Some(ConflictInfo {
            hunks: vec![ConflictHunk {
                file: "src/lib.rs".into(),
                start: 1,
                end: 4,
            }],
        });
        let ship_id = ship.id.clone();
        integration_pass(&mut facts, &ship);
        facts.ship_candidates.push(ship.clone());

        let parent = facts.candidates[0].clone();
        let work_diff = match &parent.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("scenario candidate is Git"),
        };
        facts.decisions.push(Decision {
            id: DecisionId::from("conflict-flow-final-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff,
                spec_version: facts.spec.version,
                source_candidate: parent.id.clone(),
                ship_candidate_id: None,
            }),
            seq: Seq(facts.observed_seq.0 + 1),
        });

        let resolution_tree = TreeId::from("sim-resolution-tree");
        let resolution_commit = git.commit(std::slice::from_ref(&base), resolution_tree.clone());
        let resolution_work_diff = git.patch_id(&resolution_commit).unwrap();
        let resolution = Candidate::new(
            facts.claim.id.clone(),
            CandidateIdentity::Git {
                tree: resolution_tree.clone(),
                base,
                work_diff: resolution_work_diff,
            },
            facts.spec.version,
            Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: parent.id.clone(),
                    ship_candidate: ship_id,
                },
            },
            None,
        );
        let resolution_id = resolution.id.clone();
        let resolution_surfaces = resolution.surfaces(facts.spec.content_digest()).surfaces;
        facts.candidates.push(resolution);
        git.set_resolution_diff(
            &ship.result_tree,
            &resolution_tree,
            ResolutionDiff {
                regions: vec![DiffRegion {
                    file: "src/lib.rs".into(),
                    start: 2,
                    end: 3,
                }],
            },
        );
        add_claim_budget(&mut facts, 10);

        let first =
            thala_domain::next_step::derive_next_step(&facts, &git, &JudgmentStub::unavailable());
        let Derivation::Continue(first) = first else {
            panic!("conflict resolution unexpectedly closed")
        };
        assert!(first.trace.producers.iter().any(|producer| matches!(
            producer,
            Producer::Stage {
                stage,
                reason: ProduceReason::ConflictResolutionReview { resolution: candidate },
                ..
            } if stage == &StageId::from("review") && candidate == &resolution_id
        )));
        assert!(first.trace.authorized.iter().any(|producer| matches!(
            producer,
            thala_domain::next_step::AuthorizedProducer::Stage {
                input_manifest,
                reason: ProduceReason::ConflictResolutionReview { .. },
                ..
            } if input_manifest.candidate_input.as_ref() == Some(&resolution_id)
        )));
        assert!(
            facts.judgments.is_empty(),
            "input facts must not contain a preloaded JEV judgment"
        );

        let review_stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("review"))
            .unwrap()
            .clone();
        let review_job = JobRef {
            job: JobId::from("sim-resolution-review"),
            attempt: 1,
        };
        facts.jobs.push(Job {
            r#ref: review_job.clone(),
            claim: facts.claim.id.clone(),
            stage: review_stage.id.clone(),
            persona: Persona::Reviewer,
            agent_model: reviewer_model(),
            shell: Shell::Bash,
            stage_contract_digest: review_stage.contract_digest(),
            input: InputManifest {
                skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: Some(resolution_id.clone()),
                ship_candidate_input: None,
                memory_bundle: None,

                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId::from("sim-resolution-review-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: None,
            current: false,
        });
        facts.evidence.push(Evidence {
            id: EvidenceId::from("sim-resolution-review-pass"),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(resolution_id.clone()),
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: resolution_surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: review_job,
            provenance: Provenance {
                agent_model: reviewer_model(),
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        });
        let qualification = QualificationKey {
            model_rev: "m1".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "conflict-scope".into(),
            dataset_rev: "d1".into(),
        };
        facts.authorization.auto_adopt_judgment.insert(
            JudgmentPoint::ConflictResolutionScope,
            qualification.clone(),
        );
        let second = thala_domain::next_step::derive_next_step(
            &facts,
            &git,
            &JudgmentStub::answer(
                JudgmentPoint::ConflictResolutionScope,
                serde_json::json!({"scope_unchanged": true}),
                qualification,
            ),
        );
        let Derivation::Continue(second) = second else {
            panic!("conflict resolution unexpectedly closed after review")
        };
        assert!(matches!(
            second.trace.derived_approval,
            Some(DecisionKind::DerivedApproval { ref new_source, .. }) if new_source == &resolution_id
        ));
        assert_eq!(second.trace.judgments.len(), 1);
        assert!(matches!(
            second.trace.judgments[0].request.input,
            JudgmentInput::ConflictScope { .. }
        ));
        assert!(
            second.trace.producers.iter().any(|producer| matches!(
                producer,
                Producer::Git(GitOperationIntent::FormShipCandidate { source, .. })
                    if source == &resolution_id
            )),
            "producers={:?}; diagnostics={:?}",
            second.trace.producers,
            second.diagnostics
        );
        assert!(
            facts.judgments.is_empty(),
            "derive must not mutate or rely on preloaded judgments"
        );
    }

    #[test]
    fn workflow_progress_projects_specified_shape() {
        let facts = ClaimFactsBuilder::scenario_a();
        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Criteria {
                satisfied: 2,
                total: 3,
            }
        );
    }

    #[test]
    fn workflow_progress_uses_the_latest_criterion_verdict() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut failed = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap()
            .clone();
        failed.id = EvidenceId::from("ac1-fail");
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence.push(failed);
        // §13.8 wp5-dev-10：M2 以 store 發號的 evidence_seq 決定「最新」（§6.3-1），後推入的 Fail 才是最新；
        // facts 路也明示同一份 seq，讓投影與推導一致。
        facts.evidence_seq = facts
            .evidence
            .iter()
            .enumerate()
            .map(|(index, evidence)| (evidence.id.clone(), Seq(index as u64 + 1)))
            .collect();

        let step = continue_step("criterion fail is latest", &facts);
        assert!(matches!(
            step.trace
                .criteria
                .iter()
                .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
                .map(|criterion| &criterion.verdict),
            Some(thala_domain::next_step::CriterionVerdict::Failed { evidence, .. })
                if evidence == &EvidenceId::from("ac1-fail")
        ));
        assert_eq!(
            workflow_progress(&facts.workflow, &facts),
            WorkflowProgress::Criteria {
                satisfied: 1,
                total: 3,
            }
        );
    }

    #[test]
    fn workflow_progress_covers_all_six_kinds_and_does_not_infer_selection_or_comparisons() {
        let fixtures = [
            (
                include_str!("../../thala-domain/tests/fixtures/workflow/classify_children.json"),
                WorkflowKind::ClassifyChildren,
            ),
            (
                include_str!(
                    "../../thala-domain/tests/fixtures/workflow/multi_producer_integrate.json"
                ),
                WorkflowKind::MultiProducerIntegrate,
            ),
            (
                include_str!("../../thala-domain/tests/fixtures/workflow/cross_validation.json"),
                WorkflowKind::CrossValidation,
            ),
            (
                include_str!("../../thala-domain/tests/fixtures/workflow/generate_select.json"),
                WorkflowKind::GenerateSelect,
            ),
            (
                include_str!("../../thala-domain/tests/fixtures/workflow/compare_tournament.json"),
                WorkflowKind::CompareTournament,
            ),
            (
                include_str!("../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"),
                WorkflowKind::SatisfyUntilDone,
            ),
        ];
        for (fixture, expected_kind) in fixtures {
            let mut workflow: Workflow = serde_json::from_str(fixture).unwrap();
            assert_eq!(workflow.kind, expected_kind);
            let mut facts = ClaimFactsBuilder::scenario_a();
            if expected_kind == WorkflowKind::MultiProducerIntegrate {
                workflow.producers[0].name = "build".into();
            }
            facts.workflow = workflow.clone();
            if let Some(plan) = facts.plan.as_mut() {
                plan.workflow = workflow.identity();
            }
            facts.claim.workflow = workflow.identity();
            if expected_kind == WorkflowKind::CompareTournament {
                let other = ClaimFactsBuilder::new(facts.claim.id.as_ref())
                    .accepted_candidate("comparison-tree", "T0")
                    .build();
                facts.candidates.extend(other.candidates);
            }
            let progress = workflow_progress(&workflow, &facts);
            match expected_kind {
                WorkflowKind::ClassifyChildren => assert!(matches!(
                    progress,
                    WorkflowProgress::Children { done: 0, total: 2 }
                )),
                WorkflowKind::MultiProducerIntegrate => assert!(matches!(
                    progress,
                    WorkflowProgress::Producers { done: 1, total: 3 }
                )),
                WorkflowKind::CrossValidation => assert!(matches!(
                    progress,
                    WorkflowProgress::Reviews { required: 2, .. }
                )),
                WorkflowKind::GenerateSelect => assert!(matches!(
                    progress,
                    WorkflowProgress::Candidates {
                        count: 1,
                        selected: None
                    }
                )),
                WorkflowKind::SatisfyUntilDone => {
                    assert!(matches!(progress, WorkflowProgress::Criteria { .. }))
                }
                WorkflowKind::CompareTournament => assert!(matches!(
                    progress,
                    WorkflowProgress::Comparisons {
                        done: 0,
                        required: 1
                    }
                )),
            }
        }
    }

    #[test]
    fn rejected_evidence_does_not_create_non_applicable_diagnostic() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let mut rejected = facts.evidence[0].clone();
        rejected.id = EvidenceId::from("rejected-evidence");
        rejected.accepted = false;
        facts.evidence.push(rejected);

        let step = continue_step("rejected evidence is ignored", &facts);
        assert!(!step.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            thala_domain::next_step::Diagnostic::NonApplicableEvidence { evidence, .. }
                if evidence == &EvidenceId::from("rejected-evidence")
        )));
    }

    #[test]
    fn evidence_order_uses_source_sequence_before_identifier() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let template = facts
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&AcceptanceCriterionId::from("AC-1"))
            })
            .unwrap()
            .clone();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        });
        let base_job = facts.jobs[0].clone();
        for (id, seq) in [("z-older", 110), ("a-newer", 120)] {
            let mut job = base_job.clone();
            job.r#ref = JobRef {
                job: JobId::from(format!("evidence-{id}")),
                attempt: 1,
            };
            job.current = false;
            job.persona = Persona::Reviewer;
            job.agent_model = reviewer_model();
            if let EvidenceSubject::Candidate(candidate_id) = &template.subject {
                let candidate = facts
                    .candidates
                    .iter()
                    .find(|candidate| &candidate.id == candidate_id)
                    .expect("template evidence candidate exists");
                job.input.candidate_input = Some(candidate_id.clone());
                job.input.expected_build = Some(thala_domain::ids::BuildId::of_candidate(
                    &candidate.identity,
                ));
            }
            let envelope = RuntimeEnvelope {
                runtime_instance_id: facts.current_runtime_instance_id.clone(),
                pid: seq,
                process_start_time: seq,
                process_group_id: seq,
                nonce: id.into(),
            };
            job.state = JobState::Terminal { collected: true };
            job.last_runtime_envelope = Some(envelope.clone());
            let origin = job.r#ref.clone();
            facts.jobs.push(job.clone());
            facts.pending_results.push(JobResult {
                binding: JobResultBinding {
                    job: origin.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: envelope.runtime_instance_id,
                    resolved_agent_model: job.agent_model.clone(),

                    actual_build: job.input.expected_build,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::json!({}),
                },
                used_skills: Vec::new(),
                result_seq: Seq(seq),

                terminal_exit: Some(0),
            });
            let mut evidence = template.clone();
            evidence.id = EvidenceId::from(id);
            evidence.origin = origin;
            facts.evidence.push(evidence);
        }

        let step = continue_step("evidence sequence order", &facts);
        assert!(matches!(
            step.trace
                .criteria
                .iter()
                .find(|evaluation| evaluation.id == AcceptanceCriterionId::from("AC-1"))
                .map(|evaluation| &evaluation.verdict),
            Some(thala_domain::next_step::CriterionVerdict::Satisfied { evidence })
                if evidence == &EvidenceId::from("a-newer")
        ));
    }

    #[test]
    fn newer_authorization_version_without_content_is_reported_in_diagnostics() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.authorization_latest_version = facts.claim.authorization_version + 1;

        let step = continue_step("authorization snapshot is stale", &facts);
        assert!(step.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            thala_domain::next_step::Diagnostic::ResourcePolicy(message)
                if message.contains("latest authorization version")
                    && message.contains("content is missing")
        )));
    }

    #[test]
    fn newer_authorization_is_applied_before_a_stage_launch() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        add_claim_budget(&mut facts, 10);
        let before = continue_step("before authorization tighten", &facts);
        let removed_model = before
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
                _ => None,
            })
            .expect("baseline authorization permits a stage");

        let mut latest = facts.authorization.clone();
        latest.version += 1;
        latest
            .allowed_agent_models
            .retain(|model| model != &removed_model);
        facts.authorization_latest_version = latest.version;
        facts.latest_authorization = Some(latest);

        let after = continue_step("after authorization tighten", &facts);
        assert!(!after.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.agent_model == removed_model
        )));
    }

    #[test]
    fn adopted_agent_selection_with_invalid_value_records_fallback() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-2"))
        });
        add_claim_budget(&mut facts, 10);
        facts.authorization.independence = IndependenceRequirement::None;
        let qualification = QualificationKey {
            model_rev: "m1".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "agent-selection".into(),
            dataset_rev: "d1".into(),
        };
        facts
            .authorization
            .auto_adopt_judgment
            .insert(JudgmentPoint::AgentModelSelection, qualification.clone());
        let stub = JudgmentStub::answer(
            JudgmentPoint::AgentModelSelection,
            serde_json::json!({"unexpected": "shape"}),
            qualification,
        );
        let step = continue_step_with_judgment("invalid adopted model", &facts, &stub);
        assert!(step.trace.judgments.iter().any(|judgment| {
            judgment.request.point == JudgmentPoint::AgentModelSelection
                && judgment.outcome == JudgmentOutcome::Fallback
        }));
        assert!(step.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            thala_domain::next_step::Diagnostic::ResourcePolicy(message)
                if message.contains("judgment value was invalid")
        )));
    }

    #[test]
    fn child_authorization_decision_prevents_a_duplicate_approval_question() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        let name = thala_domain::ids::ChildName::from("child-a");
        if let Some(criterion) = facts
            .spec
            .acceptance_criteria
            .iter_mut()
            .find(|criterion| criterion.id == AcceptanceCriterionId::from("AC-1"))
        {
            criterion.verification = VerificationKind::Review {
                independence: IndependenceRequirement::DifferentAgentModel,
            };
        }
        facts.plan.as_mut().unwrap().acceptance_mapping.insert(
            AcceptanceCriterionId::from("AC-1"),
            AcceptanceProducer::ChildClaim(name.clone()),
        );
        let workflow: Workflow = serde_json::from_str(include_str!(
            "../../thala-domain/tests/fixtures/workflow/classify_children.json"
        ))
        .unwrap();
        facts.workflow = workflow.clone();
        facts.plan.as_mut().unwrap().workflow = workflow.identity();
        facts.claim.workflow = workflow.identity();
        facts.decisions.push(Decision {
            id: DecisionId::from("child-authorized"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::ChildClaimAuthorized {
                child: ClaimId::from(name.as_ref()),
                name: name.clone(),
            },
            seq: Seq(facts.observed_seq.0 + 1),
        });
        let step = continue_step("authorized child", &facts);
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(Question::ApproveChildClaim(child)) if child == &name
        )));
    }

    #[test]
    fn authorization_definition_mismatch_blocks_and_deadline_gates_the_question() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.authorization.version += 1;
        facts.blocked_deadline_passed = false;

        let step = continue_step("authorization definition mismatch", &facts);
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::ReadyJob(job) if job.stage == StageId::from("planning")
        )));
        assert!(step.actions().iter().any(|action| matches!(
            action,
            NextAction::Blocked {
                reason: BlockedReason::DefinitionUnresolved(problems)
            } if problems.contains(&thala_domain::next_step::DefinitionProblem::AuthorizationVersionMismatch)
        )));
        assert!(!step.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(_))
        )));
        facts.blocked_deadline_passed = true;
        let after_deadline =
            continue_step("authorization definition mismatch after deadline", &facts);
        assert!(after_deadline.actions().iter().any(|action| matches!(
            action,
            NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(
                BlockedReason::DefinitionUnresolved(problems)
            )) if problems.contains(&thala_domain::next_step::DefinitionProblem::AuthorizationVersionMismatch)
        )));
    }

    #[test]
    fn projection_labels_keep_unified_job_spec_and_budget_terms() {
        let mut facts = ClaimFactsBuilder::scenario_a();
        facts.evidence.retain(|evidence| {
            !evidence
                .criteria
                .contains(&AcceptanceCriterionId::from("AC-1"))
        });
        add_claim_budget(&mut facts, 10);
        let base = continue_step("label fixture", &facts);
        let job = base
            .actions()
            .iter()
            .find_map(|action| match action {
                NextAction::ReadyJob(job) => Some(job.clone()),
                _ => None,
            })
            .expect("scenario has a ready job");
        let step = NextStep::new(
            NextAction::ReadyJob(job),
            vec![
                NextAction::Blocked {
                    reason: BlockedReason::BudgetExhausted(BudgetScope::Claim),
                },
                NextAction::AskMainAgent(Question::ApproveSpecChange {
                    evidence: EvidenceId::from("spec-evidence"),
                }),
                NextAction::GitOperation(GitOperationIntent::Archive),
            ],
            Vec::new(),
            base.trace.clone(),
        );
        let labels = next_step_view(&step).actions.join(" ");
        assert!(labels.contains("job"), "{labels}");
        assert!(labels.contains("spec"), "{labels}");
        assert!(labels.contains("budget"), "{labels}");
        assert!(labels.contains("封存 claim"), "{labels}");
        assert!(!labels.contains("工作"), "{labels}");
        assert!(!labels.contains("規格"), "{labels}");
        assert!(!labels.contains("預算"), "{labels}");
    }

    #[test]
    fn rendered_blocked_labels_do_not_leak_rust_type_or_variant_names() {
        let facts = ClaimFactsBuilder::scenario_a();
        let base = continue_step("blocked labels", &facts);
        let step = NextStep::new(
            NextAction::Blocked {
                reason: BlockedReason::DefinitionUnresolved(vec![
                    thala_domain::next_step::DefinitionProblem::PlanMissing,
                ]),
            },
            vec![
                BlockedReason::SpecContradiction("SpecContradiction".into()),
                BlockedReason::DefinitionUnresolved(Vec::new()),
                BlockedReason::JobRecoveryBlocked(FailureClass::Auth),
                BlockedReason::InputManifestUnavailable,
                BlockedReason::AdversarialReviewExhausted { rounds: 8 },
                BlockedReason::RetryExhausted(StageId::from("build")),
                BlockedReason::AuthorizationInsufficient(GitOperationKind::Merge),
                BlockedReason::NoEligibleAgentModel,
                BlockedReason::BudgetExhausted(BudgetScope::Claim),
                BlockedReason::MergeResultMismatch(
                    thala_domain::git_operation::MergeReconciliation::Pending,
                ),
                BlockedReason::RequiredSkillInvalid {
                    name: "unit-check".into(),
                },
                BlockedReason::RequiredSkillMissing {
                    name: "unit-check".into(),
                },
                BlockedReason::NoLegalPath {
                    diagnostics: Vec::new(),
                },
            ]
            .into_iter()
            .map(|reason| NextAction::Blocked { reason })
            .collect(),
            Vec::new(),
            base.trace.clone(),
        );
        let rendered = next_step_view(&step).actions.join(" ");
        for forbidden in [
            "BlockedReason",
            "SpecContradiction",
            "DefinitionUnresolved",
            "JobRecoveryBlocked",
            "InputManifestUnavailable",
            "AdversarialReviewExhausted",
            "RetryExhausted",
            "AuthorizationInsufficient",
            "NoEligibleAgentModel",
            "BudgetExhausted",
            "MergeResultMismatch",
            "RequiredSkillInvalid",
            "RequiredSkillMissing",
            "NoLegalPath",
        ] {
            assert!(
                !rendered.contains(forbidden),
                "{forbidden} leaked in {rendered}"
            );
        }
    }

    #[test]
    fn s4_3_deterministic() {
        let mut facts = ClaimFactsBuilder::new("determinism")
            .accepted_candidate("tree-a", "T0")
            .accepted_candidate("tree-b", "T0")
            .build();
        for (index, job) in facts.jobs.iter().enumerate() {
            facts.pending_results.push(JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: format!("history-only-{index}"),
                    resolved_agent_model: job.agent_model.clone(),

                    actual_build: None,
                },
                outcome: JobOutcome::Failed(FailureClass::Timeout),
                used_skills: Vec::new(),
                result_seq: Seq(facts.observed_seq.0 + index as u64 + 1),

                terminal_exit: None,
            });
        }
        for (id, kind, seq) in [
            ("pending-pr", GitOperationKind::CreatePullRequest, 1),
            ("pending-delete", GitOperationKind::DeleteBranch, 2),
        ] {
            facts.git_operations.push(GitOperation {
                id: OperationId::from(id),
                claim: facts.claim.id.clone(),
                kind,
                expected_source: None,
                expected_target: None,
                strategy: None,
                expected_result: None,
                ship_candidate: None,
                candidate: None,
                child_candidate: None,
                requested_seq: Seq(facts.observed_seq.0 + seq),
                result: None,
            });
        }
        for (index, child) in ["child-order-a", "child-order-b"].into_iter().enumerate() {
            facts.children.push(thala_domain::facts::ChildClaimFact {
                id: ClaimId::from(child),
                name: thala_domain::ids::ChildName::from(child),
                closure: None,
                terminal_candidate: None,
            });
            facts.decisions.push(Decision {
                id: DecisionId::from(format!("blocked-resolved-{index}")),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::BlockedResolved {
                    reason_resolved: format!("fixture-{index}"),
                },
                seq: Seq(facts.observed_seq.0 + 20 + index as u64),
            });
            let budget_id = thala_domain::ids::BudgetId::from(format!("api-budget-{index}"));
            facts.budgets.push(
                Budget::new(
                    budget_id.clone(),
                    BudgetScope::Api,
                    BudgetOwner::Api {
                        provider: format!("provider-{index}"),
                    },
                    Units(10),
                )
                .unwrap(),
            );
            facts.ledger.push(thala_domain::budget::LedgerEntry {
                id: thala_domain::ids::LedgerEntryId::from(format!("api-ledger-{index}")),
                budget: budget_id,
                reservation: ReservationId::from(format!("api-reservation-{index}")),
                kind: thala_domain::budget::LedgerKind::Reserve,
                amount: Units(0),
                job: None,
                settlement_key: None,
                seq: Seq(facts.observed_seq.0 + 30 + index as u64),
            });
            facts.judgments.push(Judgment {
                id: thala_domain::ids::JudgmentId::from(format!("unrelated-judgment-{index}")),
                request: JudgmentRequest {
                    point: JudgmentPoint::AgentModelSelection,
                    claim: Some(facts.claim.id.clone()),
                    input: JudgmentInput::Opaque(serde_json::json!({"fixture": index})),
                },
                reply: JudgmentReply::Unavailable,
                outcome: JudgmentOutcome::Fallback,
                seq: Seq(facts.observed_seq.0 + 40 + index as u64),
            });
        }

        let mut newer_gate = facts.gates[0].clone();
        newer_gate.revision = thala_domain::ids::GateRevision(newer_gate.revision.0 + 1);
        newer_gate.how_to_execute.push_str(" --revision-2");
        facts
            .gate_sources
            .insert(newer_gate.identity(), facts.merge_queue.current_tip.clone());
        facts.gates.push(newer_gate);
        assert!(facts.candidates.len() >= 2);
        assert!(facts.jobs.len() >= 2);
        assert!(facts.pending_results.len() >= 2);
        assert!(facts.git_operations.len() >= 2);
        assert!(facts.decisions.len() >= 2);
        assert!(facts.judgments.len() >= 2);
        assert!(facts.children.len() >= 2);
        assert!(facts.gates.len() >= 2);
        assert!(facts.budgets.len() >= 2);
        assert!(facts.ledger.len() >= 2);
        let first = continue_step("first derivation", &facts);
        assert_eq!(first, continue_step("repeat derivation", &facts));

        let mut shuffled = facts.clone();
        shuffled.evidence.reverse();
        shuffled.candidates.reverse();
        shuffled.jobs.reverse();
        shuffled.pending_results.reverse();
        shuffled.git_operations.reverse();
        shuffled.ship_candidates.reverse();
        shuffled.decisions.reverse();
        shuffled.judgments.reverse();
        shuffled.children.reverse();
        shuffled.gates.reverse();
        shuffled.budgets.reverse();
        shuffled.ledger.reverse();
        assert_eq!(first, continue_step("shuffled derivation", &shuffled));
    }

    #[test]
    fn c3_1170_projection_admitted() {
        let mut facts_set = vec![
            ClaimFactsBuilder::scenario_a(),
            ClaimFactsBuilder::scenario_b(),
            ClaimFactsBuilder::scenario_c(),
            ClaimFactsBuilder::t0(),
        ];
        let mut runner = TestRunner::new(Config::with_cases(64));
        for _ in 0..64 {
            facts_set.push(sampled(
                crate::strategies::arb_open_claim_facts(),
                &mut runner,
            ));
        }
        for (index, facts) in facts_set.iter().enumerate() {
            let step = continue_step(&format!("projection {index}"), facts);
            let view = next_step_view(&step);
            assert!(!view.actions.is_empty());
            assert_eq!(view.actions.len(), step.actions().len());
            for (label, action) in view.actions.iter().zip(step.actions()) {
                assert!(!label.is_empty());
                assert!(admit(&step, &Ok(Box::new(action.clone()))).is_ok());
            }
        }
        let step = continue_step(
            "projection rejection sample",
            &ClaimFactsBuilder::scenario_a(),
        );
        assert!(admit(
            &step,
            &Err(NonEmptyString::new("operator declined").unwrap())
        )
        .is_ok());
        assert_eq!(
            admit(
                &step,
                &Ok(Box::new(NextAction::GitOperation(
                    GitOperationIntent::Archive
                )))
            )
            .unwrap_err()
            .to_string(),
            "requested action is not admitted"
        );

        let source = ClaimFactsBuilder::scenario_a().candidates[0].id.clone();
        let facts = ClaimFactsBuilder::scenario_a();
        let rendered = NextStep::new(
            NextAction::AskMainAgent(Question::ApproveGateChange {
                gate: GateId::from("unit"),
                candidate: source.clone(),
            }),
            vec![
                NextAction::AskMainAgent(Question::SelectCandidate {
                    considered: BTreeSet::from([source.clone()]),
                }),
                NextAction::GitOperation(GitOperationIntent::Resync {
                    source,
                    source_commit: CommitId::from("source-commit"),
                    new_base: TargetTip {
                        repo: facts.claim.repo.clone(),
                        branch: facts.claim.target_branch.clone(),
                        commit: facts.merge_queue.current_tip.clone(),
                    },
                }),
            ],
            Vec::new(),
            continue_step("M2 render labels", &facts).trace,
        );
        assert_eq!(
            next_step_view(&rendered).actions,
            vec![
                "請主 agent 核准 gate 變更",
                "請主 agent 選擇 candidate",
                "git 操作：sync candidate 到新 target",
            ]
        );
    }

    #[test]
    fn c1_authority_invariant_under_legal_evolution() {
        let original = ClaimFactsBuilder::scenario_a();
        let authority = Claim::authority_digest(&original.spec, &original.authorization);
        let original_step = continue_step("authority baseline", &original);
        let applicability = |facts: &ClaimFacts| {
            facts
                .evidence
                .iter()
                .map(|evidence| {
                    let candidate = facts
                        .candidates
                        .iter()
                        .find(|candidate| {
                            evidence.subject == EvidenceSubject::Candidate(candidate.id.clone())
                        })
                        .unwrap();
                    let current = current_surfaces(candidate, facts);
                    let pins = facts
                        .plan
                        .as_ref()
                        .unwrap()
                        .gate_pins
                        .iter()
                        .map(|pin| pin.identity())
                        .collect::<Vec<_>>();
                    evidence_applicability(evidence, &evidence.subject, &current, &pins)
                })
                .collect::<Vec<_>>()
        };
        let before = applicability(&original);
        for evolve in [
            crate::strategies::plan_revision_same_pins as crate::strategies::LegalEvolution,
            crate::strategies::pr_created,
            crate::strategies::archived,
            crate::strategies::pr_snapshot_updated,
        ] {
            let evolved = evolve(original.clone());
            assert_eq!(
                authority,
                Claim::authority_digest(&evolved.spec, &evolved.authorization)
            );
            assert_eq!(before, applicability(&evolved));
            let evolved_step = continue_step("legal evolution", &evolved);
            assert_eq!(
                original_step.trace.criteria, evolved_step.trace.criteria,
                "legal evolution changed claim acceptance results"
            );
            assert_eq!(
                original_step.trace.producers, evolved_step.trace.producers,
                "legal evolution changed the claim's derived work"
            );
        }
    }

    #[test]
    fn v2_v3_applicability_ignores_provenance_and_workflow() {
        let facts = ClaimFactsBuilder::scenario_a();
        let mut evidence = facts.evidence[0].clone();
        let candidate = &facts.candidates[0];
        let current = current_surfaces(candidate, &facts);
        let pins = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .map(|pin| pin.identity())
            .collect::<Vec<_>>();
        let expected = evidence_applicability(&evidence, &evidence.subject, &current, &pins);
        for (persona, kind, harness, model) in [
            (Persona::Planner, WorkflowKind::ClassifyChildren, "a", "1"),
            (Persona::Builder, WorkflowKind::GenerateSelect, "b", "2"),
            (Persona::Reviewer, WorkflowKind::SatisfyUntilDone, "c", "3"),
        ] {
            evidence.provenance.persona = persona;
            evidence.provenance.workflow_kind = kind;
            evidence.provenance.agent_model = AgentModel {
                harness: harness.into(),
                model: model.into(),
            };
            assert_eq!(
                expected,
                evidence_applicability(&evidence, &evidence.subject, &current, &pins)
            );
        }

        let mut runner = TestRunner::new(Config::with_cases(128));
        runner
            .run(&crate::strategies::arb_provenance(), |provenance| {
                let mut varied = evidence.clone();
                varied.provenance = provenance;
                assert_eq!(
                    expected,
                    evidence_applicability(&varied, &varied.subject, &current, &pins)
                );
                Ok(())
            })
            .expect("provenance variations must not affect V2 applicability");
    }

    #[test]
    fn fixture_writer_writes_gate_rows_from_facts() {
        let mut facts = ClaimFactsBuilder::t0();
        let mut added = facts.gates[0].clone();
        added.revision = thala_domain::ids::GateRevision(added.revision.0 + 1);
        facts.gates.push(added.clone());
        let source = thala_domain::ids::CommitId::from("fixture-gate-source");
        facts.gate_sources.insert(added.identity(), source.clone());
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();

        let sql = format!(
            "SELECT source_commit, created_seq FROM gates WHERE gate_id = '{}' AND revision = {}",
            added.id, added.revision.0
        );
        let row: (String, i64) = connection
            .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        assert_eq!(row.0, source.as_ref());
        assert!(row.1 > 0);
        let touched_paths: Option<String> = connection
            .query_row(
                "SELECT touched_paths_json FROM candidates WHERE candidate_id = ?1",
                [facts.candidates[0].id.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            touched_paths, None,
            "missing touched_paths must be SQL NULL"
        );
    }

    #[test]
    fn fixture_writer_cannot_write_accepted_gate_evidence_without_applied_result() {
        let mut invalid = ClaimFactsBuilder::t0();
        let evidence = invalid
            .evidence
            .iter()
            .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
            .unwrap()
            .clone();
        let mut origin_job = invalid.jobs[0].clone();
        origin_job.r#ref = evidence.origin.clone();
        origin_job.reservation = ReservationId::from("reservation-no-completed-result");
        invalid.jobs.push(origin_job.clone());
        invalid.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: origin_job.r#ref.clone(),
                stage_contract_digest: origin_job.stage_contract_digest,
                input_manifest_digest: origin_job.input.digest(),
                runtime_instance_id: "explicit-failed-origin".into(),
                resolved_agent_model: origin_job.agent_model.clone(),
                actual_build: origin_job.input.expected_build,
            },
            outcome: JobOutcome::Failed(thala_domain::job::FailureClass::Unknown),
            used_skills: Vec::new(),
            result_seq: Seq(900),
            terminal_exit: Some(1),
        });
        let connection = thala_store::connection::open_in_memory().unwrap();
        let error = write_claim_facts_fixture(&connection, &invalid).unwrap_err();
        assert!(
            error.to_string().contains("C4: gate evidence"),
            "accepted gate evidence without a completed applied result must be rejected: {error}"
        );
    }

    #[test]
    fn fixture_writer_materializes_applied_gate_results_and_preserves_history_only_counterexample()
    {
        let facts = ClaimFactsBuilder::t0();
        let gate_origins = facts
            .evidence
            .iter()
            .filter(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
            .map(|evidence| evidence.origin.clone())
            .collect::<BTreeSet<_>>();
        assert!(!gate_origins.is_empty());
        let connection = thala_store::connection::open_in_memory().unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let persisted = connection
            .prepare(
                "SELECT job_id, attempt, acceptance, outcome, terminal_exit FROM job_results ORDER BY job_id, attempt",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, u32>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i32>>(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        for origin in gate_origins {
            let (_, _, acceptance, outcome, terminal_exit) = persisted
                .iter()
                .find(|(job, attempt, ..)| job == origin.job.as_ref() && *attempt == origin.attempt)
                .expect("gate origin receives a persisted job result");
            assert_eq!(acceptance, "applied");
            assert_eq!(outcome, "completed");
            assert_eq!(*terminal_exit, Some(0));
        }

        let mut invalid = ClaimFactsBuilder::t0();
        let evidence = invalid
            .evidence
            .iter()
            .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
            .unwrap()
            .clone();
        let mut origin_job = invalid.jobs[0].clone();
        origin_job.r#ref = evidence.origin.clone();
        origin_job.reservation = ReservationId::from("reservation-explicit-c4-counterexample");
        invalid.jobs.push(origin_job.clone());
        invalid.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: origin_job.r#ref.clone(),
                stage_contract_digest: origin_job.stage_contract_digest,
                input_manifest_digest: origin_job.input.digest(),
                runtime_instance_id: "explicit-mismatch-for-c4".into(),
                resolved_agent_model: origin_job.agent_model.clone(),
                actual_build: origin_job.input.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"fixture": true}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(900),
            terminal_exit: Some(0),
        });
        let connection = thala_store::connection::open_in_memory().unwrap();
        let error = write_claim_facts_fixture(&connection, &invalid).unwrap_err();
        assert!(
            error.to_string().contains("C4: gate evidence"),
            "explicit history-only evidence must not be rewritten as a passing result: {error}"
        );
        assert!(
            invalid
                .evidence
                .iter()
                .find(|stored| stored.id == evidence.id)
                .unwrap()
                .accepted
        );
        let projected =
            fixture_writer::write_claim_facts_fixture_for_both_paths(&connection, &invalid)
                .unwrap();
        assert!(
            !projected
                .evidence
                .iter()
                .find(|stored| stored.id == evidence.id)
                .unwrap()
                .accepted
        );
    }
}
