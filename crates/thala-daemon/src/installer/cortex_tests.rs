use super::{
    cortex::{CortexAdapterConfigRecord, CortexLegacy},
    cortex_disable::{DisableEntryKind, DisableEntryRecord, DisableInventoryRecord},
    cortex_disable_exec::*,
    cortex_git::GitRecord,
    cortex_inventory::{EntrypointDisableRecord, InventoryDocumentRecord},
    cortex_writers::WriterProbePort,
    LegacyAdapterPort,
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct FakeHost {
    mode: u32,
    processes: Vec<HostProcessRecord>,
}
impl HostOpsPort for FakeHost {
    fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
        Err("unexpected".into())
    }
    fn stop_disable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected".into())
    }
    fn enable(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected".into())
    }
    fn start(&mut self, _: &str) -> Result<(), String> {
        Err("unexpected".into())
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        Ok(self.processes.clone())
    }
    fn stop_process(&mut self, _: u32, _: u64) -> Result<(), String> {
        Err("unexpected".into())
    }
    fn import_succeeds(&mut self, _: &str, _: &str) -> Result<bool, String> {
        Ok(self.mode != 0)
    }
    fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn copy(&mut self, _: &str) -> Result<HostCopyRecord, String> {
        Ok(HostCopyRecord {
            device: 1,
            inode: 2,
            mode: self.mode,
        })
    }
    fn set_copy_mode(&mut self, _: &str, _: u64, _: u64, mode: u32) -> Result<u32, String> {
        let old = self.mode;
        self.mode = mode;
        Ok(old)
    }
}
struct FakeWriter;
impl WriterProbePort for FakeWriter {
    fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
        Ok(None)
    }
    fn proc_locks(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn list_units(&self, _: bool) -> Result<String, String> {
        Ok(String::new())
    }
}
fn adapter() -> CortexLegacy<FakeHost, FakeWriter, MemoryDisableJournalRecord> {
    CortexLegacy {
        config: CortexAdapterConfigRecord {
            home: PathBuf::from("/synthetic"),
            disable_inventory: DisableInventoryRecord {
                schema_version: 1,
                entries: vec![DisableEntryRecord {
                    id: "copy".into(),
                    entrypoint: EntrypointDisableRecord {
                        block_method: "mode".into(),
                        applicable_identities: "user".into(),
                        verify_method: "import".into(),
                    },
                    kind: DisableEntryKind::ProgramCopy {
                        path: "~/copy".into(),
                        directory: true,
                    },
                }],
                protected_paths: vec![],
                content_checks: vec![],
                legacy_command_fragments: vec!["paulshaclaw".into()],
                migrated_since_unix: 100,
                cortex_command_marker: "paulsha_cortex".into(),
            },
            probes: [(
                "~/copy".into(),
                ("~/venv/bin/python".into(), "paulsha_cortex.cli".into()),
            )]
            .into_iter()
            .collect(),
            authority_roots: vec![],
            absent_roots: vec![],
            inventory: InventoryDocumentRecord {
                schema_version: 1,
                entries: vec![],
                findings: vec![],
                protected_paths: vec![],
            },
            git: GitRecord {
                schema_version: 1,
                refs: vec![],
                worktrees: vec![],
                clones: vec![],
            },
            restart_period_secs: 300,
        },
        host: RefCell::new(FakeHost {
            mode: 0o755,
            processes: vec![],
        }),
        writer: FakeWriter,
        journal: RefCell::new(MemoryDisableJournalRecord::default()),
    }
}
#[test]
fn disable_probe_restore_and_restart_copy() {
    let a = adapter();
    assert!(a.writers_can_restart().unwrap()[0].1);
    a.disable_entrypoints().unwrap();
    assert!(a.probe_surfaces().unwrap().iter().all(|(_, v)| *v));
    assert!(!a.writers_can_restart().unwrap()[0].1);
    a.reenable_entrypoints().unwrap();
    assert_eq!(a.host.borrow().mode, 0o755);
}
#[test]
fn process_restart_sources_and_unwired_methods() {
    let a = adapter();
    a.host.borrow_mut().mode = 0;
    for (started, command) in [(200, "python -m paulsha_cortex.cli"), (50, "paulshaclaw")] {
        a.host.borrow_mut().processes = vec![HostProcessRecord {
            pid: 42,
            uid: 123,
            command_line: command.into(),
            started_ticks: 1,
            started_unix: started,
        }];
        assert!(a
            .writers_can_restart()
            .unwrap()
            .iter()
            .any(|(name, active)| name == "pid:42" && *active));
    }
    assert!(a.authority_scan().is_err());
    assert!(a.remove_all().is_err());
    assert!(a.verify_absent().is_err());
    assert!(a.shutdown_acknowledged(0).unwrap());
}
#[test]
fn observation_window_is_ten_minutes() {
    let a = adapter();
    a.host.borrow_mut().mode = 0;
    let mut elapsed = std::time::Duration::ZERO;
    assert!(
        super::host::observe_restart(&a, &mut |duration| elapsed += duration)
            .unwrap()
            .is_none()
    );
    assert_eq!(elapsed, std::time::Duration::from_secs(600));
}
