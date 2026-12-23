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

#[test]
fn real_cargo_test_runtime_environment_matches_gate() {
    use std::{collections::BTreeSet, process::Command};

    // 這些是目前刻意不補的 cargo、rustup 與動態連結器環境。
    const ALLOWED: &[&str] = &[
        "CARGO_PKG_*",
        "LD_LIBRARY_PATH",
        "RUSTUP_*",
        "RUST_RECURSION_COUNT",
        "SSL_CERT_*",
    ];
    let runtime = common::TestRuntime::new().unwrap();
    let root = &runtime.repo_dir;
    let package = root.join("pkga");
    let dependency = root.join("dependency");
    for dir in [
        package.join("src"),
        package.join("tests"),
        dependency.join("src"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"pkga\", \"dependency\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(package.join("Cargo.toml"), "[package]\nname = \"pkg-a\"\nversion = \"1.2.3-beta.1\"\nedition = \"2021\"\n[dependencies]\ndependency = { path = \"../dependency\" }\n").unwrap();
    fs::write(
        dependency.join("Cargo.toml"),
        "[package]\nname = \"dependency\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        package.join("src/lib.rs"),
        "pub fn value() -> u8 { dependency::value() }\n",
    )
    .unwrap();
    fs::write(
        dependency.join("src/lib.rs"),
        "pub fn value() -> u8 { 1 }\n",
    )
    .unwrap();
    fs::write(package.join("build.rs"), "fn main() { println!(\"cargo:rustc-env=FROM_BUILD_RS=yes\"); println!(\"cargo:rustc-link-search=native={}\", std::env::var(\"OUT_DIR\").unwrap()); }\n").unwrap();
    fs::write(
        package.join("tests/environment.rs"),
        r#"
#[test]
fn capture() {
    assert_eq!(pkg_a::value(), 1);
    let mut lines = vec![std::env::current_dir().unwrap().to_string_lossy().into_owned()];
    for (key, value) in std::env::vars() { lines.push(format!("{key}={value}")); }
    std::fs::write(std::env::var("ENV_OUTPUT").unwrap(), lines.join("\n")).unwrap();
}
"#,
    )
    .unwrap();
    let git = thala_git::cli::GitCli::open(root.clone()).unwrap();
    let baseline = git.tracked_file_baseline(root).unwrap();
    let runtime_dir = runtime.root.path().join("real-cargo-job");
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let direct_output = runtime.root.path().join("direct-env");
    let gate_output = runtime.root.path().join("gate-env");
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&"real-cargo-env")),
            command: "cargo test -p pkg-a --test environment".into(),
            required_environment: format!("ENV_OUTPUT={}", gate_output.display()),
            runner: Some(GateRunnerKind::CargoTest),
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    );
    launch.worktree_path = Some(root.to_string_lossy().into_owned());
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.timeout_secs = 120;
    let (cargo, rustc) = common::direct_rust_toolchain().expect("需要真實 cargo 與 rustc");
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    config
        .toolchain_executables
        .insert("rustc".into(), rustc.to_string_lossy().into_owned());
    let mut direct = Command::new(&cargo);
    thala_daemon::wrapper::test_configure_job_environment(&mut direct, &launch, &config).unwrap();
    direct.env("ENV_OUTPUT", &direct_output);
    let basic: BTreeSet<_> = direct
        .get_envs()
        .filter_map(|(key, value)| value.map(|_| key.to_string_lossy().into_owned()))
        .collect();
    let result = direct
        .args(["test", "-p", "pkg-a", "--test", "environment"])
        .current_dir(root)
        .output()
        .expect("無法執行真實 cargo");
    assert!(
        result.status.success(),
        "真實 cargo test 失敗: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    let parse = |path: &std::path::Path| {
        let contents = fs::read_to_string(path).unwrap();
        let mut lines = contents.lines();
        let cwd = lines.next().unwrap().to_owned();
        let vars: BTreeMap<String, String> = lines
            .map(|line| {
                let (key, value) = line.split_once('=').unwrap();
                (key.to_owned(), value.to_owned())
            })
            .collect();
        (cwd, vars)
    };
    let (direct_cwd, direct_env) = parse(&direct_output);
    let (gate_cwd, gate_env) = parse(&gate_output);
    assert_eq!(direct_cwd, gate_cwd);
    let allowed = |key: &str| {
        ALLOWED.iter().any(|entry| {
            entry
                .strip_suffix('*')
                .map_or(key == *entry, |prefix| key.starts_with(prefix))
        })
    };
    let differences: Vec<_> = direct_env
        .iter()
        .filter(|(key, value)| {
            !basic.contains(*key) && !allowed(key) && gate_env.get(*key) != Some(*value)
        })
        .map(|(key, _)| key.as_str())
        .collect();
    assert!(
        differences.is_empty(),
        "cargo 執行期環境差異的鍵：{differences:?}"
    );
    assert_eq!(
        direct_env.get("FROM_BUILD_RS").map(String::as_str),
        Some("yes")
    );
    assert!(
        direct_env.contains_key("CARGO") && direct_env.get("CARGO") == gate_env.get("CARGO"),
        "cargo 執行期環境差異的鍵：CARGO"
    );
}

#[test]
fn cargo_test_isolates_git_objects_for_local_isolation_modes() {
    use thala_domain::job::JobIsolation;
    for isolation in [JobIsolation::UidSeparated, JobIsolation::SameUidOptIn] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = &runtime.repo_dir;
        let manifest = worktree.join("Cargo.toml");
        fs::write(&manifest, "").unwrap();
        let git = thala_git::cli::GitCli::open(worktree.clone()).unwrap();
        let baseline = git.tracked_file_baseline(worktree).unwrap();
        let runtime_dir = runtime.root.path().join("job");
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let objects = runtime.root.path().join("objects");
        let alternates = runtime.root.path().join("alternates");
        let env = BTreeMap::from([
            (
                "GIT_OBJECT_DIRECTORY".into(),
                objects.to_string_lossy().into_owned(),
            ),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
                alternates.to_string_lossy().into_owned(),
            ),
        ]);
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: GateIdentity(Digest::of(&"git-env")),
                command: "cargo test --tests".into(),
                required_environment: String::new(),
                runner: Some(GateRunnerKind::CargoTest),
            },
            Vec::new(),
            env,
            None,
        );
        launch.isolation = isolation;
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        launch.checkout_baseline_digest = Some(Digest::of(&baseline));
        let build_marker = runtime.root.path().join("build-marker");
        let test_marker = runtime.root.path().join("test-marker");
        let executable = worktree.join("target/debug/deps/fixture");
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"${{GIT_OBJECT_DIRECTORY-unset}}\" \"${{GIT_ALTERNATE_OBJECT_DIRECTORIES-unset}}\" > '{}'\n", test_marker.display());
        let messages = [
            serde_json::json!({"reason":"compiler-artifact", "profile":{"test":true}, "executable":executable, "manifest_path":manifest, "package_id":"chosen"}),
            serde_json::json!({"reason":"build-finished", "success":true}),
        ];
        let fake_cargo = runtime.root.path().join("fake-cargo");
        let source = format!("#!{}\nimport os\nopen({}, 'w').write(os.environ.get('GIT_OBJECT_DIRECTORY', 'unset') + '\\n' + os.environ.get('GIT_ALTERNATE_OBJECT_DIRECTORIES', 'unset') + '\\n')\np={}\nos.makedirs(os.path.dirname(p), exist_ok=True)\nopen(p, 'w').write({})\nos.chmod(p, 0o755)\nprint({})\n", common::required_python().display(), serde_json::to_string(&build_marker).unwrap(), serde_json::to_string(&executable).unwrap(), serde_json::to_string(&script).unwrap(), serde_json::to_string(&messages.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap());
        fs::write(&fake_cargo, source).unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
        let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
        assert_eq!(
            fs::read_to_string(build_marker).unwrap(),
            format!("{}\n{}\n", objects.display(), alternates.display())
        );
        assert_eq!(fs::read_to_string(test_marker).unwrap(), "unset\nunset\n");
    }
}

#[test]
fn cargo_test_cargo_settings_follow_local_isolation() {
    use thala_domain::job::JobIsolation;
    for isolation in [JobIsolation::UidSeparated, JobIsolation::SameUidOptIn] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = &runtime.repo_dir;
        let manifest = worktree.join("Cargo.toml");
        fs::write(&manifest, "").unwrap();
        let git = thala_git::cli::GitCli::open(worktree.clone()).unwrap();
        let baseline = git.tracked_file_baseline(worktree).unwrap();
        let runtime_dir = runtime.root.path().join("job");
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let objects = runtime.root.path().join("objects");
        let alternates = runtime.root.path().join("alternates");
        let mut env = BTreeMap::from([
            (
                "GIT_OBJECT_DIRECTORY".into(),
                objects.to_string_lossy().into_owned(),
            ),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
                alternates.to_string_lossy().into_owned(),
            ),
        ]);
        env.insert("CARGO_INCREMENTAL".into(), "1".into());
        if isolation == JobIsolation::SameUidOptIn {
            env.remove("GIT_OBJECT_DIRECTORY");
            env.remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
        }
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: GateIdentity(Digest::of(&"git-env")),
                command: "cargo test --tests".into(),
                required_environment: String::new(),
                runner: Some(GateRunnerKind::CargoTest),
            },
            Vec::new(),
            env,
            None,
        );
        launch.isolation = isolation;
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        launch.checkout_baseline_digest = Some(Digest::of(&baseline));
        let build_marker = runtime.root.path().join("build-marker");
        let test_marker = runtime.root.path().join("test-marker");
        let executable = worktree.join("target/debug/deps/fixture");
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"${{CARGO_INCREMENTAL-unset}}\" \"${{CARGO_PROFILE_DEV_DEBUG-unset}}\" \"${{CARGO_PROFILE_TEST_DEBUG-unset}}\" > '{}'\n", test_marker.display());
        let messages = [
            serde_json::json!({"reason":"compiler-artifact", "profile":{"test":true}, "executable":executable, "manifest_path":manifest, "package_id":"chosen"}),
            serde_json::json!({"reason":"build-finished", "success":true}),
        ];
        let fake_cargo = runtime.root.path().join("fake-cargo");
        let source = format!("#!{}\nimport os\nopen({}, 'w').write('\\n'.join(os.environ.get(k, 'unset') for k in ['CARGO_INCREMENTAL', 'CARGO_PROFILE_DEV_DEBUG', 'CARGO_PROFILE_TEST_DEBUG']) + '\\n')\np={}\nos.makedirs(os.path.dirname(p), exist_ok=True)\nopen(p, 'w').write({})\nos.chmod(p, 0o755)\nprint({})\n", common::required_python().display(), serde_json::to_string(&build_marker).unwrap(), serde_json::to_string(&executable).unwrap(), serde_json::to_string(&script).unwrap(), serde_json::to_string(&messages.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap());
        fs::write(&fake_cargo, source).unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
        let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
        let expected = if isolation == JobIsolation::UidSeparated {
            "0\n0\n0\n"
        } else {
            "1\nunset\nunset\n"
        };
        assert_eq!(fs::read_to_string(build_marker).unwrap(), expected);
        assert_eq!(fs::read_to_string(test_marker).unwrap(), expected);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cargo_test_reaps_adopted_children_for_leased_and_managed_same_uid_jobs() {
    use thala_domain::job::JobIsolation;

    for (isolation, managed, expected, iterations) in [
        (JobIsolation::UidSeparated, false, "reaped", 50),
        (JobIsolation::SameUidOptIn, true, "reaped", 50),
        (JobIsolation::SameUidOptIn, false, "zombie", 15),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = &runtime.repo_dir;
        let manifest = worktree.join("Cargo.toml");
        fs::write(&manifest, "").unwrap();
        let git = thala_git::cli::GitCli::open(worktree.clone()).unwrap();
        let baseline = git.tracked_file_baseline(worktree).unwrap();
        let runtime_dir = runtime.root.path().join("job");
        fs::create_dir_all(&runtime_dir).unwrap();
        thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
            .unwrap();
        let mut env = BTreeMap::new();
        if isolation == JobIsolation::UidSeparated {
            env.insert(
                "GIT_OBJECT_DIRECTORY".into(),
                runtime
                    .root
                    .path()
                    .join("objects")
                    .to_string_lossy()
                    .into_owned(),
            );
            env.insert(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
                runtime
                    .root
                    .path()
                    .join("alternates")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Gate {
                gate: GateIdentity(Digest::of(&"reaping")),
                command: "cargo test --tests".into(),
                required_environment: String::new(),
                runner: Some(GateRunnerKind::CargoTest),
            },
            Vec::new(),
            env,
            None,
        );
        launch.isolation = isolation;
        launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
        launch.checkout_baseline_digest = Some(Digest::of(&baseline));
        let marker = runtime.root.path().join("marker");
        let pidfile = runtime.root.path().join("pid");
        let executable = worktree.join("target/debug/deps/fixture");
        let script = format!("#!/bin/sh\n(sleep 0.2 & echo $! > '{}')\npid=$(cat '{}')\ni=0\nwhile [ $i -lt {} ]; do\n  if [ ! -e /proc/$pid ]; then echo reaped > '{}'; exit 0; fi\n  sleep 0.1\n  i=$((i + 1))\ndone\necho zombie > '{}'\n", pidfile.display(), pidfile.display(), iterations, marker.display(), marker.display());
        let messages = [
            serde_json::json!({"reason":"compiler-artifact", "profile":{"test":true}, "executable":executable, "manifest_path":manifest, "package_id":"chosen"}),
            serde_json::json!({"reason":"build-finished", "success":true}),
        ];
        let fake_cargo = runtime.root.path().join("fake-cargo");
        let source = format!("#!{}\nimport os\np={}\nos.makedirs(os.path.dirname(p), exist_ok=True)\nopen(p, 'w').write({})\nos.chmod(p, 0o755)\nprint({})\n", common::required_python().display(), serde_json::to_string(&executable).unwrap(), serde_json::to_string(&script).unwrap(), serde_json::to_string(&messages.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap());
        fs::write(&fake_cargo, source).unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.managed_release = managed;
        if managed {
            let program = runtime.root.path().join("program");
            fs::create_dir_all(program.join("cargo-vendor")).unwrap();
            config.paths.program_root = program.to_string_lossy().into_owned();
        }
        config
            .toolchain_executables
            .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
        let (exit, _, _, _, _, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
        assert_eq!(fs::read_to_string(marker).unwrap().trim(), expected);
    }
}
