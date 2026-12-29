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

use super::cortex_disable::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

fn sample() -> (
    DisableInventoryRecord,
    HashMap<String, (String, String)>,
    TestHost,
) {
    let metadata = || super::cortex_inventory::EntrypointDisableRecord {
        block_method: "stop".into(),
        applicable_identities: "user".into(),
        verify_method: "check".into(),
    };
    let mut entries = vec![
        DisableEntryRecord {
            id: "timer".into(),
            entrypoint: metadata(),
            kind: DisableEntryKind::UserTimer {
                unit: "timer".into(),
                wants: "~/timer-wants".into(),
                service: "manager".into(),
            },
        },
        DisableEntryRecord {
            id: "manager".into(),
            entrypoint: metadata(),
            kind: DisableEntryKind::UserService {
                unit: "manager".into(),
                wants: None,
            },
        },
        DisableEntryRecord {
            id: "monitor".into(),
            entrypoint: metadata(),
            kind: DisableEntryKind::UserService {
                unit: "monitor".into(),
                wants: Some("~/monitor-wants".into()),
            },
        },
    ];
    let mut probes = HashMap::new();
    let mut copies = HashMap::new();
    for i in 0..4 {
        let path = format!("~/copy{i}");
        entries.push(DisableEntryRecord {
            id: format!("copy{i}"),
            entrypoint: metadata(),
            kind: DisableEntryKind::ProgramCopy {
                path: path.clone(),
                directory: i % 2 == 0,
            },
        });
        probes.insert(path.clone(), ("python".into(), "module".into()));
        copies.insert(
            path,
            HostCopyRecord {
                device: 1,
                inode: i + 1,
                mode: 0o755,
            },
        );
    }
    let inventory = DisableInventoryRecord {
        schema_version: 1,
        entries,
        protected_paths: vec!["~/venv".into(), "~/bin/psc".into(), "~/local/psc".into()],
        content_checks: vec![ContentCheckRecord {
            path: "~/script".into(),
            forbidden: vec!["old".into()],
        }],
        legacy_command_fragments: vec!["legacy".into()],
        migrated_since_unix: 100,
        cortex_command_marker: "cortex".into(),
    };
    let mut units = HashMap::new();
    for unit in ["timer", "manager", "monitor"] {
        units.insert(
            unit.to_string(),
            HostUnitRecord {
                facts: UnitFacts {
                    unit_file_state: if unit == "manager" {
                        "disabled"
                    } else {
                        "enabled"
                    }
                    .into(),
                    active_state: "active".into(),
                    wants_exists: (unit != "manager").then_some(true),
                },
                main_pid: 1,
            },
        );
    }
    let host = TestHost {
        units,
        copies,
        processes: vec![HostProcessRecord {
            pid: 42,
            uid: 1,
            command_line: "cortex".into(),
            started_ticks: 12,
            started_unix: 200,
        }],
        ..Default::default()
    };
    (inventory, probes, host)
}

#[derive(Default)]
struct TestHost {
    events: Rc<RefCell<Vec<String>>>,
    units: HashMap<String, HostUnitRecord>,
    copies: HashMap<String, HostCopyRecord>,
    processes: Vec<HostProcessRecord>,
    changes: Vec<String>,
    hits: bool,
    missing_wants: bool,
    import_succeeds: bool,
    fail_at: Option<usize>,
}
impl TestHost {
    fn change(&mut self, value: String) -> Result<(), String> {
        self.events.borrow_mut().push(format!("change:{value}"));
        if self.fail_at == Some(self.changes.len()) {
            self.fail_at = None;
            return Err("interrupted".into());
        }
        self.changes.push(value);
        Ok(())
    }
}
impl HostOpsPort for TestHost {
    fn unit(&mut self, unit: &str, wants: Option<&str>) -> Result<HostUnitRecord, String> {
        self.events
            .borrow_mut()
            .push(format!("unit:{unit}:{wants:?}"));
        Ok(self.units[unit].clone())
    }
    fn stop_disable(&mut self, unit: &str) -> Result<(), String> {
        self.change(format!("disable:{unit}"))?;
        let state = &mut self.units.get_mut(unit).unwrap().facts;
        state.unit_file_state = "disabled".into();
        state.active_state = "inactive".into();
        if state.wants_exists.is_some() {
            state.wants_exists = if self.missing_wants {
                None
            } else {
                Some(false)
            };
        }
        Ok(())
    }
    fn enable(&mut self, unit: &str) -> Result<(), String> {
        self.change(format!("enable:{unit}"))?;
        let state = &mut self.units.get_mut(unit).unwrap().facts;
        state.unit_file_state = "enabled".into();
        if state.wants_exists.is_some() {
            state.wants_exists = Some(true);
        }
        Ok(())
    }
    fn start(&mut self, unit: &str) -> Result<(), String> {
        self.change(format!("start:{unit}"))?;
        self.units.get_mut(unit).unwrap().facts.active_state = "active".into();
        Ok(())
    }
    fn processes(&mut self) -> Result<Vec<HostProcessRecord>, String> {
        self.events.borrow_mut().push("processes".into());
        Ok(self.processes.clone())
    }
    fn stop_process(&mut self, pid: u32, ticks: u64) -> Result<(), String> {
        self.change(format!("stop:{pid}:{ticks}"))?;
        self.processes
            .retain(|p| (p.pid, p.started_ticks) != (pid, ticks));
        Ok(())
    }
    fn import_succeeds(&mut self, python: &str, module: &str) -> Result<bool, String> {
        self.events
            .borrow_mut()
            .push(format!("import:{python}:{module}"));
        Ok(self.import_succeeds)
    }
    fn content_hits(&mut self, path: &str, forbidden: &[String]) -> Result<Vec<String>, String> {
        self.events
            .borrow_mut()
            .push(format!("content:{path}:{forbidden:?}"));
        Ok(if self.hits {
            vec!["old".into()]
        } else {
            vec![]
        })
    }
    fn copy(&mut self, path: &str) -> Result<HostCopyRecord, String> {
        self.events.borrow_mut().push(format!("copy:{path}"));
        Ok(self.copies[path].clone())
    }
    fn set_copy_mode(
        &mut self,
        path: &str,
        device: u64,
        inode: u64,
        mode: u32,
    ) -> Result<u32, String> {
        self.events
            .borrow_mut()
            .push(format!("identity:{path}:{device}:{inode}:{mode}"));
        self.change(format!("mode:{path}:{mode}"))?;
        let copy = self.copies.get_mut(path).unwrap();
        assert_eq!((copy.device, copy.inode), (device, inode));
        let old = copy.mode;
        copy.mode = mode;
        Ok(old)
    }
}

#[test]
fn import_after_restrict_keeps_intent_unfinished_and_stops_execution() {
    let (inventory, probes, mut host) = sample();
    host.import_succeeds = true;
    let mut journal = MemoryDisableJournalRecord::default();
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    assert_eq!(
        host.changes,
        [
            "disable:timer",
            "disable:manager",
            "disable:monitor",
            "mode:~/copy0:0"
        ]
    );
    assert!(journal.original("copy0", "restrict").unwrap().is_some());
    assert!(!journal.completed("copy0", "restrict").unwrap());
}

#[test]
fn missing_wants_after_disable_preserves_unfinished_intent() {
    let (inventory, probes, mut host) = sample();
    host.missing_wants = true;
    let mut journal = MemoryDisableJournalRecord::default();
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    assert_eq!(host.changes, ["disable:timer"]);
    assert!(!journal.completed("timer", "disable").unwrap());
    assert!(journal.original("timer", "disable").unwrap().is_some());
}

#[test]
fn c9_cortex_entrypoints_disabled_gb10_order_and_restore_resume() {
    let (inventory, probes, mut host) = sample();
    let mut journal = MemoryDisableJournalRecord::default();
    host.fail_at = Some(5);
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
    assert_eq!(
        host.changes,
        [
            "disable:timer",
            "disable:manager",
            "disable:monitor",
            "mode:~/copy0:0",
            "mode:~/copy1:0",
            "mode:~/copy2:0",
            "mode:~/copy3:0",
            "stop:42:12"
        ]
    );
    assert_eq!(
        journal.original("timer", "disable").unwrap(),
        Some(DisableOriginalRecord::Unit {
            enabled: true,
            active: true
        })
    );
    assert_eq!(
        journal.original("copy0", "restrict").unwrap(),
        Some(DisableOriginalRecord::Copy {
            device: 1,
            inode: 1,
            mode: 0o755
        })
    );
    assert!(verify_disabled(&inventory, &mut host, &probes)
        .unwrap()
        .entries
        .iter()
        .all(|(_, ok)| *ok));
    host.fail_at = Some(host.changes.len() + 5);
    assert!(restore(&inventory, &mut host, &mut journal).is_err());
    restore(&inventory, &mut host, &mut journal).unwrap();
    assert_eq!(
        &host.changes[8..],
        [
            "mode:~/copy3:493",
            "mode:~/copy2:493",
            "mode:~/copy1:493",
            "mode:~/copy0:493",
            "enable:timer",
            "enable:monitor",
            "start:timer",
            "start:manager",
            "start:monitor"
        ]
    );
}

#[test]
fn restore_resume_rejects_replaced_completed_copy_before_enabling_units() {
    let (inventory, probes, mut host) = sample();
    let mut journal = MemoryDisableJournalRecord::default();
    execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
    host.fail_at = Some(host.changes.len() + 5);
    assert!(restore(&inventory, &mut host, &mut journal).is_err());
    assert!(journal.completed("copy0", "restore_mode").unwrap());
    host.copies.get_mut("~/copy0").unwrap().inode += 1;
    let changes = host.changes.clone();
    assert!(restore(&inventory, &mut host, &mut journal).is_err());
    assert_eq!(host.changes, changes);
}

#[test]
fn preflight_blocks_content_and_old_process_without_mutation() {
    let (inventory, probes, mut host) = sample();
    let mut journal = MemoryDisableJournalRecord::default();
    host.hits = true;
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    host.hits = false;
    host.processes[0].command_line = "legacy".into();
    host.processes[0].started_unix = 99;
    assert!(execute_disable(&inventory, &mut host, &mut journal, &probes).is_err());
    assert!(host.changes.is_empty());
}

struct RejectJournal;
impl DisableJournalPort for RejectJournal {
    fn record_intent(&mut self, _: &str, _: &str, _: DisableOriginalRecord) -> Result<(), String> {
        Err("intent failed".into())
    }
    fn record_result(&mut self, _: &str, _: &str, _: String) -> Result<(), String> {
        unreachable!()
    }
    fn completed(&self, _: &str, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    fn original(&self, _: &str, _: &str) -> Result<Option<DisableOriginalRecord>, String> {
        Ok(None)
    }
}

#[test]
fn failed_intent_prevents_mutation() {
    let (inventory, probes, mut host) = sample();
    assert!(execute_disable(&inventory, &mut host, &mut RejectJournal, &probes).is_err());
    assert!(host.changes.is_empty());
}

#[test]
fn verification_returns_entry_results_and_rejects_missing_facts() {
    let (inventory, probes, mut host) = sample();
    let evaluation = verify_disabled(&inventory, &mut host, &probes).unwrap();
    assert_eq!(evaluation.entries.len(), 7);
    assert!(evaluation.entries.iter().all(|(_, ok)| !ok));
    host.units.get_mut("timer").unwrap().facts.wants_exists = None;
    assert!(verify_disabled(&inventory, &mut host, &probes).is_err());
}

#[test]
fn every_operation_records_intent_observation_and_result() {
    let (inventory, probes, mut host) = sample();
    let mut journal = EventJournal::new(host.events.clone());
    execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
    restore(&inventory, &mut host, &mut journal).unwrap();
    assert_event_order(&host.events.borrow());
}

struct EventJournal {
    inner: MemoryDisableJournalRecord,
    events: Rc<RefCell<Vec<String>>>,
    reject: Option<(String, String)>,
}
impl EventJournal {
    fn new(events: Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            inner: MemoryDisableJournalRecord::default(),
            events,
            reject: None,
        }
    }
}
impl DisableJournalPort for EventJournal {
    fn record_intent(
        &mut self,
        id: &str,
        step: &str,
        original: DisableOriginalRecord,
    ) -> Result<(), String> {
        self.events
            .borrow_mut()
            .push(format!("intent:{id}:{step}:{original:?}"));
        if self
            .reject
            .as_ref()
            .is_some_and(|(i, s)| i == id && s == step)
        {
            return Err("intent failed".into());
        }
        self.inner.record_intent(id, step, original)
    }
    fn record_result(&mut self, id: &str, step: &str, observation: String) -> Result<(), String> {
        self.events
            .borrow_mut()
            .push(format!("result:{id}:{step}:{observation}"));
        self.inner.record_result(id, step, observation)
    }
    fn completed(&self, id: &str, step: &str) -> Result<bool, String> {
        self.inner.completed(id, step)
    }
    fn original(&self, id: &str, step: &str) -> Result<Option<DisableOriginalRecord>, String> {
        self.inner.original(id, step)
    }
}

fn assert_event_order(events: &[String]) {
    let operations = [
        ("timer", "disable", "disable:timer", "unit:timer:"),
        ("manager", "disable", "disable:manager", "unit:manager:"),
        ("monitor", "disable", "disable:monitor", "unit:monitor:"),
        ("copy0", "restrict", "mode:~/copy0:0", "copy:~/copy0"),
        ("copy1", "restrict", "mode:~/copy1:0", "copy:~/copy1"),
        ("copy2", "restrict", "mode:~/copy2:0", "copy:~/copy2"),
        ("copy3", "restrict", "mode:~/copy3:0", "copy:~/copy3"),
        ("42:12", "stop_process", "stop:42:12", "processes"),
        ("copy3", "restore_mode", "mode:~/copy3:493", "copy:~/copy3"),
        ("copy2", "restore_mode", "mode:~/copy2:493", "copy:~/copy2"),
        ("copy1", "restore_mode", "mode:~/copy1:493", "copy:~/copy1"),
        ("copy0", "restore_mode", "mode:~/copy0:493", "copy:~/copy0"),
        ("timer", "enable", "enable:timer", "unit:timer:"),
        ("monitor", "enable", "enable:monitor", "unit:monitor:"),
        ("timer", "start", "start:timer", "unit:timer:"),
        ("manager", "start", "start:manager", "unit:manager:"),
        ("monitor", "start", "start:monitor", "unit:monitor:"),
    ];
    let mut previous = 0;
    for (id, step, change, observation) in operations {
        let intent = events
            .iter()
            .position(|e| e.starts_with(&format!("intent:{id}:{step}:")))
            .unwrap();
        let mutation = events
            .iter()
            .position(|e| e == &format!("change:{change}"))
            .unwrap();
        let result = events
            .iter()
            .position(|e| e.starts_with(&format!("result:{id}:{step}:")))
            .unwrap();
        assert!(
            previous <= intent && intent < mutation && mutation < result,
            "{id} {step}"
        );
        assert!(
            events[mutation + 1..result]
                .iter()
                .any(|e| e.starts_with(observation)),
            "{id} {step}"
        );
        previous = result;
    }
    let first = events
        .iter()
        .position(|e| e.starts_with("intent:"))
        .unwrap();
    for prefix in [
        "processes",
        "content:~/script:",
        "unit:timer:",
        "unit:manager:",
        "unit:monitor:",
        "copy:~/copy0",
        "copy:~/copy1",
        "copy:~/copy2",
        "copy:~/copy3",
        "import:python:module",
    ] {
        assert!(
            events[..first].iter().any(|e| e.starts_with(prefix)),
            "{prefix}"
        );
    }
    let stop_result = events
        .iter()
        .position(|e| e.starts_with("result:42:12:stop_process:"))
        .unwrap();
    let restore_intent = events
        .iter()
        .position(|e| e.starts_with("intent:copy3:restore_mode:"))
        .unwrap();
    for prefix in [
        "processes",
        "content:~/script:",
        "unit:timer:",
        "copy:~/copy3",
        "import:python:module",
    ] {
        assert!(
            events[stop_result + 1..restore_intent]
                .iter()
                .any(|e| e.starts_with(prefix)),
            "{prefix}"
        );
    }
}

#[test]
fn later_failed_intents_prevent_corresponding_mutations() {
    for (id, step, change, restoring) in [
        ("copy2", "restrict", "mode:~/copy2:0", false),
        ("42:12", "stop_process", "stop:42:12", false),
        ("copy2", "restore_mode", "mode:~/copy2:493", true),
        ("monitor", "enable", "enable:monitor", true),
        ("manager", "start", "start:manager", true),
    ] {
        let (inventory, probes, mut host) = sample();
        let mut journal = EventJournal::new(host.events.clone());
        if restoring {
            execute_disable(&inventory, &mut host, &mut journal, &probes).unwrap();
        }
        journal.reject = Some((id.into(), step.into()));
        let result = if restoring {
            restore(&inventory, &mut host, &mut journal)
        } else {
            execute_disable(&inventory, &mut host, &mut journal, &probes)
        };
        assert!(result.is_err(), "{id} {step}");
        assert!(
            !host.changes.iter().any(|event| event == change),
            "{id} {step}"
        );
        assert!(host
            .events
            .borrow()
            .iter()
            .any(|event| event.starts_with(&format!("intent:{id}:{step}:"))));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn system_process_stat_parses_parentheses_and_boot_time() {
    use super::cortex_disable_exec::{parse_boot_time, parse_process_stat, unix_start_time};
    let stat = "42 (a tricky ) name) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 250 20";
    assert_eq!(parse_process_stat(stat).unwrap(), ('S', 250));
    assert_eq!(parse_boot_time("cpu 1 2\nbtime 1000\n").unwrap(), 1000);
    assert_eq!(unix_start_time(1000, 250, 100).unwrap(), 1002);
}

#[cfg(target_os = "linux")]
#[test]
fn process_stat_stops_at_start_time_and_preserves_field_errors() {
    use super::cortex_disable_exec::parse_process_stat;
    let prefix = "1 (a ) b) R\t1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18";
    assert_eq!(
        parse_process_stat(&format!("{prefix}\u{a0}{} ignored", u64::MAX)),
        Ok(('R', u64::MAX))
    );
    for (input, error) in [
        ("1 (a", "程序 stat 格式錯誤"),
        ("1 (a) ", "缺少程序狀態"),
        (prefix, "缺少程序啟動時間"),
        (&format!("{prefix} -1 22"), "程序啟動時間錯誤"),
    ] {
        assert_eq!(parse_process_stat(input).unwrap_err(), error);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn system_host_checks_units_copies_and_process_identity() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let systemctl = root.join("systemctl");
    let log = root.join("calls");
    super::test_exec::write_executable_without_write_fd(&systemctl, &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$2\" = show ]; then printf 'MainPID=123\\nActiveState=active\\nUnitFileState=enabled\\n'; fi\n", log.display()));
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut host = SystemHostOpsPort::new(&systemctl, root, vec![root.to_path_buf()]);
    let unit = host.unit("example.service", Some("~/missing")).unwrap();
    assert_eq!(unit.main_pid, 123);
    assert_eq!(unit.facts.unit_file_state, "enabled");
    assert_eq!(unit.facts.wants_exists, Some(false));
    host.stop_disable("example.service").unwrap();
    host.enable("example.service").unwrap();
    host.start("example.service").unwrap();
    let calls = std::fs::read_to_string(log).unwrap();
    assert!(calls.contains("--user disable --now -- example.service"));
    assert!(calls.contains("--user enable -- example.service"));
    assert!(calls.contains("--user start -- example.service"));
    std::fs::write(root.join("copy"), "abc forbidden").unwrap();
    let copy = host.copy("~/copy").unwrap();
    assert_eq!(
        host.content_hits("~/copy", &["forbidden".into()]).unwrap(),
        ["forbidden"]
    );
    assert!(host.copy("/outside").is_err());
    let previous = host
        .set_copy_mode("~/copy", copy.device, copy.inode, 0)
        .unwrap();
    assert_eq!(host.copy("~/copy").unwrap().mode, 0);
    host.set_copy_mode("~/copy", copy.device, copy.inode, previous)
        .unwrap();
    let mut child = Command::new("python3")
        .args([
            "-c",
            "import time; time.sleep(60)",
            "paulsha_cortex.monitor",
        ])
        .spawn()
        .unwrap();
    let pid = child.id();
    let process = host
        .processes()
        .unwrap()
        .into_iter()
        .find(|p| p.pid == pid)
        .unwrap();
    assert!(host.stop_process(pid, process.started_ticks + 1).is_err());
    assert!(child.try_wait().unwrap().is_none());
    host.stop_process(pid, process.started_ticks).unwrap();
    assert!(!host.processes().unwrap().iter().any(|p| p.pid == pid));
    child.wait().unwrap();
    assert!(host
        .import_succeeds("~/missing-python", "sample.cli")
        .is_err());
    assert!(host.import_succeeds("python3", "sample;bad").is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn system_host_import_probe_checks_venv_submodule() {
    use std::os::unix::fs::symlink;
    use std::process::Command;
    if rustix::process::geteuid().is_root() {
        eprintln!("略過：root 可繞過 mode 000 的讀取限制");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let python = Command::new("python3").args(["-c", "import os,sys; print(os.path.realpath(sys.executable)); print(f'{sys.version_info.major}.{sys.version_info.minor}')"]).output().unwrap();
    assert!(python.status.success());
    let output = String::from_utf8(python.stdout).unwrap();
    let mut lines = output.lines();
    let executable = std::path::Path::new(lines.next().unwrap());
    let version = lines.next().unwrap();
    let venv = temp.path().join("venv");
    std::fs::create_dir_all(venv.join("bin")).unwrap();
    std::fs::write(
        venv.join("pyvenv.cfg"),
        format!(
            "home = {}\ninclude-system-site-packages = false\n",
            executable.parent().unwrap().display()
        ),
    )
    .unwrap();
    symlink(executable, venv.join("bin/python")).unwrap();
    let package = venv.join(format!("lib/python{version}/site-packages/example_probe"));
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("__init__.py"), "").unwrap();
    std::fs::write(package.join("cli.py"), "").unwrap();
    let python = venv.join("bin/python");
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![venv]);
    let path = package.to_str().unwrap();
    let python = python.to_str().unwrap();
    let copy = host.copy(path).unwrap();
    assert!(host.import_succeeds(python, "example_probe.cli").unwrap());
    let mode = host
        .set_copy_mode(path, copy.device, copy.inode, 0)
        .unwrap();
    assert!(!host.import_succeeds(python, "example_probe.cli").unwrap());
    assert!(host.import_succeeds(python, "example_probe").unwrap());
    host.set_copy_mode(path, copy.device, copy.inode, mode)
        .unwrap();
    assert!(host.import_succeeds(python, "example_probe.cli").unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn system_host_executes_and_restores_four_copies() {
    use super::cortex_disable::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::process::Command;
    if rustix::process::geteuid().is_root() {
        eprintln!("略過：root 可繞過 mode 000 的讀取限制");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let query = Command::new("python3").args(["-c", "import os,sys; print(os.path.realpath(sys.executable)); print(f'{sys.version_info.major}.{sys.version_info.minor}')"]).output().unwrap();
    assert!(query.status.success());
    let output = String::from_utf8(query.stdout).unwrap();
    let mut lines = output.lines();
    let executable = std::path::Path::new(lines.next().unwrap());
    let version = lines.next().unwrap();
    let mut roots = Vec::new();
    let metadata = || super::cortex_inventory::EntrypointDisableRecord {
        block_method: "stop".into(),
        applicable_identities: "user".into(),
        verify_method: "check".into(),
    };
    let mut entries = vec![
        DisableEntryRecord {
            id: "timer".into(),
            entrypoint: metadata(),
            kind: DisableEntryKind::UserTimer {
                unit: "manager.timer".into(),
                wants: "~/timer-wants".into(),
                service: "manager.service".into(),
            },
        },
        DisableEntryRecord {
            id: "service".into(),
            entrypoint: metadata(),
            kind: DisableEntryKind::UserService {
                unit: "manager.service".into(),
                wants: Some("~/service-wants".into()),
            },
        },
    ];
    let systemctl = temp.path().join("systemctl");
    let calls = temp.path().join("calls");
    for unit in ["manager.timer", "manager.service"] {
        std::fs::write(temp.path().join(format!("{unit}.enabled")), "").unwrap();
        std::fs::write(temp.path().join(format!("{unit}.active")), "").unwrap();
    }
    symlink("manager.timer", temp.path().join("timer-wants")).unwrap();
    symlink("manager.service", temp.path().join("service-wants")).unwrap();
    super::test_exec::write_executable_without_write_fd(
        &systemctl,
        &format!(
            r#"#!/bin/sh
root='{root}'
printf '%s\n' "$*" >> "$root/calls"
case "$2" in
  show) unit="$7" ;;
  disable) unit="$5" ;;
  enable|start) unit="$4" ;;
  *) exit 1 ;;
esac
case "$unit" in
  manager.timer) wants="$root/timer-wants" ;;
  manager.service) wants="$root/service-wants" ;;
  *) exit 1 ;;
esac
case "$2" in
  show)
    enabled=disabled; active=inactive
    [ ! -f "$root/$unit.enabled" ] || enabled=enabled
    [ ! -f "$root/$unit.active" ] || active=active
    printf 'UnitFileState=%s\nActiveState=%s\nMainPID=0\n' "$enabled" "$active" ;;
  disable) rm -f "$root/$unit.enabled" "$root/$unit.active" "$wants" ;;
  enable) touch "$root/$unit.enabled"; ln -s "$unit" "$wants" ;;
  start) touch "$root/$unit.active" ;;
esac
"#,
            root = temp.path().display()
        ),
    );
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut probes = std::collections::HashMap::new();
    for n in 0..2 {
        let venv = temp.path().join(format!("venv{n}"));
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        std::fs::write(
            venv.join("pyvenv.cfg"),
            format!(
                "home = {}\ninclude-system-site-packages = false\n",
                executable.parent().unwrap().display()
            ),
        )
        .unwrap();
        symlink(executable, venv.join("bin/python")).unwrap();
        let package = venv.join(format!("lib/python{version}/site-packages/example_probe"));
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("__init__.py"), "").unwrap();
        std::fs::write(package.join("cli.py"), "").unwrap();
        let binary = venv.join("bin/cortex");
        std::fs::write(&binary, "test").unwrap();
        let python = venv.join("bin/python").to_str().unwrap().to_owned();
        for (i, path) in [package, binary].into_iter().enumerate() {
            let path = path.to_str().unwrap().to_owned();
            probes.insert(path.clone(), (python.clone(), "example_probe.cli".into()));
            entries.push(DisableEntryRecord {
                id: format!("copy{n}-{i}"),
                entrypoint: super::cortex_inventory::EntrypointDisableRecord {
                    block_method: "mode".into(),
                    applicable_identities: "user".into(),
                    verify_method: "import".into(),
                },
                kind: DisableEntryKind::ProgramCopy {
                    path,
                    directory: i == 0,
                },
            });
        }
        roots.push(venv);
    }
    let marker = format!("paulsha_cortex.monitor-{}", std::process::id());
    let mut child = Command::new("python3")
        .args(["-c", "import time; time.sleep(60)", &marker])
        .spawn()
        .unwrap();
    let inventory = DisableInventoryRecord {
        schema_version: 1,
        entries,
        protected_paths: vec![],
        content_checks: vec![],
        legacy_command_fragments: vec![],
        migrated_since_unix: 0,
        cortex_command_marker: marker,
    };
    let mut host = SystemHostOpsPort::new(&systemctl, temp.path(), roots);
    let mut journal = MemoryDisableJournalRecord::default();
    let originals: Vec<_> = inventory
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            DisableEntryKind::ProgramCopy { path, .. } => Some(host.copy(path).unwrap().mode),
            _ => None,
        })
        .collect();
    let result = execute_disable(&inventory, &mut host, &mut journal, &probes);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result.unwrap();
    assert!(!host
        .processes()
        .unwrap()
        .iter()
        .any(|p| p.pid == child.id()));
    child.wait().unwrap();
    for entry in &inventory.entries {
        if let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind {
            assert_eq!(host.copy(path).unwrap().mode, 0);
        }
    }
    for wants in ["timer-wants", "service-wants"] {
        assert!(std::fs::symlink_metadata(temp.path().join(wants)).is_err());
    }
    restore(&inventory, &mut host, &mut journal).unwrap();
    for (entry, mode) in inventory
        .entries
        .iter()
        .filter(|entry| matches!(entry.kind, DisableEntryKind::ProgramCopy { .. }))
        .zip(originals)
    {
        if let DisableEntryKind::ProgramCopy { path, .. } = &entry.kind {
            assert_eq!(host.copy(path).unwrap().mode, mode);
        }
    }
    for wants in ["timer-wants", "service-wants"] {
        assert!(std::fs::symlink_metadata(temp.path().join(wants))
            .unwrap()
            .file_type()
            .is_symlink());
    }
    let calls = std::fs::read_to_string(calls).unwrap();
    let changes: Vec<_> = calls
        .lines()
        .filter(|line| !line.starts_with("--user show "))
        .collect();
    assert_eq!(
        changes,
        [
            "--user disable --now -- manager.timer",
            "--user disable --now -- manager.service",
            "--user enable -- manager.timer",
            "--user enable -- manager.service",
            "--user start -- manager.timer",
            "--user start -- manager.service",
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn system_content_check_rejects_symlink_components() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("real")).unwrap();
    std::fs::write(temp.path().join("real/check"), "forbidden").unwrap();
    symlink("real", temp.path().join("link")).unwrap();
    symlink("real/check", temp.path().join("file-link")).unwrap();
    let mut host = SystemHostOpsPort::new("systemctl", temp.path(), vec![]);
    let forbidden = vec!["forbidden".to_string()];
    assert_eq!(
        host.content_hits("~/real/check", &forbidden).unwrap(),
        forbidden
    );
    assert!(host.content_hits("~/link/check", &forbidden).is_err());
    assert!(host.content_hits("~/file-link", &forbidden).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn missing_unit_load_state_accepts_empty_file_state() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("systemctl");
    super::test_exec::write_executable_without_write_fd(&script, "#!/bin/sh\nprintf 'LoadState=not-found\\nUnitFileState=\\nActiveState=inactive\\nMainPID=0\\n'\n");
    let mut host = SystemHostOpsPort::new(&script, temp.path(), vec![]);
    assert_eq!(
        host.unit("fixture.service", None)
            .unwrap()
            .facts
            .unit_file_state,
        "not-found"
    );
    super::test_exec::rewrite_executable_without_write_fd(&script, "#!/bin/sh\nprintf 'LoadState=loaded\\nUnitFileState=\\nActiveState=inactive\\nMainPID=0\\n'\n");
    assert!(host.unit("fixture.service", None).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn timer_without_main_pid_and_invalid_main_pid() {
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("systemctl");
    super::test_exec::write_executable_without_write_fd(
        &script,
        "#!/bin/sh\nprintf 'UnitFileState=disabled\\nActiveState=inactive\\n'\n",
    );
    let mut host = SystemHostOpsPort::new(&script, temp.path(), vec![]);
    assert_eq!(host.unit("cortex-manager.timer", None).unwrap().main_pid, 0);
    super::test_exec::rewrite_executable_without_write_fd(
        &script,
        "#!/bin/sh\nprintf 'UnitFileState=disabled\\nActiveState=inactive\\nMainPID=invalid\\n'\n",
    );
    assert!(host.unit("cortex-manager.timer", None).is_err());
}
