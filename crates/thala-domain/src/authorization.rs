use crate::digest::Digest;
use crate::git_operation::GitOperationKind;
use crate::judgment::{JudgmentPoint, QualificationKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentModel {
    pub harness: String,
    pub model: String,
}

impl AgentModel {
    /// Reserved identity for local gate stages, which do not invoke a harness.
    pub fn local_gate() -> Self {
        Self {
            harness: "local".into(),
            model: "gate".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorization {
    pub version: u32,
    pub allowed_agent_models: Vec<AgentModel>,
    pub retry_limit: u32,
    pub adversarial_review_limit: u32,
    pub allowed_git_operations: BTreeSet<GitOperationKind>,
    pub api_fallback: ApiFallback,
    pub auto_adopt_judgment: BTreeMap<JudgmentPoint, QualificationKey>,
    pub independence: IndependenceRequirement,
    pub max_concurrent_jobs_global: u32,
    pub max_concurrent_jobs_per_subscription: u32,
    pub cancel_running_on_tighten: bool,
    pub require_plan_review_on_risk: bool,
    pub blocked_ask_after_secs: Option<u64>,
}

impl Authorization {
    pub fn validate(&self) -> Result<(), crate::ids::DomainError> {
        let mut seen = BTreeSet::new();
        for agent_model in &self.allowed_agent_models {
            if !seen.insert(agent_model) {
                return Err(crate::ids::DomainError::DuplicateAgentModel);
            }
        }
        Ok(())
    }

    pub fn content_digest(&self) -> Digest {
        Digest::of(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndependenceRequirement {
    None,
    DifferentAgentModel,
    DifferentHarness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFallback {
    Forbidden,
    AllowedAfterSubscriptions,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::DomainError;

    fn authorization(models: Vec<AgentModel>) -> Authorization {
        Authorization {
            version: 1,
            allowed_agent_models: models,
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

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.to_owned(),
            model: model.to_owned(),
        }
    }

    #[test]
    fn authorization_content_digest_is_deterministic() {
        let auth = authorization(Vec::new());

        let original_digest = auth.content_digest();
        assert_eq!(original_digest, auth.clone().content_digest());

        let mut changed = auth;
        changed.retry_limit += 1;
        assert_ne!(original_digest, changed.content_digest());
    }

    #[test]
    fn authorization_validation_rejects_duplicate_agent_models_without_mutation() {
        let first = model("codex", "model-a");
        let second = model("claude", "model-b");
        let auth = authorization(vec![first.clone(), second.clone(), first.clone()]);
        assert_eq!(
            auth.allowed_agent_models,
            vec![first.clone(), second.clone(), first.clone()]
        );
        assert_eq!(auth.validate(), Err(DomainError::DuplicateAgentModel));

        let mut encoded = serde_json::to_value(auth).unwrap();
        encoded["allowed_agent_models"] = serde_json::json!([first.clone(), first.clone()]);
        let decoded: Authorization = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.allowed_agent_models, vec![first.clone(), first]);
        assert_eq!(decoded.validate(), Err(DomainError::DuplicateAgentModel));
    }
}
