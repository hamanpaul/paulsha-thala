use super::host::read_cortex_config;
use serde_json::json;

fn config() -> serde_json::Value {
    json!({
        "instance": "test", "systemctl": "/synthetic/systemctl", "copy_roots": [],
        "adapter": {
            "home": "/synthetic/owner",
            "disable_inventory": {"schema_version": 1, "entries": [], "protected_paths": [], "content_checks": [], "legacy_command_fragments": [], "migrated_since_unix": 0, "cortex_command_marker": "cortex"},
            "probes": {}, "authority_roots": [], "absent_roots": [],
            "inventory": {"schema_version": 1}, "identities": {},
            "git": {"schema_version": 1, "refs": [], "worktrees": [], "clones": []}, "restart_period_secs": 1
        },
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]},
        "readback_samples": 1
    })
}

#[test]
fn config_requires_valid_retire_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let valid = config();
    std::fs::write(&path, serde_json::to_vec(&valid).unwrap()).unwrap();
    assert!(read_cortex_config(&path).is_ok());
    for mutation in 0..5 {
        let mut value = valid.clone();
        match mutation {
            0 => {
                value.as_object_mut().unwrap().remove("retire");
            }
            1 => {
                value.as_object_mut().unwrap().remove("readback_samples");
            }
            2 => value["retire"]["unknown"] = json!(true),
            3 => value["readback_samples"] = json!(0),
            _ => value["retire"]["volumes"] = json!([]),
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(read_cortex_config(&path).is_err(), "mutation {mutation}");
    }
}

#[test]
fn system_adapter_constructs_without_host_operations() {
    let dir = tempfile::tempdir().unwrap();
    let config = serde_json::from_value(config()).unwrap();
    let _adapter = super::host::system_retiring_legacy(
        config,
        &dir.path().join("journal.json"),
        &std::collections::BTreeMap::new(),
    )
    .unwrap();
}

#[test]
fn file_journal_persists_retire_scope() {
    use super::retire_exec::RetireJournalPort;
    use thala_domain::replacement_fence::{
        InstallerBindingRecord, InstallerItemScopeKind, InstallerReplacementRecord,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.json");
    let mut run = super::host::fresh_run();
    run.replacement = Some(InstallerReplacementRecord {
        binding: InstallerBindingRecord {
            adapter_kind: String::new(),
            fixed_list_sha256: String::new(),
            source_tree: String::new(),
            host_id: String::new(),
            owner_uid: 0,
            home: String::new(),
            state_dir: String::new(),
            deployment_sha256: String::new(),
        },
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    super::host::atomic_json(&path, &run).unwrap();
    let mut journal = super::replacement_journal::FileReplacementJournal::new(path.clone());
    assert!(!journal.intent("close_writes").unwrap());
    journal.record_intent("close_writes").unwrap();
    journal
        .record_result("close_writes", json!({"ok": true}))
        .unwrap();
    let loaded = super::replacement_journal::FileReplacementJournal::new(path.clone());
    assert!(loaded.completed("close_writes").unwrap());
    assert_eq!(
        loaded.result("close_writes").unwrap(),
        Some(json!({"ok": true}))
    );
    let run: thala_domain::replacement_fence::InstallerRunRecord =
        super::host::read_json(&path).unwrap();
    let items = run.replacement.unwrap().items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key.scope, InstallerItemScopeKind::Retire);
    assert_eq!(items[0].key.id, "retire");
}
