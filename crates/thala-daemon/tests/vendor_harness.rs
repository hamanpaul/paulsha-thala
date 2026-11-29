//! m4-wp14-vendor-rulings：本機 prod image 內含 agy（O-02，本機檔來源）與 pi（O-01，
//! npm lock）。這裡只測 repo 內的建置輸入與出貨設定，不跑 docker、不連網、不讀真實憑證。
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha256_hex(path: &Path) -> String {
    let output = Command::new("sha256sum").arg(path).output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()[..64].to_owned()
}

/// A clean temporary repository holding docker/build.sh, with a docker stub on PATH that
/// records its argv and a listing (with digests) of any `thala-vendor` build context.
struct BuildScriptFixture {
    temp: tempfile::TempDir,
}

struct BuildRun {
    output: Output,
    docker_args: Option<Vec<String>>,
    vendor_listing: Option<String>,
}

impl BuildScriptFixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let docker_dir = repo.join("docker");
        let fake_bin = temp.path().join("bin");
        std::fs::create_dir_all(&docker_dir).unwrap();
        std::fs::create_dir_all(&fake_bin).unwrap();
        for name in ["build.sh", "versions.env"] {
            std::fs::copy(repo_root().join("docker").join(name), docker_dir.join(name)).unwrap();
        }
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "user.name", "vendor harness test"]);
        git(&["config", "user.email", "vendor-harness@example.invalid"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "baseline"]);
        let docker = fake_bin.join("docker");
        std::fs::write(
            &docker,
            r#"#!/bin/sh
printf '%s\n' "$@" > "$VENDOR_TEST_DOCKER_ARGS"
for argument in "$@"; do
  case "$argument" in
    thala-vendor=*)
      directory="${argument#thala-vendor=}"
      (cd "$directory" && for entry in *; do printf '%s ' "$entry"; sha256sum < "$entry"; done) > "$VENDOR_TEST_LISTING"
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { temp }
    }

    fn vendor_file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.temp.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn run(&self, target: &str, env: &[(&str, &str)]) -> BuildRun {
        let args_path = self.temp.path().join("docker-args.txt");
        let listing_path = self.temp.path().join("vendor-listing.txt");
        let _ = std::fs::remove_file(&args_path);
        let _ = std::fs::remove_file(&listing_path);
        let mut command = Command::new("bash");
        command
            .arg(self.temp.path().join("repo/docker/build.sh"))
            .args(["--target", target, "--tag", "thala-ci-vendor-test"])
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.temp.path().join("bin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("TMPDIR", self.temp.path())
            .env("VENDOR_TEST_DOCKER_ARGS", &args_path)
            .env("VENDOR_TEST_LISTING", &listing_path);
        for name in [
            "THALA_AGY_FILE",
            "THALA_AGY_URL",
            "THALA_AGY_SHA256",
            "THALA_PI_URL",
            "THALA_PI_SHA256",
            "THALA_BUILD_SOURCE_TREE",
        ] {
            command.env_remove(name);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        BuildRun {
            output,
            docker_args: std::fs::read_to_string(&args_path)
                .ok()
                .map(|text| text.lines().map(str::to_owned).collect()),
            vendor_listing: std::fs::read_to_string(&listing_path).ok(),
        }
    }

    fn leftover_vendor_contexts(&self) -> Vec<String> {
        std::fs::read_dir(self.temp.path())
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.starts_with("thala-vendor."))
            .collect()
    }
}

fn stderr(run: &BuildRun) -> String {
    String::from_utf8_lossy(&run.output.stderr).into_owned()
}

#[test]
fn vendor_agy_file_source_feeds_verified_copy_through_build_context() {
    let fixture = BuildScriptFixture::new();
    let agy = fixture.vendor_file("agy-host", b"#!/bin/sh\necho 1.4.3\n");
    let digest = sha256_hex(&agy);

    let run = fixture.run(
        "prod",
        &[
            ("THALA_AGY_FILE", agy.to_str().unwrap()),
            ("THALA_AGY_SHA256", &digest),
        ],
    );

    assert!(run.output.status.success(), "{}", stderr(&run));
    let args = run.docker_args.expect("docker build was invoked");
    assert!(
        args.iter().any(|arg| arg.starts_with("thala-vendor=")),
        "{args:?}"
    );
    assert!(
        args.contains(&format!("THALA_AGY_SHA256={digest}")),
        "{args:?}"
    );
    assert!(
        args.contains(&"thala.harness-absent=".to_owned()),
        "{args:?}"
    );
    assert!(
        args.contains(&"THALA_HARNESS_ABSENT=".to_owned()),
        "{args:?}"
    );
    assert!(args.contains(&"PI_VERSION=1.3.0".to_owned()), "{args:?}");
    assert!(!args.iter().any(|arg| arg.starts_with("THALA_AGY_URL=")));
    assert!(!args.iter().any(|arg| arg.contains("THALA_AGY_FILE")));
    assert_eq!(
        run.vendor_listing.as_deref(),
        Some(format!("agy {digest}  -\n").as_str())
    );
    assert!(
        fixture.leftover_vendor_contexts().is_empty(),
        "the temporary build context is removed after the build"
    );
}

#[test]
fn vendor_agy_file_sha256_mismatch_is_refused_before_docker() {
    let fixture = BuildScriptFixture::new();
    let agy = fixture.vendor_file("agy-host", b"#!/bin/sh\necho 1.4.3\n");
    let wrong = "0".repeat(64);

    let run = fixture.run(
        "prod",
        &[
            ("THALA_AGY_FILE", agy.to_str().unwrap()),
            ("THALA_AGY_SHA256", &wrong),
        ],
    );

    assert_eq!(run.output.status.code(), Some(2), "{}", stderr(&run));
    assert!(
        stderr(&run).contains("sha256 does not match"),
        "{}",
        stderr(&run)
    );
    assert!(run.docker_args.is_none(), "docker must not run");
    assert!(fixture.leftover_vendor_contexts().is_empty());
}

#[test]
fn vendor_agy_file_rejects_ambiguous_or_incomplete_inputs() {
    let fixture = BuildScriptFixture::new();
    let agy = fixture.vendor_file("agy-host", b"agy");
    let digest = sha256_hex(&agy);
    let agy = agy.to_str().unwrap();
    let missing = fixture.temp.path().join("absent-agy");
    let directory = fixture.temp.path().join("bin");
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a str);
    let cases: Vec<Case> = vec![
        (
            "prod",
            vec![
                ("THALA_AGY_FILE", agy),
                ("THALA_AGY_SHA256", &digest),
                ("THALA_AGY_URL", "https://example.invalid/agy"),
            ],
            "mutually exclusive",
        ),
        (
            "prod",
            vec![("THALA_AGY_FILE", agy)],
            "requires THALA_AGY_SHA256",
        ),
        (
            "prod",
            vec![("THALA_AGY_FILE", agy), ("THALA_AGY_SHA256", "ABC")],
            "requires THALA_AGY_SHA256",
        ),
        (
            "prod",
            vec![
                ("THALA_AGY_FILE", missing.to_str().unwrap()),
                ("THALA_AGY_SHA256", &digest),
            ],
            "not a regular file",
        ),
        (
            "prod",
            vec![
                ("THALA_AGY_FILE", directory.to_str().unwrap()),
                ("THALA_AGY_SHA256", &digest),
            ],
            "not a regular file",
        ),
        (
            "ci-release",
            vec![("THALA_AGY_FILE", agy), ("THALA_AGY_SHA256", &digest)],
            "prod-only",
        ),
        (
            "prod",
            vec![("THALA_PI_URL", "https://example.invalid/pi")],
            "retired",
        ),
        ("prod", vec![("THALA_PI_SHA256", &digest)], "retired"),
    ];
    for (target, env, message) in cases {
        let run = fixture.run(target, &env);
        assert_eq!(
            run.output.status.code(),
            Some(2),
            "{env:?}: {}",
            stderr(&run)
        );
        assert!(stderr(&run).contains(message), "{env:?}: {}", stderr(&run));
        assert!(run.docker_args.is_none(), "{env:?}: docker must not run");
    }
    assert!(fixture.leftover_vendor_contexts().is_empty());
}

#[test]
fn vendor_agy_url_source_and_absence_keep_existing_behavior() {
    let fixture = BuildScriptFixture::new();
    let digest = "a".repeat(64);

    let url = fixture.run(
        "prod",
        &[
            ("THALA_AGY_URL", "https://example.invalid/agy"),
            ("THALA_AGY_SHA256", &digest),
        ],
    );
    assert!(url.output.status.success(), "{}", stderr(&url));
    let args = url.docker_args.unwrap();
    assert!(args.contains(&"THALA_AGY_URL=https://example.invalid/agy".to_owned()));
    assert!(
        args.contains(&"thala.harness-absent=".to_owned()),
        "{args:?}"
    );
    assert!(!args.iter().any(|arg| arg.starts_with("thala-vendor=")));

    let absent = fixture.run("prod", &[]);
    assert!(absent.output.status.success(), "{}", stderr(&absent));
    let args = absent.docker_args.unwrap();
    assert!(
        args.contains(&"thala.harness-absent=agy".to_owned()),
        "{args:?}"
    );
    assert!(
        args.contains(&"THALA_HARNESS_ABSENT=agy".to_owned()),
        "{args:?}"
    );

    let partial = fixture.run("prod", &[("THALA_AGY_SHA256", &digest)]);
    assert_eq!(
        partial.output.status.code(),
        Some(1),
        "{}",
        stderr(&partial)
    );
    assert!(partial.docker_args.is_none());
}

#[test]
fn vendor_dockerfile_verifies_agy_file_and_installs_pi_from_lock() {
    let dockerfile = std::fs::read_to_string(repo_root().join("docker/Dockerfile")).unwrap();
    assert!(dockerfile.contains("FROM scratch AS thala-vendor"));
    assert!(dockerfile.contains("COPY --from=thala-vendor / /tmp/thala-vendor/"));
    assert!(dockerfile.contains(
        "printf '%s  %s\\n' \"$THALA_AGY_SHA256\" /tmp/thala-vendor/agy | sha256sum --check --status"
    ));
    assert!(
        dockerfile.contains("COPY --chmod=0555 docker/harness/pi-wrapper.sh /opt/harness/bin/pi")
    );
    assert!(dockerfile
        .contains("COPY crates/thala-daemon/harness/pi.json /usr/share/thala/harness/pi.json"));
    assert!(!dockerfile.contains("THALA_PI_URL"));
    assert!(dockerfile.contains("LABEL thala.harness-absent=\"${THALA_HARNESS_ABSENT}\""));

    let package: serde_json::Value = serde_json::from_slice(
        &std::fs::read(repo_root().join("docker/harness/package.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        package["dependencies"]["@earendil-works/pi-coding-agent"],
        "1.3.0"
    );
    let lock: serde_json::Value = serde_json::from_slice(
        &std::fs::read(repo_root().join("docker/harness/package-lock.json")).unwrap(),
    )
    .unwrap();
    let pi = &lock["packages"]["node_modules/@earendil-works/pi-coding-agent"];
    assert_eq!(pi["version"], "1.3.0");
    assert_eq!(
        pi["integrity"],
        "sha512-V/WoCjA2hQSe3QLWIUB24cTRdtEdeLiIzkDqU5RMXV6VWuD+KGZnzVBMhglwdnQTySkehZsjt8a3g6Jd2g4nnw=="
    );
    assert_eq!(pi["bin"]["pi"], "dist/bundle/cli.js");
    let wrapper =
        std::fs::read_to_string(repo_root().join("docker/harness/pi-wrapper.sh")).unwrap();
    assert!(wrapper.contains(
        "exec /opt/node/bin/node /opt/harness/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js \"$@\""
    ));
}

/// Runs the shipped pi wrapper with its exec target replaced by a probe that reports only
/// whether the token is set and equals the expected fixture value (never the value itself).
fn run_pi_wrapper(home: &Path, extra_env: &[(&str, &str)]) -> String {
    let output = run_pi_wrapper_output(home, extra_env);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn run_pi_wrapper_output(home: &Path, extra_env: &[(&str, &str)]) -> Output {
    let temp = home.parent().unwrap();
    let probe = temp.join("pi-probe");
    std::fs::write(
        &probe,
        "#!/bin/sh\n\
         if [ \"${ANTHROPIC_AUTH_TOKEN+set}\" = set ]; then\n\
           if [ \"$ANTHROPIC_AUTH_TOKEN\" = \"$EXPECTED_TOKEN\" ]; then t=match; else t=mismatch; fi\n\
         else t=unset; fi\n\
         printf 'token=%s offline=%s args=%s\\n' \"$t\" \"${PI_OFFLINE-unset}\" \"$*\"\n",
    )
    .unwrap();
    let wrapper =
        std::fs::read_to_string(repo_root().join("docker/harness/pi-wrapper.sh")).unwrap();
    let exec_line = "exec /opt/node/bin/node /opt/harness/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js \"$@\"";
    assert!(wrapper.contains(exec_line));
    let patched = temp.join("pi-wrapper.sh");
    // The probe was just written by this process. Exec'ing it directly fails with ETXTBSY
    // whenever another test thread forks while the probe's write descriptor is open (the
    // child keeps that descriptor until its own exec). The wrapper therefore execs the
    // installed /bin/sh, which only reads the probe, exactly as the real line execs node
    // with the pi bundle as an argument; environment and argv reach the probe unchanged.
    std::fs::write(
        &patched,
        wrapper.replace(
            exec_line,
            &format!("exec /bin/sh {} \"$@\"", probe.display()),
        ),
    )
    .unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .arg(&patched)
        .args(["--mode", "json"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("EXPECTED_TOKEN", "fixture-token-value");
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn vendor_pi_wrapper_writes_workspace_header_only_from_a_valid_granted_file() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join("pi")).unwrap();
    let models = home.join(".pi/agent/models.json");

    // No workspace file: no header, no models.json.
    assert_eq!(
        run_pi_wrapper(&home, &[]),
        "token=unset offline=1 args=--mode json"
    );
    assert!(!models.exists());

    std::fs::write(home.join("pi/workspace-id"), b"wrkspc_01Fixture_id-2\r\n").unwrap();
    run_pi_wrapper(&home, &[]);
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&models).unwrap()).unwrap();
    assert_eq!(
        written,
        serde_json::json!({"providers": {"anthropic": {"headers": {
            "anthropic-workspace-id": "wrkspc_01Fixture_id-2"
        }}}})
    );
    assert_eq!(
        std::fs::metadata(&models).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // PI_CODING_AGENT_DIR moves pi's config directory; the header follows it.
    let agent_dir = temp.path().join("agent-dir");
    run_pi_wrapper(
        &home,
        &[("PI_CODING_AGENT_DIR", agent_dir.to_str().unwrap())],
    );
    assert!(agent_dir.join("models.json").is_file());

    // Invalid content or a non-regular file is a configuration error: pi never runs.
    for bad in [
        &b"default"[..],
        b"",
        b"wrkspc_",
        b"wrkspc_abc\"}",
        b"wrkspc_abc def",
        b"wrkspc_abc\nwrkspc_def",
        b"wrkspc_abc\r\r\n",
    ] {
        std::fs::write(home.join("pi/workspace-id"), bad).unwrap();
        let output = run_pi_wrapper_output(&home, &[]);
        assert_eq!(output.status.code(), Some(78), "{bad:?}");
        assert!(output.stdout.is_empty(), "pi must not run for {bad:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("config invalid"),
            "{bad:?}"
        );
    }
    std::fs::remove_file(home.join("pi/workspace-id")).unwrap();
    let elsewhere = temp.path().join("workspace-elsewhere");
    std::fs::write(&elsewhere, b"wrkspc_fixture").unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join("pi/workspace-id")).unwrap();
    let output = run_pi_wrapper_output(&home, &[]);
    assert_eq!(output.status.code(), Some(78));
    assert!(output.stdout.is_empty());
}

#[test]
fn vendor_sync_creds_delivers_optional_pi_workspace_id_and_removes_it() {
    let temp = tempfile::tempdir().unwrap();
    let host = temp.path().join("host");
    let source = temp.path().join("source");
    std::fs::create_dir_all(host.join("creds")).unwrap();
    std::fs::create_dir_all(source.join("pi")).unwrap();
    std::fs::write(source.join("pi/key"), b"fixture-key-00000001").unwrap();
    let ctl = |args: &[&str]| {
        let output = Command::new("bash")
            .arg(repo_root().join("scripts/container/thala-ctl"))
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", temp.path())
            .env("THALA_HOST_ROOT", &host)
            .env("THALA_CREDENTIAL_SOURCE", &source)
            .env("THALA_CONTAINER", "thala-ci-vendor-none")
            .env("THALA_HOST_DISK_PATHS", temp.path())
            .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
            .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let creds = host.join("creds");

    ctl(&["sync-creds", "--harness", "pi"]);
    assert_eq!(
        std::fs::read(creds.join("pi/key")).unwrap(),
        b"fixture-key-00000001"
    );
    assert!(
        !creds.join("pi/workspace-id").exists(),
        "the workspace ID is optional"
    );

    std::fs::write(source.join("pi/workspace-id"), b"wrkspc_fixture\n").unwrap();
    ctl(&["sync-creds", "--harness", "pi"]);
    let delivered = creds.join("pi/workspace-id");
    assert_eq!(std::fs::read(&delivered).unwrap(), b"wrkspc_fixture\n");
    assert_eq!(
        std::fs::metadata(&delivered).unwrap().permissions().mode() & 0o777,
        0o600
    );

    ctl(&["sync-creds", "--remove", "pi"]);
    assert!(!creds.join("pi/key").exists());
    assert!(!delivered.exists());
}

#[test]
fn vendor_pi_wrapper_hands_granted_key_file_to_pi_environment_only() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join("pi")).unwrap();

    assert_eq!(
        run_pi_wrapper(&home, &[]),
        "token=unset offline=1 args=--mode json"
    );

    std::fs::write(home.join("pi/key"), b"fixture-token-value\r\n").unwrap();
    assert_eq!(
        run_pi_wrapper(&home, &[]),
        "token=match offline=1 args=--mode json"
    );
    assert_eq!(
        run_pi_wrapper(&home, &[("PI_OFFLINE", "0")]),
        "token=match offline=0 args=--mode json"
    );

    // A symlinked key is not a Thala grant (grants are regular 0600 files): never follow it.
    std::fs::remove_file(home.join("pi/key")).unwrap();
    let elsewhere = temp.path().join("elsewhere");
    std::fs::write(&elsewhere, b"fixture-token-value").unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join("pi/key")).unwrap();
    assert_eq!(
        run_pi_wrapper(&home, &[]),
        "token=unset offline=1 args=--mode json"
    );
}

#[test]
fn vendor_default_config_ships_pi_profile_with_monthly_api_budget() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("daemon.json");
    let result = Command::new("python3")
        .arg(repo_root().join("docker/generate-default-config.py"))
        .arg(repo_root().join("crates/thala-daemon/harness"))
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let config = thala_daemon::config::load_config(&output).expect("default config loads");
    let harnesses = config
        .harness_tables
        .iter()
        .map(|table| table.harness)
        .collect::<Vec<_>>();
    use thala_domain::agent::{ApiEndpointKind, HarnessKind};
    assert_eq!(
        harnesses,
        [
            HarnessKind::Codex,
            HarnessKind::Claude,
            HarnessKind::Agy,
            HarnessKind::Pi,
            HarnessKind::Copilot
        ]
    );
    let copilot = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Copilot)
        .unwrap();
    assert!(!copilot.dispatch_enabled);
    let pi = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Pi)
        .unwrap();
    assert!(!pi.dispatch_enabled);
    assert_eq!(pi.credential_files, ["pi/key"]);

    assert_eq!(
        config.api_profiles.len(),
        2,
        "M5 ships the existing Anthropic profile followed by Google Vertex"
    );
    config.validate().expect("default config validates");
    let profile = &config.api_profiles[0];
    assert_eq!(profile.profile, "anthropic");
    assert_eq!(profile.endpoint, ApiEndpointKind::Anthropic);
    assert_eq!(profile.base_url, "https://api.anthropic.com");
    assert_eq!(profile.models, ["claude-haiku-5-5"]);
    assert_eq!(profile.key_file, "pi/key");
    assert_eq!(
        profile.unit_kind,
        thala_domain::budget::BudgetUnitKind::KiloTokens
    );
    assert!(profile.budget_version > 0);
    // USD 200/month at USD 2.75 per million tokens (Haiku 5.5 top rate x 1.1 inference_geo).
    assert_eq!(
        config.api_budget_limits.get(&profile.profile),
        Some(&thala_domain::budget::Units(72_000))
    );
    assert!(profile.reserve_units_per_job.0 > 0 && profile.reserve_units_per_job.0 < 72_000);
    assert_eq!(
        thala_domain::agent::api_profile_login_state(profile, false),
        thala_domain::agent::LoginState::LoggedOut
    );
    assert!(profile.provider_env.is_empty());

    let vertex = &config.api_profiles[1];
    assert_eq!(vertex.profile, "google-vertex");
    assert_eq!(vertex.endpoint, ApiEndpointKind::GoogleVertex);
    assert!(!vertex.base_url.is_empty());
    assert_eq!(vertex.models, ["gemini-4-argon"]);
    assert_eq!(vertex.key_file, "pi/vertex-key");
    assert_eq!(
        vertex.unit_kind,
        thala_domain::budget::BudgetUnitKind::KiloTokens
    );
    // Q-A12: use the existing per-job reserve until the owner sets Vertex's budget.
    assert_eq!(
        vertex.reserve_units_per_job,
        thala_domain::budget::Units(200)
    );
    assert_eq!(vertex.budget_version, 1);
    assert!(vertex.provider_env.is_empty());
    assert_eq!(config.api_budget_limits.get(&vertex.profile), None);
    assert_eq!(
        thala_domain::agent::api_profile_login_state(vertex, false),
        thala_domain::agent::LoginState::LoggedOut
    );
}

#[test]
fn vendor_dockerfile_and_versions_env_lock_copilot() {
    let dockerfile = std::fs::read_to_string(repo_root().join("docker/Dockerfile")).unwrap();
    assert!(dockerfile.contains("ARG COPILOT_VERSION"));
    assert!(dockerfile.contains(
        "COPY crates/thala-daemon/harness/copilot.json /usr/share/thala/harness/copilot.json"
    ));
    assert!(dockerfile
        .contains("COPY --chmod=0555 docker/harness/copilot-wrapper.sh /opt/harness/bin/copilot"));

    let versions_env = std::fs::read_to_string(repo_root().join("docker/versions.env")).unwrap();
    assert!(versions_env.contains("COPILOT_VERSION=1.0.92"));

    let build_sh = std::fs::read_to_string(repo_root().join("docker/build.sh")).unwrap();
    assert!(build_sh.contains("--build-arg \"COPILOT_VERSION=$COPILOT_VERSION\""));
}

#[test]
fn vendor_ci_harness_wrappers_generates_copilot_fake_wrapper_version() {
    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let status = Command::new("python3")
        .arg(repo_root().join("docker/generate-ci-harness-wrappers.py"))
        .arg("--versions-env")
        .arg(repo_root().join("docker/versions.env"))
        .arg("--bin-dir")
        .arg(&bin_dir)
        .status()
        .unwrap();
    assert!(status.success());
    let copilot_bin = bin_dir.join("copilot");
    assert!(copilot_bin.exists());
    let output = Command::new(&copilot_bin)
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "copilot 1.0.92\n"
    );

    let versions_json = temp.path().join("harness-versions.json");
    let status = Command::new("python3")
        .arg(repo_root().join("docker/generate-harness-versions.py"))
        .arg("--versions-env")
        .arg(repo_root().join("docker/versions.env"))
        .arg("--bin-dir")
        .arg(&bin_dir)
        .arg("--output")
        .arg(&versions_json)
        .status()
        .unwrap();
    assert!(status.success());
    let versions: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&versions_json).unwrap()).unwrap();
    assert_eq!(versions["copilot"], "copilot 1.0.92");
}

#[test]
fn vendor_generate_harness_versions_fails_closed_when_codex_missing_from_env_and_image() {
    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let status = Command::new("python3")
        .arg(repo_root().join("docker/generate-ci-harness-wrappers.py"))
        .arg("--versions-env")
        .arg(repo_root().join("docker/versions.env"))
        .arg("--bin-dir")
        .arg(&bin_dir)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::remove_file(bin_dir.join("codex")).unwrap();
    let env_without_codex: String =
        std::fs::read_to_string(repo_root().join("docker/versions.env"))
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with("CODEX_VERSION="))
            .map(|line| format!("{line}\n"))
            .collect();
    let env_path = temp.path().join("versions.env");
    std::fs::write(&env_path, env_without_codex).unwrap();
    let output = Command::new("python3")
        .arg(repo_root().join("docker/generate-harness-versions.py"))
        .arg("--versions-env")
        .arg(&env_path)
        .arg("--bin-dir")
        .arg(&bin_dir)
        .arg("--output")
        .arg(temp.path().join("out.json"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("required harness binary missing"));
}
