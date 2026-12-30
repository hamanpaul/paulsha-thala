//! 每個測試的兩個 checkout、SQLite 和其他取樣路徑都只位於測試暫存目錄。
use super::*;
use thala_git::fixture::RepoFixture;
use thala_store::write;
use thala_testkit::builders::ClaimFactsBuilder;

fn config(root: &Path, alpha: &RepoFixture, beta: &RepoFixture) -> DaemonConfig {
    let mut paths = crate::config::runtime_paths_from(root, root);
    paths.release_root = root.join("release").to_string_lossy().into_owned();
    paths.job_tmp_root = root.join("tmp").to_string_lossy().into_owned();
    for dir in [
        &paths.state_dir,
        &paths.runtime_root,
        &paths.worktree_root,
        &paths.release_root,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let config: DaemonConfig = serde_json::from_value(serde_json::json!({
        "paths": paths, "repos": [
            {"repo_id":"alpha", "repo_dir":alpha.dir.path()},
            {"repo_id":"team/beta", "repo_dir":beta.dir.path()}
        ],
        "harness_tables": [], "persona_uids": {}, "same_uid_execution_enabled":true,
        "discovery_concurrency":1, "launch_quota_max_age_secs":1, "job_timeout_secs":{},
        "gate_timeout_secs":1, "straggler_grace_secs":1, "kill_grace_secs":1,
        "retention_secs":1, "tick_interval_ms":1, "worktree_capacity":2,
        "job_git_identity":["fixture","fixture@example.invalid"], "powershell_bin":"pwsh",
        "inherited_env":{}, "toolchain_executables":{}
    }))
    .unwrap();
    config.validate().unwrap();
    config
}

fn git_targets(config: &DaemonConfig) -> Vec<PathBuf> {
    volume_targets(config)
        .into_iter()
        .filter_map(|(volume, path, _)| (volume == VolumeKind::Git).then_some(path))
        .collect()
}

#[test]
fn m7_repo_disk_watches_both_checkouts_and_keeps_a_global_critical_gate() {
    let root = tempfile::tempdir().unwrap();
    let alpha = RepoFixture::init(false);
    let beta = RepoFixture::init(false);
    let config = config(root.path(), &alpha, &beta);
    assert_eq!(git_targets(&config), [alpha.dir.path(), beta.dir.path()]);
    let db = thala_store::connection::open_in_memory().unwrap();
    let disk = DiskWatermarkRecord {
        warn_bytes: 100,
        critical_bytes: 10,
        critical_pauses_launch: true,
    };
    let mut volumes = sample_volumes(&config, false);
    let beta_index = volumes
        .iter()
        .rposition(|v| v.volume == VolumeKind::Git)
        .unwrap();
    assert_eq!(
        volumes
            .iter()
            .filter(|v| v.volume == VolumeKind::Git)
            .count(),
        2
    );
    let mut state = DiskState::new();
    for (bytes, blocked) in [(10, true), (19, true), (20, false)] {
        volumes[beta_index].available_bytes = bytes;
        apply_watermarks(&mut state, &db, &disk, volumes.clone()).unwrap();
        assert_eq!(state.report.as_ref().unwrap().critical, blocked);
    }
    drop(beta);
    assert_eq!(git_targets(&config), [alpha.dir.path()]);
    assert!(!sample_volumes(&config, false).is_empty());
}

#[test]
fn m7_repo_disk_counts_same_ref_per_checkout_and_survives_one_missing() {
    let root = tempfile::tempdir().unwrap();
    let alpha = RepoFixture::init(false);
    let beta = RepoFixture::init(false);
    let config = config(root.path(), &alpha, &beta);
    let db = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let mut facts = ClaimFactsBuilder::new("open-alpha").build();
    facts.claim.repo = "alpha".into();
    write::insert_spec(&db, &facts.spec).unwrap();
    write::insert_workflow(&db, &facts.workflow).unwrap();
    write::insert_claim_with_authorization_for_fixture(
        &db,
        &facts.claim,
        &facts.authorization,
        None,
    )
    .unwrap();
    for repo in [&alpha, &beta] {
        let commit = repo.commit_file("fixture", b"ref", "ref");
        let ship_dir = repo.dir.path().join(".git/refs/thala/ship/open-alpha");
        fs::create_dir_all(&ship_dir).unwrap();
        fs::write(ship_dir.join("candidate"), format!("{commit}\n")).unwrap();
    }
    let refs = collect_sample(&config).refs.unwrap();
    assert_eq!(refs.ship_refs, 2);
    assert_eq!(refs.records.len(), 1);
    assert_eq!(refs.records[0].prefix, SHIP_PREFIX);
    assert_eq!((refs.records[0].count, refs.records[0].residual), (2, 1));
    assert!(refs
        .entries
        .iter()
        .any(|entry| entry.kind == DoctorKind::ThalaRefResidual
            && entry.detail.contains("repo=team/beta")));
    drop(beta);
    let refs = collect_sample(&config).refs.unwrap();
    assert_eq!(refs.ship_refs, 1);
    assert_eq!((refs.records[0].count, refs.records[0].residual), (1, 0));
}

#[test]
fn m7_repo_disk_failed_stat_of_available_checkout_keeps_dispatch_paused() {
    let root = tempfile::tempdir().unwrap();
    let alpha = RepoFixture::init(false);
    let beta = RepoFixture::init(false);
    let config = config(root.path(), &alpha, &beta);
    let db = thala_store::connection::open_in_memory().unwrap();
    let disk = DiskWatermarkRecord {
        warn_bytes: 100,
        critical_bytes: 10,
        critical_pauses_launch: true,
    };
    let mut state = DiskState::new();
    for failed in [true, true, false] {
        let (volumes, _, errors) = probe_volumes(&config, false, |path| {
            if failed && path == beta.dir.path() {
                Err(io::Error::other("statvfs 失敗"))
            } else {
                Ok((500, 400))
            }
        });
        assert!(volumes.iter().all(|record| record.available_bytes == 400));
        apply_probes(&mut state, &db, &disk, volumes, errors).unwrap();
        let paused = thala_store::facts::load_open_dispatch_gates(&db)
            .unwrap()
            .iter()
            .any(|gate| gate.reason == DispatchGateReason::DiskCritical);
        assert_eq!(paused, failed);
        let report = state.report.as_ref().unwrap();
        assert_eq!(
            report
                .watermark_entries
                .iter()
                .any(|entry| entry.kind == DoctorKind::DiskCritical
                    && entry.detail.contains("repo=team/beta")),
            failed
        );
    }
}
