//! `toolchain_executables.python3` 指向虛擬環境時，job 內要看得到該環境的套件（#224）。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use common::TestRuntime;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

#[test]
fn job_python_uses_the_configured_virtual_environment() {
    let runtime = TestRuntime::new().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .unwrap();
    let mut launch = common::daemon::prompt_launch(&runtime, &scenario).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    // 路徑含空白與單引號，確認啟動檔有正確引用。
    let venv = runtime.root.path().join("it's a venv");
    assert!(Command::new(&config.toolchain_executables["python3"])
        .args(["-m", "venv", "--without-pip"])
        .arg(&venv)
        .status()
        .unwrap()
        .success());
    let python = fs::read_dir(venv.join("lib"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.join("site-packages").is_dir())
        .unwrap();
    fs::write(python.join("site-packages/only_in_venv.py"), "VALUE = 7\n").unwrap();
    config.toolchain_executables.insert(
        "python3".into(),
        venv.join("bin/python3").to_string_lossy().into_owned(),
    );

    let result = runtime.root.path().join("result");
    let shim = runtime.fake_harness_dir.join("codex-venv-shim");
    // 參數要原樣傳入，包含空白。
    fs::write(
        &shim,
        "#!/usr/bin/env python3\nimport only_in_venv, os, subprocess, sys\n\
         out = subprocess.check_output(['python3', '-c', 'import only_in_venv, sys; print(only_in_venv.VALUE, sys.argv[1:])', 'a b', ''], text=True)\n\
         open(os.environ['FAKE_SHIM_RESULT'], 'w').write(f'{only_in_venv.VALUE} {out}')\n",
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
    let shim = shim.canonicalize().unwrap().to_string_lossy().into_owned();
    config
        .harness_executables
        .insert(thala_domain::agent::HarnessKind::Codex, shim.clone());
    launch.argv = vec![shim];
    launch.env.insert(
        "FAKE_SHIM_RESULT".into(),
        result.to_string_lossy().into_owned(),
    );
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("venv-launch");
    common::write_launch(&runtime_dir, &launch).unwrap();
    common::daemon::write_prompt(&runtime_dir, "prompt\n").unwrap();

    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();

    assert_eq!(terminal.exit_code, Some(0), "terminal={terminal:?}");
    assert_eq!(fs::read_to_string(result).unwrap(), "7 7 ['a b', '']\n");
}
