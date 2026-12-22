//! 第 15 步交接 marker（WP-E1 第 3 卡）：寫入條件、續跑與刪除前核對。
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub(super) const IMAGE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
pub(super) const BINARY: &str = "2222222222222222222222222222222222222222222222222222222222222222";
pub(super) const CONDITIONS: [&str; 8] = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"];

/// 寫齊八項證據與清單；X13 的 artifact_sha256 為 `artifact`。
pub(super) fn write_evidence_for(state: &Path, artifact: &str, skip: &[&str]) {
    fs::create_dir_all(state.join("evidence")).unwrap();
    let mut entries = Vec::new();
    for condition in CONDITIONS {
        if skip.contains(&condition) {
            continue;
        }
        let body = format!("synthetic evidence {condition}");
        let relative = format!("evidence/{condition}.txt");
        fs::write(state.join(&relative), &body).unwrap();
        let mut entry = serde_json::json!({
            "condition": condition,
            "evidence_path": relative,
            "sha256": format!("{:x}", Sha256::digest(body.as_bytes())),
            "registrant": "test",
            "recorded_at": "2026-12-22T00:00:00Z",
        });
        if condition == "X13" {
            entry["artifact_sha256"] = serde_json::json!(artifact);
        }
        entries.push(entry);
    }
    fs::write(
        state.join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version": 1, "entries": entries})).unwrap(),
    )
    .unwrap();
}

pub(super) fn write_evidence(state: &Path) {
    write_evidence_for(state, IMAGE, &[]);
}

/// 建立 `<runtimes>/<build>/` 與指向它的 `current`。
pub(super) fn write_runtime_current(runtimes: &Path, image: &str, binary: &str) {
    let build = runtimes.join("build-1");
    fs::create_dir_all(build.join("thala/builtin-release")).unwrap();
    fs::write(
        build.join("export.json"),
        serde_json::to_vec(&serde_json::json!({"Id": format!("sha256:{image}")})).unwrap(),
    )
    .unwrap();
    fs::write(
        build.join("thala/builtin-release/manifest.json"),
        serde_json::to_vec(&serde_json::json!({"binary_sha256": binary})).unwrap(),
    )
    .unwrap();
    let _ = fs::remove_file(runtimes.join("current"));
    std::os::unix::fs::symlink("build-1", runtimes.join("current")).unwrap();
}
