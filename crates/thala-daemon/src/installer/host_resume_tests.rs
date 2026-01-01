//! 設計 §7.4 的不可回頭續跑：正式 run 的第 10～11 步續跑、Git 目錄刪到一半的身分持久化、
//! 以及 state 路徑的鎖前核對。全部只使用暫存目錄與假 port，不對主機執行任何操作。
use super::cortex::CortexInstallConfigRecord;
use super::cortex_removal::RemovalActionRecord;
use super::cortex_removal_exec::{MemoryRemovalJournalRecord, RemovalJournalPort};
use super::*;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerItemScopeKind, InstallerReplacementRecord, OwnerSignoffRecord,
};

type Calls = Rc<RefCell<Vec<String>>>;

struct Fake {
    calls: Calls,
    /// remove_all 已完成的項目（模擬 journal 的逐項紀錄）。
    done: RefCell<Vec<&'static str>>,
    fail_remove: Cell<bool>,
    probe_rejected: Cell<bool>,
    acknowledged: Cell<bool>,
    can_restart: Cell<bool>,
}

impl Fake {
    fn new(calls: &Calls) -> Self {
        Self {
            calls: calls.clone(),
            done: RefCell::new(vec![]),
            fail_remove: Cell::new(false),
            probe_rejected: Cell::new(true),
            acknowledged: Cell::new(true),
            can_restart: Cell::new(false),
        }
    }
    fn log(&self, name: &str) {
        self.calls.borrow_mut().push(name.into());
    }
}

impl LegacyAdapterPort for Fake {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        self.log("disable");
        Ok(())
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.log("probe");
        Ok(vec![("surface".into(), self.probe_rejected.get())])
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.log("stop");
        Ok(())
    }
    fn shutdown_acknowledged(&self, _: u64) -> Result<bool, InstallerError> {
        self.log("ack");
        Ok(self.acknowledged.get())
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        self.log("scan");
        Ok(LegacyScanRecord {
            non_terminal_claims: vec![],
            active_attempts: 0,
            pending_effects: 0,
            live_writers: vec![],
            scanned_unix: 0,
            settled_by_ruling: Vec::new(),
        })
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.log("restart");
        Ok(vec![("writer".into(), self.can_restart.get())])
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        self.log("remove_all");
        for item in ["a", "b"] {
            if self.done.borrow().contains(&item) {
                continue;
            }
            self.log(&format!("remove:{item}"));
            self.done.borrow_mut().push(item);
            if self.fail_remove.get() && item == "a" {
                return Err(InstallerError::Adapter("synthetic fault".into()));
            }
        }
        Ok(())
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        self.log("absent");
        Ok(true)
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        self.log("reenable");
        Ok(())
    }
    fn restart_period_secs(&self) -> u64 {
        1
    }
}

struct OkTarget;
impl InstallTargetPort for OkTarget {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("test-db".into()))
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

fn binding(state: &Path) -> InstallerBindingRecord {
    InstallerBindingRecord {
        adapter_kind: "cortex".into(),
        fixed_list_sha256: "a".repeat(64),
        source_tree: "tree".into(),
        host_id: "host".into(),
        owner_uid: 42,
        home: "/synthetic/owner".into(),
        state_dir: state.to_string_lossy().into_owned(),
        deployment_sha256: "b".repeat(64),
    }
}

fn engine<'a>(
    state: &Path,
    formal: Option<InstallerBindingRecord>,
    legacy: &'a dyn LegacyAdapterPort,
    legacy_root: Option<PathBuf>,
) -> Engine<'a> {
    let identity = legacy_root.as_ref().map(|root| {
        super::rooted::Root::open(root)
            .unwrap()
            .identity(root)
            .unwrap()
    });
    Engine {
        state: state.into(),
        post_install: formal
            .as_ref()
            .map(|_| super::host_post_install_tests::sample_expected()),
        formal,
        legacy_root,
        legacy_identity: identity,
        legacy,
        target: &OkTarget,
        sleep: |_| {},
        now: || Duration::ZERO,
        kill_seq: None,
        kill_point: None,
        out: Box::new(io::sink()),
    }
}

/// 正式 run 在 RemoveLegacy 刪到一半失敗；回傳該次的 state 目錄與假 port。
fn formal_stopped_in_removal(temp: &Path, calls: &Calls) -> (PathBuf, Fake) {
    let state = temp.join("state");
    fs::create_dir(&state).unwrap();
    let signoffs = vec![
        OwnerSignoffRecord::FixedList {
            fixed_list_sha256: "a".repeat(64),
            recorded_unix: 0,
        },
        OwnerSignoffRecord::StartTime {
            start_unix: 0,
            recorded_unix: 0,
        },
    ];
    atomic_json(&state.join("signoffs.json"), &signoffs).unwrap();
    super::host_marker_tests::write_evidence(&state);
    let fake = Fake::new(calls);
    fake.fail_remove.set(true);
    let mut first = engine(&state, Some(binding(&state)), &fake, None);
    let run = first.execute(false, false).unwrap();
    assert_eq!(run.step, InstallerStepKind::RemoveLegacy);
    assert!(run.stopped.is_some() && run.deletion_started);
    drop(first);
    fake.fail_remove.set(false);
    calls.borrow_mut().clear();
    (state, fake)
}

fn count(calls: &Calls, name: &str) -> usize {
    calls.borrow().iter().filter(|call| *call == name).count()
}

#[test]
fn formal_recover_resumes_removal_without_fence_stop_or_scan() {
    let temp = tempfile::tempdir().unwrap();
    let calls: Calls = Rc::default();
    let (state, fake) = formal_stopped_in_removal(temp.path(), &calls);
    let prior: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let mut recover = engine(&state, Some(binding(&state)), &fake, None);
    let run = recover.execute(true, false).unwrap();
    assert!(run.stopped.is_none());
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    let replacement = run.replacement.unwrap();
    assert!(replacement.resume_removal);
    assert_eq!(replacement.items, prior.replacement.unwrap().items);
    assert_eq!(run.fence, prior.fence);
    assert_eq!(run.first_scan, prior.first_scan);
    assert_eq!(run.post_shutdown_scan, prior.post_shutdown_scan);
    for forbidden in ["disable", "stop", "scan", "reenable"] {
        assert_eq!(count(&calls, forbidden), 0, "{forbidden}");
    }
    let log = calls.borrow();
    let at = |name: &str| log.iter().position(|call| call == name).unwrap();
    assert!(at("probe") < at("ack") && at("ack") < at("restart"));
    assert!(at("restart") < at("remove_all") && at("remove_all") < at("absent"));
    // 第一次已完成的 a 不重做，只補 b。
    assert!(!log.contains(&"remove:a".to_string()));
    assert_eq!(count(&calls, "remove:b"), 1);
    assert_eq!(count(&calls, "absent"), 1);
}

#[test]
fn formal_resume_stops_when_entrypoint_shutdown_or_writer_check_fails() {
    for case in ["not_disabled", "no_ack", "can_restart"] {
        let temp = tempfile::tempdir().unwrap();
        let calls: Calls = Rc::default();
        let (state, fake) = formal_stopped_in_removal(temp.path(), &calls);
        match case {
            "not_disabled" => fake.probe_rejected.set(false),
            "no_ack" => fake.acknowledged.set(false),
            _ => fake.can_restart.set(true),
        }
        let mut recover = engine(&state, Some(binding(&state)), &fake, None);
        let run = recover.execute(true, false).unwrap();
        let expected = match case {
            "not_disabled" => InstallerStopReason::FenceIneffective {
                surface: "surface".into(),
            },
            "no_ack" => InstallerStopReason::ShutdownNotAcknowledged,
            _ => InstallerStopReason::WriterCanRestart {
                writer: "writer".into(),
            },
        };
        assert_eq!(run.stopped, Some(expected), "{case}");
        assert_eq!(count(&calls, "remove_all"), 0, "{case}");
        for forbidden in ["disable", "stop", "scan"] {
            assert_eq!(count(&calls, forbidden), 0, "{case} {forbidden}");
        }
    }
}

#[test]
fn fixture_partial_deletion_recover_still_reruns_steps_two_to_nine() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("installer");
    let root = temp.path().join("legacy");
    fs::create_dir(&root).unwrap();
    let calls: Calls = Rc::default();
    let fake = Fake::new(&calls);
    fake.fail_remove.set(true);
    let run = engine(&state, None, &fake, Some(root.clone()))
        .execute(false, false)
        .unwrap();
    assert!(run.stopped.is_some() && run.deletion_started);
    fake.fail_remove.set(false);
    calls.borrow_mut().clear();
    let run = engine(&state, None, &fake, Some(root))
        .execute(true, false)
        .unwrap();
    assert!(run.stopped.is_none());
    for required in ["disable", "stop", "scan"] {
        assert_eq!(count(&calls, required), 1, "{required}");
    }
}

fn git_fixture(
    temp: &Path,
    name: &str,
    metadata: bool,
) -> (
    super::cortex_git::GitRecord,
    PathBuf,
    super::rooted::RootedEntryFacts,
    Vec<String>,
) {
    use super::cortex_git::{GitCloneRecord, GitRecord, GitWorktreeRecord};
    let target = temp.join(name);
    fs::create_dir_all(target.join("sub")).unwrap();
    for file in ["one", "two", "three"] {
        fs::write(target.join(file), file).unwrap();
    }
    fs::write(target.join("sub/inner"), "x").unwrap();
    let mut record = GitRecord {
        schema_version: 1,
        refs: vec![],
        worktrees: vec![],
        clones: vec![],
    };
    let dir = if metadata {
        // 登記目錄 <common>/worktrees/<metadata>。
        let common = temp.join("common");
        let parent = common.join("worktrees");
        fs::create_dir_all(&parent).unwrap();
        fs::rename(&target, parent.join(name)).unwrap();
        record.worktrees.push(GitWorktreeRecord {
            id: name.into(),
            common_dir: common.to_string_lossy().into_owned(),
            path: temp.join("gone-tree").to_string_lossy().into_owned(),
            metadata: name.into(),
            head_oid: "a".repeat(40),
            prunable: true,
            evidence: "fixture".into(),
        });
        parent.join(name)
    } else {
        let jobs = temp.join("jobs.json");
        fs::write(&jobs, serde_json::json!({"jobs": []}).to_string()).unwrap();
        record.clones.push(GitCloneRecord {
            id: name.into(),
            path: target.to_string_lossy().into_owned(),
            common_dir: temp.join("main/.git").to_string_lossy().into_owned(),
            jobs_path: jobs.to_string_lossy().into_owned(),
            field: "worktree".into(),
            value: target.to_string_lossy().into_owned(),
        });
        target
    };
    let parent = dir.parent().unwrap();
    let root = super::rooted::Root::open(parent).unwrap();
    let facts = root
        .observe(dir.file_name().unwrap().to_str().unwrap(), true)
        .unwrap()
        .unwrap();
    let mut names: Vec<String> = facts
        .children
        .as_ref()
        .unwrap()
        .iter()
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    names.sort();
    (record, dir, facts, names)
}

/// 任何 git 呼叫都視為錯誤。
struct NoGit;
impl super::cortex_git_exec::GitPort for NoGit {
    fn ref_oid(&self, _: &Path, _: &str) -> Result<Option<String>, String> {
        panic!("不得執行 git")
    }
    fn delete_ref(&self, _: &Path, _: &str, _: &str) -> Result<(), String> {
        panic!("不得執行 git")
    }
    fn worktrees(&self, _: &Path) -> Result<Vec<String>, String> {
        panic!("不得執行 git")
    }
    fn heads(&self, _: &Path) -> Result<Vec<(String, String)>, String> {
        panic!("不得執行 git")
    }
    fn status_empty(&self, _: &Path) -> Result<bool, String> {
        panic!("不得執行 git")
    }
    fn retained_refs(&self, _: &Path, _: &[String]) -> Result<Vec<String>, String> {
        panic!("不得執行 git")
    }
    fn stash_count(&self, _: &Path) -> Result<usize, String> {
        panic!("不得執行 git")
    }
    fn clone_unreachable_count(&self, _: &Path, _: &str) -> Result<usize, String> {
        panic!("不得執行 git")
    }
    fn main_unreachable_count(&self, _: &Path, _: &str, _: &[String]) -> Result<usize, String> {
        panic!("不得執行 git")
    }
}

fn original_of(facts: &super::rooted::RootedEntryFacts, names: &[String]) -> serde_json::Value {
    serde_json::json!({"device": facts.device, "inode": facts.inode, "children": names})
}

fn journal_id(metadata: bool, name: &str) -> String {
    if metadata {
        format!("git:remove_metadata:{name}")
    } else {
        format!("git:delete_clone:{name}")
    }
}

#[test]
fn half_removed_directory_resumes_without_git_and_records_completion() {
    use super::cortex_git_exec::execute_git;
    for metadata in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (record, dir, facts, names) = git_fixture(temp.path(), "item", metadata);
        let id = journal_id(metadata, "item");
        let mut journal = MemoryRemovalJournalRecord::default();
        journal
            .record_intent_original(
                &id,
                &RemovalActionRecord::Remove,
                original_of(&facts, &names),
            )
            .unwrap();
        // 模擬刪到一半：已刪掉部分子項目。
        fs::remove_file(dir.join("one")).unwrap();
        fs::remove_dir_all(dir.join("sub")).unwrap();
        execute_git(&NoGit, &record, &[], &mut journal).unwrap();
        assert!(!dir.exists(), "metadata={metadata}");
        assert!(journal
            .completed(&id, &RemovalActionRecord::Remove)
            .unwrap());
        // 再跑一次仍成功（目錄不存在且已完成）。
        execute_git(&NoGit, &record, &[], &mut journal).unwrap();
    }
}

#[test]
fn half_removed_directory_refuses_changed_identity_extra_child_or_missing_original() {
    use super::cortex_git_exec::execute_git;
    for metadata in [false, true] {
        for case in ["new_inode", "extra_child", "no_original"] {
            let temp = tempfile::tempdir().unwrap();
            let (record, dir, facts, names) = git_fixture(temp.path(), "item", metadata);
            let id = journal_id(metadata, "item");
            let action = RemovalActionRecord::Remove;
            let mut journal = MemoryRemovalJournalRecord::default();
            if case == "no_original" {
                journal.record_intent(&id, &action).unwrap();
            } else {
                journal
                    .record_intent_original(&id, &action, original_of(&facts, &names))
                    .unwrap();
            }
            match case {
                "new_inode" => {
                    // 舊目錄仍存在於他處，確保新目錄的 inode 必然不同。
                    let moved = temp.path().join("moved-away");
                    fs::rename(&dir, &moved).unwrap();
                    fs::create_dir(&dir).unwrap();
                    fs::write(dir.join("two"), "new").unwrap();
                    assert_ne!(fs::metadata(&dir).unwrap().ino(), facts.inode);
                }
                "extra_child" => {
                    fs::remove_file(dir.join("one")).unwrap();
                    fs::write(dir.join("unlisted"), "x").unwrap();
                }
                _ => fs::remove_file(dir.join("one")).unwrap(),
            }
            let before: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            let result = execute_git(&NoGit, &record, &[], &mut journal);
            assert!(result.is_err(), "metadata={metadata} {case}");
            assert!(dir.exists(), "metadata={metadata} {case}");
            let mut after: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            let mut before = before;
            before.sort();
            after.sort();
            assert_eq!(before, after, "metadata={metadata} {case}");
            assert!(!journal.completed(&id, &action).unwrap());
        }
    }
}

#[test]
fn original_survives_file_journal_reload_and_keeps_first_value() {
    use super::replacement_journal::FileReplacementJournal;
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    let path = state.join("journal.json");
    let mut run = fresh_run();
    run.replacement = Some(InstallerReplacementRecord {
        binding: binding(&state),
        items: vec![],
        signoffs: vec![],
        resume_removal: false,
    });
    atomic_json(&path, &run).unwrap();
    let action = RemovalActionRecord::Remove;
    let first = serde_json::json!({"device": 1, "inode": 2, "children": ["a", "b"]});
    let mut writer = FileReplacementJournal::new(path.clone());
    assert_eq!(
        writer.original("git:delete_clone:x", &action).unwrap(),
        None
    );
    writer
        .record_intent_original("git:delete_clone:x", &action, first.clone())
        .unwrap();
    writer
        .record_intent_original(
            "git:delete_clone:x",
            &action,
            serde_json::json!({"device": 9, "inode": 9, "children": []}),
        )
        .unwrap();
    let reader = FileReplacementJournal::new(path.clone());
    assert_eq!(
        reader.original("git:delete_clone:x", &action).unwrap(),
        Some(first.clone())
    );
    assert!(reader.intent("git:delete_clone:x", &action).unwrap());
    assert!(!reader.completed("git:delete_clone:x", &action).unwrap());
    let saved: InstallerRunRecord = read_json(&path).unwrap();
    assert_eq!(
        saved.replacement.unwrap().items[0].key.scope,
        InstallerItemScopeKind::Git
    );
    // 記憶體實作的語意相同。
    let mut memory = MemoryRemovalJournalRecord::default();
    memory
        .record_intent_original("x", &action, first.clone())
        .unwrap();
    memory
        .record_intent_original("x", &action, serde_json::json!(null))
        .unwrap();
    assert_eq!(memory.original("x", &action).unwrap(), Some(first));
    assert_eq!(memory.original("y", &action).unwrap(), None);
}

struct PanicLegacy;
impl LegacyAdapterPort for PanicLegacy {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        panic!("unexpected port call")
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn shutdown_acknowledged(&self, _: u64) -> Result<bool, InstallerError> {
        panic!("unexpected port call")
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        panic!("unexpected port call")
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        panic!("unexpected port call")
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        panic!("unexpected port call")
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        panic!("unexpected port call")
    }
    fn restart_period_secs(&self) -> u64 {
        panic!("unexpected port call")
    }
}

struct IdTarget(PathBuf);
impl InstallTargetPort for IdTarget {
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        fs::write(&self.0, "deployment").unwrap();
        Ok(Some("b".repeat(64)))
    }
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        unreachable!()
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn health(&self) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn handoff_artifact(&self) -> Result<super::HandoffArtifactRecord, InstallerError> {
        Ok(super::HandoffArtifactRecord {
            image_digest: super::host_marker_tests::IMAGE.into(),
            binary_digest: Some(super::host_marker_tests::BINARY.into()),
        })
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
}

#[test]
fn dispatch_rejects_state_path_mismatch_before_creating_anything() {
    let temp = tempfile::tempdir().unwrap();
    let config: CortexInstallConfigRecord = serde_json::from_value(serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]}, "readback_samples": 1,
        "post_install": {"target_branch": "main", "integration_gate_revision": 3, "gate_timeout_secs": 3600, "agent_parallelism": 2},
        "instance": "test", "systemctl": "/synthetic/systemctl", "copy_roots": [],
        "adapter": {
            "home": temp.path().join("resident"),
            "disable_inventory": {"schema_version": 1, "entries": [], "protected_paths": [], "content_checks": [], "legacy_command_fragments": [], "migrated_since_unix": 0, "cortex_command_marker": "cortex"},
            "probes": {}, "authority_roots": [{"coordinator": "/synthetic/root", "control": "None"}],
            "absent_roots": [], "inventory": {"schema_version": 1}, "identities": {},
            "git": {"schema_version": 1, "refs": [], "worktrees": [], "clones": []},
            "restart_period_secs": 1
        }
    }))
    .unwrap();
    let config_path = temp.path().join("config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let machine = temp.path().join("machine-id");
    fs::write(&machine, "test-host\n").unwrap();
    let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
        .into_iter()
        .collect();
    let factory = |_, _: &Path| -> Box<dyn LegacyAdapterPort> { Box::new(PanicLegacy) };
    let deployment_file = temp.path().join("deployment.json");
    let target = IdTarget(deployment_file.clone());
    // 絕對路徑與相對路徑（以 current_dir 補成絕對）都不得建立任何東西。
    for (state, current) in [
        (temp.path().join("wrong/state"), temp.path().to_path_buf()),
        (PathBuf::from("rel/state"), temp.path().to_path_buf()),
    ] {
        let created = if state.is_absolute() {
            state.clone()
        } else {
            current.join(&state)
        };
        let result = host::dispatch_cortex(
            &state,
            &env,
            &current,
            &config_path,
            false,
            false,
            false,
            Some(&target),
            &machine,
            42,
            &factory,
        );
        assert!(result.is_err());
        assert!(!created.exists());
        assert!(!created.parent().unwrap().exists());
        assert!(!deployment_file.exists());
    }
    assert!(!temp.path().join("resident").exists());
}
