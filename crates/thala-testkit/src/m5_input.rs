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

/// NoCopilot 試跑 fixture：明示排除 Copilot，tier 與角色名單保持同源。
pub fn no_copilot_trial() -> MeasurementInputRecord {
    let mut input = legacy_trial();
    input.builders.retain(|m| m.harness != "copilot");
    input.required_routes.retain(|m| m.harness != "copilot");
    input
        .tier_set
        .entries
        .retain(|e| e.agent_model.harness != "copilot");
    input.tier_set.revision = "no-copilot-fixture".into();
    input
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

/// WP16／ISO 的 ClaimFactsBuilder 角色；使用者模型資料不由此產生。
pub fn basic_claim() -> MeasurementInputRecord {
    let mut input = claim_builder();
    input.builders.retain(|m| m.harness != "pi");
    input.required_routes.retain(|m| m.harness != "pi");
    input
        .tier_set
        .entries
        .retain(|e| e.agent_model.harness != "pi");
    input.tier_set.revision = "basic-claim-fixture".into();
    input
}

pub fn attach_basic_claim(freeze: &mut MeasurementFreezeRecord) {
    use thala_domain::agent::HarnessKind;
    use thala_domain::trial::{EnvelopeLimitKind, HarnessEnvelopeRecord};
    let input = basic_claim();
    freeze.envelope.per_harness = vec![
        HarnessEnvelopeRecord {
            harness: HarnessKind::Codex,
            model: Some("gpt-6-luna".into()),
            profile: None,
            limit: EnvelopeLimitKind::Requests(100_000),
            share_basis_points: None,
        },
        HarnessEnvelopeRecord {
            harness: HarnessKind::Claude,
            model: Some("haiku".into()),
            profile: None,
            limit: EnvelopeLimitKind::KiloTokens(100_000),
            share_basis_points: None,
        },
    ];
    freeze
        .envelope
        .claude_kilo_tokens_per_basis_point
        .insert(model("claude", "haiku"), 1000);
    attach(freeze, input);
}

/// 既有 fixture 先 seed、後安裝時，明確新增綁定版本；原始／非法資料測試不呼叫此 helper。
pub fn bind_seeded_claims(connection: &rusqlite::Connection, freeze: &MeasurementFreezeRecord) {
    let rows=connection.prepare("SELECT a.claim_id,a.version,a.content_json FROM authorization a JOIN claims c ON c.claim_id=a.claim_id WHERE c.closure_kind IS NULL AND a.version=(SELECT max(version) FROM authorization WHERE claim_id=a.claim_id)").unwrap()
        .query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,u32>(1)?,r.get::<_,String>(2)?))).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
    for (claim, version, raw) in rows {
        let mut authorization: thala_domain::authorization::Authorization =
            serde_json::from_str(&raw).unwrap();
        if authorization.measurement_freeze == Some(freeze.freeze_digest) {
            continue;
        }
        assert!(
            authorization.allowed_agent_models.iter().all(|m| freeze
                .measurement_input
                .as_ref()
                .unwrap()
                .required_routes
                .contains(m)),
            "fixture requires explicit role declarations"
        );
        authorization.version = version + 1;
        authorization.measurement_freeze = Some(freeze.freeze_digest);
        thala_store::write::insert_authorization_version(
            connection,
            &claim.into(),
            version + 1,
            &authorization,
        )
        .unwrap();
    }
}
