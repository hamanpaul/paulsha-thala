use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use super::{log, run_configured, text, NEW, OLD};

fn shipped(root: &Path, id: &str, name: &str, value: &Value) {
    fs::write(
        root.join("runtimes").join(id).join("thala").join(name),
        value.to_string(),
    )
    .unwrap();
}

fn upgrade(mut installed: Value, setup: impl FnOnce(&Path)) -> String {
    let (f, out) = run_configured("success", true, |root| {
        setup(root);
        installed["paths"]["state_dir"] = json!(root);
        installed["paths"]["release_root"] = json!(root.join("release"));
        fs::write(root.join("daemon.json"), installed.to_string()).unwrap();
    });
    let stdout = text(&out);
    assert!(
        out.status.success() && stdout.starts_with(&format!("OK runtime={NEW}")),
        "{out:?}"
    );
    assert!(
        stdout.lines().skip(1).all(|line| line.starts_with("  ")),
        "{stdout}"
    );
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        fs::read_to_string(f.tmp.path().join("daemon.json")).unwrap(),
        installed.to_string()
    );
    assert!(log(&f).contains("exec drain --reopen --expect-seq 7"));
    assert!(!stdout.contains(f.tmp.path().to_str().unwrap()), "{stdout}");
    stdout
}

#[test]
fn upgrade_reports_only_new_fields_and_unchanged_old_defaults_for_both_repo_layouts() {
    let old = json!({
        "repo_dir": "/private-old", "gate_timeout_secs": 7200, "retention_secs": 600,
        "backup_keep": 3, "disk": {"critical_pauses_launch": false}, "removed": 1,
        "harness_tables": [
            {"harness":"agy", "commands":{}, "models":["old"], "markers":[["old", "rate_limited"]]},
            {"harness":"claude", "dispatch_enabled":false}
        ],
        "toolchain_executables":{"cargo":"/opt/rust/cargo/bin/cargo"}
    });
    let new = json!({
        "repos":[{"repo_id":"private-new"}], "repo_dir": "/private-new", "gate_timeout_secs": 9000,
        "retention_secs": 900, "backup_keep": 5,
        "disk":{"critical_pauses_launch":true, "warn_bytes": 4096, "critical_bytes": 512},
        "harness_tables": [
            {"harness":"claude", "dispatch_enabled":true},
            {"harness":"agy", "commands":{"free_quota":["/usage"]}, "models":["new"],
             "markers":[["new", "rate_limited"]]}
        ],
        "toolchain_executables":{"cargo":"/opt/rust/cargo/bin/cargo", "rustfmt":"/private-tool"}
    });
    for mut installed in [
        json!({"repo_dir":"/private-old"}),
        json!({"repos":[{"repo_id":"private-a"}, {"repo_id":"private-b"}]}),
    ] {
        installed["gate_timeout_secs"] = json!(7200);
        installed["retention_secs"] = json!(42);
        installed["backup_keep"] = json!(5);
        installed["disk"] = json!({"critical_pauses_launch":false, "critical_bytes":1024});
        installed["harness_tables"] = old["harness_tables"].clone();
        installed["harness_tables"][0]["models"] = json!(["private-choice"]);
        installed["harness_tables"][1]["dispatch_enabled"] = json!(true);
        installed["toolchain_executables"] = json!({"cargo":"/private-local"});
        let report = upgrade(installed, |root| {
            shipped(root, OLD, "daemon.default.json", &old);
            shipped(root, NEW, "daemon.default.json", &new);
        });
        for expected in [
            "設定預設值變更 gate_timeout_secs 7200 → 9000",
            "設定預設值變更 disk.critical_pauses_launch false → true",
            "設定新增 disk.warn_bytes 未設定 → 4096",
            "設定預設值變更 harness_tables.agy.markers",
            "設定新增 harness_tables.agy.commands.free_quota",
            "設定新增 toolchain_executables.rustfmt",
        ] {
            assert!(report.contains(expected), "{expected}: {report}");
        }
        assert_eq!(
            report
                .lines()
                .filter(|s| s.trim_start().starts_with("設定"))
                .count(),
            6,
            "{report}"
        );
        for absent in [
            "private",
            "repo_dir",
            "repos",
            "removed",
            "models",
            "dispatch_enabled",
            "retention_secs",
            "backup_keep",
            "critical_bytes",
        ] {
            assert!(!report.contains(absent), "{absent}: {report}");
        }
    }
}

#[test]
fn upgrade_never_prints_account_token_paths_or_values_from_either_version() {
    let old = json!({
        "job_git_identity":["private-name","private-mail"],
        "paths":{"credential_source_dir":"/private-credentials"},
        "api_profiles":[{"profile":"sample", "key_file":"private-token", "budget_version":1}],
        "toolchain_executables":{"cargo":"/opt/rust/cargo/bin/cargo"}
    });
    let mut installed = old.clone();
    installed["api_profiles"] = json!([{"profile":"private-custom"},old["api_profiles"][0]]);
    let mut new = old.clone();
    new["paths"]["credential_source_dir"] = json!("/private-new");
    new["job_git_identity"] = json!(["private-other", "private-mail"]);
    new["api_profiles"][0]["key_file"] = json!("private-replacement");
    new["api_profiles"][0]["budget_version"] = json!(2);
    new["toolchain_executables"]["cargo-fmt"] = json!("/private-fmt");
    let report = upgrade(installed, |root| {
        for (id, config) in [(OLD, &old), (NEW, &new)] {
            shipped(root, id, "daemon.direct.default.json", config);
            shipped(root, id, "daemon.default.json", &json!({}));
        }
    });
    for name in [
        "job_git_identity",
        "paths.credential_source_dir",
        "api_profiles.sample.key_file",
        "api_profiles.sample.budget_version 1 → 2",
        "toolchain_executables.cargo-fmt",
    ] {
        assert!(report.contains(name), "{name}: {report}");
    }
    assert!(!report.contains("private"), "{report}");
}

#[test]
fn upgrade_uses_generated_direct_defaults_for_gate_tools_and_enabled_copilot_only() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for enabled in [false, true] {
        let (f, out) = run_configured("success", true, |root| {
            let generate = |data: &Path, run_dir: &Path, prefix: &Path, copilot: bool| -> Value {
                let path = root.join("generated.json");
                let mut cmd = std::process::Command::new("python3");
                cmd.arg("-I")
                    .arg(repo.join("docker/generate-default-config.py"))
                    .arg(repo.join("crates/thala-daemon/harness"))
                    .arg(&path)
                    .arg("--same-uid-root")
                    .arg(data)
                    .arg("--same-uid-run")
                    .arg(run_dir)
                    .arg("--program-prefix")
                    .arg(prefix)
                    .arg("--managed-release");
                if copilot {
                    cmd.arg("--copilot-enable");
                }
                let result = cmd.env_clear().env("HOME", root).output().unwrap();
                assert!(result.status.success(), "{result:?}");
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
            };
            let mut installed = generate(
                root,
                &root.join("run"),
                &root.join("runtimes/current"),
                enabled,
            );
            installed["paths"]["release_root"] = json!(root.join("release"));
            installed["harness_tables"]
                .as_array_mut()
                .unwrap()
                .reverse();
            installed["toolchain_executables"]["rustfmt"] = json!("/private/custom");
            fs::write(root.join("daemon.json"), installed.to_string()).unwrap();
            for (copilot, name) in [
                (false, "daemon.direct.default.json"),
                (true, "daemon.direct.copilot.json"),
            ] {
                let mut defaults = generate(
                    Path::new("/__data__"),
                    Path::new("/__run__"),
                    Path::new("/__program__"),
                    copilot,
                );
                shipped(root, OLD, name, &defaults);
                if copilot {
                    let table = defaults["harness_tables"]
                        .as_array_mut()
                        .unwrap()
                        .iter_mut()
                        .find(|row| row["harness"] == "copilot")
                        .unwrap();
                    assert!(table["commands"]["free_quota"].is_array());
                    table["commands"]["free_quota"] = json!(["private-command"]);
                    defaults["toolchain_executables"]["cargo-fmt"] = json!("/private/new");
                    defaults["toolchain_executables"]["rustfmt"] = json!("/private/new");
                    defaults["paths"]["credential_source_dir"] = json!("/private/source");
                    defaults["paths"]["credential_cache_dir"] = json!("/private/cache");
                }
                shipped(root, NEW, name, &defaults);
            }
        });
        let report = text(&out);
        assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
        assert!(
            !report.contains("無法比對設定") && !report.contains("private"),
            "{report}"
        );
        assert!(!report.contains(f.tmp.path().to_str().unwrap()), "{report}");
        let rows = report
            .lines()
            .filter(|line| line.contains("設定"))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), if enabled { 4 } else { 0 }, "{report}");
        for field in [
            "harness_tables.copilot.commands.free_quota",
            "toolchain_executables.cargo-fmt",
            "paths.credential_source_dir",
            "paths.credential_cache_dir",
        ] {
            assert_eq!(report.contains(field), enabled, "{report}");
        }
    }
}

#[test]
fn upgrade_distinguishes_empty_fields_null_and_false_and_skips_removed_tables() {
    let report = upgrade(
        json!({
            "flag": 0, "known": null, "empty": {}, "harness_tables": []
        }),
        |root| {
            shipped(
                root,
                OLD,
                "daemon.default.json",
                &json!({
                    "flag": false, "known": null, "harness_tables": [{"harness":"agy","models":["old"]}]
                }),
            );
            shipped(
                root,
                NEW,
                "daemon.default.json",
                &json!({
                    "flag": true, "known": 5, "new_field":null, "new_map":{}, "empty":{},
                    "harness_tables": [{"harness":"agy","models":["new"],"extra":42}]
                }),
            );
            shipped(
                root,
                NEW,
                "daemon.direct.default.json",
                &json!({"only_direct":true}),
            );
        },
    );
    for item in [
        "設定預設值變更 known null → 5",
        "設定新增 new_field 未設定 → null",
        "設定新增 new_map 未設定 → {}",
    ] {
        assert!(report.contains(item), "{item}: {report}");
    }
    for item in ["flag", "empty", "only_direct", "harness_tables"] {
        assert!(!report.contains(item), "{item}: {report}");
    }
}

#[test]
fn upgrade_shows_new_required_fields_if_the_switched_runtime_cannot_start() {
    for case in ["backup", "up", "doctor"] {
        let (f, out) = run_configured(case, true, |root| {
            shipped(root, OLD, "daemon.default.json", &json!({}));
            shipped(
                root,
                NEW,
                "daemon.default.json",
                &json!({"gate_timeout_secs":7200}),
            );
        });
        let report = text(&out);
        assert_eq!(out.status.code(), Some(4), "{report}");
        assert!(
            report.starts_with("FAILED ") && !log(&f).contains("exec drain --reopen"),
            "{report}"
        );
        let switched = case != "backup";
        assert_eq!(report.contains("rollback-runtime"), switched, "{report}");
        assert_eq!(
            report.contains("設定新增 gate_timeout_secs 未設定 → 7200"),
            switched,
            "{report}"
        );
    }
}

#[test]
fn upgrade_missing_or_malformed_defaults_is_advisory_and_does_not_guess() {
    for bad in [None, Some("private-invalid"), Some("[]")] {
        let report = upgrade(json!({}), |root| {
            if let Some(bad) = bad {
                fs::write(
                    root.join("runtimes")
                        .join(OLD)
                        .join("thala/daemon.default.json"),
                    bad,
                )
                .unwrap();
            }
            shipped(
                root,
                NEW,
                "daemon.default.json",
                &json!({"gate_timeout_secs": 9000}),
            );
        });
        assert!(report.contains("無法比對設定"), "{report}");
        assert!(
            !report.contains("private") && !report.contains("gate_timeout_secs"),
            "{report}"
        );
    }
}
