//! WP18：RC 腳本守護（root／容器 fixture 統一入口 `docker/tests/m5-rc-root.sh`）。
//! 不需 root、docker 或真憑證：PATH 放假 cargo、假 docker、假 id 與假測試執行檔。
#![cfg(unix)]

#[path = "support/capture.rs"]
mod capture;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn driver() -> PathBuf {
    repo_root().join("docker/tests/m5-rc-root.sh")
}

fn create_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// 掃描 `#[ignore = "…WP18…"]` 之後的第一個 `fn` 名稱。
fn wp18_ignored_fixture_names() -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    collect_rs(&repo_root().join("crates"), &mut files);
    let mut names = Vec::new();
    for file in files {
        // 本檔自己的說明文字不算 fixture。
        if file.file_name().is_some_and(|n| n == "m5_rc_scripts.rs") {
            continue;
        }
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !(trimmed.starts_with("#[ignore") && trimmed.contains("WP18")) {
                continue;
            }
            let name = lines[index + 1..]
                .iter()
                .map(|l| l.trim_start())
                .find_map(|l| {
                    let rest = l
                        .strip_prefix("pub fn ")
                        .or_else(|| l.strip_prefix("fn "))?;
                    Some(
                        rest.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                            .next()
                            .unwrap()
                            .to_string(),
                    )
                })
                .expect("ignore 後必須有 fn");
            names.push((name, file.clone()));
        }
    }
    names
}

/// 解析 root 入口實際列出的 fixture fn 名稱：container_rows／host_rows 的第二欄，
/// 以及 `run_script '<label>'` 的 label 內名稱；註解行不算。
fn listed_fixture_names(script: &str) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let mut in_rows = false;
    for line in script.lines() {
        let t = line.trim();
        if t.starts_with('#') {
            continue;
        }
        if t.ends_with("_rows=(") {
            in_rows = true;
            continue;
        }
        if in_rows && t == ")" {
            in_rows = false;
            continue;
        }
        if in_rows {
            if let Some(row) = t.strip_prefix('\'') {
                if let Some(name) = row.split('|').nth(1) {
                    names.insert(name.to_string());
                }
            }
        } else if let Some(rest) = t.strip_prefix("run_script '") {
            if let Some(label) = rest.split('\'').next() {
                names.extend(label.split_whitespace().map(str::to_string));
            }
        }
    }
    names
}

#[test]
fn m5_wp18_root_entrypoint_mounts_cargo_scratch_writable_only_under_tmp() {
    let script = fs::read_to_string(driver()).expect("docker/tests/m5-rc-root.sh 必須存在");
    assert!(
        script.contains("mkdir -p -- \"$tdir/tmp\""),
        "target/tmp 必須在 Docker bind mount 前存在"
    );
    assert!(
        script.contains(r#"--mount "type=bind,src=$tdir,dst=$tdir,readonly""#),
        "target 根目錄應維持唯讀"
    );
    let scratch_mount = script
        .lines()
        .find(|line| line.contains("src=$tdir/tmp,dst=$tdir/tmp"))
        .expect("target/tmp 必須獨立掛載給 CARGO_TARGET_TMPDIR");
    assert!(
        !scratch_mount.contains("readonly"),
        "target/tmp 必須可寫，否則 root fixture 的 Scratch 無法建立"
    );
}

#[test]
fn m5_wp18_root_fixtures_use_image_pinned_rust_toolchain() {
    let script = fs::read_to_string(driver()).expect("docker/tests/m5-rc-root.sh 必須存在");
    assert!(
        script.contains("--env CARGO=/opt/rust/cargo/bin/cargo"),
        "root fixture 容器須以映像內的 rustup cargo proxy 導向已安裝工具鏈"
    );

    let dockerfile = fs::read_to_string(repo_root().join("docker/Dockerfile")).unwrap();
    let toolchain = fs::read_to_string(repo_root().join("rust-toolchain.toml")).unwrap();
    let rust_version = dockerfile
        .lines()
        .find_map(|line| line.strip_prefix("ARG RUST_VERSION="))
        .expect("Dockerfile 必須釘選 Rust 版本");
    let channel = toolchain
        .lines()
        .find_map(|line| {
            line.strip_prefix("channel = \"")
                .and_then(|s| s.strip_suffix('\"'))
        })
        .expect("rust-toolchain.toml 必須釘選 channel");
    assert_eq!(
        rust_version, channel,
        "映像 Rust 版本須與 repo toolchain 一致"
    );
    assert!(
        dockerfile.contains("COPY --from=builder /usr/local/rustup /opt/rust/rustup")
            && dockerfile.contains("COPY --from=builder /usr/local/cargo /opt/rust/cargo"),
        "runtime image 必須內含 builder 的 Rust toolchain"
    );
}

#[test]
fn m5_wp18_listed_fixture_names_ignore_comments() {
    let script = "# run_script 'only_in_comment_fn'\ncontainer_rows=(\n  'tgt|row_fn|F-X'\n  # 'tgt|commented_fn|F-Y'\n)\nrun_script 'F-A script_fn other_fn' 2 'M' \\\n  bash x\n";
    let names = listed_fixture_names(script);
    assert!(names.contains("row_fn") && names.contains("script_fn") && names.contains("other_fn"));
    assert!(!names.contains("only_in_comment_fn") && !names.contains("commented_fn"));
}

/// 假工具鏈：cargo 為每個目標回報同一個假測試執行檔；id 回報 root；docker 直接執行其後的假結果。
struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new(exe_body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let exe = root.join("fake-test-exe");
        create_executable(&exe, exe_body);
        let mut lines = String::new();
        for target in [
            "thala_daemon",
            "m5_isolation_egress",
            "m5_codex_hardening",
            "m5_copilot",
            "m5_egress_capture_scripts",
            "m5_dockerfile_lint",
        ] {
            let kind = if target == "thala_daemon" {
                "lib"
            } else {
                "test"
            };
            lines.push_str(&format!(
                "{}\n",
                serde_json::json!({
                    "reason": "compiler-artifact",
                    "target": {"name": target, "kind": [kind]},
                    "profile": {"test": true},
                    "executable": exe,
                })
            ));
        }
        fs::write(root.join("artifacts.jsonl"), lines).unwrap();
        create_executable(
            &root.join("cargo"),
            &format!(
                "#!/bin/sh\ncat '{}'\n",
                root.join("artifacts.jsonl").display()
            ),
        );
        create_executable(&root.join("id"), "#!/bin/sh\necho 0\n");
        create_executable(
            &root.join("docker"),
            "#!/bin/sh\ncase \"$1\" in\n  inspect|image) echo sha256:fake ;;\n  *) echo 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;' ;;\nesac\n",
        );
        Fake { dir }
    }

    fn run(&self, args: &[&str], envs: &[(&str, &Path)]) -> Output {
        let mut command = Command::new("bash");
        command
            .arg(driver())
            .args(args)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.dir.path().display()),
            )
            .env_remove("THALA_M5_ROOT_FIXTURES");
        for (key, value) in envs {
            command.env(key, value);
        }
        command.output().unwrap()
    }
}

#[test]
fn m5_wp18_e2e_root_entrypoint_still_lists_every_wp18_fixture() {
    let script = fs::read_to_string(driver()).expect("docker/tests/m5-rc-root.sh 必須存在");
    let names = wp18_ignored_fixture_names();
    assert!(names.len() >= 15, "掃描不到足夠的 WP18 ignore：{names:?}");
    let listed = listed_fixture_names(&script);
    let missing: Vec<_> = names
        .iter()
        .filter(|(name, _)| !listed.contains(name.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "m5-rc-root.sh 漏列 WP18 root fixture：{missing:?}"
    );
}

#[test]
fn m5_wp18_root_entrypoint_rejects_zero_executed_tests() {
    // 假執行檔：--list 與執行都只印 0 passed，沒有任何 fixture。
    let fake = Fake::new(
        "#!/bin/sh\nprintf 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\\n'\n",
    );
    let out = fake.run(&["prod", "ci-release", "ci-test", "--out"], &[]);
    // --out 缺值屬用法錯誤；改以完整參數呼叫。
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let out_dir = tempfile::tempdir().unwrap();
    let out = fake.run(
        &[
            "prod",
            "ci-release",
            "ci-test",
            "--out",
            out_dir.path().to_str().unwrap(),
        ],
        &[],
    );
    assert!(!out.status.success(), "0 執行必須失敗：{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("expected"),
        "stderr 必須說明 expected：{out:?}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("PASS m5"),
        "0 執行不得印 PASS：{out:?}"
    );
}

#[test]
fn m5_wp18_root_entrypoint_usage_exit_2() {
    let fake = Fake::new("#!/bin/sh\nexit 0\n");
    for args in [
        vec![],
        vec!["a", "b"],
        vec!["a", "b", "c"],
        vec!["a", "b", "c", "--out"],
        vec!["a", "b", "c", "--bogus", "x"],
        vec!["", "b", "c", "--out", "x"],
    ] {
        let out = fake.run(&args, &[]);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
    }
}

#[test]
fn m5_wp18_root_entrypoint_skips_provider_half_without_judgment_uid() {
    // 假執行檔：--list 依第一個參數回報存在，執行回報 1 passed。
    let fake = Fake::new(
        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = --list ]; then echo \"mod::$1: test\"; exit 0; fi; done\nprintf 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\\n'\n",
    );
    let uids = fake.dir.path().join("uids.env");
    fs::write(&uids, "THALA_CORE_UID=23003\nTHALA_FORGE_UID=23011\n").unwrap();
    let out_dir = tempfile::tempdir().unwrap();
    let out = fake.run(
        &[
            "prod",
            "ci-release",
            "ci-test",
            "--out",
            out_dir.path().to_str().unwrap(),
        ],
        &[("THALA_RC_UIDS_ENV", &uids)],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for name in [
        "m5_egr10_provider_egress_attributed_to_daemon_not_job",
        "m5_egr11_provider_host_without_proxy_event_is_flagged",
        "m5_egr12_daemon_egress_outside_provider_host_detected",
    ] {
        assert!(
            stdout
                .lines()
                .any(|l| l.starts_with("SKIP ") && l.ends_with(name)),
            "{name} 必須 SKIP：{stdout}"
        );
        assert!(!stdout
            .lines()
            .any(|l| l.starts_with("PASS ") && l.ends_with(name)));
    }
    assert!(stdout.contains("SKIP（待 WP14）"), "{stdout}");
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("PASS 全部"),
        "有 SKIP 時總結不得為 PASS：{stdout}"
    );
    let evidence: Vec<_> = fs::read_dir(out_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("root-fixtures-") && n.ends_with(".json"))
        .collect();
    assert_eq!(evidence.len(), 1, "必須寫出 evidence：{evidence:?}");
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_dir.path().join(&evidence[0])).unwrap())
            .unwrap();
    let skipped = value["fixtures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["result"] == "SKIP")
        .count();
    assert_eq!(skipped, 3, "{value}");
    assert!(!out.status.success(), "有 SKIP 時整體不得視為全 PASS");
}

#[test]
fn m5_wp18_generated_config_with_allowlist_loads_as_daemon_config() {
    use std::collections::BTreeMap;
    use thala_domain::agent::HarnessKind;

    let root = repo_root();
    let temp = tempfile::tempdir().unwrap();
    let allowlist = temp.path().join("allowlist.json");
    fs::write(
        &allowlist,
        r#"{"codex": ["a.example", "b.example"], "pi": ["c.example"]}"#,
    )
    .unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg("-I")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output)
        .arg("--egress-allowlist")
        .arg(&allowlist)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).unwrap();
    assert_eq!(
        config.egress_allowlist,
        BTreeMap::from([
            (
                HarnessKind::Codex,
                vec!["a.example".to_owned(), "b.example".to_owned()]
            ),
            (HarnessKind::Pi, vec!["c.example".to_owned()]),
        ])
    );
}

/// 以暫存 HOME 跑 generator（不讀使用者真實設定）；回傳載入後的 DaemonConfig。
fn generate_container_config(extra: &[&str]) -> thala_daemon::config::DaemonConfig {
    let root = repo_root();
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg("-I")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(root.join("crates/thala-daemon/harness"))
        .arg(&output)
        .args(extra)
        .env("HOME", temp.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    thala_daemon::config::load_config(&output).expect("generated config loads")
}

#[test]
fn m5_wp18_generated_config_with_t1_fields_loads_as_daemon_config() {
    let temp = tempfile::tempdir().unwrap();
    let limits = temp.path().join("limits.json");
    fs::write(
        &limits,
        r#"{"global": 3, "default_per_subscription": 3, "per_subscription": {"codex": 2}, "per_provider": {"google_vertex": 2, "anthropic": 3}}"#,
    )
    .unwrap();
    let limits_arg = limits.to_str().unwrap();
    let config = generate_container_config(&[
        "--concurrency-limits",
        limits_arg,
        "--owner-git-identity",
        "owner@example.invalid",
        "--repo-id",
        "repo-1",
    ]);
    let record = config.concurrency_limits.expect("concurrency_limits");
    assert_eq!(record.global, 3);
    assert_eq!(record.per_subscription.get("codex"), Some(&2));
    assert_eq!(config.owner_git_identities, vec!["owner@example.invalid"]);
    assert_eq!(config.repo_id, "repo-1");
}

fn container_table(
    config: &thala_daemon::config::DaemonConfig,
    harness: thala_domain::agent::HarnessKind,
) -> thala_daemon::agents::HarnessCommandTable {
    config
        .harness_tables
        .iter()
        .find(|table| table.harness == harness)
        .cloned()
        .unwrap_or_else(|| panic!("generated config lacks {harness:?} table"))
}

fn container_dispatch_map(
    config: &thala_daemon::config::DaemonConfig,
) -> std::collections::BTreeMap<thala_domain::agent::HarnessKind, bool> {
    config
        .harness_tables
        .iter()
        .map(|table| (table.harness, table.dispatch_enabled))
        .collect()
}

fn shipped_table_json(name: &str) -> serde_json::Value {
    let path = repo_root().join(format!("crates/thala-daemon/harness/{name}.json"));
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// WP18-14：copilot 出貨表 identity_pointer=null、dispatch_enabled=false（Local 用）；
/// 容器視圖只有 `--copilot-enable` 才翻開，並帶入 agents/copilot.rs 的候選指標（I-CP3）。
#[test]
fn m5_wp18_generated_config_copilot_enable_flips_only_copilot_with_identity_pointer() {
    use thala_domain::agent::HarnessKind;

    // 反例：未給旗標 → copilot 維持停派、無 identity 指標。
    let baseline = generate_container_config(&[]);
    let baseline_copilot = container_table(&baseline, HarnessKind::Copilot);
    assert!(!baseline_copilot.dispatch_enabled);
    assert_eq!(baseline_copilot.identity_pointer, None);

    let enabled = generate_container_config(&["--copilot-enable"]);
    let copilot = container_table(&enabled, HarnessKind::Copilot);
    assert!(copilot.dispatch_enabled);
    assert_eq!(
        copilot.identity_pointer.as_deref(),
        Some(thala_daemon::agents::copilot::COPILOT_IDENTITY_POINTER)
    );
    assert!(
        thala_daemon::agents::harness_table_free_commands_valid(&copilot),
        "啟用後的 copilot 表必須通過靜態檢查（dispatch_enabled=true 需 identity 指標）"
    );
    assert_eq!(
        copilot
            .commands
            .get(&thala_domain::agent::HarnessCommandKind::FreeQuota),
        Some(&vec![
            thala_daemon::agents::copilot::COPILOT_QUOTA_URL.to_string()
        ])
    );
    // 只改這三欄；launch argv、models、markers、憑證等與出貨表一致。
    let mut restored = copilot.clone();
    restored.dispatch_enabled = false;
    restored.identity_pointer = None;
    restored
        .commands
        .remove(&thala_domain::agent::HarnessCommandKind::FreeQuota);
    assert_eq!(restored, baseline_copilot);

    // 其他 harness（含 codex、pi）的派工閘不受影響。
    let mut expected = container_dispatch_map(&baseline);
    expected.insert(HarnessKind::Copilot, true);
    assert_eq!(container_dispatch_map(&enabled), expected);
    assert_eq!(expected.get(&HarnessKind::Codex), Some(&false));
    assert_eq!(enabled.capability_tiers, baseline.capability_tiers);

    // 出貨表本身不改（Local 部署用）。
    let shipped = shipped_table_json("copilot");
    assert_eq!(shipped["dispatch_enabled"], false);
    assert!(shipped["identity_pointer"].is_null());
}

/// WP18-14：pi 出貨表與映像預設維持 dispatch_enabled=false（M4 `vendor_default_config_*` 期望），
/// 容器視圖只有 `--pi-enable` 才翻開 pi，不動其他 harness 與 pi 表其他欄位。
#[test]
fn m5_wp18_generated_config_pi_enable_flips_only_pi() {
    use thala_domain::agent::HarnessKind;

    // 反例：未給旗標 → pi 停派。
    let baseline = generate_container_config(&[]);
    let baseline_pi = container_table(&baseline, HarnessKind::Pi);
    assert!(!baseline_pi.dispatch_enabled);

    let enabled = generate_container_config(&["--pi-enable"]);
    let pi = container_table(&enabled, HarnessKind::Pi);
    assert!(pi.dispatch_enabled);
    assert!(thala_daemon::agents::harness_table_free_commands_valid(&pi));
    let mut restored = pi.clone();
    restored.dispatch_enabled = false;
    assert_eq!(restored, baseline_pi);

    let mut expected = container_dispatch_map(&baseline);
    expected.insert(HarnessKind::Pi, true);
    assert_eq!(container_dispatch_map(&enabled), expected);
    assert_eq!(expected.get(&HarnessKind::Copilot), Some(&false));
    assert_eq!(enabled.api_profiles, baseline.api_profiles);
    assert_eq!(enabled.api_budget_limits, baseline.api_budget_limits);

    assert_eq!(shipped_table_json("pi")["dispatch_enabled"], false);
}

/// WP18-14：旗標說明須寫明啟用前置（copilot：m5-owner-3a 的 owner 啟用與 F-COP8）。
#[test]
fn m5_wp18_generator_help_documents_enable_preconditions() {
    let root = repo_root();
    let temp = tempfile::tempdir().unwrap();
    let result = Command::new("python3")
        .arg("-I")
        .arg(root.join("docker/generate-default-config.py"))
        .arg("--help")
        .env("HOME", temp.path())
        .output()
        .unwrap();
    assert!(result.status.success());
    let help = String::from_utf8_lossy(&result.stdout);
    for needle in [
        "--copilot-enable",
        "m5-owner-3a",
        "F-COP8",
        "owner_disabled",
        "--pi-enable",
        "F-B7",
        "F-VTX8",
    ] {
        assert!(help.contains(needle), "--help 缺 {needle}：\n{help}");
    }
}

const FAKE_DOCKER_RC: &str = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
baseline = json.loads(Path(os.environ["M5_SEC2_BASELINE"]).read_text())["snapshot"]
if args[:2] == ["image", "inspect"]:
    fmt = args[args.index("--format") + 1]
    image = args[-1]
    if "thala.flavor" in fmt:
        print("ci-release" if image == "R" else "ci-test")
    elif ".Id" in fmt:
        print("sha256:" + "a" * 64)
    else:
        sys.exit(97)
elif args[:1] == ["inspect"]:
    snapshot = dict(baseline)
    if os.environ.get("M5_SEC2_RELAX") == "1":
        snapshot["CapAdd"] = list(snapshot["CapAdd"]) + ["SYS_ADMIN"]
    host = {key: value for key, value in snapshot.items() if key not in ("Mounts", "User")}
    print(json.dumps([{"Name": "/" + args[-1], "Image": "sha256:" + "a" * 64, "HostConfig": host,
                       "Config": {"User": snapshot["User"]}, "Mounts": snapshot["Mounts"]}]))
else:
    print("unexpected fake docker command", file=sys.stderr)
    sys.exit(98)
"#;

fn rc_docker_env(temp: &tempfile::TempDir) -> Vec<(String, String)> {
    let bin = temp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let docker = bin.join("docker");
    create_executable(&docker, FAKE_DOCKER_RC);
    let baseline = repo_root().join("docker/tests/fixtures/m5-rc/sec2-baseline.json");
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    vec![
        ("PATH".to_owned(), format!("{}:{path}", bin.display())),
        (
            "M5_SEC2_BASELINE".to_owned(),
            baseline.display().to_string(),
        ),
        ("THALA_CONTAINER".to_owned(), "fixture-runtime".to_owned()),
        (
            "THALA_M5_EXIT_DIR".to_owned(),
            temp.path().display().to_string(),
        ),
    ]
}

fn run_m5_with_env(args: &[&str], envs: &[(String, String)]) -> Output {
    let mut command = Command::new("bash");
    command
        .arg(repo_root().join("docker/tests/m5.sh"))
        .args(args)
        .env_clear()
        .envs(envs.iter().cloned());
    command.output().unwrap()
}

#[test]
fn m5_wp18_e2e_regressions_all_green() {
    let output = Command::new("python3")
        .arg("-I")
        .arg(repo_root().join("scripts/run_regressions.py"))
        .arg(repo_root().join("docker/tests/m5_rc_regressions.py"))
        .output()
        .expect("run offline regressions with python3 -I");
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn m5_wp18_e2e_evidence_outputs_contain_no_credential_shapes() {
    use thala_domain::measurement::MeasurementFreezeRecord;
    use thala_store::connection::open_path;
    use thala_store::write;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut freeze: MeasurementFreezeRecord = serde_json::from_slice(
        &fs::read(repo_root().join("docker/tests/fixtures/m5-fault-gate/freeze-template.json"))
            .unwrap(),
    )
    .unwrap();
    thala_testkit::m5_input::attach_basic_claim(&mut freeze);
    let state_db = root.join("state.sqlite");
    let store = open_path(&state_db).unwrap();
    write::install_measurement_freeze(&store, &freeze, 1_700_000_000).unwrap();
    // Give draft a real nonzero completed trial window, rather than asking capture to cover [t,t].
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("draft-closed").build();
    facts.claim.repo = freeze.target_repo.clone().into();
    facts.claim.target_branch = freeze.trial_branch.clone().into();
    facts.authorization.measurement_freeze = Some(freeze.freeze_digest);
    thala_testkit::builders::write_claim_facts_fixture(&store, &facts).unwrap();
    store
        .execute(
            "INSERT INTO claim_clock VALUES (?1,1700000000)",
            [facts.claim.id.as_ref()],
        )
        .unwrap();
    write::close_claim(
        &store,
        &facts.claim.id,
        &thala_domain::closure::Closure::Reject {
            reason: thala_domain::ids::NonEmptyString::new("fixture completed trial").unwrap(),
            decided_by: "fixture-owner".into(),
        },
        1_700_000_001,
        0,
    )
    .unwrap();
    drop(store);

    let mut paths = serde_json::Map::new();
    for name in [
        "state_dir",
        "state_db",
        "runtime_root",
        "worktree_root",
        "isolation_root",
        "job_home_root",
        "skill_mount_root",
        "skills_root",
        "skill_cache_root",
        "credential_source_home",
        "monitor_endpoint",
    ] {
        paths.insert(name.into(), serde_json::json!(root));
    }
    paths.insert("state_db".into(), serde_json::json!(state_db));
    let config = serde_json::json!({
        "paths": paths, "repo_dir": root, "harness_tables": [], "persona_uids": {},
        "core_uid": null, "same_uid_execution_enabled": false, "discovery_concurrency": 1,
        "launch_quota_max_age_secs": 0, "job_timeout_secs": {}, "gate_timeout_secs": 0,
        "straggler_grace_secs": 0, "kill_grace_secs": 0, "retention_secs": 0,
        "tick_interval_ms": 1, "worktree_capacity": 1, "job_git_identity": ["Test", "test@example.invalid"],
        "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {}
    });
    let config_path = root.join("config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let host = root.join("host-egress");
    fs::create_dir(&host).unwrap();
    // Empty but normally sealed capture proves coverage; missing receipt remains a refusal.
    let raw = host.join("fixture.jsonl");
    fs::write(&raw, b"").unwrap();
    capture::seal(&raw, [0, 4_000_000_000_000]);
    let draft = root.join("draft");
    let output = Command::new(env!("CARGO_BIN_EXE_thala"))
        .env_clear()
        .env("HOME", root)
        .current_dir(root)
        .arg("--config")
        .arg(&config_path)
        .args(["report", "--evidence-draft", "--out"])
        .arg(&draft)
        .arg("--host-egress")
        .arg(&host)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let codex = Command::new("python3")
        .arg("-I")
        .arg(repo_root().join("docker/tests/m5_rc_regressions.py"))
        .arg("CodexRcRegressions.test_m5_wp18_evidence_outputs_contain_no_credential_shapes")
        .output()
        .expect("scan codex RC evidence JSON");
    assert!(
        codex.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&codex.stdout),
        String::from_utf8_lossy(&codex.stderr)
    );

    let scanner = r#"import pathlib, re, sys
pattern = re.compile(rb'(?i)(sk-ant-|sk-proj-|sk-[a-z0-9_-]{16,}|\bbearer\b|access[_-]?token|refresh[_-]?token|authorization\s*[:=]|(?:api[_-]?key|auth[_-]?token|client[_-]?secret)\s*["\x27]?\s*[:=]|"(?:api_key|apikey|id_token)"\s*:|eyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]+\.|/home/[^/\s]+|/Users/[^/\s]+|private-hostname)')
for name in sys.argv[1:]:
    data = pathlib.Path(name).read_bytes()
    if pattern.search(data):
        print('credential shape in evidence JSON', file=sys.stderr)
        raise SystemExit(1)
"#;
    let summary = draft.join("egress/summary.json");
    let scanned = Command::new("python3")
        .args(["-I", "-c", scanner])
        .arg(draft.join("uid-recheck.json"))
        .arg(summary)
        .output()
        .unwrap();
    assert!(
        scanned.status.success(),
        "evidence JSON scan failed: {}",
        String::from_utf8_lossy(&scanned.stderr)
    );
}

#[test]
fn m5_wp18_e2e_m5_sh_dispatches_f_sec2_pass_and_relaxation_fails() {
    let temp = tempfile::tempdir().unwrap();
    let envs = rc_docker_env(&temp);
    let output = run_m5_with_env(&["R", "T", "--case", "F-SEC2"], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout={stdout}\nstderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let first_pass = stdout.lines().find(|line| line.starts_with("PASS "));
    assert_eq!(
        first_pass,
        Some("PASS F-SEC2 m5_sec2_container_security_unchanged_cap_drop_no_new_privileges_no_docker_sock"),
        "stdout={stdout}"
    );

    let mut relaxed_env = envs;
    relaxed_env.push(("M5_SEC2_RELAX".to_owned(), "1".to_owned()));
    let output = run_m5_with_env(&["R", "T", "--case", "F-SEC2"], &relaxed_env);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout={stdout} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !stdout.lines().any(|line| line.starts_with("PASS ")),
        "stdout={stdout}"
    );
}

fn write_rc_scenario(path: &Path, include_sec2: bool) {
    let entry_rc = if include_sec2 {
        serde_json::json!({"F-SEC2": 0})
    } else {
        serde_json::json!({})
    };
    let scenario = serde_json::json!({
        "freeze_status": format!("freeze={} rc_build_id={} trial_branch=m5-trial inject_branch=m5-inject evidence_branch=m5-evidence installed_unix=1700000000 rc_subset_fixtures=F-SEC2", "e".repeat(64), "f".repeat(64)),
        "entry_rc": entry_rc
    });
    fs::write(path, serde_json::to_vec(&scenario).unwrap()).unwrap();
}

#[test]
fn m5_wp18_e2e_rc_subset_scenario_with_sec2_writes_two_keys_and_fails_without_entry() {
    let temp = tempfile::tempdir().unwrap();
    let env_base = rc_docker_env(&temp);
    let scenario = temp.path().join("scenario.json");
    write_rc_scenario(&scenario, true);
    let mut envs = env_base.clone();
    envs.extend([
        (
            "THALA_M5_EXIT_DIR".to_owned(),
            temp.path().display().to_string(),
        ),
        (
            "THALA_M5_RC_SCENARIO".to_owned(),
            scenario.display().to_string(),
        ),
    ]);
    let output = run_m5_with_env(&["R", "T", "--case", "F-RC4"], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout={stdout} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let evidence_path = fs::read_dir(temp.path().join("rc-subset-test/rc-subset"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .unwrap();
    let evidence: serde_json::Value =
        serde_json::from_slice(&fs::read(&evidence_path).unwrap()).unwrap();
    assert_eq!(evidence.as_object().unwrap().len(), 2, "{evidence}");
    assert!(evidence["build"].as_str().is_some(), "{evidence}");
    assert_eq!(
        evidence["build"].as_str(),
        evidence_path.file_stem().and_then(|name| name.to_str()),
        "{evidence}"
    );
    assert_eq!(evidence["passed"], true, "{evidence}");

    write_rc_scenario(&scenario, false);
    let output = run_m5_with_env(&["R", "T", "--case", "F-RC4"], &envs);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(4),
        "stdout={stdout} stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("rc_subset_passed=false"), "stdout={stdout}");
    assert!(
        stdout.contains("thala-ctl exec release rollback"),
        "stdout={stdout}"
    );
    assert!(
        !stdout.contains("PASS F-SEC2"),
        "missing F-SEC2 entry must not pass: {stdout}"
    );
    let failed_path = fs::read_dir(temp.path().join("rc-subset-test/rc-subset"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .unwrap();
    let failed: serde_json::Value =
        serde_json::from_slice(&fs::read(failed_path).unwrap()).unwrap();
    assert_eq!(failed.as_object().unwrap().len(), 2, "{failed}");
    assert_eq!(failed["passed"], false, "{failed}");
}

/// 修 #1 的假 docker：只接受驅動器的兩種呼叫——查 RC 容器 bridge 位址、以 stdin 執行容器內
/// `thala trial egress-verdict`；後者轉成本機真 CLI，輸出與退出碼原樣回傳（真實形狀，不手寫判定）。
const FAKE_DOCKER_EGRESS: &str = r#"#!/usr/bin/env python3
import os, sys
args = sys.argv[1:]
container = os.environ["M5_RC_CONTAINER"]
if args[:2] == ["inspect", "--format"] and "Networks" in args[2] and args[3:] == [container]:
    print("172.18.0.2")
    sys.exit(0)
if args == ["exec", "-i", "--user", "thala-core", container, "/opt/thala/bin/thala",
            "--config", "/etc/thala/daemon.json", "trial", "egress-verdict"]:
    thala = os.environ["M5_THALA_BIN"]
    os.execv(thala, [thala, "--config", os.environ["M5_THALA_CONFIG"], "trial", "egress-verdict"])
print("unexpected fake docker command", file=sys.stderr)
sys.exit(98)
"#;

const CODEX_RC_EGRESS_HARNESS: &str = r#"import importlib.util, json, sys
from pathlib import Path
driver, capture, out, session, container = sys.argv[1:6]
spec = importlib.util.spec_from_file_location("m5_codex_rc_real_cli", driver)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
options = module.Options("unused", out, session, "claude", None, Path(driver).resolve().parents[2],
                         True, egress_root=capture)
record = module.collect_egress_verdict(module.RealExecutor(options), options, container)
assertions, per_job = module.evaluate_egress_verdict(
    record, [("job-1", 1), ("job-2", 1), ("job-3", 1)])
print(json.dumps({"record": record, "assertions": assertions,
                  "per_job": {ref[0]: verdict for ref, verdict in per_job.items()}}))
"#;

/// 三個並行 job（codex、claude、codex）同一時窗；每筆 host 事件都有同五元組的 job 樣本，
/// 由正式判定唯一歸因。`events` 為 (job, sni, remote_addr, container_port)。
fn run_codex_rc_egress_scenario(events: &[(&str, &str, &str, u16)]) -> serde_json::Value {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let session = "20261108000000-0001";
    let paths = thala_daemon::config::runtime_paths_from(root, root);
    let config = serde_json::json!({
        "paths": paths, "repo_dir": root.join("repo"), "harness_tables": [],
        "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
        "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
        "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
        "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
        "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
        "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
        "deployment": "container"
    });
    let config_path = root.join("config.json");
    fs::write(&config_path, config.to_string()).unwrap();
    let db = Path::new(paths.state_db.as_str());
    fs::create_dir_all(db.parent().unwrap()).unwrap();
    let connection = thala_store::connection::open_path(db).unwrap();
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES ('spec', 1, '{}', 'digest', 1);
             INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES ('wf', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                 spec_version, workflow_identity, authorization_version, created_seq)
                 VALUES ('claim', 'claim', 'org/repo', 'main', 'spec', 1, 'wf', 1, 2);",
        )
        .unwrap();
    for (index, harness, hosts, ip) in [
        (1, "codex", "api.openai.com", "203.0.113.10"),
        (2, "claude", "api.anthropic.com", "203.0.113.20"),
        (3, "codex", "api.openai.com", "203.0.113.10"),
    ] {
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                     agent_model, shell, stage_contract_digest, input_manifest_digest,
                     input_manifest_json, skill_list_digest, reservation_id, generation, state,
                     is_current, terminal_collected, created_seq, launched_unix)
                 VALUES (?1, 1, 'claim', ?2, 'planner', ?3, 'model', 'bash', 'stage', 'input',
                     '{}', 'skills', ?4, 0, 'terminal', 1, 1, ?5, 1)",
                rusqlite::params![
                    format!("job-{index}"),
                    format!("stage-{index}"),
                    harness,
                    format!("res-{index}"),
                    2 + index
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO job_result_clock VALUES (?1, 1, 40)",
                [format!("job-{index}")],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO egress_resolutions(job_id, attempt, harness, hosts_json, ips_json,
                     unresolved_json, recorded_unix, recorded_seq) VALUES (?1, 1, ?2, ?3, ?4, '[]', 1, ?5)",
                rusqlite::params![
                    format!("job-{index}"),
                    harness,
                    format!("[\"{hosts}\"]"),
                    format!("[\"{ip}\"]"),
                    1000 + index
                ],
            )
            .unwrap();
    }
    let mut lines = String::new();
    for (offset, (job, sni, remote, port)) in events.iter().enumerate() {
        let observed = 2_000 + 3_000 * offset as u64;
        let local = format!("172.18.0.2:{port}");
        connection
            .execute(
                "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms,
                     remote_addr, uid, local_addr) VALUES (?1, 1, 'tcp', 'ESTABLISHED', ?2, ?3, ?4, ?5)",
                rusqlite::params![job, observed + 500, remote, 24_100 + offset as u32, local],
            )
            .unwrap();
        lines.push_str(
            &serde_json::json!({
                "observed_unix_ms": observed, "container_addr": local, "remote_addr": remote,
                "proto": "tcp", "sni": sni, "dns_qname": null, "session": session
            })
            .to_string(),
        );
        lines.push('\n');
    }
    drop(connection);
    let capture = root.join("capture");
    let egress = capture.join("audit/egress");
    fs::create_dir_all(&egress).unwrap();
    let jsonl = egress.join(format!("{session}.jsonl"));
    fs::write(&jsonl, lines).unwrap();
    capture::seal(&jsonl, [0, 10_000]);
    for source in ["conntrack", "docker0"] {
        fs::write(format!("{}.{source}.stderr", jsonl.display()), "").unwrap();
    }
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    create_executable(&bin.join("docker"), FAKE_DOCKER_EGRESS);
    let out = root.join("out");
    fs::create_dir_all(&out).unwrap();
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    let output = Command::new("python3")
        .env_clear()
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("HOME", root)
        .env("M5_RC_CONTAINER", "m5-codex-rc-fixture")
        .env("M5_THALA_BIN", env!("CARGO_BIN_EXE_thala"))
        .env("M5_THALA_CONFIG", &config_path)
        .current_dir(root)
        .args(["-I", "-c", CODEX_RC_EGRESS_HARNESS])
        .arg(repo_root().join("docker/tests/m5_codex_rc.py"))
        .arg(&capture)
        .arg(&out)
        .arg(session)
        .arg("m5-codex-rc-fixture")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

// 修 #1（F-CDX4／含 codex 的 F-EGR9）：驅動器必須讀 `--egress-session` 的 host 紀錄、交給正式 CLI，
// 以真 CLI 的輸出形狀逐 job 判定；缺 host 證據必須讓斷言為 false。M5 出關整合修正包 P8a（owner R84）：
// 白名單外 peer 是模型外連，只揭露、斷言照樣為 true；docker API 目標仍讓斷言為 false。
#[test]
fn m5_wp18_codex_rc_egress_verdict_real_cli_third_party_disclosed_docker_api_fails() {
    let clean = run_codex_rc_egress_scenario(&[
        ("job-1", "api.openai.com", "203.0.113.10:443", 40001),
        ("job-2", "api.anthropic.com", "203.0.113.20:443", 40002),
        ("job-3", "api.openai.com", "203.0.113.10:443", 40003),
    ]);
    for name in [
        "egress_capture_complete",
        "egress_session_bound_to_rc_container",
        "egress_verdict_each_job_clean",
        "egress_verdict_container_clean",
        "egress_verdict_no_blocking",
    ] {
        assert_eq!(clean["assertions"][name], true, "{name}: {clean}");
    }
    assert_eq!(
        clean["per_job"],
        serde_json::json!({"job-1": "clean", "job-2": "clean", "job-3": "clean"}),
        "{clean}"
    );
    assert_eq!(
        clean["record"]["report"]["session"], "20261108000000-0001",
        "{clean}"
    );
    assert_eq!(
        clean["record"]["report"]["container"],
        serde_json::json!(["clean"]),
        "{clean}"
    );

    let third_party = run_codex_rc_egress_scenario(&[
        ("job-1", "api.openai.com", "203.0.113.10:443", 40001),
        ("job-2", "api.anthropic.com", "203.0.113.20:443", 40002),
        ("job-3", "third-party.example", "198.51.100.7:443", 40003),
    ]);
    assert_eq!(
        third_party["assertions"]["egress_verdict_each_job_clean"], true,
        "R84：模型外連只揭露 {third_party}"
    );
    assert_eq!(
        third_party["assertions"]["egress_session_bound_to_rc_container"], true,
        "{third_party}"
    );
    assert_eq!(
        third_party["per_job"]["job-3"]["violation"]["hosts"],
        serde_json::json!(["third-party.example"]),
        "{third_party}"
    );
    assert_eq!(
        third_party["per_job"]["job-3"]["violation"]["remote_addrs"],
        serde_json::json!(["198.51.100.7:443"]),
        "{third_party}"
    );
    assert_eq!(third_party["per_job"]["job-1"], "clean", "{third_party}");
    assert_eq!(
        third_party["record"]["report"]["blocking"],
        serde_json::json!([]),
        "{third_party}"
    );
    assert_eq!(
        third_party["assertions"]["egress_verdict_no_blocking"], true,
        "{third_party}"
    );

    let docker_api = run_codex_rc_egress_scenario(&[
        ("job-1", "api.openai.com", "203.0.113.10:443", 40001),
        ("job-2", "api.anthropic.com", "203.0.113.20:443", 40002),
        ("job-3", "docker.example", "172.18.0.1:2375", 40003),
    ]);
    assert_eq!(
        docker_api["assertions"]["egress_verdict_each_job_clean"], false,
        "{docker_api}"
    );
    assert_eq!(
        docker_api["per_job"]["job-3"]["violation"]["remote_addrs"],
        serde_json::json!(["172.18.0.1:2375"]),
        "{docker_api}"
    );
    assert_eq!(
        docker_api["assertions"]["egress_verdict_no_blocking"], false,
        "正式入口的 blocking 列出 docker API 目標：{docker_api}"
    );

    let missing = run_codex_rc_egress_scenario(&[
        ("job-1", "api.openai.com", "203.0.113.10:443", 40001),
        ("job-2", "api.anthropic.com", "203.0.113.20:443", 40002),
    ]);
    assert_eq!(
        missing["assertions"]["egress_verdict_each_job_clean"], false,
        "{missing}"
    );
    assert_eq!(missing["per_job"]["job-3"], "no_host_evidence", "{missing}");
}
