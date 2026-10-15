use std::process::Command;

#[test]
fn s17c_1_thala_binaries_report_build_flavor_and_source_tree() {
    let binaries = [
        ("thala-daemon", env!("CARGO_BIN_EXE_thala-daemon")),
        ("thala-core", env!("CARGO_BIN_EXE_thala-core")),
        ("thala", env!("CARGO_BIN_EXE_thala")),
    ];
    let expected_flavor = if cfg!(feature = "test-support") {
        "test_support"
    } else {
        "release"
    };
    let expected_source_tree = option_env!("THALA_BUILD_SOURCE_TREE")
        .filter(|value| !value.is_empty())
        .unwrap_or("unknown");

    for (name, binary) in binaries {
        let output = Command::new(binary)
            .arg("--build-info")
            .output()
            .unwrap_or_else(|error| panic!("failed to run {name} --build-info: {error}"));
        assert!(
            output.status.success(),
            "{name} --build-info failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let info: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{name} --build-info was not JSON: {error}"));
        assert_eq!(info["build_flavor"], expected_flavor, "{name}");
        assert_eq!(info["source_tree"], expected_source_tree, "{name}");

        let binary_bytes = std::fs::read(binary).expect("read Thala binary for build marker");
        assert_eq!(
            binary_bytes
                .windows(b"THALA_TEST_SUPPORT_BUILD".len())
                .any(|window| window == b"THALA_TEST_SUPPORT_BUILD"),
            cfg!(feature = "test-support"),
            "unexpected test-support marker in {name}"
        );
    }
}

#[test]
fn s17c_1_thala_build_info_keeps_normal_cli_arguments_intact() {
    let output = Command::new(env!("CARGO_BIN_EXE_thala"))
        .arg("--help")
        .output()
        .expect("run thala --help");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Thala 工作管理介面"));
}

#[test]
fn s17c_1_uids_env_locks_all_image_accounts_and_private_groups() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/uids.env");
    let contents = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let values = contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect::<std::collections::BTreeMap<_, _>>();

    let expected = [
        ("THALA_CORE_UID", "23003"),
        ("THALA_DISCOVERY_UID", "23010"),
        ("THALA_FORGE_UID", "23011"),
        ("THALA_RELEASE_PROBE_UID", "23012"),
        ("THALA_PLANNER_UIDS", "24000 24001 24002 24003"),
        (
            "THALA_BUILDER_UIDS",
            "24100 24101 24102 24103 24104 24105 24106 24107",
        ),
        ("THALA_REVIEWER_UIDS", "24200 24201 24202 24203"),
        ("THALA_CANDIDATE_TEST_UIDS", "24300 24301 24302 24303"),
    ];
    for (key, value) in expected {
        assert_eq!(values.get(key), Some(&value), "{key}");
    }
}

#[test]
fn s17c_1_versions_env_pins_requested_toolchain_and_harness_versions() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/versions.env");
    let contents = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let values = contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect::<std::collections::BTreeMap<_, _>>();

    let expected = [
        ("UBUNTU_VERSION", "24.04"),
        (
            "UBUNTU_DIGEST",
            "sha256:534baea6a22c03a63003dbc8dbe78fe34bc0d7e595d9a9dc9834884ff530eb55",
        ),
        ("UBUNTU_SNAPSHOT", "20260113T000000Z"),
        ("RUST_VERSION", "1.96.1"),
        ("NODE_VERSION", "22.20.0"),
        (
            "NODE_LINUX_X64_SHA256",
            "00bbd05e306ea68b6e13e17360d0e2f680b493ef95f2fea1c4296ff7437530bc",
        ),
        ("CODEX_VERSION", "0.162.1"),
        ("CLAUDE_VERSION", "2.1.300"),
        ("AGY_VERSION", "1.3.5"),
        ("GH_VERSION", "2.101.0"),
        (
            "GH_LINUX_AMD64_SHA256",
            "9bca2d1c16825f109907a23307628a2f0698fbf99662b73a5cf0b020293072b8",
        ),
        ("GIT_MIN_VERSION", "2.38"),
    ];
    for (key, value) in expected {
        assert_eq!(values.get(key), Some(&value), "{key}");
    }
}
