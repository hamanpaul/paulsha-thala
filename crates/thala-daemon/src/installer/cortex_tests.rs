use super::{
    cortex::{CortexAdapterConfigRecord, CortexLegacy},
    cortex_disable::{DisableEntryKind, DisableEntryRecord, DisableInventoryRecord},
    cortex_disable_exec::*,
    cortex_git::GitRecord,
    cortex_git_exec::CommandGitPort,
    cortex_inventory::{EntrypointDisableRecord, InventoryDocumentRecord},
    cortex_removal_exec::{GitTrackedFilesPort, MemoryRemovalJournalRecord},
    cortex_writers::WriterProbePort,
    LegacyAdapterPort,
};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct FakeHost {
    mode: u32,
    processes: Vec<HostProcessRecord>,
    unit_enabled: bool,
    wants: bool,
    timer_active: bool,
    copies: std::collections::HashMap<String, u32>,
    imports: Vec<(String, String)>,
}
impl HostOpsPort for FakeHost {
    fn unit(&mut self, _: &str, _: Option<&str>) -> Result<HostUnitRecord, String> {
        Ok(HostUnitRecord {
            facts: super::cortex_disable::UnitFacts {
                unit_file_state: if self.unit_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
                .into(),
                active_state: if self.timer_active {
                    "active"
                } else {
                    "inactive"
                }
                .into(),
                wants_exists: Some(self.wants),
            },
            main_pid: 0,
        })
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
    fn import_succeeds(&mut self, python: &str, module: &str) -> Result<bool, String> {
        self.imports.push((python.into(), module.into()));
        if !self.copies.is_empty() {
            let root = python.strip_suffix("/bin/python").unwrap();
            return Ok(self.copies.iter().any(|(path, mode)| {
                path.starts_with(root) && path.contains("site-packages") && *mode != 0
            }));
        }
        Ok(self.mode != 0)
    }
    fn content_hits(&mut self, _: &str, _: &[String]) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn copy(&mut self, path: &str) -> Result<HostCopyRecord, String> {
        Ok(HostCopyRecord {
            device: 1,
            inode: 2,
            mode: self.copies.get(path).copied().unwrap_or(self.mode),
        })
    }
    fn set_copy_mode(&mut self, path: &str, _: u64, _: u64, mode: u32) -> Result<u32, String> {
        if let Some(value) = self.copies.get_mut(path) {
            let old = *value;
            *value = mode;
            return Ok(old);
        }
        let old = self.mode;
        self.mode = mode;
        Ok(old)
    }
}
#[derive(Default)]
struct FakeWriter {
    remaining: Cell<usize>,
    delay_ms: u64,
    unit_calls: Cell<usize>,
}
impl WriterProbePort for FakeWriter {
    fn inode_of(&self, _: &Path) -> Result<Option<u64>, String> {
        Ok(None)
    }
    fn proc_locks(&self) -> Result<String, String> {
        Ok(String::new())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        std::thread::sleep(std::time::Duration::from_millis(self.delay_ms));
        let n = self.remaining.get();
        if n > 0 {
            self.remaining.set(n.saturating_sub(1));
            Ok(vec![42])
        } else {
            Ok(vec![])
        }
    }
    fn cmdline(&self, _: u32) -> Result<Option<Vec<u8>>, String> {
        Ok(Some(b"paulsha_cortex.cli".to_vec()))
    }
    fn list_units(&self, _: bool) -> Result<String, String> {
        self.unit_calls.set(self.unit_calls.get() + 1);
        Ok(String::new())
    }
}
fn adapter() -> CortexLegacy<
    FakeHost,
    FakeWriter,
    MemoryDisableJournalRecord,
    CommandGitPort,
    GitTrackedFilesPort,
    MemoryRemovalJournalRecord,
> {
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
            identities: Default::default(),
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
            ..Default::default()
        }),
        writer: FakeWriter::default(),
        journal: RefCell::new(MemoryDisableJournalRecord::default()),
        git: CommandGitPort,
        tracked: GitTrackedFilesPort,
        removal_journal: RefCell::new(MemoryRemovalJournalRecord::default()),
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
    assert!(!a.verify_absent().unwrap());
    assert!(!a.shutdown_acknowledged(0).unwrap());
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

#[test]
fn unit_restart_sources_block_delete() {
    let mut a = adapter();
    a.host.borrow_mut().mode = 0;
    let entrypoint = EntrypointDisableRecord {
        block_method: "disable".into(),
        applicable_identities: "user".into(),
        verify_method: "unit".into(),
    };
    a.config.disable_inventory.entries.push(DisableEntryRecord {
        id: "timer".into(),
        entrypoint: entrypoint.clone(),
        kind: DisableEntryKind::UserTimer {
            unit: "manager.timer".into(),
            wants: "~/timer".into(),
            service: "manager.service".into(),
        },
    });
    a.config.disable_inventory.entries.push(DisableEntryRecord {
        id: "monitor".into(),
        entrypoint,
        kind: DisableEntryKind::UserService {
            unit: "monitor.service".into(),
            wants: Some("~/monitor".into()),
        },
    });
    for (enabled, wants, active) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        {
            let mut host = a.host.borrow_mut();
            host.unit_enabled = enabled;
            host.wants = wants;
            host.timer_active = active;
        }
        assert!(a
            .writers_can_restart()
            .unwrap()
            .iter()
            .any(|(_, active)| *active));
    }
    {
        let mut host = a.host.borrow_mut();
        host.unit_enabled = false;
        host.wants = false;
        host.timer_active = false;
    }
    assert!(a
        .writers_can_restart()
        .unwrap()
        .iter()
        .all(|(_, active)| !*active));
}
#[test]
fn shutdown_polls_until_clear_or_deadline() {
    let a = adapter();
    a.writer.remaining.set(1);
    assert!(a.shutdown_acknowledged(1).unwrap());
    a.writer.remaining.set(usize::MAX);
    let started = std::time::Instant::now();
    assert!(!a.shutdown_acknowledged(1).unwrap());
    assert!(started.elapsed() < std::time::Duration::from_millis(1150));
}

#[test]
fn shutdown_rejects_empty_result_after_deadline() {
    let mut a = adapter();
    a.writer.delay_ms = 600;
    a.writer.remaining.set(1);
    assert!(!a.shutdown_acknowledged(1).unwrap());
}

#[test]
fn shutdown_does_not_start_systemd_probe_after_deadline() {
    let mut a = adapter();
    a.writer.delay_ms = 1100;
    assert!(!a.shutdown_acknowledged(1).unwrap());
    assert_eq!(a.writer.unit_calls.get(), 0);
}

#[test]
fn gb10_probes_verify_both_modules_in_inventory_order() {
    let mut a = adapter();
    a.config.probes = CortexAdapterConfigRecord::gb10_probes();
    a.config.disable_inventory.entries.clear();
    for (id, root) in [
        ("venv", "~/projects/paulshaclaw/.venv"),
        ("pipx", "~/.local/share/pipx/venvs/paulsha-cortex"),
    ] {
        for (suffix, directory, module) in [
            (
                "lib/python3.12/site-packages/paulsha_cortex",
                true,
                "paulsha_cortex.control.client",
            ),
            ("bin/cortex", false, "paulsha_cortex.cli"),
        ] {
            let path = format!("{root}/{suffix}");
            assert_eq!(
                a.config.probes.get(&path),
                Some(&(format!("{root}/bin/python"), module.into()))
            );
            a.host.borrow_mut().copies.insert(path.clone(), 0o755);
            a.config.disable_inventory.entries.push(DisableEntryRecord {
                id: format!("{id}-{suffix}"),
                entrypoint: EntrypointDisableRecord {
                    block_method: "mode".into(),
                    applicable_identities: "user".into(),
                    verify_method: "import".into(),
                },
                kind: DisableEntryKind::ProgramCopy { path, directory },
            });
        }
    }
    assert_eq!(a.config.probes.len(), 4);
    a.disable_entrypoints().unwrap();
    assert!(a
        .probe_surfaces()
        .unwrap()
        .iter()
        .all(|(_, disabled)| *disabled));
    let host = a.host.borrow();
    for probe in a.config.probes.values() {
        assert!(host.imports.contains(probe));
    }
}

#[test]
fn expected_absent_root_refuses_scan() {
    let mut a = adapter();
    let dir = tempfile::tempdir().unwrap();
    a.config.absent_roots.push(dir.path().to_path_buf());
    let error = format!("{:?}", a.authority_scan().unwrap_err());
    assert!(error.contains("預期不存在"), "{error}");
}

#[test]
fn empty_inventory_is_absent_after_disabling() {
    let a = adapter();
    a.host.borrow_mut().mode = 0;
    assert!(a.verify_absent().unwrap());
}

#[test]
fn remove_empty_inventory_after_shutdown() {
    let mut a = adapter();
    a.host.borrow_mut().mode = 0;
    a.config.disable_inventory.entries.clear();
    assert!(a.remove_all().is_ok());
}
