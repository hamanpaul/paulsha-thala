#![cfg(feature = "test-support")]

use std::collections::BTreeMap;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn assignments(path: PathBuf) -> BTreeMap<String, String> {
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

#[test]
fn m5_wp14_uids_env_has_judgment_accounts() {
    let values = assignments(repo_root().join("docker/uids.env"));
    assert_eq!(
        values.get("THALA_JUDGMENT_UID").map(String::as_str),
        Some("23013")
    );
    assert_eq!(
        values.get("THALA_JUDGMENT_PROXY_UID").map(String::as_str),
        Some("23014")
    );

    for (key, value) in &values {
        if key.ends_with("_UIDS") {
            let pool = value
                .split_whitespace()
                .map(|uid| uid.parse::<u32>().expect("numeric UID pool entry"))
                .collect::<Vec<_>>();
            assert!(!pool.contains(&23013), "judgment UID overlaps {key}");
            assert!(!pool.contains(&23014), "judgment-proxy UID overlaps {key}");
        }
    }
}

#[test]
fn m5_wp14_create_accounts_lists_judgment_accounts() {
    let path = repo_root().join("docker/create-accounts.py");
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));

    // The script has no dry-run mode; assert its fixed-account declarations directly.
    assert!(
        source.contains("(\"THALA_JUDGMENT_UID\", \"thala-judgment\")"),
        "fixed judgment account is not declared"
    );
    assert!(
        source.contains("(\"THALA_JUDGMENT_PROXY_UID\", \"thala-judgment-proxy\")"),
        "fixed judgment-proxy account is not declared"
    );
}
