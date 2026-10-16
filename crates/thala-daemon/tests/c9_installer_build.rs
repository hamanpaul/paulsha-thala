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
    #[cfg(all(unix, not(feature = "test-support")))]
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
