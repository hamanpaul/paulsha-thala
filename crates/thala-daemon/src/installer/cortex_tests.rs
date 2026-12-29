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
    copy_calls: Vec<String>,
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
        self.copy_calls.push(path.into());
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
    clock: Option<Cell<std::time::Instant>>,
    remaining: Cell<usize>,
    delay_ms: u64,
    unit_calls: Cell<usize>,
}
impl WriterProbePort for FakeWriter {
    fn shutdown_clock(&self) -> Option<&Cell<std::time::Instant>> {
        self.clock.as_ref()
    }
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
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("copy")).unwrap();
    let mut a = adapter();
    a.config.home = dir.path().to_path_buf();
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

#[test]
fn git_ref_inventory_is_verified_by_git_not_filesystem() {
    use super::cortex_git::GitRefRecord;
    use super::cortex_inventory::{EntryKind, InventoryEntryRecord, UserDispositionRecord};
    struct FakeGit;
    impl super::cortex_git_exec::GitPort for FakeGit {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            Ok(Some("1".repeat(40)))
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            unreachable!()
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            unreachable!()
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            unreachable!()
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            unreachable!()
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            unreachable!()
        }
    }
    let base = adapter();
    let mut a = CortexLegacy {
        config: base.config,
        host: base.host,
        writer: base.writer,
        journal: base.journal,
        git: FakeGit,
        tracked: base.tracked,
        removal_journal: base.removal_journal,
    };
    a.host.borrow_mut().mode = 0;
    a.config.inventory.entries.push(InventoryEntryRecord {
        path: "refs/heads/feature/x".into(),
        kind: EntryKind::GitRef,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "systemd".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "oid".into(),
        git_item: Some("ref".into()),
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "git".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    });
    a.config.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: "/synthetic/repo".into(),
        repo_slug: "test".into(),
        ref_name: "refs/heads/feature/x".into(),
        oid: "1".repeat(40),
        evidence: "evidence".into(),
    });
    assert!(!a.verify_absent().unwrap());
}

#[test]
fn authority_scan_refuses_unknown_registry_and_counts_ongoing() {
    use super::cortex_effects::ControlRef;
    use super::cortex_writers::CortexAuthorityRef;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let coordinator = dir.path().join("coordinator");
    let control = dir.path().join("control/cortex");
    std::fs::create_dir_all(&coordinator).unwrap();
    std::fs::create_dir_all(&control).unwrap();
    let jobs = coordinator.join("jobs.json");
    let mut doc =
        json!({"schema_version":2,"jobs":[],"slices":[],"workflows":[],"legacy_records":{}});
    std::fs::write(&jobs, doc.to_string()).unwrap();
    let mut a = adapter();
    a.config.authority_roots.push(CortexAuthorityRef {
        coordinator,
        control: ControlRef::Dir(control),
        owner_rulings: Vec::new(),
    });
    a.config.absent_roots.push(dir.path().join("unexpected"));
    let scan = a.authority_scan().unwrap();
    assert!(scan.non_terminal_claims.is_empty());
    assert_eq!((scan.active_attempts, scan.pending_effects), (0, 0));
    assert!(scan.live_writers.is_empty());
    doc["workflows"] = json!([{ "run_id":"r1", "work_id":"w", "repo":"demo", "claim_key":"claim:v1:x", "source_revision":"1", "workspace_root":"/srv/demo", "combo":"feature-oneshot", "current_phase":"build", "steps":[], "issue_refs":[], "openspec_refs":[], "pr_refs":[], "attempts":{}, "evidence_refs":[], "facets":[], "gate_status":"pending", "created_at":"t", "updated_at":"t" }]);
    std::fs::write(&jobs, doc.to_string()).unwrap();
    assert_eq!(a.authority_scan().unwrap().non_terminal_claims.len(), 1);
    for bad in ["{", "{\"schema_version\":1}"] {
        std::fs::write(&jobs, bad).unwrap();
        assert!(a.authority_scan().is_err());
    }
    std::fs::write(&jobs, doc.to_string()).unwrap();
    std::fs::create_dir(&a.config.absent_roots[0]).unwrap();
    assert!(a.authority_scan().is_err());
}

#[test]
fn removal_requires_stopped_writers_and_frozen_identity() {
    use super::cortex_inventory::{
        build_executable, EntryKind, InventoryEntryRecord, UserDispositionRecord,
    };
    use super::cortex_removal::{plan_removal, RemovalIdentityRecord};
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("item");
    let retained = dir.path().join("retained");
    std::fs::write(&file, "data").unwrap();
    std::fs::write(&retained, "keep").unwrap();
    let mut a = adapter();
    a.config.home = dir.path().to_path_buf();
    a.config.disable_inventory.entries.clear();
    a.config.inventory.entries.push(InventoryEntryRecord {
        path: "~/item".into(),
        kind: EntryKind::File,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "systemd".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "fixed".into(),
        git_item: None,
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "stat".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    });
    assert!(a.remove_all().is_err());
    assert!(file.exists());
    let executable = build_executable(&a.config.inventory).unwrap();
    let steps = plan_removal(&executable.entries, dir.path().to_str().unwrap(), &[]).unwrap();
    let metadata = std::fs::metadata(&file).unwrap();
    a.config.identities.insert(
        steps[0].id.clone(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    );
    a.host.borrow_mut().processes.push(HostProcessRecord {
        pid: 42,
        uid: 1,
        command_line: "paulsha_cortex".into(),
        started_ticks: 1,
        started_unix: 1,
    });
    assert!(a.remove_all().is_err());
    assert!(file.exists());
    a.host.borrow_mut().processes.clear();
    assert!(!a.verify_absent().unwrap());
    a.remove_all().unwrap();
    assert!(!file.exists());
    assert_eq!(std::fs::read(&retained).unwrap(), b"keep");
    assert!(a.verify_absent().unwrap());
}

#[test]
fn worktree_path_must_be_absent_after_registration_disappears() {
    use super::cortex_inventory::{EntryKind, InventoryEntryRecord, UserDispositionRecord};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("worktree");
    std::fs::create_dir(&path).unwrap();
    let mut a = adapter();
    a.host.borrow_mut().mode = 0;
    a.config.home = dir.path().to_path_buf();
    a.config.inventory.entries.push(InventoryEntryRecord {
        path: "~/worktree".into(),
        kind: EntryKind::Worktree,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "systemd".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "fixed".into(),
        git_item: Some("worktree".into()),
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "stat".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    });
    assert!(!a.verify_absent().unwrap());
    std::fs::remove_dir(&path).unwrap();
    assert!(a.verify_absent().unwrap());
    std::fs::create_dir(&path).unwrap();
    assert!(!a.verify_absent().unwrap());
}

#[test]
fn clone_mismatch_stops_before_any_mutation() {
    use super::cortex_git::GitCloneRecord;
    use super::cortex_inventory::{EntryKind, InventoryEntryRecord, UserDispositionRecord};
    use super::cortex_removal::RemovalActionRecord;
    use super::cortex_removal_exec::RemovalJournalPort;
    let dir = tempfile::tempdir().unwrap();
    let clone = dir.path().join("clone");
    std::fs::create_dir(&clone).unwrap();
    std::fs::write(clone.join("keep"), "keep").unwrap();
    let mut a = adapter();
    a.host.borrow_mut().mode = 0;
    a.config.home = dir.path().to_path_buf();
    a.config.inventory.entries.push(InventoryEntryRecord {
        path: "~/clone".into(),
        kind: EntryKind::Directory,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "systemd".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "fixed".into(),
        git_item: Some("wrong".into()),
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "stat".into(),
        symlink: None,
        children: vec!["~/clone/keep".into()],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    });
    a.config.git.clones.push(GitCloneRecord {
        id: "clone".into(),
        path: clone.to_string_lossy().into_owned(),
        common_dir: dir.path().join("repo/.git").to_string_lossy().into_owned(),
        jobs_path: dir.path().join("jobs.json").to_string_lossy().into_owned(),
        field: "worktree".into(),
        value: clone.to_string_lossy().into_owned(),
    });
    assert!(a.remove_all().is_err());
    assert_eq!(std::fs::read(clone.join("keep")).unwrap(), b"keep");
    assert!(!a
        .removal_journal
        .borrow()
        .intent("git:delete_clone:clone", &RemovalActionRecord::Remove)
        .unwrap());
}

#[test]
fn removal_refuses_unconfirmed_shutdown_without_mutation() {
    use super::cortex_removal::RemovalActionRecord;
    use super::cortex_removal_exec::RemovalJournalPort;
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    std::fs::write(&keep, "keep").unwrap();
    let mut a = adapter();
    a.host.borrow_mut().mode = 0;
    a.config.home = dir.path().to_path_buf();
    a.config
        .inventory
        .entries
        .push(super::cortex_inventory::InventoryEntryRecord {
            path: "~/keep".into(),
            kind: super::cortex_inventory::EntryKind::File,
            ownership_evidence: "evidence".into(),
            users: vec![super::cortex_inventory::UserDispositionRecord {
                user: "systemd".into(),
                evidence: "disabled".into(),
            }],
            expected_identity: "fixed".into(),
            git_item: None,
            delete_preconditions: "stopped".into(),
            removal_step: "10".into(),
            absence_check: "stat".into(),
            symlink: None,
            children: vec![],
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
            rewritten_until_stop: false,
        });
    a.writer.remaining.set(usize::MAX);
    let start = std::time::Instant::now();
    if !matches!(option_env!("THALA_TEST_INSTALLER_WALL_CLOCK"), Some("1")) {
        a.writer.clock = Some(Cell::new(start));
    }
    assert!(a.remove_all().is_err());
    let timeout = std::time::Duration::from_secs(30);
    if let Some(clock) = &a.writer.clock {
        assert_eq!(clock.get() - start, timeout);
        // 每 100 毫秒各查一次程序、系統及使用者服務，到期當下不再發出探測。
        assert_eq!(usize::MAX - a.writer.remaining.get(), 300);
        assert_eq!(a.writer.unit_calls.get(), 600);
    } else {
        assert!(start.elapsed() >= timeout);
    }
    assert_eq!(std::fs::read(keep).unwrap(), b"keep");
    assert!(!a
        .removal_journal
        .borrow()
        .intent("git:delete_clone:clone", &RemovalActionRecord::Remove)
        .unwrap());
}

#[test]
fn git_ref_inventory_rejects_missing_and_mismatched_records() {
    use super::cortex_git::GitRefRecord;
    use super::cortex_inventory::{EntryKind, InventoryEntryRecord, UserDispositionRecord};
    struct FakeGit;
    impl super::cortex_git_exec::GitPort for FakeGit {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            Ok(Some("1".repeat(40)))
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            unreachable!()
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            unreachable!()
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            unreachable!()
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            unreachable!()
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            unreachable!()
        }
    }
    let base = adapter();
    let mut a = CortexLegacy {
        config: base.config,
        host: base.host,
        writer: base.writer,
        journal: base.journal,
        git: FakeGit,
        tracked: base.tracked,
        removal_journal: base.removal_journal,
    };
    a.host.borrow_mut().mode = 0;
    a.config.inventory.entries.push(InventoryEntryRecord {
        path: "refs/heads/feature/x".into(),
        kind: EntryKind::GitRef,
        ownership_evidence: "evidence".into(),
        users: vec![UserDispositionRecord {
            user: "systemd".into(),
            evidence: "disabled".into(),
        }],
        expected_identity: "oid".into(),
        git_item: Some("ref".into()),
        delete_preconditions: "stopped".into(),
        removal_step: "10".into(),
        absence_check: "git".into(),
        symlink: None,
        children: vec![],
        entrypoint: None,
        pending_dependency: None,
        container: None,
        vanishes_on_stop: false,
        rewritten_until_stop: false,
    });
    a.config.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: "/synthetic/repo".into(),
        repo_slug: "test".into(),
        ref_name: "refs/heads/feature/x".into(),
        oid: "1".repeat(40),
        evidence: "evidence".into(),
    });
    a.config.git.refs.clear();
    assert!(a.verify_absent().is_err());
    a.config.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: "/synthetic/repo".into(),
        repo_slug: "test".into(),
        ref_name: "refs/heads/other".into(),
        oid: "1".repeat(40),
        evidence: "evidence".into(),
    });
    assert!(a.verify_absent().is_err());
}

#[test]
fn mixed_git_and_inventory_removal_preserves_unlisted_items() {
    use super::cortex_git::{GitCloneRecord, GitRefRecord};
    use super::cortex_git_exec::GitPort;
    use super::cortex_inventory::{
        build_executable, EntryKind, InventoryEntryRecord, UserDispositionRecord,
    };
    use super::cortex_removal::{plan_removal, RemovalActionRecord, RemovalIdentityRecord};
    use super::cortex_removal_exec::RemovalJournalPort;
    use std::os::unix::fs::MetadataExt;
    #[derive(Default)]
    struct OrderedJournal {
        inner: MemoryRemovalJournalRecord,
        events: Vec<String>,
    }
    impl RemovalJournalPort for OrderedJournal {
        fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.intent(id, action)
        }
        fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.completed(id, action)
        }
        fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
            self.events.push(id.into());
            self.inner.record_intent(id, action)
        }
        fn record_completed(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<(), String> {
            self.inner.record_completed(id, action)
        }
        fn record_intent_original(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
            original: serde_json::Value,
        ) -> Result<(), String> {
            self.events.push(id.into());
            self.inner.record_intent_original(id, action, original)
        }
        fn original(
            &self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<Option<serde_json::Value>, String> {
            self.inner.original(id, action)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let clone = dir.path().join("clone");
    std::fs::create_dir(&main).unwrap();
    let run = |repo: &Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&main, &["init", "-q"]);
    run(&main, &["commit", "--allow-empty", "-qm", "base"]);
    run(&main, &["branch", "remove-me"]);
    run(&main, &["branch", "retain-me"]);
    run(
        dir.path(),
        &[
            "clone",
            "--no-hardlinks",
            "-q",
            main.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    let coordinator = dir.path().join("coordinator");
    let control = dir.path().join("control/cortex");
    std::fs::create_dir_all(&coordinator).unwrap();
    std::fs::create_dir_all(&control).unwrap();
    let jobs = coordinator.join("jobs.json");
    std::fs::write(&jobs, serde_json::json!({"schema_version":2,"jobs":[{"worktree":clone.to_str().unwrap()}],"slices":[],"workflows":[],"legacy_records":{}}).to_string()).unwrap();
    let venv = dir.path().join("venv");
    std::fs::create_dir(&venv).unwrap();
    let file = venv.join("cortex");
    std::fs::write(&file, "data").unwrap();
    let retained = dir.path().join("retained");
    std::fs::write(&retained, "keep").unwrap();
    let base = adapter();
    let mut a = CortexLegacy {
        config: base.config,
        host: base.host,
        writer: base.writer,
        journal: base.journal,
        git: base.git,
        tracked: base.tracked,
        removal_journal: RefCell::new(OrderedJournal::default()),
    };
    a.config.home = dir.path().to_path_buf();
    a.config.disable_inventory.entries.clear();
    let entry =
        |path: &str, kind, git_item: Option<&str>, children: Vec<String>| InventoryEntryRecord {
            path: path.into(),
            kind,
            ownership_evidence: "evidence".into(),
            users: vec![UserDispositionRecord {
                user: "systemd".into(),
                evidence: "disabled".into(),
            }],
            expected_identity: "fixed".into(),
            git_item: git_item.map(str::to_owned),
            delete_preconditions: "stopped".into(),
            removal_step: "10".into(),
            absence_check: "stat".into(),
            symlink: None,
            children,
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
            rewritten_until_stop: false,
        };
    a.config.inventory.entries = vec![
        entry(
            "~/clone",
            EntryKind::Directory,
            Some("clone"),
            vec!["~/clone/.git".into()],
        ),
        entry(
            "refs/heads/remove-me",
            EntryKind::GitRef,
            Some("ref"),
            vec![],
        ),
        entry("~/venv/cortex", EntryKind::File, None, vec![]),
    ];
    a.config.git.refs.push(GitRefRecord {
        id: "ref".into(),
        common_dir: main.join(".git").to_str().unwrap().into(),
        repo_slug: "fixture".into(),
        ref_name: "refs/heads/remove-me".into(),
        oid: CommandGitPort
            .ref_oid(&main, "refs/heads/remove-me")
            .unwrap()
            .unwrap(),
        evidence: "fixture".into(),
    });
    a.config.git.clones.push(GitCloneRecord {
        id: "clone".into(),
        path: clone.to_str().unwrap().into(),
        common_dir: main.join(".git").to_str().unwrap().into(),
        jobs_path: jobs.to_str().unwrap().into(),
        field: "worktree".into(),
        value: clone.to_str().unwrap().into(),
    });
    let inventory = build_executable(&a.config.inventory).unwrap();
    let entries: Vec<_> = inventory
        .entries
        .into_iter()
        .filter(|item| item.entry().git_item.is_none())
        .collect();
    let steps = plan_removal(&entries, dir.path().to_str().unwrap(), &[]).unwrap();
    let metadata = std::fs::metadata(&file).unwrap();
    a.config.identities.insert(
        steps[0].id.clone(),
        RemovalIdentityRecord {
            device: metadata.dev(),
            inode: metadata.ino(),
        },
    );
    a.remove_all().unwrap();
    assert!(a.verify_absent().unwrap());
    assert!(!clone.exists() && !file.exists());
    assert_eq!(std::fs::read(retained).unwrap(), b"keep");
    assert!(CommandGitPort
        .ref_oid(&main, "refs/heads/retain-me")
        .unwrap()
        .is_some());
    let journal = a.removal_journal.borrow();
    let clone_index = journal
        .events
        .iter()
        .position(|id| id == "git:delete_clone:clone")
        .unwrap();
    let item_index = journal
        .events
        .iter()
        .position(|id| id == &steps[0].id)
        .unwrap();
    assert!(clone_index < item_index);
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|id| *id == "git:delete_clone:clone")
            .count(),
        1
    );
}

#[cfg(target_os = "linux")]
#[test]
fn restart_checks_absent_copy_and_configured_process_marker() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let mut a = adapter();
    a.config.home = temp.path().into();
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    let marker = format!(
        "{:032x}",
        u128::from_ne_bytes(bytes[..16].try_into().unwrap())
    );
    a.config.disable_inventory.cortex_command_marker = marker.clone();
    a.config.disable_inventory.legacy_command_fragments = vec![format!(
        "{:032x}",
        u128::from_ne_bytes(bytes[16..].try_into().unwrap())
    )];
    let copy = temp.path().join("copy");
    std::fs::write(&copy, b"fixture").unwrap();
    a.host.borrow_mut().mode = 0;
    assert!(!a.writers_can_restart().unwrap()[0].1);
    a.host.borrow_mut().mode = 0o755;
    assert!(a.writers_can_restart().unwrap()[0].1);
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::remove_file(&copy).unwrap();
    assert!(!a.writers_can_restart().unwrap()[0].1);
    a.host.borrow_mut().processes.push(HostProcessRecord {
        pid: 42,
        uid: 0,
        command_line: marker,
        started_ticks: 1,
        started_unix: 200,
    });
    assert!(a
        .writers_can_restart()
        .unwrap()
        .iter()
        .any(|(id, v)| id == "pid:42" && *v));
    a.host.borrow_mut().processes[0].command_line = "unrelated".into();
    assert_eq!(a.writers_can_restart().unwrap().len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn real_host_restart_after_inventory_removal() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    let marker = format!(
        "{:032x}",
        u128::from_ne_bytes(bytes[..16].try_into().unwrap())
    );
    let fragment = format!(
        "{:032x}",
        u128::from_ne_bytes(bytes[16..].try_into().unwrap())
    );
    let script = temp.path().join("systemctl");
    super::test_exec::write_executable_without_write_fd(&script, "#!/bin/sh\nprintf 'LoadState=not-found\\nUnitFileState=\\nActiveState=inactive\\nMainPID=0\\n'\n");
    let old = adapter();
    let mut config = old.config;
    config.home = temp.path().into();
    config.disable_inventory.cortex_command_marker = marker;
    config.disable_inventory.legacy_command_fragments = vec![fragment];
    let entrypoint = config.disable_inventory.entries[0].entrypoint.clone();
    config.disable_inventory.entries.push(DisableEntryRecord {
        id: "timer".into(),
        entrypoint: entrypoint.clone(),
        kind: DisableEntryKind::UserTimer {
            unit: "fixture.timer".into(),
            wants: "~/timer-wants".into(),
            service: "fixture.service".into(),
        },
    });
    config.disable_inventory.entries.push(DisableEntryRecord {
        id: "service".into(),
        entrypoint,
        kind: DisableEntryKind::UserService {
            unit: "fixture.service".into(),
            wants: None,
        },
    });
    let mut a = CortexLegacy {
        config,
        host: RefCell::new(SystemHostOpsPort::new(
            &script,
            temp.path(),
            vec![temp.path().into()],
        )),
        writer: old.writer,
        journal: old.journal,
        git: old.git,
        tracked: old.tracked,
        removal_journal: old.removal_journal,
    };
    let copy = temp.path().join("copy");
    std::fs::write(&copy, b"fixture").unwrap();
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(a.writers_can_restart().unwrap().iter().all(|(_, can)| !can));
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(a.writers_can_restart().unwrap()[0].1);
    std::fs::remove_file(&copy).unwrap();
    assert!(a.writers_can_restart().unwrap().iter().all(|(_, can)| !can));
    assert!(a.verify_absent().unwrap());
    if let DisableEntryKind::ProgramCopy { path, .. } =
        &mut a.config.disable_inventory.entries[0].kind
    {
        *path = "relative-copy".into();
    } else {
        panic!("清冊缺少 program copy");
    }
    assert!(a.writers_can_restart().is_err());
}

#[cfg(unix)]
#[test]
fn disabled_wants_are_reconciled_before_removal_and_resume() {
    use super::cortex_inventory::{
        build_executable, EntryKind, InventoryEntryRecord, SymlinkIdentityRecord,
        UserDispositionRecord,
    };
    use super::cortex_removal::{plan_removal, RemovalActionRecord, RemovalIdentityRecord};
    use super::cortex_removal_exec::RemovalJournalPort;
    use std::os::unix::fs::symlink;

    #[derive(Default)]
    struct CountGit(Cell<usize>);
    impl super::cortex_git_exec::GitPort for CountGit {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            self.0.set(self.0.get() + 1);
            Err("Git 不應呼叫".into())
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            unreachable!()
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            unreachable!()
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            unreachable!()
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            unreachable!()
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            unreachable!()
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            unreachable!()
        }
    }
    #[derive(Default)]
    struct CountingJournal {
        inner: MemoryRemovalJournalRecord,
        writes: Vec<&'static str>,
    }
    impl RemovalJournalPort for CountingJournal {
        fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.intent(id, action)
        }
        fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.inner.completed(id, action)
        }
        fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
            self.writes.push("intent");
            self.inner.record_intent(id, action)
        }
        fn record_completed(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<(), String> {
            self.writes.push("completed");
            self.inner.record_completed(id, action)
        }
        fn record_intent_original(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
            original: serde_json::Value,
        ) -> Result<(), String> {
            self.inner.record_intent_original(id, action, original)
        }
        fn original(
            &self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<Option<serde_json::Value>, String> {
            self.inner.original(id, action)
        }
    }
    for service in [false, true] {
        for scenario in 0..6 {
            let dir = tempfile::tempdir().unwrap();
            let base = adapter();
            let mut a = CortexLegacy {
                config: base.config,
                host: base.host,
                writer: base.writer,
                journal: base.journal,
                git: CountGit::default(),
                tracked: base.tracked,
                removal_journal: RefCell::new(CountingJournal::default()),
            };
            a.config.home = dir.path().to_path_buf();
            a.host.borrow_mut().mode = 0;
            a.config.disable_inventory.entries.clear();
            let kind = if service {
                DisableEntryKind::UserService {
                    unit: "x.service".into(),
                    wants: Some("~/wants".into()),
                }
            } else {
                DisableEntryKind::UserTimer {
                    unit: "x.timer".into(),
                    wants: "~/wants".into(),
                    service: "x.service".into(),
                }
            };
            a.config.disable_inventory.entries.push(DisableEntryRecord {
                id: "unit".into(),
                entrypoint: EntrypointDisableRecord::default(),
                kind,
            });
            if scenario != 1 && scenario != 4 && scenario != 5 {
                let mut j = a.journal.borrow_mut();
                j.record_intent("unit", "disable", DisableOriginalRecord::None)
                    .unwrap();
                j.record_result("unit", "disable", "ok".into()).unwrap();
            }
            let kind = if scenario == 3 || scenario == 5 {
                EntryKind::File
            } else {
                EntryKind::Symlink
            };
            a.config.inventory.entries.push(InventoryEntryRecord {
                path: if scenario == 4 { "~/other" } else { "~/wants" }.into(),
                kind,
                ownership_evidence: "evidence".into(),
                users: vec![UserDispositionRecord {
                    user: "user".into(),
                    evidence: "disabled".into(),
                }],
                expected_identity: "fixed".into(),
                git_item: None,
                delete_preconditions: "stopped".into(),
                removal_step: "10".into(),
                absence_check: "stat".into(),
                symlink: (kind == EntryKind::Symlink).then(|| SymlinkIdentityRecord {
                    link_identity: "fixed".into(),
                    target: "target".into(),
                }),
                children: vec![],
                entrypoint: None,
                pending_dependency: None,
                container: None,
                vanishes_on_stop: scenario == 5,
                rewritten_until_stop: false,
            });
            let entries = build_executable(&a.config.inventory).unwrap().entries;
            let steps = plan_removal(&entries, dir.path().to_str().unwrap(), &[]).unwrap();
            let id = &steps[0].id;
            a.config.identities.insert(
                id.clone(),
                RemovalIdentityRecord {
                    device: 1,
                    inode: 1,
                },
            );
            if scenario == 1 || scenario == 2 || scenario == 5 {
                let mut git_entry = a.config.inventory.entries[0].clone();
                git_entry.path = "refs/heads/remove".into();
                git_entry.kind = EntryKind::GitRef;
                git_entry.symlink = None;
                git_entry.vanishes_on_stop = false;
                git_entry.git_item = Some("ref".into());
                a.config.inventory.entries.push(git_entry);
                a.config.git.refs.push(super::cortex_git::GitRefRecord {
                    id: "ref".into(),
                    common_dir: dir.path().to_str().unwrap().into(),
                    repo_slug: "test".into(),
                    ref_name: "refs/heads/remove".into(),
                    oid: "1".repeat(40),
                    evidence: "test".into(),
                });
            }
            if scenario == 2 {
                symlink("target", dir.path().join("wants")).unwrap();
            }
            let result = a.remove_all();
            if scenario == 0 {
                result.unwrap();
                let j = a.removal_journal.borrow();
                assert!(j.intent(id, &RemovalActionRecord::Remove).unwrap());
                assert!(j.completed(id, &RemovalActionRecord::Remove).unwrap());
                assert_eq!(j.writes, ["intent", "completed"]);
                drop(j);
                assert!(a.verify_absent().unwrap());
                a.remove_all().unwrap();
                assert_eq!(a.removal_journal.borrow().writes, ["intent", "completed"]);
            } else {
                let error = format!("{:?}", result.unwrap_err());
                assert_eq!(a.git.0.get(), 0);
                if scenario == 1 || scenario == 4 || scenario == 5 {
                    assert!(error.contains("項目意外消失"), "{error}");
                }
                if scenario == 2 {
                    assert!(error.contains("停用已移除的連結重新出現"), "{error}");
                    assert!(dir.path().join("wants").symlink_metadata().is_ok());
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn disabled_wants_reject_git_inventory_kinds_before_git() {
    use super::cortex_git::{GitCloneRecord, GitWorktreeRecord};
    use super::cortex_inventory::{EntryKind, InventoryEntryRecord, UserDispositionRecord};

    struct NoGit;
    impl super::cortex_git_exec::GitPort for NoGit {
        fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
            panic!("Git 被呼叫")
        }
        fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
            panic!("Git 被呼叫")
        }
        fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
            panic!("Git 被呼叫")
        }
        fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
            panic!("Git 被呼叫")
        }
        fn status_empty(&self, _: &Path) -> Result<bool, String> {
            panic!("Git 被呼叫")
        }
        fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
            panic!("Git 被呼叫")
        }
        fn stash_count(&self, _: &Path) -> Result<usize, String> {
            panic!("Git 被呼叫")
        }
        fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
            panic!("Git 被呼叫")
        }
        fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
            panic!("Git 被呼叫")
        }
    }
    for kind in [EntryKind::Worktree, EntryKind::Directory] {
        let dir = tempfile::tempdir().unwrap();
        let base = adapter();
        let mut a = CortexLegacy {
            config: base.config,
            host: base.host,
            writer: base.writer,
            journal: base.journal,
            git: NoGit,
            tracked: base.tracked,
            removal_journal: base.removal_journal,
        };
        a.config.home = dir.path().to_path_buf();
        a.host.borrow_mut().mode = 0;
        a.config.disable_inventory.entries.clear();
        a.config.disable_inventory.entries.push(DisableEntryRecord {
            id: "unit".into(),
            entrypoint: EntrypointDisableRecord::default(),
            kind: DisableEntryKind::UserTimer {
                unit: "x.timer".into(),
                wants: "~/wants".into(),
                service: "x.service".into(),
            },
        });
        let mut journal = a.journal.borrow_mut();
        journal
            .record_intent("unit", "disable", DisableOriginalRecord::None)
            .unwrap();
        journal
            .record_result("unit", "disable", "ok".into())
            .unwrap();
        drop(journal);
        a.config.inventory.entries.push(InventoryEntryRecord {
            path: "~/wants".into(),
            kind,
            ownership_evidence: "evidence".into(),
            users: vec![UserDispositionRecord {
                user: "user".into(),
                evidence: "disabled".into(),
            }],
            expected_identity: "fixed".into(),
            git_item: Some("git".into()),
            delete_preconditions: "stopped".into(),
            removal_step: "10".into(),
            absence_check: "stat".into(),
            symlink: None,
            children: if kind == EntryKind::Directory {
                vec!["~/wants/child".into()]
            } else {
                vec![]
            },
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
            rewritten_until_stop: false,
        });
        let path = dir.path().join("wants").to_str().unwrap().to_owned();
        if kind == EntryKind::Worktree {
            a.config.git.worktrees.push(GitWorktreeRecord {
                id: "git".into(),
                common_dir: dir.path().to_str().unwrap().into(),
                path,
                metadata: "metadata".into(),
                head_oid: "1".repeat(40),
                prunable: false,
                evidence: "test".into(),
            });
        } else {
            a.config.git.clones.push(GitCloneRecord {
                id: "git".into(),
                path: path.clone(),
                common_dir: dir.path().to_str().unwrap().into(),
                jobs_path: dir.path().to_str().unwrap().into(),
                field: "worktree".into(),
                value: path,
            });
        }
        let error = format!("{:?}", a.remove_all().unwrap_err());
        assert!(error.contains("停用連結種類不是 symlink"), "{error}");
    }
}

#[test]
fn probe_surfaces_skips_absent_copy_and_preserves_order() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("present")).unwrap();
    let mut a = adapter();
    a.config.home = dir.path().to_path_buf();
    let mut present = a.config.disable_inventory.entries[0].clone();
    present.id = "present".into();
    present.kind = DisableEntryKind::ProgramCopy {
        path: "~/present".into(),
        directory: true,
    };
    a.config.disable_inventory.entries.push(present);
    a.config.probes.remove("~/copy");
    a.config.probes.insert(
        "~/present".into(),
        ("~/venv/bin/python".into(), "module".into()),
    );
    a.host.borrow_mut().mode = 0;
    assert_eq!(
        a.probe_surfaces().unwrap(),
        vec![("copy".into(), true), ("present".into(), true)]
    );
    assert_eq!(a.host.borrow().copy_calls, vec!["~/present"]);
    a.host.borrow_mut().mode = 0o755;
    assert_eq!(
        a.probe_surfaces().unwrap(),
        vec![("copy".into(), true), ("present".into(), false)]
    );
}

/// 第 10 步（刪除）中斷後續跑：以真實檔案系統重現 pipx venv 形狀（dogfood-b1-removalresume）。
#[cfg(target_os = "linux")]
mod removal_resume {
    use super::super::cortex_inventory::{
        build_executable, EntryKind, InventoryEntryRecord, SymlinkIdentityRecord,
        UserDispositionRecord,
    };
    use super::super::cortex_removal::removal_item_id;
    use super::super::cortex_removal::{plan_removal, RemovalActionRecord, RemovalIdentityRecord};
    use super::super::cortex_removal_exec::RemovalJournalPort;
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::rc::Rc;

    const PKG: &str = "~/v/lib/py/site-packages/pc";
    const CONSOLE: &str = "~/v/bin/cortex";

    struct JournalState {
        inner: MemoryRemovalJournalRecord,
        writes: usize,
        fail_at: Option<usize>,
    }
    /// 可共用、可在第 n 次寫入注入一次失敗的刪除 journal。
    #[derive(Clone)]
    struct SharedJournal(Rc<RefCell<JournalState>>);
    impl SharedJournal {
        fn new(fail_at: Option<usize>) -> Self {
            Self(Rc::new(RefCell::new(JournalState {
                inner: MemoryRemovalJournalRecord::default(),
                writes: 0,
                fail_at,
            })))
        }
        fn armed(&self) -> bool {
            self.0.borrow().fail_at.is_some()
        }
        fn tick(&self) -> Result<(), String> {
            let mut state = self.0.borrow_mut();
            if state.fail_at == Some(state.writes) {
                state.fail_at = None;
                return Err("注入的 journal 寫入失敗".into());
            }
            state.writes += 1;
            Ok(())
        }
    }
    impl RemovalJournalPort for SharedJournal {
        fn intent(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.0.borrow().inner.intent(id, action)
        }
        fn completed(&self, id: &str, action: &RemovalActionRecord) -> Result<bool, String> {
            self.0.borrow().inner.completed(id, action)
        }
        fn record_intent(&mut self, id: &str, action: &RemovalActionRecord) -> Result<(), String> {
            self.tick()?;
            self.0.borrow_mut().inner.record_intent(id, action)
        }
        fn record_completed(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<(), String> {
            self.tick()?;
            self.0.borrow_mut().inner.record_completed(id, action)
        }
        fn record_intent_original(
            &mut self,
            id: &str,
            action: &RemovalActionRecord,
            original: serde_json::Value,
        ) -> Result<(), String> {
            self.tick()?;
            self.0
                .borrow_mut()
                .inner
                .record_intent_original(id, action, original)
        }
        fn original(
            &self,
            id: &str,
            action: &RemovalActionRecord,
        ) -> Result<Option<serde_json::Value>, String> {
            self.0.borrow().inner.original(id, action)
        }
    }

    type Legacy = CortexLegacy<
        SystemHostOpsPort,
        FakeWriter,
        MemoryDisableJournalRecord,
        CommandGitPort,
        GitTrackedFilesPort,
        SharedJournal,
    >;

    fn item(path: &str, kind: EntryKind, children: &[&str]) -> InventoryEntryRecord {
        InventoryEntryRecord {
            path: path.into(),
            kind,
            ownership_evidence: "synthetic venv".into(),
            users: vec![UserDispositionRecord {
                user: "synthetic".into(),
                evidence: "disabled".into(),
            }],
            expected_identity: "fixed".into(),
            git_item: None,
            delete_preconditions: "stopped".into(),
            removal_step: "10".into(),
            absence_check: "stat".into(),
            symlink: (kind == EntryKind::Symlink).then(|| SymlinkIdentityRecord {
                link_identity: "link".into(),
                target: "/usr/bin/python3".into(),
            }),
            children: children.iter().map(|c| (*c).into()).collect(),
            entrypoint: None,
            pending_dependency: None,
            container: None,
            vanishes_on_stop: false,
            rewritten_until_stop: false,
        }
    }

    fn expand(home: &Path, path: &str) -> PathBuf {
        home.join(path.strip_prefix("~/").unwrap())
    }

    struct Env {
        _dir: tempfile::TempDir,
        home: PathBuf,
        config: serde_json::Value,
        journal: SharedJournal,
    }

    impl Env {
        fn new(fail_at: Option<usize>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().canonicalize().unwrap();
            let pkg = expand(&home, PKG);
            std::fs::create_dir_all(&pkg).unwrap();
            std::fs::create_dir_all(home.join("v/bin")).unwrap();
            std::fs::write(pkg.join("__init__.py"), "x = 1\n").unwrap();
            std::fs::write(home.join("v/bin/cortex"), "#!console\n").unwrap();
            std::os::unix::fs::symlink("/usr/bin/python3", home.join("v/bin/python")).unwrap();
            std::fs::write(home.join("outside.txt"), "keep").unwrap();
            let entries = vec![
                item("~/v", EntryKind::Directory, &["~/v/bin", "~/v/lib"]),
                item(
                    "~/v/bin",
                    EntryKind::Directory,
                    &["~/v/bin/cortex", "~/v/bin/python"],
                ),
                item(CONSOLE, EntryKind::File, &[]),
                item("~/v/bin/python", EntryKind::Symlink, &[]),
                item("~/v/lib", EntryKind::Directory, &["~/v/lib/py"]),
                item(
                    "~/v/lib/py",
                    EntryKind::Directory,
                    &["~/v/lib/py/site-packages"],
                ),
                item("~/v/lib/py/site-packages", EntryKind::Directory, &[PKG]),
                item(
                    PKG,
                    EntryKind::Directory,
                    &["~/v/lib/py/site-packages/pc/__init__.py"],
                ),
                item(
                    "~/v/lib/py/site-packages/pc/__init__.py",
                    EntryKind::File,
                    &[],
                ),
            ];
            let identities: serde_json::Map<_, _> = entries
                .iter()
                .map(|entry| {
                    let meta = std::fs::symlink_metadata(expand(&home, &entry.path)).unwrap();
                    (
                        removal_item_id(entry).unwrap(),
                        serde_json::to_value(RemovalIdentityRecord {
                            device: meta.dev(),
                            inode: meta.ino(),
                        })
                        .unwrap(),
                    )
                })
                .collect();
            let copy = |id: &str, path: &str, directory: bool| DisableEntryRecord {
                id: id.into(),
                entrypoint: EntrypointDisableRecord {
                    block_method: "mode".into(),
                    applicable_identities: "user".into(),
                    verify_method: "import".into(),
                },
                kind: DisableEntryKind::ProgramCopy {
                    path: path.into(),
                    directory,
                },
            };
            let config = serde_json::json!({
                "home": home,
                "disable_inventory": DisableInventoryRecord {
                    schema_version: 1,
                    entries: vec![copy("pkg", PKG, true), copy("console", CONSOLE, false)],
                    protected_paths: vec![],
                    content_checks: vec![],
                    legacy_command_fragments: vec!["zz-no-such-fragment-b1".into()],
                    migrated_since_unix: 100,
                    cortex_command_marker: "zz-no-such-marker-b1".into(),
                },
                "probes": {
                    PKG: ["~/v/bin/python", "paulsha_cortex.control.client"],
                    CONSOLE: ["~/v/bin/python", "paulsha_cortex.cli"],
                },
                "authority_roots": [],
                "absent_roots": [],
                "inventory": InventoryDocumentRecord {
                    schema_version: 1,
                    entries,
                    findings: vec![],
                    protected_paths: vec![],
                },
                "identities": identities,
                "git": GitRecord { schema_version: 1, refs: vec![], worktrees: vec![], clones: vec![] },
                "restart_period_secs": 300,
            });
            // 與正式交接一致：副本權限先停用為 000（目錄先於其內檔案無關，兩者皆在 000）。
            for path in [PKG, CONSOLE] {
                std::fs::set_permissions(
                    expand(&home, path),
                    std::fs::Permissions::from_mode(0o000),
                )
                .unwrap();
            }
            Self {
                _dir: dir,
                home,
                config,
                journal: SharedJournal::new(fail_at),
            }
        }

        /// 以同一檔案系統與 journal 建立新的 adapter（模擬程序重新啟動）。
        fn legacy(&self) -> Legacy {
            let config: CortexAdapterConfigRecord =
                serde_json::from_value(self.config.clone()).unwrap();
            CortexLegacy {
                host: RefCell::new(SystemHostOpsPort::new(
                    "/nonexistent/systemctl",
                    self.home.clone(),
                    vec![self.home.clone()],
                )),
                config,
                writer: FakeWriter::default(),
                journal: RefCell::new(MemoryDisableJournalRecord::default()),
                git: CommandGitPort,
                tracked: GitTrackedFilesPort,
                removal_journal: RefCell::new(self.journal.clone()),
            }
        }

        fn mode(&self, path: &str) -> u32 {
            std::fs::symlink_metadata(expand(&self.home, path))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777
        }

        fn entry_id(&self, path: &str) -> String {
            let config: CortexAdapterConfigRecord =
                serde_json::from_value(self.config.clone()).unwrap();
            let entry = config
                .inventory
                .entries
                .iter()
                .find(|e| e.path == path)
                .unwrap();
            removal_item_id(entry).unwrap()
        }

        fn assert_outside_untouched(&self) {
            assert_eq!(
                std::fs::read(self.home.join("outside.txt")).unwrap(),
                b"keep"
            );
        }
    }

    fn all_disabled(a: &Legacy) -> bool {
        a.probe_surfaces()
            .unwrap()
            .iter()
            .all(|(_, disabled)| *disabled)
    }

    /// 在刪除 journal 的每一次寫入注入一次失敗，續跑都必須完成。
    #[test]
    fn every_journal_write_fault_can_resume_to_completion() {
        let mut faults = 0;
        for n in 0..200 {
            let env = Env::new(Some(n));
            let first = env.legacy();
            assert!(all_disabled(&first), "n={n}: 中斷前應已停用");
            let outcome = first.remove_all();
            if outcome.is_ok() {
                // 失敗點超過寫入總數，代表全部寫入都已輪過。
                assert!(env.journal.armed(), "n={n}");
                break;
            }
            assert!(!env.journal.armed(), "n={n}: 錯誤必須來自注入的失敗");
            faults += 1;
            let resumed = env.legacy();
            assert!(
                all_disabled(&resumed),
                "n={n}: 中斷後 probe_surfaces 應仍為已停用"
            );
            assert!(
                resumed
                    .writers_can_restart()
                    .unwrap()
                    .iter()
                    .all(|(_, restart)| !restart),
                "n={n}: 中斷後 writers 應不可復活"
            );
            resumed
                .remove_all()
                .unwrap_or_else(|e| panic!("n={n}: {e:?}"));
            assert!(resumed.verify_absent().unwrap(), "n={n}");
            assert!(!env.home.join("v").exists(), "n={n}");
            env.assert_outside_untouched();
        }
        // 至少涵蓋每個副本的 RestoreMode 與刪除各項的意圖與完成。
        assert!(faults >= 10, "只注入了 {faults} 次");
    }

    /// 找出剛好完成恢復目錄權限、但刪除尚未結束的中斷點。
    fn interrupted_after_restore() -> Env {
        for n in 0..200 {
            let env = Env::new(Some(n));
            let a = env.legacy();
            if a.remove_all().is_ok() {
                break;
            }
            if env.mode(PKG) == 0o700 && env.mode(CONSOLE) == 0 {
                return env;
            }
        }
        panic!("找不到目錄已恢復為 0700 的中斷點");
    }

    #[test]
    fn mode_changed_during_removal_is_blocked() {
        let env = interrupted_after_restore();
        std::fs::set_permissions(
            expand(&env.home, PKG),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let a = env.legacy();
        assert!(a
            .probe_surfaces()
            .unwrap()
            .contains(&("pkg".to_owned(), false)));
        assert!(a
            .writers_can_restart()
            .unwrap()
            .contains(&("pkg".to_owned(), true)));
    }

    #[test]
    fn replaced_inode_during_removal_is_blocked() {
        let env = interrupted_after_restore();
        let console = expand(&env.home, CONSOLE);
        std::fs::set_permissions(&console, std::fs::Permissions::from_mode(0o600)).unwrap();
        // 保留原檔（改名）使舊 inode 不會被重用，再建立替代檔。
        let kept = console.with_extension("orig");
        std::fs::rename(&console, &kept).unwrap();
        let old_ino = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&kept).unwrap());
        for mode in [0o600, 0] {
            std::fs::write(&console, "other").unwrap();
            let new_ino =
                std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&console).unwrap());
            assert_ne!(old_ino, new_ino);
            std::fs::set_permissions(&console, std::fs::Permissions::from_mode(mode)).unwrap();
            let a = env.legacy();
            assert!(a
                .probe_surfaces()
                .unwrap()
                .contains(&("console".to_owned(), false)));
            if mode != 0 {
                assert!(a
                    .writers_can_restart()
                    .unwrap()
                    .contains(&("console".to_owned(), true)));
            }
            std::fs::set_permissions(&console, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::remove_file(&console).unwrap();
        }
    }

    #[test]
    fn restored_mode_without_restore_intent_is_blocked() {
        let env = Env::new(None);
        // 第 10 步已開始（有一筆 Remove 意圖），但副本沒有 RestoreMode 意圖。
        env.journal
            .clone()
            .record_intent(
                &env.entry_id("~/v/lib/py/site-packages/pc/__init__.py"),
                &RemovalActionRecord::Remove,
            )
            .unwrap();
        std::fs::set_permissions(
            expand(&env.home, PKG),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let a = env.legacy();
        assert!(a
            .probe_surfaces()
            .unwrap()
            .contains(&("pkg".to_owned(), false)));
        assert!(a
            .writers_can_restart()
            .unwrap()
            .contains(&("pkg".to_owned(), true)));
    }

    #[test]
    fn restore_intent_with_wrong_mode_is_blocked() {
        let env = interrupted_after_restore();
        std::fs::set_permissions(
            expand(&env.home, PKG),
            std::fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        let a = env.legacy();
        assert!(!all_disabled(&a));
    }

    #[test]
    fn before_step_ten_zero_mode_with_successful_import_is_not_disabled() {
        let mut env = Env::new(None);
        env.config["probes"][PKG] = serde_json::json!(["~/v/bin/python", "json"]);
        let a = env.legacy();
        assert!(a
            .probe_surfaces()
            .unwrap()
            .contains(&("pkg".to_owned(), false)));
        // 第 10 步尚未開始：失敗的匯入加權限 000 才算已停用。
        env.config["probes"][PKG] = serde_json::json!(["~/v/bin/python", "paulsha_cortex.x"]);
        assert!(all_disabled(&env.legacy()));
        assert!(env
            .legacy()
            .writers_can_restart()
            .unwrap()
            .iter()
            .all(|(_, restart)| !restart));
    }

    #[test]
    fn removal_plan_identity_and_order_are_stable() {
        use sha2::{Digest, Sha256};
        let env = Env::new(None);
        let config: CortexAdapterConfigRecord = serde_json::from_value(env.config.clone()).unwrap();
        let executable = build_executable(&config.inventory).unwrap();
        let home = env.home.to_str().unwrap();
        let disabled = vec![PKG.to_owned(), CONSOLE.to_owned()];
        let steps = plan_removal(&executable.entries, home, &disabled).unwrap();
        for step in &steps {
            let canonical =
                serde_json::to_vec(&serde_json::to_value(&step.entry).unwrap()).unwrap();
            assert_eq!(step.id, format!("{:x}", Sha256::digest(canonical)));
        }
        let order: Vec<_> = steps
            .iter()
            .map(|s| {
                (
                    s.entry.path.clone(),
                    matches!(s.action, RemovalActionRecord::Remove),
                )
            })
            .collect();
        // 目錄型恢復在最前，之後依深度由深到淺；檔案恢復緊接在其刪除之前。
        assert_eq!(order[0], (PKG.to_owned(), false));
        assert_eq!(order.len(), 9 + 2);
        let console_restore = order.iter().position(|o| *o == (CONSOLE.to_owned(), false));
        let console_remove = order.iter().position(|o| *o == (CONSOLE.to_owned(), true));
        assert_eq!(console_restore.unwrap() + 1, console_remove.unwrap());
        assert_eq!(order.last().unwrap(), &("~/v".to_owned(), true));
    }
}
