//! Synthetic, digest-bound receipts for CLI fixtures; no host capture claim.
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::{fs, path::Path};

pub fn receipt(session: &str, events: &Value, raw: &[u8], window: [u64; 2]) -> Value {
    json!({"version":1,"session":session,"boot_id":"fixture-boot",
        "container_id":"fixture-container","container_ip":"172.18.0.2",
        "processes":[[1,"fixture-start"]],"started_unix_ms":window[0],
        "checked_unix_ms":window[1],"ended_unix_ms":window[1],"invalid":[],
        "events_sha256":format!("{:x}",Sha256::digest(raw)),
        "events_digest":thala_domain::digest::Digest::of(events)})
}

pub fn seal(path: &Path, window: [u64; 2]) -> Value {
    let raw = fs::read(path).unwrap();
    let events: Vec<Value> = std::str::from_utf8(&raw)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session = path.file_stem().unwrap().to_str().unwrap();
    let data = receipt(session, &json!(events), &raw, window);
    fs::write(
        format!("{}.integrity.json", path.display()),
        data.to_string(),
    )
    .unwrap();
    for source in ["conntrack", "docker0"] {
        fs::write(format!("{}.{source}.stderr", path.display()), b"").unwrap();
    }
    data
}
