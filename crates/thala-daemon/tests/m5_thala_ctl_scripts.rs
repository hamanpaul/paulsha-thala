//! Host bash fixtures for `thala-ctl m5`. Docker and gh are PATH stubs.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const SECRET_GHP: &str = "ghp_fakefakefakefakefakefake0001";
const SECRET_PAT: &str = "github_pat_fakefakefakefakefake0001";
const SECRET_SK: &str = "sk-fakefakefakefakefakefake0001";
const SECRET_PEM: &str = "-----BEGIN FAKE KEY-----";

const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
case "$*" in
  *ghp_*|*github_pat_*|*sk-*|*BEGIN\ FAKE*)
    printf 'argv-leak\n' >> "${DOCKER_LOG}"
    ;;
esac
sub="${1:-}"
shift || true
case "$sub" in
  image)
    format=""
    while (($#)); do
      case "$1" in
        --format) shift; format="${1:-}" ;;
        *) ;;
      esac
      shift || true
    done
    case "$format" in
      *source_tree*) printf '%s\n' 'tree-short' ;;
      *build_id*) printf '%s\n' '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef' ;;
      *) printf '%s\n' "${SECRET_SK:-sk-stub-should-not-print}" ;;
    esac
    ;;
  ps)
    printf '%s\n' thala-runtime
    printf '%s\n' other-project
    ;;
  system)
    printf '%s\n' 'TYPE TOTAL'
    ;;
  exec)
    joined="$*"
    if [[ "$joined" == *preflight* ]]; then
      cat > "${DOCKER_STDIN:?}"
      if grep -F -e 'ghp_' -e 'github_pat_' -e 'sk-' -e 'BEGIN FAKE' "${DOCKER_STDIN}" >/dev/null; then
        printf '%s\n' '{"checks":[["load","fail","forwarded credential"]],"ready":false}'
        printf '%s\n' 'forwarded'
        cat "${DOCKER_STDIN}"
      else
        printf '%s\n' '{"checks":[["rc_build_id","fail","缺少 source_tree／build_id"],["load","note","loadavg=stub"]],"ready":false}'
      fi
      exit 103
    fi
    if [[ "$joined" == *'date +%s'* ]]; then
      printf '%s\n' 1700000000
      exit 0
    fi
    if [[ "$joined" == *rev-parse* ]]; then
      printf '%s\n' tip
      exit 0
    fi
    printf '%s\n' ok
    exit 0
    ;;
  *)
    exit 0
    ;;
esac
"#;

const GH_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${GH_LOG:?}"
case "$*" in
  *ghp_*|*github_pat_*|*sk-*|*BEGIN\ FAKE*)
    printf 'argv-leak\n' >> "${GH_LOG}"
    ;;
esac
joined="$*"
if [[ "$joined" == *m5-cohort* ]]; then
  printf '%s\n' '[{"number":12}]'
  exit 0
fi
if [[ "$joined" == *commits/m5-trial* ]]; then
  printf '%s\n' tip
  exit 0
fi
if [[ "$joined" == *api* ]]; then
  printf '%s\n' 'HTTP/2.0 200'
  printf '%s\n' '{"body":"issue-body-must-not-be-saved"}'
  exit 0
fi
if [[ "$joined" == *commits/m5-trial* ]]; then
  printf '%s\n' tip
  exit 0
fi
exit 0
"#;

const CRONTAB_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' '*/5 * * * * thala-ctl disk-guard'
printf '%s\n' "${SECRET_GHP:-ghp_crontab}"
"#;

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn ctl_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl")
}

fn write_exe(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn assert_clean(label: &str, text: &str) {
    for secret in [
        SECRET_GHP,
        SECRET_PAT,
        SECRET_SK,
        SECRET_PEM,
        "issue-body-must-not-be-saved",
    ] {
        assert!(
            !text.contains(secret),
            "{label} contains credential material: {text}"
        );
    }
}

fn run_m5(dir: &Path, args: &[&str]) -> Run {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(&bin.join("docker"), DOCKER_STUB);
    write_exe(&bin.join("gh"), GH_STUB);
    write_exe(&bin.join("crontab"), CRONTAB_STUB);
    let host = dir.join("host");
    fs::create_dir_all(&host).unwrap();
    let log = dir.join("docker.log");
    let gh_log = dir.join("gh.log");
    let stdin_path = dir.join("docker.stdin");
    let cred = dir.join(".config/gh");
    fs::create_dir_all(&cred).unwrap();
    fs::write(
        cred.join("hosts.yml"),
        format!("token: {SECRET_PAT}\nkey: {SECRET_PEM}\n"),
    )
    .unwrap();
    fs::create_dir_all(dir.join("docs/m5-exit")).unwrap();
    fs::write(
        dir.join("docs/m5-exit/issues.json"),
        format!(
            r#"[{{"issue":{{"repo":"hamanpaul/paulsha-thala","issue":"12"}},"title":"{SECRET_SK}","created_date":"2026-10-23","base_commit":"base","reproduction":"reproduced"}}]"#
        ),
    )
    .unwrap();
    let mut command = Command::new(ctl_path());
    command
        .current_dir(dir)
        .args(args)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir)
        .env("THALA_HOST_ROOT", &host)
        .env("THALA_IMAGE", "thala-test:local")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
        .env("THALA_TEST_FREE_BYTES", "200000000000")
        .env("GH_TOKEN", SECRET_GHP)
        .env("GITHUB_TOKEN", SECRET_PAT)
        .env("DOCKER_LOG", &log)
        .env("DOCKER_STDIN", &stdin_path)
        .env("GH_LOG", &gh_log)
        .env("SECRET_SK", SECRET_SK)
        .env("SECRET_GHP", SECRET_GHP);
    let output = command.output().unwrap();
    Run {
        code: output.status.code().unwrap_or(99),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn m5_pre4_host_script_output_has_no_credential_stub() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "preflight"]);
    assert_clean("stdout", &run.stdout);
    assert_clean("stderr", &run.stderr);
    assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(
        run.stdout
            .lines()
            .next()
            .unwrap_or("")
            .starts_with("REFUSED"),
        "stdout={}",
        run.stdout
    );
    assert!(
        run.stdout.contains("thala-ctl build"),
        "FAIL 應列補救命令 stdout={}",
        run.stdout
    );
    let mut files: Vec<_> = fs::read_dir(dir.path().join("docs/m5-exit"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("preflight-") && name.ends_with(".json"))
        })
        .collect();
    assert_eq!(files.len(), 1, "preflight json files: {files:?}");
    let file = files.pop().unwrap();
    let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644, "preflight 證據應為 0644");
    let body = fs::read_to_string(&file).unwrap();
    assert_clean("preflight-file", &body);
    let view: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(view["ready"], false);
    assert_clean(
        "docker-log",
        &fs::read_to_string(dir.path().join("docker.log")).unwrap(),
    );
    assert_clean(
        "gh-log",
        &fs::read_to_string(dir.path().join("gh.log")).unwrap(),
    );
    let stdin_body = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
    assert_clean("host-facts-stdin", &stdin_body);
    let facts: serde_json::Value = serde_json::from_str(&stdin_body).unwrap();
    assert!(facts.get("source_tree").is_some(), "{facts}");
    assert!(facts.get("build_id").is_some(), "{facts}");
    assert!(facts.get("disk_available_bytes").is_some(), "{facts}");
    assert!(facts.get("loadavg").is_some(), "{facts}");
    assert!(facts.get("open_cohort_issues").is_some(), "{facts}");
    assert_eq!(
        facts.get("flaky_prerequisite_merged"),
        Some(&serde_json::json!(false)),
        "無 WP-F commit 時應判定為 false: {facts}"
    );
    assert_eq!(
        facts.get("judgment"),
        Some(&serde_json::json!(false)),
        "無 JEV 金鑰時應判定為 false: {facts}"
    );
    assert!(
        facts.get("issue_registry").is_none(),
        "含密鑰的 issues.json 不得送進 stdin: {facts}"
    );
    let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
    assert!(docker_log.contains("source_tree"), "{docker_log}");
    assert!(docker_log.contains("build_id"), "{docker_log}");
    let gh_log = fs::read_to_string(dir.path().join("gh.log")).unwrap();
    assert!(gh_log.contains("m5-cohort"), "{gh_log}");
    assert!(!gh_log.contains("argv-leak"), "{gh_log}");
    assert!(!docker_log.contains("argv-leak"), "{docker_log}");
}

#[test]
fn m5_ctl_pair_run_reports_not_implemented() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "pair-run", "--issue", "1"]);
    assert_eq!(run.code, 2, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(run.stdout.contains("尚未實作"), "{}", run.stdout);
    assert_clean("stdout", &run.stdout);
    assert_clean("stderr", &run.stderr);
}

#[test]
fn m5_ctl_egress_capture_forwards_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "egress-capture", "status"]);
    assert_eq!(run.code, 2, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(run.stdout.contains("egress-capture"), "{}", run.stdout);
    assert_clean("stdout", &run.stdout);
    assert_clean("stderr", &run.stderr);
}

#[test]
fn m5_ctl_watch_appends_jsonl_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    // run_m5 creates the stubs; timeout wraps the same command.
    let _ = run_m5(dir.path(), &["m5", "preflight"]);
    let mut command = Command::new("timeout");
    command
        .args(["--signal=TERM", "3"])
        .arg(ctl_path())
        .args(["m5", "watch"])
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir.path())
        .env("THALA_HOST_ROOT", dir.path().join("host"))
        .env("THALA_IMAGE", "thala-test:local")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
        .env("THALA_TEST_FREE_BYTES", "200000000000")
        .env("GH_TOKEN", SECRET_GHP)
        .env("GITHUB_TOKEN", SECRET_PAT)
        .env("DOCKER_LOG", dir.path().join("docker-watch.log"))
        .env("DOCKER_STDIN", dir.path().join("docker-watch.stdin"))
        .env("GH_LOG", dir.path().join("gh-watch.log"));
    let output = command.output().unwrap();
    let code = output.status.code().unwrap_or(99);
    assert!(
        code == 0 || code == 124 || code == 130 || code == 143,
        "watch exit {code} stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let watch = dir.path().join("docs/m5-exit/watch.jsonl");
    let body = fs::read_to_string(&watch).unwrap_or_default();
    assert!(!body.is_empty(), "watch.jsonl 應追加至少一行");
    assert_clean("watch.jsonl", &body);
    assert_clean("watch-stdout", &String::from_utf8_lossy(&output.stdout));
    assert_clean("watch-stderr", &String::from_utf8_lossy(&output.stderr));
    let line = body.lines().next().unwrap();
    let row: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(row.get("disk_free_bytes").is_some(), "{line}");
    assert!(row.get("loadavg").is_some(), "{line}");
}

#[test]
fn m5_pre_collector_detects_flaky_and_judgment_sources() {
    // 成功路徑：git 含 WP-F commit，且 host 有合法形狀的 JEV 金鑰
    let dir = tempfile::tempdir().unwrap();
    Command::new("git")
        .args(["init"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "test"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args([
            "commit",
            "--allow-empty",
            "-m",
            "merge: wt/m5-core/m5-flaky-carryover（WP-F 不穩定測試定根因）",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let host = dir.path().join("host");
    let jev_key = host.join("creds/jev/key");
    fs::create_dir_all(jev_key.parent().unwrap()).unwrap();
    fs::write(&jev_key, "0123456789abcdef0123456789abcdef\n").unwrap();

    let _run = run_m5(dir.path(), &["m5", "preflight"]);
    let stdin_body = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
    let facts: serde_json::Value = serde_json::from_str(&stdin_body).unwrap();
    assert_eq!(
        facts.get("flaky_prerequisite_merged"),
        Some(&serde_json::json!(true)),
        "git 含 WP-F commit 時 flaky_prerequisite_merged 應為 true: {facts}"
    );
    assert_eq!(
        facts.get("judgment"),
        Some(&serde_json::json!(true)),
        "host 具備合規 JEV 金鑰時 judgment 應為 true: {facts}"
    );

    // 失敗路徑：無 WP-F commit 且無 JEV key
    let fail_dir = tempfile::tempdir().unwrap();
    Command::new("git")
        .args(["init"])
        .current_dir(fail_dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(fail_dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args(["config", "user.name", "test"])
        .current_dir(fail_dir.path())
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "--allow-empty", "-m", "chore: regular commit"])
        .current_dir(fail_dir.path())
        .output()
        .unwrap();

    let _ = run_m5(fail_dir.path(), &["m5", "preflight"]);
    let fail_stdin = fs::read_to_string(fail_dir.path().join("docker.stdin")).unwrap();
    let fail_facts: serde_json::Value = serde_json::from_str(&fail_stdin).unwrap();
    assert_eq!(
        fail_facts.get("flaky_prerequisite_merged"),
        Some(&serde_json::json!(false)),
        "無 WP-F commit 時 flaky_prerequisite_merged 應為 false: {fail_facts}"
    );
    assert_eq!(
        fail_facts.get("judgment"),
        Some(&serde_json::json!(false)),
        "無 JEV 金鑰時 judgment 應為 false: {fail_facts}"
    );
}
