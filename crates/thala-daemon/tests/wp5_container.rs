//! Orchestrator/CI acceptance bodies (§6.7, §14.6 m4-wp5-r2-rulings).
//! Run serially against a dedicated, initialized ci-release container with no claims:
//! THALA_WP5_CONTAINER=<name> THALA_WP5_CONFIG_FILE=<host bind config/daemon.json>
//! THALA_WP5_CREDENTIALS=<host bind creds> THALA_WP5_SKILLS=<host bind skills>
//! cargo test -p thala-daemon --features test-support --test wp5_container -- --test-threads=1
//! F-SNAP4 additionally needs WP6 and THALA_WP5_TEST_EXE=<this test binary inside container>.
//! No Docker/root acceptance is claimed when the explicit enable condition is absent.
#![cfg(all(feature = "test-support", target_os = "linux"))]

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thala_daemon::config::{DaemonConfig, DeploymentKind};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState};
use thala_domain::snapshot::SnapshotBody;

struct FakeEndpoint {
    hits: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for FakeEndpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}

fn fake_endpoint(container: &str) -> FakeEndpoint {
    let config =
        thala_daemon::config::load_config(std::env::var("THALA_WP5_CONFIG_FILE").unwrap()).unwrap();
    let url = &config
        .api_profiles
        .first()
        .expect("half: WP6 fake pi profile required")
        .base_url;
    let authority = url
        .strip_prefix("http://")
        .expect("fixture pi endpoint must use HTTP")
        .split('/')
        .next()
        .unwrap();
    let (host, port) = authority
        .rsplit_once(':')
        .expect("fake endpoint needs an explicit port reachable from the container");
    let port = port.parse::<u16>().unwrap();
    let listener = std::net::TcpListener::bind(("0.0.0.0", port)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let hits = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let count = hits.clone();
    let stopped = stop.clone();
    let worker = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    count.fetch_add(1, Ordering::AcqRel);
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("fake endpoint: {error}"),
            }
        }
    });
    let endpoint = FakeEndpoint {
        hits,
        stop,
        worker: Some(worker),
    };
    // Prove the endpoint is reachable and its counter actually moves before resetting it for
    // discovery. A stale file containing zero cannot satisfy this fixture.
    python(
        container,
        "import socket,sys;s=socket.create_connection((sys.argv[1],int(sys.argv[2])),3);s.close()",
        &[host, &port.to_string()],
    );
    poll(|| endpoint.hits.load(Ordering::Acquire) > 0);
    endpoint.hits.store(0, Ordering::Release);
    endpoint
}

fn docker(args: &[&str]) -> String {
    let output = Command::new("docker").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn python(container: &str, code: &str, args: &[&str]) -> String {
    let mut command = vec!["exec", container, "python3", "-c", code];
    command.extend_from_slice(args);
    docker(&command)
}

fn latest(container: &str, kind: &str) -> SnapshotBody {
    serde_json::from_str(&python(container, "import json,sqlite3,sys\nc=json.load(open('/etc/thala/daemon.json')); d=sqlite3.connect(c['paths']['state_db'],timeout=5); print(d.execute('SELECT body_json FROM snapshots WHERE kind=? ORDER BY observed_seq DESC LIMIT 1',(sys.argv[1],)).fetchone()[0])", &[kind])).unwrap()
}

fn records(container: &str) -> Vec<DiscoveryRecord> {
    let SnapshotBody::AgentCapability { discovered, .. } = latest(container, "agent_capability")
    else {
        panic!("missing discovery")
    };
    discovered
}

fn poll(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !predicate() {
        assert!(
            Instant::now() < deadline,
            "container fixture deadline exceeded"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn fixture(inject_scenarios: bool) -> Option<(String, DaemonConfig)> {
    let Ok(container) = std::env::var("THALA_WP5_CONTAINER") else {
        eprintln!("DEFERRED: WP5 container acceptance requires THALA_WP5_CONTAINER; see this file's run contract");
        return None;
    };
    let flavor = docker(&[
        "inspect",
        "--format",
        "{{index .Config.Labels \"thala.flavor\"}}",
        &container,
    ]);
    assert_eq!(
        flavor.trim(),
        "ci-release",
        "fixtures require the candidate ci-release image"
    );
    let config_file =
        PathBuf::from(std::env::var("THALA_WP5_CONFIG_FILE").expect("host bind config required"));
    let mut config = thala_daemon::config::load_config(&config_file).unwrap();
    assert_eq!(config.deployment, DeploymentKind::Container);
    assert!(config.discovery_uid.is_some());
    assert_eq!(python(&container, "import json,sqlite3\nc=json.load(open('/etc/thala/daemon.json')); d=sqlite3.connect(c['paths']['state_db']); print(d.execute('SELECT count(*) FROM claims').fetchone()[0])", &[]).trim(), "0");
    if inject_scenarios {
        // Scenario injection belongs to behavior fixtures, never to the image inventory test.
        python(
            &container,
            r#"import json,os,pathlib
p=pathlib.Path('/claim/wp5'); p.mkdir(exist_ok=True); p.chmod(0o755)
logs=p/'argv'; logs.mkdir(exist_ok=True); logs.chmod(0o777)
versions=json.load(open('/opt/thala/harness-versions.json'))
for name,version in versions.items():
    for state in ('in','out'):
        scenario={'discovery_log_per_invocation':True,'discovery_log_dir':str(logs),'paid_call':True,name+'_version':version,'codex_login_status':'Logged in using ChatGPT' if state=='in' else 'Not logged in','claude_login_status':json.dumps({'loggedIn':state=='in'}),'login_exit_code':0 if state=='in' else 1}
        (p/(name+'-'+state+'.json')).write_text(json.dumps(scenario))
    credential={'codex':'.codex/auth.json','claude':'.claude/.credentials.json'}.get(name,'absent')
    wrapper=p/name
    wrapper.write_text('#!/bin/sh\nexport THALA_FAKE_AS='+name+'\nexport THALA_FAKE_SCENARIO=/claim/wp5/'+name+'-out.json\nif test -f "$HOME/'+credential+'"; then export THALA_FAKE_SCENARIO=/claim/wp5/'+name+'-in.json; fi\nexport THALA_FAKE_PAID_COUNT=/claim/wp5/paid-count\nexec /opt/harness/libexec/thala-fake-harness "$@"\n')
    wrapper.chmod(0o755)
"#,
            &[],
        );
        for table in &config.harness_tables {
            let name = serde_json::to_value(table.harness).unwrap();
            config.harness_executables.insert(
                table.harness,
                format!("/claim/wp5/{}", name.as_str().unwrap()),
            );
        }
    } else {
        let image_config: DaemonConfig = serde_json::from_str(&docker(&[
            "exec",
            &container,
            "cat",
            "/opt/thala/daemon.default.json",
        ]))
        .unwrap();
        config.harness_tables = image_config.harness_tables;
        config.harness_executables = image_config.harness_executables;
        config.inherited_env = image_config.inherited_env;
        config.toolchain_executables = image_config.toolchain_executables;
        // Check the actual image entrypoints before trusting any persisted snapshot. This also
        // catches missing/non-executable binaries even if a previous fixture left valid facts.
        let versions: serde_json::Value = serde_json::from_str(&docker(&[
            "exec",
            &container,
            "cat",
            "/opt/thala/harness-versions.json",
        ]))
        .unwrap();
        for table in &config.harness_tables {
            let name = serde_json::to_value(table.harness).unwrap();
            let name = name.as_str().unwrap();
            let version = docker(&[
                "exec",
                &container,
                &format!("/opt/harness/bin/{name}"),
                "--version",
            ]);
            assert_eq!(
                version.trim(),
                versions[name].as_str().unwrap(),
                "original image entrypoint {name} disagrees with its manifest"
            );
        }
    }
    config.discovery_interval_secs = 1;
    config.credential_poll_secs = 1;
    config.skill_scan_interval_secs = 1;
    config.tick_interval_ms = 100;
    fs::write(config_file, serde_json::to_vec(&config).unwrap()).unwrap();
    docker(&["restart", "--time", "60", &container]);
    poll(|| {
        python(&container, "import json,pathlib\nc=json.load(open('/etc/thala/daemon.json'));print(int((pathlib.Path(c['paths']['state_dir'])/'daemon-ready.json').is_file()))", &[]).trim() == "1"
    });
    poll(|| records(&container).len() == config.harness_tables.len());
    if !inject_scenarios {
        // Wait for a completed current pass; a pre-restart snapshot is insufficient evidence.
        docker(&[
            "exec",
            &container,
            "/opt/thala/bin/thala",
            "--config",
            "/etc/thala/daemon.json",
            "refresh",
            "--agents",
            "--json",
        ]);
    }
    Some((container, config))
}

#[test]
fn s11_12_container_discover_matches_image_manifest() {
    let Some((container, config)) = fixture(false) else {
        return;
    };
    let versions: serde_json::Value = serde_json::from_str(&docker(&[
        "exec",
        &container,
        "cat",
        "/opt/thala/harness-versions.json",
    ]))
    .unwrap();
    // Four-harness half: requires WP6's pi table and adapter before enabling acceptance.
    assert_eq!(config.harness_tables.len(), 4, "half: waiting for WP6");
    for table in &config.harness_tables {
        let record = records(&container)
            .into_iter()
            .find(|record| record.harness == table.harness)
            .unwrap();
        let name = serde_json::to_value(table.harness).unwrap();
        assert!(
            image_record_matches(
                &record,
                table,
                versions[name.as_str().unwrap()].as_str().unwrap(),
                if table.harness == HarnessKind::Pi {
                    &config.api_profiles[0].models
                } else {
                    &table.models
                }
            ),
            "image discovery disagrees with manifest: {record:?}"
        );
    }
}

fn image_record_matches(
    record: &DiscoveryRecord,
    table: &thala_daemon::agents::HarnessCommandTable,
    version: &str,
    models: &[String],
) -> bool {
    record.cli_present
        && record.version.as_deref() == Some(version)
        && record.available_models == models
        && record.login
            == if table.harness == HarnessKind::Agy {
                LoginState::Unknown
            } else {
                LoginState::LoggedOut
            }
        && !record.quota_readable
        && record.skill_support == table.skill_support
}

/// The F-SNAP6 predicate must reject inventory produced by a missing or wrong-version entry.
/// This part executes the real discovery pool with temporary executables, without Docker/UIDs.
#[test]
fn s11_12_image_manifest_rejects_missing_and_wrong_version_entrypoints() {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/codex.json"
    ))
    .unwrap();
    let entry = root.path().join("codex");
    let discover = || {
        thala_daemon::discovery::try_queue_discovery_with_cache(
            vec![table.clone()],
            BTreeMap::from([(HarnessKind::Codex, entry.to_string_lossy().into_owned())]),
            BTreeMap::new(),
            cache.to_string_lossy().into_owned(),
            root.path().join("tmp").to_string_lossy().into_owned(),
            None,
            Vec::new(),
            root.path().to_string_lossy().into_owned(),
            BTreeMap::new(),
            1,
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
    };
    let missing = discover();
    assert!(!missing.cli_present);
    assert!(!image_record_matches(
        &missing,
        &table,
        "codex expected 1.0",
        &table.models
    ));
    for version in ["codex wrong 2.0", "codex expected 1.0"] {
        fs::write(&entry, format!("#!/bin/sh\nif test \"$1\" = --version; then echo '{version}'; else echo 'Not logged in'; exit 1; fi\n")).unwrap();
        fs::set_permissions(&entry, fs::Permissions::from_mode(0o700)).unwrap();
        let record = discover();
        assert!(record.cli_present);
        assert_eq!(record.version.as_deref(), Some(version));
        assert_eq!(
            image_record_matches(&record, &table, "codex expected 1.0", &table.models),
            version == "codex expected 1.0"
        );
    }
}

#[test]
fn s11_12_periodic_discovery_reflects_credential_removal_without_launch() {
    let Some((container, config)) = fixture(true) else {
        return;
    };
    let root = PathBuf::from(
        std::env::var("THALA_WP5_CREDENTIALS").expect("host credentials bind required"),
    );
    let credential = root.join("codex/auth.json");
    assert!(!credential.exists(), "fixture refuses existing credentials");
    fs::create_dir_all(credential.parent().unwrap()).unwrap();
    fs::write(&credential, b"fake-wp5-credential").unwrap();
    poll(|| {
        records(&container).iter().any(|record| {
            record.harness == HarnessKind::Codex && record.login == LoginState::LoggedIn
        })
    });
    let started = Instant::now();
    fs::remove_file(credential).unwrap();
    poll(|| {
        records(&container).iter().any(|record| {
            record.harness == HarnessKind::Codex && record.login == LoginState::LoggedOut
        })
    });
    assert!(started.elapsed() < Duration::from_secs(config.credential_poll_secs + 3));
    let status = docker(&[
        "exec",
        &container,
        "/opt/thala/bin/thala",
        "--config",
        "/etc/thala/daemon.json",
        "status",
        "--json",
    ]);
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    let codex = status["runtime"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["agent_model"]["harness"] == "codex")
        .collect::<Vec<_>>();
    assert!(!codex.is_empty());
    assert!(codex.iter().all(|agent| agent["label"] == "不可用"));
    poll(|| {
        python(&container, "import json,pathlib\nc=json.load(open('/etc/thala/daemon.json'));print(int(any(e['kind']=='credential_source_missing' for e in json.load(open(pathlib.Path(c['paths']['state_dir'])/'daemon-doctor.json')))))", &[]).trim() == "1"
    });
    assert_eq!(python(&container, "import json,sqlite3\nc=json.load(open('/etc/thala/daemon.json'));print(sqlite3.connect(c['paths']['state_db']).execute('SELECT count(*) FROM jobs').fetchone()[0])", &[]).trim(), "0");
}

#[test]
fn s11_12_container_zero_paid_calls_over_three_cycles() {
    let Ok(name) = std::env::var("THALA_WP5_CONTAINER") else {
        eprintln!("DEFERRED: WP5 container fixture requires its explicit enable condition");
        return;
    };
    let endpoint = fake_endpoint(&name);
    let Some((container, config)) = fixture(true) else {
        return;
    };
    assert_eq!(config.harness_tables.len(), 4, "half: waiting for WP6");
    let log_count = || {
        python(
            &container,
            "import pathlib;print(len(list(pathlib.Path('/claim/wp5/argv').glob('*.json'))))",
            &[],
        )
        .trim()
        .parse::<usize>()
        .unwrap()
    };
    let before = log_count();
    let commands = config
        .harness_tables
        .iter()
        .map(|table| table.commands.len())
        .sum::<usize>();
    poll(|| log_count() >= before + commands * 3);
    // Includes startup, three cycles, credential removal, reset expiry, manual refresh and status.
    s11_12_periodic_discovery_reflects_credential_removal_without_launch();
    let executable = std::env::var("THALA_WP5_TEST_EXE")
        .expect("compiled container test binary required for the reset injection");
    docker(&[
        "exec",
        "-e",
        "THALA_WP5_SEED_RESET=1",
        &container,
        &executable,
        "--exact",
        "s11_12_container_seed_due_quota",
    ]);
    let after_seed = log_count();
    poll(|| log_count() > after_seed);
    docker(&[
        "exec",
        &container,
        "/opt/thala/bin/thala",
        "--config",
        "/etc/thala/daemon.json",
        "refresh",
        "--agents",
        "--json",
    ]);
    for _ in 0..100 {
        docker(&[
            "exec",
            &container,
            "/opt/thala/bin/thala",
            "--config",
            "/etc/thala/daemon.json",
            "status",
            "--json",
        ]);
    }
    let logged: Vec<serde_json::Value> = serde_json::from_str(&python(&container, "import json,pathlib;print(json.dumps([json.loads(p.read_text()) for p in pathlib.Path('/claim/wp5/argv').glob('*.json')]))", &[])).unwrap();
    for invocation in logged {
        let harness: HarnessKind = serde_json::from_value(invocation["harness"].clone()).unwrap();
        let argv: Vec<String> = serde_json::from_value(invocation["argv"].clone()).unwrap();
        let table = config
            .harness_tables
            .iter()
            .find(|table| table.harness == harness)
            .unwrap();
        assert!(
            table.commands.values().any(|command| command == &argv),
            "paid/unlisted argv: {argv:?}"
        );
    }
    assert_eq!(python(&container, "import pathlib;p=pathlib.Path('/claim/wp5/paid-count');print(p.read_text().strip() if p.exists() else '0')", &[]).trim(), "0");
    assert_eq!(
        endpoint.hits.load(Ordering::Acquire),
        0,
        "pi discovery contacted its live fake endpoint"
    );
}

#[test]
fn s11_12_container_seed_due_quota() {
    if std::env::var("THALA_WP5_SEED_RESET").as_deref() != Ok("1") {
        return;
    }
    let config = thala_daemon::config::load_config("/etc/thala/daemon.json").unwrap();
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &thala_daemon::cli::current_schema_range(),
        true,
    )
    .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let quota = serde_json::from_value(serde_json::json!({"subscription":"wp5-reset", "agent_model":{"harness":"codex","model":"codex"}, "weekly_remaining_pct":null,"five_hour_exhausted":true,"rate_limited_retry_after_secs":null,"credential_ok":true,"cli_present":true,"valid_until_unix":now-1,"observed_unix":now-2})).unwrap();
    thala_store::write::insert_snapshot_if_changed(
        &connection,
        thala_domain::snapshot::SnapshotKind::Quota,
        SnapshotBody::Quota(quota),
        now,
    )
    .unwrap();
}

#[test]
fn s9_6_container_skill_sync_generation_swap() {
    use std::os::unix::fs::{symlink, MetadataExt};
    let Some((container, config)) = fixture(true) else {
        return;
    };
    let root = PathBuf::from(std::env::var("THALA_WP5_SKILLS").expect("host skills bind required"));
    let inode = fs::metadata(&root).unwrap().ino();
    for (generation, names) in [
        ("gen-wp5-old", ["wp5-old-a", "wp5-old-b"]),
        ("gen-wp5-new", ["wp5-new-a", "wp5-new-b"]),
    ] {
        for name in names {
            fs::create_dir_all(root.join(generation).join(name)).unwrap();
            fs::write(
                root.join(generation).join(name).join("SKILL.md"),
                format!("---\nname: {name}\ndescription: fixture\n---\n"),
            )
            .unwrap();
        }
        fs::write(root.join(generation).join(".complete"), generation).unwrap();
    }
    let swap = |generation: &str| {
        match fs::remove_file(root.join("current.wp5")) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => panic!("{error}"),
        }
        symlink(generation, root.join("current.wp5")).unwrap();
        fs::rename(root.join("current.wp5"), root.join("current")).unwrap();
    };
    swap("gen-wp5-old");
    poll(
        || matches!(latest(&container,"skill_list"), SnapshotBody::SkillList(list) if list.entries.iter().map(|entry| entry.name.as_str()).eq(["wp5-old-a","wp5-old-b"])),
    );
    let started = Instant::now();
    swap("gen-wp5-new");
    poll(|| {
        let SnapshotBody::SkillList(list) = latest(&container, "skill_list") else {
            panic!("missing skill list")
        };
        let names = list
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        assert!(
            names == ["wp5-old-a", "wp5-old-b"] || names == ["wp5-new-a", "wp5-new-b"],
            "mixed generation: {names:?}"
        );
        names == ["wp5-new-a", "wp5-new-b"]
    });
    assert!(started.elapsed() < Duration::from_secs(config.skill_scan_interval_secs + 3));
    assert_eq!(
        fs::metadata(root).unwrap().ino(),
        inode,
        "mounted stable parent was replaced"
    );
}
