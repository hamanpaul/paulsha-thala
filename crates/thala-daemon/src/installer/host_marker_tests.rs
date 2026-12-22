//! 第 15 步交接 marker（WP-E1 第 3 卡）：寫入條件、續跑與刪除前核對。
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub(super) const IMAGE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
pub(super) const BINARY: &str = "2222222222222222222222222222222222222222222222222222222222222222";
pub(super) const CONDITIONS: [&str; 8] = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"];

/// 寫齊八項證據與清單；X13 的 artifact_sha256 為 `artifact`。
pub(super) fn write_evidence_for(state: &Path, artifact: &str, skip: &[&str]) {
    fs::create_dir_all(state.join("evidence")).unwrap();
    let mut entries = Vec::new();
    for condition in CONDITIONS {
        if skip.contains(&condition) {
            continue;
        }
        let body = format!("synthetic evidence {condition}");
        let relative = format!("evidence/{condition}.txt");
        fs::write(state.join(&relative), &body).unwrap();
        let mut entry = serde_json::json!({
            "condition": condition,
            "evidence_path": relative,
            "sha256": format!("{:x}", Sha256::digest(body.as_bytes())),
            "registrant": "test",
            "recorded_at": "2026-12-22T00:00:00Z",
        });
        if condition == "X13" {
            entry["artifact_sha256"] = serde_json::json!(artifact);
        }
        entries.push(entry);
    }
    fs::write(
        state.join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version": 1, "entries": entries})).unwrap(),
    )
    .unwrap();
}

pub(super) fn write_evidence(state: &Path) {
    write_evidence_for(state, IMAGE, &[]);
}

/// 建立 `<runtimes>/<build>/` 與指向它的 `current`。
pub(super) fn write_runtime_current(runtimes: &Path, image: &str, binary: &str) {
    let build = runtimes.join("build-1");
    fs::create_dir_all(build.join("thala/builtin-release")).unwrap();
    fs::write(
        build.join("export.json"),
        serde_json::to_vec(&serde_json::json!({"Id": format!("sha256:{image}")})).unwrap(),
    )
    .unwrap();
    fs::write(
        build.join("thala/builtin-release/manifest.json"),
        serde_json::to_vec(&serde_json::json!({"binary_sha256": binary})).unwrap(),
    )
    .unwrap();
    let _ = fs::remove_file(runtimes.join("current"));
    std::os::unix::fs::symlink("build-1", runtimes.join("current")).unwrap();
}

use super::handoff::{marker_file_sha256, read_marker, write_marker, HandoffMarkerRecord};
use super::*;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use thala_domain::replacement_fence::{
    InstallerBindingRecord, InstallerReplacementRecord, PostInstallProgressRecord,
};

fn fake_now() -> Duration {
    Duration::ZERO
}
fn fake_sleep(_: Duration) {}

/// 只記錄 handoff_artifact 與 enable_intake 呼叫次數的假 target。
struct MarkerTarget {
    artifact: RefCell<Result<HandoffArtifactRecord, String>>,
    handoff_calls: Cell<u32>,
    enable_calls: Cell<u32>,
}
impl MarkerTarget {
    fn new() -> Self {
        Self {
            artifact: RefCell::new(Ok(HandoffArtifactRecord {
                image_digest: IMAGE.into(),
                binary_digest: Some(BINARY.into()),
            })),
            handoff_calls: Cell::new(0),
            enable_calls: Cell::new(0),
        }
    }
}
impl InstallTargetPort for MarkerTarget {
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
    fn handoff_artifact(&self) -> Result<HandoffArtifactRecord, InstallerError> {
        self.handoff_calls.set(self.handoff_calls.get() + 1);
        self.artifact
            .borrow()
            .clone()
            .map_err(InstallerError::Adapter)
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.enable_calls.set(self.enable_calls.get() + 1);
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
    legacy_root: PathBuf,
    out: Sink,
}

impl Rig {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("legacy");
        fixture_init(&root).unwrap();
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        write_evidence(&state);
        Self {
            legacy: FixtureLegacy::open(&root).unwrap(),
            legacy_root: root,
            _temp: temp,
            state,
            out: Sink::default(),
        }
    }
    fn engine<'a>(&'a self, target: &'a MarkerTarget, kill: Option<&str>) -> Engine<'a> {
        Engine {
            state: self.state.clone(),
            formal: Some(binding(&self.state)),
            post_install: None,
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
    /// smoke 已完成、尚在第 15 步的 run。
    fn run_at_smoke(&self, verified: bool, db_identity: Option<&str>) -> InstallerRunRecord {
        let mut run = fresh_run();
        run.step = InstallerStepKind::ProductionSmoke;
        run.replacement = Some(InstallerReplacementRecord {
            binding: binding(&self.state),
            items: vec![],
            signoffs: vec![],
            resume_removal: false,
        });
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: "run-label".into(),
            container_started: true,
            volume_set_key: Some(VolumeSetKey("key".into())),
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(thala_domain::ids::ClaimId::from("smoke-run-label")),
            smoke_submitted: true,
            smoke_done: true,
            deployment_sha256: None,
            db_identity: db_identity.map(str::to_owned),
            smoke_submit_sha256: None,
            post_install: verified.then(|| PostInstallProgressRecord {
                verified_unix: Some(1),
                ..Default::default()
            }),
            handoff_marker_sha256: None,
        });
        run
    }
    fn marker_path(&self) -> PathBuf {
        self.state.join("handoff-marker.json")
    }
    fn journal(&self) -> InstallerRunRecord {
        read_json(&self.state.join("journal.json")).unwrap()
    }
    fn expected_marker(&self) -> HandoffMarkerRecord {
        HandoffMarkerRecord::new(
            "run-label".into(),
            "db-1".into(),
            "version".into(),
            IMAGE.into(),
            Some(BINARY.into()),
            "3".repeat(64),
        )
    }
}

fn crashed(engine: &mut Engine, run: InstallerRunRecord) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = engine.step(run);
    }))
    .is_err()
}

#[test]
fn all_conditions_write_marker_record_journal_and_open_intake_once() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_smoke(true, Some("db-1"))).unwrap();
    assert!(run.stopped.is_none());
    assert_eq!(run.step, InstallerStepKind::EnableThala);
    assert_eq!(target.enable_calls.get(), 0);
    let marker = read_marker(&rig.state).unwrap().unwrap();
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(rig.marker_path()).unwrap()).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["installer_run_label"], "run-label");
    assert_eq!(value["db_identity"], "db-1");
    assert_eq!(
        value["thala_version"],
        format!("{}+tree", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(value["image_digest"], IMAGE);
    assert_eq!(value["binary_digest"], BINARY);
    let manifest = fs::read(rig.state.join("handoff-evidence.json")).unwrap();
    assert_eq!(
        value["evidence_manifest_sha256"],
        format!("{:x}", Sha256::digest(&manifest))
    );
    let written = value["written_at"].as_str().unwrap();
    assert!(written.ends_with('Z') && written.len() == 20, "{written}");
    assert_eq!(
        fs::metadata(rig.marker_path()).unwrap().mode() & 0o777,
        0o600
    );
    let sha = marker_file_sha256(&rig.state).unwrap();
    assert_eq!(
        run.install_progress.as_ref().unwrap().handoff_marker_sha256,
        sha
    );
    assert_eq!(
        rig.journal()
            .install_progress
            .unwrap()
            .handoff_marker_sha256,
        sha
    );
    drop(marker);
    // 第 16 步開放送件恰好一次。
    let run = engine.step(run).unwrap();
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert_eq!(target.enable_calls.get(), 1);
    // 沒有殘留暫存檔。
    assert!(fs::read_dir(&rig.state).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
}

fn assert_stopped_without_marker(
    rig: &Rig,
    target: &MarkerTarget,
    run: InstallerRunRecord,
) -> String {
    assert_eq!(run.step, InstallerStepKind::ProductionSmoke);
    assert_eq!(run.stopped, Some(InstallerStopReason::SmokeFailed));
    assert!(!rig.marker_path().exists());
    assert_eq!(target.enable_calls.get(), 0);
    let text = rig.out.text();
    assert!(text.contains("診斷：交接條件："), "{text}");
    text
}

#[test]
fn unmet_conditions_stop_at_step_fifteen_each() {
    // (說明, 缺少的證據, 竄改證據檔, 安裝後驗證已通過, db_identity, 預期輸出片段)
    type Case<'a> = (&'a str, &'a [&'a str], bool, bool, Option<&'a str>, &'a str);
    let cases: [Case; 5] = [
        (
            "證據缺項",
            &["X5"],
            false,
            true,
            Some("db-1"),
            "X5：缺少證據",
        ),
        (
            "digest 不符",
            &[],
            true,
            true,
            Some("db-1"),
            "證據 digest 不符",
        ),
        (
            "安裝後驗證未完成",
            &[],
            false,
            false,
            Some("db-1"),
            "X12 安裝後驗證尚未通過",
        ),
        (
            "db_identity 缺少",
            &[],
            false,
            true,
            None,
            "缺少 db_identity",
        ),
        (
            "X13 產物不符",
            &[],
            false,
            true,
            Some("db-1"),
            "X13：產物 digest 不符",
        ),
    ];
    for (name, skip, tamper, verified, db, needle) in cases {
        let rig = Rig::new();
        let target = MarkerTarget::new();
        if name == "X13 產物不符" {
            write_evidence_for(&rig.state, &"9".repeat(64), &[]);
        } else {
            write_evidence_for(&rig.state, IMAGE, skip);
        }
        if tamper {
            fs::write(rig.state.join("evidence/X2.txt"), "changed").unwrap();
        }
        let mut engine = rig.engine(&target, None);
        let run = engine.step(rig.run_at_smoke(verified, db)).unwrap();
        let text = assert_stopped_without_marker(&rig, &target, run);
        assert!(text.contains(needle), "{name}: {text}");
    }
}

#[test]
fn all_unmet_conditions_are_listed_together() {
    let rig = Rig::new();
    write_evidence_for(&rig.state, &"9".repeat(64), &["X5"]);
    fs::write(rig.state.join("evidence/X2.txt"), "changed").unwrap();
    let target = MarkerTarget::new();
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_smoke(false, None)).unwrap();
    let text = assert_stopped_without_marker(&rig, &target, run);
    for needle in [
        "X12 安裝後驗證尚未通過",
        "缺少 db_identity",
        "X5：缺少證據",
        "證據 digest 不符",
        "X13：產物 digest 不符",
    ] {
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn artifact_failure_stops_without_marker() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    *target.artifact.borrow_mut() = Err("沒有產物".into());
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_smoke(true, Some("db-1"))).unwrap();
    let text = assert_stopped_without_marker(&rig, &target, run);
    assert!(text.contains("沒有產物"), "{text}");
}

#[test]
fn crash_before_marker_then_resume_writes_it_once() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    let run = rig.run_at_smoke(true, Some("db-1"));
    let mut engine = rig.engine(&target, Some("15_before_marker"));
    assert!(crashed(&mut engine, run.clone()));
    assert!(!rig.marker_path().exists());
    let mut engine = rig.engine(&target, None);
    let next = engine.step(run).unwrap();
    assert_eq!(next.step, InstallerStepKind::EnableThala);
    assert!(read_marker(&rig.state).unwrap().is_some());
    assert_eq!(
        next.install_progress.unwrap().handoff_marker_sha256,
        marker_file_sha256(&rig.state).unwrap()
    );
}

#[test]
fn crash_after_marker_before_journal_resumes_without_rewrite() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    let run = rig.run_at_smoke(true, Some("db-1"));
    let mut engine = rig.engine(&target, Some("15_after_marker_before_journal"));
    assert!(crashed(&mut engine, run.clone()));
    let bytes = fs::read(rig.marker_path()).unwrap();
    let inode = fs::metadata(rig.marker_path()).unwrap().ino();
    assert!(rig.journal_has_no_marker());
    let mut engine = rig.engine(&target, None);
    let next = engine.step(run).unwrap();
    assert_eq!(next.step, InstallerStepKind::EnableThala);
    assert_eq!(fs::read(rig.marker_path()).unwrap(), bytes);
    assert_eq!(fs::metadata(rig.marker_path()).unwrap().ino(), inode);
    assert_eq!(
        next.install_progress.unwrap().handoff_marker_sha256,
        Some(format!("{:x}", Sha256::digest(&bytes)))
    );
}

impl Rig {
    fn journal_has_no_marker(&self) -> bool {
        match fs::read(self.state.join("journal.json")) {
            Ok(bytes) => serde_json::from_slice::<InstallerRunRecord>(&bytes)
                .unwrap()
                .install_progress
                .map_or(true, |p| p.handoff_marker_sha256.is_none()),
            Err(_) => true,
        }
    }
}

#[test]
fn existing_marker_with_other_fields_fails_and_is_not_overwritten() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    let manifest = format!(
        "{:x}",
        Sha256::digest(fs::read(rig.state.join("handoff-evidence.json")).unwrap())
    );
    let other = HandoffMarkerRecord::new(
        "other-run".into(),
        "db-1".into(),
        "version".into(),
        "4".repeat(64),
        Some(BINARY.into()),
        manifest,
    );
    write_marker(&rig.state, &other).unwrap();
    let bytes = fs::read(rig.marker_path()).unwrap();
    let mut engine = rig.engine(&target, None);
    let run = engine.step(rig.run_at_smoke(true, Some("db-1"))).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::SmokeFailed));
    let text = rig.out.text();
    assert!(
        text.contains("診斷：交接條件：既有 marker 欄位不符："),
        "{text}"
    );
    for field in ["installer_run_label", "thala_version", "image_digest"] {
        assert!(text.contains(field), "{field}: {text}");
    }
    assert!(!text.contains("、db_identity") && !text.contains("：db_identity"));
    assert_eq!(fs::read(rig.marker_path()).unwrap(), bytes);
    assert_eq!(target.enable_calls.get(), 0);
}

#[test]
fn journal_record_requires_matching_marker_file() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    // 先正常寫入一次，取得 journal 記錄。
    let mut engine = rig.engine(&target, None);
    let done = engine.step(rig.run_at_smoke(true, Some("db-1"))).unwrap();
    let recorded = done.install_progress.clone().unwrap();
    let bytes = fs::read(rig.marker_path()).unwrap();
    let inode = fs::metadata(rig.marker_path()).unwrap().ino();
    let again = || {
        let mut run = rig.run_at_smoke(true, Some("db-1"));
        run.install_progress = Some(recorded.clone());
        run
    };
    // 檔案與記錄相符：成功且不重寫。
    let ok = engine.step(again()).unwrap();
    assert_eq!(ok.step, InstallerStepKind::EnableThala);
    assert_eq!(fs::read(rig.marker_path()).unwrap(), bytes);
    assert_eq!(fs::metadata(rig.marker_path()).unwrap().ino(), inode);
    // 檔案被改動。
    fs::write(rig.marker_path(), b"{}").unwrap();
    let run = engine.step(again()).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::SmokeFailed));
    assert!(rig.out.text().contains("sha256 不符"), "{}", rig.out.text());
    assert_eq!(fs::read(rig.marker_path()).unwrap(), b"{}");
    // 檔案缺失。
    fs::remove_file(rig.marker_path()).unwrap();
    let run = engine.step(again()).unwrap();
    assert_eq!(run.stopped, Some(InstallerStopReason::SmokeFailed));
    assert!(rig.out.text().contains("檔案不存在"), "{}", rig.out.text());
    assert!(!rig.marker_path().exists());
}

#[test]
fn write_marker_never_overwrites_and_leaves_no_temporary_file() {
    let rig = Rig::new();
    let marker = rig.expected_marker();
    let sha = write_marker(&rig.state, &marker).unwrap();
    assert_eq!(marker_file_sha256(&rig.state).unwrap(), Some(sha));
    let bytes = fs::read(rig.marker_path()).unwrap();
    let before: Vec<_> = fs::read_dir(&rig.state)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let other = HandoffMarkerRecord::new(
        "other".into(),
        "db-2".into(),
        "v".into(),
        IMAGE.into(),
        None,
        "3".repeat(64),
    );
    assert!(write_marker(&rig.state, &other).is_err());
    assert_eq!(fs::read(rig.marker_path()).unwrap(), bytes);
    let mut after: Vec<_> = fs::read_dir(&rig.state)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let mut before = before;
    before.sort();
    after.sort();
    assert_eq!(before, after);
}

#[test]
fn fixture_engine_never_asks_for_handoff_artifact() {
    let rig = Rig::new();
    let target = MarkerTarget::new();
    let mut engine = rig.engine(&target, None);
    engine.formal = None;
    engine.legacy_root = Some(rig.legacy_root.clone());
    engine.legacy_identity = Some(
        super::rooted::Root::open(&rig.legacy_root)
            .unwrap()
            .identity(&rig.legacy_root)
            .unwrap(),
    );
    let mut run = rig.run_at_smoke(false, None);
    run.replacement = None;
    run.target = Some(engine.current_target().unwrap());
    let run = engine.step(run).unwrap();
    assert_eq!(run.step, InstallerStepKind::EnableThala);
    assert_eq!(target.handoff_calls.get(), 0);
    assert!(!rig.marker_path().exists());
}

// ---- 刪除前核對（dispatch）----

struct NoLegacy;
impl LegacyAdapterPort for NoLegacy {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn shutdown_acknowledged(&self, _: u64) -> Result<bool, InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        Err(InstallerError::Adapter("legacy 被呼叫".into()))
    }
    fn restart_period_secs(&self) -> u64 {
        1
    }
}

struct DispatchRig {
    temp: tempfile::TempDir,
    state: PathBuf,
    config_path: PathBuf,
    machine: PathBuf,
}
impl DispatchRig {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let value = serde_json::json!({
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
        });
        let state = temp
            .path()
            .join("resident/.local/state/thala-installer/test");
        fs::create_dir_all(&state).unwrap();
        let config_path = temp.path().join("config.json");
        fs::write(&config_path, serde_json::to_vec(&value).unwrap()).unwrap();
        let machine = temp.path().join("machine-id");
        fs::write(&machine, "test-host\n").unwrap();
        Self {
            temp,
            state,
            config_path,
            machine,
        }
    }
    fn dispatch(
        &self,
        target: &MarkerTarget,
        recover: bool,
        dry: bool,
        abort: bool,
    ) -> Result<u8, InstallerError> {
        let env = [("THALA_DEPLOYMENT".into(), "direct".into())]
            .into_iter()
            .collect();
        let factory = |_, _: &Path| -> Box<dyn LegacyAdapterPort> { Box::new(NoLegacy) };
        host::dispatch_cortex(
            &self.state,
            &env,
            self.temp.path(),
            &self.config_path,
            recover,
            dry,
            abort,
            Some(target),
            &self.machine,
            42,
            &factory,
        )
    }
    fn listing(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out: Vec<_> = fs::read_dir(&self.state)
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                let body = fs::read(&path).unwrap_or_default();
                (path, body)
            })
            .collect();
        out.sort();
        out
    }
    fn write_journal(&self, deletion_started: bool) {
        let mut run = fresh_run();
        run.deletion_started = deletion_started;
        atomic_json(&self.state.join("journal.json"), &run).unwrap();
    }
}

const EARLY: &str = "刪除前核對未滿足";

#[test]
fn dispatch_refuses_incomplete_evidence_before_creating_anything() {
    // run、run --dry-run、尚未開始刪除的 resume。
    for (recover, dry, journal) in [
        (false, false, None),
        (false, true, None),
        (true, false, None),
        (true, false, Some(false)),
    ] {
        let rig = DispatchRig::new();
        if let Some(started) = journal {
            rig.write_journal(started);
        }
        let before = rig.listing();
        let target = MarkerTarget::new();
        let error = rig.dispatch(&target, recover, dry, false).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("交接條件：") && text.contains(EARLY),
            "{text}"
        );
        assert!(text.contains("manifest"), "{text}");
        assert_eq!(rig.listing(), before, "{recover} {dry}");
        assert_eq!(target.handoff_calls.get(), 1);
    }
}

#[test]
fn dispatch_early_check_lists_every_unmet_item() {
    let rig = DispatchRig::new();
    write_evidence_for(&rig.state, &"9".repeat(64), &["X5"]);
    fs::write(rig.state.join("evidence/X2.txt"), "changed").unwrap();
    let before = rig.listing();
    let error = rig
        .dispatch(&MarkerTarget::new(), false, false, false)
        .unwrap_err()
        .to_string();
    for needle in ["X5：缺少證據", "證據 digest 不符", "X13：產物 digest 不符"] {
        assert!(error.contains(needle), "{needle}: {error}");
    }
    assert_eq!(rig.listing(), before);
}

#[test]
fn dispatch_started_resume_and_abort_skip_the_early_check() {
    let rig = DispatchRig::new();
    rig.write_journal(true);
    let target = MarkerTarget::new();
    let resumed = rig.dispatch(&target, true, false, false);
    assert!(!format!("{resumed:?}").contains(EARLY), "{resumed:?}");
    let aborted = rig.dispatch(&target, false, false, true);
    assert!(!format!("{aborted:?}").contains(EARLY), "{aborted:?}");
    assert_eq!(target.handoff_calls.get(), 0);
}
