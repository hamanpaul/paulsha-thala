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
