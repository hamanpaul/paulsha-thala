//! WP18：RC 腳本守護（root／容器 fixture 統一入口 `docker/tests/m5-rc-root.sh`）。
//! 不需 root、docker 或真憑證：PATH 放假 cargo、假 docker、假 id 與假測試執行檔。
#![cfg(unix)]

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
fn m5_wp18_root_entrypoint_lists_every_wp18_ignored_fixture() {
    let script = fs::read_to_string(driver()).expect("docker/tests/m5-rc-root.sh 必須存在");
    let names = wp18_ignored_fixture_names();
    assert!(names.len() >= 15, "掃描不到足夠的 WP18 ignore：{names:?}");
    let missing: Vec<_> = names
        .iter()
        .filter(|(name, _)| !script.contains(name.as_str()))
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
