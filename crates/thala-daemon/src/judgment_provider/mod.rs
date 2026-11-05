//! M5 判斷提供者（規格 §10.3、§10.6）：`JudgmentProviderPort` trait 與 `build_provider_table` 單一註冊點。
//!
//! WP14-2：`JudgmentApiKey` 在 `key`。記憶體歸零 helper 在 `hardening`（編排者 WP14-0 裁決 9）。
//! WP14-3：外送與 shadow export 共用的 `outbound_secret_scan` 在 `scan`（裁決 10：`SecretScanContext`）。
//! WP14-4：`JudgmentProviderPort` 與 `ProviderTable` 骨架（路由與停用）。
//! WP14-5：`build_provider_table` 逐列解析。kind→實作的 match 只在該函式；Jev 臂在 WP14-9 改指 `JevProvider::new`。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use thala_domain::ids::Seq;
use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
use thala_domain::judgment_provider::{
    strict_endpoint_check, JudgmentCallDeferralReason, JudgmentCallOutcomeKind,
    JudgmentOutboundRecord, JudgmentProviderCallRecord, JudgmentProviderKind,
    JudgmentProviderRecord, JEV_ENDPOINT_HOST,
};
use thala_domain::projection::{DoctorEntry, DoctorKind};

use crate::config::DaemonConfig;

mod hardening;
#[allow(dead_code)]
mod jev;
mod key;
mod scan;

#[cfg(any(test, feature = "test-support"))]
pub mod fake;

/// 同步、阻塞、有界（規格 §4.11a）。只在 shadow worker 的每次呼叫專用執行緒內呼叫。
/// 實作應在 `deadline_ms`（另加 2 秒終止餘裕）內回傳、不 panic；錯誤記入呼叫紀錄，不寫 DB。
pub trait JudgmentProviderPort: Send + Sync {
    fn provider_id(&self) -> &str;
    fn kind(&self) -> JudgmentProviderKind;
    fn supports(&self, point: JudgmentPoint) -> bool;
    fn declared_qualification(&self, point: JudgmentPoint) -> Option<QualificationKey>;
    /// 回傳正規化後的回覆，以及本次嘗試的呼叫紀錄草稿。
    /// `recorded_seq` 由 store 填；shadow、provider、attempt、時間與 cost 由 worker 覆核。
    fn ask(
        &self,
        shadow: &str,
        body: &JudgmentOutboundRecord,
        attempt: u32,
        deadline_ms: u32,
    ) -> (JudgmentReply, JudgmentProviderCallRecord);
}

/// `provider_id` → 實作與設定列、決策點 → `provider_id`，以及未註冊列 `(provider_id, 原因類別)`。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct ProviderTable {
    ports: BTreeMap<String, Arc<dyn JudgmentProviderPort>>,
    records: BTreeMap<String, JudgmentProviderRecord>,
    routes: BTreeMap<JudgmentPoint, String>,
    unregistered: Vec<(String, &'static str)>,
    /// WP14-11 放棄執行緒門檻達到後停用；與「設定列未註冊」分開記。
    disabled: BTreeSet<String>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ProviderTable {
    /// 測試直接放入 fake provider。未出現在 `entries` 的路由目標視為未註冊。
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn for_test(
        entries: Vec<(Arc<dyn JudgmentProviderPort>, JudgmentProviderRecord)>,
        routes: BTreeMap<JudgmentPoint, String>,
    ) -> Self {
        let mut ports = BTreeMap::new();
        let mut records = BTreeMap::new();
        for (port, record) in entries {
            debug_assert_eq!(port.provider_id(), record.provider_id);
            let id = record.provider_id.clone();
            ports.insert(id.clone(), port);
            records.insert(id, record);
        }
        Self {
            ports,
            records,
            routes,
            unregistered: Vec::new(),
            disabled: BTreeSet::new(),
        }
    }

    /// 無路由 → [`JudgmentCallDeferralReason::Disabled`]。
    /// 路由指向未註冊列，或 provider 已停用 → [`JudgmentCallDeferralReason::ProviderNotRegistered`]
    /// （§10.5 第 4 點：放棄執行緒達到門檻後的延後原因，不是 `Disabled`）。
    pub(crate) fn route(
        &self,
        point: JudgmentPoint,
    ) -> Result<(&dyn JudgmentProviderPort, &JudgmentProviderRecord), JudgmentCallDeferralReason>
    {
        let Some(provider_id) = self.routes.get(&point) else {
            return Err(JudgmentCallDeferralReason::Disabled);
        };
        if self.disabled.contains(provider_id) {
            return Err(JudgmentCallDeferralReason::ProviderNotRegistered);
        }
        match (self.ports.get(provider_id), self.records.get(provider_id)) {
            (Some(port), Some(record)) => Ok((port.as_ref(), record)),
            _ => Err(JudgmentCallDeferralReason::ProviderNotRegistered),
        }
    }

    /// 停用 provider，直到程序重啟。之後 `route` 回 `ProviderNotRegistered`。
    pub(crate) fn disable(&mut self, provider_id: &str) {
        self.disabled.insert(provider_id.to_owned());
    }

    /// 每個未註冊列一筆。訊息只含 `provider_id` 與原因類別，不含設定值。
    pub(crate) fn doctor_entries(&self) -> Vec<DoctorEntry> {
        self.unregistered
            .iter()
            .map(|(provider_id, category)| DoctorEntry {
                kind: DoctorKind::JudgmentProviderDegraded,
                claim: None,
                job: None,
                detail: format!("judgment provider {provider_id} 未註冊（{category}）"),
            })
            .collect()
    }
}

/// 逐列解析 `judgment_providers`（§4.11a、§10.5 第 6 點、I-JP5）。
/// 壞列只停用該列並留下 doctor；不回錯、不 panic，daemon 照常啟動。
/// 字串 `unlimited` 在反序列化前映成 `Some(u64::MAX)`（裁決 3）。kind→實作的 match 只在這裡。
#[cfg_attr(not(any(test, feature = "test-support")), allow(dead_code))]
pub(crate) fn build_provider_table(config: &DaemonConfig) -> ProviderTable {
    let jev_ctor: fn(JudgmentProviderRecord, &DaemonConfig) -> Arc<dyn JudgmentProviderPort> =
        configured_jev_port;
    let mut seen = BTreeSet::new();
    let mut ports = BTreeMap::new();
    let mut records = BTreeMap::new();
    let mut unregistered = Vec::new();
    for raw in &config.judgment_providers {
        let raw_id = valid_provider_id(raw);
        match parsed_provider(raw) {
            Ok(record) => {
                if !seen.insert(record.provider_id.clone()) {
                    unregistered.push((record.provider_id, "duplicate_provider_id"));
                    continue;
                }
                // WP14-9 只改這條臂，改指 `JevProvider::new`。
                #[allow(clippy::single_match)]
                let port = match record.kind {
                    JudgmentProviderKind::Jev => jev_ctor(record.clone(), config),
                };
                let id = record.provider_id.clone();
                ports.insert(id.clone(), port);
                records.insert(id, record);
            }
            Err((provider_id, category)) => {
                if let Some(id) = raw_id {
                    seen.insert(id);
                }
                unregistered.push((provider_id, category));
            }
        }
    }
    ProviderTable {
        ports,
        records,
        routes: config.shadow_routes.clone(),
        unregistered,
        disabled: BTreeSet::new(),
    }
}

/// 測試輔助（test-support）：在 crate 外驗證 `build_provider_table` 的 `doctor_entries`，
/// 避免把 `pub(crate)` 的 [`ProviderTable`] 暴露為 `pub struct`。
#[cfg(feature = "test-support")]
pub fn build_provider_table_doctors_for_test(config: &DaemonConfig) -> Vec<DoctorEntry> {
    build_provider_table(config).doctor_entries()
}

/// 測試輔助（test-support）：在 crate 外驗證 `build_provider_table` 後對指定決策點的 `route` 結果。
#[cfg(feature = "test-support")]
pub fn build_provider_table_route_for_test(
    config: &DaemonConfig,
    point: JudgmentPoint,
) -> Result<(Arc<dyn JudgmentProviderPort>, JudgmentProviderRecord), JudgmentCallDeferralReason> {
    let table = build_provider_table(config);
    let (routed_port, routed_record) = table.route(point)?;
    let port = Arc::clone(
        table
            .ports
            .get(routed_port.provider_id())
            .expect("routed provider must exist in ports"),
    );
    Ok((port, routed_record.clone()))
}

fn parsed_provider(raw: &Value) -> Result<JudgmentProviderRecord, (String, &'static str)> {
    let mut row = raw.clone();
    if let Some(object) = row.as_object_mut() {
        let unlimited = object
            .get("monthly_cost_cap_micros")
            .and_then(Value::as_str)
            == Some("unlimited");
        if unlimited {
            object.insert("monthly_cost_cap_micros".to_owned(), Value::from(u64::MAX));
        }
    }
    let provider_id = provider_id_label(&row);
    let record: JudgmentProviderRecord =
        serde_json::from_value(row).map_err(|_| (provider_id, "deserialize"))?;
    if !is_safe_provider_id(&record.provider_id) {
        return Err(("unknown".to_owned(), "provider_id"));
    }
    if let Some(url) = &record.endpoint_url {
        if strict_endpoint_check(record.kind, url).is_err() {
            return Err((record.provider_id, "endpoint"));
        }
    }
    if record.monthly_cost_cap_micros.unwrap_or(0) == 0 {
        return Err((record.provider_id, "monthly_cost_cap"));
    }
    if !credential_file_allowed(&record.credential_file) {
        return Err((record.provider_id, "credential_file"));
    }
    if record.timeout_ms > 60_000 {
        return Err((record.provider_id, "timeout_ms"));
    }
    if !(1..=4).contains(&record.max_attempts) {
        return Err((record.provider_id, "max_attempts"));
    }
    Ok(record)
}

fn valid_provider_id(row: &Value) -> Option<String> {
    row.get("provider_id")
        .and_then(Value::as_str)
        .filter(|id| is_safe_provider_id(id))
        .map(str::to_owned)
}

fn provider_id_label(row: &Value) -> String {
    valid_provider_id(row).unwrap_or_else(|| "unknown".to_owned())
}

fn is_safe_provider_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// 相對路徑、不含 `..`、不以 `/` 起首。`Path::is_absolute` 與磁碟機前綴檢查一併擋 Windows 絕對路徑。
fn credential_file_allowed(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && !Path::new(path).is_absolute()
        && !path.contains("..")
}

/// Jev 實作尚未落地（WP14-9）。此函式只把已通過檢查的列包成 trait 物件。
fn configured_jev_port(
    record: JudgmentProviderRecord,
    _config: &DaemonConfig,
) -> Arc<dyn JudgmentProviderPort> {
    Arc::new(ConfiguredJevPort { record })
}

struct ConfiguredJevPort {
    record: JudgmentProviderRecord,
}

impl JudgmentProviderPort for ConfiguredJevPort {
    fn provider_id(&self) -> &str {
        &self.record.provider_id
    }

    fn kind(&self) -> JudgmentProviderKind {
        self.record.kind
    }

    fn supports(&self, point: JudgmentPoint) -> bool {
        self.record.points.contains(&point)
    }

    fn declared_qualification(&self, point: JudgmentPoint) -> Option<QualificationKey> {
        self.supports(point)
            .then(|| self.record.qualification.clone())
    }

    fn ask(
        &self,
        shadow: &str,
        _body: &JudgmentOutboundRecord,
        attempt: u32,
        _deadline_ms: u32,
    ) -> (JudgmentReply, JudgmentProviderCallRecord) {
        (
            JudgmentReply::Unavailable,
            JudgmentProviderCallRecord {
                call_id: format!("jpc-{attempt}"),
                provider_id: self.record.provider_id.clone(),
                kind: self.kind(),
                shadow: shadow.to_owned(),
                attempt,
                outcome: JudgmentCallOutcomeKind::Unavailable,
                http_status: None,
                started_unix_ms: 0,
                finished_unix_ms: 0,
                local_addr: None,
                proxy_event: None,
                endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
                model: self.record.model.clone(),
                input_tokens: None,
                output_tokens: None,
                cost_micros: 0,
                cost_estimated: false,
                deferral: None,
                recorded_seq: Seq(0),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use thala_domain::ids::Seq;
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
    use thala_domain::judgment_provider::{
        JudgmentCallDeferralReason, JudgmentCallOutcomeKind, JudgmentOutboundRecord,
        JudgmentProviderCallRecord, JudgmentProviderKind, JudgmentProviderRecord,
        JEV_ENDPOINT_HOST,
    };

    use super::{JudgmentProviderPort, ProviderTable};

    struct FakeProvider {
        id: &'static str,
        qualification: QualificationKey,
    }

    impl JudgmentProviderPort for FakeProvider {
        fn provider_id(&self) -> &str {
            self.id
        }

        fn kind(&self) -> JudgmentProviderKind {
            JudgmentProviderKind::Jev
        }

        fn supports(&self, point: JudgmentPoint) -> bool {
            point == JudgmentPoint::AgentModelSelection
        }

        fn declared_qualification(&self, point: JudgmentPoint) -> Option<QualificationKey> {
            self.supports(point).then(|| self.qualification.clone())
        }

        fn ask(
            &self,
            shadow: &str,
            _body: &JudgmentOutboundRecord,
            attempt: u32,
            _deadline_ms: u32,
        ) -> (JudgmentReply, JudgmentProviderCallRecord) {
            (
                JudgmentReply::Unavailable,
                JudgmentProviderCallRecord {
                    call_id: format!("jpc-{attempt}"),
                    provider_id: self.id.to_owned(),
                    kind: self.kind(),
                    shadow: shadow.to_owned(),
                    attempt,
                    outcome: JudgmentCallOutcomeKind::Unavailable,
                    http_status: None,
                    started_unix_ms: 0,
                    finished_unix_ms: 0,
                    local_addr: None,
                    proxy_event: None,
                    endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
                    model: "jev-latest".to_owned(),
                    input_tokens: None,
                    output_tokens: None,
                    cost_micros: 0,
                    cost_estimated: false,
                    deferral: None,
                    recorded_seq: Seq(0),
                },
            )
        }
    }

    fn qualification() -> QualificationKey {
        QualificationKey {
            model_rev: "jev-latest".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "thala".into(),
            dataset_rev: "d1".into(),
        }
    }

    fn record(provider_id: &str) -> JudgmentProviderRecord {
        let mut points = std::collections::BTreeSet::new();
        points.insert(JudgmentPoint::AgentModelSelection);
        JudgmentProviderRecord {
            provider_id: provider_id.to_owned(),
            kind: JudgmentProviderKind::Jev,
            endpoint_url: None,
            model: "jev-latest".to_owned(),
            qualification: qualification(),
            question_revision: "q1".to_owned(),
            credential_file: "jev/key".to_owned(),
            points,
            timeout_ms: 20_000,
            connect_timeout_ms: 5_000,
            max_attempts: 2,
            max_calls_per_hour: 120,
            monthly_cost_cap_micros: Some(5_000_000),
            per_call_upper_bound_micros: 20_000,
        }
    }

    #[test]
    fn m5_wp14_table_route_deferral_reasons() {
        let qualification = qualification();
        let port: Arc<dyn JudgmentProviderPort> = Arc::new(FakeProvider {
            id: "jev",
            qualification: qualification.clone(),
        });
        let mut routes = BTreeMap::new();
        routes.insert(JudgmentPoint::AgentModelSelection, "jev".to_owned());
        routes.insert(JudgmentPoint::SizingAndUsageForecast, "missing".to_owned());
        let mut table = ProviderTable::for_test(vec![(port, record("jev"))], routes);

        assert_eq!(
            table
                .route(JudgmentPoint::CostControlOptionEvaluation)
                .err(),
            Some(JudgmentCallDeferralReason::Disabled)
        );
        assert_eq!(
            table.route(JudgmentPoint::SizingAndUsageForecast).err(),
            Some(JudgmentCallDeferralReason::ProviderNotRegistered)
        );

        let (routed, routed_record) = table
            .route(JudgmentPoint::AgentModelSelection)
            .expect("registered provider");
        assert_eq!(routed.provider_id(), "jev");
        assert_eq!(routed.kind(), JudgmentProviderKind::Jev);
        assert!(routed.supports(JudgmentPoint::AgentModelSelection));
        assert_eq!(
            routed.declared_qualification(JudgmentPoint::AgentModelSelection),
            Some(qualification)
        );
        assert_eq!(routed_record.provider_id, "jev");

        table.disable("jev");
        assert_eq!(
            table.route(JudgmentPoint::AgentModelSelection).err(),
            Some(JudgmentCallDeferralReason::ProviderNotRegistered)
        );
    }

    #[test]
    fn m5_wp14_build_provider_table_tolerates_bad_rows_and_preserves_first_duplicate() {
        use serde_json::json;
        use thala_domain::projection::DoctorKind;

        let root = tempfile::tempdir().expect("tempdir");
        let paths =
            crate::config::runtime_paths_from(&root.path().join("home"), &root.path().join("data"));
        let row = |id: &str| {
            json!({
                "provider_id": id,
                "kind": "jev",
                "model": "jev-latest",
                "qualification": {
                    "model_rev": "jev-latest",
                    "criteria_rev": "c1",
                    "schema_rev": "s1",
                    "domain": "thala",
                    "dataset_rev": "d1"
                },
                "question_revision": "q1",
                "credential_file": "jev/key",
                "points": ["agent_model_selection"],
                "timeout_ms": 20_000,
                "connect_timeout_ms": 5_000,
                "max_attempts": 2,
                "max_calls_per_hour": 120,
                "monthly_cost_cap_micros": 5_000_000,
                "per_call_upper_bound_micros": 20_000
            })
        };
        let mut unlim = row("jev-unlim");
        unlim["monthly_cost_cap_micros"] = json!("unlimited");
        let mut zero = row("jev-zero");
        zero["monthly_cost_cap_micros"] = json!(0);

        let config: crate::config::DaemonConfig = serde_json::from_value(json!({
            "paths": paths,
            "repo_dir": root.path().join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 3600,
            "tick_interval_ms": 100,
            "worktree_capacity": 2,
            "job_git_identity": ["Test Agent", "agent@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "judgment_providers": [row("jev-ok"), unlim, zero, row("jev-ok")],
            "shadow_routes": {
                "agent_model_selection": "jev-ok",
                "sizing_and_usage_forecast": "jev-unlim",
                "cost_control_option_evaluation": "jev-zero"
            }
        }))
        .expect("config");

        let mut table = super::build_provider_table(&config);
        let doctors = table.doctor_entries();
        assert_eq!(doctors.len(), 2);
        assert!(doctors
            .iter()
            .all(|d| d.kind == DoctorKind::JudgmentProviderDegraded));
        assert!(table.route(JudgmentPoint::AgentModelSelection).is_ok());
        let (_port, unlim_rec) = table
            .route(JudgmentPoint::SizingAndUsageForecast)
            .expect("unlimited registered");
        assert_eq!(unlim_rec.monthly_cost_cap_micros, Some(u64::MAX));
        assert_eq!(
            table
                .route(JudgmentPoint::CostControlOptionEvaluation)
                .err(),
            Some(JudgmentCallDeferralReason::ProviderNotRegistered)
        );
        table.disable("jev-ok");
        assert_eq!(
            table.route(JudgmentPoint::AgentModelSelection).err(),
            Some(JudgmentCallDeferralReason::ProviderNotRegistered)
        );
    }
}
