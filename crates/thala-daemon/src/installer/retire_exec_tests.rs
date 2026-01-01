use super::retire_exec::*;

#[test]
fn journal_requires_intent_before_result() {
    let mut journal = RetireMemoryJournalRecord::default();
    assert!(journal
        .record_result("preserve", serde_json::Value::Null)
        .is_err());
    journal.record_intent("preserve").unwrap();
    assert!(!journal.completed("preserve").unwrap());
    journal
        .record_result("preserve", serde_json::json!({"ok": true}))
        .unwrap();
    assert!(journal.completed("preserve").unwrap());
}

use super::retire::*;

#[derive(Default)]
struct Host {
    calls: Vec<String>,
    running: bool,
    bad_facts: bool,
    bad_preserve: bool,
    bad_readback: bool,
    fail_after: Option<usize>,
    reads: usize,
    claims: Vec<ReadbackCandidateRecord>,
    volumes: Vec<String>,
    removed: bool,
    fail_volume: bool,
    initially_open: bool,
    original_policy: Option<String>,
    keep_stopped: bool,
    fail_restore_consumers: bool,
    events: Option<std::rc::Rc<std::cell::RefCell<Vec<String>>>>,
}
impl Host {
    fn call(&mut self, name: &str) {
        self.calls.push(name.into());
        if let Some(events) = &self.events {
            events.borrow_mut().push(format!("host:{name}"));
        }
    }
}
fn file(path: &str) -> PreservedFileRecord {
    PreservedFileRecord {
        path: path.into(),
        sha256: "a".repeat(64),
        bytes: 1,
    }
}
impl RetireHostPort for Host {
    fn close_intake(&mut self) -> Result<(), String> {
        self.call("close");
        Ok(())
    }
    fn facts(&mut self) -> Result<RetireFactsRecord, String> {
        self.call("facts");
        Ok(RetireFactsRecord {
            intake_closed: Some(!self.initially_open || self.calls.iter().any(|c| c == "close")),
            open_claims: Some(u64::from(self.bad_facts)),
            active_attempts: Some(0),
            unreconciled_git_operations: Some(0),
            merge_queue_entries: Some(0),
        })
    }
    fn preserve(&mut self, _: i64) -> Result<PreservationManifestRecord, String> {
        self.call("preserve");
        Ok(PreservationManifestRecord {
            db_backup: file("db"),
            git_bundle: file("bundle"),
            container_config: file("config"),
            bundle_refs: vec![],
            evidence_files: vec![],
            retain_until_unix: if self.bad_preserve { 0 } else { 10 },
        })
    }
    fn expected_refs(&mut self) -> Result<Vec<PreservedRefRecord>, String> {
        Ok(vec![])
    }
    fn expected_evidence(&mut self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn min_retain_until_unix(&mut self) -> Result<i64, String> {
        Ok(10)
    }
    fn closed_claims(&mut self) -> Result<Vec<ReadbackCandidateRecord>, String> {
        self.call("claims");
        Ok(self.claims.clone())
    }
    fn readback(
        &mut self,
        sample: &ReadbackCandidateRecord,
        _: &PreservationManifestRecord,
    ) -> Result<ReadbackResultRecord, String> {
        self.call(&format!("read:{}", sample.claim_id));
        self.reads += 1;
        if self.fail_after == Some(self.reads) {
            return Err("中斷".into());
        }
        Ok(ReadbackResultRecord {
            claim_id: sample.claim_id.clone(),
            candidate_ok: !self.bad_readback,
            evidence_ok: true,
        })
    }
    fn set_restart_no(&mut self) -> Result<(), String> {
        self.call("restart");
        Ok(())
    }
    fn stop_container(&mut self) -> Result<(), String> {
        self.call("stop");
        Ok(())
    }
    fn container_running(&mut self) -> Result<Option<bool>, String> {
        self.call("running");
        Ok((!self.removed).then_some(self.running))
    }
    fn restart_policy(&mut self) -> Result<Option<String>, String> {
        Ok((!self.removed).then(|| self.original_policy.clone().unwrap_or_else(|| "no".into())))
    }
    fn restore_restart_policy(&mut self, policy: &str) -> Result<(), String> {
        self.call(&format!("restore:{policy}"));
        Ok(())
    }
    fn start_container(&mut self) -> Result<(), String> {
        self.call("start");
        self.running = !self.keep_stopped;
        Ok(())
    }
    fn restore_consumers(&mut self) -> Result<(), String> {
        self.call("restore_consumers");
        if self.fail_restore_consumers {
            return Err("中斷".into());
        }
        Ok(())
    }
    fn reopen_intake(&mut self) -> Result<(), String> {
        self.call("reopen");
        Ok(())
    }
    fn switch_consumers(&mut self) -> Result<(), String> {
        self.call("switch");
        Ok(())
    }
    fn remove_container(&mut self) -> Result<(), String> {
        self.call("remove_container");
        self.removed = true;
        Ok(())
    }
    fn existing_volumes(&mut self) -> Result<Vec<String>, String> {
        Ok(self.volumes.clone())
    }
    fn remove_volume(&mut self, name: &str) -> Result<(), String> {
        self.call(&format!("remove:{name}"));
        if self.fail_volume {
            return Err("中斷".into());
        }
        Ok(())
    }
}
fn claims() -> Vec<ReadbackCandidateRecord> {
    (0..3)
        .map(|i| ReadbackCandidateRecord {
            claim_id: format!("c{i}"),
            ship_ref: (i == 0).then(|| "ship".into()),
        })
        .collect()
}
#[test]
fn normal_and_blocked_flows() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host {
        claims: claims(),
        volumes: vec!["a".into(), "extra".into()],
        ..Default::default()
    };
    let mut journal = RetireMemoryJournalRecord::default();
    retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 0).unwrap();
    assert_eq!(
        host.calls,
        [
            "facts", "close", "facts", "preserve", "claims", "read:c0", "restart", "stop",
            "running", "switch"
        ]
    );
    assert_eq!(
        retire_irreversible(
            &mut host,
            &mut journal,
            &plan,
            &["a".into(), "b".into()],
            true
        )
        .unwrap(),
        vec!["a"]
    );
    assert!(!host.calls.contains(&"remove:extra".into()));
    for mode in 0..4 {
        let mut h = Host {
            claims: claims(),
            bad_facts: mode == 0,
            bad_preserve: mode == 1,
            bad_readback: mode == 2,
            running: mode == 3,
            ..Default::default()
        };
        let mut j = RetireMemoryJournalRecord::default();
        assert!(retire_before_irreversible(&mut h, &mut j, &plan, "seed", 1).is_err());
        assert!(!h.calls.contains(&"switch".into()));
        assert!(retire_irreversible(&mut h, &mut j, &plan, &[], true).is_err());
        assert!(!h.calls.contains(&"remove_container".into()));
    }
    let mut h = Host::default();
    let mut j = RetireMemoryJournalRecord::default();
    assert!(retire_irreversible(&mut h, &mut j, &plan, &[], false).is_err());
    assert!(h.calls.is_empty());
}
#[test]
fn readback_resumes_saved_samples() {
    let plan = retire_plan("container", &[]).unwrap();
    for failure in [2, 3] {
        let mut h = Host {
            claims: claims(),
            fail_after: Some(failure),
            ..Default::default()
        };
        let mut j = RetireMemoryJournalRecord::default();
        assert!(retire_before_irreversible(&mut h, &mut j, &plan, "seed", 3).is_err());
        let saved = j.result("preserve").unwrap().unwrap();
        assert!(!j.completed("readback").unwrap());
        h.calls.clear();
        h.claims.clear();
        h.fail_after = None;
        retire_before_irreversible(&mut h, &mut j, &plan, "different", 0).unwrap();
        assert_eq!(j.result("preserve").unwrap().unwrap(), saved);
        assert_eq!(h.calls.iter().filter(|c| c.starts_with("read:")).count(), 3);
        assert!(!h.calls.iter().any(|c| c == "preserve" || c == "claims"));
        h.calls.clear();
        retire_before_irreversible(&mut h, &mut j, &plan, "again", 0).unwrap();
        assert!(h.calls.is_empty());
    }
}

#[test]
fn persistent_journal_resumes_readback() {
    use thala_domain::replacement_fence::{
        InstallerBindingRecord, InstallerItemScopeKind, InstallerReplacementRecord,
        InstallerRunRecord,
    };
    for failure in [2, 3] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.json");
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
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let save_events = events.clone();
        let mut save = |run: &InstallerRunRecord| {
            let item = run.replacement.as_ref().unwrap().items.last().unwrap();
            save_events.borrow_mut().push(format!(
                "{}:{}",
                if item.observation.is_some() {
                    "result"
                } else {
                    "intent"
                },
                item.key.step
            ));
            std::fs::write(&path, serde_json::to_vec(run).unwrap()).map_err(|e| e.to_string())
        };
        let plan = retire_plan("container", &[]).unwrap();
        let mut host = Host {
            claims: claims(),
            fail_after: Some(failure),
            volumes: vec!["a".into()],
            events: Some(events.clone()),
            ..Default::default()
        };
        {
            let mut journal = RetireReplacementJournal::new(&mut run, &mut save).unwrap();
            assert!(
                retire_before_irreversible(&mut host, &mut journal, &plan, "first", 3).is_err()
            );
        }
        let mut run: InstallerRunRecord =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let saved: serde_json::Value = serde_json::from_str(
            run.replacement
                .as_ref()
                .unwrap()
                .items
                .iter()
                .find(|i| i.key.step == "preserve")
                .unwrap()
                .observation
                .as_ref()
                .unwrap(),
        )
        .unwrap();
        let expected: Vec<String> = saved["samples"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| format!("read:{}", s["claim_id"].as_str().unwrap()))
            .collect();
        host.calls.clear();
        host.claims.clear();
        host.fail_after = None;
        {
            let mut journal = RetireReplacementJournal::new(&mut run, &mut save).unwrap();
            assert!(!journal.completed("readback").unwrap());
            retire_before_irreversible(&mut host, &mut journal, &plan, "changed", 0).unwrap();
        }
        assert!(!host.calls.iter().any(|c| c == "preserve" || c == "claims"));
        assert_eq!(
            host.calls
                .iter()
                .filter(|c| c.starts_with("read:"))
                .cloned()
                .collect::<Vec<_>>(),
            expected
        );
        let mut run: InstallerRunRecord =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        host.calls.clear();
        {
            let mut journal = RetireReplacementJournal::new(&mut run, &mut save).unwrap();
            retire_before_irreversible(&mut host, &mut journal, &plan, "changed", 0).unwrap();
            assert!(host.calls.is_empty());
            host.fail_volume = true;
            assert!(
                retire_irreversible(&mut host, &mut journal, &plan, &["a".into()], true).is_err()
            );
        }
        let mut run: InstallerRunRecord =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        host.fail_volume = false;
        host.calls.clear();
        {
            let mut journal = RetireReplacementJournal::new(&mut run, &mut save).unwrap();
            assert_eq!(
                retire_irreversible(&mut host, &mut journal, &plan, &["a".into()], true).unwrap(),
                vec!["a"]
            );
        }
        assert!(!host
            .calls
            .iter()
            .any(|c| c == "running" || c == "remove_container"));
        let events = events.borrow();
        for (step, operation) in [
            ("close_writes", "close"),
            ("confirm_zeros", "facts"),
            ("preserve", "preserve"),
            ("readback", "read:"),
            ("disable_restart", "restart"),
            ("stop_container", "stop"),
            ("confirm_stopped", "running"),
            ("switch_consumers", "switch"),
            ("remove_container", "remove_container"),
            ("remove_volumes", "remove:a"),
        ] {
            let intent = events
                .iter()
                .position(|e| e == &format!("intent:{step}"))
                .unwrap();
            let operation = events
                .iter()
                .enumerate()
                .find(|(i, e)| *i > intent && e.starts_with(&format!("host:{operation}")))
                .map(|(i, _)| i)
                .unwrap();
            let result = events
                .iter()
                .position(|e| e == &format!("result:{step}"))
                .unwrap();
            assert!(
                intent < operation && operation < result,
                "{step}: {events:?}"
            );
        }
        let items = &run.replacement.unwrap().items;
        assert_eq!(
            items
                .iter()
                .map(|i| i.key.step.as_str())
                .collect::<Vec<_>>(),
            [
                "intake_original",
                "close_writes",
                "confirm_zeros",
                "preserve",
                "readback",
                "restart_original",
                "disable_restart",
                "stop_container",
                "confirm_stopped",
                "switch_consumers",
                "remove_container",
                "remove_volumes"
            ]
        );
        assert_eq!(items.len(), 12);
        assert!(items
            .iter()
            .all(|i| i.key.scope == InstallerItemScopeKind::Retire
                && i.key.id == "retire"
                && i.observation.is_some()));
    }
}

#[test]
fn empty_saved_ship_samples_are_rejected() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host {
        claims: claims(),
        fail_after: Some(1),
        ..Default::default()
    };
    let mut journal = RetireMemoryJournalRecord::default();
    assert!(retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 3).is_err());
    let mut saved = journal.result("preserve").unwrap().unwrap();
    saved["samples"] = serde_json::json!([]);
    let mut tampered = RetireMemoryJournalRecord::default();
    for step in ["close_writes", "confirm_zeros"] {
        tampered.record_intent(step).unwrap();
        tampered
            .record_result(step, journal.result(step).unwrap().unwrap())
            .unwrap();
    }
    tampered.record_intent("preserve").unwrap();
    tampered.record_result("preserve", saved).unwrap();
    host.calls.clear();
    assert!(retire_before_irreversible(&mut host, &mut tampered, &plan, "seed", 3).is_err());
    assert!(host.calls.is_empty());
}

#[test]
fn restore_rejects_irreversible_intent() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host::default();
    let mut journal = RetireMemoryJournalRecord::default();
    journal.record_intent("remove_container").unwrap();
    assert!(retire_restore(&mut host, &mut journal, &plan).is_err());
    assert!(host.calls.is_empty());
}

#[test]
fn restore_order_and_resume() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host {
        original_policy: Some("unless-stopped".into()),
        initially_open: true,
        ..Default::default()
    };
    let mut journal = RetireMemoryJournalRecord::default();
    retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 0).unwrap();
    host.calls.clear();
    host.fail_restore_consumers = true;
    assert!(retire_restore(&mut host, &mut journal, &plan).is_err());
    assert_eq!(
        host.calls,
        [
            "restore:unless-stopped",
            "start",
            "running",
            "restore_consumers"
        ]
    );
    host.calls.clear();
    host.fail_restore_consumers = false;
    retire_restore(&mut host, &mut journal, &plan).unwrap();
    assert_eq!(host.calls, ["restore_consumers", "reopen"]);
    assert!(retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 0).is_err());
}

#[test]
fn restore_checks_running_and_preserves_closed_intake() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host {
        keep_stopped: true,
        ..Default::default()
    };
    let mut journal = RetireMemoryJournalRecord::default();
    retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 0).unwrap();
    host.calls.clear();
    assert!(retire_restore(&mut host, &mut journal, &plan).is_err());
    assert_eq!(host.calls, ["restore:no", "start", "running"]);
    host.keep_stopped = false;
    host.calls.clear();
    retire_restore(&mut host, &mut journal, &plan).unwrap();
    assert_eq!(host.calls, ["start", "running", "restore_consumers"]);
}

#[test]
fn restore_only_restart_when_stop_has_not_started() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host::default();
    let mut journal = RetireMemoryJournalRecord::default();
    journal.record_intent("restart_original").unwrap();
    journal
        .record_result(
            "restart_original",
            serde_json::json!({"policy":"unless-stopped"}),
        )
        .unwrap();
    journal.record_intent("disable_restart").unwrap();
    retire_restore(&mut host, &mut journal, &plan).unwrap();
    assert_eq!(host.calls, ["restore:unless-stopped"]);
}

#[test]
fn original_values_are_kept_across_resume() {
    let plan = retire_plan("container", &[]).unwrap();
    let mut host = Host {
        initially_open: true,
        original_policy: Some("unless-stopped".into()),
        fail_after: Some(1),
        claims: claims(),
        ..Default::default()
    };
    let mut journal = RetireMemoryJournalRecord::default();
    assert!(retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 1).is_err());
    let original = journal.result("intake_original").unwrap();
    host.fail_after = None;
    retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 1).unwrap();
    let restart = journal.result("restart_original").unwrap();
    host.initially_open = false;
    host.original_policy = Some("no".into());
    retire_before_irreversible(&mut host, &mut journal, &plan, "seed", 1).unwrap();
    assert_eq!(journal.result("intake_original").unwrap(), original);
    assert_eq!(journal.result("restart_original").unwrap(), restart);
}
