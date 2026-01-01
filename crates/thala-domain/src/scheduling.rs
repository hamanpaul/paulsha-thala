//! M6 WP-B0：版本化調度策略資料（設計 `docs/m6-design/wp-b0-dynamic-scheduling.md` §3.1）。
//!
//! 只定義資料、解析、確定性 digest 與驗證；尚未接到選模。
//! 角色下限依 owner 2026-12-05 裁決：planner 至少 tier3、builder 至少 tier1，
//! reviewer 的下限必須嚴格高於 builder 的下限（沿用 reviewer 嚴格高於 builder 的規則）。

use crate::authorization::AgentModel;
use crate::capability::{CapabilityEvidenceKind, CapabilityTierKind};
use crate::digest::Digest;
use crate::persona::Persona;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEDULING_SCHEMA_VERSION: u32 = 1;
/// owner 裁決：planner 下限。
pub const PLANNER_FLOOR: CapabilityTierKind = CapabilityTierKind::Tier3;
/// owner 裁決：builder 下限。
pub const BUILDER_FLOOR: CapabilityTierKind = CapabilityTierKind::Tier1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingModelRecord {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub evidence_source: CapabilityEvidenceKind,
    pub evidence_revision: String,
    pub personas: Vec<Persona>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleMinTierRecord {
    pub planner: CapabilityTierKind,
    pub builder: CapabilityTierKind,
    pub reviewer: CapabilityTierKind,
}

/// 同 tier 且同樣合格時的規則（設計 §6）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SameTierOrderKind {
    HigherRemainingFirst,
    LeastRecentlySelectedFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierOrderPerRoleRecord {
    pub planner: Vec<CapabilityTierKind>,
    pub builder: Vec<CapabilityTierKind>,
    pub reviewer: Vec<CapabilityTierKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingProfileRecord {
    pub tier_order_per_role: TierOrderPerRoleRecord,
    pub same_tier_order: SameTierOrderKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingProfilesRecord {
    pub fast: SchedulingProfileRecord,
    pub balanced: SchedulingProfileRecord,
    pub stable: SchedulingProfileRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyRuleRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_gte_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_within_secs: Option<u64>,
    pub slots: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionPolicyRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_used_pct: Option<u8>,
    #[serde(default)]
    pub concurrency_rules: Vec<ConcurrencyRuleRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileNameKind {
    Fast,
    Balanced,
    Stable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingPolicyRecord {
    pub schema_version: u32,
    pub revision: String,
    pub models: Vec<SchedulingModelRecord>,
    pub role_min_tier: RoleMinTierRecord,
    pub profiles: SchedulingProfilesRecord,
    pub subscriptions: BTreeMap<String, SubscriptionPolicyRecord>,
    pub active_profile: ProfileNameKind,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchedulingPolicyError {
    #[error("調度策略解析失敗：{0}")]
    Parse(String),
    #[error("調度策略不合法：{0}")]
    Invalid(String),
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, SchedulingPolicyError> {
    Err(SchedulingPolicyError::Invalid(msg.into()))
}

impl SchedulingPolicyRecord {
    /// 解析並驗證；任何非法資料都回錯誤。
    pub fn parse(json: &str) -> Result<Self, SchedulingPolicyError> {
        let policy: Self =
            serde_json::from_str(json).map_err(|e| SchedulingPolicyError::Parse(e.to_string()))?;
        policy.validate()?;
        Ok(policy)
    }

    /// 內容的確定性 digest（canonical JSON 的 SHA-256）。
    pub fn digest(&self) -> Digest {
        Digest::of(self)
    }

    pub fn active(&self) -> &SchedulingProfileRecord {
        match self.active_profile {
            ProfileNameKind::Fast => &self.profiles.fast,
            ProfileNameKind::Balanced => &self.profiles.balanced,
            ProfileNameKind::Stable => &self.profiles.stable,
        }
    }

    pub fn validate(&self) -> Result<(), SchedulingPolicyError> {
        if self.schema_version != SCHEDULING_SCHEMA_VERSION {
            return invalid(format!("schema_version 必須為 {SCHEDULING_SCHEMA_VERSION}"));
        }
        if self.revision.trim().is_empty() {
            return invalid("revision 不得為空");
        }
        if self.models.is_empty() {
            return invalid("models 不得為空");
        }
        let mut seen = BTreeSet::new();
        for m in &self.models {
            if m.agent_model.harness.trim().is_empty() || m.agent_model.model.trim().is_empty() {
                return invalid("模型的 harness 與 model 不得為空");
            }
            if !seen.insert(&m.agent_model) {
                return invalid(format!(
                    "模型重複：{}/{}",
                    m.agent_model.harness, m.agent_model.model
                ));
            }
            if m.evidence_revision.trim().is_empty() {
                return invalid(format!("模型 {} 缺少能力證據版本", m.agent_model.model));
            }
            if m.personas.is_empty() {
                return invalid(format!("模型 {} 未指定角色", m.agent_model.model));
            }
            let unique: BTreeSet<_> = m.personas.iter().collect();
            if unique.len() != m.personas.len() {
                return invalid(format!("模型 {} 的角色重複", m.agent_model.model));
            }
        }
        let r = &self.role_min_tier;
        if r.planner < PLANNER_FLOOR {
            return invalid("planner 最低 tier 不得低於 tier3（owner 裁決）");
        }
        if r.builder < BUILDER_FLOOR {
            return invalid("builder 最低 tier 不得低於 tier1（owner 裁決）");
        }
        if r.reviewer <= r.builder {
            return invalid("reviewer 最低 tier 必須嚴格高於 builder");
        }
        for (name, p) in [
            ("fast", &self.profiles.fast),
            ("balanced", &self.profiles.balanced),
            ("stable", &self.profiles.stable),
        ] {
            for (role, order) in [
                ("planner", &p.tier_order_per_role.planner),
                ("builder", &p.tier_order_per_role.builder),
                ("reviewer", &p.tier_order_per_role.reviewer),
            ] {
                if order.is_empty() {
                    return invalid(format!("profile {name} 的 {role} tier 順序不得為空"));
                }
                let unique: BTreeSet<_> = order.iter().collect();
                if unique.len() != order.len() {
                    return invalid(format!("profile {name} 的 {role} tier 順序有重複"));
                }
            }
        }
        for (name, s) in &self.subscriptions {
            if name.trim().is_empty() {
                return invalid("訂閱名稱不得為空");
            }
            if let Some(p) = s.max_used_pct {
                if p == 0 || p > 100 {
                    return invalid(format!("訂閱 {name} 的 max_used_pct 須在 1..=100"));
                }
            }
            for rule in &s.concurrency_rules {
                if rule.slots == 0 {
                    return invalid(format!("訂閱 {name} 的並行格數須大於 0"));
                }
                if rule.remaining_gte_pct.is_some_and(|p| p > 100) {
                    return invalid(format!("訂閱 {name} 的 remaining_gte_pct 不得大於 100"));
                }
                if rule.remaining_gte_pct.is_none() && rule.expires_within_secs.is_none() {
                    return invalid(format!("訂閱 {name} 的並行規則至少要有一個條件"));
                }
            }
        }
        Ok(())
    }
}
