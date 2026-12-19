#[test]
fn c9_m4_build_has_no_real_legacy_adapter() {
    let root = tempfile::tempdir().unwrap();
    let exe = env!("CARGO_BIN_EXE_thala-installer");
    let list = std::process::Command::new(exe)
        .arg("--list-adapters")
        .env_clear()
        .output()
        .unwrap();
    #[cfg(all(unix, feature = "test-support"))]
    assert_eq!(String::from_utf8_lossy(&list.stdout).trim(), "fixture");
    #[cfg(all(
        unix,
        not(feature = "test-support"),
        not(feature = "replacement-install")
    ))]
    {
        let state = root.path().join("installer");
        let output = std::process::Command::new(exe)
            .args(["run", "--legacy", "fixture", "--legacy-root"])
            .arg(root.path().join("legacy"))
            .env_clear()
            .env("THALA_INSTALLER_STATE", &state)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("M4 無正式 legacy adapter（M6）"));
        assert!(!state.exists());
    }
    let _ = (root, list);
}

#[cfg(all(unix, feature = "replacement-install", not(feature = "test-support")))]
#[test]
fn c9_replacement_install_exposes_only_cortex() {
    let exe = env!("CARGO_BIN_EXE_thala-installer");
    let list = std::process::Command::new(exe)
        .arg("--list-adapters")
        .env_clear()
        .output()
        .unwrap();
    assert!(list.status.success());
    assert_eq!(String::from_utf8_lossy(&list.stdout).trim(), "cortex");

    let info = std::process::Command::new(exe)
        .arg("--build-info")
        .env_clear()
        .output()
        .unwrap();
    let info: serde_json::Value = serde_json::from_slice(&info.stdout).unwrap();
    assert_eq!(info["build_flavor"], "replacement_install");
    assert!(info.get("source_tree").is_some());
}

#[cfg(all(unix, feature = "replacement-install", not(feature = "test-support")))]
#[test]
fn c9_replacement_install_rejects_fixture_without_state() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_thala-installer"))
        .args(["run", "--legacy", "fixture", "--legacy-root"])
        .arg(root.path().join("legacy"))
        .env_clear()
        .env("THALA_INSTALLER_STATE", &state)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("此產物只支援 cortex"));
    assert!(!state.exists());
}

#[cfg(all(unix, feature = "replacement-install", not(feature = "test-support")))]
#[test]
fn c9_replacement_install_rejects_fixture_without_legacy_root_or_state() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_thala-installer"))
        .args(["run", "--legacy", "fixture"])
        .env_clear()
        .env("THALA_INSTALLER_STATE", &state)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("此產物只支援 cortex"));
    assert!(!state.exists());
}

#[cfg(all(unix, feature = "replacement-install", not(feature = "test-support")))]
#[test]
fn c9_replacement_install_compiles_out_crash_branches() {
    let host = include_str!("../src/installer/host.rs");
    assert!(host.contains("#[cfg(feature = \"test-support\")]\n        if self.kill_point"));
    assert!(host.contains("#[cfg(feature = \"test-support\")]\n        if self.kill_seq"));
}

#[cfg(all(unix, feature = "replacement-install", not(feature = "test-support")))]
#[test]
fn c9_replacement_install_has_no_test_marker_or_kill_injection() {
    let exe = env!("CARGO_BIN_EXE_thala-installer");
    let bytes = std::fs::read(exe).unwrap();
    assert!(!bytes
        .windows(b"THALA_TEST_SUPPORT_BUILD".len())
        .any(|w| w == b"THALA_TEST_SUPPORT_BUILD"));

    let root = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(exe)
        .args(["run", "--legacy", "cortex", "--config"])
        .arg(root.path().join("missing.json"))
        .env_clear()
        .env("THALA_INSTALLER_STATE", root.path().join("state"))
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_INSTALLER_KILL_POINT", "fence")
        .env("THALA_INSTALLER_KILL_SEQ", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("KILL"));
    assert!(!stderr.contains("注入"));
}

#[cfg(unix)]
#[test]
fn c9_installer_build_flavor_has_the_image_attestation_marker() {
    for exe in [
        env!("CARGO_BIN_EXE_thala-installer"),
        env!("CARGO_BIN_EXE_thala-fake-legacy"),
    ] {
        let output = std::process::Command::new(exe)
            .arg("--build-info")
            .env_clear()
            .output()
            .unwrap();
        assert!(output.status.success());
        let info: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            info["build_flavor"],
            if cfg!(feature = "test-support") {
                "test_support"
            } else if cfg!(all(unix, feature = "replacement-install"))
                && exe.ends_with("thala-installer")
            {
                "replacement_install"
            } else {
                "release"
            }
        );
        let bytes = std::fs::read(exe).unwrap();
        assert_eq!(
            bytes
                .windows(b"THALA_TEST_SUPPORT_BUILD".len())
                .any(|w| w == b"THALA_TEST_SUPPORT_BUILD"),
            cfg!(feature = "test-support"),
            "{exe}"
        );
    }
}
