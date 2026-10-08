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
    AcceptanceRecord, Candidate, CandidateChecks, CandidateIdentity, CandidateOrigin, Lineage,
    Surface,
};
use thala_domain::claim::Claim;
use thala_domain::digest::Digest;
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::gate::Gate;
use thala_domain::git_operation::GitOperationKind;
use thala_domain::ids::{
    AcceptanceCriterionId, BranchName, CandidateId, ClaimId, CommitId, EvidenceId, GateId,
    GateRevision, JobId, PlanId, RepoId, Seq, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
};
use thala_domain::job::JobRef;
use thala_domain::merge_queue::MergeQueueView;
use thala_domain::persona::Persona;
use thala_domain::plan::{
    validate_plan, AcceptanceProducer, GatePin, Plan, PlanValidation, PlanningRisk, Stage,
    StageInput, StageOutput,
};
use thala_domain::ports::JudgmentPort;
use thala_domain::resource::ResourceFacts;
use thala_domain::ship_candidate::{MergeStrategy, TargetTip};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_domain::spec::{
    AcceptanceCriterion, JevTypedFields, SizingInputs, Spec, VerificationKind,
};
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, FanIn, FanInSet, KindParams, ProducerInput,
    ProducerOutput, ProducerRole, Workflow, WorkflowKind,
};

const REPO: &str = "repo";
const BRANCH: &str = "main";
const OBSERVED_SEQ: u64 = 100;
const RUNTIME_INSTANCE: &str = "runtime-1";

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
        },
        Gate {
            id: GateId::from("integration"),
            revision: GateRevision(1),
            how_to_execute: "cargo test --workspace".to_owned(),
            required_environment: "rust".to_owned(),
            evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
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
    let plan = plan_for(&claim_id, &spec, &workflow);
    let tip = target_tip("T0");
    let snapshot = Snapshot::new(
        SnapshotKind::GitTargetTip,
        Seq(OBSERVED_SEQ),
        SnapshotBody::GitTargetTip(tip.clone()),
    )
    .expect("git target tip snapshot matches its kind");
    let spec_ref = SpecVersionRef {
        spec_id: spec.id.clone(),
        version: spec.version,
    };
    ClaimFacts {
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
        authorization: authorization(),
        authorization_latest_version: 1,
        plan: Some(plan),
        workflow,
        gates: gates(),
        candidates: Vec::new(),
        ship_candidates: Vec::new(),
        evidence: Vec::new(),
        jobs: Vec::new(),
        pending_results: Vec::new(),
        git_operations: Vec::new(),
        snapshots: BTreeMap::from([(SnapshotKind::GitTargetTip, snapshot)]),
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
            workspace_capacity: 1,
        },
        blocked_deadline_passed: false,
        current_runtime_instance_id: RUNTIME_INSTANCE.to_owned(),
    }
}

fn accepted_record(job: &str, seq: u64) -> AcceptanceRecord {
    AcceptanceRecord::new(
        JobRef {
            job: JobId::from(job),
            attempt: 1,
        },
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
}

impl ClaimFactsBuilder {
    /// 以 `claim` 為 id 建立空白 open claim（無 candidate、位於 queue 首位）。
    pub fn new(claim: &str) -> Self {
        let mut builder = Self {
            facts: scaffold(claim),
            candidate_count: 0,
            evidence_count: 0,
        };
        builder.facts.merge_queue = MergeQueueView {
            position: Some(0),
            is_head: true,
            ahead: Vec::new(),
            current_tip: CommitId::from("T0"),
        };
        builder
    }

    /// 加入一個已採信的 Git candidate（tree／base 決定 identity），並附上 AC-1、AC-2 的 Pass evidence。
    pub fn accepted_candidate(mut self, tree: &str, base: &str) -> Self {
        self.candidate_count += 1;
        let claim = self.facts.claim.id.clone();
        let identity = CandidateIdentity::Git {
            tree: TreeId::from(tree),
            base: CommitId::from(base),
            work_diff: WorkDiffId::from(format!("wd-{tree}")),
        };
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
        self.facts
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
        let evidence = Evidence {
            id: EvidenceId::from(format!("ev-{}-{}", kind, self.evidence_count)),
            claim: self.facts.claim.id.clone(),
            subject: EvidenceSubject::Candidate(candidate.clone()),
            producer,
            criteria: BTreeSet::from([criterion_id(criterion)]),
            required_surfaces: surfaces.clone(),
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
        PlanValidation::Valid | PlanValidation::ValidLowConfidence { .. } => {}
        PlanValidation::Invalid(errors) => panic!("plan invalid: {errors:?}"),
    }
    let candidate_ids: BTreeSet<&CandidateId> = facts
        .candidates
        .iter()
        .map(|candidate| &candidate.id)
        .collect();
    for evidence in &facts.evidence {
        if let EvidenceSubject::Candidate(id) = &evidence.subject {
            assert!(
                candidate_ids.contains(id),
                "evidence {} points at missing candidate {id}",
                evidence.id
            );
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

/// 純推導路與 store 路的一致性斷言（§11）。
///
/// **目前是占位，不得當成兩路已驗證相等的證據。** 現況只做三件事：
/// 1. `assert_facts_well_formed`；
/// 2. facts 的 JSON 往返不變；
/// 3. `_judgment` 參數未使用。
///
/// 交接點（須由後續工作包消除占位）：
/// - **WP9（`domain-next-step`）**：`derive_next_step` 存在後，在此以 `_judgment` 推導純路結果，
///   並與 store 路結果比對；參數改名為 `judgment` 並實際傳入。
/// - **WP11（`store-write-facts`）**：`open_in_memory()`→`write`→`load_claim_facts()` 接上後，
///   store 路回傳的 facts 必須與純路 facts 相等，並以推導結果比對。
///
/// WP8 階段 store 路留 stub，不回報為已驗證。
pub fn assert_both_paths(facts: &ClaimFacts, _judgment: &dyn JudgmentPort) {
    assert_facts_well_formed(facts);
    let json = serde_json::to_string(facts).expect("facts serialize");
    let back: ClaimFacts = serde_json::from_str(&json).expect("facts deserialize");
    assert_eq!(&back, facts, "facts must round-trip through JSON unchanged");
    // store 路（open_in_memory → load_claim_facts）於 WP11 接上；此處僅作占位。
}

#[cfg(test)]
mod tests {
    use super::{assert_both_paths, assert_facts_well_formed, ClaimFactsBuilder};
    use thala_domain::candidate::Surface;
    use thala_domain::evidence::EvidenceSubject;
    use thala_domain::ids::{ClaimId, CommitId};
    use thala_domain::judgment::{JudgmentPoint, QualificationKey};
    use thala_domain::merge_queue::MergeQueueView;
    use thala_domain::workflow::{Workflow, WorkflowKind};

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
}
