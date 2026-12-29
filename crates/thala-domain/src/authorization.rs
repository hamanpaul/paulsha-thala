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
    const LOCAL_HARNESS: &'static str = "local";
    const GATE_MODEL: &'static str = "gate";

    /// 比對保留的 local gate 識別，不為每次比較另建兩個字串。
    pub fn is_local_gate(&self) -> bool {
        self.harness == Self::LOCAL_HARNESS && self.model == Self::GATE_MODEL
    }

    /// Reserved identity for local gate stages, which do not invoke a harness.
    pub fn local_gate() -> Self {
        Self {
            harness: Self::LOCAL_HARNESS.into(),
            model: Self::GATE_MODEL.into(),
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_uid_opt_in: bool,
    /// M5 additive（m5-owner-17）：= active MeasurementFreezeRecord.freeze_digest；無此 digest 的授權不得用於 cohort。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_freeze: Option<Digest>,
    /// M5 additive（m5-owner-13；§4.3a）：子 claim 自動建立許可。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_claim_allowance: Option<crate::child_claim::ChildClaimAllowanceRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry: Option<AuthorizationExpiryRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationExpiryRecord {
    pub expires_at_unix: u64,
    pub restore: AuthorizationRestoreKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationRestoreKind {
    Version(u32),
    WithParent,
}

impl Authorization {
    pub fn validate(&self) -> Result<(), crate::ids::DomainError> {
        let mut seen = BTreeSet::new();
        for agent_model in &self.allowed_agent_models {
            if !seen.insert(agent_model) {
                return Err(crate::ids::DomainError::DuplicateAgentModel);
            }
        }
        if let Some(expiry) = &self.expiry {
            if expiry.expires_at_unix == 0
                || matches!(expiry.restore, AuthorizationRestoreKind::Version(n) if n == 0 || n >= self.version)
            {
                return Err(crate::ids::DomainError::AuthorizationExpiryInvalid);
            }
        }
        Ok(())
    }

    pub fn content_digest(&self) -> Digest {
        Digest::of(self)
    }

    /// 有 expiry 而且 `expires_at_unix` 不晚於 `now_unix`。
    pub fn expired_at(&self, now_unix: u64) -> bool {
        self.expiry
            .as_ref()
            .is_some_and(|expiry| expiry.expires_at_unix <= now_unix)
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
            same_uid_opt_in: false,
            measurement_freeze: None,
            child_claim_allowance: None,
            expiry: None,
        }
    }

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.to_owned(),
            model: model.to_owned(),
        }
    }

    #[test]
    fn local_gate_checks_the_entire_reserved_pair() {
        let gate = AgentModel::local_gate();
        assert_eq!(gate, model("local", "gate"));
        for harness in ["", "local", "Local", "local ", "local\0", "其他"] {
            for name in ["", "gate", "Gate", "gate ", "gate\0", "其他"] {
                let candidate = model(harness, name);
                assert_eq!(candidate.is_local_gate(), candidate == gate);
            }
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

    #[test]
    fn authorization_same_uid_opt_in_default_false_digest_unchanged() {
        #[derive(Serialize)]
        struct LegacyAuthorization<'a> {
            version: u32,
            allowed_agent_models: &'a [AgentModel],
            retry_limit: u32,
            adversarial_review_limit: u32,
            allowed_git_operations: &'a BTreeSet<GitOperationKind>,
            api_fallback: ApiFallback,
            auto_adopt_judgment: &'a BTreeMap<JudgmentPoint, QualificationKey>,
            independence: IndependenceRequirement,
            max_concurrent_jobs_global: u32,
            max_concurrent_jobs_per_subscription: u32,
            cancel_running_on_tighten: bool,
            require_plan_review_on_risk: bool,
            blocked_ask_after_secs: Option<u64>,
        }

        let auth = authorization(vec![model("codex", "model-a")]);
        let legacy = LegacyAuthorization {
            version: auth.version,
            allowed_agent_models: &auth.allowed_agent_models,
            retry_limit: auth.retry_limit,
            adversarial_review_limit: auth.adversarial_review_limit,
            allowed_git_operations: &auth.allowed_git_operations,
            api_fallback: auth.api_fallback,
            auto_adopt_judgment: &auth.auto_adopt_judgment,
            independence: auth.independence,
            max_concurrent_jobs_global: auth.max_concurrent_jobs_global,
            max_concurrent_jobs_per_subscription: auth.max_concurrent_jobs_per_subscription,
            cancel_running_on_tighten: auth.cancel_running_on_tighten,
            require_plan_review_on_risk: auth.require_plan_review_on_risk,
            blocked_ask_after_secs: auth.blocked_ask_after_secs,
        };
        assert!(!auth.same_uid_opt_in);
        assert_eq!(
            serde_json::to_vec(&auth).unwrap(),
            serde_json::to_vec(&legacy).unwrap(),
            "false opt-in preserves the previous canonical JSON bytes"
        );
        assert_eq!(auth.content_digest(), Digest::of(&legacy));
        let json = serde_json::to_value(&auth).unwrap();
        assert!(json.get("same_uid_opt_in").is_none());
        let decoded: Authorization = serde_json::from_value(json.clone()).unwrap();
        assert!(!decoded.same_uid_opt_in);

        let mut opted_in = decoded;
        opted_in.same_uid_opt_in = true;
        let opted_in_json = serde_json::to_value(&opted_in).unwrap();
        assert_eq!(opted_in_json["same_uid_opt_in"], true);
        let round_trip: Authorization = serde_json::from_value(opted_in_json).unwrap();
        assert!(round_trip.same_uid_opt_in);
        assert_ne!(round_trip.content_digest(), auth.content_digest());
    }
}
