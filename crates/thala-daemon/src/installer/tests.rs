use super::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

thread_local! { static CLOCK: Cell<Duration> = const { Cell::new(Duration::ZERO) }; }
fn fast_now() -> Duration {
    CLOCK.get()
}
fn fast_sleep(duration: Duration) {
    CLOCK.set(CLOCK.get() + duration);
}

struct Target {
    key: VolumeSetKey,
    calls: RefCell<Vec<String>>,
    fail: Cell<bool>,
    root: tempfile::TempDir,
    smoke_journal: RefCell<Option<PathBuf>>,
    journal: RefCell<Option<PathBuf>>,
    smoke_pending: Cell<u32>,
}
impl Target {
    fn new() -> Self {
        Self {
            key: VolumeSetKey("fixture-volume".into()),
            calls: RefCell::default(),
            fail: Cell::new(false),
            root: tempfile::tempdir().unwrap(),
            smoke_journal: RefCell::new(None),
            journal: RefCell::new(None),
            smoke_pending: Cell::new(0),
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
        let Some(id) = self.stored_smoke() else {
            return Ok(true);
        };
        let path = self.journal.borrow();
        let run: InstallerRunRecord = read_json(path.as_ref().expect("engine journal"))?;
        Ok(run
            .install_progress
            .is_some_and(|p| p.smoke_submitted && p.smoke_claim == Some(id)))
    }
    fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
        self.call("submit_smoke")?;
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
        });
        Ok(())
    }
    fn smoke_done(&self, _p: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.call("smoke_done")?;
        if let Some(path) = self.smoke_journal.borrow().as_ref() {
            let run: InstallerRunRecord = read_json(path)?;
            assert!(
                run.install_progress.unwrap().smoke_submitted,
                "submission must be journaled before waiting for done"
            );
        }
        let pending = self.smoke_pending.get();
        if pending > 0 {
            self.smoke_pending.set(pending - 1);
            return Ok(false);
        }
        self.update(|prior| prior.smoke_done = true);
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
    target.journal.replace(Some(state.join("journal.json")));
    Engine {
        state: state.into(),
        formal: None,
        legacy_root: Some(state.parent().unwrap().join("legacy")),
        legacy_identity: Some(
            super::rooted::Root::open(&state.parent().unwrap().join("legacy"))
                .unwrap()
                .identity(&state.parent().unwrap().join("legacy"))
                .unwrap(),
        ),
        legacy,
        target,
        sleep: fast_sleep,
        now: fast_now,
        kill_seq: None,
        kill_point: None,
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
        fault: None,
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
            "submit_smoke",
            "smoke_done",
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
    run.target = Some(
        super::rooted::Root::open(&root)
            .unwrap()
            .identity(&root)
            .unwrap(),
    );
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
    legacy.disable_entrypoints().unwrap();
    let before = digest(&root);
    for surface in ["intake", "control", "scheduler", "writer"] {
        assert!(!fixture_mutate(&root, surface, false).unwrap());
    }
    assert_eq!(digest(&root), before);
}
#[test]
fn c9_r2_writer_restart_after_fence_blocked_and_delete_refused() {
    let (dir, legacy, target, root) = setup();
    legacy.disable_entrypoints().unwrap();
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
        run.target = Some(e.current_target().unwrap());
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
    legacy.disable_entrypoints().unwrap();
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
        let state = dir.path().join("installer");
        let faulty = Recorded {
            legacy: &legacy,
            state: state.clone(),
            calls: RefCell::default(),
            fault: Some(cut),
        };
        let before = digest(&root);
        let run = engine(&state, &faulty, &target)
            .execute(false, false)
            .unwrap();
        assert!(run.stopped.is_some(), "step {cut}");
        assert!(!run.deletion_started);
        assert_eq!(step_number(run.step), if cut == 9 { 9 } else { 8 });
        assert_eq!(digest(&root), before);
        assert!(target.calls.borrow().is_empty());
        let calls = faulty.calls.borrow();
        assert_eq!(
            calls.last(),
            Some(&match cut {
                2 => "fence",
                3 => "probes",
                4 => "stop",
                5 => "ack",
                6 | 7 => "scan",
                9 => "restart",
                _ => unreachable!(),
            })
        );
        assert!(!calls
            .iter()
            .any(|c| ["remove", "absent", "lift"].contains(c)));
        assert_eq!(
            read_json::<InstallerRunRecord>(&state.join("journal.json")).unwrap(),
            run
        );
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
            fault: None,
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
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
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
                target
                    .submit_smoke(run.install_progress.as_ref().unwrap())
                    .unwrap();
                assert!(target
                    .smoke_done(run.install_progress.as_ref().unwrap())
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
    fault: Option<u8>,
}
impl Recorded<'_> {
    fn call(&self, name: &'static str) -> Result<(), InstallerError> {
        self.calls.borrow_mut().push(name);
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        if self.fault == Some(step_number(run.step)) {
            return Err(InstallerError::Adapter("injected port failure".into()));
        }
        Ok(())
    }
}
impl LegacyAdapterPort for Recorded<'_> {
    fn disable_entrypoints(&self) -> Result<(), InstallerError> {
        self.call("fence")?;
        self.legacy.disable_entrypoints()
    }
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.call("probes")?;
        self.legacy.probe_surfaces()
    }
    fn stop_and_disable(&self) -> Result<(), InstallerError> {
        self.call("stop")?;
        self.legacy.stop_and_disable()
    }
    fn shutdown_acknowledged(&self, t: u64) -> Result<bool, InstallerError> {
        self.call("ack")?;
        self.legacy.shutdown_acknowledged(t)
    }
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError> {
        self.call("scan")?;
        let mut scan = self.legacy.authority_scan()?;
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        // Step 7 is pure: inject its rejected observation via the real step-6 port.
        if self.fault == Some(7) && run.step == InstallerStepKind::AuthorityScan {
            scan.active_attempts = 1;
        }
        Ok(scan)
    }
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError> {
        self.call("restart")?;
        self.legacy.writers_can_restart()
    }
    fn remove_all(&self) -> Result<(), InstallerError> {
        self.call("remove")?;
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
        self.call("absent")?;
        self.legacy.verify_absent()
    }
    fn reenable_entrypoints(&self) -> Result<(), InstallerError> {
        self.call("lift")?;
        self.legacy.reenable_entrypoints()
    }
    fn restart_period_secs(&self) -> u64 {
        self.legacy.restart_period_secs()
    }
}

#[test]
fn c9_disable_and_reenable_entrypoints_called_once_per_step() {
    let (dir, legacy, target, root) = setup();
    let state = dir.path().join("installer");
    fs::write(root.join("bypass-control"), b"1").unwrap();
    let recorded = Recorded {
        legacy: &legacy,
        state: state.clone(),
        calls: RefCell::default(),
        fault: None,
    };
    let mut e = engine(&state, &recorded, &target);
    let run = e.execute(false, false).unwrap();
    assert_eq!(
        run.stopped,
        Some(InstallerStopReason::FenceIneffective {
            surface: "control".into()
        })
    );
    assert_eq!(&*recorded.calls.borrow(), &["scan", "fence", "probes"]);
    let mut run = e.abort().unwrap();
    assert!(run.aborted);
    assert_eq!(
        recorded
            .calls
            .borrow()
            .iter()
            .filter(|c| **c == "lift")
            .count(),
        1
    );
    run.aborted = false;
    run.deletion_started = true;
    run.stopped = Some(InstallerStopReason::InstallFailed);
    e.save(&mut run).unwrap();
    assert!(e.abort().unwrap_err().to_string().contains("刪除已開始"));
    assert_eq!(
        recorded
            .calls
            .borrow()
            .iter()
            .filter(|c| **c == "lift")
            .count(),
        1
    );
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

// F-C9-11: every mutation surface must preserve an external sentinel, including fenced intake.
#[test]
fn c9_adapter_refuses_path_outside_declared_root_surface_symlinks() {
    for surface in ["intake", "control", "writer"] {
        let (dir, legacy, _target, root) = setup();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"outside bytes").unwrap();
        if surface == "writer" {
            std::os::unix::fs::symlink(outside.join("sentinel"), root.join("workspace/writer"))
                .unwrap();
            assert!(matches!(
                fixture_mutate(&root, surface, false),
                Err(InstallerError::OutsideRoot)
            ));
        } else {
            fs::remove_dir(root.join(format!("runtime/{surface}"))).unwrap();
            std::os::unix::fs::symlink(&outside, root.join(format!("runtime/{surface}"))).unwrap();
            legacy.disable_entrypoints().unwrap();
            let process_root = root.clone();
            let (result_tx, result_rx) = std::sync::mpsc::channel();
            let process = std::thread::spawn(move || {
                result_tx
                    .send(super::fixture::process_loop(
                        &process_root,
                        true,
                        Path::new("/bin/true"),
                    ))
                    .unwrap();
            });
            // Wait for the refused traversal. A fixed stop delay could win before
            // the supervisor reached the symlink, returning an unrelated Ok(()).
            let result = result_rx.recv_timeout(Duration::from_secs(30));
            fs::write(root.join("stop"), b"true").unwrap();
            process.join().unwrap();
            assert!(
                matches!(result, Ok(Err(InstallerError::OutsideRoot))),
                "{surface}: {result:?}"
            );
        }
        assert_eq!(
            fs::read(outside.join("sentinel")).unwrap(),
            b"outside bytes"
        );
    }
}

// Completed and aborted journals do not bind the legacy root (WP12 low, WP4b).
#[test]
fn c9_completed_journal_skips_root_verification_and_does_not_fence() {
    let (dir, _legacy, target, root) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let identity = super::rooted::Root::open(&root)
        .unwrap()
        .identity(&root)
        .unwrap();
    let mut run = fresh_run();
    run.step = InstallerStepKind::ReleaseLock;
    run.target = Some(identity);
    atomic_json(&state.join("journal.json"), &run).unwrap();
    let before = fs::read(state.join("journal.json")).unwrap();
    fs::rename(&root, dir.path().join("original")).unwrap();
    fixture_init(&root).unwrap();
    let current = FixtureLegacy::open(&root).unwrap();
    let mut engine = engine(&state, &current, &target);
    let result = engine.execute(true, false).unwrap();
    assert_eq!(result.step, InstallerStepKind::ReleaseLock);
    assert!(result.stopped.is_none());
    assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
    assert!(!root.join("fence").exists());
    let other = dir.path().join("other");
    fixture_init(&other).unwrap();
    let other_before = digest(&other);
    let dispatched = super::host::dispatch(
        Command::Resume {
            recover: true,
            legacy_root: Some(other.clone()),
            config: None,
        },
        &state,
        &BTreeMap::new(),
        dir.path(),
    );
    assert!(
        !matches!(dispatched, Err(InstallerError::Journal(_))),
        "completed journal must not refuse on root identity: {dispatched:?}"
    );
    assert_eq!(digest(&other), other_before);
    assert!(!other.join("fence").exists());
    assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
}

#[test]
fn c9_aborted_journal_abort_skips_root_verification() {
    let (dir, _legacy, target, root) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let identity = super::rooted::Root::open(&root)
        .unwrap()
        .identity(&root)
        .unwrap();
    let mut run = fresh_run();
    run.aborted = true;
    run.stopped = Some(InstallerStopReason::SmokeFailed);
    run.target = Some(identity);
    atomic_json(&state.join("journal.json"), &run).unwrap();
    let before = fs::read(state.join("journal.json")).unwrap();
    fs::rename(&root, dir.path().join("original")).unwrap();
    fixture_init(&root).unwrap();
    let current = FixtureLegacy::open(&root).unwrap();
    let engine = engine(&state, &current, &target);
    let result = engine.abort().unwrap();
    assert!(result.aborted);
    assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
    assert!(!root.join("fence").exists());
}

// F-C9-7/15/17: the same journal must never fence or abort a different legacy root.
#[test]
fn c9_resume_and_abort_refuse_a_different_legacy_root() {
    for abort in [false, true] {
        let (dir, legacy, target, root) = setup();
        fs::write(root.join("no-ack"), b"true").unwrap();
        let state = dir.path().join("installer");
        let stopped = engine(&state, &legacy, &target)
            .execute(false, false)
            .unwrap();
        let other = dir.path().join("other");
        fixture_init(&other).unwrap();
        let before = digest(&other);
        let env = BTreeMap::new();
        let command = if abort {
            Command::Abort {
                legacy_root: Some(other.clone()),
                config: None,
            }
        } else {
            Command::Resume {
                recover: true,
                legacy_root: Some(other.clone()),
                config: None,
            }
        };
        assert!(matches!(
            super::host::dispatch(command, &state, &env, dir.path()),
            Err(InstallerError::Journal(_))
        ));
        assert_eq!(digest(&other), before);
        assert!(!other.join("fence").exists());
        assert_eq!(
            read_json::<InstallerRunRecord>(&state.join("journal.json")).unwrap(),
            stopped
        );
        assert!(root.join("fence").exists());
    }
}

#[test]
fn c9_smoke_submission_is_durable_before_wait_and_polling_is_bounded() {
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let mut e = engine(&state, &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    target
        .smoke_journal
        .replace(Some(state.join("journal.json")));
    target.smoke_pending.set(2);
    let done = e.step(run).unwrap();
    assert!(done.stopped.is_none());
    assert_eq!(
        target
            .calls
            .borrow()
            .iter()
            .filter(|c| *c == "submit_smoke")
            .count(),
        1
    );
    assert_eq!(
        target
            .calls
            .borrow()
            .iter()
            .filter(|c| *c == "smoke_done")
            .count(),
        3
    );
    assert!(done.install_progress.unwrap().smoke_done);
}

#[test]
fn c9_resume_and_abort_refuse_replaced_inode_and_unbound_old_journal() {
    for unbound in [false, true] {
        let (dir, legacy, target, root) = setup();
        fs::write(root.join("no-ack"), b"true").unwrap();
        let state = dir.path().join("installer");
        let stopped = engine(&state, &legacy, &target)
            .execute(false, false)
            .unwrap();
        if unbound {
            let mut old = serde_json::to_value(&stopped).unwrap();
            old.as_object_mut().unwrap().remove("target");
            atomic_json(&state.join("journal.json"), &old).unwrap();
        } else {
            fs::rename(&root, dir.path().join("original")).unwrap();
            fixture_init(&root).unwrap();
        }
        let current = FixtureLegacy::open(&root).unwrap();
        let mut e = engine(&state, &current, &target);
        let before = fs::read(state.join("journal.json")).unwrap();
        assert!(matches!(
            e.execute(true, false),
            Err(InstallerError::Journal(_))
        ));
        assert!(matches!(e.abort(), Err(InstallerError::Journal(_))));
        assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
    }
}

#[test]
fn c9_smoke_timeout_preserves_submission_and_never_enables_intake() {
    let (dir, legacy, target, _) = setup();
    let mut e = engine(&dir.path().join("installer"), &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    target.smoke_pending.set(u32::MAX);
    let stopped = e.drive(run).unwrap();
    assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
    let p = stopped.install_progress.unwrap();
    assert!(p.smoke_submitted && !p.smoke_done);
    assert!(!target.calls.borrow().iter().any(|c| c == "enable"));
    assert_eq!(
        target
            .calls
            .borrow()
            .iter()
            .filter(|c| *c == "smoke_done")
            .count(),
        1801
    );
}

#[test]
fn c9_ctl_target_refuses_before_any_legacy_side_effect_when_contract_is_missing() {
    let (dir, _legacy, _target, root) = setup();
    let state = dir.path().join("installer");
    let before = digest(&root);
    let result = super::host::dispatch(
        Command::Run {
            legacy: "fixture".into(),
            legacy_root: Some(root.clone()),
            config: None,
            dry_run: false,
        },
        &state,
        &BTreeMap::new(),
        dir.path(),
    );
    assert!(result.is_err());
    assert_eq!(digest(&root), before);
    assert!(!root.join("fence").exists());
    assert!(!root.join("stop").exists());
    assert!(!state.join("journal.json").exists());
}

#[test]
fn c9_doctor_clean_checks_fixture_claim_authority() {
    for submitted in [false, true] {
        let (dir, legacy, target, _) = setup();
        let mut e = engine(&dir.path().join("installer"), &legacy, &target);
        let mut run = fresh_run();
        while run.step != InstallerStepKind::Doctor {
            run = e.step(run).unwrap();
        }
        let id = ClaimId("smoke-persisted".into());
        atomic_json(&target.root.path().join("smoke.json"), &id).unwrap();
        if submitted {
            let p = run.install_progress.as_mut().unwrap();
            p.smoke_claim = Some(id);
            p.smoke_submitted = true;
            e.save(&mut run).unwrap();
        }
        let checked = e.step(run).unwrap();
        if submitted {
            assert!(checked.stopped.is_none());
        } else {
            assert_eq!(checked.stopped, Some(InstallerStopReason::DoctorFailed));
        }
    }
}

// F-C9-7/15: a terminal retry must work after the entire root has gone away.
#[test]
fn c9_terminal_dispatch_does_not_require_existing_legacy_root() {
    for aborted in [false, true] {
        let (dir, _legacy, _target, root) = setup();
        let state = dir.path().join("installer");
        fs::create_dir_all(&state).unwrap();
        let mut run = fresh_run();
        run.aborted = aborted;
        run.step = InstallerStepKind::ReleaseLock;
        atomic_json(&state.join("journal.json"), &run).unwrap();
        let before = fs::read(state.join("journal.json")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let command = if aborted {
            Command::Abort {
                legacy_root: Some(root.clone()),
                config: None,
            }
        } else {
            Command::Resume {
                recover: true,
                legacy_root: Some(root.clone()),
                config: None,
            }
        };
        let result = super::host::dispatch(command, &state, &BTreeMap::new(), dir.path());
        assert!(matches!(result, Ok(0)), "terminal retry: {result:?}");
        assert!(!root.exists());
        assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
    }
}

// F-C9-11: links inside an otherwise valid surface must not mutate outside bytes.
#[test]
fn c9_adapter_refuses_internal_symlink_and_hardlink() {
    for hardlink in [false, true] {
        for surface in ["writer", "intake", "control"] {
            let (dir, _legacy, _target, root) = setup();
            let sentinel = dir.path().join("sentinel");
            fs::write(&sentinel, b"outside bytes").unwrap();
            let target = if surface == "writer" {
                root.join("workspace/writer")
            } else {
                root.join("state/authority.json")
            };
            if target.exists() {
                fs::remove_file(&target).unwrap();
            }
            if hardlink {
                fs::hard_link(&sentinel, &target).unwrap();
            } else {
                std::os::unix::fs::symlink(&sentinel, &target).unwrap();
            }
            assert!(matches!(
                fixture_mutate(&root, surface, false),
                Err(InstallerError::OutsideRoot)
            ));
            assert_eq!(fs::read(&sentinel).unwrap(), b"outside bytes");
        }
    }
}

#[test]
fn deployment_identity_defaults_preserve_old_journal() {
    let json = r#"{"installer_run_label":"old","container_started":false,"volume_set_key":null,"repo_seeded":false,"healthy":false,"smoke_claim":null,"smoke_submitted":false,"smoke_done":false}"#;
    let progress: InstallProgressRecord = serde_json::from_str(json).unwrap();
    assert_eq!(progress.deployment_sha256, None);
    assert_eq!(progress.smoke_submit_sha256, None);
    let serialized = serde_json::to_value(progress).unwrap();
    assert!(serialized.get("deployment_sha256").is_none());
    assert!(serialized.get("smoke_submit_sha256").is_none());
}

struct DigestTarget<'a> {
    db: RefCell<Option<String>>,
    inner: &'a Target,
    deployment: RefCell<String>,
    smoke: RefCell<String>,
    state: PathBuf,
}
impl InstallTargetPort for DigestTarget<'_> {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(self.db.borrow().clone())
    }
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some(self.deployment.borrow().clone()))
    }
    fn prepare_smoke(&self, _: &InstallProgressRecord) -> Result<Option<String>, InstallerError> {
        Ok(Some(self.smoke.borrow().clone()))
    }
    fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        assert_eq!(
            run.install_progress.unwrap().deployment_sha256,
            p.deployment_sha256
        );
        self.inner.install(p)
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        self.inner.seed_repo()
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        self.inner.initialize_clean_state()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.inner.doctor_clean()
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.inner.health()
    }
    fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        assert_eq!(
            run.install_progress.unwrap().smoke_submit_sha256,
            p.smoke_submit_sha256
        );
        self.inner.submit_smoke(p)
    }
    fn smoke_done(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.inner.smoke_done(p)
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.inner.enable_intake()
    }
}

#[test]
fn digest_target_journals_before_effects_and_rejects_changed_content() {
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let direct = DigestTarget {
        db: RefCell::new(None),
        inner: &target,
        deployment: RefCell::new("deployment".into()),
        smoke: RefCell::new("smoke".into()),
        state: state.clone(),
    };
    let mut e = engine(&state, &legacy, &target);
    e.target = &direct;
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    run = e.step(run).unwrap();
    assert_eq!(
        run.install_progress
            .as_ref()
            .unwrap()
            .deployment_sha256
            .as_deref(),
        Some("deployment")
    );
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    let mut mismatched = run.clone();
    mismatched
        .install_progress
        .as_mut()
        .unwrap()
        .smoke_submit_sha256 = Some("different".into());
    let stopped = e.step(mismatched).unwrap();
    assert!(stopped.stopped.is_some());
    assert!(!target
        .calls
        .borrow()
        .iter()
        .any(|c| c == "submit_smoke" || c == "enable"));
    let done = e.step(run).unwrap();
    assert_eq!(
        done.install_progress
            .unwrap()
            .smoke_submit_sha256
            .as_deref(),
        Some("smoke")
    );
}

#[test]
fn digest_target_resume_rejects_changed_deployment_without_effects() {
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let direct = DigestTarget {
        db: RefCell::new(None),
        inner: &target,
        deployment: RefCell::new("deployment".into()),
        smoke: RefCell::new("smoke".into()),
        state: state.clone(),
    };
    let mut e = engine(&state, &legacy, &target);
    e.target = &direct;
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    let mut progress = InstallProgressRecord {
        installer_run_label: "run".into(),
        container_started: false,
        volume_set_key: None,
        repo_seeded: false,
        healthy: false,
        smoke_claim: None,
        smoke_submitted: false,
        smoke_done: false,
        deployment_sha256: Some("previous".into()),
        db_identity: None,
        smoke_submit_sha256: None,
    };
    progress.deployment_sha256 = Some("previous".into());
    run.install_progress = Some(progress);
    let result = e.step(run).unwrap();
    assert!(result.stopped.is_some());
    assert!(target.calls.borrow().is_empty());
}

#[test]
fn direct_dispatch_rejects_invalid_environment_before_install_but_dry_run_works() {
    let (dir, _, _, root) = setup();
    let state = dir.path().join("installer");
    let mut env = BTreeMap::new();
    env.insert("THALA_DEPLOYMENT".into(), "direct".into());
    env.insert(
        "THALA_HOST_ENV".into(),
        dir.path().join("missing").to_string_lossy().into(),
    );
    let command = |dry_run| Command::Run {
        legacy: "fixture".into(),
        legacy_root: Some(root.clone()),
        config: None,
        dry_run,
    };
    assert!(super::host::dispatch(command(false), &state, &env, dir.path()).is_err());
    assert!(!state.join("journal.json").exists());
    assert!(super::host::dispatch(command(true), &state, &env, dir.path()).is_ok());
}

#[test]
fn dry_run_accepts_existing_direct_journal() {
    let (dir, legacy, target, root) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let mut e = engine(&state, &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    run.install_progress = Some(InstallProgressRecord {
        installer_run_label: "run".into(),
        container_started: false,
        volume_set_key: None,
        repo_seeded: false,
        healthy: false,
        smoke_claim: None,
        smoke_submitted: false,
        smoke_done: false,
        deployment_sha256: Some("digest".into()),
        db_identity: None,
        smoke_submit_sha256: None,
    });
    atomic_json(&state.join("journal.json"), &run).unwrap();
    let env = BTreeMap::from([("THALA_DEPLOYMENT".into(), "direct".into())]);
    assert!(super::host::dispatch(
        Command::Run {
            legacy: "fixture".into(),
            legacy_root: Some(root),
            config: None,
            dry_run: true
        },
        &state,
        &env,
        dir.path()
    )
    .is_ok());
}

struct RecoveryTarget<'a> {
    inner: &'a Target,
    state: PathBuf,
}
impl InstallTargetPort for RecoveryTarget<'_> {
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some("deployment".into()))
    }
    fn prepare_smoke(&self, p: &InstallProgressRecord) -> Result<Option<String>, InstallerError> {
        let prepared = super::smoke_submit::prepare_smoke_submit(
            &self.state,
            "repo",
            p.smoke_claim.as_ref().unwrap().as_ref(),
            true,
        )?;
        if let Some(expected) = &p.smoke_submit_sha256 {
            super::smoke_submit::verify_smoke_submit(&self.state, expected)?;
        }
        Ok(Some(prepared.sha256))
    }
    fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        self.inner.install(p)
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        self.inner.seed_repo()
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        self.inner.initialize_clean_state()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.inner.doctor_clean()
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.inner.health()
    }
    fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
        use std::io::Write;
        let journal: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        assert_eq!(
            journal.install_progress.unwrap().smoke_submit_sha256,
            p.smoke_submit_sha256
        );
        let bytes = fs::read(self.state.join("smoke-submit.json")).unwrap();
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state.join("submissions"))
            .unwrap();
        writeln!(
            log,
            "{}",
            String::from_utf8(bytes).unwrap().replace('\n', "")
        )
        .unwrap();
        self.inner.submit_smoke(p)
    }
    fn smoke_done(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.inner.smoke_done(p)
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.inner.enable_intake()
    }
}

#[test]
fn direct_smoke_recovers_after_submit_before_journal() {
    use std::os::unix::fs::MetadataExt;
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let direct = RecoveryTarget {
        inner: &target,
        state: state.clone(),
    };
    let mut e = engine(&state, &legacy, &target);
    e.target = &direct;
    let mut run = fresh_run();
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    e.save(&mut run).unwrap();
    e.kill_point = Some("15_after_submit_before_journal".into());
    let interruption = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.step(run)));
    assert!(interruption.is_err(), "故障點未觸發");
    e.kill_point = None;
    let run: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let progress = run.install_progress.as_ref().unwrap();
    assert_eq!(progress.deployment_sha256.as_deref(), Some("deployment"));
    let hash = progress.smoke_submit_sha256.clone().unwrap();
    assert!(!progress.smoke_submitted);
    let path = state.join("smoke-submit.json");
    let before = fs::read(&path).unwrap();
    let inode = fs::metadata(&path).unwrap().ino();
    let done = e.step(run).unwrap();
    assert_eq!(
        done.install_progress.unwrap().smoke_submit_sha256,
        Some(hash)
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    let log = fs::read_to_string(state.join("submissions")).unwrap();
    let entries: Vec<_> = log.lines().collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], entries[1]);
}

#[test]
fn resume_rejects_direct_journal_with_container_target() {
    let (dir, legacy, target, root) = setup();
    let state = dir.path().join("installer");
    let mut e = engine(&state, &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    run.install_progress = Some(InstallProgressRecord {
        installer_run_label: "run".into(),
        container_started: true,
        volume_set_key: None,
        repo_seeded: false,
        healthy: false,
        smoke_claim: None,
        smoke_submitted: false,
        smoke_done: false,
        deployment_sha256: Some("direct-digest".into()),
        db_identity: None,
        smoke_submit_sha256: None,
    });
    atomic_json(&state.join("journal.json"), &run).unwrap();
    let before = fs::read(state.join("journal.json")).unwrap();
    let error = super::host::dispatch(
        Command::Run {
            legacy: "fixture".into(),
            legacy_root: Some(root),
            config: None,
            dry_run: false,
        },
        &state,
        &BTreeMap::new(),
        dir.path(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("部署身分與 journal 不符"));
    assert_eq!(fs::read(state.join("journal.json")).unwrap(), before);
}

#[test]
fn db_identity_is_recorded_after_recovered_install_and_detects_change() {
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    let direct = DigestTarget {
        db: RefCell::new(Some("db-one".into())),
        inner: &target,
        deployment: RefCell::new("deployment".into()),
        smoke: RefCell::new("smoke".into()),
        state: state.clone(),
    };
    let mut e = engine(&state, &legacy, &target);
    e.target = &direct;
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    let p = InstallProgressRecord {
        installer_run_label: run.id.0.clone(),
        container_started: false,
        volume_set_key: None,
        repo_seeded: false,
        healthy: false,
        smoke_claim: None,
        smoke_submitted: false,
        smoke_done: false,
        deployment_sha256: Some("deployment".into()),
        db_identity: None,
        smoke_submit_sha256: None,
    };
    run.install_progress = Some(p.clone());
    e.save(&mut run).unwrap();
    direct.install(&p).unwrap();
    run.recovered_from = Some(run.id.clone());
    let mut done = e.step(run).unwrap();
    assert_eq!(
        done.install_progress
            .as_ref()
            .unwrap()
            .db_identity
            .as_deref(),
        Some("db-one")
    );
    done.step = InstallerStepKind::InstallThala;
    *direct.db.borrow_mut() = Some("db-two".into());
    let stopped = e.step(done).unwrap();
    assert!(stopped.stopped.is_some());
    assert_eq!(
        stopped.install_progress.unwrap().db_identity.as_deref(),
        Some("db-one")
    );
}

#[test]
fn direct_12a_recovery_persists_identity_once_and_rejects_change() {
    use super::direct_target::DirectTarget;
    use super::direct_target_tests::{fake_ctl, fixture};
    let (dir, legacy, target, _) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let mut env = fixture(&state);
    fake_ctl(&state, &mut env);
    let ctl = state.join("ctl");
    let script = fs::read_to_string(&ctl).unwrap().replace(
        "case \"$*\" in",
        "case \"$*\" in\n  'up --fresh '*) printf '%s' \"$5\" > \"${0%/*}/installer-run\" ;;",
    );
    fs::write(&ctl, script).unwrap();
    fs::write(state.join("status.json"), r#"{"db_identity":"db-one"}"#).unwrap();
    let direct = DirectTarget::from_environment(&state, &env).unwrap();
    let mut output = Vec::new();
    let mut e = engine(&state, &legacy, &target);
    e.target = &direct;
    let mut run = fresh_run();
    while run.step != InstallerStepKind::InstallThala {
        run = e.step(run).unwrap();
    }
    let label = run.id.0.clone();
    e.kill_point = Some("12a_after_start_before_journal".into());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.step(run))).is_err());
    let recovered: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    let p = recovered.install_progress.as_ref().unwrap();
    assert_eq!(p.installer_run_label, label);
    assert!(p.volume_set_key.is_none());
    assert!(p.db_identity.is_none());
    assert_eq!(
        fs::read_to_string(state.join("installer-run")).unwrap(),
        label
    );
    e.write_lock_record(&recovered).unwrap();
    fs::write(
        state.join("inventory.json"),
        r#"{"intake_closed":true,"open_claims":[],"closed_claims":[]}"#,
    )
    .unwrap();
    e.kill_point = Some("13_after_initialize".into());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.execute(true, false))).is_err()
    );
    e.kill_point = None;
    let done: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    assert_eq!(done.recovered_from.as_ref(), Some(&recovered.id));
    let p = done.install_progress.as_ref().unwrap();
    assert_eq!(p.volume_set_key.as_ref().unwrap().0, "key1");
    assert_eq!(p.db_identity.as_deref(), Some("db-one"));
    let persisted: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    assert_eq!(
        persisted.install_progress.unwrap().db_identity.as_deref(),
        Some("db-one")
    );
    let calls = fs::read_to_string(state.join("calls")).unwrap();
    assert!(calls.contains(&format!(
        "up --fresh --intake-closed --installer-run {label}"
    )));
    assert!(calls.contains(&format!(
        "up --resume-fresh --intake-closed --installer-run {label}"
    )));
    let mut again = done;
    again.step = InstallerStepKind::InstallThala;
    let seq = again.journal_seq;
    let mut again = e.step(again).unwrap();
    assert_eq!(
        again.journal_seq - seq,
        4,
        "相同 DB 身分不得額外寫入 journal"
    );
    assert_eq!(
        again
            .install_progress
            .as_ref()
            .unwrap()
            .db_identity
            .as_deref(),
        Some("db-one")
    );
    fs::write(state.join("status.json"), r#"{"db_identity":"db-two"}"#).unwrap();
    again.step = InstallerStepKind::InstallThala;
    e.out = Box::new(&mut output);
    let stopped = e.step(again).unwrap();
    assert!(stopped.stopped.is_some());
    drop(e);
    assert!(String::from_utf8(output)
        .unwrap()
        .contains("DB 身分與 journal 不符"));
    assert_eq!(
        stopped.install_progress.unwrap().db_identity.as_deref(),
        Some("db-one")
    );
}

#[test]
fn c9_direct_smoke_store_ctl_helper() {
    let Ok(root) = std::env::var("THALA_C9_HELPER_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let connection = thala_store::connection::open_path(&root.join("state.db")).unwrap();
    match std::env::var("THALA_C9_HELPER_ACTION").unwrap().as_str() {
        "submit" => {
            let record: thala_domain::projection::SubmitRecord =
                serde_json::from_slice(&fs::read(root.join("smoke-submit.json")).unwrap()).unwrap();
            let workflow: thala_domain::workflow::Workflow = serde_json::from_str(include_str!(
                "../../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
            ))
            .unwrap();
            thala_store::write::submit_smoke_claim(&connection, &record, &workflow).unwrap();
            if root.join("complete-after-submit").exists() {
                let count: i64 = connection
                    .query_row("SELECT count(*) FROM claims", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(count, 1);
                connection
                    .execute(
                        "UPDATE claims SET closure_kind='done', closure_json='{}', closure_seq=1",
                        [],
                    )
                    .unwrap();
            }
        }
        "claims" => {
            let mut statement = connection
                .prepare("SELECT claim_id, closure_kind FROM claims ORDER BY claim_id")
                .unwrap();
            let rows = statement.query_map([], |row| Ok(serde_json::json!({"id": row.get::<_, String>(0)?, "closure": row.get::<_, Option<String>>(1)?}))).unwrap();
            let claims: Vec<_> = rows.map(Result::unwrap).collect();
            fs::write(
                root.join("claims.json"),
                serde_json::to_vec(&claims).unwrap(),
            )
            .unwrap();
        }
        _ => panic!("未知命令"),
    }
}

#[test]
fn c9_direct_smoke_idempotent() {
    let (dir, legacy, target, legacy_root) = setup();
    let state = dir.path().join("installer");
    fs::create_dir_all(&state).unwrap();
    let mut env = super::direct_target_tests::fixture(&state);
    let ctl = state.join("ctl");
    let binary = std::env::current_exe().unwrap();
    let script = format!(
        r##"#!/bin/sh
root="${{0%/*}}"
printf '%s\n' "$*" >> "$root/calls"
case "$*" in
  'exec submit --smoke --file '*) action=submit ;;
  'exec admin claims') action=claims ;;
  *) exit 1 ;;
esac
THALA_C9_HELPER_ROOT="$root" THALA_C9_HELPER_ACTION="$action" '{}' --exact installer::tests::c9_direct_smoke_store_ctl_helper > /dev/null || exit 1
if [ "$action" = claims ]; then cat "$root/claims.json"; fi
"##,
        binary.display()
    );
    fs::write(&ctl, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&ctl, fs::Permissions::from_mode(0o700)).unwrap();
    env.insert("THALA_CTL".into(), ctl.display().to_string());
    let direct = super::direct_target::DirectTarget::from_environment(&state, &env).unwrap();
    let connection = thala_store::connection::open_path(&state.join("state.db")).unwrap();
    thala_store::write::set_dispatch_gate(
        &connection,
        thala_domain::release::DispatchGateReason::IntakeClosed,
        "installer",
        "test",
        true,
    )
    .unwrap();
    let mut e = engine(&state, &legacy, &target);
    let mut run = fresh_run();
    while run.step != InstallerStepKind::ProductionSmoke {
        run = e.step(run).unwrap();
    }
    run.install_progress.as_mut().unwrap().deployment_sha256 =
        Some(direct.deployment_identity().unwrap());
    e.target = &direct;
    e.save(&mut run).unwrap();
    e.kill_point = Some("15_after_submit_before_journal".into());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| e.step(run))).is_err());
    e.kill_point = None;
    let count = || {
        connection
            .query_row("SELECT count(*) FROM claims", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(count(), 1);
    let run: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
    assert!(!run.install_progress.as_ref().unwrap().smoke_submitted);
    let original = fs::read(state.join("smoke-submit.json")).unwrap();
    let calls_before = fs::read_to_string(state.join("calls")).unwrap();
    fs::write(state.join("smoke-submit.json"), b"modified").unwrap();
    assert!(e.step(run.clone()).unwrap().stopped.is_some());
    assert_eq!(count(), 1);
    assert_eq!(
        calls_before,
        fs::read_to_string(state.join("calls")).unwrap()
    );
    fs::write(state.join("smoke-submit.json"), &original).unwrap();
    let deployment = fs::read(state.join("deployment.json")).unwrap();
    fs::write(state.join("deployment.json"), b"modified").unwrap();
    let mut recovery = run.clone();
    e.save(&mut recovery).unwrap();
    env.insert("THALA_DEPLOYMENT".into(), "direct".into());
    let error = super::host::dispatch(
        Command::Resume {
            recover: true,
            legacy_root: Some(legacy_root),
            config: None,
        },
        &state,
        &env,
        dir.path(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("部署身分"));
    assert_eq!(count(), 1);
    assert_eq!(
        calls_before,
        fs::read_to_string(state.join("calls")).unwrap()
    );
    fs::write(state.join("deployment.json"), deployment).unwrap();
    fs::write(state.join("complete-after-submit"), b"done").unwrap();
    let mut retry = run.clone();
    let result = e.step(run).unwrap();
    assert!(result.install_progress.unwrap().smoke_done);
    assert_eq!(count(), 1);
    assert_eq!(original, fs::read(state.join("smoke-submit.json")).unwrap());
    connection.execute("INSERT INTO claims (claim_id, root_claim_id, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) SELECT 'other', 'other', repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq FROM claims LIMIT 1", []).unwrap();
    assert_eq!(count(), 2);
    let progress = retry.install_progress.as_mut().unwrap();
    progress.smoke_submitted = true;
    assert!(direct
        .smoke_done(progress)
        .unwrap_err()
        .to_string()
        .contains("smoke 以外"));
    assert!(e.step(retry).unwrap().stopped.is_some());
    assert!(!fs::read_to_string(state.join("calls"))
        .unwrap()
        .contains("exec intake open"));
    let gates: i64 = connection.query_row("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(gates, 1);
    assert_eq!(
        fs::read_to_string(state.join("calls"))
            .unwrap()
            .lines()
            .filter(|s| s.starts_with("exec submit "))
            .count(),
        2
    );
}
