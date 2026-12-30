use super::{launch_validation_tests::g20_launch, run_child};
use crate::platform::unix;
use std::process::{Command, Output};

// 在獨立的 subreaper 執行，隔離收養的程序與 wrapper 自己的 stderr。
fn run_in_wrapper() -> Option<Output> {
    crate::isolated::run_in_child_with(
        std::thread::current().name().unwrap(),
        "THALA_TEST_JOB_ORPHANS",
        unix::install_session_leader,
    )
}

#[test]
fn job_reap_errors_are_logged_once_and_keep_child_status() {
    if let Some(output) = run_in_wrapper() {
        let log = String::from_utf8_lossy(&output.stderr);
        assert_eq!(log.matches("回收孤兒程序失敗").count(), 1, "{log}");
        return;
    }

    // 沒有授權的程序每次回收都會失敗，讓 agent 跨過兩次掃描。
    let root = tempfile::tempdir().unwrap();
    let mut launch = g20_launch(root.path());
    launch.timeout_secs = 10;
    let mut stderr = tempfile::tempfile().unwrap();
    let result = run_child(
        Command::new("sh").args(["-c", "sleep 1.2; exit 17"]),
        &launch,
        root.path(),
        &mut tempfile::tempfile().unwrap(),
        &mut stderr,
        None,
    )
    .unwrap();
    assert_eq!(result, (Some(17), false));
    assert_eq!(stderr.metadata().unwrap().len(), 0);
}

#[cfg(feature = "test-support")]
#[test]
fn job_reaps_exited_orphans_and_preserves_live_children() {
    use std::fs::File;

    if run_in_wrapper().is_some() {
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let mut launch = g20_launch(root.path());
    launch.timeout_secs = 10;
    unix::authorize_test_wrapper_reaper(&launch.nonce);
    let mut agent = Command::new("python3");
    agent.current_dir(root.path()).args([
        "-I",
        "-c",
        r#"
import os, time
from pathlib import Path

def wait_for(condition, timeout=3):
    deadline = time.monotonic() + timeout
    while not condition():
        assert time.monotonic() < deadline, '等待程序逾時'
        time.sleep(.01)

parent = os.fork()
if parent == 0:
    live = os.fork()
    if live == 0:
        wait_for(Path('release').exists, timeout=5)
        Path('done').touch()
        os._exit(0)
    exited = os.fork()
    if exited == 0:
        os._exit(0)
    Path('pids').write_text(f'{exited} {live}')
    os._exit(0)

os.waitpid(parent, 0)
exited, live = [Path('/proc') / pid for pid in Path('pids').read_text().split()]
try:
    wait_for(lambda: not exited.exists())
finally:
    Path('release').touch()
wait_for(lambda: not live.exists())
assert Path('done').exists(), '存活的程序遭到終止'
os._exit(17)
"#,
    ]);
    let mut log = tempfile::tempfile().unwrap();
    let stderr = root.path().join("stderr");
    let result = run_child(
        &mut agent,
        &launch,
        root.path(),
        &mut log,
        &mut File::create(&stderr).unwrap(),
        Some(tempfile::tempfile().unwrap()),
    )
    .unwrap();
    while !unix::reap_one_child_is_idle() {}
    assert_eq!(
        result,
        (Some(17), false),
        "{}",
        std::fs::read_to_string(stderr).unwrap()
    );
}
