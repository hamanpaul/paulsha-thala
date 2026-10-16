use super::*;
use std::cell::{Cell, RefCell};

fn fast_sleep(_: Duration) {}

struct Target {
    key: VolumeSetKey,
    calls: RefCell<Vec<String>>,
    fail: Cell<bool>,
    root: tempfile::TempDir,
}
impl Target {
    fn new() -> Self {
        Self {
            key: VolumeSetKey("fixture-volume".into()),
            calls: RefCell::default(),
            fail: Cell::new(false),
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn call(&self, name: &str) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push(name.into());
        if self.fail.get() {
            Err(InstallerError::Adapter("injected".into()))
        } else {
            Ok(())
        }
    }
}
impl Target {
    fn stored_smoke(&self) -> Option<ClaimId> {
        let path = self.root.path().join("smoke.json");
        if path.exists() {
            Some(read_json(&path).unwrap())
        } else {
            None
        }
    }
    fn update(&self, f: impl FnOnce(&mut InstallProgressRecord)) {
        let path = self.root.path().join("installation.json");
        let mut p: InstallProgressRecord = read_json(&path).unwrap();
        f(&mut p);
        atomic_json(&path, &p).unwrap();
    }
}
impl InstallTargetPort for Target {
    fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        self.call("install")?;
        let path = self.root.path().join("installation.json");
        if path.exists() {
            let prior: InstallProgressRecord = read_json(&path)?;
            assert_eq!(prior.installer_run_label, p.installer_run_label);
            assert_eq!(prior.volume_set_key, Some(self.key.clone()));
        } else {
            let mut installed = p.clone();
            installed.container_started = true;
            installed.volume_set_key = Some(self.key.clone());
            atomic_json(&path, &installed)?;
        }
        if let Some(key) = &p.volume_set_key {
            assert_eq!(key, &self.key);
        }
        Ok(self.key.clone())
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        self.call("seed")?;
        self.update(|p| p.repo_seeded = true);
        Ok(())
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.call("health")?;
        self.update(|p| p.healthy = true);
        Ok(true)
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        self.call("initialize")?;
        // No reset: a resumed installation retains the existing smoke identity.
        Ok(())
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.call("doctor")?;
        Ok(true)
    }
    fn smoke(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.call("smoke")?;
        let id = p
            .smoke_claim
            .clone()
            .expect("id persisted before submission");
        if let Some(prior) = self.stored_smoke() {
            assert_eq!(prior, id);
        } else {
            atomic_json(&self.root.path().join("smoke.json"), &id)?;
        }
        self.update(|prior| {
            prior.smoke_claim = Some(id);
            prior.smoke_submitted = true;
            prior.smoke_done = true;
        });
        Ok(true)
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.call("enable")?;
        let p: InstallProgressRecord = read_json(&self.root.path().join("installation.json"))?;
        assert!(p.smoke_submitted && p.smoke_done);
        fs::write(self.root.path().join("intake-open"), b"open").unwrap();
        Ok(())
    }
}

fn setup() -> (tempfile::TempDir, FixtureLegacy, Target, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    fixture_init(&root).unwrap();
    (
        dir,
        FixtureLegacy::open(&root).unwrap(),
        Target::new(),
        root,
    )
}
fn engine<'a>(state: &Path, legacy: &'a dyn LegacyAdapterPort, target: &'a Target) -> Engine<'a> {
    Engine {
        state: state.into(),
        legacy,
        target,
        sleep: fast_sleep,
        kill_seq: None,
        out: Box::new(io::sink()),
    }
}
fn digest(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, path: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        if !path.exists() {
            return;
        }
        let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(Result::unwrap).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if e.file_type().unwrap().is_dir() {
                walk(root, &e.path(), out);
            } else {
                out.push((
                    e.path()
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into(),
                    fs::read(e.path()).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    for part in ["state", "workspace"] {
        walk(root, &root.join(part), &mut out);
    }
    out
}

#[test]
fn c9_delete_requires_fence_stop_second_scan_all_zero_in_order() {
    let (dir, legacy, target, root) = setup();
    let state = dir.path().join("installer");
    let recorded = Recorded {
        legacy: &legacy,
        state: state.clone(),
        calls: RefCell::default(),
    };
    let mut e = engine(&state, &recorded, &target);
    let run = e.execute(false, false).unwrap();
    let calls = recorded.calls.borrow();
    assert_eq!(
        &calls[..6],
        &["scan", "fence", "probes", "stop", "ack", "scan"]
    );
    let remove = calls.iter().position(|c| *c == "remove").unwrap();
    assert!(calls[6..remove].iter().all(|c| *c == "restart"));
    assert!(remove > 6);
    assert_eq!(calls[remove + 1], "absent");
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    assert!(run.deletion_started && run.fence.clean_scan_after_stop);
    assert!(run.first_scan.is_some() && run.post_shutdown_scan.is_some());
    assert!(legacy.verify_absent().unwrap());
    assert!(!root.join("state").exists());
    assert_eq!(
        &*target.calls.borrow(),
        &[
            "install",
            "seed",
            "health",
            "initialize",
            "doctor",
            "smoke",
            "enable"
        ]
    );
}

#[test]
fn c9_r1_claim_created_before_fence_detected_by_second_scan_stop() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    run.first_scan = Some(legacy.authority_scan().unwrap());
    fixture_mutate(&root, "intake", false).unwrap();
    run.step = InstallerStepKind::EstablishFence;
    e.save(&mut run).unwrap();
    let stopped = e.drive(run).unwrap();
    assert_eq!(
        stopped.stopped,
        Some(InstallerStopReason::NonTerminalClaims)
    );
    assert!(root.join("state/authority.json").exists());
    assert!(target.calls.borrow().is_empty());
}
#[test]
fn c9_r1_claim_create_after_fence_fails_closed() {
    let (_dir, legacy, _target, root) = setup();
    legacy.establish_fence().unwrap();
    let before = digest(&root);
    for surface in ["intake", "control", "scheduler", "writer"] {
        assert!(!fixture_mutate(&root, surface, false).unwrap());
    }
    assert_eq!(digest(&root), before);
}
#[test]
fn c9_r2_writer_restart_after_fence_blocked_and_delete_refused() {
    let (dir, legacy, target, root) = setup();
    legacy.establish_fence().unwrap();
    assert!(!fixture_mutate(&root, "scheduler", false).unwrap());
    fs::write(root.join("supervisor-enabled"), b"1").unwrap();
    fs::write(root.join("supervisor-resists-stop"), b"1").unwrap();
    let run = engine(&dir.path().join("installer"), &legacy, &target)
        .execute(false, false)
        .unwrap();
    assert!(matches!(
        run.stopped,
        Some(InstallerStopReason::WriterCanRestart { .. })
    ));
    assert!(!run.deletion_started);
}
#[test]
fn c9_check_failure_preserves_state_table() {
    for (field, value, reason) in [
        (
            "claims",
            serde_json::json!({"a":"waiting"}),
            InstallerStopReason::NonTerminalClaims,
        ),
        (
            "claims",
            serde_json::json!({"a":"blocked"}),
            InstallerStopReason::NonTerminalClaims,
        ),
        (
            "claims",
            serde_json::json!({"a":"running"}),
            InstallerStopReason::NonTerminalClaims,
        ),
        (
            "active_attempts",
            serde_json::json!(1),
            InstallerStopReason::ActiveAttempts,
        ),
        (
            "pending_effects",
            serde_json::json!(1),
            InstallerStopReason::PendingEffects,
        ),
        (
            "writers",
            serde_json::json!(["untracked"]),
            InstallerStopReason::LiveWriters,
        ),
    ] {
        let (dir, legacy, target, root) = setup();
        let file = root.join("state/authority.json");
        let mut state: serde_json::Value = read_json(&file).unwrap();
        state[field] = value;
        atomic_json(&file, &state).unwrap();
        let before = digest(&root);
        let run = engine(&dir.path().join("installer"), &legacy, &target)
            .execute(false, false)
            .unwrap();
        assert_eq!(run.stopped, Some(reason));
        assert!(!run.deletion_started);
        assert_eq!(digest(&root), before);
    }
}
#[test]
fn c9_fence_ineffective_on_one_surface_stops_before_stop() {
    let (dir, legacy, target, root) = setup();
    fs::write(root.join("bypass-control"), b"1").unwrap();
    let run = engine(&dir.path().join("installer"), &legacy, &target)
        .execute(false, false)
        .unwrap();
    assert_eq!(
        run.stopped,
        Some(InstallerStopReason::FenceIneffective {
            surface: "control".into()
        })
    );
    assert!(!root.join("stop").exists());
}
#[test]
fn c9_crash_at_each_step_resumes_safely() {
    for cut in 1..=17 {
        let (dir, legacy, target, root) = setup();
        let state = dir.path().join("installer");
        let mut e = engine(&state, &legacy, &target);
        let mut run = fresh_run();
        e.save(&mut run).unwrap();
        for _ in 1..cut {
            run = e.step(run).unwrap();
            assert!(run.stopped.is_none());
        }
        // Simulate a process disappearing at the durable boundary. No prior scan may authorize deletion.
        e.write_lock_record(&run).unwrap();
        let resumed = e.execute(true, false).unwrap();
        assert!(resumed.stopped.is_none(), "cut={cut}: {resumed:?}");
        assert!(legacy.verify_absent().unwrap());
        assert_eq!(resumed.step, InstallerStepKind::ReleaseLock);
        assert!(!root.join("workspace").exists());
    }
}
#[test]
fn c9_second_installer_refused_by_lock() {
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let _lock = lock_state(&state).unwrap();
    assert!(matches!(
        engine(&state, &legacy, &target).execute(false, false),
        Err(InstallerError::LockHeld)
    ));
}
#[test]
fn c9_adapter_refuses_path_outside_declared_root() {
    let (dir, legacy, _target, root) = setup();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"unchanged").unwrap();
    fs::remove_dir_all(root.join("workspace")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("workspace")).unwrap();
    legacy.establish_fence().unwrap();
    legacy.stop_and_disable().unwrap();
    assert!(matches!(
        legacy.remove_all(),
        Err(InstallerError::OutsideRoot)
    ));
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"unchanged");
    assert!(root.join("state").exists());
}
#[test]
fn c9_injected_failure_steps_2_to_9_preserves_legacy_digest() {
    for cut in [2, 3, 4, 5, 6, 7, 9] {
        let (dir, legacy, target, root) = setup();
        let mut e = engine(&dir.path().join("installer"), &legacy, &target);
        let mut run = fresh_run();
        while step_number(run.step) < cut {
            run = e.step(run).unwrap();
        }
        let before = digest(&root);
        run = e.failed(run, "injected").unwrap();
        assert!(run.stopped.is_some());
        assert_eq!(step_number(run.step), if cut == 9 { 9 } else { 8 });
        assert_eq!(digest(&root), before);
        let journal: InstallerRunRecord = read_json(&e.state.join("journal.json")).unwrap();
        assert_eq!(journal, run);
    }
}
#[test]
fn c9_shutdown_ack_timeout_stops() {
    let (dir, legacy, target, root) = setup();
    fs::write(root.join("no-ack"), b"1").unwrap();
    let run = engine(&dir.path().join("installer"), &legacy, &target)
        .execute(false, false)
        .unwrap();
    assert_eq!(
        run.stopped,
        Some(InstallerStopReason::ShutdownNotAcknowledged)
    );
    assert!(run.post_shutdown_scan.is_none());
}
#[test]
fn c9_abort_allowed_only_before_deletion() {
    let (dir, legacy, target, root) = setup();
    fs::write(root.join("no-ack"), b"1").unwrap();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let stopped = e.execute(false, false).unwrap();
    assert!(stopped.stopped.is_some());
    assert!(e.abort().unwrap().aborted);
    assert!(fixture_mutate(&root, "control", false).unwrap());
    let mut run = fresh_run();
    run.deletion_started = true;
    run.stopped = Some(InstallerStopReason::InstallFailed);
    e.save(&mut run).unwrap();
    assert!(e.abort().is_err());
}
#[test]
fn c9_supervisor_not_disabled_blocks_delete() {
    let (dir, legacy, target, root) = setup();
    fs::write(root.join("supervisor-resists-stop"), b"1").unwrap();
    let run = engine(&dir.path().join("installer"), &legacy, &target)
        .execute(false, false)
        .unwrap();
    assert!(matches!(
        run.stopped,
        Some(InstallerStopReason::WriterCanRestart { .. })
    ));
    assert!(!run.deletion_started);
}
#[test]
fn c9_dead_lock_holder_requires_recover() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    for _ in 0..7 {
        run = e.step(run).unwrap();
    }
    e.write_lock_record(&run).unwrap();
    let mut holder: InstallerLockRecord = read_json(&e.state.join("installer.lock")).unwrap();
    holder.pid = u32::MAX;
    atomic_json(&e.state.join("installer.lock"), &holder).unwrap();
    assert!(matches!(
        e.execute(false, false).unwrap().stopped,
        Some(InstallerStopReason::LockHolderDead { .. })
    ));
    fixture_mutate(&root, "intake", true).unwrap(); // a write probe cannot mutate
    let resumed = e.execute(true, false).unwrap();
    assert_eq!(resumed.recovered_from, Some(run.id));
    assert!(resumed.stopped.is_none());
}
#[test]
fn c9_restart_check_window_uses_adapter_period() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::VerifyNoAutoRestart {
        run = e.step(run).unwrap();
    }
    let elapsed = Cell::new(Duration::ZERO);
    let mut observe = |duration: Duration| {
        elapsed.set(elapsed.get() + duration);
        if elapsed.get() >= Duration::from_secs(25) {
            fs::write(root.join("supervisor-enabled"), b"1").unwrap();
        }
    };
    let reason = observe_restart(&legacy, &mut observe).unwrap().unwrap();
    assert!(matches!(
        reason,
        InstallerStopReason::WriterCanRestart { .. }
    ));
    assert!(elapsed.get() >= Duration::from_secs(25));
    fs::remove_file(root.join("supervisor-enabled")).unwrap();
    elapsed.set(Duration::ZERO);
    assert!(
        observe_restart(&legacy, &mut |d| elapsed.set(elapsed.get() + d))
            .unwrap()
            .is_none()
    );
    assert_eq!(elapsed.get(), Duration::from_secs(30));
}

// File-target half of F-C9-20: all three durable sub-boundaries retain ownership and volume identity.
#[test]
fn c9_resume_after_kill_in_step_12_reaches_step_16_file_target() {
    for cut in 0..3 {
        let (dir, legacy, target, _) = setup();
        let state = dir.path().join("installer");
        let recorded = Recorded {
            legacy: &legacy,
            state: state.clone(),
            calls: RefCell::default(),
        };
        let mut e = engine(&state, &recorded, &target);
        let mut run = fresh_run();
        while run.step != InstallerStepKind::InstallThala {
            run = e.step(run).unwrap();
        }
        let mut p = InstallProgressRecord {
            installer_run_label: run.id.0.clone(),
            container_started: false,
            volume_set_key: None,
            repo_seeded: false,
            healthy: false,
            smoke_claim: None,
            smoke_submitted: false,
            smoke_done: false,
        };
        run.install_progress = Some(p.clone());
        e.save(&mut run).unwrap();
        let key = target.install(&p).unwrap(); // crash (a) before journal
        if cut > 0 {
            p.container_started = true;
            p.volume_set_key = Some(key.clone());
            target.seed_repo().unwrap();
            if cut > 1 {
                p.repo_seeded = true;
            }
            run.install_progress = Some(p.clone());
            e.save(&mut run).unwrap();
        }
        e.write_lock_record(&run).unwrap();
        let before = recorded.calls.borrow().len();
        let recovered = e.execute(true, false).unwrap();
        assert!(recovered.stopped.is_none(), "{recovered:?}");
        let p = recovered.install_progress.unwrap();
        assert_eq!(p.installer_run_label, run.id.0);
        assert_eq!(p.volume_set_key, Some(key));
        assert!(p.smoke_done);
        assert_eq!(&recorded.calls.borrow()[before..], &["absent"]);
    }
}

// File-target half of F-C9-21: persist ID before the effect; every repeat observes exactly one ID.
#[test]
fn c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent_file_target() {
    for cut in 0..5 {
        let (dir, legacy, target, _) = setup();
        let mut e = engine(&dir.path().join("installer"), &legacy, &target);
        let mut run = fresh_run();
        while run.step != InstallerStepKind::InitializeSqlite {
            run = e.step(run).unwrap();
        }
        if cut > 0 {
            while run.step != InstallerStepKind::ProductionSmoke {
                run = e.step(run).unwrap();
            }
            let p = run.install_progress.as_mut().unwrap();
            p.smoke_claim = Some(ClaimId(format!("smoke-{}", p.installer_run_label)));
            e.save(&mut run).unwrap();
            if cut > 1 {
                assert!(target
                    .smoke(run.install_progress.as_ref().unwrap())
                    .unwrap());
            }
            if cut > 3 {
                run.install_progress.as_mut().unwrap().smoke_submitted = true;
                e.save(&mut run).unwrap();
            }
        }
        e.write_lock_record(&run).unwrap();
        let recovered = e.execute(true, false).unwrap();
        assert_eq!(recovered.step, InstallerStepKind::ReleaseLock);
        assert!(recovered.stopped.is_none());
        let p = recovered.install_progress.unwrap();
        assert!(p.smoke_submitted && p.smoke_done);
        assert_eq!(p.smoke_claim, target.stored_smoke());
        assert_eq!(
            p.smoke_claim,
            Some(ClaimId(format!(
                "smoke-{}",
                run.install_progress.unwrap().installer_run_label
            )))
        );
    }
}

#[test]
fn c9_installer_container_install_steps_12_to_16_file_target() {
    let (dir, legacy, target, _) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let run = e.execute(false, false).unwrap();
    assert_eq!(run.step, InstallerStepKind::ReleaseLock);
    let p: InstallProgressRecord =
        read_json(&target.root.path().join("installation.json")).unwrap();
    assert!(p.container_started && p.repo_seeded && p.healthy && p.smoke_done);
    assert!(target.root.path().join("intake-open").is_file());
}

#[test]
fn c9_resume_partial_deletion_rechecks_authority_before_deleting_more() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::RemoveLegacy {
        run = e.step(run).unwrap();
    }
    fs::remove_dir_all(root.join("runtime")).unwrap(); // removal was interrupted
    let file = root.join("state/authority.json");
    let mut authority: serde_json::Value = read_json(&file).unwrap();
    authority["pending_effects"] = 1.into();
    atomic_json(&file, &authority).unwrap();
    let before = digest(&root);
    e.write_lock_record(&run).unwrap();
    let recovered = e.execute(true, false).unwrap();
    assert_eq!(recovered.stopped, Some(InstallerStopReason::PendingEffects));
    assert_eq!(digest(&root), before);
    assert!(root.join("workspace").exists());
}

#[test]
fn c9_resume_after_absence_verification_refuses_reappearing_legacy() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    fs::create_dir(root.join("state")).unwrap();
    fs::write(root.join("state/new"), b"new authority").unwrap();
    e.write_lock_record(&run).unwrap();
    let recovered = e.execute(true, false).unwrap();
    assert_eq!(
        recovered.stopped,
        Some(InstallerStopReason::AbsenceNotVerified)
    );
    assert_eq!(fs::read(root.join("state/new")).unwrap(), b"new authority");
    assert!(target.calls.borrow().is_empty());
}

#[test]
fn c9_authority_read_failure_is_a_durable_stop() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::AuthorityScan {
        run = e.step(run).unwrap();
    }
    fs::write(root.join("state/authority.json"), b"bad json").unwrap();
    let before = digest(&root);
    let stopped = e.drive(run).unwrap();
    assert!(stopped.stopped.is_some());
    assert_eq!(stopped.step, InstallerStepKind::StopIfAnyFailed);
    assert_eq!(digest(&root), before);
    assert_eq!(
        read_json::<InstallerRunRecord>(&e.state.join("journal.json")).unwrap(),
        stopped
    );
}

#[test]
fn c9_aborted_is_backward_compatible_and_persisted() {
    let mut value = serde_json::to_value(fresh_run()).unwrap();
    assert!(value.get("aborted").is_none());
    let old: InstallerRunRecord = serde_json::from_value(value.clone()).unwrap();
    assert!(!old.aborted);
    value["aborted"] = true.into();
    assert!(
        serde_json::from_value::<InstallerRunRecord>(value)
            .unwrap()
            .aborted
    );
}

struct Recorded<'a> {
    legacy: &'a FixtureLegacy,
    state: PathBuf,
    calls: RefCell<Vec<&'static str>>,
}
impl LegacyAdapterPort for Recorded<'_> {
    fn establish_fence(&self) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push("fence");
        self.legacy.establish_fence()
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.calls.borrow_mut().push("probes");
        self.legacy.probe_surfaces()
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push("stop");
        self.legacy.stop_and_disable()
    }
    fn shutdown_acknowledged(&self, t: u64) -> Result<bool, InstallerError> {
        self.calls.borrow_mut().push("ack");
        self.legacy.shutdown_acknowledged(t)
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        self.calls.borrow_mut().push("scan");
        self.legacy.authority_scan()
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.calls.borrow_mut().push("restart");
        self.legacy.writers_can_restart()
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push("remove");
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        assert!(run.deletion_started);
        assert_eq!(run.step, InstallerStepKind::RemoveLegacy);
        assert_eq!(
            thala_domain::replacement_fence::fence_apply(
                &run.fence,
                &thala_domain::replacement_fence::FenceEvent::RequestDestructiveDelete
            )
            .1,
            thala_domain::replacement_fence::FenceOutcome::DeleteAllowed
        );
        self.legacy.remove_all()
    }
    fn verify_absent(&self) -> Result<bool, InstallerError> {
        self.calls.borrow_mut().push("absent");
        self.legacy.verify_absent()
    }
    fn lift_fence_and_reenable(&self) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push("lift");
        self.legacy.lift_fence_and_reenable()
    }
    fn restart_period_secs(&self) -> u64 {
        self.legacy.restart_period_secs()
    }
}

#[test]
fn c9_absence_check_includes_legacy_processes_after_directories_are_removed() {
    let (dir, legacy, target, root) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    let mut writer = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    atomic_json(&root.join("writer.json"), &writer.id()).unwrap();
    let absent = legacy.verify_absent().unwrap();
    writer.kill().unwrap();
    writer.wait().unwrap();
    assert!(
        !absent,
        "a live legacy process prevents absence verification even without state directories"
    );
}

#[test]
fn c9_finished_lock_scope_releases_inherited_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let inherited = RefCell::new(None);
    with_state_lock(dir.path(), |lock| {
        // dup reproduces the shared open-file description inherited across fork.
        *inherited.borrow_mut() = Some(lock.try_clone().unwrap());
        Ok(())
    })
    .unwrap();
    assert!(
        lock_state(dir.path()).is_ok(),
        "completed scope must explicitly unlock while a child still has a descriptor"
    );
}
