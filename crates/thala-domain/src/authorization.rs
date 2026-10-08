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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorization {
    pub version: u32,
    #[serde(deserialize_with = "deserialize_unique_agent_models")]
    allowed_agent_models: Vec<AgentModel>,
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

fn unique_agent_models(models: Vec<AgentModel>) -> Vec<AgentModel> {
    let mut seen = BTreeSet::new();
    models
        .into_iter()
        .filter(|model| seen.insert(model.clone()))
        .collect()
}

fn deserialize_unique_agent_models<'de, D>(deserializer: D) -> Result<Vec<AgentModel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let models = Vec::<AgentModel>::deserialize(deserializer)?;
    Ok(unique_agent_models(models))
}

impl Authorization {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        version: u32,
        allowed_agent_models: Vec<AgentModel>,
        retry_limit: u32,
        adversarial_review_limit: u32,
        allowed_git_operations: BTreeSet<GitOperationKind>,
        api_fallback: ApiFallback,
        auto_adopt_judgment: BTreeMap<JudgmentPoint, QualificationKey>,
        independence: IndependenceRequirement,
        max_concurrent_jobs_global: u32,
        max_concurrent_jobs_per_subscription: u32,
        cancel_running_on_tighten: bool,
        require_plan_review_on_risk: bool,
        blocked_ask_after_secs: Option<u64>,
    ) -> Self {
        Self {
            version,
            allowed_agent_models: unique_agent_models(allowed_agent_models),
            retry_limit,
            adversarial_review_limit,
            allowed_git_operations,
            api_fallback,
            auto_adopt_judgment,
            independence,
            max_concurrent_jobs_global,
            max_concurrent_jobs_per_subscription,
            cancel_running_on_tighten,
            require_plan_review_on_risk,
            blocked_ask_after_secs,
        }
    }

    pub fn allowed_agent_models(&self) -> &[AgentModel] {
        &self.allowed_agent_models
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

    fn authorization(models: Vec<AgentModel>) -> Authorization {
        Authorization::new(
            1,
            models,
            2,
            8,
            BTreeSet::new(),
            ApiFallback::Forbidden,
            BTreeMap::new(),
            IndependenceRequirement::None,
            1,
            1,
            false,
            false,
            None,
        )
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
    fn authorization_deduplicates_agent_models_in_order_on_construction_and_decode() {
        let first = model("codex", "model-a");
        let second = model("claude", "model-b");
        let auth = authorization(vec![first.clone(), second.clone(), first.clone()]);
        assert_eq!(auth.allowed_agent_models(), &[first.clone(), second]);

        let mut encoded = serde_json::to_value(auth).unwrap();
        encoded["allowed_agent_models"] = serde_json::json!([first.clone(), first.clone()]);
        let decoded: Authorization = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.allowed_agent_models(), &[first]);
    }
}
