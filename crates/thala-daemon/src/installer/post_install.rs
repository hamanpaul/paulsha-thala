//! 安裝後驗證：把實測值與凍結設定的預期值逐項比較（純函式）。
use super::cortex::PostInstallExpectationRecord;
use crate::cli_m4::post_install_facts::PostInstallFactsRecord;
use crate::installer::{InstallTargetPort, InstallerError};

/// 不符時最多列出的物件庫違規筆數。
const MAX_LISTED_VIOLATIONS: usize = 5;

/// 回傳全部不符項；空清單代表通過。每項寫明項目、預期值與實測值。
pub fn judge_post_install(
    expected: &PostInstallExpectationRecord,
    facts: &PostInstallFactsRecord,
) -> Vec<String> {
    let mut out = Vec::new();
    let gate = &facts.integration_gate;
    if gate.target_branch != expected.target_branch {
        out.push(format!(
            "integration_gate.target_branch：預期 {}，實測 {}",
            expected.target_branch, gate.target_branch
        ));
    }
    if gate.id != "integration" {
        out.push(format!(
            "integration_gate.id：預期 integration，實測 {}",
            gate.id
        ));
    }
    if gate.revision != expected.integration_gate_revision {
        out.push(format!(
            "integration_gate.revision：預期 {}，實測 {}",
            expected.integration_gate_revision, gate.revision
        ));
    }
    if !gate.ship_required {
        out.push("integration_gate.ship_required：預期 true，實測 false".to_owned());
    }
    if facts.gate_timeout_secs != expected.gate_timeout_secs {
        out.push(format!(
            "gate_timeout_secs：預期 {}，實測 {}",
            expected.gate_timeout_secs, facts.gate_timeout_secs
        ));
    }
    let parallelism = &facts.agent_parallelism;
    if parallelism.cargo_build_jobs != expected.agent_parallelism {
        out.push(format!(
            "agent_parallelism.cargo_build_jobs：預期 {}，實測 {}",
            expected.agent_parallelism, parallelism.cargo_build_jobs
        ));
    }
    if parallelism.rust_test_threads != expected.agent_parallelism {
        out.push(format!(
            "agent_parallelism.rust_test_threads：預期 {}，實測 {}",
            expected.agent_parallelism, parallelism.rust_test_threads
        ));
    }
    let store = &facts.object_store;
    if store.violation_count != 0 {
        let listed: Vec<String> = store
            .violations
            .iter()
            .take(MAX_LISTED_VIOLATIONS)
            .map(|v| format!("{}（{}）", v.path, v.reason))
            .collect();
        out.push(format!(
            "object_store.violation_count：預期 0，實測 {}；前 {} 筆：{}",
            store.violation_count,
            listed.len(),
            listed.join("、")
        ));
    }
    out
}

/// 讀一次實測值並與預期值比較；不符時以 Adapter 錯誤回報全部不符項（以「；」相接）。
/// 成功時回傳實測值的單行 JSON。預期值以純量傳入，讓 host.rs 不必依賴本模組的型別。
pub fn check_facts(
    target: &dyn InstallTargetPort,
    target_branch: &str,
    integration_gate_revision: u32,
    gate_timeout_secs: u64,
    agent_parallelism: u32,
) -> Result<String, InstallerError> {
    let expected = PostInstallExpectationRecord {
        target_branch: target_branch.to_owned(),
        integration_gate_revision,
        gate_timeout_secs,
        agent_parallelism,
    };
    let facts = target.post_install_facts(target_branch)?;
    let mismatches = judge_post_install(&expected, &facts);
    if !mismatches.is_empty() {
        return Err(InstallerError::Adapter(mismatches.join("；")));
    }
    serde_json::to_string(&facts).map_err(|e| InstallerError::Adapter(e.to_string()))
}
