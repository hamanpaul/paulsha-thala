use crate::authorization::Authorization;
use crate::budget::{Budget, LedgerEntry};
use crate::candidate::{Candidate, CandidateRefRecord};
use crate::claim::Claim;
use crate::closure::Closure;
use crate::decision::Decision;
use crate::evidence::Evidence;
use crate::gate::{Gate, GateIdentity};
use crate::git_operation::GitOperation;
use crate::ids::{CandidateId, ChildName, ClaimId, CommitId, EvidenceId, JobId, Seq};
use crate::job::{Job, JobResult};
use crate::judgment::Judgment;
use crate::merge_queue::MergeQueueView;
use crate::plan::Plan;
use crate::resource::ResourceFacts;
use crate::ship_candidate::ShipCandidate;
use crate::snapshot::{Snapshot, SnapshotKind};
use crate::spec::Spec;
use crate::workflow::Workflow;
use crate::worktree::WorktreeRecord;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimFacts {
    pub claim: Claim,
    pub spec: Spec,
    pub spec_latest_version: u32,
    #[serde(default)]
    pub latest_spec: Option<Spec>,
    pub authorization: Authorization,
    pub authorization_latest_version: u32,
    #[serde(default)]
    pub latest_authorization: Option<Authorization>,
    /// 最新授權版本寫入時的 store sequence；只有最新版本高於 claim 綁定版本才有值。
    /// 用來界定「最新生效授權之後」的嘗試（例如衝突修補 builder 的無變更計數）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_latest_seq: Option<Seq>,
    /// 最新版本由 Core 還原、補子額度或隨父授權收窄時，不能當成操作者要求重派。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub authorization_latest_automatic: bool,
    /// 高風險 plan 有多版授權時，依已採納的 decision 還原當時的授權。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_adoption_authorization: Option<Authorization>,
    pub plan: Option<Plan>,
    pub workflow: Workflow,
    pub gates: Vec<Gate>,
    pub candidates: Vec<Candidate>,
    pub ship_candidates: Vec<ShipCandidate>,
    pub evidence: Vec<Evidence>,
    pub jobs: Vec<Job>,
    pub pending_results: Vec<JobResult>,
    pub git_operations: Vec<GitOperation>,
    /// The latest snapshot of each kind.
    pub snapshots: BTreeMap<SnapshotKind, Snapshot>,
    /// Store sequence observed while assembling these facts; the caller supplies this value.
    pub observed_seq: Seq,
    pub decisions: Vec<Decision>,
    pub judgments: Vec<Judgment>,
    pub ledger: Vec<LedgerEntry>,
    pub budgets: Vec<Budget>,
    pub children: Vec<ChildClaimFact>,
    pub merge_queue: MergeQueueView,
    pub resources: ResourceFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling: Option<crate::scheduling::SchedulingSelectionFacts>,
    /// A clock-derived fact supplied by the caller; the domain does not read a clock.
    /// M1 store default: `authorization.blocked_ask_after_secs.is_none()`.
    pub blocked_deadline_passed: bool,
    pub current_runtime_instance_id: String,
    #[serde(default)]
    pub evidence_seq: BTreeMap<EvidenceId, Seq>,
    #[serde(default)]
    pub candidate_touched_paths: BTreeMap<CandidateId, BTreeSet<String>>,
    #[serde(default)]
    pub gate_sources: BTreeMap<GateIdentity, CommitId>,
    #[serde(default)]
    pub worktrees: Vec<WorktreeRecord>,
    #[serde(default)]
    pub candidate_refs: Vec<CandidateRefRecord>,
    /// Candidate ids referenced by other claims, loaded for worktree cleanup only.
    #[serde(default)]
    pub cleanup_candidate_references: BTreeSet<CandidateId>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exited_process_trees: BTreeSet<crate::job::JobRef>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub launch_pending_jobs: BTreeSet<crate::job::JobRef>,
    /// 依目前 pi 設定核對後，自己的 API 預留仍足以啟動的 job。不可用於其他派工。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub api_reserved_jobs: BTreeSet<crate::job::JobRef>,
    /// 各 pi profile 的餘額能再派一個 job 的模型。未載入 profile 的舊 snapshot 才使用總額。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_budget_models: Option<BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_skill_list: Option<crate::skill::SkillListSnapshot>,
    /// M5 additive（§4.3a）：store 由 child_claim_spawns 讀出。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_spawns: Vec<crate::child_claim::ChildClaimSpawnRecord>,
    /// M5 additive（§4.3a，m5-owner-64）：本 claim 是 Core 建立的子 claim 時，其 child_claim_spawns 列；
    /// 根 claim 與沒有 spawn 列的 M1～M4 舊子 claim 為 None。子 claim 端的新推導一律以此為閘門。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_record: Option<crate::child_claim::ChildClaimSpawnRecord>,
    /// M5 additive（§4.3a，m5-owner-64）：父端每個未結案、有 spawn 列、且 child_output_ready 為 Some 的
    /// 子 claim → 該就緒 candidate；store 每 tick 重新推導，不持久化。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_outputs: BTreeMap<ClaimId, CandidateId>,
    /// M5 additive（WP16 CC1b）：子 claim 的父 plan 是否宣告其 ChildOutput；非 spawned claim 為 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_declares_child_output: Option<bool>,
    /// ISO-3 additive：store 由 isolation_incidents 讀出本 claim 尚無 resolution 的事故（依 detected_seq）。
    /// 非空時 Core 推導整張開放 claim 受阻；已裁決的歷史事故不在此列。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_isolation_incidents: Vec<IsolationIncidentRecord>,
    /// M5 實作期修訂（WP8 review6 #4）：本 claim 中由 owner 以 retry 裁決的隔離事故 attempt。
    /// store 從 isolation_incident_resolutions 載入；withdraw 與未裁決事故不列入。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub isolation_retried_attempts: BTreeSet<crate::job::JobRef>,
    /// 授權還原之後的版本來源紀錄（依 seq 排序）；沒有還原事件時為空，不序列化。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authorization_revisions: Vec<AuthorizationRevisionRecord>,
}

/// 授權版本的來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationRevisionSourceKind {
    /// 本 claim 的明確版本。
    Explicit,
    /// Core 寫入的版本。
    Automatic,
    /// 父 claim 的明確修訂。
    Parent,
}

/// 一份授權版本與其寫入序號、來源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationRevisionRecord {
    pub seq: Seq,
    pub source: AuthorizationRevisionSourceKind,
    pub authorization: Authorization,
}

/// ISO-3：未裁決隔離事故的推導所需欄位（phase、reason、時間留在 store）。
/// `kind` 為 isolation_incidents.kind 的字串（leak、residue、missing、diverged…）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationIncidentRecord {
    pub incident_id: String,
    pub job: JobId,
    pub attempt: u32,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimFact {
    pub id: ClaimId,
    pub name: ChildName,
    pub closure: Option<Closure>,
    pub terminal_candidate: Option<CandidateId>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{ChildClaimFact, ClaimFacts};
    use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
    use crate::budget::{Budget, LedgerEntry, Units};
    use crate::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
    use crate::claim::Claim;
    use crate::digest::Digest;
    use crate::ids::{
        BranchName, ChildName, ClaimId, CommitId, JobId, RepoId, ReservationId, Seq, SpecId,
        SpecVersionRef, StageId, TreeId, WorkDiffId,
    };
    use crate::job::{InputManifest, Job, JobRef, JobResult, JobState, Shell};
    use crate::merge_queue::MergeQueueView;
    use crate::persona::Persona;
    use crate::resource::ResourceFacts;
    use crate::ship_candidate::TargetTip;
    use crate::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use crate::spec::{JevTypedFields, Spec};
    use crate::workflow::Workflow;
    use std::collections::{BTreeMap, BTreeSet};

    pub(crate) fn test_claim_facts() -> ClaimFacts {
        let workflow: Workflow = serde_json::from_str(include_str!(
            "../tests/fixtures/workflow/satisfy_until_done.json"
        ))
        .unwrap();
        let id = ClaimId("claim".into());
        let candidate = Candidate::new(
            id.clone(),
            CandidateIdentity::Git {
                tree: TreeId::from("tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("work-diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let job = Job {
            r#ref: JobRef {
                job: JobId("job".into()),
                attempt: 1,
            },
            claim: id.clone(),
            stage: StageId("build".into()),
            persona: Persona::Builder,
            agent_model: AgentModel {
                harness: "codex".into(),
                model: "model".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: Digest([1; 32]),
            input: InputManifest {
                skill_list_digest: Digest([2; 32]),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: Some(candidate.id.clone()),
                ship_candidate_input: None,
                memory_bundle: None,

                expected_build: None,
                child_inputs: BTreeMap::new(),
            },
            reservation: ReservationId("reservation".into()),
            generation: 1,
            state: JobState::Ready,
            last_runtime_envelope: None,
            current: true,
        };
        let repo = RepoId("repo".into());
        let main_branch = BranchName("main".into());
        let snapshots = BTreeMap::from([
            (
                SnapshotKind::GitTargetTip,
                Snapshot::new(
                    SnapshotKind::GitTargetTip,
                    Seq(7),
                    SnapshotBody::GitTargetTip(TargetTip {
                        repo: repo.clone(),
                        branch: main_branch.clone(),
                        commit: CommitId::from("tip"),
                    }),
                )
                .unwrap(),
            ),
            (
                SnapshotKind::ProviderStatus,
                Snapshot::new(
                    SnapshotKind::ProviderStatus,
                    Seq(8),
                    SnapshotBody::ProviderStatus {
                        provider: "git".into(),
                        healthy: true,
                    },
                )
                .unwrap(),
            ),
        ]);
        let spec = Spec {
            id: SpecId("spec".into()),
            version: 1,
            goal: "goal".into(),
            scope: "scope".into(),
            non_goals: Vec::new(),
            constraints: Vec::new(),
            acceptance_criteria: Vec::new(),
            derived_from: None,
            jev_fields: JevTypedFields {
                task_class: None,
                sizing_inputs: None,
                uncertainty: None,
                candidate_context: None,
                agent_model_context: Vec::new(),
            },
        };
        ClaimFacts {
            authorization_revisions: Vec::new(),
            scheduling: None,
            claim: Claim {
                id: id.clone(),
                issue: None,
                root: id,
                parent: None,
                repo,
                target_branch: main_branch,
                spec: SpecVersionRef {
                    spec_id: spec.id.clone(),
                    version: spec.version,
                },
                authorization_version: 1,
                workflow: workflow.identity(),
                closure: None,
            },
            spec,
            spec_latest_version: 1,
            latest_spec: None,
            authorization: Authorization {
                version: 1,
                allowed_agent_models: Vec::new(),
                retry_limit: 1,
                adversarial_review_limit: 8,
                allowed_git_operations: BTreeSet::new(),
                api_fallback: ApiFallback::Forbidden,
                auto_adopt_judgment: BTreeMap::new(),
                independence: IndependenceRequirement::None,
                max_concurrent_jobs_global: 1,
                max_concurrent_jobs_per_subscription: 1,
                cancel_running_on_tighten: false,
                require_plan_review_on_risk: false,
                blocked_ask_after_secs: None,
                same_uid_opt_in: false,
                measurement_freeze: None,
                child_claim_allowance: None,
                expiry: None,
            },
            authorization_latest_version: 1,
            latest_authorization: None,
            authorization_latest_seq: None,
            authorization_latest_automatic: false,
            plan_adoption_authorization: None,
            plan: None,
            workflow,
            gates: Vec::new(),
            candidates: vec![candidate],
            ship_candidates: Vec::new(),
            evidence: Vec::new(),
            jobs: vec![job],
            pending_results: Vec::new(),
            git_operations: Vec::new(),
            snapshots,
            observed_seq: Seq(8),
            decisions: Vec::new(),
            judgments: Vec::new(),
            ledger: Vec::new(),
            budgets: Vec::new(),
            children: Vec::new(),
            merge_queue: MergeQueueView {
                position: None,
                is_head: false,
                ahead: vec![ClaimId("earlier-claim".into())],
                current_tip: crate::ids::CommitId::from("target"),
            },
            resources: ResourceFacts {
                subscriptions: Vec::new(),
                api_budget_remaining: Units(0),
                running_jobs_global: 0,
                running_jobs_per_subscription: BTreeMap::new(),
                workspace_capacity: 0,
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
            current_runtime_instance_id: "runtime".into(),

            evidence_seq: BTreeMap::new(),
            candidate_touched_paths: BTreeMap::new(),
            gate_sources: BTreeMap::new(),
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

    #[test]
    fn claim_facts_serialization_roundtrip() {
        let mut facts = test_claim_facts();
        facts.observed_seq = Seq(15);
        let source = facts.candidates[0].clone();
        let gate = crate::gate::Gate {
            id: crate::ids::GateId::from("integration"),
            revision: crate::ids::GateRevision(2),
            how_to_execute: "cargo test".into(),
            required_environment: "rust".into(),
            evidence_surfaces: BTreeSet::from([crate::candidate::Surface::IntegrationTree]),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        };
        let gate_pin = crate::plan::GatePin {
            gate: gate.id.clone(),
            revision: gate.revision,
        };
        let ship_candidate = crate::ship_candidate::ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            TargetTip {
                repo: facts.claim.repo.clone(),
                branch: facts.claim.target_branch.clone(),
                commit: CommitId::from("target"),
            },
            crate::ship_candidate::MergeStrategy::Squash,
            TreeId::from("result-tree"),
            Some(crate::ship_candidate::ConflictInfo {
                hunks: vec![crate::ship_candidate::ConflictHunk {
                    file: "src/lib.rs".into(),
                    start: 3,
                    end: 8,
                }],
            }),
            Seq(9),
        );
        let plan = crate::plan::Plan {
            id: crate::ids::PlanId::from("plan"),
            claim: facts.claim.id.clone(),
            revision: 1,
            spec_version: facts.spec.version,
            workflow: facts.workflow.identity(),
            stages: Vec::new(),
            gate_pins: vec![gate_pin],
            acceptance_mapping: BTreeMap::new(),
            merge_strategy: crate::ship_candidate::MergeStrategy::Squash,
            required_closing_operations: BTreeSet::new(),
            tasks: vec![crate::plan::PlanTask {
                text: "verify facts serialization".into(),
                done: true,
            }],
            planning_risk: crate::plan::PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([4; 32]),
        };
        let source_work_diff = match &source.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff,
            CandidateIdentity::Blob { .. } => unreachable!(),
        };
        let reviewer_evidence = crate::evidence::Evidence {
            id: crate::ids::EvidenceId::from("review-evidence"),
            claim: facts.claim.id.clone(),
            subject: crate::evidence::EvidenceSubject::Candidate(source.id.clone()),
            producer: crate::evidence::EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([
                (
                    crate::candidate::Surface::WorkDiff,
                    Digest::of(source_work_diff),
                ),
                (crate::candidate::Surface::Spec, facts.spec.content_digest()),
            ]),
            verdict: crate::evidence::EvidenceVerdict::Pass,
            origin: facts.jobs[0].r#ref.clone(),
            provenance: crate::evidence::Provenance {
                agent_model: AgentModel {
                    harness: "reviewer".into(),
                    model: "test-model".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: crate::workflow::WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        };
        let budget = Budget::new(
            crate::ids::BudgetId::from("claim-budget"),
            crate::budget::BudgetScope::Claim,
            crate::budget::BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap();
        let decision = crate::decision::Decision {
            id: crate::ids::DecisionId::from("approval"),
            claim: Some(facts.claim.id.clone()),
            kind: crate::decision::DecisionKind::FinalApproval(crate::decision::FinalApproval {
                work_diff: source_work_diff.clone(),
                spec_version: facts.spec.version,
                source_candidate: source.id.clone(),
                ship_candidate_id: None,
            }),
            seq: Seq(10),
        };
        let judgment = crate::judgment::Judgment {
            id: crate::ids::JudgmentId::from("judgment"),
            request: crate::judgment::JudgmentRequest {
                point: crate::judgment::JudgmentPoint::ConflictResolutionScope,
                claim: Some(facts.claim.id.clone()),
                input: crate::judgment::JudgmentInput::Opaque(serde_json::json!({
                    "ship_candidate": ship_candidate.id.clone(),
                    "scope_unchanged": true
                })),
            },
            reply: crate::judgment::JudgmentReply::Unavailable,
            outcome: crate::judgment::JudgmentOutcome::AskMainAgent(
                crate::judgment::AskReason::Unavailable,
            ),
            seq: Seq(11),
        };
        let job = &facts.jobs[0];
        let pending_result = JobResult {
            binding: crate::job::JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "runtime".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: crate::job::JobOutcome::Completed {
                payload: serde_json::json!({ "candidate": source.id.clone() }),
            },
            used_skills: vec![("review".into(), Digest([5; 32]))],
            result_seq: Seq(12),

            terminal_exit: None,
        };
        facts.plan = Some(plan);
        facts.gates = vec![gate];
        facts.ship_candidates = vec![ship_candidate.clone()];
        facts.evidence = vec![reviewer_evidence];
        facts.pending_results = vec![pending_result];
        facts.git_operations = vec![crate::git_operation::GitOperation {
            id: crate::ids::OperationId::from("merge-op"),
            claim: facts.claim.id.clone(),
            kind: crate::git_operation::GitOperationKind::Merge,
            expected_source: Some(CommitId::from("source-commit")),
            expected_target: Some(ship_candidate.expected_target.clone()),
            strategy: Some(ship_candidate.strategy),
            expected_result: Some(crate::git_operation::ExpectedResult::ResultTree(
                ship_candidate.result_tree.clone(),
            )),
            ship_candidate: Some(ship_candidate.id.clone()),
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(13),
            result: None,
        }];
        facts.decisions = vec![decision];
        facts.judgments = vec![judgment];
        facts.budgets = vec![budget.clone()];
        facts.ledger = vec![LedgerEntry {
            id: crate::ids::LedgerEntryId::from("estimate"),
            budget: budget.id,
            reservation: ReservationId::from("reservation"),
            kind: crate::budget::LedgerKind::Estimate,
            amount: Units(20),
            job: None,
            settlement_key: None,
            seq: Seq(14),
        }];
        facts.children = vec![ChildClaimFact {
            id: ClaimId::from("child-claim"),
            name: ChildName::from("integration-child"),
            closure: None,
            terminal_candidate: None,
        }];
        let value = serde_json::to_value(&facts).unwrap();
        assert_eq!(value["observed_seq"], 15);
        assert!(value["snapshots"].get("git_target_tip").is_some());
        assert!(value["snapshots"].get("provider_status").is_some());
        assert_eq!(value["plan"]["id"], "plan");
        assert_eq!(
            value["ship_candidates"][0]["conflict"]["hunks"][0]["file"],
            "src/lib.rs"
        );
        assert_eq!(value["git_operations"][0]["kind"], "merge");
        assert_eq!(
            value["decisions"][0]["kind"]["final_approval"]["spec_version"],
            1
        );
        assert_eq!(
            value["judgments"][0]["request"]["point"],
            "conflict_resolution_scope"
        );
        assert_eq!(value["children"][0]["name"], "integration-child");
        assert_eq!(value["merge_queue"]["ahead"][0], "earlier-claim");
        let encoded = serde_json::to_vec(&value).unwrap();
        let decoded: ClaimFacts = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, facts);
        assert_eq!(decoded.candidates.len(), 1);
        assert_eq!(decoded.jobs.len(), 1);
        assert_eq!(decoded.snapshots.len(), 2);
        assert_eq!(decoded.gates.len(), 1);
        assert_eq!(decoded.ship_candidates.len(), 1);
        assert_eq!(decoded.evidence.len(), 1);
        assert_eq!(decoded.pending_results.len(), 1);
        assert_eq!(decoded.git_operations.len(), 1);
        assert_eq!(decoded.decisions.len(), 1);
        assert_eq!(decoded.judgments.len(), 1);
        assert_eq!(decoded.budgets.len(), 1);
        assert_eq!(decoded.ledger.len(), 1);
        assert_eq!(decoded.children.len(), 1);
        assert_eq!(
            decoded.merge_queue.ahead,
            vec![ClaimId("earlier-claim".into())]
        );
    }
}
