//! 驗證 GitHub Actions `linux` 工作的 `root-mode uid tests` 步驟在執行 root-mode 測試前，
//! 會把同一次 `cargo test --no-run` 建出的 `thala-isolation-probe` 安裝到正式常數
//! `PROBE_BINARY`（`/opt/thala/bin/thala-isolation-probe`），且不改動容器內的產品路徑、
//! workflow 結構與 policy pin。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonicalize repo root")
}

/// 從 `crates/thala-daemon/src/isolation_run.rs` 擷取 `PROBE_BINARY` 常數值。
fn extract_probe_binary_const(isolation_run_src: &str) -> String {
    for line in isolation_run_src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub(crate) const PROBE_BINARY: &str = \"") {
            if let Some(value) = rest.strip_suffix("\";") {
                return value.to_string();
            }
        }
    }
    panic!("找不到 isolation_run.rs 中的 PROBE_BINARY 常數定義");
}

/// 簡易擷取 `.github/workflows/tests.yml` 中 `jobs.<job>` 下指定步驟的屬性與 `run:` 腳本。
struct WorkflowStep {
    if_expr: Option<String>,
    shell: Option<String>,
    run_script: String,
}

fn extract_linux_step(workflow_yaml: &str, target_step_name: &str) -> WorkflowStep {
    let lines: Vec<&str> = workflow_yaml.lines().collect();
    let mut in_linux = false;
    let mut idx = 0;
    while idx < lines.len() {
        let line = lines[idx];
        if line == "  linux:" {
            in_linux = true;
            idx += 1;
            continue;
        }
        if in_linux && line.starts_with("  ") && !line.starts_with("   ") && line.ends_with(':') {
            break;
        }
        if in_linux && line == format!("      - name: {target_step_name}") {
            idx += 1;
            let mut if_expr = None;
            let mut shell = None;
            let mut run_lines = Vec::new();
            while idx < lines.len() {
                let cur = lines[idx];
                if cur.starts_with("      - name:")
                    || (cur.starts_with("  ") && !cur.starts_with("   ") && cur.ends_with(':'))
                {
                    break;
                }
                if let Some(rest) = cur.strip_prefix("        if:") {
                    if_expr = Some(rest.trim().to_string());
                } else if let Some(rest) = cur.strip_prefix("        shell:") {
                    shell = Some(rest.trim().to_string());
                } else if cur == "        run: |" {
                    idx += 1;
                    while idx < lines.len() {
                        let body = lines[idx];
                        if body.is_empty() {
                            run_lines.push(String::new());
                            idx += 1;
                        } else if let Some(stripped) = body.strip_prefix("          ") {
                            run_lines.push(stripped.to_string());
                            idx += 1;
                        } else {
                            break;
                        }
                    }
                    continue;
                }
                idx += 1;
            }
            return WorkflowStep {
                if_expr,
                shell,
                run_script: run_lines.join("\n"),
            };
        }
        idx += 1;
    }
    panic!("tests.yml 的 linux 工作找不到步驟：{target_step_name}");
}

/// 驗證 `root-mode uid tests` 的 `run:` 腳本是否：
/// 1. 以單次 `cargo test -p thala-daemon --features test-support --no-run --message-format=json`
///    輸出 artifacts JSONL；
/// 2. 從同一個 artifacts JSONL 擷取 `thala-isolation-probe` 的非 test 二進位（`profile.test == false`）；
/// 3. 驗證 `probe_exe` 存在且可執行；
/// 4. 以 `root:root` `0755` 建立 `/opt/thala/bin`，並以 `root:root` `0555` 把 `$probe_exe` 安裝至
///    `probe_binary_path`（且檢查安裝指令失敗時立即退出）；
/// 5. 上述流程都在執行任何 root-mode 測試（`uid_exe`、`cred_grant_exe` 等）之前完成。
fn verify_root_mode_probe_setup(run_script: &str, probe_binary_path: &str) -> Result<(), String> {
    let probe_dir = probe_binary_path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty())
        .ok_or_else(|| format!("探針路徑缺少父目錄：{probe_binary_path}"))?;

    let mut build_line = None;
    let mut artifacts_path: Option<String> = None;
    let mut probe_extract_line = None;
    let mut probe_check_line = None;
    let mut install_dir_line = None;
    let mut install_probe_line = None;
    let mut first_test_exec_line = None;

    for (idx, raw) in run_script.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if build_line.is_none()
            && line.contains(
                "cargo test -p thala-daemon --features test-support --no-run --message-format=json",
            )
        {
            build_line = Some(idx);
            if let Some((_, rhs)) = line.split_once("> ") {
                let candidate = rhs
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(';');
                if !candidate.is_empty() {
                    artifacts_path = Some(candidate.to_string());
                }
            }
        }
        if probe_extract_line.is_none() && line.starts_with("probe_exe=") {
            let expected_artifacts = artifacts_path.as_deref().ok_or_else(|| {
                "找不到 cargo test --no-run 寫出的 artifacts JSONL 路徑".to_string()
            })?;
            if !line.contains(expected_artifacts) {
                return Err(format!(
                    "probe_exe 未讀取同一次建置產出的 {expected_artifacts}：{line}"
                ));
            }
            for required_token in [
                r#".reason == "compiler-artifact""#,
                r#".target.name == "thala-isolation-probe""#,
                r#".target.kind | index("bin")"#,
                ".profile.test == false",
                ".executable != null",
            ] {
                if !line.contains(required_token) {
                    return Err(format!(
                        "probe_exe 的 jq 篩選條件缺少 {required_token}：{line}"
                    ));
                }
            }
            probe_extract_line = Some(idx);
        }
        if probe_check_line.is_none()
            && line.contains(r#"-z "$probe_exe""#)
            && line.contains(r#"! -x "$probe_exe""#)
        {
            probe_check_line = Some(idx);
        }
        if install_dir_line.is_none()
            && line.contains("sudo install -d")
            && line.contains("-o root")
            && line.contains("-g root")
            && line.contains("-m 0755")
            && line.contains(probe_dir)
        {
            install_dir_line = Some(idx);
        }
        if install_probe_line.is_none()
            && line.contains("sudo install")
            && line.contains("-o root")
            && line.contains("-g root")
            && line.contains("-m 0555")
            && line.contains(r#""$probe_exe""#)
            && line.contains(probe_binary_path)
        {
            if !line.contains("if !") && !line.contains("|| exit") {
                return Err(format!(
                    "set -uo pipefail 下未檢查安裝探針的失敗結束碼：{line}"
                ));
            }
            install_probe_line = Some(idx);
        }
        if first_test_exec_line.is_none()
            && line.contains("sudo env")
            && (line.contains(r#""$uid_exe""#) || line.contains(r#""$cred_grant_exe""#))
        {
            first_test_exec_line = Some(idx);
        }
    }

    let build_idx = build_line.ok_or_else(|| "缺少 cargo test --no-run 建置指令".to_string())?;
    let extract_idx =
        probe_extract_line.ok_or_else(|| "缺少從同一次建置擷取 probe_exe 的指令".to_string())?;
    let check_idx =
        probe_check_line.ok_or_else(|| "缺少驗證 probe_exe 存在且可執行的檢查".to_string())?;
    let dir_idx =
        install_dir_line.ok_or_else(|| format!("缺少以 root:root 0755 建立 {probe_dir} 的指令"))?;
    let install_idx = install_probe_line.ok_or_else(|| {
        format!("缺少以 root:root 0555 安裝 $probe_exe 到 {probe_binary_path} 的指令")
    })?;
    let exec_idx = first_test_exec_line
        .ok_or_else(|| "找不到以 sudo 執行 uid_exe／cred_grant_exe 的行".to_string())?;

    if !(build_idx < extract_idx
        && extract_idx < check_idx
        && check_idx < dir_idx
        && dir_idx <= install_idx
        && install_idx < exec_idx)
    {
        return Err(format!(
            "探針建置／擷取／檢查／安裝／執行順序錯誤：build={build_idx}, extract={extract_idx}, check={check_idx}, dir={dir_idx}, install={install_idx}, exec={exec_idx}"
        ));
    }

    Ok(())
}

#[test]
fn root_mode_step_installs_same_build_isolation_probe_before_uid_tests() {
    let root = repo_root();
    let isolation_run =
        std::fs::read_to_string(root.join("crates/thala-daemon/src/isolation_run.rs"))
            .expect("read isolation_run.rs");
    let probe_binary = extract_probe_binary_const(&isolation_run);
    assert_eq!(
        probe_binary, "/opt/thala/bin/thala-isolation-probe",
        "容器內正式探針路徑 PROBE_BINARY 必須維持 /opt/thala/bin/thala-isolation-probe"
    );
    assert!(
        isolation_run.contains("(probe_binary_for(program_root), true)"),
        "正式路徑 configured_probe_binary 必須持續由 program_root 推導（預設即容器路徑）並降權"
    );

    let workflow = std::fs::read_to_string(root.join(".github/workflows/tests.yml"))
        .expect("read .github/workflows/tests.yml");
    let step = extract_linux_step(&workflow, "root-mode uid tests");
    assert_eq!(step.if_expr.as_deref(), Some("${{ !cancelled() }}"));
    assert_eq!(step.shell.as_deref(), Some("bash"));

    verify_root_mode_probe_setup(&step.run_script, &probe_binary)
        .expect("tests.yml 的 root-mode uid tests 必須在執行 uid 測試前安裝同一次建置的隔離探針");
}

#[test]
fn validator_rejects_missing_probe_stale_build_or_wrong_order() {
    let probe_binary = "/opt/thala/bin/thala-isolation-probe";

    // 反例 1：原本缺少探針安裝的腳本必須失敗
    let missing_probe = r#"
if ! cargo test -p thala-daemon --features test-support --no-run --message-format=json 2>cargo-test-build.stderr > /tmp/thala-test-artifacts.jsonl; then
  exit 1
fi
timeout --kill-after=30 900 sudo env -u SUDO_UID "$uid_exe" --ignored
"#;
    assert!(verify_root_mode_probe_setup(missing_probe, probe_binary).is_err());

    // 反例 2：probe_exe 讀到不同的 artifacts 檔（非同一次建置）必須失敗
    let wrong_artifacts = r#"
if ! cargo test -p thala-daemon --features test-support --no-run --message-format=json 2>cargo-test-build.stderr > /tmp/thala-test-artifacts.jsonl; then
  exit 1
fi
probe_exe="$(jq -rs '[.[] | select(.reason == "compiler-artifact" and .target.name == "thala-isolation-probe" and (.target.kind | index("bin")) and .profile.test == false and .executable != null) | .executable] | first // empty' /tmp/other.jsonl)"
if [[ -z "$probe_exe" || ! -x "$probe_exe" ]]; then exit 1; fi
if ! sudo install -d -o root -g root -m 0755 /opt/thala /opt/thala/bin || ! sudo install -o root -g root -m 0555 "$probe_exe" /opt/thala/bin/thala-isolation-probe; then exit 1; fi
timeout --kill-after=30 900 sudo env -u SUDO_UID "$uid_exe" --ignored
"#;
    assert!(verify_root_mode_probe_setup(wrong_artifacts, probe_binary).is_err());

    // 反例 3：漏掉 .profile.test == false（可能抓到 deps 單元測試執行檔）必須失敗
    let missing_non_test_filter = r#"
if ! cargo test -p thala-daemon --features test-support --no-run --message-format=json 2>cargo-test-build.stderr > /tmp/thala-test-artifacts.jsonl; then
  exit 1
fi
probe_exe="$(jq -rs '[.[] | select(.reason == "compiler-artifact" and .target.name == "thala-isolation-probe" and (.target.kind | index("bin")) and .executable != null) | .executable] | first // empty' /tmp/thala-test-artifacts.jsonl)"
if [[ -z "$probe_exe" || ! -x "$probe_exe" ]]; then exit 1; fi
if ! sudo install -d -o root -g root -m 0755 /opt/thala /opt/thala/bin || ! sudo install -o root -g root -m 0555 "$probe_exe" /opt/thala/bin/thala-isolation-probe; then exit 1; fi
timeout --kill-after=30 900 sudo env -u SUDO_UID "$uid_exe" --ignored
"#;
    assert!(verify_root_mode_probe_setup(missing_non_test_filter, probe_binary).is_err());

    // 反例 4：安裝在執行 uid_exe 之後必須失敗
    let installed_too_late = r#"
if ! cargo test -p thala-daemon --features test-support --no-run --message-format=json 2>cargo-test-build.stderr > /tmp/thala-test-artifacts.jsonl; then
  exit 1
fi
probe_exe="$(jq -rs '[.[] | select(.reason == "compiler-artifact" and .target.name == "thala-isolation-probe" and (.target.kind | index("bin")) and .profile.test == false and .executable != null) | .executable] | first // empty' /tmp/thala-test-artifacts.jsonl)"
if [[ -z "$probe_exe" || ! -x "$probe_exe" ]]; then exit 1; fi
timeout --kill-after=30 900 sudo env -u SUDO_UID "$uid_exe" --ignored
if ! sudo install -d -o root -g root -m 0755 /opt/thala /opt/thala/bin || ! sudo install -o root -g root -m 0555 "$probe_exe" /opt/thala/bin/thala-isolation-probe; then exit 1; fi
"#;
    assert!(verify_root_mode_probe_setup(installed_too_late, probe_binary).is_err());
}

#[test]
#[cfg(unix)]
fn root_mode_step_bash_syntax_is_valid() {
    let root = repo_root();
    let workflow = std::fs::read_to_string(root.join(".github/workflows/tests.yml"))
        .expect("read .github/workflows/tests.yml");
    let step = extract_linux_step(&workflow, "root-mode uid tests");

    let temp = tempfile::tempdir().expect("create tempdir");
    let script_path = temp.path().join("root-mode-step.sh");
    std::fs::write(&script_path, &step.run_script).expect("write temp script");

    let output = Command::new("bash")
        .arg("-n")
        .arg(&script_path)
        .env("HOME", temp.path())
        .output()
        .expect("run bash -n on root-mode step");
    assert!(
        output.status.success(),
        "root-mode 步驟 bash 語法錯誤：{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn workflow_structure_policy_version_and_pins_remain_intact() {
    let root = repo_root();
    let tests_yml = std::fs::read_to_string(root.join(".github/workflows/tests.yml"))
        .expect("read .github/workflows/tests.yml");
    assert!(
        !tests_yml.contains('\t'),
        "tests.yml 不得包含 tab 縮排（YAML 語法錯誤風險）"
    );
    for expected in [
        "name: Tests",
        "  linux:",
        "    runs-on: ubuntu-24.04",
        "uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262  # v4.4.0",
        "rustup toolchain install 1.96.1",
        "  container:",
        "  windows:",
    ] {
        assert!(
            tests_yml.contains(expected),
            "tests.yml 缺少既有結構或 pin：{expected}"
        );
    }

    let policy_yml = std::fs::read_to_string(root.join(".github/workflows/policy-check.yml"))
        .expect("read .github/workflows/policy-check.yml");
    assert!(!policy_yml.contains('\t'));
    assert!(policy_yml.contains(
        "uses: hamanpaul/paulsha-conventions/.github/workflows/reusable-policy-check.yml@2dcf2f815afeddc477c1cacc33df9beb06ae14fb  # v1.0.19"
    ));
    assert!(policy_yml.contains(r#"policy_version: "1.0.19""#));

    let project_policy = std::fs::read_to_string(root.join(".project-policy.yml"))
        .expect("read .project-policy.yml");
    assert!(project_policy.contains("policy_version: 1.0.19"));

    let dockerfile =
        std::fs::read_to_string(root.join("docker/Dockerfile")).expect("read docker/Dockerfile");
    assert_eq!(
        dockerfile
            .matches("/opt/thala/bin/thala-isolation-probe")
            .count(),
        3,
        "Dockerfile 的 prod、ci-release、ci-test 三個映像都必須保留 /opt/thala/bin/thala-isolation-probe"
    );
}

#[test]
fn isolation_probe_binary_runs_empty_input_cleanly() {
    let temp = tempfile::tempdir().expect("create tempdir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_thala-isolation-probe"))
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thala-isolation-probe");
    {
        let mut stdin = child.stdin.take().expect("open stdin");
        stdin
            .write_all(br#"{"peers":[],"self_dirs":[]}"#)
            .expect("write empty probe input");
    }
    let output = child.wait_with_output().expect("wait probe");
    assert!(
        output.status.success(),
        "thala-isolation-probe 執行失敗：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("probe stdout must be valid JSON");
    assert_eq!(parsed["attempts"], 0);
    assert_eq!(parsed["denied"], 0);
    assert_eq!(parsed["leaked"], serde_json::json!([]));
    assert_eq!(parsed["residue_found"], 0);
}
