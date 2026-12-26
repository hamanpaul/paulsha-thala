//! T0-03: raw material, store attestations, J13 product recomputation and J14 latest evidence.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};
use thala_domain::capability::CapabilityTierSetRecord;
use thala_domain::measurement::{freeze_digest, MeasurementFreezeRecord};
use thala_testkit::m5_fake_freeze::fake_freeze_bundle;
use thala_testkit::m5_t0_readiness::SOURCE;

const BIN: &str = env!("CARGO_BIN_EXE_thala-m5-t0-fixture");
static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Site {
    root: PathBuf,
    config: PathBuf,
    db: PathBuf,
    repo: PathBuf,
}
impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl Site {
    fn new() -> Self {
        // Container gates place TMPDIR inside /claim. The T0 CLI deliberately
        // refuses DBs on data mounts, even when --run-root is explicit.
        #[cfg(target_os = "linux")]
        let scratch = PathBuf::from("/tmp");
        #[cfg(not(target_os = "linux"))]
        let scratch = std::env::temp_dir();
        let root = scratch.join(format!(
            "thala-m5-t0-fixture-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let db = root.join("state.db");
        drop(thala_store::connection::open_for_migration(&db, None, None).unwrap());
        let config = root.join("daemon.json");
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        let mut paths = json!({});
        for key in [
            "state_dir",
            "runtime_root",
            "worktree_root",
            "isolation_root",
            "job_home_root",
            "skill_mount_root",
            "skills_root",
            "skill_cache_root",
            "credential_source_home",
            "monitor_endpoint",
            "release_root",
        ] {
            paths[key] = json!(root.join(key));
        }
        paths["state_db"] = json!(db);
        let config_json = json!({
            "paths": paths, "repo_dir": repo, "harness_tables": [], "persona_uids": {},
            "core_uid": null, "same_uid_execution_enabled": false, "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 300, "job_timeout_secs": {}, "gate_timeout_secs": 60,
            "straggler_grace_secs": 1, "kill_grace_secs": 1, "retention_secs": 1,
            "tick_interval_ms": 10, "worktree_capacity": 3, "job_git_identity": ["fixture", "fixture@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "container", "capability_tiers": tiers(),
        });
        std::fs::write(&config, config_json.to_string()).unwrap();
        Self {
            root,
            config,
            db,
            repo,
        }
    }
    fn command(&self, binary: &str) -> Command {
        let mut command = Command::new(binary);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("USERPROFILE", &self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.join("empty.gitconfig"))
            .env("GIT_AUTHOR_NAME", "T0 Fixture")
            .env("GIT_COMMITTER_NAME", "T0 Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .current_dir(&self.root);
        command
    }
    fn fixture(&self, args: &[&str], input: &Value) -> Output {
        piped(self.command(BIN).args(args), input)
    }
    fn seed(&self, input: &Value) -> Output {
        self.fixture(
            &[
                "seed-readiness",
                "--db",
                self.db.to_str().unwrap(),
                "--run-root",
                self.root.to_str().unwrap(),
            ],
            input,
        )
    }
    fn read(&self) -> Value {
        value(self.fixture(
            &[
                "readback",
                "--db",
                self.db.to_str().unwrap(),
                "--run-root",
                self.root.to_str().unwrap(),
            ],
            &Value::Null,
        ))
    }
    fn material(&self) -> Value {
        value(self.fixture(
            &[
                "material",
                "--run-root",
                self.root.to_str().unwrap(),
                "--config",
                self.config.to_str().unwrap(),
            ],
            &Value::Null,
        ))
    }
    fn git(&self, args: &[&str]) -> String {
        let out = self
            .command("git")
            .arg("-C")
            .arg(&self.repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
}
fn piped(command: &mut Command, input: &Value) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes());
    child.wait_with_output().unwrap()
}
fn value(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
fn tiers() -> Value {
    let entries: Vec<_> = [("claude", "claude-haiku-5-5", "tier1"), ("pi", "gemini-4-argon", "tier2"), ("claude", "claude-sonnet-5-5", "tier3")].into_iter().map(|(h,m,t)| json!({"agent_model":{"harness":h,"model":m},"tier":t,"evidence_source":"owner_assignment","evidence_revision":"m5-owner-63"})).collect();
    json!({"revision":"m5-owner-63", "entries":entries})
}
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/fixtures/m5-t0")
}
fn read_json(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_raw_observations_use_store_api_without_freeze_or_success_results() {
    let site = Site::new();
    let raw = site.material();
    assert_eq!(raw["source"], SOURCE);
    assert!(raw.get("ready").is_none());
    let read = value(site.seed(&raw));
    assert_eq!(read["discovery"].as_array().unwrap().len(), 2);
    assert_eq!(read["quotas"].as_array().unwrap().len(), 3);
    assert_eq!(read["egress_samples"].as_array().unwrap().len(), 1);
    assert_eq!(read["tier_sets"].as_array().unwrap().len(), 1);
    assert_eq!(read["freezes"], json!([]));
    assert_eq!(read["witness_findings"], json!([]));
    assert_eq!(site.read(), read);
    assert!(read["discovery"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["version"] == SOURCE
            && !row["signals"]
                .as_array()
                .unwrap()
                .contains(&json!("real_job_result"))));
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_seed_refuses_decisions_job_evidence_and_invalid_input_before_writes() {
    let site = Site::new();
    let original = site.read();
    for field in ["ready", "job_results", "freezes", "checks"] {
        let mut input = site.material();
        input[field] = json!(true);
        assert_eq!(site.seed(&input).status.code(), Some(3), "{field}");
        assert_eq!(site.read(), original);
    }
    let mut input = site.material();
    input["egress_samples"][0]["job"] = json!({"job":"fake", "attempt":1});
    assert_eq!(site.seed(&input).status.code(), Some(3));
    let mut input = site.material();
    input["discovery"]["agent_capability"]["discovered"][0]["signals"] = json!(["real_job_result"]);
    assert_eq!(site.seed(&input).status.code(), Some(3));
    assert_eq!(site.read(), original);
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_fixture_requires_explicit_paths_and_refuses_unscoped_database() {
    let site = Site::new();
    for args in [
        vec![],
        vec!["seed-readiness"],
        vec!["readback", "--config", "x"],
    ] {
        assert_eq!(site.fixture(&args, &Value::Null).status.code(), Some(2));
    }
    // An existing ordinary temporary file is rejected before SQLite opens it.
    let protected = std::env::temp_dir().join(format!("t0-protected-{}.db", std::process::id()));
    std::fs::write(&protected, "keep").unwrap();
    let out = site.fixture(
        &[
            "seed-readiness",
            "--db",
            protected.to_str().unwrap(),
            "--run-root",
            site.root.to_str().unwrap(),
        ],
        &site.material(),
    );
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(std::fs::read_to_string(&protected).unwrap(), "keep");
    std::fs::remove_file(protected).unwrap();
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_fixture_requires_container_path_and_exact_mount_from_raw_inspect_json_via_real_argv() {
    let site = Site::new();
    let inspected = json!([{
        "Name": "thala-m5-t0-run-01-state",
        "Mountpoint": "/var/lib/docker/volumes/thala-m5-t0-run-01-state/_data"
    }]);
    let mountpoint = inspected[0]["Mountpoint"].as_str().unwrap();
    // Raw inspect data becomes the production CLI argument. On the host, /state mountinfo cannot
    // match this path, so the real CLI must reject it before opening a database.
    let out = site.fixture(
        &[
            "seed-readiness",
            "--db",
            "/state/state.db",
            "--state-mountpoint",
            mountpoint,
        ],
        &site.material(),
    );
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(site.read()["discovery"].as_array().unwrap().len(), 0);

    for argv in [
        vec![
            "seed-readiness",
            "--db",
            "/state/state.db",
            "--mountpoint",
            mountpoint,
        ],
        vec!["readback", "--db", "/state/state.db", "--state-mountpoint"],
    ] {
        assert_eq!(
            site.fixture(&argv, &Value::Null).status.code(),
            Some(2),
            "{argv:?}"
        );
    }
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_fixture_refuses_formal_host_roots_and_nested_t0_lookalikes() {
    let site = Site::new();
    for relative in [
        "thala-host/thala-m5-t0-bypass/state.db",
        "thala-host/nested/thala-m5-t0-bypass/state.db",
        ".thala-cred-src/thala-m5-t0-bypass/state.db",
    ] {
        let protected = site.root.join(relative);
        std::fs::create_dir_all(protected.parent().unwrap()).unwrap();
        drop(thala_store::connection::open_for_migration(&protected, None, None).unwrap());
        let before = std::fs::read(&protected).unwrap();
        let out = site.fixture(
            &[
                "seed-readiness",
                "--db",
                protected.to_str().unwrap(),
                "--run-root",
                site.root.to_str().unwrap(),
            ],
            &site.material(),
        );
        assert_eq!(out.status.code(), Some(3), "{relative}: {out:?}");
        assert_eq!(std::fs::read(&protected).unwrap(), before, "{relative}");
    }
}

// Database access is guarded by Linux /proc/self/mountinfo and container mounts.
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires Linux mountinfo for T0 database access"
)]
#[test]
fn m5_t0_fixture_refuses_t0_lookalike_paths_without_explicit_safe_run_root() {
    let site = Site::new();
    let protected = site.root.join("thala-host/thala-m5-t0-bypass/state.db");
    std::fs::create_dir_all(protected.parent().unwrap()).unwrap();
    drop(thala_store::connection::open_for_migration(&protected, None, None).unwrap());
    let before = std::fs::read(&protected).unwrap();

    // A legacy name-prefix exception would accept this DB. Omitting run-root now always refuses.
    let out = site.fixture(
        &["seed-readiness", "--db", protected.to_str().unwrap()],
        &site.material(),
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(std::fs::read(&protected).unwrap(), before);

    // A run root inside a protected root is invalid even when both paths share a T0-looking name.
    let protected_root = site.root.join("thala-host/thala-m5-t0-bypass");
    let nested_db = protected_root.join("state.db");
    let out = site.fixture(
        &[
            "readback",
            "--db",
            nested_db.to_str().unwrap(),
            "--run-root",
            protected_root.to_str().unwrap(),
        ],
        &Value::Null,
    );
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(std::fs::read(&protected).unwrap(), before);
}

#[test]
fn m5_t0_fixture_material_uses_real_argv_and_refuses_protected_config_paths() {
    let site = Site::new();
    for relative in [
        "thala-host/config.json",
        ".thala-cred-src/nested/config.json",
    ] {
        let protected = site.root.join(relative);
        std::fs::create_dir_all(protected.parent().unwrap()).unwrap();
        std::fs::write(&protected, site.config.to_str().unwrap()).unwrap();
        let before = std::fs::read(&protected).unwrap();
        let out = site.fixture(
            &[
                "material",
                "--run-root",
                site.root.to_str().unwrap(),
                "--config",
                protected.to_str().unwrap(),
            ],
            &Value::Null,
        );
        assert_eq!(out.status.code(), Some(3), "{relative}: {out:?}");
        assert_eq!(std::fs::read(&protected).unwrap(), before, "{relative}");
    }
}

#[cfg(unix)]
#[test]
fn m5_t0_fixture_refuses_symlinks_to_protected_config_and_database() {
    use std::os::unix::fs::symlink;

    let site = Site::new();
    let protected_config = site.root.join("thala-host/config.json");
    std::fs::create_dir_all(protected_config.parent().unwrap()).unwrap();
    std::fs::write(&protected_config, std::fs::read(&site.config).unwrap()).unwrap();
    let config_alias = site.root.join("config-alias.json");
    symlink(&protected_config, &config_alias).unwrap();
    let out = site.fixture(
        &[
            "material",
            "--run-root",
            site.root.to_str().unwrap(),
            "--config",
            config_alias.to_str().unwrap(),
        ],
        &Value::Null,
    );
    assert_eq!(out.status.code(), Some(3), "{out:?}");

    let protected_db = site.root.join(".thala-cred-src/nested/state.db");
    std::fs::create_dir_all(protected_db.parent().unwrap()).unwrap();
    drop(thala_store::connection::open_for_migration(&protected_db, None, None).unwrap());
    let before = std::fs::read(&protected_db).unwrap();
    let db_alias = site.root.join("db-alias.db");
    symlink(&protected_db, &db_alias).unwrap();
    let out = site.fixture(
        &[
            "seed-readiness",
            "--db",
            db_alias.to_str().unwrap(),
            "--run-root",
            site.root.to_str().unwrap(),
        ],
        &site.material(),
    );
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(std::fs::read(&protected_db).unwrap(), before);
}

#[test]
fn m5_t0_r13_generator_registry_matches_fake_gh_and_recomputes_all_digests() {
    let site = Site::new();
    site.git(&["init", "-q", "-b", "main"]);
    site.git(&["commit", "--allow-empty", "-qm", "T0 fixture base"]);
    let tip = site.git(&["rev-parse", "HEAD"]);
    for branch in ["m5-trial", "m5-inject"] {
        site.git(&["branch", branch, &tip]);
    }
    let tree = site.git(&["rev-parse", "HEAD^{tree}"]);
    let template: MeasurementFreezeRecord =
        serde_json::from_value(read_json(fixtures().join("freeze-template.json"))).unwrap();
    // Templates carry placeholders and may have stale digests after command-map changes.
    // Only the official generator's output is a freeze; validate its recomputed digests below.
    let templates = json!({"freeze":template,"price_table":read_json(fixtures().join("price-table.json")),"signoffs":read_json(fixtures().join("signoffs.json"))});
    let tiers: CapabilityTierSetRecord = serde_json::from_value(tiers()).unwrap();
    let bundle =
        fake_freeze_bundle(&templates, &site.repo, &tree, &tiers, "20261113T000000Z").unwrap();
    let freeze: MeasurementFreezeRecord =
        serde_json::from_value(bundle["freeze.json"].clone()).unwrap();
    let gh = read_json(fixtures().join("gh-fixture.json"));
    let registered: Vec<_> = bundle["issues.json"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r["issue"]["issue"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        })
        .collect();
    let cohort: Vec<_> = gh["cohort"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["number"].as_u64().unwrap())
        .collect();
    assert_eq!(registered, cohort);
    assert!(registered.len() >= (freeze.min_cohort_items + freeze.skip_cap) as usize);
    for row in bundle["issues.json"].as_array().unwrap() {
        assert_eq!(row["issue"]["repo"], gh["repository"]);
    }
    assert_eq!(freeze.source_repo, gh["repository"].as_str().unwrap());
    assert_eq!(freeze.freeze_digest, freeze_digest(&freeze));
    let issues: Vec<thala_domain::measurement::RegisteredIssueRecord> =
        serde_json::from_value(bundle["issues.json"].clone()).unwrap();
    assert_eq!(
        freeze.issue_registry_digest,
        thala_domain::digest::Digest::of(&issues)
    );
    let price: thala_domain::measurement::PriceTableRecord =
        serde_json::from_value(bundle["price-table.json"].clone()).unwrap();
    assert_eq!(
        freeze.price_table_digest,
        thala_domain::digest::Digest::of(&price)
    );
}

/// Explicit native acceptance: builds use the candidate CLI supplied by the caller. Docker is
/// replaced only at its transport/observation boundary; neither stub emits a ReadinessView.
/// Run with THALA_T0_THALA=<candidate thala> cargo test ... -- --ignored --exact <name>.
#[cfg(unix)]
#[test]
#[ignore = "requires an explicitly built candidate thala CLI (THALA_T0_THALA); no Docker"]
fn m5_t0_j13_formal_host_and_cli_recompute_and_j14_selects_latest_evidence() {
    use thala_domain::digest::Digest;
    use thala_domain::ids::{BuildId, TreeId};
    use thala_domain::release::{BuildFlavorKind, ReleaseId, ReleaseManifestRecord};
    let cli = std::env::var("THALA_T0_THALA").expect("THALA_T0_THALA candidate CLI required");
    let site = Site::new();
    site.git(&["init", "-q", "-b", "main"]);
    site.git(&["commit", "--allow-empty", "-qm", "base"]);
    site.git(&["checkout", "-qb", "flaky"]);
    site.git(&["commit", "--allow-empty", "-qm", "flaky prerequisite"]);
    site.git(&["checkout", "-q", "main"]);
    site.git(&[
        "merge",
        "--no-ff",
        "-qm",
        "Merge m5-flaky-carryover WP-F",
        "flaky",
    ]);
    let tip = site.git(&["rev-parse", "HEAD"]);
    for branch in ["m5-trial", "m5-inject"] {
        site.git(&["branch", branch, &tip]);
    }
    let tree = site.git(&["rev-parse", "HEAD^{tree}"]);
    let build = BuildId::of_integration_tree(&TreeId::from(tree.as_str()));
    let releases = site.root.join("release_root");
    std::fs::create_dir(&releases).unwrap();
    std::os::unix::fs::symlink("build-t0-fixture", releases.join("current")).unwrap();
    let manifest = ReleaseManifestRecord {
        format_version: 1,
        release: ReleaseId("t0-fixture".into()),
        source_tree: Some(build),
        binary_sha256: Digest::of(&"fixture"),
        schema_version: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        daemon_protocol: 2,
        monitor_wire: 2,
        envelope_format: 1,
        terminal_contract: 1,
        stage_contract: 1,
        build_flavor: BuildFlavorKind::TestSupport,
    };
    let range = thala_domain::release::SchemaRangeRecord {
        readable_min: 6,
        readable_max: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        writable_min: 6,
        writable_max: thala_store::migrate::MIGRATIONS.last().unwrap().0,
        migrates_to: None,
    };
    let connection = thala_store::connection::open_checked(&site.db, &range, true).unwrap();
    thala_store::write::record_release_manifest(&connection, &manifest).unwrap();
    drop(connection);
    let templates = json!({"freeze":read_json(fixtures().join("freeze-template.json")),
        "price_table":read_json(fixtures().join("price-table.json")), "signoffs":read_json(fixtures().join("signoffs.json"))});
    let tiers: CapabilityTierSetRecord = serde_json::from_value(tiers()).unwrap();
    let bundle =
        fake_freeze_bundle(&templates, &site.repo, &tree, &tiers, "20000101T000000Z").unwrap();
    let exit_dir = site.root.join("docs/m5-exit");
    std::fs::create_dir_all(&exit_dir).unwrap();
    for (name, body) in bundle {
        std::fs::write(exit_dir.join(name), body.to_string()).unwrap();
    }
    let raw = site.material();
    std::fs::write(site.root.join("raw.json"), raw.to_string()).unwrap();
    let script = site.root.join("acceptance.py");
    std::fs::write(&script, NATIVE_ACCEPTANCE).unwrap();
    let out = site
        .command("python3")
        .arg(&script)
        .arg(&site.root)
        .arg(&cli)
        .arg(BIN)
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .canonicalize()
                .unwrap(),
        )
        .arg(&tree)
        .arg(&tip)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(site.read()["witness_findings"], json!([]));
}

#[cfg(unix)]
const NATIVE_ACCEPTANCE: &str = r###"
import json, os, pathlib, shutil, subprocess, sys, time
root, cli, fixture, source, tree, tip = sys.argv[1:]
root, source = pathlib.Path(root), pathlib.Path(source)
host = root / 'host'
bin_dir = root / 'bin'
bin_dir.mkdir()
exit_dir = root / 'docs/m5-exit'
bind = host / 'config/m5-exit'
bind.mkdir(parents=True)
config_path = root / 'daemon.json'
config = json.loads(config_path.read_text())
config['judgment_providers'] = [{'provider_id':'jev', 'kind':'jev', 'monthly_cost_cap_micros':'unlimited'}]
config['shadow_routes'] = {p:'jev' for p in ('agent_model_selection','sizing_and_usage_forecast','cost_control_option_evaluation','model_capability_evidence')}
config_path.write_text(json.dumps(config))
raw = json.loads((root / 'raw.json').read_text())
for name in ('freeze.json','price-table.json','issues.json','signoffs.json'):
    shutil.copyfile(exit_dir / name, bind / name)
for kind, sentinel in (('jev/key','t0-fake-jev-sentinel'),('pi/vertex-key','AIza' + 'T0FakeVertexSentinelForOfflineOnly000')):
    path = host / 'creds' / kind
    path.parent.mkdir(parents=True,exist_ok=True)
    path.write_text(sentinel)
    path.chmod(0o600)
(host / 'audit/egress').mkdir(parents=True)
(host / 'audit/disk-guard.json').write_text(json.dumps(raw['host_observations']['disk_guard_record']))
# An inactive capture keeps its raw events. The formal status collector reads both timestamps.
(host / 'audit/egress/none.jsonl').write_text(''.join(json.dumps(e)+'\n' for e in raw['host_observations']['egress_events']))
p90 = root / 'prj_pri/thala-model-eval/v1/p90.json'
p90.parent.mkdir(parents=True)
p90.write_text(json.dumps({k:raw['host_observations'][k] for k in ('jobs_per_item_p90','tokens_per_job_p90')}))
(bin_dir / 'crontab').write_text('#!/bin/sh\nprintf "%s\\n" "*/5 * * * * THALA_HOST_ROOT=$THALA_HOST_ROOT thala-ctl disk-guard"\n')
(bin_dir / 'crontab').chmod(0o755)
gh_fixture = json.loads((source / 'docker/tests/fixtures/m5-t0/gh-fixture.json').read_text())
gh_fixture['commits']['m5-trial'] = tip
(root / 'gh-fixture.json').write_text(json.dumps(gh_fixture))
shutil.copyfile(source / 'docker/tests/fixtures/m5-t0/fake_gh.py', bin_dir / 'gh')
(bin_dir / 'gh').chmod(0o755)
(root / 'transport.json').write_text(json.dumps({'root':str(root),'cli':cli,'tree':tree,'tip':tip,'host':str(host)}))
docker = r'''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys, time
root = pathlib.Path(os.environ['T0_ROOT'])
info = json.loads((root / 'transport.json').read_text())
a = sys.argv[1:]
with (root / 'docker-calls.jsonl').open('a') as log:
    log.write(json.dumps(a)+'\n')
if a[:2] == ['image','inspect']:
    print(info['tree']); sys.exit(0)
if a[:1] == ['ps']:
    print(os.environ['THALA_CONTAINER']); sys.exit(0)
if a[:1] == ['exec']:
    a = a[1:]
    while a and a[0] in ('-i','--user'):
        a = a[1:] if a[0] == '-i' else a[2:]
    if not a or a[0] != os.environ['THALA_CONTAINER']: sys.exit(70)
    a = a[1:]
    if a == ['date','+%s']:
        print(int(time.time())); sys.exit(0)
    if a[:3] == ['git','-C','/git/repo']:
        sys.exit(subprocess.run(['git','-C',str(root/'repo'),*a[3:]]).returncode)
    if a[:2] == ['sh','-c'] and len(a)>4 and a[4:7] == ['thala','trial','preflight']:
        text = sys.stdin.read()
        (root/'captured-host-facts.json').write_text(text)
        result = subprocess.run([info['cli'],'--config',str(root/'daemon.json'),*a[5:]],input=text,text=True)
        sys.exit(100+result.returncode)
    if a[:2] == ['sh','-c'] and 'm5-flaky-carryover' in a[2]:
        log = subprocess.check_output(['git','-C',str(root/'repo'),'log','--merges','--format=%s'],text=True)
        if 'm5-flaky-carryover' in log and 'WP-F' in log: print('merged')
        sys.exit(0)
    if a[:2] == ['python3','-']:
        script = sys.stdin.read().replace('/etc/thala/daemon.json',str(root/'daemon.json')).replace('/opt/thala/daemon.default.json',str(root/'daemon.json'))
        sys.exit(subprocess.run(['python3','-'],input=script,text=True).returncode)
    if a[:2] == ['python3','-c'] and '# WP18_JUDGMENT_HOST_FACTS' in a[2]:
        raw = json.loads((root/'raw.json').read_text())['host_observations']
        print(json.dumps({k:raw[k] for k in ('judgment_endpoint_strict','judgment_uid_present','judgment_proxy_uid_present','judgment_proxy_running')})); sys.exit(0)
print('unknown T0 transport request',file=sys.stderr)
sys.exit(70)
'''
(bin_dir / 'docker').write_text(docker)
(bin_dir / 'docker').chmod(0o755)
env = dict(os.environ, PATH=str(bin_dir)+os.pathsep+os.environ['PATH'], T0_ROOT=str(root),
    THALA_CONTAINER='thala-m5-t0-native-runtime', THALA_HOST_ROOT=str(host), THALA_IMAGE='t0-fixture',
    THALA_TEST_FREE_BYTES=str(raw['host_observations']['disk_available_bytes']), THALA_HOST_DISK_PATHS=str(root),
    GH_TOKEN='t0-fake-github-sentinel', THALA_FAKE_GH_SCENARIO='m5-t0:'+root.name.removeprefix('thala-m5-t0-'),
    THALA_FAKE_GH_LOG=str(root/'gh-calls.jsonl'), M5_T0_FAKE_GH_FIXTURE=str(root/'gh-fixture.json'),
    THALA_BUILD_SOURCE_TREE=tree, THALA_TEST_M5_EXIT_DIR=str(bind))
def run(argv, code=0, stdin=None):
    out = subprocess.run([str(a) for a in argv],input=stdin,text=True,capture_output=True,env=env,cwd=root)
    assert out.returncode == code, (argv,code,out.returncode,out.stdout,out.stderr)
    return out
ctl = source / 'scripts/container/thala-ctl'
# The generator's all-pass row is intentionally still present: real missing observations fail J13.
run([ctl,'m5','preflight'],code=3)
failed = json.loads(sorted(exit_dir.glob('preflight-*.json'))[-1].read_text())
assert not failed['ready']
assert any(c[:2]==['egress_sampler','fail'] for c in failed['checks'])
run([fixture,'seed-readiness','--db',root/'state.db','--run-root',root],stdin=json.dumps(raw))
# Also prove insufficient raw host measurements are rejected by the real CLI.
facts = json.loads((root/'captured-host-facts.json').read_text())
low = dict(facts,disk_available_bytes=1)
out = run([cli,'--config',config_path,'trial','preflight','--format','json'],code=3,stdin=json.dumps(low))
assert 'disk' in out.stderr + out.stdout
# J13 與 J14 共用相同的暫存設定，讓 CLI 與 host 都能核對凍結路由及 profile。
defaults = json.loads((source / 'crates/thala-daemon/tests/fixtures/default-config.golden.json').read_text())
config['api_profiles'] = defaults['api_profiles']
config['harness_tables'] = defaults['harness_tables']
for table in config['harness_tables']:
    if table['harness'] == 'pi':
        table['dispatch_enabled'] = True
config_path.write_text(json.dumps(config))
shutil.copyfile(config_path, host / 'config/daemon.json')
run([ctl,'m5','preflight'])
latest = sorted(exit_dir.glob('preflight-*.json'))[-1]
ready = json.loads(latest.read_text())
assert ready['ready'] and len(ready['checks'])==18
assert not any(c[1]=='fail' for c in ready['checks'])
assert (bind/latest.name).read_bytes()==latest.read_bytes()
facts = json.loads((root/'captured-host-facts.json').read_text())
assert json.loads(run([cli,'--config',config_path,'trial','preflight','--format','json'],stdin=json.dumps(facts)).stdout)['ready']
# Newest FAIL evidence blocks J14 even though an older generator PASS exists.
newer = bind/'preflight-99991231T235959Z.json'
newer.write_text(json.dumps(failed))
run([cli,'--config',config_path,'trial','freeze','install','--file',bind/'freeze.json'],code=3)
# Remove only the deliberate test negative; install selects the formal host's actual latest result.
newer.unlink()
run([cli,'--config',config_path,'trial','freeze','install','--file',bind/'freeze.json'])
status = run([fixture,'readback','--db',root/'state.db','--run-root',root])
assert len(json.loads(status.stdout)['freezes']) == 1
calls = [json.loads(line) for line in (root/'gh-calls.jsonl').read_text().splitlines()]
assert len(calls)>=8 and all(c['accepted'] for c in calls)
print('PASS native J13 host + CLI (18 checks), missing/low observations refused, J14 latest evidence installed; fake sources only')
"###;

#[cfg(target_os = "linux")]
#[test]
fn m5_t0_site_safe_tmpdir_outside_job_data_mount() {
    let parent = Site::new();
    let job_tmp = parent.root.join("job-tmp");
    std::fs::create_dir(&job_tmp).unwrap();
    let executable = std::env::current_exe().unwrap();
    let output = parent
        .command(executable.to_str().unwrap())
        .args(["--exact", "m5_t0_site_safe_tmpdir_child", "--nocapture"])
        .env("TMPDIR", &job_tmp)
        .env("M5_T0_JOB_TMP", &job_tmp)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn m5_t0_site_safe_tmpdir_child() {
    let Some(job_tmp) = std::env::var_os("M5_T0_JOB_TMP") else {
        return;
    };
    let site = Site::new();
    assert!(!site.root.starts_with(Path::new(&job_tmp)));
    assert_eq!(site.root.parent(), Some(Path::new("/tmp")));
    let raw = site.material();
    let seeded = value(site.seed(&raw));
    assert_eq!(site.read(), seeded);
}
