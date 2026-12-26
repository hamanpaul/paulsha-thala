#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    time::{Duration, Instant},
};
use thala_domain::{
    ids::Seq,
    job::{JobIsolation, JobState},
    release::{
        DispatchGateReason, PromotionStateKind, ReleaseManifestRecord, ReleaseRequestKind,
        ReleaseRequestRecord,
    },
};

struct Core(Option<Child>, Vec<PathBuf>);
impl Drop for Core {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for directory in &self.1 {
            let _ = fs::set_permissions(directory, fs::Permissions::from_mode(0o755));
        }
    }
}

/// Runs the read-only release manifest probe of one fixture binary.
fn run_manifest_probe(binary: &Path) -> std::io::Result<Output> {
    Command::new(binary).arg("--release-manifest").output()
}

/// Reads one fixture manifest, retrying only a transient `ETXTBSY` from an inherited writer.
fn probe_manifest_retrying(
    binary: &Path,
    mut probe: impl FnMut(&Path) -> std::io::Result<Output>,
) -> Output {
    common::skills::retry_text_file_busy(|| probe(binary)).unwrap()
}

/// Confirms the installed copy reports the manifest already read from its source binary.
fn assert_installed_manifest(
    installed: &Path,
    manifest: &ReleaseManifestRecord,
    probe: impl FnMut(&Path) -> std::io::Result<Output>,
) {
    let output = probe_manifest_retrying(installed, probe);
    assert!(output.status.success(), "{output:?}");
    let installed_manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        &installed_manifest, manifest,
        "installed release manifest differs from source"
    );
}

#[test]
fn s17c_9_upgrade_fixture_recovers_from_transient_etxtbsy() {
    if crate::common::isolated_release_probe() {
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let source = runtime.root.path().join("healthy5");
    thala_daemon::release::write_fixture_release(
        Path::new(env!("CARGO_BIN_EXE_thala-core")),
        &source,
        "healthy5",
    )
    .unwrap();
    let mut attempts = 0;
    let mut probe = |binary: &Path| {
        attempts += 1;
        if attempts == 1 {
            return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
        }
        run_manifest_probe(binary)
    };

    let output = probe_manifest_retrying(&source, &mut probe);
    assert!(output.status.success(), "{output:?}");
    let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    let installed = runtime.root.path().join("installed-thala-core");
    fs::copy(&source, &installed).unwrap();
    assert_installed_manifest(&installed, &manifest, &mut probe);

    assert_eq!(
        attempts, 3,
        "source probe retries once and installed probe runs once"
    );
}

#[test]
fn s17c_10_image_upgrade_healthy_promotion_doctor_failure_preserves_drain_and_blocks_launch() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.core_uid = None;
    config.paths.release_root = runtime
        .root
        .path()
        .join("releases")
        .to_string_lossy()
        .into();
    config.release_health_secs = 120;
    fs::create_dir(&config.paths.release_root).unwrap();
    common::initialize_test_store(&config).unwrap();
    let config_path = common::cli::write_config(&runtime, &config).unwrap();
    let mut connection =
        Some(thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap());
    let mut core = Core(None, Vec::new());
    let mut manifests = Vec::new();
    for mode in ["healthy5", "healthy5-b"] {
        let source = runtime.root.path().join(mode);
        thala_daemon::release::write_fixture_release(
            Path::new(env!("CARGO_BIN_EXE_thala-core")),
            &source,
            mode,
        )
        .unwrap();
        let output = probe_manifest_retrying(&source, run_manifest_probe);
        assert!(output.status.success(), "{output:?}");
        let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
        let directory =
            Path::new(&config.paths.release_root).join(format!("build-{}", manifest.release.0));
        fs::create_dir(&directory).unwrap();
        fs::copy(&source, directory.join("thala-core")).unwrap();
        fs::write(
            directory.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert_installed_manifest(&directory.join("thala-core"), &manifest, run_manifest_probe);
        fs::set_permissions(
            directory.join("thala-core"),
            fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        fs::set_permissions(
            directory.join("manifest.json"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).unwrap();
        core.1.push(directory);
        thala_store::write::record_release_manifest(connection.as_ref().unwrap(), &manifest)
            .unwrap();
        manifests.push(manifest);
    }
    std::os::unix::fs::symlink(
        format!("build-{}", manifests[0].release.0),
        Path::new(&config.paths.release_root).join("current"),
    )
    .unwrap();
    let drain = common::cli::run(&runtime, &config, &["drain", "--reason", "upgrade"]).unwrap();
    assert!(drain.status.success(), "{drain:?}");
    thala_store::write::insert_release_request(
        connection.as_ref().unwrap(),
        &ReleaseRequestRecord {
            kind: ReleaseRequestKind::Promote,
            release: Some(manifests[1].release.clone()),
            source_path: None,
            expect_source_tree: None,
            approved_sha256: Some(manifests[1].binary_sha256),
            origin: "image-builtin".into(),
            requested_seq: Seq(0),
        },
        1,
    )
    .unwrap();
    // Drive the real daemon promotion state machine and a real fixture Core.
    // Calling only CoreHealthy on a fake store would miss the release integration.
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        thala_daemon::release::tick(
            &config,
            &config_path,
            &mut connection,
            &mut core.0,
            "same_uid_opt_in",
            "wp14-upgrade",
        )
        .unwrap();
        let promotions =
            thala_store::facts::load_release_promotions(connection.as_ref().unwrap()).unwrap();
        if promotions
            .last()
            .is_some_and(|record| record.state == PromotionStateKind::Healthy)
        {
            assert_eq!(promotions.last().unwrap().to, manifests[1].release);
            break;
        }
        assert!(Instant::now() < deadline,
            "{promotions:#?} runtime={:?} tick={:?} exe={:?}",
            fs::read_to_string(Path::new(&config.paths.state_dir).join("core-runtime.json")),
            fs::read_to_string(Path::new(&config.paths.state_dir).join("core-tick.json")),
            core.0.as_ref().map(|child| fs::read(format!("/proc/{}/exe", child.id())).map(|bytes| bytes.len())));
        std::thread::sleep(Duration::from_millis(30));
    }
    // This error is unrelated to Core health: J8 step 6 can fail after step 5.
    fs::write(
        Path::new(&config.paths.state_dir).join("daemon-doctor.json"),
        r#"[{"kind":"thala_ref_residual","claim":null,"job":null,"detail":"error: orphan candidate ref"}]"#,
    )
    .unwrap();
    let doctor = common::cli::run(&runtime, &config, &["doctor", "--strict", "--json"]).unwrap();
    assert_eq!(doctor.status.code(), Some(3), "{doctor:?}");
    let connection = connection.as_ref().unwrap();
    let gates = thala_store::facts::load_dispatch_gates(connection).unwrap();
    assert!(
        gates
            .iter()
            .any(|gate| gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_none()),
        "doctor failed after Healthy but Drain reopened: {gates:?}"
    );

    // Use a valid Ready job and the same transactional launch entry point as the
    // daemon. Reopening the gate below proves refusal is caused by Drain alone.
    let mut facts = thala_testkit::builders::ClaimFactsBuilder::development_m3().build();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|s| s.id.as_ref() == "build")
        .unwrap();
    let job = thala_domain::job::Job {
        r#ref: thala_domain::job::JobRef {
            job: "wp14-after-upgrade".into(),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: stage.persona,
        agent_model: thala_testkit::builders::builder_model(),
        shell: thala_domain::job::Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: thala_domain::job::InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: Default::default(),
            seed_inputs: Default::default(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: Default::default(),
        },
        reservation: "wp14-upgrade-reservation".into(),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    facts.jobs.push(job.clone());
    thala_testkit::builders::write_claim_facts_fixture(connection, &facts).unwrap();
    assert!(
        !thala_store::write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated)
            .unwrap()
    );
    let pending: Option<i64> = connection
        .query_row(
            "SELECT launch_pending_seq FROM jobs WHERE job_id = ?1",
            [job.r#ref.job.as_ref()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, None, "doctor failure must not allow a new launch");
    thala_store::write::close_dispatch_gate_origin(
        connection,
        DispatchGateReason::Drain,
        "upgrade",
        true,
    )
    .unwrap();
    assert!(
        thala_store::write::begin_launch(connection, &job.r#ref, JobIsolation::UidSeparated)
            .unwrap()
    );
}
