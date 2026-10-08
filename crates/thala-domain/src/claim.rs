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
    use crate::spec::{JevTypedFields, Spec};
    use std::collections::{BTreeMap, BTreeSet};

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

    #[test]
    fn c1_authority_digest_tracks_spec_and_authorization() {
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
    }
}
