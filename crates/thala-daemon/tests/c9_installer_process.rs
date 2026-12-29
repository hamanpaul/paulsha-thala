#![cfg(all(unix, feature = "test-support"))]
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use thala_domain::replacement_fence::{InstallerRunRecord, InstallerStepKind, InstallerStopReason};
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn initialize(root: &Path) {
    assert!(Command::new(env!("CARGO_BIN_EXE_thala-fake-legacy"))
        .arg("--root")
        .arg(root)
        .arg("init")
        .env_clear()
        .status()
        .unwrap()
        .success());
}
// 找不到 thala-ctl 時必須在建立 fence 之前拒絕。
// These process fixtures keep exercising the candidate Engine's lock/recovery/observation paths.
fn installer(root: &Path, state: &Path, resume: bool) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        "c9_engine_process_entry",
        "--nocapture",
        "--test-threads=1",
    ])
    .env_clear()
    .env("THALA_C9_ENGINE_CHILD", "1")
    .env("THALA_C9_ROOT", root)
    .env("THALA_INSTALLER_STATE", state)
    .env("THALA_C9_RECOVER", if resume { "1" } else { "0" });
    cmd
}
#[test]
fn c9_engine_process_entry() {
    if std::env::var_os("THALA_C9_ENGINE_CHILD").is_none() {
        return;
    }
    use thala_daemon::installer::{InstallTargetPort, InstallerError};
    use thala_domain::release::VolumeSetKey;
    use thala_domain::replacement_fence::InstallProgressRecord;
    struct PendingTarget;
    impl InstallTargetPort for PendingTarget {
        fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
            Err(InstallerError::Adapter(
                "process fixture stops after the legacy observation window".into(),
            ))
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
    let mut args = vec![std::ffi::OsString::from("thala-installer")];
    if std::env::var("THALA_C9_RECOVER").unwrap() == "1" {
        args.extend(["resume".into(), "--recover".into()]);
    } else {
        args.extend(["run".into(), "--legacy".into(), "fixture".into()]);
    }
    args.extend([
        "--legacy-root".into(),
        std::env::var_os("THALA_C9_ROOT").unwrap(),
    ]);
    fn wait_for_parent(duration: Duration) {
        assert_eq!(duration, Duration::from_millis(100));
        std::io::stderr().write_all(&[100]).unwrap();
        let mut ack = [0; 1];
        std::io::stdin()
            .read_exact(&mut ack)
            .expect("超出預期的重啟觀察窗");
        assert_eq!(ack, [1]);
    }
    let sleep: fn(Duration) = if std::env::var_os("THALA_C9_TEST_CLOCK").is_some() {
        wait_for_parent
    } else {
        std::thread::sleep
    };
    let rc = thala_daemon::installer::run_fixture_cli_with_sleep(
        args,
        std::env::vars().collect(),
        std::env::current_dir().unwrap(),
        &PendingTarget,
        sleep,
    );
    std::process::exit(i32::from(rc));
}

fn journal(state: &Path) -> InstallerRunRecord {
    serde_json::from_slice(&fs::read(state.join("journal.json")).unwrap()).unwrap()
}
fn await_step(state: &Path, step: InstallerStepKind) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if fs::read(state.join("journal.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<InstallerRunRecord>(&b).ok())
            .is_some_and(|r| r.step == step)
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "installer did not reach {step:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn c9_dead_lock_holder_requires_recover_other_process() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    let mut first = Process(
        installer(&root, &state, false)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    await_step(&state, InstallerStepKind::VerifyNoAutoRestart);
    let original = journal(&state);
    let second = installer(&root, &state, false).output().unwrap();
    assert_eq!(second.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&second.stderr).contains("lock"));
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    let rerun = installer(&root, &state, false).output().unwrap();
    assert_eq!(rerun.status.code(), Some(3));
    assert!(matches!(
        journal(&state).stopped,
        Some(InstallerStopReason::LockHolderDead { .. })
    ));
    let path = root.join("state/authority.json");
    let mut authority: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    authority["pending_effects"] = 1.into();
    fs::write(&path, serde_json::to_vec(&authority).unwrap()).unwrap();
    assert_eq!(
        installer(&root, &state, true)
            .output()
            .unwrap()
            .status
            .code(),
        Some(3)
    );
    let resumed = journal(&state);
    assert_eq!(resumed.recovered_from, Some(original.id));
    assert_eq!(resumed.stopped, Some(InstallerStopReason::PendingEffects));
    assert!(root.join("workspace/keep").is_file());
}
fn wall_clock() -> bool {
    matches!(option_env!("THALA_TEST_INSTALLER_WALL_CLOCK"), Some("1"))
}

// 子程序每次提出等待後必須收到父程序的回覆才能繼續。最後一次先停住，
// 讓父程序確認安裝步驟與舊資料，再於下一次實際探測前放入 writer。
fn observation(root: &Path, state: &Path, wall: bool) -> (Process, Option<UnixStream>) {
    let mut cmd = installer(root, state, false);
    let clock = (!wall).then(|| {
        let (clock, child) = UnixStream::pair().unwrap();
        clock
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        cmd.env("THALA_C9_TEST_CLOCK", "1")
            .stdin(Stdio::from(OwnedFd::from(child.try_clone().unwrap())))
            .stderr(Stdio::from(OwnedFd::from(child)));
        clock
    });
    let child = Process(cmd.stdout(Stdio::null()).spawn().unwrap());
    await_step(state, InstallerStepKind::VerifyNoAutoRestart);
    (child, clock)
}

fn wait_for_probe(clock: &mut UnixStream, seconds: u64, root: &Path, state: &Path) {
    for tick in 1..=seconds * 10 {
        let mut request = [0; 1];
        clock
            .read_exact(&mut request)
            .unwrap_or_else(|err| panic!("未收到第 {tick} 次等待要求，{err}"));
        assert_eq!(request, [100], "第 {tick} 次等待必須為 100 毫秒");
        if tick < seconds * 10 {
            clock.write_all(&[1]).unwrap();
        }
    }
    assert_eq!(journal(state).step, InstallerStepKind::VerifyNoAutoRestart);
    assert!(root.join("state/authority.json").is_file());
}

fn release_probe(clock: &mut UnixStream) {
    clock.write_all(&[1]).unwrap();
    // 拒絕多出的等待，不能在預期時刻後才看到 writer 或通過觀察窗。
    clock.shutdown(std::net::Shutdown::Write).unwrap();
}

#[test]
fn c9_restart_check_window_uses_adapter_period_other_process() {
    writer_at_probe(25, wall_clock());
}

#[test]
fn c9_restart_check_window_checks_last_probe() {
    writer_at_probe(30, false);
}

fn writer_at_probe(seconds: u64, wall: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    let (mut first, mut clock) = observation(&root, &state, wall);
    if let Some(clock) = &mut clock {
        wait_for_probe(clock, seconds, &root, &state);
    } else {
        std::thread::sleep(Duration::from_secs(seconds));
    }
    let writer = Process(Command::new("sleep").arg("60").spawn().unwrap());
    fs::write(
        root.join("writer.json"),
        serde_json::to_vec(&writer.0.id()).unwrap(),
    )
    .unwrap();
    if let Some(clock) = &mut clock {
        release_probe(clock);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = first.0.try_wait().unwrap() {
            assert_eq!(status.code(), Some(3));
            break;
        }
        assert!(Instant::now() < deadline, "late writer was not observed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(
        journal(&state).stopped,
        Some(InstallerStopReason::WriterCanRestart { .. })
    ));
    assert!(root.join("state/authority.json").is_file());
}
#[test]
fn c9_restart_check_window_observes_full_thirty_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    if wall_clock() {
        let start = Instant::now();
        let output = installer(&root, &state, false).output().unwrap();
        assert!(start.elapsed() >= Duration::from_secs(30));
        assert_eq!(output.status.code(), Some(3));
    } else {
        let (mut child, clock) = observation(&root, &state, false);
        let mut clock = clock.unwrap();
        wait_for_probe(&mut clock, 30, &root, &state);
        release_probe(&mut clock);
        assert_eq!(child.0.wait().unwrap().code(), Some(3));
    }
    let run = journal(&state);
    assert_eq!(run.step, InstallerStepKind::InstallThala);
    assert_eq!(run.stopped, Some(InstallerStopReason::InstallFailed));
}
#[test]
fn c9_fixture_supervisor_and_writer_acknowledge_stop_without_state_loss() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    fs::write(root.join("fence"), b"true").unwrap();
    let mut supervisor = Process(
        Command::new(env!("CARGO_BIN_EXE_thala-fake-legacy"))
            .arg("--root")
            .arg(&root)
            .arg("serve")
            .env_clear()
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !root.join("writer.json").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let before = fs::read(root.join("state/authority.json")).unwrap();
    // Every real file intake attempt is fenced before the supervisor processes it.
    for surface in ["intake", "control"] {
        fs::write(root.join(format!("runtime/{surface}/request")), b"request").unwrap();
    }
    fs::write(root.join("no-ack"), b"true").unwrap();
    let output = installer(&root, &state, false).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        journal(&state).stopped,
        Some(InstallerStopReason::ShutdownNotAcknowledged)
    );
    assert!(supervisor.0.wait().unwrap().success());
    assert_eq!(fs::read(root.join("state/authority.json")).unwrap(), before);
    assert!(!root.join("writer.json").exists());
    assert!(!root.join("supervisor.json").exists());
}

#[test]
fn c9_transient_writer_restart_is_not_lost_between_probes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    let mut first = Process(
        installer(&root, &state, false)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    await_step(&state, InstallerStepKind::VerifyNoAutoRestart);
    // This process exits before a polling interval; the attempted restart must still block deletion.
    assert!(Command::new(env!("CARGO_BIN_EXE_thala-fake-legacy"))
        .arg("--root")
        .arg(&root)
        .arg("writer")
        .env_clear()
        .status()
        .unwrap()
        .success());
    assert_eq!(first.0.wait().unwrap().code(), Some(3));
    assert!(matches!(
        journal(&state).stopped,
        Some(InstallerStopReason::WriterCanRestart { .. })
    ));
    assert!(root.join("workspace/keep").exists());
}

#[test]
fn c9_installer_binary_refuses_missing_contract_before_fence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("legacy");
    let state = dir.path().join("installer");
    initialize(&root);
    let before = fs::read(root.join("state/authority.json")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_thala-installer"))
        .args(["run", "--legacy", "fixture", "--legacy-root"])
        .arg(&root)
        .env_clear()
        .env("THALA_INSTALLER_STATE", &state)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("thala-ctl"),
        "缺少 thala-ctl 必須在 fence 前拒絕：{stderr}"
    );
    assert!(!root.join("fence").exists());
    assert!(!root.join("stop").exists());
    assert!(!state.join("journal.json").exists());
    assert_eq!(fs::read(root.join("state/authority.json")).unwrap(), before);
}
