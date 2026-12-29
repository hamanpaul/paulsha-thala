use super::host::read_cortex_config;
use serde_json::json;

fn config() -> serde_json::Value {
    json!({
        "post_install": {"target_branch": "main", "integration_gate_revision": 3, "gate_timeout_secs": 3600, "agent_parallelism": 2},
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
fn test_support_formal_entry_uses_retiring_adapter() {
    let source = include_str!("host.rs");
    let entry = source
        .split("#[cfg(feature = \"test-support\")]\n            return dispatch_cortex(")
        .nth(1)
        .unwrap();
    let factory = entry
        .split("#[cfg(all(feature = \"replacement-install\"")
        .next()
        .unwrap();
    assert!(factory.contains("system_retiring_legacy(config, journal, environment)"));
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

use super::retire::*;
use super::retire_exec::RetireHostPort;
use super::{InstallerError, LegacyAdapterPort};
use std::cell::RefCell;
use std::rc::Rc;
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
    fail_restore: bool,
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
            intake_closed: Some(true),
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
        Ok((!self.removed).then(|| "no".into()))
    }
    fn restore_restart_policy(&mut self, _: &str) -> Result<(), String> {
        self.call("restore_restart");
        if self.fail_restore {
            return Err("中斷".into());
        }
        Ok(())
    }
    fn start_container(&mut self) -> Result<(), String> {
        self.call("start");
        self.running = true;
        Ok(())
    }
    fn restore_consumers(&mut self) -> Result<(), String> {
        self.call("restore_consumers");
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
        self.volumes.retain(|v| v != name);
        Ok(())
    }
}

#[derive(Clone)]
struct Inner {
    events: Rc<RefCell<Vec<String>>>,
    fail_stop: bool,
}
impl LegacyAdapterPort for Inner {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        Ok(vec![("surface".into(), true)])
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.events.borrow_mut().push("inner:stop".into());
        if self.fail_stop {
            Err(InstallerError::Adapter("stop".into()))
        } else {
            Ok(())
        }
    }
    fn shutdown_acknowledged(&self, _: u64) -> Result<bool, InstallerError> {
        Ok(!self.events.borrow().iter().any(|e| e == "stop_after_four"))
    }
    fn authority_scan(
        &self,
    ) -> Result<thala_domain::replacement_fence::LegacyScanRecord, InstallerError> {
        Ok(thala_domain::replacement_fence::LegacyScanRecord {
            non_terminal_claims: vec![],
            active_attempts: 0,
            pending_effects: 0,
            live_writers: vec![],
            scanned_unix: 0,
            settled_by_ruling: Vec::new(),
        })
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        Ok(vec![("writer".into(), false)])
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        self.events.borrow_mut().push("inner:remove".into());
        Ok(())
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        self.events.borrow_mut().push("inner:reenable".into());
        Ok(())
    }
    fn restart_period_secs(&self) -> u64 {
        1
    }
}

fn stage(
    path: &std::path::Path,
    events: Rc<RefCell<Vec<String>>>,
) -> super::retire_stage::RetiringLegacy<
    Inner,
    Host,
    super::replacement_journal::FileReplacementJournal,
> {
    let mut run = super::host::fresh_run();
    run.replacement = Some(
        thala_domain::replacement_fence::InstallerReplacementRecord {
            binding: thala_domain::replacement_fence::InstallerBindingRecord {
                adapter_kind: "cortex".into(),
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
        },
    );
    super::host::atomic_json(path, &run).unwrap();
    super::retire_stage::RetiringLegacy {
        inner: Inner {
            events: events.clone(),
            fail_stop: false,
        },
        port: RefCell::new(Host {
            events: Some(events),
            volumes: vec!["old".into(), "other".into()],
            ..Host::default()
        }),
        journal: RefCell::new(super::replacement_journal::FileReplacementJournal::new(
            path.into(),
        )),
        plan: retire_plan("old", &["old".into(), "missing".into()]).unwrap(),
        fixed_volumes: vec!["old".into(), "missing".into()],
        seed: "test".into(),
        sample_count: 1,
    }
}

#[test]
fn stage_orders_operations_and_recovers_partial_removal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.json");
    let events = Rc::new(RefCell::new(vec![]));
    let mut adapter = stage(&path, events.clone());
    adapter.inner.fail_stop = true;
    assert!(adapter.stop_and_disable().is_err());
    assert_eq!(&*events.borrow(), &["inner:stop"]);
    adapter.inner.fail_stop = false;
    adapter.reenable_entrypoints().unwrap();
    adapter.stop_and_disable().unwrap();
    assert!(!adapter.verify_absent().unwrap());
    assert_eq!(
        &events.borrow()[2..],
        &[
            "inner:stop",
            "host:facts",
            "host:close",
            "host:facts",
            "host:preserve",
            "host:claims",
            "host:restart",
            "host:stop",
            "host:running",
            "host:switch"
        ]
    );
    adapter.port.borrow_mut().fail_volume = true;
    assert!(adapter.remove_all().is_err());
    adapter.port.borrow_mut().fail_volume = false;
    adapter.remove_all().unwrap();
    assert!(adapter.reenable_entrypoints().is_err());
    let log = events.borrow();
    assert_eq!(
        log.iter().filter(|s| *s == "host:remove_container").count(),
        1
    );
    assert!(
        log.iter().position(|s| s == "inner:remove").unwrap()
            < log
                .iter()
                .position(|s| s == "host:remove_container")
                .unwrap()
    );
    assert_eq!(log.iter().filter(|s| *s == "host:remove:old").count(), 2);
    assert!(!log.iter().any(|s| s == "host:remove:other"));
    drop(log);
    adapter.port.borrow_mut().volumes.push("old".into());
    assert!(!adapter.verify_absent().unwrap());
    adapter.port.borrow_mut().volumes.retain(|v| v != "old");
    assert!(adapter.verify_absent().unwrap());
}

use super::{InstallProgressRecord, InstallTargetPort, VolumeSetKey};
struct SuccessfulTarget;
impl InstallTargetPort for SuccessfulTarget {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("test-db".into()))
    }
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("b".repeat(64)))
    }
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        Ok(VolumeSetKey("test".into()))
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn health(&self) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        Ok(())
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        Ok(true)
    }
    fn handoff_artifact(&self) -> Result<super::HandoffArtifactRecord, InstallerError> {
        Ok(super::HandoffArtifactRecord {
            image_digest: super::host_marker_tests::IMAGE.into(),
            binary_digest: Some(super::host_marker_tests::BINARY.into()),
        })
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        Ok(())
    }
    fn post_install_facts(
        &self,
        _: &str,
    ) -> Result<crate::cli_m4::post_install_facts::PostInstallFactsRecord, InstallerError> {
        Ok(super::host_post_install_tests::matching_facts(
            &super::host_post_install_tests::sample_expected(),
        ))
    }
    fn runtime_instance_id(&self) -> Result<String, InstallerError> {
        Ok(super::host_post_install_tests::shared_instance_id())
    }
    fn restart(&self) -> Result<(), InstallerError> {
        super::host_post_install_tests::shared_restart();
        Ok(())
    }
}

struct SharedHost(Rc<RefCell<Host>>);
impl RetireHostPort for SharedHost {
    fn close_intake(&mut self) -> Result<(), String> {
        self.0.borrow_mut().close_intake()
    }
    fn facts(&mut self) -> Result<RetireFactsRecord, String> {
        self.0.borrow_mut().facts()
    }
    fn preserve(&mut self, n: i64) -> Result<PreservationManifestRecord, String> {
        self.0.borrow_mut().preserve(n)
    }
    fn expected_refs(&mut self) -> Result<Vec<PreservedRefRecord>, String> {
        self.0.borrow_mut().expected_refs()
    }
    fn expected_evidence(&mut self) -> Result<Vec<String>, String> {
        self.0.borrow_mut().expected_evidence()
    }
    fn min_retain_until_unix(&mut self) -> Result<i64, String> {
        self.0.borrow_mut().min_retain_until_unix()
    }
    fn closed_claims(&mut self) -> Result<Vec<ReadbackCandidateRecord>, String> {
        self.0.borrow_mut().closed_claims()
    }
    fn readback(
        &mut self,
        s: &ReadbackCandidateRecord,
        m: &PreservationManifestRecord,
    ) -> Result<ReadbackResultRecord, String> {
        self.0.borrow_mut().readback(s, m)
    }
    fn set_restart_no(&mut self) -> Result<(), String> {
        self.0.borrow_mut().set_restart_no()
    }
    fn stop_container(&mut self) -> Result<(), String> {
        self.0.borrow_mut().stop_container()
    }
    fn container_running(&mut self) -> Result<Option<bool>, String> {
        self.0.borrow_mut().container_running()
    }
    fn restart_policy(&mut self) -> Result<Option<String>, String> {
        self.0.borrow_mut().restart_policy()
    }
    fn restore_restart_policy(&mut self, p: &str) -> Result<(), String> {
        self.0.borrow_mut().restore_restart_policy(p)
    }
    fn start_container(&mut self) -> Result<(), String> {
        self.0.borrow_mut().start_container()
    }
    fn restore_consumers(&mut self) -> Result<(), String> {
        self.0.borrow_mut().restore_consumers()
    }
    fn reopen_intake(&mut self) -> Result<(), String> {
        self.0.borrow_mut().reopen_intake()
    }
    fn switch_consumers(&mut self) -> Result<(), String> {
        self.0.borrow_mut().switch_consumers()
    }
    fn remove_container(&mut self) -> Result<(), String> {
        self.0.borrow_mut().remove_container()
    }
    fn existing_volumes(&mut self) -> Result<Vec<String>, String> {
        self.0.borrow_mut().existing_volumes()
    }
    fn remove_volume(&mut self, n: &str) -> Result<(), String> {
        self.0.borrow_mut().remove_volume(n)
    }
}

#[test]
fn dispatch_retire_journal_survives_engine_saves_and_recovery() {
    let _windows = super::tests::RestartWindows::expect(2);
    use super::cortex::CortexInstallConfigRecord;
    use thala_domain::replacement_fence::{
        InstallerItemScopeKind, InstallerRunRecord, OwnerSignoffRecord,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut value = config();
    value["adapter"]["home"] = json!(dir.path().join("resident"));
    let state = dir
        .path()
        .join("resident/.local/state/thala-installer/test");
    std::fs::create_dir_all(&state).unwrap();
    let config_path = dir.path().join("config.json");
    std::fs::write(&config_path, serde_json::to_vec(&value).unwrap()).unwrap();
    let (_, digest) = read_cortex_config(&config_path).unwrap();
    super::host::atomic_json(
        &state.join("signoffs.json"),
        &vec![
            OwnerSignoffRecord::FixedList {
                fixed_list_sha256: digest,
                recorded_unix: 0,
            },
            OwnerSignoffRecord::StartTime {
                start_unix: 0,
                recorded_unix: 0,
            },
        ],
    )
    .unwrap();
    let machine = dir.path().join("machine-id");
    std::fs::write(&machine, "test-host\n").unwrap();
    let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
        .into_iter()
        .collect();
    let events = Rc::new(RefCell::new(vec![]));
    let port = Rc::new(RefCell::new(Host {
        events: Some(events.clone()),
        bad_facts: true,
        volumes: vec!["old".into()],
        ..Host::default()
    }));
    let factory = |config: CortexInstallConfigRecord,
                   journal: &std::path::Path|
     -> Box<dyn LegacyAdapterPort> {
        Box::new(super::retire_stage::RetiringLegacy {
            inner: Inner {
                events: events.clone(),
                fail_stop: false,
            },
            port: RefCell::new(SharedHost(port.clone())),
            journal: RefCell::new(super::replacement_journal::FileReplacementJournal::new(
                journal.into(),
            )),
            plan: retire_plan(&config.retire.container, &config.retire.volumes).unwrap(),
            fixed_volumes: config.retire.volumes,
            seed: config.instance,
            sample_count: config.readback_samples,
        })
    };
    super::host_marker_tests::write_evidence(&state);
    let dispatch = |recover| {
        super::host::dispatch_cortex(
            &state,
            &env,
            dir.path(),
            &config_path,
            recover,
            false,
            false,
            Some(&SuccessfulTarget),
            &machine,
            42,
            &factory,
        )
    };
    assert_ne!(dispatch(false).unwrap(), 0);
    let failed: InstallerRunRecord = super::host::read_json(&state.join("journal.json")).unwrap();
    assert!(!failed.deletion_started);
    assert!(!events.borrow().iter().any(|e| e.contains("remove")));
    port.borrow_mut().bad_facts = false;
    port.borrow_mut().fail_volume = true;
    assert_ne!(dispatch(true).unwrap(), 0);
    let partial: InstallerRunRecord = super::host::read_json(&state.join("journal.json")).unwrap();
    assert!(partial.deletion_started);
    let items = partial.replacement.unwrap().items;
    let retire: Vec<_> = items
        .iter()
        .filter(|i| i.key.scope == InstallerItemScopeKind::Retire)
        .collect();
    assert_eq!(retire.len(), 12);
    assert!(retire
        .iter()
        .filter(|i| i.key.step != "remove_volumes")
        .all(|i| i.observation.is_some()));
    assert!(retire
        .iter()
        .find(|i| i.key.step == "remove_volumes")
        .unwrap()
        .observation
        .is_none());
    port.borrow_mut().fail_volume = false;
    assert_eq!(dispatch(true).unwrap(), 0);
    let final_run: InstallerRunRecord =
        super::host::read_json(&state.join("journal.json")).unwrap();
    let items = final_run.replacement.unwrap().items;
    assert_eq!(
        items
            .iter()
            .filter(|i| i.key.scope == InstallerItemScopeKind::Retire && i.observation.is_some())
            .count(),
        12
    );
    let log = events.borrow();
    for event in ["host:close", "host:preserve", "host:remove_container"] {
        assert_eq!(log.iter().filter(|s| *s == event).count(), 1, "{event}");
    }
}

#[test]
fn stage_recovery_does_not_repeat_completed_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let events = Rc::new(RefCell::new(vec![]));
    let adapter = stage(&dir.path().join("journal.json"), events.clone());
    {
        let mut port = adapter.port.borrow_mut();
        port.claims = vec![ReadbackCandidateRecord {
            claim_id: "claim".into(),
            ship_ref: None,
        }];
        port.fail_after = Some(1);
    }
    assert!(adapter.stop_and_disable().is_err());
    adapter.port.borrow_mut().fail_after = None;
    adapter.stop_and_disable().unwrap();
    let log = events.borrow();
    for event in ["host:close", "host:preserve"] {
        assert_eq!(log.iter().filter(|s| *s == event).count(), 1, "{event}");
    }
    assert!(!log.iter().any(|s| s.contains("remove")));
}

#[test]
fn stage_restores_before_reenabling_and_stops_on_failure() {
    for fail in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let events = Rc::new(RefCell::new(vec![]));
        let adapter = stage(&dir.path().join("journal.json"), events.clone());
        adapter.stop_and_disable().unwrap();
        adapter.port.borrow_mut().fail_restore = fail;
        events.borrow_mut().clear();
        let result = adapter.reenable_entrypoints();
        assert_eq!(result.is_err(), fail);
        let log = events.borrow();
        if fail {
            assert_eq!(&*log, &["host:restore_restart"]);
        } else {
            assert_eq!(
                &*log,
                &[
                    "host:restore_restart",
                    "host:start",
                    "host:running",
                    "host:restore_consumers",
                    "inner:reenable"
                ]
            );
        }
    }
}

#[test]
fn dispatch_abort_restores_before_reenabling() {
    for fail in [false, true] {
        use super::cortex::CortexInstallConfigRecord;
        use thala_domain::replacement_fence::{InstallerRunRecord, OwnerSignoffRecord};
        let dir = tempfile::tempdir().unwrap();
        let mut value = config();
        value["adapter"]["home"] = json!(dir.path().join("resident"));
        let state = dir
            .path()
            .join("resident/.local/state/thala-installer/test");
        std::fs::create_dir_all(&state).unwrap();
        let config_path = dir.path().join("config.json");
        std::fs::write(&config_path, serde_json::to_vec(&value).unwrap()).unwrap();
        let (_, digest) = read_cortex_config(&config_path).unwrap();
        super::host::atomic_json(
            &state.join("signoffs.json"),
            &vec![
                OwnerSignoffRecord::FixedList {
                    fixed_list_sha256: digest,
                    recorded_unix: 0,
                },
                OwnerSignoffRecord::StartTime {
                    start_unix: 0,
                    recorded_unix: 0,
                },
            ],
        )
        .unwrap();
        let machine = dir.path().join("machine-id");
        std::fs::write(&machine, "test-host\n").unwrap();
        let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
            .into_iter()
            .collect();
        let events = Rc::new(RefCell::new(vec!["stop_after_four".into()]));
        let port = Rc::new(RefCell::new(Host {
            events: Some(events.clone()),
            bad_facts: false,
            volumes: vec!["old".into()],
            ..Host::default()
        }));
        let factory = |config: CortexInstallConfigRecord,
                       journal: &std::path::Path|
         -> Box<dyn LegacyAdapterPort> {
            Box::new(super::retire_stage::RetiringLegacy {
                inner: Inner {
                    events: events.clone(),
                    fail_stop: false,
                },
                port: RefCell::new(SharedHost(port.clone())),
                journal: RefCell::new(super::replacement_journal::FileReplacementJournal::new(
                    journal.into(),
                )),
                plan: retire_plan(&config.retire.container, &config.retire.volumes).unwrap(),
                fixed_volumes: config.retire.volumes,
                seed: config.instance,
                sample_count: config.readback_samples,
            })
        };
        super::host_marker_tests::write_evidence(&state);
        let dispatch = |recover, abort| {
            super::host::dispatch_cortex(
                &state,
                &env,
                dir.path(),
                &config_path,
                recover,
                false,
                abort,
                Some(&SuccessfulTarget),
                &machine,
                42,
                &factory,
            )
        };
        assert_ne!(dispatch(false, false).unwrap(), 0);
        let stopped: InstallerRunRecord =
            super::host::read_json(&state.join("journal.json")).unwrap();
        assert!(!stopped.deletion_started);
        assert!(events.borrow().iter().any(|e| e == "host:switch"));
        events.borrow_mut().clear();
        port.borrow_mut().fail_restore = fail;
        let result = dispatch(false, true);
        assert_eq!(result.is_err(), fail);
        let run: InstallerRunRecord = super::host::read_json(&state.join("journal.json")).unwrap();
        assert_eq!(run.aborted, !fail);
        let log = events.borrow();
        if fail {
            assert_eq!(&*log, &["host:restore_restart"]);
        } else {
            assert_eq!(
                &*log,
                &[
                    "host:restore_restart",
                    "host:start",
                    "host:running",
                    "host:restore_consumers",
                    "inner:reenable"
                ]
            );
        }
    }
}
