//! Host bash fixtures for `thala-ctl m5`. Docker and gh are PATH stubs.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use thala_domain::ids::{BuildId, TreeId};

// 執行期值不變；拆字面以避免符合 R-21 GitHub token 正規式。
const SECRET_GHP: &str = concat!("ghp_", "fakefakefakefakefakefake0001");
const SECRET_PAT: &str = concat!("github_pat_", "fakefakefakefakefake0001");
const SECRET_SK: &str = "sk-fakefakefakefakefakefake0001";
const SECRET_PEM: &str = "-----BEGIN FAKE KEY-----";
// 假 Vertex express key（AIza 前綴，形狀可過 sync-creds 離線檢查）；拆字面理由同上。
const SECRET_VERTEX: &str = concat!("AIza", "FakeVertexKeyForPreflightTest0001AA");
const SOURCE_TREE: &str = "0123456789abcdef0123456789abcdef01234567";

const DOCKER_STUB: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" >> "${DOCKER_LOG:?}"
case "$*" in
  *ghp_*|*github_pat_*|*sk-*|*BEGIN\ FAKE*|*AIza*)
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
      *org.opencontainers.image.revision*) printf '%s\n' '0123456789abcdef0123456789abcdef01234567' ;;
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
    if [[ "$joined" == *WP18_JUDGMENT_HOST_FACTS* ]]; then
      if [[ -n "${DOCKER_JUDGMENT_FACTS:-}" ]]; then
        printf '%s\n' "$DOCKER_JUDGMENT_FACTS"
      else
        printf '{}\n'
      fi
      exit 0
    fi
    if [[ "$joined" == *' report '* ]]; then
      if [[ " $joined " == *' -i '* ]]; then
        cat > "${DOCKER_STDIN:?}"
      fi
      printf '%s\n' ok
      exit 100
    fi
    if [[ "$joined" == *' status --runtime'* ]]; then
      printf '%s\n' ok
      exit 100
    fi
    if [[ "$joined" == *'trial envelope status --control-group-stdin'* ]]; then
      [[ "${1:-}" == -i ]] || exit 1
      cat > "${DOCKER_STDIN:?}"
      cat "${DOCKER_STDIN}" >> "${DOCKER_STDIN}.jsonl"
      printf '\n' >> "${DOCKER_STDIN}.jsonl"
      printf '%s\n' 'pi profile=vertex condition=within'
      exit 100
    fi
    if [[ "$joined" == *preflight* ]]; then
      cat > "${DOCKER_STDIN:?}"
      if [[ -n "${DOCKER_WORK_SNAPSHOT:-}" ]]; then
        # host 暫存目錄在 preflight 結束時由 trap 刪除；交付 HostFacts 當下複製一份供測試掃描。
        cp -R "${THALA_HOST_ROOT:?}"/m5.* "${DOCKER_WORK_SNAPSHOT}/"
      fi
      case "${DOCKER_PREFLIGHT_RESPONSE:-}" in
        ready)
          printf '%s\n' '{"checks":[["load","note","loadavg=stub"]],"ready":true}'
          exit 100 ;;
        malformed)
          printf '%s\n' 'not a ReadinessView'
          exit 104 ;;
      esac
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
    if [[ "$joined" == *"drain --reason host-disk"* || "$joined" == *"drain status --json"* ]]; then
      if [[ "${DOCKER_DRAIN_FAIL:-}" == 1 ]]; then
        printf '%s\n' 'drain failed' >&2
        exit 1
      fi
      if [[ "${DOCKER_DRAIN_NO_GATE:-}" == 1 ]]; then
        if [[ "$joined" == *"drain status --json"* ]]; then
          printf '%s\n' '{"active_jobs":0,"pending_git_operations":0,"gates":[]}'
        fi
        # exec_raw 只承認 100–105；0 會被當成 Docker 失敗。
        exit 100
      fi
      if [[ -z "${THALA_BIN:-}" || -z "${THALA_DRAIN_CONFIG:-}" ]]; then
        printf '%s\n' 'drain target missing' >&2
        exit 1
      fi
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
      "${THALA_BIN}" --config "${THALA_DRAIN_CONFIG}" "${args[@]}"
      status=$?
      if (( status >= 0 && status <= 5 )); then
        exit $((100 + status))
      fi
      exit "$status"
    fi
    printf '%s\n' ok
    exit 0
    ;;
  inspect)
    if [[ "$*" == *Running* ]]; then
      printf '%s\n' "${DOCKER_RUNNING:-}"
    fi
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
  *ghp_*|*github_pat_*|*sk-*|*BEGIN\ FAKE*|*AIza*)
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
if [[ -n "${CRONTAB_BODY:-}" ]]; then
  cron_body="${CRONTAB_BODY//__THALA_HOST_ROOT__/$THALA_HOST_ROOT}"
  printf '%s\n' "$cron_body"
else
  printf '*/5 * * * * THALA_HOST_ROOT=%s thala-ctl disk-guard\n' "${THALA_HOST_ROOT:?}"
fi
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
        SECRET_VERTEX,
        "issue-body-must-not-be-saved",
    ] {
        assert!(
            !text.contains(secret),
            "{label} contains credential material: {text}"
        );
    }
}

/// 隔離 git 環境：暫存 HOME／XDG、停用 system／global config、清掉繼承的 GIT_* 覆寫，
/// 並以 GIT_CEILING_DIRECTORIES 限制 repo 探索不得越過 fixture 目錄往上找到 checkout。
fn isolate_git(command: &mut Command, dir: &Path) {
    let home = dir.join(".git-fixture-home");
    fs::create_dir_all(&home).unwrap();
    for (key, _) in std::env::vars_os().filter_map(|(k, v)| {
        let name = k.to_string_lossy().into_owned();
        name.starts_with("GIT_").then_some((name, v))
    }) {
        command.env_remove(key);
    }
    command
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env(
            "GIT_CEILING_DIRECTORIES",
            dir.parent().unwrap_or_else(|| Path::new("/")),
        );
}

fn git_cmd(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(dir);
    isolate_git(&mut command, dir);
    command
}

fn run_m5(dir: &Path, args: &[&str]) -> Run {
    run_m5_with(dir, args, &[])
}

fn run_m5_with(dir: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Run {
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
        .env("SECRET_GHP", SECRET_GHP)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env(
            "GIT_CEILING_DIRECTORIES",
            dir.parent().unwrap_or_else(|| Path::new("/")),
        );
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    Run {
        code: output.status.code().unwrap_or(99),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn m5_ctl_report_cohort_and_finalize_forward_ops_stdin_and_flag() {
    for (name, args) in [
        ("cohort", vec!["exec", "report", "--cohort"]),
        (
            "finalize",
            vec!["exec", "report", "--finalize", "--out", "evidence"],
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let audit = dir.path().join("host/audit");
        fs::create_dir_all(&audit).unwrap();
        fs::write(
            audit.join("ops.jsonl"),
            "{\"op_id\":\"test-op\",\"hash\":\"test-hash\"}\n",
        )
        .unwrap();

        let run = run_m5(dir.path(), &args);
        assert_eq!(run.code, 0, "{name}: {} {}", run.stdout, run.stderr);
        let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
        assert!(
            docker_log.contains("-i -e THALA_OPS_LOG=")
                && docker_log.contains("report")
                && docker_log.contains("--ops-stdin")
                && docker_log.contains(if name == "cohort" {
                    "--cohort"
                } else {
                    "--finalize"
                }),
            "{name}: report must receive stdin mode and ops flag: {docker_log}"
        );
        let stdin = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
        assert!(
            stdin
                .lines()
                .any(|line| line == "{\"op_id\":\"test-op\",\"hash\":\"test-hash\"}"),
            "{name}: original host ops row missing from stdin: {stdin}"
        );
    }
}

#[test]
fn m5_ctl_non_report_exec_does_not_receive_ops_stdin_or_flag() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["exec", "status", "--runtime"]);
    assert_eq!(run.code, 0, "{} {}", run.stdout, run.stderr);
    let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
    assert!(!docker_log.contains("--ops-stdin"), "{docker_log}");
    assert!(
        !docker_log.lines().any(|line| line.contains("-i")),
        "{docker_log}"
    );
}

#[test]
fn m5_ctl_report_refuses_when_host_ops_file_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["exec", "report", "--cohort"]);
    assert_eq!(run.code, 3, "{} {}", run.stdout, run.stderr);
    assert!(run.stdout.contains("REFUSED"), "{}", run.stdout);
    assert!(
        run.stdout.contains("無法讀取 host ops.jsonl"),
        "{}",
        run.stdout
    );
    assert!(!dir.path().join("docker.log").exists());
}

#[test]
fn m5_disk_guard_is_readonly_and_records_its_completed_run() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["disk-guard"]);
    assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);

    let audit = dir.path().join("host/audit");
    assert!(
        !audit.join("ops.jsonl").exists(),
        "disk-guard must not append a change-type ops record"
    );
    let marker = fs::read(audit.join("disk-guard.json")).expect("disk-guard run record");
    let record: serde_json::Value = serde_json::from_slice(&marker).unwrap();
    assert!(record["recorded_unix"].as_u64().is_some(), "{record}");
    assert_eq!(record["exit_status"], 0, "{record}");
}

#[test]
fn m5_disk_guard_help_does_not_create_a_completed_run_record() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["disk-guard", "--help"]);
    assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(
        !dir.path().join("host/audit/disk-guard.json").exists(),
        "help output is not a completed disk-guard run"
    );
}

#[test]
fn m5_preflight_requires_recent_disk_guard_run_and_root_in_cron_entry() {
    for (name, cron_body, stale) in [
        (
            "recent",
            "*/5 * * * * THALA_HOST_ROOT=__THALA_HOST_ROOT__ thala-ctl disk-guard",
            false,
        ),
        (
            "stale",
            "*/5 * * * * THALA_HOST_ROOT=__THALA_HOST_ROOT__ thala-ctl disk-guard",
            true,
        ),
        (
            "wrong_root",
            "*/5 * * * * THALA_HOST_ROOT=/fixture thala-ctl disk-guard",
            false,
        ),
        ("missing_root", "*/5 * * * * thala-ctl disk-guard", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let run = run_m5(dir.path(), &["disk-guard"]);
        assert_eq!(run.code, 0, "{name}: {} {}", run.stdout, run.stderr);

        if stale {
            let marker_path = dir.path().join("host/audit/disk-guard.json");
            fs::write(
                marker_path,
                serde_json::json!({
                    "recorded_unix": 1,
                    "exit_status": 0,
                })
                .to_string(),
            )
            .unwrap();
        }

        let preflight = run_m5_with(
            dir.path(),
            &["m5", "preflight"],
            &[("CRONTAB_BODY", cron_body)],
        );
        let stdin = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
        assert_clean("preflight stdin", &stdin);
        assert_eq!(
            stdin.contains("\"disk_guard_scheduled\":true"),
            name == "recent",
            "{name}: {stdin}"
        );
        if name != "recent" {
            let script =
                fs::read_to_string(ctl_path().parent().unwrap().join("thala-ctl.d/m5.sh")).unwrap();
            assert!(
                script.contains("THALA_HOST_ROOT")
                    && script.contains("兩個排程間隔內有完成執行紀錄"),
                "{name}: missing actionable disk-guard remedy: {} {}",
                preflight.stdout,
                preflight.stderr
            );
        }
    }
}

#[test]
fn m5_pre4_host_script_output_has_no_credential_stub() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    let exit_dir = dir.path().join("docs/m5-exit");
    fs::create_dir_all(&exit_dir).unwrap();
    fs::write(
        exit_dir.join("freeze.json"),
        serde_json::to_vec(&serde_json::json!({
            "source_repo": "fixture-org/fixture-repo",
            "trial_branch": "m5-trial",
            "inject_branch": "m5-inject",
        }))
        .unwrap(),
    )
    .unwrap();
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
    // §5.2、J14（實作期修訂，WP4 review7 #4）：同一份證據另寫進 config bind（容器內 /etc/thala/m5-exit/），
    // FAIL 也照寫，讓最新一次 preflight 的結果約束 freeze install。
    let copy = dir
        .path()
        .join("host/config/m5-exit")
        .join(file.file_name().unwrap());
    assert_eq!(
        fs::read(&copy).expect("config bind 應有同名 preflight 證據"),
        body.as_bytes(),
        "config bind 的證據須與 docs/m5-exit 的正本逐位元相同"
    );
    let mode = fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644, "config bind 的 preflight 證據應為 0644");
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
    assert!(
        facts.get("control_issues").is_none(),
        "gh 未回 m5-control 清單時不得送出（第 10 項 fail-closed）: {facts}"
    );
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
    assert!(
        docker_log.contains("org.opencontainers.image.revision"),
        "{docker_log}"
    );
    assert!(
        !docker_log.contains(".Config.Labels \"source_tree\""),
        "{docker_log}"
    );
    assert!(
        !docker_log.contains(".Config.Labels \"build_id\""),
        "{docker_log}"
    );
    let gh_log = fs::read_to_string(dir.path().join("gh.log")).unwrap();
    assert!(gh_log.contains("m5-cohort"), "{gh_log}");
    assert!(!gh_log.contains("argv-leak"), "{gh_log}");
    assert!(!docker_log.contains("argv-leak"), "{docker_log}");
}

#[test]
fn m5_preflight_trial_branch_remedy_separates_dedicated_and_existing_branch() {
    // 修 astra#2 #3：專用 m5-trial 只需對齊 tip；BranchProtection 簽註僅既有分支需要。
    let ctl = ctl_path();
    let body = fs::read_to_string(ctl.parent().unwrap().join("thala-ctl.d/m5.sh")).unwrap();
    let line = body
        .lines()
        .find(|line| line.contains("\"trial_branch\":"))
        .expect("trial_branch 補救提示");
    assert!(line.contains("m5-trial"), "{line}");
    assert!(
        line.contains("base_commit") || line.contains("base commit"),
        "{line}"
    );
    assert!(line.contains("既有分支"), "{line}");
    assert!(line.contains("BranchProtection"), "{line}");
}

#[test]
fn m5_preflight_exit_trap_cleans_work_for_ready_refused_and_malformed() {
    for (response, expected_code, expected_text) in [
        ("ready", 0, "OK preflight"),
        ("refused", 3, "REFUSED preflight"),
        (
            "malformed",
            4,
            "FAILED preflight 沒有可解析的 ReadinessView",
        ),
    ] {
        // Quotes, spaces and shell metacharacters exercise the trap's path quoting.
        let dir = tempfile::Builder::new()
            .prefix("thala-m5-t0-' trap $; ")
            .tempdir()
            .unwrap();
        let snapshot = dir.path().join("snapshot");
        fs::create_dir(&snapshot).unwrap();
        let host = dir.path().join("host");
        fs::create_dir(&host).unwrap();
        fs::write(host.join("keep"), "unrelated").unwrap();
        let run = run_m5_with(
            dir.path(),
            &["m5", "preflight"],
            &[
                ("DOCKER_PREFLIGHT_RESPONSE", response),
                ("DOCKER_WORK_SNAPSHOT", snapshot.to_str().unwrap()),
            ],
        );
        assert_eq!(
            run.code, expected_code,
            "{response}: {} {}",
            run.stdout, run.stderr
        );
        assert!(run.stdout.contains(expected_text), "{}", run.stdout);
        assert!(!run.stderr.contains("unbound"), "{}", run.stderr);
        assert_eq!(
            fs::read_dir(&snapshot).unwrap().count(),
            1,
            "work was created"
        );
        assert!(
            fs::read_dir(&host).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("m5.")),
            "{response}: leaked preflight work directory"
        );
        assert_eq!(fs::read_to_string(host.join("keep")).unwrap(), "unrelated");
    }
}

#[test]
fn m5_preflight_uses_oci_revision_and_derives_build_id() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "preflight"]);
    assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);

    let facts: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("docker.stdin")).unwrap())
            .unwrap();
    assert_eq!(facts["source_tree"], SOURCE_TREE);
    let expected_build_id = BuildId::of_integration_tree(&TreeId::from(SOURCE_TREE))
        .0
        .to_string();
    assert_eq!(facts["build_id"], expected_build_id);

    let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
    assert!(
        docker_log.contains("org.opencontainers.image.revision"),
        "must inspect the Dockerfile's existing revision label: {docker_log}"
    );
    assert!(
        !docker_log.contains(".Config.Labels \"source_tree\""),
        "must not inspect a nonexistent source_tree label: {docker_log}"
    );
    assert!(
        !docker_log.contains(".Config.Labels \"build_id\""),
        "must derive build_id instead of inspecting a nonexistent label: {docker_log}"
    );
}

#[test]
fn m5_preflight_egress_capture_status_populates_host_facts_from_latest_events() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let conntrack_observed = now_ms - 2_000;
    let sni_observed = now_ms - 1_000;
    let egress = dir.path().join("host/audit/egress");
    fs::create_dir_all(&egress).unwrap();
    fs::write(
        egress.join("none.jsonl"),
        format!(
            "{}\n{}\n{}\n{}\n",
            serde_json::json!({
                "observed_unix_ms": conntrack_observed - 1_000,
                "container_addr": "172.18.0.2:40000",
                "remote_addr": "203.0.113.10:443",
                "proto": "tcp",
                "sni": null,
                "dns_qname": null,
                "session": "none"
            }),
            serde_json::json!({
                "observed_unix_ms": sni_observed - 1_000,
                "container_addr": "172.18.0.2:40001",
                "remote_addr": "203.0.113.11:443",
                "proto": "tcp",
                "sni": "api-old.example.invalid",
                "dns_qname": null,
                "session": "none"
            }),
            serde_json::json!({
                "observed_unix_ms": conntrack_observed,
                "container_addr": "172.18.0.2:40002",
                "remote_addr": "203.0.113.12:443",
                "proto": "tcp",
                "sni": null,
                "dns_qname": null,
                "session": "none"
            }),
            serde_json::json!({
                "observed_unix_ms": sni_observed,
                "container_addr": "172.18.0.2:40001",
                "remote_addr": "203.0.113.11:443",
                "proto": "tcp",
                "sni": "api.example.invalid",
                "dns_qname": null,
                "session": "none"
            })
        ),
    )
    .unwrap();

    let run = run_m5(dir.path(), &["m5", "preflight"]);
    assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
    let facts: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("docker.stdin")).unwrap()).unwrap();
    assert_eq!(
        facts["egress_capture_conntrack_observed_unix_ms"], conntrack_observed,
        "status must expose the latest conntrack event to HostFacts: {facts}"
    );
    assert_eq!(
        facts["egress_capture_sni_summary_observed_unix_ms"], sni_observed,
        "status must expose the latest SNI event to HostFacts: {facts}"
    );
}

#[test]
fn m5_egress_capture_status_emits_null_timestamps_when_no_events_exist() {
    let dir = tempfile::tempdir().unwrap();
    let egress = dir.path().join("host/audit/egress");
    fs::create_dir_all(&egress).unwrap();
    fs::write(egress.join("none.jsonl"), "").unwrap();

    let run = run_m5(dir.path(), &["m5", "egress-capture", "status"]);
    assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
    let json_line = run.stdout.lines().last().unwrap();
    let status: serde_json::Value = serde_json::from_str(json_line).unwrap_or_else(|error| {
        panic!(
            "status JSON line is invalid: {error}; stdout={}",
            run.stdout
        )
    });
    assert_eq!(
        status,
        serde_json::json!({
            "egress_capture_conntrack_observed_unix_ms": null,
            "egress_capture_sni_summary_observed_unix_ms": null
        })
    );
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        for entry in fs::read_dir(&path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

fn assert_clean_files(label: &str, files: &[PathBuf]) {
    for path in files {
        let body = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
        assert_clean(&format!("{label}:{}", path.display()), &body);
    }
}

/// review7 #1：Vertex key 只在 host 端以 sync-creds 的離線形狀檢查讀取；HostFacts 只送
/// `vertex_key_shape_ok`，host 暫存目錄、stdin、argv、證據檔都不得出現原值，也不經 docker exec 讀容器內憑證。
fn selected_vertex_profile_fixture(dir: &Path) {
    let freeze_path = dir.join("docs/m5-exit/freeze.json");
    fs::create_dir_all(freeze_path.parent().unwrap()).unwrap();
    let mut freeze = fs::read(&freeze_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    freeze["measurement_input"] =
        serde_json::to_value(thala_testkit::m5_input::legacy_trial()).unwrap();
    fs::write(freeze_path, freeze.to_string()).unwrap();
    let config_dir = dir.join("host/config");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("daemon.json"),serde_json::json!({"api_profiles":[{
        "profile":"vertex","endpoint":"google_vertex","models":["gemini-4-argon"],"key_file":"pi/vertex-key"
    }]}).to_string()).unwrap();
}

#[test]
fn m5_pre4_vertex_key_raw_value_stays_in_host_shape_check() {
    let dir = tempfile::tempdir().unwrap();
    let cred = dir.path().join("host/creds/pi/vertex-key");
    fs::create_dir_all(cred.parent().unwrap()).unwrap();
    fs::write(&cred, format!("{SECRET_VERTEX}\n")).unwrap();
    // host 端 tainted() 也要攔 AIza 形狀：誤貼 key 的簽註檔不得轉送。
    fs::create_dir_all(dir.path().join("docs/m5-exit")).unwrap();
    fs::write(
        dir.path().join("docs/m5-exit/freeze.json"),
        serde_json::json!({
            "source_repo": "fixture-org/fixture-repo",
            "trial_branch": "m5-trial",
            "inject_branch": "m5-inject",
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("docs/m5-exit/signoffs.json"),
        serde_json::json!([{"signoff_id": "so-leak", "note": SECRET_VERTEX}]).to_string(),
    )
    .unwrap();
    selected_vertex_profile_fixture(dir.path());
    let snapshot = dir.path().join("work-snapshot");
    fs::create_dir_all(&snapshot).unwrap();
    let run = run_m5_with(
        dir.path(),
        &["m5", "preflight"],
        &[("DOCKER_WORK_SNAPSHOT", snapshot.to_str().unwrap())],
    );
    assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
    assert_clean("stdout", &run.stdout);
    assert_clean("stderr", &run.stderr);

    let stdin_body = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
    assert_clean("host-facts-stdin", &stdin_body);
    let facts: serde_json::Value = serde_json::from_str(&stdin_body).unwrap();
    assert_eq!(
        facts["profile_key_shape_ok"].get("vertex"),
        Some(&serde_json::json!(true)),
        "形狀合格的 Vertex key 應只送布林 true: {facts}"
    );
    assert!(facts.get("vertex_api_key").is_none(), "{facts}");
    assert!(
        facts.get("branch_protection_signoffs").is_none(),
        "含 AIza 形狀的簽註檔不得送進 stdin: {facts}"
    );

    let work_files = files_under(&snapshot);
    assert!(
        work_files.iter().any(|path| path.ends_with("in/judgment")),
        "快照應含交付 HostFacts 當下的 host 暫存目錄: {work_files:?}"
    );
    assert_clean_files("host-work-dir", &work_files);
    let host_files: Vec<_> = files_under(&dir.path().join("host"))
        .into_iter()
        .filter(|path| path != &cred)
        .collect();
    assert_clean_files("host-root", &host_files);
    let evidence: Vec<_> = files_under(&dir.path().join("docs/m5-exit"))
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("preflight-"))
        })
        .collect();
    assert_eq!(evidence.len(), 1, "preflight 證據: {evidence:?}");
    assert_clean_files("evidence", &evidence);

    let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
    let gh_log = fs::read_to_string(dir.path().join("gh.log")).unwrap();
    assert_clean("docker-log", &docker_log);
    assert_clean("gh-log", &gh_log);
    assert!(!docker_log.contains("argv-leak"), "{docker_log}");
    assert!(!gh_log.contains("argv-leak"), "{gh_log}");
    assert!(
        !docker_log.contains("vertex-key"),
        "不得經 docker exec 讀容器內的 Vertex 憑證: {docker_log}"
    );
}

/// review7 #1：形狀不合格送 false、找不到憑證檔不送欄位；host 環境變數的 key 不轉送、不代替憑證檔。
#[test]
fn m5_pre4_vertex_key_shape_check_reports_bool_only() {
    for (label, content, expected) in [
        (
            "authorized_user ADC",
            Some(r#"{"type":"authorized_user","client_id":"x"}"#),
            Some(serde_json::json!(false)),
        ),
        ("空檔", Some(""), Some(serde_json::json!(false))),
        (
            "不合字元集",
            Some("bad key with spaces!"),
            Some(serde_json::json!(false)),
        ),
        ("缺憑證檔", None, Some(serde_json::json!(false))),
    ] {
        let dir = tempfile::tempdir().unwrap();
        if let Some(content) = content {
            let cred = dir.path().join("host/creds/pi/vertex-key");
            fs::create_dir_all(cred.parent().unwrap()).unwrap();
            fs::write(&cred, content).unwrap();
        }
        selected_vertex_profile_fixture(dir.path());
        let run = run_m5_with(
            dir.path(),
            &["m5", "preflight"],
            &[("GOOGLE_CLOUD_API_KEY", SECRET_VERTEX)],
        );
        assert_eq!(
            run.code, 3,
            "{label}: stdout={} stderr={}",
            run.stdout, run.stderr
        );
        let stdin_body = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
        assert_clean(label, &stdin_body);
        let facts: serde_json::Value = serde_json::from_str(&stdin_body).unwrap();
        assert_eq!(
            facts["profile_key_shape_ok"].get("vertex"),
            expected.as_ref(),
            "{label}: {facts}"
        );
        assert!(facts.get("vertex_api_key").is_none(), "{label}: {facts}");
        let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
        assert!(!docker_log.contains("vertex-key"), "{label}: {docker_log}");
    }
}

#[test]
fn m5_wp18_host_loads_optional_route_token_p90_values() {
    for (name, route_values, expected) in [
        (
            "present",
            Some(serde_json::json!({"pi:gemini-4-argon": 160})),
            Some(serde_json::json!({"pi:gemini-4-argon": 160})),
        ),
        ("missing", None, None),
        (
            "invalid",
            Some(serde_json::json!({
                "pi:gemini-4-argon": 0,
                "codex:gpt-6-luna": "bad"
            })),
            Some(serde_json::json!({
                "pi:gemini-4-argon": 0,
                "codex:gpt-6-luna": "bad"
            })),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("prj_pri/thala-model-eval/v1");
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(
            model_dir.join("summary.json"),
            serde_json::json!({
                "jobs_per_item_p90": 125,
                "tokens_per_job_p90": 80
            })
            .to_string(),
        )
        .unwrap();
        let mut p90 = serde_json::json!({
            "jobs_per_item_p90": 125,
            "tokens_per_job_p90": 80
        });
        if let Some(values) = route_values {
            p90["tokens_per_job_p90_by_route"] = values;
        }
        fs::write(model_dir.join("p90.json"), p90.to_string()).unwrap();

        let run = run_m5(dir.path(), &["m5", "preflight"]);
        assert_eq!(run.code, 3, "{name}: {} {}", run.stdout, run.stderr);
        let facts: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("docker.stdin")).unwrap()).unwrap();
        assert_eq!(
            facts.get("tokens_per_job_p90_by_route"),
            expected.as_ref(),
            "{name}: route-specific p90 should be forwarded unchanged for daemon validation: {facts}"
        );
        assert_eq!(facts["jobs_per_item_p90"], 125, "{name}");
        assert_eq!(facts["tokens_per_job_p90"], 80, "{name}");
    }
}

#[test]
fn m5_ctl_pair_run_is_dispatched_to_main() {
    // C-04：分派接到 thala_ctl_m5_pair_run；缺必要參數時由主體以用法錯誤退出 2，不再是「尚未實作」。
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "pair-run", "--issue", "1"]);
    assert_eq!(run.code, 2, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(!run.stdout.contains("尚未實作"), "{}", run.stdout);
    assert!(run.stdout.contains("--harness"), "{}", run.stdout);
    assert_clean("stdout", &run.stdout);
    assert_clean("stderr", &run.stderr);
}

#[test]
fn m5_ctl_egress_capture_forwards_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let run = run_m5(dir.path(), &["m5", "egress-capture", "status"]);
    assert_eq!(run.code, 0, "stdout={} stderr={}", run.stdout, run.stderr);
    assert!(run.stdout.contains("session="), "{}", run.stdout);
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
fn m5_ctl_watch_uses_30_second_default_interval() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(&bin.join("docker"), DOCKER_STUB);
    write_exe(&bin.join("gh"), GH_STUB);
    write_exe(&bin.join("crontab"), CRONTAB_STUB);
    write_exe(
        &bin.join("sleep"),
        "#!/usr/bin/env bash\nprintf '%s\\n' \"$1\" > \"$HOME/sleep-interval\"\nkill -TERM \"$PPID\"\n",
    );
    fs::create_dir_all(dir.path().join("docs/m5-exit")).unwrap();
    fs::create_dir_all(dir.path().join("host")).unwrap();
    let mut command = Command::new(ctl_path());
    command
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
        code == 0 || code == 124 || code == 143,
        "watch exit {code} stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let interval = fs::read_to_string(dir.path().join("sleep-interval")).unwrap_or_default();
    assert_eq!(
        interval.trim(),
        "30",
        "watch default interval must match spec §9.8: {interval}"
    );
}

#[test]
fn m5_pre_collector_rejects_random_wp_f_mentions() {
    let dir = tempfile::tempdir().unwrap();
    // git 前置命令要檢查退出碼，避免 commit 失敗時仍假設成功。
    for args in [
        &["init"][..],
        &["config", "user.email", "test@example.com"][..],
        &["config", "user.name", "test"][..],
        &[
            "commit",
            "--allow-empty",
            "-m",
            "docs: WP-F cleanup note without the flaky carryover merge",
        ][..],
    ] {
        let status = git_cmd(dir.path()).args(args).output().unwrap().status;
        assert!(status.success(), "git {args:?} failed");
    }

    // 隔離 env_clear，PATH 指向測試 bin 目錄並放回空輸出的 docker／gh stub
    // （同檔 run_m5 的做法），HOME 設為暫存目錄，避免 exec 進真實容器。
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(&bin.join("docker"), "#!/usr/bin/env bash\nexit 0\n");
    write_exe(&bin.join("gh"), "#!/usr/bin/env bash\nexit 0\n");

    let script = format!(
        r#"source "{}/thala-ctl.d/common.sh" 2>/dev/null || true
source "{}/thala-ctl.d/m5.sh"
thala_ctl_m5_check_flaky"#,
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container")
            .display(),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/container")
            .display(),
    );
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(&script)
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    isolate_git(&mut bash, dir.path());
    let output = bash.output().unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "false",
        "WP-F 字樣需要與 m5-flaky-carryover 合併提交建立關聯才可判為 true"
    );
}

fn git_ok(dir: &Path, args: &[&str]) {
    let output = git_cmd(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_init_repo(dir: &Path) {
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "test@example.com"]);
    git_ok(dir, &["config", "user.name", "test"]);
}

/// 以 `--no-ff` 在目前分支建立一個主旨為 `subject` 的真 merge commit（內文可選）。
fn git_merge_commit(dir: &Path, subject: &str, body: Option<&str>) {
    let out = git_cmd(dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .unwrap();
    let base = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let side = format!("side-{}", subject.len());
    git_ok(dir, &["checkout", "-q", "-b", &side]);
    git_ok(dir, &["commit", "--allow-empty", "-q", "-m", "side work"]);
    git_ok(dir, &["checkout", "-q", &base]);
    let mut args = vec!["merge", "--no-ff", "-q", "-m", subject];
    if let Some(body) = body {
        args.extend(["-m", body]);
    }
    args.push(&side);
    git_ok(dir, &args);
}

const FLAKY_SUBJECT: &str = "merge: wt/m5-core/m5-flaky-carryover（WP-F 不穩定測試定根因）";

/// 在暫存目錄跑 `thala_ctl_m5_check_flaky`；docker stub 以 `docker_body` 決定 exec 行為。
fn run_check_flaky(dir: &Path, docker_body: &str) -> String {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(&bin.join("docker"), docker_body);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container");
    let script = format!(
        "source \"{0}/thala-ctl.d/common.sh\" 2>/dev/null || true\nsource \"{0}/thala-ctl.d/m5.sh\"\nthala_ctl_m5_check_flaky",
        root.display()
    );
    let mut bash = Command::new("bash");
    bash.arg("-c")
        .arg(&script)
        .current_dir(dir)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    isolate_git(&mut bash, dir);
    let output = bash.output().unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn m5_check_flaky_true_when_wp_f_merge_is_deep_ancestor_of_head() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    git_merge_commit(dir.path(), FLAKY_SUBJECT, None);
    // 真實形狀：WP-F merge 之後還有超過 500 個 commit（舊實作只看最近 500 個會誤判 false）。
    let mut parent = String::from_utf8(
        git_cmd(dir.path())
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    let tree = String::from_utf8(
        git_cmd(dir.path())
            .args(["rev-parse", "HEAD^{tree}"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    for n in 0..600 {
        let out = git_cmd(dir.path())
            .args(["commit-tree", &tree, "-p", &parent, "-m", &format!("c{n}")])
            .output()
            .unwrap();
        assert!(out.status.success());
        parent = String::from_utf8(out.stdout).unwrap().trim().to_string();
    }
    git_ok(dir.path(), &["reset", "-q", "--hard", &parent]);
    assert_eq!(
        run_check_flaky(dir.path(), "#!/usr/bin/env bash\nexit 0\n"),
        "true",
        "WP-F merge 在 HEAD 祖先鏈（深於 500）上應為 true"
    );
}

#[test]
fn m5_check_flaky_false_when_wp_f_merge_only_on_other_branch() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    git_ok(dir.path(), &["checkout", "-q", "-b", "other"]);
    git_merge_commit(dir.path(), FLAKY_SUBJECT, None);
    git_ok(dir.path(), &["checkout", "-q", "main"]);
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: main only"],
    );
    assert_eq!(
        run_check_flaky(dir.path(), "#!/usr/bin/env bash\nexit 0\n"),
        "false",
        "WP-F merge 只在別的分支、不在 HEAD 祖先時應為 false（docker exec 成功但無輸出亦同）"
    );
}

#[test]
fn m5_check_flaky_false_when_only_body_mentions_wp_f_merge() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    // 普通提交：內文同時提及兩個名稱，主旨無關。
    git_ok(
        dir.path(),
        &[
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "docs: unrelated note",
            "-m",
            "待合併 m5-flaky-carryover（WP-F）",
        ],
    );
    // merge commit：主旨無關、內文提及。
    git_merge_commit(
        dir.path(),
        "merge: wt/m5-core/other",
        Some("待合併 m5-flaky-carryover（WP-F）"),
    );
    // 主旨相符但不是 merge commit。
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", FLAKY_SUBJECT],
    );
    assert_eq!(
        run_check_flaky(dir.path(), "#!/usr/bin/env bash\nexit 0\n"),
        "false",
        "只有內文提及或非 merge commit 時不得判定 WP-F 已合併"
    );
}

#[test]
fn m5_check_flaky_container_branch_uses_output_not_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    let merged = "#!/usr/bin/env bash\n[[ \"$1\" == exec ]] && printf '%s\\n' merged\nexit 0\n";
    assert_eq!(run_check_flaky(dir.path(), merged), "true");
    let not_merged = "#!/usr/bin/env bash\nexit 0\n";
    assert_eq!(run_check_flaky(dir.path(), not_merged), "false");
}

#[test]
fn m5_check_flaky_container_fallback_uses_managed_repo_for_both_git_commands() {
    let dir = tempfile::tempdir().unwrap();
    git_init_repo(dir.path());
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    let docker = r##"#!/usr/bin/env bash
command="$*"
if [[ "$command" == *'managed_repo="$1"'* &&
      "$command" == *'git -C "$managed_repo" log'* &&
      "$command" == *'git -C "$managed_repo" merge-base'* &&
      "$command" == *'/git/repo'* ]]; then
  printf '%s\n' merged
fi
exit 0
"##;
    assert_eq!(
        run_check_flaky(dir.path(), docker),
        "true",
        "容器備援的 log 與 merge-base 必須共用 /git/repo 受管 repo 變數"
    );
}

#[test]
fn m5_pre_collector_detects_flaky_and_judgment_sources() {
    // 成功路徑：git 含 WP-F commit，且 host 有合法形狀的 JEV 金鑰
    let dir = tempfile::tempdir().unwrap();
    git_cmd(dir.path()).args(["init"]).output().unwrap();
    git_cmd(dir.path())
        .args(["config", "user.email", "test@example.com"])
        .output()
        .unwrap();
    git_cmd(dir.path())
        .args(["config", "user.name", "test"])
        .output()
        .unwrap();
    git_ok(
        dir.path(),
        &["commit", "--allow-empty", "-q", "-m", "chore: base"],
    );
    git_merge_commit(dir.path(), FLAKY_SUBJECT, None);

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
    git_cmd(fail_dir.path()).args(["init"]).output().unwrap();
    git_cmd(fail_dir.path())
        .args(["config", "user.email", "test@example.com"])
        .output()
        .unwrap();
    git_cmd(fail_dir.path())
        .args(["config", "user.name", "test"])
        .output()
        .unwrap();
    git_cmd(fail_dir.path())
        .args(["commit", "--allow-empty", "-m", "chore: regular commit"])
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

#[test]
fn m5_preflight_forwards_judgment_host_facts_and_jev_upstream_addrs() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let egress = dir.path().join("host/audit/egress/rc.jsonl");
    fs::create_dir_all(egress.parent().unwrap()).unwrap();
    fs::write(
        &egress,
        [
            serde_json::json!({
                "observed_unix_ms": now_ms,
                "sni": "api.typesafe.ai",
                "remote_addr": "203.0.113.8:443"
            }),
            serde_json::json!({
                "observed_unix_ms": now_ms,
                "sni": "api.example.invalid",
                "remote_addr": "203.0.113.9:443"
            }),
            serde_json::json!({
                "observed_unix_ms": now_ms,
                "sni": "api.typesafe.ai",
                "remote_addr": "[2001:db8::8]:443"
            }),
            serde_json::json!({
                "observed_unix_ms": now_ms - 25 * 60 * 60 * 1000,
                "sni": "api.typesafe.ai",
                "remote_addr": "203.0.113.10:443"
            }),
        ]
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n"),
    )
    .unwrap();
    let raw = serde_json::json!({
        "judgment_endpoint_strict": true,
        "judgment_uid_present": true,
        "judgment_proxy_uid_present": false,
        "judgment_proxy_running": true
    })
    .to_string();

    let run = run_m5_with(
        dir.path(),
        &["m5", "preflight"],
        &[("DOCKER_JUDGMENT_FACTS", &raw)],
    );
    assert_eq!(run.code, 3, "stdout={} stderr={}", run.stdout, run.stderr);
    let stdin = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
    let facts: serde_json::Value = serde_json::from_str(&stdin).unwrap();
    let docker_log = fs::read_to_string(dir.path().join("docker.log")).unwrap();
    assert!(
        docker_log.contains("WP18_JUDGMENT_HOST_FACTS"),
        "{docker_log}"
    );
    for expected in [
        "judgment_providers",
        "endpoint_url",
        "getpwuid(uid)",
        "23013",
        "23014",
        "/proc/net/tcp",
        "39443",
    ] {
        assert!(
            docker_log.contains(expected),
            "missing {expected}: {docker_log}"
        );
    }
    assert_eq!(
        facts.get("judgment_endpoint_strict"),
        Some(&serde_json::json!(true)),
        "{facts}"
    );
    assert_eq!(
        facts.get("judgment_uid_present"),
        Some(&serde_json::json!(true)),
        "{facts}"
    );
    assert_eq!(
        facts.get("judgment_proxy_uid_present"),
        Some(&serde_json::json!(false)),
        "{facts}"
    );
    assert_eq!(
        facts.get("judgment_proxy_running"),
        Some(&serde_json::json!(true)),
        "{facts}"
    );
    assert_eq!(
        facts["judgment_upstream_addrs"],
        serde_json::json!(["203.0.113.8:443", "[2001:db8::8]:443"]),
        "only JEV SNI addresses should be forwarded: {facts}"
    );
}

#[test]
fn m5_preflight_omits_missing_judgment_facts_and_keeps_empty_upstreams() {
    for field in [
        "judgment_endpoint_strict",
        "judgment_uid_present",
        "judgment_proxy_uid_present",
        "judgment_proxy_running",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = serde_json::json!({
            "judgment_endpoint_strict": true,
            "judgment_uid_present": true,
            "judgment_proxy_uid_present": true,
            "judgment_proxy_running": true
        });
        raw.as_object_mut().unwrap().remove(field);
        let raw = raw.to_string();
        let run = run_m5_with(
            dir.path(),
            &["m5", "preflight"],
            &[("DOCKER_JUDGMENT_FACTS", &raw)],
        );
        assert_eq!(run.code, 3, "{field}: {} {}", run.stdout, run.stderr);
        let stdin = fs::read_to_string(dir.path().join("docker.stdin")).unwrap();
        let facts: serde_json::Value = serde_json::from_str(&stdin).unwrap();
        assert!(
            facts.get(field).is_none(),
            "missing {field} must stay absent: {facts}"
        );
        assert_eq!(
            facts["judgment_upstream_addrs"],
            serde_json::json!([]),
            "{facts}"
        );
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

struct WatchOut {
    code: i32,
    stdout: String,
    stderr: String,
    docker_log: String,
    watch_body: String,
}

fn write_drain_config(dir: &Path) -> PathBuf {
    let root = dir.to_string_lossy();
    let database = dir.join("state.sqlite");
    thala_store::connection::open_path(&database)
        .unwrap_or_else(|error| panic!("建立 drain 狀態庫失敗：{error}"));
    let config = serde_json::json!({
        "paths": {
            "state_dir": root,
            "state_db": database,
            "runtime_root": root,
            "worktree_root": root,
            "isolation_root": root,
            "job_home_root": root,
            "skill_mount_root": root,
            "skills_root": root,
            "skill_cache_root": root,
            "credential_source_home": root,
            "monitor_endpoint": root
        },
        "repo_dir": root,
        "harness_tables": [],
        "persona_uids": {},
        "core_uid": null,
        "same_uid_execution_enabled": false,
        "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {},
        "gate_timeout_secs": 1,
        "straggler_grace_secs": 1,
        "kill_grace_secs": 1,
        "retention_secs": 1,
        "tick_interval_ms": 10,
        "worktree_capacity": 1,
        "job_git_identity": ["CLI Test", "cli-test@example.invalid"],
        "powershell_bin": "pwsh",
        "inherited_env": {},
        "toolchain_executables": {}
    });
    let config_path = dir.join("drain-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    config_path
}

fn host_disk_blocks_dispatch(database: &Path) -> bool {
    let connection = thala_store::connection::open_path(database).unwrap();
    let gates = thala_store::facts::load_dispatch_gates(&connection).unwrap();
    let host_disk_open = gates.iter().any(|gate| {
        gate.reason == thala_domain::release::DispatchGateReason::HostDiskLow
            && gate.closed_seq.is_none()
    });
    let blocked = !thala_daemon::gates::dispatch_open(&connection).unwrap();
    host_disk_open && blocked
}

fn run_watch(dir: &Path, free_bytes: &str, extra: &[(&str, &str)]) -> WatchOut {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_exe(&bin.join("docker"), DOCKER_STUB);
    write_exe(&bin.join("gh"), GH_STUB);
    write_exe(&bin.join("crontab"), CRONTAB_STUB);
    let host = dir.join("host");
    fs::create_dir_all(&host).unwrap();
    fs::create_dir_all(dir.join("docs/m5-exit")).unwrap();
    let mut command = Command::new("timeout");
    command
        .args(["--signal=TERM", "5"])
        .arg(ctl_path())
        .args(["m5", "watch"])
        .current_dir(dir)
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", dir)
        .env("THALA_HOST_ROOT", &host)
        .env("THALA_IMAGE", "thala-test:local")
        .env("THALA_CONTAINER", "thala-runtime")
        .env("THALA_HOST_DISK_PATHS", "/var/lib/docker")
        .env("THALA_TEST_FREE_BYTES", free_bytes)
        .env("GH_TOKEN", SECRET_GHP)
        .env("GITHUB_TOKEN", SECRET_PAT)
        .env("DOCKER_LOG", dir.join("docker-watch.log"))
        .env("DOCKER_STDIN", dir.join("docker-watch.stdin"))
        .env("GH_LOG", dir.join("gh-watch.log"))
        .env("SECRET_SK", SECRET_SK)
        .env("SECRET_GHP", SECRET_GHP);
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let docker_log = fs::read_to_string(dir.join("docker-watch.log")).unwrap_or_default();
    let watch_body = fs::read_to_string(dir.join("docs/m5-exit/watch.jsonl")).unwrap_or_default();
    assert_clean("watch-stdout", &stdout);
    assert_clean("watch-stderr", &stderr);
    assert_clean("watch-jsonl", &watch_body);
    assert_clean("watch-docker", &docker_log);
    WatchOut {
        code: output.status.code().unwrap_or(99),
        stdout,
        stderr,
        docker_log,
        watch_body,
    }
}

// 審查 #7b：真實 watch 迴圈每輪以 stdin 傳送 host 樣本；只替代等待與 Docker。
#[test]
fn m5_ctl_watch_reports_updated_control_samples_each_iteration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let control = root.join("docs/m5-exit/control-group");
    fs::create_dir_all(control.join("raw")).unwrap();
    let mut sample = serde_json::json!({
        "pair": {"repo": "hamanpaul/paulsha-thala", "issue": "1"},
        "arm": "direct_subagent",
        "agent_model": {"harness": "pi", "model": "gemini-4-argon"},
        "reviewer": {"harness": "claude", "model": "claude-haiku-5-5"},
        "usage_source": "harness_events", "raw_usage_digest": "ab".repeat(32),
        "size_bucket": "s", "harness_version": "1", "image_id": "img",
        "base_commit": "a".repeat(40), "started_unix": 1, "finished_unix": 2,
        "input_tokens": 8_000_000, "output_tokens": 0,
        "cache_read_tokens": 0, "cache_write_tokens": 0, "requests": 0,
        "first_review_passed": true, "mergeable": true,
        "integration_gate_passed": true, "scratch_merged": true,
        "regression_found": null, "rework_rounds": 0, "interventions": 0,
        "load_avg_start_milli": 0, "notes": ""
    });
    // 驗證 fixture 是完整既有契約，避免傳輸測試只靠接受任意資料的 stub。
    serde_json::from_value::<thala_domain::measurement::ControlSampleRecord>(sample.clone())
        .unwrap();
    fs::write(
        control.join("pair.json"),
        serde_json::to_vec(&sample).unwrap(),
    )
    .unwrap();
    fs::write(control.join("raw/events.jsonl"), "not a sample").unwrap();
    sample["input_tokens"] = serde_json::json!(10_000_000);
    fs::write(
        root.join("next-control.json"),
        serde_json::to_vec(&sample).unwrap(),
    )
    .unwrap();
    write_exe(
        &bin.join("sleep"),
        r#"#!/usr/bin/env bash
if [[ ! -e "$HOME/first-watch" ]]; then
  for ((n=0;n<300;n++)); do [[ -s "$HOME/docs/m5-exit/watch.jsonl" ]] && break; /bin/sleep 0.01; done
  /bin/sleep 0.1
  touch "$HOME/first-watch"
  cp "$HOME/next-control.json" "$HOME/docs/m5-exit/control-group/pair.json"
else
  for ((n=0;n<300;n++)); do [[ $(wc -l < "$HOME/docs/m5-exit/watch.jsonl") -ge 2 ]] && break; /bin/sleep 0.01; done
  kill -TERM "$PPID"
fi
"#,
    );
    let run = run_watch(root, "200000000000", &[]);
    assert_eq!(run.code, 0, "{} {}", run.stdout, run.stderr);
    let reports = fs::read_to_string(root.join("docker-watch.stdin.jsonl")).unwrap_or_default();
    let reports: Vec<serde_json::Value> = reports
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].as_array().unwrap().len(), 1);
    assert_eq!(reports[0][0]["input_tokens"], 8_000_000);
    assert_eq!(reports[1], serde_json::json!([sample]));
    assert_eq!(run.watch_body.lines().count(), 2);
    for row in run.watch_body.lines() {
        let row: serde_json::Value = serde_json::from_str(row).unwrap();
        assert!(row["envelope"]
            .as_str()
            .unwrap()
            .contains("condition=within"));
    }
}

// 缺目錄／讀取失敗不得偽裝成成功的空回報，延後 daemon 的逾時關閘。
#[test]
fn m5_ctl_watch_reports_empty_directory_but_invalid_input_on_collection_failure() {
    for case in ["empty", "missing", "malformed"] {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        write_exe(
            &bin.join("sleep"),
            "#!/usr/bin/env bash\nfor ((n=0;n<300;n++)); do [[ -s \"$HOME/docs/m5-exit/watch.jsonl\" ]] && break; /bin/sleep 0.01; done\nkill -TERM \"$PPID\"\n",
        );
        let control = dir.path().join("docs/m5-exit/control-group");
        if case != "missing" {
            fs::create_dir_all(&control).unwrap();
        }
        if case == "malformed" {
            fs::write(control.join("pair.json"), "{invalid").unwrap();
        }
        let run = run_watch(dir.path(), "200000000000", &[]);
        assert_eq!(run.code, 0, "{case}: {} {}", run.stdout, run.stderr);
        let input = fs::read_to_string(dir.path().join("docker-watch.stdin")).unwrap_or_default();
        assert!(!input.is_empty(), "{case}: watch 必須送出 stdin");
        let input: serde_json::Value = serde_json::from_str(&input).unwrap();
        assert_eq!(
            input,
            if case == "empty" {
                serde_json::json!([])
            } else {
                serde_json::Value::Null
            },
            "{case}"
        );
    }
}

// §9.8：D 槽 <100 GiB 必須走既有 disk-guard 開 HostDiskLow。拿掉閘門後派工仍開放，此測試變紅。
#[test]
fn m5_ctl_watch_low_disk_opens_host_disk_gate_and_blocks_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let config = write_drain_config(dir.path());
    let database = dir.path().join("state.sqlite");
    assert!(
        !host_disk_blocks_dispatch(&database),
        "開閘前派工必須仍開放"
    );
    let low = (100 * GIB - 1).to_string();
    let run = run_watch(
        dir.path(),
        &low,
        &[
            ("DOCKER_RUNNING", "true"),
            ("THALA_BIN", env!("CARGO_BIN_EXE_thala")),
            ("THALA_DRAIN_CONFIG", config.to_str().unwrap()),
        ],
    );
    assert_eq!(
        run.code, 124,
        "低磁碟成功關閘後持續監看，僅由測試 deadline 結束\nstdout={}\nstderr={}\nlog={}",
        run.stdout, run.stderr, run.docker_log
    );
    assert!(
        (run.stdout.contains("REFUSED host 磁碟低於門檻")
            || run.stderr.contains("REFUSED host 磁碟低於門檻")),
        "stdout={} stderr={} log={}",
        run.stdout,
        run.stderr,
        run.docker_log
    );
    assert!(
        run.stdout.contains("WARN disk handoff") || run.stderr.contains("WARN disk handoff"),
        "stdout={} stderr={}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.docker_log.contains("drain --reason host-disk"),
        "必須呼叫既有 HostDiskLow 路徑：{}",
        run.docker_log
    );
    assert!(
        run.watch_body.contains("\"disk_warn\":\"handoff\""),
        "{}",
        run.watch_body
    );
    assert_eq!(
        run.watch_body.lines().count(),
        1,
        "30 秒週期在本次 5 秒 deadline 只採樣一次：{}",
        run.watch_body
    );
    assert!(
        host_disk_blocks_dispatch(&database),
        "HostDiskLow 開啟後 dispatch_open 必須為 false，實際派工要被擋下"
    );
    assert!(dir.path().join("host/audit/watch-heartbeat").is_file());
}

// drain 成功但閘門沒開（disk-guard 會吞掉失敗）時，不得當成 handoff 繼續巡檢。
#[test]
fn m5_ctl_watch_low_disk_without_open_gate_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let _config = write_drain_config(dir.path());
    let database = dir.path().join("state.sqlite");
    let low = (100 * GIB - 1).to_string();
    let run = run_watch(
        dir.path(),
        &low,
        &[("DOCKER_RUNNING", "true"), ("DOCKER_DRAIN_NO_GATE", "1")],
    );
    assert_eq!(
        run.code, 4,
        "閘門沒開必須 FAILED 並停止\nstdout={}\nstderr={}\nlog={}",
        run.stdout, run.stderr, run.docker_log
    );
    assert!(
        (run.stdout.contains("HostDiskLow 未開啟，派工未阻擋")
            || run.stderr.contains("HostDiskLow 未開啟，派工未阻擋")),
        "{}",
        run.stdout
    );
    assert!(
        !host_disk_blocks_dispatch(&database),
        "失敗路徑不得假裝派工已被阻擋"
    );
}

#[test]
fn m5_ctl_watch_low_disk_drain_failure_stops() {
    let dir = tempfile::tempdir().unwrap();
    let low = (100 * GIB - 1).to_string();
    let run = run_watch(
        dir.path(),
        &low,
        &[("DOCKER_RUNNING", "true"), ("DOCKER_DRAIN_FAIL", "1")],
    );
    assert_eq!(
        run.code, 4,
        "drain 失敗必須 FAILED 並停止\nstdout={}\nstderr={}\nlog={}",
        run.stdout, run.stderr, run.docker_log
    );
    assert!(
        (run.stdout.contains("無法開啟 HostDiskLow")
            || run.stderr.contains("無法開啟 HostDiskLow")),
        "{}",
        run.stdout
    );
    assert!(
        run.docker_log.contains("drain --reason host-disk"),
        "{}",
        run.docker_log
    );
}

#[test]
fn m5_ctl_watch_low_disk_without_container_stops() {
    let dir = tempfile::tempdir().unwrap();
    let low = (100 * GIB - 1).to_string();
    let run = run_watch(dir.path(), &low, &[("DOCKER_RUNNING", "false")]);
    assert_eq!(
        run.code, 4,
        "容器未運行必須停止，不得只印警告\nstdout={}\nstderr={}",
        run.stdout, run.stderr
    );
    assert!(
        (run.stdout.contains("容器未運行") || run.stderr.contains("容器未運行")),
        "{}",
        run.stdout
    );
    assert!(
        !run.docker_log.contains("drain --reason host-disk"),
        "{}",
        run.docker_log
    );
}

// 恰好 100 GiB 不到停工線：只 WARN，不開 HostDiskLow，巡檢繼續。
#[test]
fn m5_ctl_watch_disk_warn_does_not_open_host_disk_gate() {
    let dir = tempfile::tempdir().unwrap();
    let warn = (100 * GIB).to_string();
    let run = run_watch(dir.path(), &warn, &[("DOCKER_RUNNING", "true")]);
    assert!(
        run.code == 0 || run.code == 124 || run.code == 143,
        "警告帶應繼續巡檢直到 timeout，code={}\nstdout={}\nstderr={}",
        run.code,
        run.stdout,
        run.stderr
    );
    assert!(
        run.watch_body.contains("\"disk_warn\":\"disk\""),
        "{}",
        run.watch_body
    );
    assert!(!run.watch_body.contains("handoff"), "{}", run.watch_body);
    assert!(
        !run.docker_log.contains("drain --reason host-disk"),
        "未低於 100 GiB 不得開 HostDiskLow：{}",
        run.docker_log
    );
    assert!(
        !run.stdout.contains("REFUSED host 磁碟低於門檻"),
        "{}",
        run.stdout
    );
}

#[test]
fn f_f10_host_driver_data_contract() {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/tests/r105_f10.py");
    let output = std::process::Command::new("python3")
        .arg(script)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
