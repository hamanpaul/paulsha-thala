use super::cortex_disable_exec::*;

#[test]
fn memory_journal_preserves_original_intent_and_completion() {
    let mut journal = MemoryDisableJournalRecord::default();
    let original = DisableOriginalRecord::Copy {
        device: 1,
        inode: 2,
        mode: 0o755,
    };
    journal
        .record_intent("copy", "restrict", original.clone())
        .unwrap();
    journal
        .record_intent(
            "copy",
            "restrict",
            DisableOriginalRecord::Copy {
                device: 1,
                inode: 2,
                mode: 0,
            },
        )
        .unwrap();
    assert_eq!(
        journal.original("copy", "restrict").unwrap(),
        Some(original)
    );
    assert!(!journal.completed("copy", "restrict").unwrap());
    journal
        .record_result("copy", "restrict", "verified".into())
        .unwrap();
    assert!(journal.completed("copy", "restrict").unwrap());
}

#[test]
fn process_observation_retains_ticks_and_unix_time() {
    let process = HostProcessRecord {
        pid: 42,
        uid: 1000,
        command_line: "cortex".into(),
        started_ticks: 12345,
        started_unix: 1700000000,
    };
    assert_eq!(process.started_ticks, 12345);
    assert_eq!(process.started_unix, 1700000000);
}

#[test]
fn unit_observation_exposes_main_pid() {
    let observation = HostUnitRecord {
        facts: super::cortex_disable::UnitFacts {
            unit_file_state: "enabled".into(),
            active_state: "active".into(),
            wants_exists: Some(true),
        },
        main_pid: 42,
    };
    assert_eq!(observation.main_pid, 42);
}

#[test]
fn verification_rejects_invalid_inventory_before_host_access() {
    let inventory = super::cortex_disable::DisableInventoryRecord {
        schema_version: 0,
        entries: vec![],
        protected_paths: vec![],
        content_checks: vec![],
        legacy_command_fragments: vec![],
        migrated_since_unix: 0,
        cortex_command_marker: "cortex".into(),
    };
    let mut host = EmptyHost;
    assert!(verify_disabled(&inventory, &mut host, &Default::default()).is_err());
}

struct EmptyHost;
impl HostOpsPort for EmptyHost {
    fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
        panic!("unexpected host access")
    }
    fn stop_disable(&mut self, _: &str) -> Result<(), String> {
        panic!("unexpected host access")
    }
    fn enable(&mut self, _: &str) -> Result<(), String> {
        panic!("unexpected host access")
    }
    fn start(&mut self, _: &str) -> Result<(), String> {
        panic!("unexpected host access")
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        panic!("unexpected host access")
    }
    fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
        panic!("unexpected host access")
    }
    fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
        panic!("unexpected host access")
    }
    fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
        panic!("unexpected host access")
    }
    fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
        panic!("unexpected host access")
    }
    fn set_copy_mode(&mut self, _: &str, _: u64, _: u64, _: u32) -> Result<u32, String> {
        panic!("unexpected host access")
    }
}
