//! 第 14 步安裝後驗證（設計 wp-e1 §5）：以假 legacy 與假 target 直接驅動 Engine，
//! 不啟動任何真實程序，也不讀取真實 HOME 狀態。
use super::cortex::{CortexInstallConfigRecord, PostInstallExpectationRecord};
use super::*;
use crate::cli_m4::post_install_facts::{
    AgentParallelismRecord, IntegrationGateRecord, ObjectStoreRecord, PostInstallFactsRecord,
};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerReplacementRecord, PostInstallProgressRecord,
};

/// 其他測試檔的假 target 共用的預期值（與 sample 設定的 post_install 相同）。
pub(super) fn sample_expected() -> PostInstallExpectationRecord {
    PostInstallExpectationRecord {
        target_branch: "main".into(),
        integration_gate_revision: 3,
        gate_timeout_secs: 3600,
        agent_parallelism: 2,
    }
}

/// 與預期值全部相符的實測值。
pub(super) fn matching_facts(expected: &PostInstallExpectationRecord) -> PostInstallFactsRecord {
    PostInstallFactsRecord {
        integration_gate: IntegrationGateRecord {
            target_branch: expected.target_branch.clone(),
            commit: "c0ffee".into(),
            id: "integration".into(),
            revision: expected.integration_gate_revision,
            ship_required: true,
        },
        gate_timeout_secs: expected.gate_timeout_secs,
        agent_parallelism: AgentParallelismRecord {
            cargo_build_jobs: expected.agent_parallelism,
            rust_test_threads: expected.agent_parallelism,
        },
        object_store: ObjectStoreRecord {
            rule: "owner_write_only".into(),
            checked: 1,
            violation_count: 0,
            violations: vec![],
        },
    }
}

/// 單調遞增的共用 instance 計數：只用於「重啟後 id 一定不同」的簡單假 target。
static SHARED_INSTANCE: AtomicU32 = AtomicU32::new(0);
pub(super) fn shared_instance_id() -> String {
    format!("shared-{}", SHARED_INSTANCE.load(Ordering::SeqCst))
}
pub(super) fn shared_restart() {
    SHARED_INSTANCE.fetch_add(1, Ordering::SeqCst);
}

thread_local! {
    static CLOCK: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}
fn fake_now() -> Duration {
    CLOCK.with(Cell::get)
}
fn fake_sleep(d: Duration) {
    CLOCK.with(|c| c.set(c.get() + d));
}

struct FakeTarget {
    calls: RefCell<Vec<String>>,
    alive: Cell<bool>,
    install_revives: Cell<bool>,
    /// 逐次 doctor 結果；用完後取 doctor_default。
    doctor_queue: RefCell<VecDeque<bool>>,
    doctor_default: Cell<bool>,
    /// 重啟後 health 是否恢復。
    health_after_restart: Cell<bool>,
    restarts: Cell<u32>,
    id: RefCell<String>,
    restart_keeps_id: Cell<bool>,
    expected: PostInstallExpectationRecord,
    /// 重啟前的 facts 是否不符、重啟後的 facts 是否不符。
    bad_before: Cell<bool>,
    bad_after: Cell<bool>,
}

impl FakeTarget {
    fn new() -> Self {
        Self {
            calls: RefCell::default(),
            alive: Cell::new(true),
            install_revives: Cell::new(true),
            doctor_queue: RefCell::default(),
            doctor_default: Cell::new(true),
            health_after_restart: Cell::new(true),
            restarts: Cell::new(0),
            id: RefCell::new("id-0".into()),
            restart_keeps_id: Cell::new(false),
            expected: sample_expected(),
            bad_before: Cell::new(false),
            bad_after: Cell::new(false),
        }
    }
    fn count(&self, name: &str) -> usize {
        self.calls.borrow().iter().filter(|c| *c == name).count()
    }
    fn log(&self, name: &str) {
        self.calls.borrow_mut().push(name.into());
    }
}

impl InstallTargetPort for FakeTarget {
    fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        self.log("install");
        self.alive.set(self.install_revives.get());
        Ok(VolumeSetKey("test".into()))
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.log("doctor");
        Ok(self
            .doctor_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or(self.doctor_default.get()))
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.log("health");
        Ok(self.alive.get() && (self.restarts.get() == 0 || self.health_after_restart.get()))
    }
    fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
        unreachable!()
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
    fn post_install_facts(&self, branch: &str) -> Result<PostInstallFactsRecord, InstallerError> {
        self.log("facts");
        assert_eq!(branch, self.expected.target_branch);
        let mut facts = matching_facts(&self.expected);
        let bad = if self.restarts.get() == 0 {
            self.bad_before.get()
        } else {
            self.bad_after.get()
        };
        if bad {
            facts.integration_gate.revision += 1;
            facts.gate_timeout_secs += 1;
        }
        Ok(facts)
    }
    fn runtime_instance_id(&self) -> Result<String, InstallerError> {
        self.log("id");
        Ok(self.id.borrow().clone())
    }
    fn restart(&self) -> Result<(), InstallerError> {
        self.log("restart");
        self.restarts.set(self.restarts.get() + 1);
        if !self.restart_keeps_id.get() {
            *self.id.borrow_mut() = format!("id-{}", self.restarts.get());
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Sink(Rc<RefCell<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Sink {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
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

struct Rig {
    _temp: tempfile::TempDir,
    state: PathBuf,
    legacy: FixtureLegacy,
    out: Sink,
}

impl Rig {
    fn new() -> Self {
        CLOCK.with(|c| c.set(Duration::ZERO));
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("legacy");
        fixture_init(&root).unwrap();
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        Self {
            legacy: FixtureLegacy::open(&root).unwrap(),
            _temp: temp,
            state,
            out: Sink::default(),
        }
    }
    fn engine<'a>(&'a self, target: &'a FakeTarget, kill: Option<&str>) -> Engine<'a> {
        Engine {
            state: self.state.clone(),
            formal: Some(binding(&self.state)),
            post_install: Some(sample_expected()),
            legacy_root: None,
            legacy_identity: None,
            legacy: &self.legacy,
            target,
            sleep: fake_sleep,
            now: fake_now,
            kill_seq: None,
            kill_point: kill.map(str::to_owned),
            out: Box::new(self.out.clone()),
        }
    }
    /// 第 14 步的 run；progress 為 None 時使用空進度（沿用 journal 時傳入前次的）。
    fn run_at_doctor(&self, post_install: Option<PostInstallProgressRecord>) -> InstallerRunRecord {
        let mut run = fresh_run();
        run.step = InstallerStepKind::Doctor;
        run.replacement = Some(InstallerReplacementRecord {
            binding: binding(&self.state),
            items: vec![],
            signoffs: vec![],
            resume_removal: false,
        });
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: run.id.0.clone(),
            container_started: true,
            volume_set_key: Some(VolumeSetKey("test".into())),
            repo_seeded: true,
            healthy: true,
            smoke_claim: None,
            smoke_submitted: false,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install,
            handoff_marker_sha256: None,
        });
        run
    }
    fn journal(&self) -> InstallerRunRecord {
        read_json(&self.state.join("journal.json")).unwrap()
    }
    /// 續跑：沿用 journal 的 install_progress，從第 14 步重做。
    fn resume_run(&self) -> InstallerRunRecord {
        let prior = self.journal();
        let mut run = self.run_at_doctor(None);
        run.install_progress = prior.install_progress;
        run.journal_seq = prior.journal_seq;
        run
    }
    fn post(&self) -> PostInstallProgressRecord {
        self.journal()
            .install_progress
            .unwrap()
            .post_install
            .unwrap()
    }
}

fn crashed(engine: &mut Engine, run: InstallerRunRecord) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = engine.step(run);
    }))
    .is_err()
}

#[test]
fn all_match_restarts_exactly_once_and_reaches_step_fifteen() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert!(run.stopped.is_none());
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(target.count("restart"), 1);
    assert_eq!(target.count("install"), 0);
    let post = rig.post();
    assert_eq!(post.instance_before_restart.as_deref(), Some("id-0"));
    assert_eq!(post.instance_after_restart.as_deref(), Some("id-1"));
    let expected = post.expected.unwrap();
    assert!(!expected.contains('\n'));
    assert_eq!(
        serde_json::from_str::<PostInstallExpectationRecord>(&expected).unwrap(),
        sample_expected()
    );
    let observed = post.observed.unwrap();
    assert!(!observed.contains('\n'));
    serde_json::from_str::<PostInstallFactsRecord>(&observed).unwrap();
    assert!(post.verified_unix.is_some());
}

#[test]
fn first_mismatch_never_restarts_and_lists_every_item() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.bad_before.set(true);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.step, InstallerStepKind::Doctor);
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("restart"), 0);
    let out = rig.out.text();
    assert!(out.contains("診斷：安裝後驗證："), "{out}");
    assert!(out.contains("integration_gate.revision"), "{out}");
    assert!(out.contains("gate_timeout_secs"), "{out}");
    assert!(rig
        .journal()
        .install_progress
        .unwrap()
        .post_install
        .is_none());
}

#[test]
fn second_mismatch_stops_then_fixed_resume_keeps_single_restart() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.bad_after.set(true);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.step, InstallerStepKind::Doctor);
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("restart"), 1);
    assert!(rig.out.text().contains("診斷：安裝後驗證："));
    let post = rig.post();
    assert!(post.instance_after_restart.is_some());
    assert!(post.verified_unix.is_none() && post.observed.is_none());
    target.bad_after.set(false);
    let run = engine.step(rig.resume_run()).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(target.count("restart"), 1);
    assert!(rig.post().verified_unix.is_some());
}

#[test]
fn unchanged_instance_id_after_restart_fails() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.restart_keeps_id.set(true);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert!(rig
        .out
        .text()
        .contains("安裝後驗證：重啟後 runtime instance id 未改變"));
    assert!(rig.post().instance_after_restart.is_none());
}

#[test]
fn intent_recorded_then_interrupted_before_restart_restarts_once_on_resume() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    let mut engine = rig.engine(&target, Some("14_after_intent"));
    assert!(crashed(&mut engine, rig.run_at_doctor(None)));
    assert_eq!(target.count("restart"), 0);
    let post = rig.post();
    assert_eq!(post.instance_before_restart.as_deref(), Some("id-0"));
    assert!(post.instance_after_restart.is_none());
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.resume_run()).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(target.count("restart"), 1);
}

#[test]
fn restart_done_but_not_recorded_resumes_without_second_restart() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    let mut engine = rig.engine(&target, Some("14_after_restart_before_journal"));
    assert!(crashed(&mut engine, rig.run_at_doctor(None)));
    assert_eq!(target.count("restart"), 1);
    assert!(rig.post().instance_after_restart.is_none());
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.resume_run()).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(target.count("restart"), 1);
    let post = rig.post();
    assert_eq!(post.instance_before_restart.as_deref(), Some("id-0"));
    assert_eq!(post.instance_after_restart.as_deref(), Some("id-1"));
}

#[test]
fn stopped_daemon_is_started_with_install_then_continues() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.alive.set(false);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    let calls = target.calls.borrow();
    let at = |name: &str| calls.iter().position(|c| c == name).unwrap();
    assert!(at("install") < at("doctor"));
    assert_eq!(calls.iter().filter(|c| *c == "restart").count(), 1);
}

#[test]
fn daemon_still_down_after_install_fails_even_if_doctor_and_id_work() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.alive.set(false);
    target.install_revives.set(false);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.step, InstallerStepKind::Doctor);
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("install"), 1);
    assert_eq!(target.count("restart"), 0);
    assert_eq!(target.count("doctor"), 0);
    assert!(rig.out.text().contains("診斷：安裝後驗證："));
    // 60 秒期限、每 3 秒重試：假時鐘走到期限。
    assert!(fake_now() >= Duration::from_secs(60));
    assert!(target.count("health") >= 20);
}

#[test]
fn health_never_returns_after_restart_times_out() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.health_after_restart.set(false);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("restart"), 1);
    assert!(fake_now() >= Duration::from_secs(60));
    assert!(rig
        .out
        .text()
        .contains("安裝後驗證：重啟後 health 或 doctor 未通過"));
    assert!(rig.post().verified_unix.is_none());
}

#[test]
fn doctor_recovers_on_third_attempt_after_restart() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    // 第一次進步驟的 doctor 為 true，之後（重啟後）依序 false、false、true。
    target
        .doctor_queue
        .borrow_mut()
        .extend([true, false, false]);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(target.count("restart"), 1);
    assert_eq!(fake_now(), Duration::from_secs(6));
}

#[test]
fn doctor_false_beyond_sixty_seconds_after_restart_fails() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.doctor_queue.borrow_mut().push_back(true);
    let flag = &target;
    flag.doctor_default.set(false);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("restart"), 1);
    assert_eq!(fake_now(), Duration::from_secs(60));
}

#[test]
fn doctor_false_on_entry_keeps_current_failure_without_restart() {
    let rig = Rig::new();
    let target = FakeTarget::new();
    target.doctor_default.set(false);
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_doctor(None)).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::DoctorFailed));
    assert_eq!(target.count("restart"), 0);
    assert_eq!(target.count("facts"), 0);
}

#[test]
fn fixture_path_without_formal_never_calls_new_ports() {
    CLOCK.with(|c| c.set(Duration::ZERO));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("legacy");
    fixture_init(&root).unwrap();
    let legacy = FixtureLegacy::open(&root).unwrap();
    let state = temp.path().join("state");
    fs::create_dir(&state).unwrap();
    let target = FakeTarget::new();
    let mut engine = Engine {
        state: state.clone(),
        formal: None,
        post_install: None,
        legacy_identity: Some(legacy.identity(&root).unwrap()),
        legacy_root: Some(root),
        legacy: &legacy,
        target: &target,
        sleep: fake_sleep,
        now: fake_now,
        kill_seq: None,
        kill_point: None,
        out: Box::new(io::sink()),
    };
    let mut run = fresh_run();
    run.step = InstallerStepKind::Doctor;
    run.target = Some(engine.current_target().unwrap());
    let run = engine.step(run).unwrap();
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    for name in ["health", "install", "facts", "id", "restart"] {
        assert_eq!(target.count(name), 0, "{name}");
    }
    assert_eq!(target.count("doctor"), 1);
}

#[test]
fn journal_without_post_install_field_still_reads() {
    let rig = Rig::new();
    let run = rig.run_at_doctor(None);
    let mut value = serde_json::to_value(&run).unwrap();
    assert!(value["install_progress"].get("post_install").is_none());
    let back: InstallerRunRecord = serde_json::from_value(value.clone()).unwrap();
    assert!(back.install_progress.unwrap().post_install.is_none());
    value["install_progress"]["post_install"] = serde_json::json!({"instance_before_restart": "x"});
    let back: InstallerRunRecord = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        back.install_progress
            .unwrap()
            .post_install
            .unwrap()
            .instance_before_restart
            .as_deref(),
        Some("x")
    );
    value["install_progress"]["post_install"] = serde_json::json!({"unknown": 1});
    assert!(serde_json::from_value::<InstallerRunRecord>(value).is_err());
}

struct PanicTarget;
impl InstallTargetPort for PanicTarget {
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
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
    fn enable_intake(&self) -> Result<(), InstallerError> {
        unreachable!()
    }
}

fn config_json(home: &Path, post_install: Option<serde_json::Value>) -> serde_json::Value {
    let mut value = serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]},
        "readback_samples": 1, "instance": "test", "systemctl": "/synthetic/systemctl", "copy_roots": [],
        "adapter": {
            "home": home,
            "disable_inventory": {"schema_version": 1, "entries": [], "protected_paths": [], "content_checks": [], "legacy_command_fragments": [], "migrated_since_unix": 0, "cortex_command_marker": "cortex"},
            "probes": {}, "authority_roots": [], "absent_roots": [], "inventory": {"schema_version": 1}, "identities": {},
            "git": {"schema_version": 1, "refs": [], "worktrees": [], "clones": []}, "restart_period_secs": 1
        }
    });
    if let Some(post_install) = post_install {
        value["post_install"] = post_install;
    }
    serde_json::from_value::<CortexInstallConfigRecord>(value.clone()).unwrap();
    value
}

fn state_entries(state: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(state)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn dispatch_rejects_missing_or_invalid_post_install_before_any_effect() {
    let invalid = serde_json::json!({"target_branch": " ", "integration_gate_revision": 0, "gate_timeout_secs": 0, "agent_parallelism": 0});
    for post_install in [None, Some(invalid)] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("resident");
        let state = home.join(".local/state/thala-installer/test");
        fs::create_dir_all(&state).unwrap();
        let config_path = temp.path().join("config.json");
        fs::write(
            &config_path,
            serde_json::to_vec(&config_json(&home, post_install.clone())).unwrap(),
        )
        .unwrap();
        let machine = temp.path().join("machine-id");
        fs::write(&machine, "test-host\n").unwrap();
        let env: BTreeMap<String, String> = [("THALA_DEPLOYMENT".into(), "direct".into())]
            .into_iter()
            .collect();
        let built = Cell::new(0);
        let fixture_root = temp.path().join("legacy");
        fixture_init(&fixture_root).unwrap();
        let factory = |_, _: &Path| -> Box<dyn LegacyAdapterPort> {
            built.set(built.get() + 1);
            Box::new(FixtureLegacy::open(&fixture_root).unwrap())
        };
        let before = state_entries(&state);
        for (recover, dry) in [(false, false), (false, true), (true, false)] {
            let error = host::dispatch_cortex(
                &state,
                &env,
                temp.path(),
                &config_path,
                recover,
                dry,
                false,
                Some(&PanicTarget),
                &machine,
                42,
                &factory,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("post_install"), "{error}");
            if post_install.is_some() {
                for field in [
                    "target_branch",
                    "integration_gate_revision",
                    "gate_timeout_secs",
                    "agent_parallelism",
                ] {
                    assert!(error.contains(field), "{error}");
                }
            }
            assert_eq!(state_entries(&state), before, "recover={recover} dry={dry}");
        }
        assert_eq!(built.get(), 0, "提早拒絕前不得建立 legacy adapter");
        // abort 不受此限制：錯誤（若有）與 post_install 無關，且同樣不留下新檔。
        let abort = host::dispatch_cortex(
            &state,
            &env,
            temp.path(),
            &config_path,
            false,
            false,
            true,
            Some(&PanicTarget),
            &machine,
            42,
            &factory,
        );
        if let Err(error) = abort {
            assert!(!error.to_string().contains("post_install"), "{error}");
        }
    }
}
