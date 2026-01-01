#![cfg(all(unix, feature = "test-support"))]
mod common;

use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};
use thala_domain::{agent::GateRunnerKind, digest::Digest, gate::GateIdentity, job::LaunchKind};

#[test]
fn cargo_test_uses_package_directory_and_build_script_environment() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = &runtime.repo_dir;
    let package = worktree.join("package");
    fs::create_dir_all(&package).unwrap();
    let manifest = package.join("Cargo.toml");
    fs::write(&manifest, "").unwrap();
    let git = thala_git::cli::GitCli::open(worktree.clone()).unwrap();
    let baseline = git.tracked_file_baseline(worktree).unwrap();
    let runtime_dir = runtime.root.path().join("gate-env-job");
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&"cargo-env")),
            command: "cargo test --tests".into(),
            required_environment: "FROM_BUILD=old".into(),
            runner: Some(GateRunnerKind::CargoTest),
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    );
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    let marker = runtime.root.path().join("marker");
    let executable = worktree.join("target/debug/deps/test-fixture");
    let fake_cargo = runtime.root.path().join("fake-cargo");
    let script = format!("#!/bin/sh\npwd > '{}'\nprintf '%s\\n' \"$CARGO\" \"$CARGO_MANIFEST_DIR\" \"$CARGO_MANIFEST_PATH\" \"$OUT_DIR\" \"$FROM_BUILD\" >> '{}'\n", marker.display(), marker.display());
    let messages = [
        serde_json::json!({"reason":"compiler-artifact", "profile":{"test":true}, "executable":executable, "manifest_path":manifest, "package_id":"chosen"}),
        serde_json::json!({"reason":"build-script-executed", "package_id":"chosen", "out_dir":"chosen-output", "env":[["FROM_BUILD","new"]]}),
        serde_json::json!({"reason":"build-finished", "success":true}),
    ];
    let python = common::required_python();
    let source = format!("#!{}\nimport os\np={}\nos.makedirs(os.path.dirname(p), exist_ok=True)\nopen(p, 'w').write({})\nos.chmod(p, 0o755)\nprint({})\n", python.display(), serde_json::to_string(&executable).unwrap(), serde_json::to_string(&script).unwrap(), serde_json::to_string(&messages.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap());
    fs::write(&fake_cargo, source).unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
    let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    let actual = fs::read_to_string(marker).unwrap();
    let expected = format!(
        "{}\n{}\n{}\n{}\nchosen-output\nnew\n",
        package.display(),
        fake_cargo.display(),
        package.display(),
        manifest.display()
    );
    assert_eq!(actual, expected);
}

#[test]
fn cargo_environment_rejects_reserved_manifest_keys() {
    for key in [
        "CARGO_MANIFEST_DIR",
        "cargo_manifest_dir",
        "CaRgO_MaNiFeSt_DiR",
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: GateIdentity(Digest::of(&"reserved")),
                command: "cargo test --tests".into(),
                required_environment: format!("{key}=ignored"),
                runner: Some(GateRunnerKind::CargoTest),
            },
            Vec::new(),
            BTreeMap::new(),
            None,
        );
        let result = common::run_gate(
            &launch,
            &common::daemon_config(&runtime).unwrap(),
            &runtime.root.path().join("job"),
        );
        assert!(result.is_err(), "{key} must be rejected");
    }
}

#[test]
fn cargo_environment_proxy_manifest_and_package_cases() {
    use std::os::unix::fs::symlink;
    for case in [
        "order-a",
        "order-b",
        "proxy",
        "proxy-fail",
        "outside",
        "symlink",
        "missing",
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = &runtime.repo_dir;
        let package = worktree.join("package");
        fs::create_dir_all(&package).unwrap();
        let outside = runtime.root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let manifest = match case {
            "outside" => outside.join("Cargo.toml"),
            "symlink" => {
                symlink(&outside, worktree.join("escape")).unwrap();
                worktree.join("escape/Cargo.toml")
            }
            _ => package.join("Cargo.toml"),
        };
        fs::write(&manifest, "").unwrap();
        let git = thala_git::cli::GitCli::open(worktree.clone()).unwrap();
        let baseline = git.tracked_file_baseline(worktree).unwrap();
        let runtime_dir = runtime.root.path().join("job");
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: GateIdentity(Digest::of(&"cases")),
                command: "cargo test --tests".into(),
                required_environment: "FROM_BUILD=old".into(),
                runner: Some(GateRunnerKind::CargoTest),
            },
            Vec::new(),
            BTreeMap::new(),
            None,
        );
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        launch.checkout_baseline_digest = Some(Digest::of(&baseline));
        let marker = runtime.root.path().join("marker");
        let rustc_marker = runtime.root.path().join("rustc-marker");
        let executable = worktree.join("target/debug/deps/fixture");
        let script = format!("#!/bin/sh\npwd > '{}'\nprintf '%s\\n' \"${{CARGO-unset}}\" \"${{CARGO_MANIFEST_DIR-unset}}\" \"${{CARGO_MANIFEST_PATH-unset}}\" \"${{OUT_DIR-unset}}\" \"${{FROM_BUILD-unset}}\" >> '{}'\n", marker.display(), marker.display());
        let mut artifact = serde_json::json!({"reason":"compiler-artifact", "profile":{"test":true}, "executable":executable, "package_id":"chosen"});
        if case != "missing" {
            artifact["manifest_path"] = serde_json::json!(manifest);
        }
        let chosen = serde_json::json!({"reason":"build-script-executed", "package_id":"chosen", "out_dir":"chosen-output", "env":[["FROM_BUILD","new"]]});
        let other = serde_json::json!({"reason":"build-script-executed", "package_id":"other", "out_dir":"wrong-output", "env":[["FROM_BUILD","wrong"]]});
        let messages = if case == "order-b" {
            vec![artifact, other, chosen]
        } else {
            vec![artifact, chosen, other]
        };
        let lines = messages
            .iter()
            .chain(std::iter::once(
                &serde_json::json!({"reason":"build-finished", "success":true}),
            ))
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let sysroot = runtime.root.path().join("sysroot");
        fs::create_dir_all(sysroot.join("bin")).unwrap();
        fs::write(sysroot.join("bin/cargo"), "cargo").unwrap();
        let source = format!("#!{}\nimport os, sys\nif os.path.basename(sys.argv[0]) == 'rustc':\n open({}, 'w').write('called')\n print({})\n sys.exit({})\np={}\nos.makedirs(os.path.dirname(p), exist_ok=True)\nopen(p, 'w').write({})\nos.chmod(p, 0o755)\nprint({})\n", common::required_python().display(), serde_json::to_string(&rustc_marker).unwrap(), serde_json::to_string(&sysroot).unwrap(), if case == "proxy-fail" { 1 } else { 0 }, serde_json::to_string(&executable).unwrap(), serde_json::to_string(&script).unwrap(), serde_json::to_string(&lines).unwrap());
        let proxy = matches!(case, "proxy" | "proxy-fail" | "missing");
        let real = runtime
            .root
            .path()
            .join(if proxy { "rustup" } else { "fake-cargo" });
        fs::write(&real, source).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
        let cargo = if proxy {
            let p = runtime.root.path().join("cargo");
            symlink(&real, &p).unwrap();
            p
        } else {
            real.clone()
        };
        let rustc = runtime.root.path().join("rustc");
        symlink(&real, &rustc).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("cargo".into(), cargo.to_string_lossy().into_owned());
        config
            .toolchain_executables
            .insert("rustc".into(), rustc.to_string_lossy().into_owned());
        let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
        let diagnostics = common::gate_diagnostics(&runtime_dir);
        if matches!(case, "proxy-fail" | "outside" | "symlink") {
            assert_eq!(exit, Some(101), "{case}: {diagnostics}");
            assert!(!marker.exists(), "{case}");
            assert!(
                diagnostics.contains(if case == "proxy-fail" {
                    "could not resolve cargo"
                } else {
                    "manifest directory is invalid"
                }),
                "{diagnostics}"
            );
        } else {
            assert_eq!(exit, Some(0), "{case}: {diagnostics}");
            let actual = fs::read_to_string(&marker).unwrap();
            if case == "missing" {
                assert_eq!(
                    actual,
                    format!("{}\nunset\nunset\nunset\nunset\nold\n", worktree.display())
                );
                assert!(!rustc_marker.exists());
                assert!(diagnostics.contains("no manifest_path"));
            } else {
                let expected_cargo = if proxy {
                    sysroot.join("bin/cargo")
                } else {
                    cargo
                };
                assert_eq!(
                    actual,
                    format!(
                        "{}\n{}\n{}\n{}\nchosen-output\nnew\n",
                        package.display(),
                        expected_cargo.display(),
                        package.display(),
                        manifest.display()
                    ),
                    "{case}"
                );
                assert_eq!(rustc_marker.exists(), proxy);
            }
        }
    }
}
