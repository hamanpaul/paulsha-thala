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
        ("UBUNTU_BASE_CREATED", "2026-09-18"),
        ("UBUNTU_SNAPSHOT", "20260920T000000Z"),
        ("CA_CERTIFICATES_VERSION", "20260601~24.04.1"),
        ("RUST_VERSION", "1.96.1"),
        ("NODE_VERSION", "22.20.0"),
        (
            "NODE_LINUX_X64_SHA256",
            "00bbd05e306ea68b6e13e17360d0e2f680b493ef95f2fea1c4296ff7437530bc",
        ),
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
    let snapshot_day = values["UBUNTU_SNAPSHOT"].split('T').next().unwrap();
    let base_day = values["UBUNTU_BASE_CREATED"].replace('-', "");
    assert!(
        snapshot_day >= base_day.as_str(),
        "snapshot predates locked base image"
    );
}

#[test]
fn s17c_1_dockerfile_arg_defaults_match_versions_env() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let values = std::fs::read_to_string(root.join("docker/versions.env"))
        .expect("read versions.env")
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect::<std::collections::BTreeMap<_, _>>();
    let dockerfile =
        std::fs::read_to_string(root.join("docker/Dockerfile")).expect("read Dockerfile");

    for key in [
        "UBUNTU_VERSION",
        "UBUNTU_DIGEST",
        "UBUNTU_BASE_CREATED",
        "UBUNTU_SNAPSHOT",
        "CA_CERTIFICATES_VERSION",
        "RUST_VERSION",
        "RUST_DIGEST",
        "NODE_VERSION",
        "NODE_LINUX_X64_SHA256",
        "CODEX_VERSION",
        "CLAUDE_VERSION",
        "AGY_VERSION",
        "PI_VERSION",
        "GH_VERSION",
        "GH_LINUX_AMD64_SHA256",
        "GIT_MIN_VERSION",
    ] {
        let expected = values
            .get(key)
            .unwrap_or_else(|| panic!("versions.env is missing {key}"));
        let prefix = format!("ARG {key}=");
        let default = dockerfile
            .lines()
            .find_map(|line| line.strip_prefix(&prefix))
            .unwrap_or_else(|| panic!("Dockerfile is missing default for {key}"));
        assert_eq!(
            default, expected,
            "Dockerfile ARG {key} drifted from versions.env"
        );
    }

    assert!(dockerfile.contains(
        "COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt"
    ));
    assert!(dockerfile.contains("Acquire::Retries \"5\";"));
    assert!(dockerfile.contains("ca-certificates=${CA_CERTIFICATES_VERSION}"));
}

#[test]
#[cfg(target_os = "linux")]
fn s17c_1_generated_default_config_keeps_rustup_home_in_job_environment() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = std::env::temp_dir().join(format!(
        "thala-default-config-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let harness_dir = temp.join("harness");
    std::fs::create_dir_all(&harness_dir).unwrap();
    for name in ["codex", "claude", "agy", "pi", "copilot"] {
        std::fs::copy(
            root.join(format!("crates/thala-daemon/harness/{name}.json")),
            harness_dir.join(format!("{name}.json")),
        )
        .unwrap();
    }
    let output = temp.join("daemon.json");
    let result = Command::new("python3")
        .arg(root.join("docker/generate-default-config.py"))
        .arg(&harness_dir)
        .arg(&output)
        .output()
        .expect("run default-config generator");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&output).unwrap()).expect("generated JSON");
    assert_eq!(config["inherited_env"]["RUSTUP_HOME"], "/opt/rust/rustup");
    assert!(config["inherited_env"]["CARGO_HOME"].is_null());
    let copilot = config["harness_tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|table| table["harness"] == "copilot")
        .expect("generated config includes Copilot");
    assert_eq!(copilot["dispatch_enabled"], false);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn s17c_1_fake_harness_wrappers_are_physical_and_keep_identity_without_ambient_env() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = std::env::temp_dir().join(format!(
        "thala-harness-wrappers-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let bin_dir = temp.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let generator = Command::new("python3")
        .arg(root.join("docker/generate-ci-harness-wrappers.py"))
        .arg("--versions-env")
        .arg(root.join("docker/versions.env"))
        .arg("--bin-dir")
        .arg(&bin_dir)
        .output()
        .expect("run CI harness wrapper generator");
    assert!(
        generator.status.success(),
        "{}",
        String::from_utf8_lossy(&generator.stderr)
    );

    let versions = std::fs::read_to_string(root.join("docker/versions.env")).unwrap();
    let values: std::collections::BTreeMap<_, _> = versions
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();
    for (name, expected) in [
        ("codex", format!("codex-cli {}", values["CODEX_VERSION"])),
        (
            "claude",
            format!("{} (Claude Code)", values["CLAUDE_VERSION"]),
        ),
        ("agy", format!("agy {}", values["AGY_VERSION"])),
        ("pi", format!("pi {}", values["PI_VERSION"])),
    ] {
        let path = bin_dir.join(name);
        let metadata = std::fs::symlink_metadata(&path).expect("generated harness wrapper");
        assert!(
            metadata.is_file() && !metadata.file_type().is_symlink(),
            "{name}"
        );
        let output = Command::new(&path)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg("--version")
            .output()
            .unwrap_or_else(|error| panic!("run {name} wrapper: {error}"));
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            expected,
            "{name}"
        );
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn s17c_1_uid_file_core_uid_parser_returns_validated_decimal_uid() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let result = Command::new("python3")
        .arg(root.join("docker/create-accounts.py"))
        .arg("--uids-env")
        .arg(root.join("docker/uids.env"))
        .arg("--print-core-uid")
        .output()
        .expect("run image UID parser");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "23003");
}

#[test]
#[cfg(target_os = "linux")]
fn s17c_1_build_script_marks_dirty_tree_unknown_even_with_external_revision() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = std::env::temp_dir().join(format!(
        "thala-build-source-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let repo = temp.join("repo");
    let docker_dir = repo.join("docker");
    let fake_bin = temp.join("bin");
    std::fs::create_dir_all(&docker_dir).unwrap();
    std::fs::create_dir_all(&fake_bin).unwrap();
    std::fs::copy(root.join("docker/build.sh"), docker_dir.join("build.sh")).unwrap();
    std::fs::copy(
        root.join("docker/versions.env"),
        docker_dir.join("versions.env"),
    )
    .unwrap();
    let contract = repo.join("scripts/container/thala-ctl.d");
    std::fs::create_dir_all(&contract).unwrap();
    std::fs::copy(
        root.join("scripts/container/thala-ctl.d/image-contract.py"),
        contract.join("image-contract.py"),
    )
    .unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .expect("run git for temporary source tree");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    git(&["init", "--quiet", "--initial-branch=main"]);
    git(&["config", "user.name", "WP4a-1 test"]);
    git(&["config", "user.email", "wp4a1-test@example.invalid"]);
    std::fs::write(repo.join("tracked-source.txt"), "baseline\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "baseline"]);
    let requested = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_owned();
    std::fs::write(repo.join("tracked-source.txt"), "dirty\n").unwrap();

    let args_path = temp.join("docker-args.txt");
    let fake_docker = fake_bin.join("docker");
    std::fs::write(
        &fake_docker,
        r#"#!/bin/sh
for arg in "$@"; do
  case "$arg" in type=local,dest=*) dest="${arg#type=local,dest=}"; printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}' > "$dest/build-info.json"; exit 0;; esac
done
case "$1" in
  image) printf '%s\n' '{"thala.daemon-protocol":"1","thala.monitor-wire":"3","thala.schema-range":"5..=6"}'; exit 0;;
  run) case "$*" in *--build-info*) printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}';; *) printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_version":6}';; esac; exit 0;;
  tag) exit 0;;
esac
previous=""
for arg in "$@"; do
  if [ "$previous" = --iidfile ]; then printf 'sha256:fixture\n' > "$arg"; fi
  previous="$arg"
done
printf '%s\n' "$@" > "$WP4A1_DOCKER_ARGS"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let result = Command::new("bash")
        .arg(docker_dir.join("build.sh"))
        .args(["--target", "ci-release", "--tag", "thala-dirty-source-test"])
        .env("PATH", path)
        .env("WP4A1_DOCKER_ARGS", &args_path)
        .env("THALA_BUILD_SOURCE_TREE", requested)
        .output()
        .expect("run docker build script with docker stub");
    let docker_args = std::fs::read_to_string(&args_path).unwrap_or_default();
    std::fs::remove_dir_all(temp).unwrap();

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        docker_args
            .lines()
            .any(|line| line == "THALA_BUILD_SOURCE_TREE=unknown"),
        "{docker_args}"
    );
}

#[test]
fn runtime_base_revision_follows_package_install_and_reaches_targets() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dockerfile = std::fs::read_to_string(root.join("docker/Dockerfile")).unwrap();
    let mut stages = std::collections::BTreeMap::new();
    let mut current = "";
    for line in dockerfile.lines() {
        if let Some(from) = line.strip_prefix("FROM ") {
            if let Some((parent, name)) = from.split_once(" AS ") {
                current = name.trim();
                stages.insert(current, (parent.trim(), String::new()));
            }
        } else if let Some((_, body)) = stages.get_mut(current) {
            body.push_str(line);
            body.push('\n');
        }
    }
    let (_, runtime) = stages.get("runtime-base").unwrap();
    let install = runtime.find("apt-get install").unwrap();
    let run = runtime[..install].rfind("\nRUN ").unwrap();
    let run_end = runtime[install..]
        .lines()
        .scan(install, |offset, line| {
            let end = *offset + line.len();
            *offset = end + 1;
            Some((end, line))
        })
        .find(|(_, line)| !line.trim_end().ends_with('\\'))
        .unwrap()
        .0;
    assert!(run < install);
    assert!(runtime.find("THALA_BUILD_SOURCE_TREE").unwrap() > run_end);
    assert!(runtime.contains("org.opencontainers.image.revision=\"${THALA_BUILD_SOURCE_TREE}\""));
    assert!(runtime.contains("THALA_BUILD_SOURCE_TREE=${THALA_BUILD_SOURCE_TREE}"));
    for target in ["prod", "ci-release", "ci-test"] {
        let (parent, body) = stages.get(target).unwrap();
        assert_eq!(*parent, "runtime-base", "{target}");
        assert!(
            !body.contains("org.opencontainers.image.revision="),
            "{target}"
        );
        assert!(!body.contains("THALA_BUILD_SOURCE_TREE="), "{target}");
    }
}

#[test]
fn daemon_build_info_reports_schema_contract() {
    let output = Command::new(env!("CARGO_BIN_EXE_thala-daemon"))
        .arg("--build-info")
        .output()
        .expect("run daemon --build-info");
    assert!(output.status.success());
    let info: serde_json::Value = serde_json::from_slice(&output.stdout).expect("build info JSON");
    assert_eq!(
        info["daemon_protocol"],
        thala_daemon::release::DAEMON_PROTOCOL
    );
    assert_eq!(info["monitor_wire"], thala_daemon::release::MONITOR_WIRE);
    assert!(info["build_flavor"].is_string());
    assert!(info["source_tree"].is_string());
    if cfg!(feature = "test-support") {
        assert!(info["build_marker"].is_string());
    }
    let range: thala_domain::release::SchemaRangeRecord =
        serde_json::from_value(info["schema_contract"]["range"].clone()).expect("schema range");
    assert_eq!(range, thala_daemon::release::daemon_schema_range());
    let target = thala_store::migrate::MIGRATIONS.last().unwrap().0;
    assert_eq!(info["schema_contract"]["migration_target"], target);
    assert!(range.writable_max >= target);
}
