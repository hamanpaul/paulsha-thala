//! T0 R3: fake external observations, never readiness decisions or job/gate results.
//!
//! `material` emits editable raw observations. `seed` persists only those observations through
//! normal store APIs in an already initialized disposable DB. Both preflight entry points must
//! still recompute their own result. The source marker is retained in discovery versions; these
//! observations are not T1/T2 evidence.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};
use thala_domain::agent::{
    DiscoveryRecord, DiscoverySignalKind, HarnessKind, LoginState, SkillSupport,
};
use thala_domain::authorization::AgentModel;
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::judgment_provider::JEV_ENDPOINT_HOST;
use thala_domain::release::SchemaRangeRecord;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::SnapshotBody;
use thala_domain::trial::EgressSampleRecord;

macro_rules! decode {
    ($value:expr) => {
        serde_json::from_value($value.clone()).map_err(|_| "觀測欄位格式錯誤".to_owned())
    };
}

pub const SOURCE: &str = "t0-fake-external-observations-not-t1-t2";

/// Generate raw observations for the T0 NoCopilot fixture. No RealJobResult is fabricated.
pub fn material(config: &Value, observed_unix_ms: u64) -> Result<Value, String> {
    let tiers: CapabilityTierSetRecord = decode!(field(config, "capability_tiers")?)?;
    let mut discovered = Vec::new();
    let mut available = Vec::new();
    let mut quotas = Vec::new();
    for (name, harness) in [("claude", HarnessKind::Claude), ("pi", HarnessKind::Pi)] {
        let models: Vec<_> = tiers
            .entries
            .iter()
            .filter(|entry| entry.agent_model.harness == name)
            .map(|entry| entry.agent_model.model.clone())
            .collect();
        if models.is_empty() {
            return Err("T0 tier 表須含 claude 與 pi 模型".into());
        }
        discovered.push(DiscoveryRecord {
            harness,
            cli_present: true,
            version: Some(SOURCE.into()),
            available_models: models.clone(),
            login: LoginState::LoggedIn,
            quota_readable: true,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: BTreeSet::from([
                DiscoverySignalKind::CliVersion,
                DiscoverySignalKind::LoginStatus,
                DiscoverySignalKind::FreeQuota,
            ]),
            observed_unix: observed_unix_ms / 1000,
            login_failure_valid_until_unix: None,
            unavailable_reason: None,
        });
        for model in models {
            let agent_model = AgentModel {
                harness: name.into(),
                model,
            };
            quotas.push(SubscriptionAvailability {
                subscription: format!("t0-fake-{name}"),
                agent_model: agent_model.clone(),
                weekly_remaining_pct: Some(100),
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: None,
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: Some(observed_unix_ms / 1000),
                valid_until_unix: Some(observed_unix_ms / 1000 + 300),
                weekly_observed_unix: Some(observed_unix_ms / 1000),
                five_hour_observed_unix: Some(observed_unix_ms / 1000),
            });
            available.push(agent_model);
        }
    }
    Ok(json!({
        "source": SOURCE, "observed_unix_ms": observed_unix_ms,
        "discovery": SnapshotBody::AgentCapability { available, discovered },
        "quotas": quotas, "tier_set": tiers,
        // Raw substitutes for external host measurements; the host collector still parses them.
        "host_observations": {
            "source": SOURCE, "disk_available_bytes": 200_u64 * 1024 * 1024 * 1024,
            "disk_guard_record": {"recorded_unix": observed_unix_ms / 1000, "exit_status": 0},
            "jobs_per_item_p90": 1, "tokens_per_job_p90": 80,
            "judgment_endpoint_strict": true, "judgment_uid_present": true,
            "judgment_proxy_uid_present": true, "judgment_proxy_running": true,
            "egress_events": [
                {"observed_unix_ms": observed_unix_ms, "remote_addr": "192.0.2.1:443"},
                {"observed_unix_ms": observed_unix_ms, "remote_addr": "192.0.2.1:443", "sni": JEV_ENDPOINT_HOST}
            ]
        },
        "egress_samples": [EgressSampleRecord {
            job: None, proto: "tcp".into(), socket_state: "LISTEN".into(),
            observed_unix_ms, remote_addr: "127.0.0.1:39443".into(),
            uid: Some(23014), local_addr: Some("127.0.0.1:39443".into()),
        }],
    }))
}

/// Persist raw inputs only. Parse the entire input before the first store write.
pub fn seed(db: &Path, input: &Value) -> Result<Value, String> {
    let keys = [
        "source",
        "observed_unix_ms",
        "discovery",
        "quotas",
        "tier_set",
        "egress_samples",
        "host_observations",
    ];
    let obj = input.as_object().ok_or("觀測素材須為 JSON object")?;
    if obj.keys().any(|key| !keys.contains(&key.as_str()))
        || obj.get("source").and_then(Value::as_str) != Some(SOURCE)
    {
        return Err("只接受有 T0 fake 來源標記的原始觀測；不可提供判定結果".into());
    }
    let now = field(input, "observed_unix_ms")?
        .as_u64()
        .ok_or("缺少觀測時間")?;
    let discovery: SnapshotBody = decode!(field(input, "discovery")?)?;
    let quotas: Vec<SubscriptionAvailability> = decode!(field(input, "quotas")?)?;
    let samples: Vec<EgressSampleRecord> = decode!(field(input, "egress_samples")?)?;
    let tiers: CapabilityTierSetRecord = decode!(field(input, "tier_set")?)?;
    let SnapshotBody::AgentCapability { discovered, .. } = &discovery else {
        return Err("只接受 discovery snapshot".into());
    };
    if discovered.iter().any(|record| {
        record.version.as_deref() != Some(SOURCE)
            || record.signals.contains(&DiscoverySignalKind::RealJobResult)
    }) || samples.iter().any(|sample| sample.job.is_some())
    {
        return Err("T0 J13 不可偽造 job 結果或 job attempt 證據".into());
    }
    let range = SchemaRangeRecord {
        readable_min: 6,
        readable_max: 6,
        writable_min: 6,
        writable_max: 6,
        migrates_to: None,
    };
    let connection =
        thala_store::connection::open_checked(db, &range, true).map_err(store_error)?;
    thala_store::write::record_capability_tier_set(&connection, &tiers, now / 1000)
        .map_err(store_error)?;
    thala_store::write::persist_discovery_batch(&connection, &discovery, None, now / 1000)
        .map_err(store_error)?;
    for quota in &quotas {
        thala_store::write::persist_discovery_batch(
            &connection,
            &discovery,
            Some(quota),
            now / 1000,
        )
        .map_err(store_error)?;
    }
    thala_store::write::record_egress_samples(&connection, &samples).map_err(store_error)?;
    drop(connection);
    readback(db)
}

/// Read-only test readback; no product outcome, freeze, cohort or audit result is written.
pub fn readback(db: &Path) -> Result<Value, String> {
    let connection = thala_store::connection::open_read_only(db).map_err(store_error)?;
    let (discovery, quotas) =
        thala_store::facts::load_runtime_agent_observations(&connection).map_err(store_error)?;
    Ok(json!({
        "source": SOURCE, "discovery": discovery, "quotas": quotas,
        "egress_samples": thala_store::facts::load_egress_samples(&connection).map_err(store_error)?,
        "tier_sets": thala_store::facts::load_capability_tier_sets(&connection).map_err(store_error)?,
        "freezes": thala_store::facts::load_measurement_freezes(&connection).map_err(store_error)?,
        "supersessions": thala_store::facts::load_measurement_freeze_supersessions(&connection).map_err(store_error)?,
        "witness_findings": thala_store::facts::mutation_audit_findings(&connection).map_err(store_error)?,
    }))
}

fn field<'a>(input: &'a Value, key: &str) -> Result<&'a Value, String> {
    input.get(key).ok_or_else(|| format!("缺少觀測欄位 {key}"))
}
fn store_error(_: thala_store::connection::StoreError) -> String {
    "T0 store API 失敗（不回顯輸入）".into()
}
