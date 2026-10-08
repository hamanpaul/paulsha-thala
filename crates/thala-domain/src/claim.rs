use crate::authorization::Authorization;
use crate::closure::Closure;
use crate::digest::Digest;
use crate::ids::{BranchName, ClaimId, RepoId, SpecVersionRef};
use crate::workflow::WorkflowIdentity;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub id: ClaimId,
    pub issue: Option<String>,
    pub root: ClaimId,
    pub parent: Option<ClaimId>,
    pub repo: RepoId,
    pub target_branch: BranchName,
    pub spec: SpecVersionRef,
    pub authorization_version: u32,
    pub workflow: WorkflowIdentity,
    pub closure: Option<Closure>,
}

impl Claim {
    /// Computes authority from only the current spec and authorization content.
    pub fn authority_digest(spec: &crate::spec::Spec, auth: &Authorization) -> Digest {
        Digest::of(&(spec.content_digest(), auth.content_digest()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{AgentModel, ApiFallback, IndependenceRequirement};
    use crate::ids::{AcceptanceCriterionId, PlanId, StageId};
    use crate::persona::Persona;
    use crate::plan::{AcceptanceProducer, Plan, PlanningRisk, Stage, StageInput, StageOutput};
    use crate::spec::{JevTypedFields, Spec};
    use crate::workflow::{
        FanIn, KindParams, ProducerInput, ProducerOutput, ProducerRole, Workflow, WorkflowKind,
    };
    use std::collections::{BTreeMap, BTreeSet};

    fn workflow() -> Workflow {
        Workflow {
            kind: WorkflowKind::SatisfyUntilDone,
            version: 1,
            producers: vec![
                ProducerRole {
                    name: "build".into(),
                    persona: Persona::Builder,
                    input: ProducerInput::Spec,
                    output: ProducerOutput::Candidate,
                },
                ProducerRole {
                    name: "review".into(),
                    persona: Persona::Reviewer,
                    input: ProducerInput::CandidateOf("build".into()),
                    output: ProducerOutput::Review,
                },
            ],
            children: Vec::new(),
            fan_in: FanIn::AllOf {
                of: BTreeSet::from([crate::workflow::FanInMember::Producers]),
            },
            params: KindParams::SatisfyUntilDone {},
            bindings: Vec::new(),
        }
    }

    fn spec(goal: &str) -> Spec {
        Spec {
            id: crate::ids::SpecId("spec".to_owned()),
            version: 1,
            goal: goal.to_owned(),
            scope: "scope".to_owned(),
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
        }
    }

    fn authorization(model: &str) -> Authorization {
        Authorization {
            version: 1,
            allowed_agent_models: vec![AgentModel {
                harness: "codex".to_owned(),
                model: model.to_owned(),
            }],
            retry_limit: 2,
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
        }
    }

    fn plan(workflow: &Workflow) -> Plan {
        Plan {
            id: PlanId("plan".to_owned()),
            claim: ClaimId("claim".to_owned()),
            revision: 1,
            spec_version: 1,
            workflow: workflow.identity(),
            stages: vec![Stage {
                id: StageId("build".to_owned()),
                persona: Persona::Builder,
                inputs: vec![StageInput::Spec],
                outputs: vec![StageOutput::Plan],
                required_skill_digests: BTreeSet::new(),
            }],
            gate_pins: Vec::new(),
            acceptance_mapping: BTreeMap::<AcceptanceCriterionId, AcceptanceProducer>::new(),
            merge_strategy: crate::ship_candidate::MergeStrategy::MergeCommit,
            required_closing_operations: BTreeSet::new(),
            tasks: Vec::new(),
            planning_risk: PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([0; 32]),
        }
    }

    #[test]
    fn c1_authority_digest_tracks_spec_and_authorization_but_not_plan_revision() {
        let base_spec = spec("goal");
        let base_authorization = authorization("model-a");
        let initial = Claim::authority_digest(&base_spec, &base_authorization);

        assert_eq!(
            initial,
            Claim::authority_digest(&base_spec, &base_authorization)
        );
        assert_ne!(
            initial,
            Claim::authority_digest(&spec("changed goal"), &base_authorization)
        );
        assert_ne!(
            initial,
            Claim::authority_digest(&base_spec, &authorization("model-b"))
        );

        let mut changed_plan = plan(&workflow());
        changed_plan.revision += 1;
        assert_eq!(changed_plan.revision, 2);
        assert_eq!(
            initial,
            Claim::authority_digest(&base_spec, &base_authorization)
        );
    }
}
