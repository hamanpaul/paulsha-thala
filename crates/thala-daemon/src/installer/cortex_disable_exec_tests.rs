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

#[test]
fn execution_and_restore_reject_invalid_inventory() {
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
    let mut journal = MemoryDisableJournalRecord::default();
    assert!(execute_disable(&inventory, &mut host, &mut journal, &Default::default()).is_err());
    assert!(restore(&inventory, &mut host, &mut journal).is_err());
}

#[derive(Default)]
struct CopyHost {
    mode: u32,
    inode: u64,
    changes: Vec<u32>,
    hits: bool,
}
impl HostOpsPort for CopyHost {
    fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
        Err("unexpected unit".into())
    }
    fn stop_disable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn enable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn start(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected unit".into())
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        Ok(vec![])
    }
    fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
        Err("unexpected process".into())
    }
    fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
        Ok(self.mode != 0)
    }
    fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
        Ok(if self.hits {
            vec!["old".into()]
        } else {
            vec![]
        })
    }
    fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
        Ok(HostCopyRecord {
            device: 1,
            inode: self.inode,
            mode: self.mode,
        })
    }
    fn set_copy_mode(
        &mut self,
        _: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, String> {
        if (device, inode) != (1, self.inode) {
            return Err("identity".into());
        }
        let old = self.mode;
        self.mode = mode;
        self.changes.push(mode);
        Ok(old)
    }
}

#[test]
fn copy_execution_resume_restore_and_drift() {
    use super::cortex_disable::*;
    let inventory = DisableInventoryRecord {
        schema_version: 1,
        entries: vec![DisableEntryRecord {
            id: "copy".into(),
            entrypoint: super::cortex_inventory::EntrypointDisableRecord {
                block_method: "mode".into(),
                applicable_identities: "user".into(),
                verify_method: "mode".into(),
            },
            kind: DisableEntryKind::ProgramCopy {
                path: "~/copy".into(),
                directory: false,
            },
        }],
        protected_paths: vec![],
        content_checks: vec![ContentCheckRecord {
            path: "~/script".into(),
            forbidden: vec!["old".into()],
        }],
        legacy_command_fragments: vec![],
        migrated_since_unix: 1,
        cortex_command_marker: "cortex".into(),
    };
    let probes = [("~/copy".into(), ("python".into(), "module".into()))]
        .into_iter()
        .collect();
    let mut host = CopyHost {
        mode: 0o755,
        inode: 2,
        hits: true,
        ..Default::default()
    };
    let mut journal = MemoryDisableJournalRecord::default();
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    assert!(host.changes.is_empty());
    host.hits = false;
    execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
    execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
    assert_eq!(host.changes, vec![0]);
    assert_eq!(
        journal.original("copy", "restrict").unwrap(),
        Some(DisableOriginalRecord::Copy {
            device: 1,
            inode: 2,
            mode: 0o755
        })
    );
    host.inode = 3;
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    assert!(restore(&inventory, &mut host, &mut journal).is_err());
    host.inode = 2;
    restore(&inventory, &mut host, &mut journal).unwrap();
    restore(&inventory, &mut host, &mut journal).unwrap();
    assert_eq!(host.changes, vec![0, 0o755]);
}
