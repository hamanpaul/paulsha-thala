//! Host bash fixtures for thala-ctl. Docker is a PATH stub; nothing here calls a real daemon.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;

const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
sub="${1:-}"
shift || true
container_exists() {
  [[ "${DOCKER_CONTAINER_EXISTS:-0}" == 1 || -f "${DOCKER_STATE_DIR:?}/container" ]]
}
volume_exists() {
  [[ "${DOCKER_VOLUME_EXISTS:-0}" == 1 || -f "${DOCKER_STATE_DIR:?}/volume" ]]
}
case "$sub" in
  info)
    printf '%s\n' /var/lib/docker
    ;;
  system)
    printf '%s\n' "TYPE TOTAL"
    ;;
  logs)
    if [[ "${DOCKER_LOGS_FAIL:-}" == 1 ]]; then
      printf '%s\n' 'logs failed' >&2
      exit 1
    fi
    printf '%s\n' 'log line'
    ;;
  stop)
    printf '%s\n' thala-runtime
    if [[ "${DOCKER_STOP_FAIL:-}" == 1 ]]; then
      exit 1
    fi
    ;;
  start|kill)
    ;;
  volume)
    action="${1:-}"
    shift || true
    format=""
    while (($#)); do
      case "$1" in
        --label) shift || true ;;
        --format) shift; format="${1:-}" ;;
        *) ;;
      esac
      shift || true
    done
    if [[ "$action" == create ]]; then
      mkdir -p "${DOCKER_STATE_DIR:?}"
      : > "${DOCKER_STATE_DIR}/volume"
      exit 0
    fi
    if ! volume_exists; then
      exit 1
    fi
    if [[ "$format" == *installer-run* ]]; then
      printf '%s\n' "${DOCKER_VOLUME_LABEL:-}"
    fi
    ;;
  image)
    shift || true
    format=""
    while (($#)); do
      case "$1" in
        --format) shift; format="${1:-}" ;;
        *) ;;
      esac
      shift || true
    done
    if [[ "$format" == *.Id* ]]; then
      printf '%s\n' "${DOCKER_IMAGE_ID:-sha256:image}"
    elif [[ "$format" == *flavor* ]]; then
      printf '%s\n' "${DOCKER_FLAVOR:-}"
    elif [[ "$format" == *revision* ]]; then
      printf '%s\n' "${DOCKER_REVISION:-tree}"
    fi
    ;;
  inspect)
    format=""
    while (($#)); do
      case "$1" in
        --format) shift; format="${1:-}" ;;
        *) ;;
      esac
      shift || true
    done
    if ! container_exists; then
      exit 1
    fi
    if [[ "$format" == *Running* ]]; then
      printf '%s\n' "${DOCKER_RUNNING:-true}"
    elif [[ "$format" == *Health* ]]; then
      printf '%s\n' "${DOCKER_HEALTH:-healthy}"
    elif [[ "$format" == *installer-run* ]]; then
      printf '%s\n' "${DOCKER_CONTAINER_LABEL:-}"
    elif [[ "$format" == *.Image* ]]; then
      printf '%s\n' "${DOCKER_CONTAINER_IMAGE:-sha256:image}"
    fi
    ;;
  exec)
    if [[ "${DOCKER_EXEC_DOCKER_FAIL:-}" == 1 ]]; then exit 1; fi
    # The candidate shell reports command status in 100..105, distinct from Docker failure.
    trap 'code=$?; trap - EXIT; exit $((100 + code))' EXIT
    args=()
    seen=0
    for arg in "$@"; do
      if [[ "$seen" == 1 ]]; then
        args+=("$arg")
      fi
      if [[ "$arg" == thala ]]; then
        seen=1
      fi
    done
    joined=""
    if ((${#args[@]})); then
      joined="${args[*]}"
    fi
    case "$joined" in
      health|health\ --quiet)
        printf '%s\n' healthy
        exit "${DOCKER_HEALTH_CODE:-0}"
        ;;
      "drain --reason down")
        printf 'opened=%s\n' "${DOCKER_DRAIN_OPENED:-true}"
        exit "${DOCKER_DRAIN_EXIT:-0}"
        ;;
      "drain status --json")
        printf '%s\n' "$DOCKER_DRAIN_STATUS"
        ;;
      "drain --reopen --reason down"|"drain --reason host-disk"|"drain --reopen --reason host-disk")
        ;;
      doctor|"doctor --strict")
        printf '%s\n' "${DOCKER_DOCTOR_OUT:-volume-waterline}"
        exit "${DOCKER_EXEC_EXIT:-0}"
        ;;
      *)
        printf '%s\n' ok
        exit "${DOCKER_EXEC_EXIT:-0}"
        ;;
    esac
    ;;
  run)
    detached=0
    entry=""
    prev=""
    for arg in "$@"; do
      if [[ "$arg" == -d ]]; then
        detached=1
      fi
      if [[ "$prev" == --entrypoint ]]; then
        entry="$arg"
      fi
      prev="$arg"
    done
    if [[ "$detached" == 1 ]]; then
      mkdir -p "${DOCKER_STATE_DIR:?}"
      : > "${DOCKER_STATE_DIR}/container"
      exit 0
    fi
    if [[ "$entry" == cat ]]; then
      printf '%s\n' "$DOCKER_VOLUME_JSON"
      exit 0
    fi
    printf '%s\n' 'unexpected docker run' >&2
    exit 1
    ;;
  *)
    printf 'unexpected docker %s\n' "$sub" >&2
    exit 1
    ;;
esac
"#;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
    log: String,
}

fn ctl_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl")
}

fn run(extra: &[(&str, &str)], free: &str, args: &[&str]) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("docker");
    fs::write(&stub, DOCKER_STUB).unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let host = dir.path().join("host");
    fs::create_dir_all(&host).unwrap();
    let log = dir.path().join("docker.log");
    let state = dir.path().join("docker-state");
    fs::create_dir_all(&state).unwrap();
    let mut command = Command::new("bash");
    command
        .arg("-c")
        .arg(
            r#"thala_disk_free_bytes() { printf '%s\n' "$THALA_TEST_FREE_BYTES"; }
export -f thala_disk_free_bytes
exec "$THALA_TEST_CTL" "$@"
"#,
        )
        .arg("thala-ctl")
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_TEST_CTL", ctl_path())
        .env("THALA_TEST_FREE_BYTES", free)
        .env("THALA_HOST_ROOT", &host)
        .env("THALA_IMAGE", "thala-test:local")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HOST_ROOT_FSTYPE", "ext4")
        .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
        .env("THALA_HOST_DISK_CRITICAL_GIB", "100")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
        .env("DOCKER_LOG", &log)
        .env("DOCKER_STATE_DIR", &state)
        .env(
            "DOCKER_VOLUME_JSON",
            r#"{"key":"vol-key","state":"complete"}"#,
        )
        .env(
            "DOCKER_DRAIN_STATUS",
            r#"{"active_jobs":0,"pending_git_operations":0,"gates":[]}"#,
        )
        .env("DOCKER_IMAGE_ID", "sha256:image")
        .env("DOCKER_CONTAINER_IMAGE", "sha256:image");
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Run {
        code: output.status.code().unwrap_or(99),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        log: fs::read_to_string(&log).unwrap_or_default(),
    }
}

fn run_real_df(extra: &[(&str, &str)], args: &[&str]) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("docker");
    fs::write(&stub, DOCKER_STUB).unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let host = dir.path().join("host");
    fs::create_dir_all(&host).unwrap();
    let log = dir.path().join("docker.log");
    let state = dir.path().join("docker-state");
    fs::create_dir_all(&state).unwrap();
    let existing = dir.path().join("disk-ok");
    fs::create_dir_all(&existing).unwrap();
    let missing = existing.join("missing-path");
    let mut command = Command::new("bash");
    command
        .arg("-c")
        .arg(r#"exec "$THALA_TEST_CTL" "$@""#)
        .arg("thala-ctl")
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_TEST_CTL", ctl_path())
        .env("THALA_HOST_ROOT", &host)
        .env("THALA_IMAGE", "thala-test:local")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HOST_ROOT_FSTYPE", "ext4")
        .env(
            "THALA_HOST_DISK_PATHS",
            format!("{} {}", existing.display(), missing.display()),
        )
        .env("THALA_HOST_DISK_CRITICAL_GIB", "1000000")
        .env("THALA_HOST_DISK_HYSTERESIS_GIB", "20")
        .env("DOCKER_LOG", &log)
        .env("DOCKER_STATE_DIR", &state)
        .env("DOCKER_CONTAINER_EXISTS", "1")
        .env("DOCKER_RUNNING", "true")
        .env(
            "DOCKER_VOLUME_JSON",
            r#"{"key":"vol-key","state":"complete"}"#,
        )
        .env(
            "DOCKER_DRAIN_STATUS",
            r#"{"active_jobs":0,"pending_git_operations":0,"gates":[]}"#,
        )
        .env("DOCKER_IMAGE_ID", "sha256:image")
        .env("DOCKER_CONTAINER_IMAGE", "sha256:image");
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Run {
        code: output.status.code().unwrap_or(99),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        log: fs::read_to_string(&log).unwrap_or_default(),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

fn assert_verdict(run: &Run, code: i32, token: &str) {
    assert_eq!(
        run.code, code,
        "stdout={} stderr={} log={}",
        run.stdout, run.stderr, run.log
    );
    assert!(
        first_line(&run.stdout).starts_with(token),
        "first line {:?} stdout {}",
        first_line(&run.stdout),
        run.stdout
    );
}

const COMMANDS: &[&str] = &[
    "build",
    "preflight",
    "up",
    "down",
    "restart",
    "reload",
    "init-reset",
    "exec",
    "exec-root",
    "health",
    "logs",
    "sync-creds",
    "sync-skills",
    "seed-repo",
    "volume-key",
    "disk-guard",
    "doctor",
    "replace",
    "restore-backup",
    "advance-target",
    "upgrade-image",
    "rollback-image",
];

// F-CTL2：首行結論、退出碼 0/2/3/4/5、--help 集合等於 §3.5。
#[test]
fn s17c_ctl_first_line_verdict_and_exit_codes() {
    let help = run(&[], "300000000000", &["--help"]);
    assert_eq!(help.code, 0, "{}", help.stdout);
    let listed = help
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("子命令："))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>();
    assert_eq!(listed, COMMANDS, "help={}", help.stdout);
    for command in COMMANDS {
        let one = run(&[], "300000000000", &[command, "--help"]);
        assert_eq!(one.code, 0, "{command} {}", one.stdout);
        assert!(first_line(&one.stdout).starts_with("OK"), "{command}");
    }
    let volume_help = run(&[], "300000000000", &["volume-key", "--help"]);
    assert!(volume_help.stdout.contains("volume_set="));
    let exec_help = run(&[], "300000000000", &["exec", "--help"]);
    assert!(exec_help.stdout.contains("admin claims"));
    assert!(exec_help.stdout.contains("submit --smoke --claim-id"));

    let health = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            ("DOCKER_HEALTH", "healthy"),
            ("DOCKER_HEALTH_CODE", "0"),
        ],
        "300000000000",
        &["health"],
    );
    assert_verdict(&health, 0, "OK");

    let usage = run(&[], "300000000000", &["nosuch"]);
    assert_verdict(&usage, 2, "FAILED");
    let up_usage = run(&[], "300000000000", &["up"]);
    assert_verdict(&up_usage, 2, "FAILED");
    let root = run(&[], "300000000000", &["exec-root", "admin", "nope"]);
    assert_verdict(&root, 3, "REFUSED");

    let low = run(&[], "1", &["disk-guard"]);
    assert_verdict(&low, 3, "REFUSED");

    let logs = run(&[("DOCKER_LOGS_FAIL", "1")], "300000000000", &["logs"]);
    assert_verdict(&logs, 4, "FAILED");

    let timeout = run(
        &[
            (
                "THALA_PREFLIGHT_PROBE",
                "api=ok\nhidepid=0\ncap=eb\nsocks=0",
            ),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
            ("THALA_HEALTH_TIMEOUT_SECS", "0"),
            ("DOCKER_HEALTH", "starting"),
        ],
        "1",
        &["up", "--fresh"],
    );
    assert_verdict(&timeout, 5, "FAILED");
    assert!(timeout.stdout.contains("逾時"), "{}", timeout.stdout);
}

// AC-1：restore-backup 四案經 thala-ctl 的首行結論與退出碼；內層輸出縮排接在結論之後。
const RESTORE_DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
case "${1:-}" in
  inspect) printf '%s\n' "${DOCKER_RUNNING:-false}" ;;
  run) echo 'inner restore output'; exit "${DOCKER_RUN_RC:-0}" ;;
  *) exit 99 ;;
esac
"#;

fn restore_backup_run(args: &[&str], extra: &[(&str, &str)], image: Option<&str>) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("docker");
    fs::write(&stub, RESTORE_DOCKER_STUB).unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let host = dir.path().join("host");
    fs::create_dir_all(&host).unwrap();
    let log = dir.path().join("docker.log");
    let mut command = Command::new("bash");
    command
        .arg(ctl_path())
        .arg("restore-backup")
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_HOST_ROOT", &host)
        .env("THALA_CONTAINER", "thala-runtime")
        .env("DOCKER_LOG", &log);
    if let Some(image) = image {
        command.env("THALA_IMAGE", image);
    }
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Run {
        code: output.status.code().unwrap_or(99),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        log: fs::read_to_string(&log).unwrap_or_default(),
    }
}

#[test]
fn s17c_restore_backup_first_line_conclusion_per_case() {
    let image = Some("thala-test:local");
    let illegal = restore_backup_run(&["../bad"], &[], image);
    assert_verdict(&illegal, 2, "FAILED");
    assert!(
        first_line(&illegal.stdout).contains("備份必須是"),
        "{}",
        illegal.stdout
    );

    let running = restore_backup_run(&["fixture.sqlite"], &[("DOCKER_RUNNING", "true")], image);
    assert_verdict(&running, 3, "REFUSED");
    assert!(
        first_line(&running.stdout).contains("容器仍在執行"),
        "{}",
        running.stdout
    );

    let no_image = restore_backup_run(&["fixture.sqlite"], &[], None);
    assert_verdict(&no_image, 3, "REFUSED");
    assert!(
        first_line(&no_image.stdout).contains("缺少 THALA_IMAGE"),
        "{}",
        no_image.stdout
    );

    let failed = restore_backup_run(&["fixture.sqlite"], &[("DOCKER_RUN_RC", "1")], image);
    assert_verdict(&failed, 4, "FAILED");
    assert!(
        first_line(&failed.stdout).contains("備份還原失敗"),
        "{}",
        failed.stdout
    );
    assert!(
        failed.stdout.contains("\n  inner restore output"),
        "{}",
        failed.stdout
    );
}

// F-IMG7 的 host 腳本半邊：探測回報可連時，未 ack 拒絕，ack 後放行。
#[test]
fn s17c_6_preflight_docker_tcp_reachable_refuses_unless_acknowledged() {
    let probe = [(
        "THALA_PREFLIGHT_PROBE",
        "api=reachable\nhidepid=0\ncap=eb\nsocks=0",
    )];
    let refused = run(&probe, "300000000000", &["preflight"]);
    assert_verdict(&refused, 3, "REFUSED");
    assert!(
        refused.stdout.contains("docker_api_reachable_ack")
            || refused.stdout.contains("docker API")
    );

    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    fs::create_dir_all(host.join("config")).unwrap();
    fs::write(
        host.join("config/daemon.json"),
        r#"{"docker_api_reachable_ack":true}"#,
    )
    .unwrap();
    let host_text = host.to_string_lossy().into_owned();
    let acked = run(
        &[
            (
                "THALA_PREFLIGHT_PROBE",
                "api=reachable\nhidepid=0\ncap=eb\nsocks=0",
            ),
            ("THALA_HOST_ROOT", host_text.as_str()),
        ],
        "300000000000",
        &["preflight"],
    );
    assert_verdict(&acked, 0, "OK");

    let hidepid = run(
        &[(
            "THALA_PREFLIGHT_PROBE",
            "api=ok\nhidepid=1\ncap=eb\nsocks=0",
        )],
        "300000000000",
        &["preflight"],
    );
    assert_verdict(&hidepid, 3, "REFUSED");
}

// F-CTL1：active job 拒絕並還原本次 gate；--crash 寫明 C8-C；既有 upgrade gate 不關。
#[test]
fn s17c_ctl_down_refuses_with_active_jobs_unless_crash() {
    let busy = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":1,"pending_git_operations":0,"gates":[]}"#,
            ),
        ],
        "300000000000",
        &["down"],
    );
    assert_verdict(&busy, 3, "REFUSED");
    assert!(busy.log.contains("drain --reason down"));
    assert!(busy.log.contains("drain --reopen --reason down"));
    assert!(!busy.log.contains("stop -t 60"), "{}", busy.log);

    let crash = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":1,"pending_git_operations":0,"gates":[]}"#,
            ),
        ],
        "300000000000",
        &["down", "--crash"],
    );
    assert_verdict(&crash, 0, "OK");
    assert!(crash.stdout.contains("將以 C8-C 語意處理執行中 job"));
    assert!(crash.log.contains("stop -t 60"));
    assert!(!crash.log.contains("drain status"), "{}", crash.log);

    let upgrade = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            ("DOCKER_DRAIN_OPENED", "false"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"release_switch","closed_seq":null}]}"#,
            ),
        ],
        "300000000000",
        &["down"],
    );
    assert_verdict(&upgrade, 3, "REFUSED");
    assert!(upgrade.stdout.contains("ReleaseSwitch"));
    assert!(!upgrade.log.contains("drain --reopen"), "{}", upgrade.log);
    assert!(!upgrade.log.contains("stop -t 60"), "{}", upgrade.log);
}

// F-CTL4：resume-fresh 要求既有 volume label 與 volume-set key 相符，不符時不建立、不刪除。
#[test]
fn s17c_ctl_up_resume_fresh_requires_matching_installer_label() {
    let probe = (
        "THALA_PREFLIGHT_PROBE",
        "api=ok\nhidepid=0\ncap=eb\nsocks=0",
    );
    let ok = run(
        &[
            probe,
            ("DOCKER_VOLUME_EXISTS", "1"),
            ("DOCKER_VOLUME_LABEL", "R1"),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &[
            "up",
            "--resume-fresh",
            "--installer-run",
            "R1",
            "--expect-volume-key",
            "vol-key",
        ],
    );
    assert_verdict(&ok, 0, "OK");
    assert!(ok.stdout.contains("volume_set=vol-key"));
    assert!(ok.stdout.contains("state=complete"));
    assert!(!ok.log.contains("volume create"), "{}", ok.log);
    assert!(ok.log.contains("run -d"), "{}", ok.log);

    let other = run(
        &[
            probe,
            ("DOCKER_VOLUME_EXISTS", "1"),
            ("DOCKER_VOLUME_LABEL", "R1"),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["up", "--resume-fresh", "--installer-run", "R2"],
    );
    assert_verdict(&other, 3, "REFUSED");
    assert!(!other.log.contains("volume create"), "{}", other.log);
    assert!(!other.log.contains("run -d"), "{}", other.log);

    let key = run(
        &[
            probe,
            ("DOCKER_VOLUME_EXISTS", "1"),
            ("DOCKER_VOLUME_LABEL", "R1"),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &[
            "up",
            "--resume-fresh",
            "--installer-run",
            "R1",
            "--expect-volume-key",
            "wrong-key",
        ],
    );
    assert_verdict(&key, 3, "REFUSED");
    assert!(key.log.contains("entrypoint cat") || key.log.contains("volume-set.json"));
    assert!(!key.log.contains("run -d"), "{}", key.log);
    assert!(!key.log.contains("volume create"), "{}", key.log);

    let unlabeled = run(
        &[
            probe,
            ("DOCKER_VOLUME_EXISTS", "1"),
            ("DOCKER_VOLUME_LABEL", ""),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["up", "--resume-fresh", "--installer-run", "R1"],
    );
    assert_verdict(&unlabeled, 3, "REFUSED");
    assert!(
        !unlabeled.log.contains("volume create"),
        "{}",
        unlabeled.log
    );
}

// F-CTL5：開 gate、讀 status、stop 的順序；stop 失敗還原本次 gate。launch 次數半邊待 WP8。
#[test]
fn s17c_ctl_down_opens_drain_before_check_no_launch_race() {
    let down = run(
        &[("DOCKER_CONTAINER_EXISTS", "1")],
        "300000000000",
        &["down"],
    );
    assert_verdict(&down, 0, "OK");
    let open = down.log.find("drain --reason down").unwrap();
    let status = down.log.find("drain status --json").unwrap();
    let stop = down.log.find("stop -t 60").unwrap();
    assert!(open < status && status < stop, "{}", down.log);
    // 容器內 launch 次數由編排者在 WP8 後實跑；真實驗收在 docker/tests/wp4b-container.py。

    let failed = run(
        &[("DOCKER_CONTAINER_EXISTS", "1"), ("DOCKER_STOP_FAIL", "1")],
        "300000000000",
        &["down"],
    );
    assert_verdict(&failed, 4, "FAILED");
    let stop = failed.log.find("stop -t 60").unwrap();
    let reopen = failed.log.find("drain --reopen --reason down").unwrap();
    assert!(stop < reopen, "{}", failed.log);
}

// F-CTL6：同目錄更新不換父目錄 inode；反例 rm+mkdir 會換 inode。
#[test]
fn s17c_ctl_sync_creds_updates_visible_without_replacing_mounted_dir() {
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    let creds = host.join("creds");
    fs::create_dir_all(&creds).unwrap();
    fs::write(creds.join(".marker"), b"keep").unwrap();
    let parent = creds.metadata().unwrap().ino();
    let source = dir.path().join("source");
    fs::create_dir_all(source.join(".codex")).unwrap();
    fs::create_dir_all(source.join(".claude")).unwrap();
    fs::create_dir_all(source.join(".pi")).unwrap();
    fs::create_dir_all(source.join(".forge")).unwrap();
    fs::write(source.join(".codex/auth.json"), b"codex-1").unwrap();
    fs::write(source.join(".claude/.credentials.json"), b"claude-1").unwrap();
    fs::write(source.join(".pi/key"), b"pi-1").unwrap();
    fs::write(source.join(".forge/token"), b"forge-1").unwrap();
    fs::write(source.join("config.toml"), b"nope").unwrap();
    fs::write(source.join(".claude.json"), b"nope").unwrap();
    let host_text = host.to_string_lossy().into_owned();
    let source_text = source.to_string_lossy().into_owned();
    let first = run(
        &[
            ("THALA_HOST_ROOT", host_text.as_str()),
            ("THALA_CREDENTIAL_SOURCE", source_text.as_str()),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["sync-creds"],
    );
    assert_verdict(&first, 0, "OK");
    assert_eq!(fs::metadata(&creds).unwrap().ino(), parent);
    assert_eq!(fs::read(creds.join(".marker")).unwrap(), b"keep");
    assert_eq!(fs::read(creds.join("codex/auth.json")).unwrap(), b"codex-1");
    assert_eq!(
        fs::read(creds.join("claude/.credentials.json")).unwrap(),
        b"claude-1"
    );
    assert_eq!(fs::read(creds.join("pi/key")).unwrap(), b"pi-1");
    assert_eq!(fs::read(creds.join("forge/token")).unwrap(), b"forge-1");
    assert!(!creds.join("config.toml").exists());
    assert!(!creds.join(".claude.json").exists());

    fs::write(source.join(".claude/.credentials.json"), b"claude-2").unwrap();
    let second = run(
        &[
            ("THALA_HOST_ROOT", host_text.as_str()),
            ("THALA_CREDENTIAL_SOURCE", source_text.as_str()),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["sync-creds", "--harness", "claude"],
    );
    assert_verdict(&second, 0, "OK");
    assert_eq!(fs::metadata(&creds).unwrap().ino(), parent);
    assert_eq!(
        fs::read(creds.join("claude/.credentials.json")).unwrap(),
        b"claude-2"
    );
    assert_eq!(fs::read(creds.join("codex/auth.json")).unwrap(), b"codex-1");

    let removed = run(
        &[
            ("THALA_HOST_ROOT", host_text.as_str()),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["sync-creds", "--remove", "claude"],
    );
    assert_verdict(&removed, 0, "OK");
    assert!(!creds.join("claude/.credentials.json").exists());
    assert_eq!(fs::metadata(&creds).unwrap().ino(), parent);
    assert_eq!(fs::read(creds.join(".marker")).unwrap(), b"keep");

    let counter = dir.path().join("counter");
    fs::create_dir(&counter).unwrap();
    fs::write(counter.join("marker"), b"x").unwrap();
    fs::remove_dir_all(&counter).unwrap();
    fs::create_dir(&counter).unwrap();
    assert!(
        !counter.join("marker").exists(),
        "反例 rm+mkdir 會丟掉父目錄裡的標記"
    );
    // 容器內 credential_poll 可見性已啟用，需編排者實跑；真實驗收在 docker/tests/wp4b-container.py。
}

// F-CTL7 (b) 的 host 半邊：active job 讓 down 拒絕並還原 gate。(a) 的 begin_launch 半邊待 WP8。
#[test]
fn s17c_ctl_down_races_in_flight_launch_past_gate_precheck() {
    let busy = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":1,"pending_git_operations":0,"gates":[]}"#,
            ),
        ],
        "300000000000",
        &["down"],
    );
    assert_verdict(&busy, 3, "REFUSED");
    assert!(busy.log.contains("drain --reopen --reason down"));
    assert!(!busy.log.contains("stop -t 60"));
    // begin_launch 重檢由 WP8 合併後的容器實跑覆蓋；真實驗收在 docker/tests/wp4b-container.py。
}

// F-DOC7：doctor 輸出加上 host df 與路徑可用量。critical_pauses_launch 半邊待 WP13。
#[test]
fn s17f_5_ctl_doctor_adds_host_complement() {
    let doctor = run(
        &[
            ("DOCKER_DOCTOR_OUT", "volume-waterline"),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
        ],
        "1",
        &["doctor"],
    );
    assert_verdict(&doctor, 0, "OK");
    assert!(
        doctor.stdout.contains("volume-waterline"),
        "{}",
        doctor.stdout
    );
    assert!(doctor.stdout.contains("TYPE TOTAL"), "{}", doctor.stdout);
    assert!(
        doctor.stdout.contains("path=/var/lib/docker"),
        "{}",
        doctor.stdout
    );
    assert!(doctor.stdout.contains("avail=1"), "{}", doctor.stdout);
    // critical_pauses_launch=false 不在本包；真實驗收在 docker/tests/wp4b-container.py。
}

// F-DOC9：低於門檻拒絕並開 HostDiskLow；回到門檻加滯後只關該 gate。launch 暫停半邊待 WP8。
#[test]
fn s17f_5_host_disk_guard_opens_and_closes_host_disk_gate() {
    let low = run(
        &[("DOCKER_CONTAINER_EXISTS", "1"), ("DOCKER_RUNNING", "true")],
        "1",
        &["disk-guard"],
    );
    assert_verdict(&low, 3, "REFUSED");
    assert!(low.log.contains("drain --reason host-disk"), "{}", low.log);
    assert!(!low.log.contains("drain --reason down"), "{}", low.log);

    let up = run(
        &[(
            "THALA_PREFLIGHT_PROBE",
            "api=ok\nhidepid=0\ncap=eb\nsocks=0",
        )],
        "1",
        &["up", "--fresh"],
    );
    assert_verdict(&up, 3, "REFUSED");
    assert!(!up.log.contains("volume create"), "{}", up.log);

    let recovered = run(
        &[
            ("DOCKER_CONTAINER_EXISTS", "1"),
            ("DOCKER_RUNNING", "true"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"host_disk_low","closed_seq":null},{"reason":"drain","closed_seq":null}]}"#,
            ),
        ],
        "300000000000",
        &["disk-guard"],
    );
    assert_verdict(&recovered, 0, "OK");
    assert!(
        recovered.log.contains("drain --reopen --reason host-disk"),
        "{}",
        recovered.log
    );
    assert!(
        !recovered.log.contains("drain --reopen --reason down"),
        "{}",
        recovered.log
    );
    assert!(
        !recovered.log.contains("reason drain"),
        "不得對 Drain 送 reopen：{}",
        recovered.log
    );
    // launch 半邊由 WP8_READY=1 的容器案例驗證，不以字串斷言計通過。
}

#[test]
fn s17f_5_host_disk_guard_unknown_path_fails_before_low_watermark() {
    let run = run_real_df(&[], &["disk-guard"]);
    assert_verdict(&run, 4, "FAILED");
    let missing = run
        .stdout
        .lines()
        .next()
        .unwrap_or("")
        .strip_prefix("FAILED 無法取得路徑可用空間：")
        .unwrap();
    assert!(missing.starts_with("/"), "{}", run.stdout);
    assert!(run.log.contains("drain --reason host-disk"), "{}", run.log);
    assert!(!run.log.contains("drain --reopen"), "{}", run.log);
    assert_eq!(
        first_line(&run.stdout),
        format!("FAILED 無法取得路徑可用空間：{missing}"),
        "{}",
        run.stdout
    );
}

#[test]
fn s17f_5_host_disk_guard_unknown_path_keeps_gate_closed() {
    let existing = tempfile::tempdir().unwrap();
    let ok = existing.path().join("disk-ok");
    fs::create_dir_all(&ok).unwrap();
    let missing = ok.join("missing-path");
    let run = run_real_df(
        &[
            (
                "THALA_HOST_DISK_PATHS",
                &format!("{} {}", missing.display(), ok.display()),
            ),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"host_disk_low","closed_seq":null}] }"#,
            ),
        ],
        &["disk-guard"],
    );
    assert_verdict(&run, 4, "FAILED");
    assert_eq!(
        first_line(&run.stdout),
        format!("FAILED 無法取得路徑可用空間：{}", missing.display()),
        "{}",
        run.stdout
    );
    assert!(run.log.contains("drain --reason host-disk"), "{}", run.log);
    assert!(!run.log.contains("drain --reopen"), "{}", run.log);
}

#[test]
fn s17f_5_ctl_doctor_unknown_path_lists_all_paths() {
    let existing = tempfile::tempdir().unwrap();
    let ok = existing.path().join("disk-ok");
    fs::create_dir_all(&ok).unwrap();
    let missing = ok.join("missing-path");
    let run = run_real_df(
        &[
            (
                "THALA_HOST_DISK_PATHS",
                &format!("{} {}", missing.display(), ok.display()),
            ),
            ("THALA_HOST_DISK_CRITICAL_GIB", "0"),
            ("THALA_HOST_DISK_HYSTERESIS_GIB", "0"),
            (
                "DOCKER_DRAIN_STATUS",
                r#"{"active_jobs":0,"pending_git_operations":0,"gates":[{"reason":"host_disk_low","closed_seq":null}] }"#,
            ),
        ],
        &["doctor"],
    );
    assert_verdict(&run, 4, "FAILED");
    let lines: Vec<_> = run.stdout.lines().collect();
    assert_eq!(
        first_line(&run.stdout),
        format!("FAILED 無法取得路徑可用空間：{}", missing.display()),
        "{}",
        run.stdout
    );
    assert!(lines.len() >= 3, "{}", run.stdout);
    assert!(
        lines[1].contains(&format!("path={} avail=unknown", missing.display())),
        "{}",
        run.stdout
    );
    assert!(
        lines[2].contains(&format!("path={} avail=", ok.display())),
        "{}",
        run.stdout
    );
    assert!(!lines[2].contains("avail=unknown"), "{}", run.stdout);
}

#[test]
fn wp4b_bash_regressions() {
    let output = Command::new("bash")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/wp4b-host.sh"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn s17c_ctl_sync_creds_claude_quota_snapshot_credential_ok_toggle() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("source");
    let cache = root.join("cache");
    let state_db = root.join("state.db");
    let tmp_root = root.join("tmp");
    fs::create_dir_all(&source).unwrap();
    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&tmp_root).unwrap();

    let connection = thala_store::connection::open_path(&state_db).unwrap();

    let bin_dir = root.join("bin");
    let venv = root.join("versions.env");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::write(
        &venv,
        b"CLAUDE_VERSION=1.0.0\nCODEX_VERSION=1.0.0\nAGY_VERSION=1.0.0\nPI_VERSION=1.0.0\n",
    )
    .unwrap();
    let gen_script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docker/generate-ci-harness-wrappers.py");
    let out = Command::new("python3")
        .args([
            gen_script.to_str().unwrap(),
            "--versions-env",
            venv.to_str().unwrap(),
            "--bin-dir",
            bin_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let claude_bin = bin_dir.join("claude");

    let table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/claude.json"
    ))
    .unwrap();

    // 1. Initial discovery with empty cache -> LoggedOut
    let receiver = thala_daemon::discovery::try_queue_discovery_with_cache(
        vec![table.clone()],
        std::collections::BTreeMap::from([(
            thala_domain::agent::HarnessKind::Claude,
            claude_bin.to_string_lossy().into_owned(),
        )]),
        std::collections::BTreeMap::new(),
        cache.to_string_lossy().into_owned(),
        tmp_root.to_string_lossy().into_owned(),
        None,
        Vec::new(),
        root.to_string_lossy().into_owned(),
        std::collections::BTreeMap::new(),
        1,
    )
    .unwrap();
    let record = receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(record.login, thala_domain::agent::LoginState::LoggedOut);

    let quota =
        thala_domain::agent::availability_inputs(&record, "claude", "claude-haiku-5-5", None);
    assert!(!quota.credential_ok);
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![record],
        },
        Some(&quota),
        100,
    )
    .unwrap();

    // 2. Add credentials in source and sync to cache -> LoggedIn, credential_ok=true
    fs::create_dir_all(source.join("claude")).unwrap();
    fs::write(
        source.join("claude/.credentials.json"),
        b"{\"fixture\":\"first\"}",
    )
    .unwrap();
    thala_daemon::cred::initial_sync(&source, &cache).unwrap();
    assert!(cache.join(".claude/.credentials.json").exists());

    let receiver2 = thala_daemon::discovery::try_queue_discovery_with_cache(
        vec![table.clone()],
        std::collections::BTreeMap::from([(
            thala_domain::agent::HarnessKind::Claude,
            claude_bin.to_string_lossy().into_owned(),
        )]),
        std::collections::BTreeMap::new(),
        cache.to_string_lossy().into_owned(),
        tmp_root.to_string_lossy().into_owned(),
        None,
        Vec::new(),
        root.to_string_lossy().into_owned(),
        std::collections::BTreeMap::new(),
        1,
    )
    .unwrap();
    let record2 = receiver2
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(record2.login, thala_domain::agent::LoginState::LoggedIn);

    let updated_quota = thala_domain::agent::merge_quota_observation(
        Some(&quota),
        Some(quota.clone()),
        &record2,
        200,
    )
    .unwrap();
    assert!(updated_quota.credential_ok);
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: vec![thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "claude-haiku-5-5".into(),
            }],
            discovered: vec![record2],
        },
        Some(&updated_quota),
        200,
    )
    .unwrap();

    let (_, db_quotas) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let claude_quota = db_quotas
        .iter()
        .find(|q| q.agent_model.harness == "claude")
        .unwrap();
    assert!(claude_quota.credential_ok);

    // 3. Remove credentials from source and sync to cache -> LoggedOut, credential_ok=false
    fs::remove_file(source.join("claude/.credentials.json")).unwrap();
    thala_daemon::cred::initial_sync(&source, &cache).unwrap();
    assert!(!cache.join(".claude/.credentials.json").exists());

    let receiver3 = thala_daemon::discovery::try_queue_discovery_with_cache(
        vec![table],
        std::collections::BTreeMap::from([(
            thala_domain::agent::HarnessKind::Claude,
            claude_bin.to_string_lossy().into_owned(),
        )]),
        std::collections::BTreeMap::new(),
        cache.to_string_lossy().into_owned(),
        tmp_root.to_string_lossy().into_owned(),
        None,
        Vec::new(),
        root.to_string_lossy().into_owned(),
        std::collections::BTreeMap::new(),
        1,
    )
    .unwrap();
    let record3 = receiver3
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(record3.login, thala_domain::agent::LoginState::LoggedOut);

    let final_quota = thala_domain::agent::merge_quota_observation(
        Some(&updated_quota),
        Some(updated_quota.clone()),
        &record3,
        300,
    )
    .unwrap();
    assert!(!final_quota.credential_ok);
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: vec![],
            discovered: vec![record3],
        },
        Some(&final_quota),
        300,
    )
    .unwrap();

    let (_, db_quotas_final) =
        thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    let final_claude = db_quotas_final
        .iter()
        .find(|q| q.agent_model.harness == "claude")
        .unwrap();
    assert!(!final_claude.credential_ok);
}
