//! 明示角色的量測 fixture 工廠；不從 envelope、模型短字串或 tier 高低推回角色。
use thala_domain::authorization::AgentModel;
use thala_domain::capability::{
    CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
};
use thala_domain::digest::Digest;
use thala_domain::measurement::{freeze_digest, MeasurementFreezeRecord, MeasurementInputRecord};

pub fn attach(freeze: &mut MeasurementFreezeRecord, input: MeasurementInputRecord) {
    input.validate().expect("explicit fixture input");
    freeze.tier_set_revision = input.tier_set.revision.clone();
    freeze.tier_set_digest = Digest::of(&input.tier_set.entries);
    freeze.measurement_input = Some(input);
    freeze.freeze_digest = freeze_digest(freeze);
}

pub fn model(harness: &str, model: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: model.into(),
    }
}

/// 舊四模型試跑 fixture。這是測試資料，與產品預設及本輪正式五模型獨立。
pub fn legacy_trial() -> MeasurementInputRecord {
    use CapabilityTierKind::{Tier1, Tier2, Tier3};
    let roles = [
        ("claude", "claude-haiku-5-5", Tier1),
        ("copilot", "mai-code-1.1-flash", Tier1),
        ("pi", "gemini-4-argon", Tier2),
        ("claude", "claude-sonnet-5-5", Tier3),
    ];
    let entries = roles
        .iter()
        .map(|(h, m, t)| ModelCapabilityRecord {
            agent_model: model(h, m),
            tier: *t,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "m5-owner-63".into(),
        })
        .collect();
    MeasurementInputRecord::new(
        CapabilityTierSetRecord {
            revision: "m5-owner-63".into(),
            entries,
        },
        vec![
            model("claude", "claude-haiku-5-5"),
            model("claude", "claude-sonnet-5-5"),
        ],
        vec![
            model("claude", "claude-haiku-5-5"),
            model("copilot", "mai-code-1.1-flash"),
            model("pi", "gemini-4-argon"),
        ],
        vec![
            model("pi", "gemini-4-argon"),
            model("claude", "claude-sonnet-5-5"),
        ],
    )
    .unwrap()
}

/// store／report 原有 ClaimFactsBuilder 使用的兩個角色，加上明示的用量模型。
pub fn claim_builder() -> MeasurementInputRecord {
    use CapabilityTierKind::{Tier1, Tier3};
    let builder = model("codex", "gpt-6-luna");
    let reviewer = model("claude", "haiku");
    let pi = model("pi", "gemini-4-argon");
    let entries = [
        (builder.clone(), Tier1),
        (reviewer.clone(), Tier3),
        (pi.clone(), Tier1),
    ]
    .into_iter()
    .map(|(agent_model, tier)| ModelCapabilityRecord {
        agent_model,
        tier,
        evidence_source: CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "fixture".into(),
    })
    .collect();
    MeasurementInputRecord::new(
        CapabilityTierSetRecord {
            revision: "fixture".into(),
            entries,
        },
        vec![builder.clone()],
        vec![builder, pi],
        vec![reviewer],
    )
    .unwrap()
}

/// F-F10-DATA-REGEN：本輪五模型；第二包只替換 Claude builder 的資料。
pub fn anthropic_trial(claude_builder: &str) -> MeasurementInputRecord {
    use CapabilityTierKind::{Tier1, Tier3};
    let planners = vec![
        model("claude", claude_builder),
        model("claude", "claude-sonnet-5-5"),
    ];
    let builders = vec![
        model("claude", claude_builder),
        model("copilot", "mai-code-1.1-flash"),
        model("pi", "claude-haiku-5-5"),
    ];
    let reviewers = vec![
        model("claude", "claude-sonnet-5-5"),
        model("pi", "claude-sonnet-5-5"),
    ];
    let entries = builders
        .iter()
        .map(|m| (m, Tier1))
        .chain(reviewers.iter().map(|m| (m, Tier3)))
        .map(|(m, tier)| ModelCapabilityRecord {
            agent_model: m.clone(),
            tier,
            evidence_source: CapabilityEvidenceKind::OwnerAssignment,
            evidence_revision: "f10-fixture".into(),
        })
        .collect();
    MeasurementInputRecord::new(
        CapabilityTierSetRecord {
            revision: format!("fixture-{claude_builder}"),
            entries,
        },
        planners,
        builders,
        reviewers,
    )
    .unwrap()
}
