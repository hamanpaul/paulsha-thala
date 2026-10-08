use crate::authorization::Authorization;
use crate::budget::{Budget, LedgerEntry};
use crate::candidate::Candidate;
use crate::claim::Claim;
use crate::closure::Closure;
use crate::decision::Decision;
use crate::evidence::Evidence;
use crate::gate::Gate;
use crate::git_operation::GitOperation;
use crate::ids::{CandidateId, ChildName, ClaimId};
use crate::job::{Job, JobResult};
use crate::judgment::Judgment;
use crate::merge_queue::MergeQueueView;
use crate::plan::Plan;
use crate::resource::ResourceFacts;
use crate::ship_candidate::ShipCandidate;
use crate::snapshot::{Snapshot, SnapshotKind};
use crate::spec::Spec;
use crate::workflow::Workflow;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimFacts {
    pub claim: Claim,
    pub spec: Spec,
    pub spec_latest_version: u32,
    pub authorization: Authorization,
    pub authorization_latest_version: u32,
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
    pub decisions: Vec<Decision>,
    pub judgments: Vec<Judgment>,
    pub ledger: Vec<LedgerEntry>,
    pub budgets: Vec<Budget>,
    pub children: Vec<ChildClaimFact>,
    pub merge_queue: MergeQueueView,
    pub resources: ResourceFacts,
    /// A clock-derived fact supplied by the caller; the domain does not read a clock.
    /// M1 store default: `authorization.blocked_ask_after_secs.is_none()`.
    pub blocked_deadline_passed: bool,
    pub current_runtime_instance_id: String,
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
    use super::ClaimFacts;
    use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
    use crate::budget::Units;
    use crate::candidate::{Candidate, CandidateIdentity, CandidateOrigin, Lineage};
    use crate::claim::Claim;
    use crate::digest::Digest;
    use crate::ids::{
        BranchName, ClaimId, CommitId, JobId, RepoId, ReservationId, Seq, SpecId, SpecVersionRef,
        StageId, TreeId, WorkDiffId,
    };
    use crate::job::{InputManifest, Job, JobRef, JobState, Shell};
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
            },
            authorization_latest_version: 1,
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
            },
            blocked_deadline_passed: false,
            current_runtime_instance_id: "runtime".into(),
        }
    }

    #[test]
    fn claim_facts_serialization_roundtrip() {
        let facts = test_claim_facts();
        let value = serde_json::to_value(&facts).unwrap();
        assert!(value["snapshots"].get("git_target_tip").is_some());
        assert!(value["snapshots"].get("provider_status").is_some());
        assert_eq!(value["merge_queue"]["ahead"][0], "earlier-claim");
        let encoded = serde_json::to_vec(&value).unwrap();
        let decoded: ClaimFacts = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, facts);
        assert_eq!(decoded.candidates.len(), 1);
        assert_eq!(decoded.jobs.len(), 1);
        assert_eq!(decoded.snapshots.len(), 2);
        assert_eq!(
            decoded.merge_queue.ahead,
            vec![ClaimId("earlier-claim".into())]
        );
    }
}
