//! Host bash fixtures for M5 fault-gate scripts. Docker is a PATH stub.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_executable_without_write_fd(path: &Path, content: &str) {
    let status = Command::new("/bin/sh")
        .args([
            "-c",
            "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
            "write-executable",
        ])
        .arg(path)
        .arg(content)
        .env_clear()
        .status()
        .expect("spawn executable writer");
    assert!(status.success(), "write executable: {status}");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod executable");
}

#[test]
fn fake_docker_write_then_exec_survives_concurrent_forks() {
    let temp = tempfile::tempdir().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let forkers: Vec<_> = (0..4)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = Command::new("/bin/true").status();
                }
            })
        })
        .collect();
    for i in 0..300 {
        let script = temp.path().join(format!("docker{i}"));
        write_executable_without_write_fd(&script, "#!/bin/sh\nexit 0\n");
        assert!(Command::new(&script).status().unwrap().success());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for forker in forkers {
        forker.join().unwrap();
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// m5.sh (WP17-9) container entry skeleton. Docker is a PATH stub answering
// only `image inspect`; nothing starts a real container.
const FAKE_DOCKER_M5: &str = r#"#!/usr/bin/env bash
# fake docker: answers only `docker image inspect --format ... <image>`
sub="${1:-}"
if [[ "$sub" == image ]]; then
  fmt=""; have_fmt=0
  for a in "$@"; do
    if [[ "$have_fmt" == 1 ]]; then fmt="$a"; break; fi
    [[ "$a" == --format ]] && have_fmt=1
  done
  case "$fmt" in
    *thala.flavor*) printf '%s\n' "ci-test" ;;
    *.Id*)          printf '%s\n' "sha256:deadbeefcafe0000000000000000000000000000000000000000000000000001" ;;
    *)              printf '%s\n' "" ;;
  esac
  exit 0
fi
printf 'fake docker: unexpected args: %s\n' "$*" >&2
exit 1
"#;

fn run_m5(extra_args: &[&str]) -> (i32, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create bin dir");
    let docker = bin.join("docker");
    write_executable_without_write_fd(&docker, FAKE_DOCKER_M5);

    let m5 = repo_root().join("docker/tests/m5.sh");
    let output = Command::new("bash")
        .arg(&m5)
        .args(extra_args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        // Python's retained injection fixture directory follows TMPDIR. Keep
        // it inside this test's TempDir so it is removed even on failure.
        .env("TMPDIR", dir.path())
        .output()
        .expect("run m5.sh");

    (
        output.status.code().unwrap_or(99),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn m5_sh_usage_and_unknown_case_exit_2() {
    // no args, one image, unknown --case F-XXX all exit 2.
    for args in [
        &[][..],
        &["ci-release-image"],
        &["ci-release-image", "ci-test-image", "--case", "F-XXX"],
    ] {
        let (code, stdout, stderr) = run_m5(args);
        assert_eq!(
            code, 2,
            "args={args:?} code={code} stdout={stdout} stderr={stderr}"
        );
    }
}

#[test]
fn m5_sh_unimplemented_case_never_passes() {
    let m5 = fs::read_to_string(repo_root().join("docker/tests/m5.sh"))
        .expect("read m5.sh dispatch table");
    let unimplemented = m5.lines().find_map(|line| {
        let line = line.trim();
        let case_id = line.strip_prefix('[')?.split_once("]='")?.0;
        (line.ends_with("']='__UNIMPLEMENTED__'")).then(|| case_id.to_owned())
    });

    if let Some(case_id) = unimplemented {
        let (code, stdout, stderr) =
            run_m5(&["ci-release-image", "ci-test-image", "--case", &case_id]);
        assert_eq!(
            code, 4,
            "case={case_id} code={code} stdout={stdout} stderr={stderr}"
        );
        assert!(
            stdout.contains(&format!("FAILED {case_id} not_implemented")),
            "case={case_id} stdout={stdout}"
        );
        assert!(!stdout.contains("PASS"), "case={case_id} stdout={stdout}");
    } else {
        let (code, stdout, stderr) =
            run_m5(&["ci-release-image", "ci-test-image", "--case", "F-XXX"]);
        assert_ne!(
            code, 0,
            "unknown case unexpectedly succeeded: stdout={stdout}"
        );
        assert!(!stdout.contains("PASS"), "code={code} stdout={stdout}");
        assert!(stderr.contains("unknown case F-XXX"), "stderr={stderr}");
    }
}

const FAKE_DOCKER_ADVANCE_TARGET: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
if [[ "${1:-}" != "exec" ]]; then
  exit 0
fi
shift || true
cmd=""
while (($# > 0)); do
  if [[ "${1:-}" == "sh" || "${1:-}" == "bash" ]]; then
    shift || true
    if [[ "${1:-}" == "-lc" || "${1:-}" == "-c" ]]; then
      shift || true
      cmd="${1:-}"
      break
    fi
  fi
  shift || true
done
case "$cmd" in
  *"trial freeze status"*)
    if [[ -n "${FAKE_DOCKER_FREEZE_STATUS:-}" ]]; then
      printf '%s\n' "$FAKE_DOCKER_FREEZE_STATUS"
    fi
    exit "${FAKE_DOCKER_FREEZE_RC:-0}"
    ;;
  *"cat-file -e"*)
    if [[ "${FAKE_DOCKER_CAT_FILE_RC:-0}" == "1" ]]; then
      printf '%s\n' "fatal: Not a valid object name ${FAKE_DOCKER_BAD_COMMIT:-deadbeefdeadbeefdeadbeefdeadbeefdeadbeef}" >&2
      exit 1
    fi
    ;;
  *"rev-parse refs/heads/"*)
    printf '%s\n' "${FAKE_DOCKER_TIP:-0123456789abcdef0123456789abcdef01234567}"
    exit 0
    ;;
  *"update-ref refs/heads/"*)
    if [[ "${FAKE_DOCKER_UPDATE_REF_RC:-0}" == "1" ]]; then
      printf '%s\n' "fatal: cannot lock ref refs/heads/${FAKE_DOCKER_BRANCH:-m5-inject}" >&2
      exit 1
    fi
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
exit 0
"#;

fn run_advance_target_script(
    function_name: &str,
    args: &[&str],
    docker_stub: &str,
    docker_log: &PathBuf,
    extra_env: &[(&str, &str)],
) -> (i32, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).expect("create bin dir");
    let docker = bin.join("docker");
    write_executable_without_write_fd(&docker, docker_stub);

    let script = repo_root().join("scripts/container/thala-ctl.d/advance-target.sh");
    let target_function = match function_name {
        "cas" => "thala_ctl_advance_target_cas",
        "main" => "thala_ctl_advance_target",
        "" => "thala_ctl_advance_target",
        _ => "thala_ctl_advance_target",
    };
    let output = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "source \"$THALA_TEST_SCRIPT\"; {target_function} \"$@\""
        ))
        .arg("advance-target")
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_TEST_SCRIPT", &script)
        .env("THALA_CONTAINER", "thala-test")
        .env("DOCKER_LOG", docker_log)
        .envs(extra_env.iter().copied())
        .output()
        .expect("run advance-target fixture");

    (
        output.status.code().unwrap_or(99),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn advance_target_cas_refuses_moved_tip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docker_log = dir.path().join("docker.log");
    let (code, stdout, stderr) = run_advance_target_script(
        "cas",
        &[
            "--repo",
            "repo",
            "--branch",
            "m5-inject",
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ],
        FAKE_DOCKER_ADVANCE_TARGET,
        &docker_log,
        &[("FAKE_DOCKER_UPDATE_REF_RC", "1")],
    );
    assert_eq!(code, 3, "code={code} stdout={stdout} stderr={stderr}");
    assert!(stdout.starts_with("REFUSED"), "stdout={stdout}");
    assert!(
        !stdout.contains("OK advance-target"),
        "docker should refuse CAS on moved tip: stdout={stdout}"
    );
    let log = fs::read_to_string(&docker_log).unwrap_or_default();
    assert!(log.contains("update-ref refs/heads/m5-inject"), "log={log}");
}

#[test]
fn advance_target_refuses_missing_commit_before_update_ref() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docker_log = dir.path().join("docker.log");
    let (code, stdout, stderr) = run_advance_target_script(
        "cas",
        &[
            "--repo",
            "repo",
            "--branch",
            "m5-inject",
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ],
        FAKE_DOCKER_ADVANCE_TARGET,
        &docker_log,
        &[("FAKE_DOCKER_CAT_FILE_RC", "1")],
    );
    assert_eq!(code, 3, "code={code} stdout={stdout} stderr={stderr}");
    assert!(stdout.starts_with("REFUSED"), "stdout={stdout}");
    let log = fs::read_to_string(&docker_log).unwrap_or_default();
    assert!(log.contains("cat-file -e"), "log={log}");
    assert!(
        !log.contains("update-ref refs/heads/m5-inject"),
        "log={log}"
    );
}

#[test]
fn advance_target_usage_errors_exit_2() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docker_log = dir.path().join("docker.log");
    for args in [
        &["--repo", "repo"][..],
        &["--branch", "m5-inject"][..],
        &["--repo", "repo", "--branch", "m5-inject", "--commit", ""][..],
        &[
            "--repo",
            "repo",
            "--branch",
            "m5-inject",
            "--commit",
            "deadbeef",
            "--unknown",
        ][..],
        &[
            "--repo",
            "repo",
            "--branch",
            "refs/heads/m5-inject",
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ][..],
    ] {
        let (code, stdout, stderr) =
            run_advance_target_script("cas", args, FAKE_DOCKER_ADVANCE_TARGET, &docker_log, &[]);
        assert_eq!(
            code, 2,
            "args={args:?} code={code} stdout={stdout} stderr={stderr}"
        );
        assert!(
            stdout.starts_with("FAILED") || stderr.starts_with("FAILED"),
            "args={args:?} stdout={stdout} stderr={stderr}"
        );
    }
}

#[test]
fn advance_target_main_fails_closed_without_frozen_inject_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let docker_log = dir.path().join("docker.log");
    let (code, stdout, stderr) = run_advance_target_script(
        "main",
        &[
            "--repo",
            "repo",
            "--branch",
            "m5-inject",
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ],
        FAKE_DOCKER_ADVANCE_TARGET,
        &docker_log,
        &[],
    );
    assert_eq!(code, 3, "code={code} stdout={stdout} stderr={stderr}");
    assert!(stdout.starts_with("REFUSED"), "stdout={stdout}");
    let log = fs::read_to_string(&docker_log).unwrap_or_default();
    assert!(
        !log.contains("cat-file") && !log.contains("update-ref"),
        "CAS must not run without a frozen inject_branch: {log}"
    );
}

const FROZEN_STATUS: &str = "inject_branch=m5-inject trial_branch=m5-trial";

fn run_advance_target_main(branch: &str, extra_env: &[(&str, &str)]) -> (i32, String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let docker_log = dir.path().join("docker.log");
    let (code, stdout, stderr) = run_advance_target_script(
        "main",
        &[
            "--repo",
            "repo",
            "--branch",
            branch,
            "--commit",
            "0123456789abcdef0123456789abcdef01234567",
        ],
        FAKE_DOCKER_ADVANCE_TARGET,
        &docker_log,
        extra_env,
    );
    let log = fs::read_to_string(&docker_log).unwrap_or_default();
    (code, stdout, format!("stderr={stderr} log={log}"))
}

#[test]
fn advance_target_refuses_trial_and_main_branch_host() {
    for branch in ["m5-trial", "main"] {
        let (code, stdout, detail) =
            run_advance_target_main(branch, &[("FAKE_DOCKER_FREEZE_STATUS", FROZEN_STATUS)]);
        assert_eq!(code, 3, "branch={branch} stdout={stdout} {detail}");
        assert!(
            stdout.starts_with("REFUSED"),
            "branch={branch} stdout={stdout}"
        );
        assert!(
            detail.contains("trial freeze status"),
            "branch={branch} {detail}"
        );
        assert!(
            !detail.contains("cat-file") && !detail.contains("update-ref"),
            "branch={branch} CAS must not run: {detail}"
        );
    }

    for status in [
        FROZEN_STATUS,
        "OK freeze\ntrial_branch=m5-trial\ninject_branch=m5-inject",
    ] {
        let (code, stdout, detail) =
            run_advance_target_main("m5-inject", &[("FAKE_DOCKER_FREEZE_STATUS", status)]);
        assert_eq!(code, 0, "status={status:?} stdout={stdout} {detail}");
        assert!(
            stdout.starts_with("OK advance-target branch=m5-inject"),
            "status={status:?} stdout={stdout}"
        );
        assert!(
            detail.contains("update-ref refs/heads/m5-inject"),
            "status={status:?} {detail}"
        );
    }

    // 無 active 凍結、讀取失敗或凍結內容不可信 → REFUSED，不進 CAS。
    for env in [
        &[][..],
        &[
            ("FAKE_DOCKER_FREEZE_STATUS", "REFUSED 無 active 凍結"),
            ("FAKE_DOCKER_FREEZE_RC", "3"),
        ][..],
        &[
            ("FAKE_DOCKER_FREEZE_STATUS", FROZEN_STATUS),
            ("FAKE_DOCKER_FREEZE_RC", "1"),
        ][..],
        &[("FAKE_DOCKER_FREEZE_STATUS", "trial_branch=m5-trial")][..],
        &[(
            "FAKE_DOCKER_FREEZE_STATUS",
            "inject_branch=m5-inject trial_branch=m5-inject",
        )][..],
        &[(
            "FAKE_DOCKER_FREEZE_STATUS",
            "inject_branch=m5-inject trial_branch=m5-trial inject_branch=m5-other",
        )][..],
        &[(
            "FAKE_DOCKER_FREEZE_STATUS",
            "active=0 inject_branch=m5-inject trial_branch=m5-trial",
        )][..],
    ] {
        let (code, stdout, detail) = run_advance_target_main("m5-inject", env);
        assert_eq!(code, 3, "env={env:?} stdout={stdout} {detail}");
        assert!(stdout.starts_with("REFUSED"), "env={env:?} stdout={stdout}");
        assert!(
            !detail.contains("cat-file") && !detail.contains("update-ref"),
            "env={env:?} CAS must not run: {detail}"
        );
    }
}

// Guard for the container driver regressions: they stub docker, thala-ctl and
// the image's tools with shebang scripts, so they are Linux-only like wp14.rs.
#[test]
fn m5_fault_gate_regressions_pass() {
    let work = tempfile::tempdir().expect("isolated HOME");
    // The regressions derive paths from __file__, so hand them a canonical path (no `..`).
    let script = repo_root()
        .join("docker/tests/m5_fault_gate_regressions.py")
        .canonicalize()
        .expect("canonical regressions path");
    let output = Command::new("python3")
        .arg("-I")
        .arg(repo_root().join("scripts/run_regressions.py"))
        .arg(script)
        .env("HOME", work.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("run m5 fault-gate regressions");
    assert!(
        output.status.success(),
        "m5 fault-gate regressions:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
