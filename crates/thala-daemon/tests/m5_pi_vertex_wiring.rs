//! WP9 wiring: TestRuntime with real Core, SQLite, discovery, launch, wrapper and harvest.
//! Only the final pi executable is replaced; no network or real credentials.
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use thala_daemon::config::{load_config, DaemonConfig};
use thala_domain::agent::HarnessKind;
use thala_domain::authorization::{AgentModel, ApiFallback};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId, Seq};
use thala_domain::resource::ConcurrencyLimitRecord;
use thala_domain::snapshot::Snapshot;
use thala_domain::trial::ProviderKind;
use thala_store::connection::Connection;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn install_claim(connection: &Connection, runtime: &common::TestRuntime, name: &str) {
    let mut facts = ClaimFactsBuilder::new(name).build();
    facts.authorization.allowed_agent_models = vec![
        AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        },
        AgentModel {
            harness: "pi".into(),
            model: "claude-haiku-5-5".into(),
        },
    ];
    facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
    facts.authorization.same_uid_opt_in = true;
    facts.authorization.max_concurrent_jobs_global = 8;
    facts.authorization.max_concurrent_jobs_per_subscription = 8;
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    common::launch_recovery::make_gate_configuration_valid(&mut facts, runtime, &head).unwrap();
    let seq: u64 = connection
        .query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    facts.snapshots = facts
        .snapshots
        .into_iter()
        .enumerate()
        .map(|(i, (kind, snapshot))| {
            (
                kind,
                Snapshot::new(kind, Seq(seq + i as u64 + 1), snapshot.body).unwrap(),
            )
        })
        .collect();
    write_claim_facts_fixture(connection, &facts).unwrap();
    thala_store::write::insert_budget(
        connection,
        &Budget::new(
            BudgetId::from(format!("{name}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id),
            Units(100),
        )
        .unwrap(),
    )
    .unwrap();
}

struct WrapperGuard {
    release: std::path::PathBuf,
    children: Vec<std::process::Child>,
}
impl Drop for WrapperGuard {
    fn drop(&mut self) {
        let _ = fs::write(&self.release, "done");
        for child in self.children.drain(..) {
            let _ = common::wait_for_child(child, Duration::from_secs(5));
        }
    }
}

fn probes(runtime: &common::TestRuntime) -> Vec<Value> {
    fs::read_dir(&runtime.paths.job_home_root)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.ok()?.path().join("wp9-probe.json");
            serde_json::from_slice(&fs::read(path).ok()?).ok()
        })
        .collect()
}

#[test]
fn m5_thr1_pi_profiles_core_launch_harvest_cooldown_and_recovery() {
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.core_uid = None;
    config.tick_interval_ms = 20;
    config.worktree_capacity = 8;
    config.concurrency_limits = Some(ConcurrencyLimitRecord {
        global: 8,
        default_per_subscription: 8,
        per_subscription: BTreeMap::new(),
        per_provider: BTreeMap::from([
            (ProviderKind::GoogleVertex, 1),
            (ProviderKind::Anthropic, 1),
        ]),
    });
    config
        .harness_tables
        .retain(|table| table.harness == HarnessKind::Pi);
    config.harness_tables[0].dispatch_enabled = true;
    config.api_profiles = serde_json::from_value(json!([
        {"profile":"google-vertex","endpoint":"google_vertex","base_url":"https://aiplatform.googleapis.com",
         "models":["gemini-4-argon"],"key_file":"pi/trial-vertex-key","unit_kind":"kilo_tokens",
         "reserve_units_per_job":10,"budget_version":1,"provider_env":{"GOOGLE_CLOUD_LOCATION":"global"}},
        {"profile":"anthropic","endpoint":"anthropic","base_url":"https://api.anthropic.com",
         "models":["claude-haiku-5-5"],"key_file":"pi/key","unit_kind":"kilo_tokens",
         "reserve_units_per_job":10,"budget_version":1}
    ])).unwrap();
    config.api_budget_limits = BTreeMap::from([
        ("google-vertex".into(), Units(1000)),
        ("anthropic".into(), Units(1000)),
    ]);
    // Both discovery's cache and Local's explicit source are isolated fixtures.
    for directory in [
        &config.paths.credential_source_home,
        &config.paths.credential_cache_dir,
    ] {
        fs::create_dir_all(Path::new(directory).join("pi")).unwrap();
        fs::write(
            Path::new(directory).join("pi/trial-vertex-key"),
            "fixture-vertex-key-1234567890",
        )
        .unwrap();
        fs::write(Path::new(directory).join("pi/key"), "fixture-anthropic-key").unwrap();
    }
    let first = runtime.root.path().join("first-vertex");
    let release = runtime.root.path().join("release");
    let probe = runtime.root.path().join("pi-probe.py");
    fs::write(&probe, format!(r#"import json, os, pathlib, sys, time
args = sys.argv[1:]
if args == ['--version']:
    print('1.3.0'); sys.exit(0)
provider = args[args.index('--provider') + 1]
model = args[args.index('--model') + 1]
home = pathlib.Path(os.environ['HOME'])
record = {{'provider': provider, 'model': model, 'argv': args,
          'location': os.environ.get('GOOGLE_CLOUD_LOCATION'),
          'vertex_key': os.environ.get('GOOGLE_CLOUD_API_KEY') == 'fixture-vertex-key-1234567890',
          'anthropic_key': os.environ.get('ANTHROPIC_AUTH_TOKEN') == 'fixture-anthropic-key',
          'files': sorted(str(p.relative_to(home)) for p in home.glob('pi/*')),
          'unix': int(time.time())}}
(home / 'wp9-probe.json').write_text(json.dumps(record))
print(json.dumps({{'type':'message_end','message':{{'role':'assistant','model':model,'content':[],
      'usage':{{'input':1,'output':1,'cacheRead':0,'cacheWrite':0,'totalTokens':2}}}}}}), flush=True)
first = pathlib.Path({first:?})
if provider == 'google-vertex' and not first.exists():
    first.touch()
    print(json.dumps({{'type':'rate_limit_event','rate_limit_info':{{'status':'rejected','resetsAt':int(time.time())+12}}}}), flush=True)
    print('status 429', file=sys.stderr, flush=True)
    sys.exit(1)
while not pathlib.Path({release:?}).exists():
    time.sleep(0.02)
"#, first = first.to_string_lossy(), release = release.to_string_lossy())).unwrap();
    let original = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/harness/pi-wrapper.sh"),
    )
    .unwrap();
    let exec = "exec \"${harness_root%/*}/node/bin/node\" \"$harness_root/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js\" \"$@\"";
    assert!(original.contains(exec));
    let wrapper = runtime.root.path().join("pi-wrapper.sh");
    fs::write(
        &wrapper,
        original.replace(
            exec,
            &format!("exec /usr/bin/python3 {} \"$@\"", probe.display()),
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    config
        .harness_executables
        .insert(HarnessKind::Pi, wrapper.display().to_string());
    let config_file = runtime.root.path().join("wp9-config.json");
    fs::write(&config_file, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut invalid = config.clone();
    invalid.api_profiles[1].models.push("gemini-4-argon".into());
    let invalid_file = runtime.root.path().join("invalid-config.json");
    fs::write(&invalid_file, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(
        load_config(&invalid_file).is_err(),
        "duplicate model must be refused at load"
    );
    let config: DaemonConfig = load_config(&config_file).unwrap();
    let connection = common::launch::open_test_store(&runtime).unwrap();
    install_claim(&connection, &runtime, "wp9-wiring");
    let authorization =
        thala_store::facts::load_claim_facts(&connection, &ClaimId::from("wp9-wiring"))
            .unwrap()
            .authorization;
    let vertex_cache = Path::new(&config.paths.credential_cache_dir).join("pi/trial-vertex-key");
    fs::remove_file(&vertex_cache).unwrap();
    let partial = thala_daemon::discovery::try_queue_discovery_for_config(
        &config,
        config.harness_tables.clone(),
    )
    .unwrap()
    .recv_timeout(Duration::from_secs(5))
    .unwrap();
    assert_eq!(
        partial.available_models,
        vec!["claude-haiku-5-5"],
        "a missing profile key must exclude only that profile"
    );
    fs::write(&vertex_cache, "fixture-vertex-key-1234567890").unwrap();
    let record = thala_daemon::discovery::try_queue_discovery_for_config(
        &config,
        config.harness_tables.clone(),
    )
    .unwrap()
    .recv_timeout(Duration::from_secs(5))
    .unwrap();
    assert_eq!(record.login, thala_domain::agent::LoginState::LoggedIn);
    assert_eq!(
        record.available_models,
        vec!["gemini-4-argon", "claude-haiku-5-5"]
    );
    thala_store::write::persist_discovery_batch(
        &connection,
        &thala_domain::snapshot::SnapshotBody::AgentCapability {
            available: record
                .available_models
                .iter()
                .map(|model| AgentModel {
                    harness: "pi".into(),
                    model: model.clone(),
                })
                .collect(),
            discovered: vec![record],
        },
        None,
        now(),
    )
    .unwrap();
    let mut core = common::core_loop::spawn_core(&runtime, &config, "wp9-wiring-runtime").unwrap();
    core.wait_for_first_tick().unwrap();
    let diagnostic = || core.stderr_diagnostics();
    let process_tree = common::launch::TestProcessTree::new();
    let mut wrappers = WrapperGuard {
        release: release.clone(),
        children: Vec::new(),
    };
    let mut doctor = Vec::new();
    // Drive the exact daemon launch entry point without its Unix monitor socket.
    // Discovery above uses the daemon queue; Core owns next_step, dispatch and harvest.
    let mut drive = || {
        let facts = thala_store::facts::load_claim_facts(&connection, &ClaimId::from("wp9-wiring"))
            .unwrap();
        let discoveries = facts
            .snapshots
            .values()
            .filter_map(|snapshot| {
                if let thala_domain::snapshot::SnapshotBody::AgentCapability {
                    discovered, ..
                } = &snapshot.body
                {
                    Some(
                        discovered
                            .iter()
                            .map(|row| (row.harness, row.clone()))
                            .collect::<BTreeMap<_, _>>(),
                    )
                } else {
                    None
                }
            })
            .next()
            .unwrap_or_default();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp9-wiring-runtime",
            Some(thala_domain::job::JobIsolation::SameUidOptIn),
            &discoveries,
            &mut doctor,
            &mut wrappers.children,
            &process_tree,
        )
        .unwrap();
        for child in &mut wrappers.children {
            let _ = child.try_wait();
        }
    };

    assert!(
        common::poll_until(Duration::from_secs(10), || {
            drive();
            !probes(&runtime).is_empty()
        }),
        "selected profile must reach the real wrapper: {}; view: {:?}; jobs: {:?}; {}",
        diagnostic(),
        thala_store::facts::load_derived_view(&connection, &ClaimId::from("wp9-wiring")).unwrap(),
        thala_store::facts::load_claim_facts(&connection, &ClaimId::from("wp9-wiring"))
            .unwrap()
            .jobs,
        common::wp7::launch_tree_diagnostic(&config.paths, None)
    );
    let initial = probes(&runtime)
        .into_iter()
        .find(|row| row["provider"] == "google-vertex")
        .unwrap();
    assert_eq!(initial["location"], "global", "provider_env must reach pi");
    assert_eq!(
        initial["vertex_key"], true,
        "only the selected profile key reaches pi"
    );
    assert_eq!(initial["files"], json!(["pi/vertex-key"]));
    assert_eq!(initial["anthropic_key"], false);
    assert!(!initial["argv"].to_string().contains("fixture-vertex-key"));

    assert!(
        common::poll_until(Duration::from_secs(10), || {
            drive();
            !thala_store::facts::load_provider_throttle_events(&connection)
                .unwrap()
                .is_empty()
        }),
        "harvest must persist the real wrapper's 429: {}",
        diagnostic()
    );
    let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].provider, ProviderKind::GoogleVertex);
    let event_job = events[0]
        .job
        .as_ref()
        .expect("event must bind the harvested job");
    assert!(
        common::poll_until(Duration::from_secs(5), || {
            drive();
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM job_results WHERE job_id=?1 AND attempt=?2)",
                    rusqlite::params![event_job.job.as_ref(), event_job.attempt],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        }),
        "the event must be followed by a collected result"
    );
    let failure: String = connection
        .query_row(
            "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
            rusqlite::params![event_job.job.as_ref(), event_job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        failure, "rate_limited",
        "429 keeps its non-semantic classification"
    );
    let reserved_profile: String = connection
        .query_row(
            "SELECT profile FROM job_api_reservations WHERE job_id=?1 AND attempt=?2",
            rusqlite::params![event_job.job.as_ref(), event_job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        reserved_profile, "google-vertex",
        "Vertex reserves its own profile budget"
    );
    let retry = events[0]
        .retry_after_secs
        .expect("wrapper must parse retry-after");
    assert!((1..=12).contains(&retry));
    let until = events[0].observed_unix + u64::from(retry);
    assert!(
        common::poll_until(Duration::from_secs(8), || {
            drive();
            probes(&runtime)
                .iter()
                .any(|row| row["provider"] == "anthropic")
        }),
        "next tick must skip Vertex and dispatch Anthropic: {}",
        diagnostic()
    );
    assert!(
        now() < until,
        "fallback must happen during the persisted cooldown"
    );
    let fallback = probes(&runtime)
        .into_iter()
        .find(|row| row["provider"] == "anthropic")
        .unwrap();
    assert_eq!(fallback["anthropic_key"], true);
    assert_eq!(fallback["files"], json!(["pi/key"]));
    assert_eq!(fallback["vertex_key"], false);
    let claim = ClaimId::from("wp9-wiring");
    let facts = thala_store::facts::load_claim_facts(&connection, &claim).unwrap();
    assert_eq!(
        facts.authorization, authorization,
        "authorization stays unchanged"
    );
    let view = thala_store::facts::load_derived_view(&connection, &claim)
        .unwrap()
        .unwrap();
    assert!(view.questions.is_empty());
    assert!(view
        .rendered
        .actions
        .iter()
        .all(|action| !action.contains("目前受阻")));
    let fallback_job = facts
        .jobs
        .iter()
        .find(|job| job.agent_model.model == "claude-haiku-5-5")
        .unwrap();
    let trace = thala_store::facts::load_job_selection_trace(&connection, &fallback_job.r#ref)
        .unwrap()
        .unwrap();
    assert!(
        trace
            .selected
            .as_ref()
            .is_some_and(|model| model.model == "claude-haiku-5-5")
            && trace
                .excluded
                .iter()
                .any(|(model, _)| model.model == "gemini-4-argon"),
        "stored dispatch trace must prove the provider filter: {trace:?}"
    );
    let interventions: i64 = connection
        .query_row("SELECT count(*) FROM interventions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(interventions, 0);
    let (discovered, _) = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
    assert_eq!(
        discovered[0].available_models.len(),
        2,
        "persisted discovery includes both profiles"
    );
    // A second claim cannot consume the occupied Anthropic slot during cooling.
    install_claim(&connection, &runtime, "wp9-recovery");
    assert!(common::poll_until(Duration::from_secs(3), || {
        drive();
        thala_store::facts::load_derived_view(&connection, &ClaimId::from("wp9-recovery"))
            .unwrap()
            .is_some()
    }));
    if now() < until {
        assert_eq!(
            probes(&runtime).len(),
            2,
            "provider cap and cooling must prevent another launch"
        );
        let blocked =
            thala_store::facts::load_claim_facts(&connection, &ClaimId::from("wp9-recovery"))
                .unwrap();
        assert!(
            blocked.jobs.is_empty(),
            "next_step must enforce provider capacity before dispatch"
        );
    }
    assert!(
        common::poll_until(Duration::from_secs(20), || {
            drive();
            probes(&runtime).len() >= 3
        }),
        "expiry must restore Vertex without changing authorization: {}",
        diagnostic()
    );
    let recovered = probes(&runtime)
        .into_iter()
        .filter(|row| row["provider"] == "google-vertex")
        .max_by_key(|row| row["unix"].as_u64())
        .unwrap();
    assert!(
        recovered["unix"].as_u64().unwrap() >= until,
        "Vertex must not launch before expiry"
    );
    assert_eq!(recovered["location"], "global");
    assert_eq!(
        thala_store::facts::load_provider_throttle_events(&connection)
            .unwrap()
            .len(),
        1
    );
    fs::write(&release, "done").unwrap();
    core.request_stop().unwrap();
    assert!(core.wait().unwrap().success());
}
