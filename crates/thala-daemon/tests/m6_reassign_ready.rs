//! M6 改派預留回歸（驗收 g）：真正的 thala-core 收取 codex 的失敗後改派到 claude，
//! 之後多個 tick 不得取代已預留的改派 job，且該 job 仍可被啟動一次。
#![cfg(all(unix, feature = "test-support"))]

mod common;

use std::thread;
use std::time::{Duration, Instant};
use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
use thala_domain::budget::LedgerKind;
use thala_domain::ids::NonEmptyString;
use thala_domain::job::{Job, JobState};
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::SnapshotBody;

const RUNTIME_INSTANCE: &str = "ri-wp12b-cleanup";
const TICKS_AFTER_REASSIGN: usize = 10;

/// 改派的 claude 模型：策略中只有 claude-opus-5-5 能當 planner，builder 用 claude-haiku-5-5。
fn claude_model(
    persona: thala_domain::persona::Persona,
) -> thala_domain::authorization::AgentModel {
    thala_domain::authorization::AgentModel {
        harness: "claude".into(),
        model: if persona == thala_domain::persona::Persona::Planner {
            "claude-opus-5-5"
        } else {
            "claude-haiku-5-5"
        }
        .into(),
    }
}

type Fixture = (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_store::connection::StoreConnectionReceipt,
    Job,
);

/// 沒有 plan 的 planner job：原因固定為 Initial 的 stage（驗收 g 的 planner 輪）。
fn ready_planner_fixture() -> Fixture {
    use thala_domain::ids::StageId;
    use thala_domain::job::RuntimeInstanceSource;
    use thala_testkit::builders::ClaimFactsBuilder;
    let runtime = common::TestRuntime::new().expect("isolated runtime");
    let scenario = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write scenario");
    let mut config = common::daemon_config(&runtime).expect("injected daemon config");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake harness environment"),
    );
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).expect("open repo");
    let head = git
        .head_commit(&runtime.repo_dir)
        .expect("read HEAD")
        .expect("initial commit");
    let mut facts = ClaimFactsBuilder::new("claim-m6-planner").build();
    facts.plan = None;
    facts.authorization.same_uid_opt_in = true;
    facts.merge_queue.current_tip = head.clone();
    facts
        .gate_sources
        .values_mut()
        .for_each(|source| *source = head.clone());
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .expect("fixture authorizes Codex")
        .model
        .clone();
    let observed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time after epoch")
        .as_secs();
    let stage =
        thala_domain::next_step::stage_for_ready_job(&facts, &StageId::from(StageId::PLANNING))
            .expect("bootstrap planner stage");
    let connection = common::launch::open_test_store(&runtime).expect("open store");
    let job = common::launch::install_ready_planner_fixture(
        &connection,
        &mut facts,
        stage,
        discovery(
            HarnessKind::Codex,
            &[model.as_str()],
            "fake-codex",
            observed,
        ),
    )
    .expect("install planner fixture");
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        RUNTIME_INSTANCE,
        1_800_000_000,
    )
    .expect("record runtime instance");
    (runtime, config, connection, job)
}

fn wait_until<T>(what: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "等待逾時：{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn discovery(
    harness: HarnessKind,
    models: &[&str],
    version: &str,
    observed: u64,
) -> DiscoveryRecord {
    DiscoveryRecord {
        harness,
        unavailable_reason: None,
        cli_present: true,
        version: Some(version.into()),
        available_models: models.iter().map(|m| (*m).into()).collect(),
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: observed,
        login_failure_valid_until_unix: None,
    }
}

fn run_case(stderr: &str, expected_failure: &str, with_policy: bool) {
    run_fixture_case(
        common::worktree_cleanup::ready_builder_fixture(),
        stderr,
        expected_failure,
        with_policy,
        None,
    );
}

fn run_planner_case(stderr: &str, expected_failure: &str, with_policy: bool) {
    run_fixture_case(
        ready_planner_fixture(),
        stderr,
        expected_failure,
        with_policy,
        None,
    );
}

fn run_fixture_case(
    (runtime, mut config, connection, job): Fixture,
    stderr: &str,
    expected_failure: &str,
    with_policy: bool,
    usage_limit: Option<u64>,
) {
    config.tick_interval_ms = 10;
    let failed_model = job.agent_model.clone();
    let second_codex = thala_domain::authorization::AgentModel {
        harness: "codex".into(),
        model: "usage-limit-second".into(),
    };
    let mut scenario_value = serde_json::json!({
        "paid_call": false,
        "model": failed_model.model,
        "stderr": stderr,
        "exit_code": 1
    });
    // 真實樣本：codex 以 UTC+8 印出重置時間，重置在現在之後 reset_in 秒。
    let reset_unix = usage_limit.map(|reset_in| {
        let target = unix_now() + reset_in;
        scenario_value = usage_limit_scenario(&failed_model.model, target);
        // codex 只印到分鐘，Thala 取該分鐘的第 59 秒。
        target / 60 * 60 + 59
    });
    let scenario = runtime
        .write_scenario(&scenario_value)
        .expect("write failing scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &scenario)
            .expect("fake codex environment"),
    );
    // 使用正式的失敗標記表，而不是 test-support 的精簡解析。
    config.inherited_env.remove("THALA_FAKE_AS");

    // 修訂授權，加入 claude；兩個 harness 都有 discovery。
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).expect("load facts");
    let mut authorization = facts.authorization.clone();
    authorization.version += 1;
    if !authorization
        .allowed_agent_models
        .contains(&claude_model(job.persona))
    {
        authorization
            .allowed_agent_models
            .push(claude_model(job.persona));
    }
    if usage_limit.is_some() {
        authorization
            .allowed_agent_models
            .push(second_codex.clone());
    }
    thala_store::write::insert_authorization(&connection, &job.claim, &authorization)
        .expect("insert revised authorization");
    let observed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time after epoch")
        .as_secs();
    let capability = SnapshotBody::AgentCapability {
        available: vec![
            failed_model.clone(),
            second_codex.clone(),
            claude_model(job.persona),
            thala_domain::authorization::AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
        ],
        discovered: vec![
            discovery(
                HarnessKind::Codex,
                &[failed_model.model.as_str(), second_codex.model.as_str()],
                "fake-codex",
                observed,
            ),
            discovery(
                HarnessKind::Claude,
                &[claude_model(job.persona).model.as_str(), "haiku"],
                "fake-claude",
                observed,
            ),
        ],
    };
    thala_store::write::persist_discovery_batch(&connection, &capability, None, observed)
        .expect("persist two-harness discovery");

    // 先讓失敗的 job 跑完，再啟用策略（順序相反時策略晚於預留，job 不能啟動）。
    let wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, RUNTIME_INSTANCE, &job)
            .expect("launch failing job");
    assert_eq!(wrappers.len(), 1);
    for mut wrapper in wrappers {
        assert!(wrapper.wait().expect("wait wrapper").success());
    }
    if with_policy {
        let policy = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json"))
            .expect("parse scheduling policy");
        thala_store::write::record_scheduling_policy_version(&connection, &policy, observed)
            .expect("record policy version");
        thala_store::write::activate_scheduling_policy(
            &connection,
            &policy.revision,
            ProfileNameKind::Balanced,
            None,
            &NonEmptyString::new("測試").unwrap(),
            observed,
        )
        .expect("activate policy");
    }

    let mut core = common::core_loop::spawn_core(&runtime, &config, RUNTIME_INSTANCE)
        .expect("spawn real Core");
    core.wait_for_runtime_identity().expect("Core identity");
    let failure: String = wait_until("Core 收取失敗結果", Duration::from_secs(15), || {
        connection
            .query_row(
                "SELECT failure_class FROM job_results WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .ok()
    });
    assert_eq!(failure, expected_failure);
    if let Some(reset) = reset_unix {
        let weekly = expected_failure == "weekly_quota_exhausted";
        let state = |at: u64| -> Vec<thala_domain::resource::AvailabilityDecision> {
            let facts = thala_store::facts::load_claim_facts_with_runtime_and_quota_ttl(
                &connection,
                &job.claim,
                RUNTIME_INSTANCE,
                at,
                config.weekly_quota_ttl_secs,
            )
            .expect("load facts at time");
            [&failed_model, &second_codex]
                .into_iter()
                .map(|model| {
                    let row = facts
                        .resources
                        .subscriptions
                        .iter()
                        .find(|row| &row.agent_model == model)
                        .expect("codex subscription row");
                    thala_domain::resource::decide_availability(row)
                })
                .collect()
        };
        let blocked = if weekly {
            thala_domain::resource::AvailabilityDecision::SkipToNext
        } else {
            thala_domain::resource::AvailabilityDecision::TemporarilyUnavailable
        };
        for at in [unix_now() + 60, reset - 1] {
            assert_eq!(state(at), vec![blocked.clone(); 2], "重置前 {at}");
        }
        assert_eq!(
            state(reset),
            vec![thala_domain::resource::AvailabilityDecision::AvailableQuotaUnknown; 2],
            "重置時間到"
        );
    }

    let stage_jobs = |connection: &thala_store::connection::Connection| -> Vec<Job> {
        thala_store::facts::load_jobs(connection, &job.claim)
            .expect("load jobs")
            .into_iter()
            .filter(|candidate| candidate.stage == job.stage)
            .collect()
    };
    let reassigned = wait_until("attempt 2 出現", Duration::from_secs(15), || {
        stage_jobs(&connection)
            .into_iter()
            .find(|candidate| candidate.r#ref.attempt == 2)
    });

    // Core 再完成 10 個 tick：刪除 core-tick.json 後等它重新出現（輪詢，不用固定 sleep）。
    let tick_file = std::path::Path::new(&config.paths.state_dir).join("core-tick.json");
    for _ in 0..TICKS_AFTER_REASSIGN {
        let _ = std::fs::remove_file(&tick_file);
        wait_until("下一個 tick", Duration::from_secs(15), || {
            tick_file.is_file().then_some(())
        });
    }

    let jobs = stage_jobs(&connection);
    assert_eq!(jobs.len(), 2, "改派的 job 不得被取代：{jobs:#?}");
    let current = jobs
        .iter()
        .find(|candidate| candidate.r#ref.attempt == 2)
        .expect("attempt 2 仍在");
    assert_eq!(current.r#ref, reassigned.r#ref);
    // 無策略時選到夾具原有的 claude 模型，有策略時選到策略支援的模型；兩者都是 claude。
    assert_eq!(current.agent_model.harness, "claude");
    assert!(current.current);
    assert!(matches!(current.state, JobState::Ready));
    let ledger = thala_store::facts::load_ledger(&connection, &job.claim).expect("load ledger");
    assert!(
        !ledger
            .iter()
            .any(|entry| entry.kind == LedgerKind::Release
                && entry.reservation == current.reservation),
        "改派 job 的預留不得 release"
    );

    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());

    // 以 claude 的假 harness 啟動，恰好一個程序。
    let success = runtime
        .write_scenario(&serde_json::json!({"paid_call": false}))
        .expect("write success scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("claude", &success)
            .expect("fake claude environment"),
    );
    let wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, RUNTIME_INSTANCE, current)
            .expect("launch reassigned job");
    assert_eq!(wrappers.len(), 1, "恰好啟動一個程序");
    for mut wrapper in wrappers {
        assert!(wrapper.wait().expect("wait wrapper").success());
    }
}

#[test]
fn model_unavailable_without_policy_keeps_reassigned_job() {
    run_case("model unavailable", "model_unavailable", false);
}

#[test]
fn model_unavailable_with_policy_keeps_reassigned_job() {
    run_case("model unavailable", "model_unavailable", true);
}

#[test]
fn weekly_quota_exhausted_without_policy_keeps_reassigned_job() {
    run_case("weekly quota exhausted", "weekly_quota_exhausted", false);
}

#[test]
fn weekly_quota_exhausted_with_policy_keeps_reassigned_job() {
    run_case("weekly quota exhausted", "weekly_quota_exhausted", true);
}

#[test]
fn capacity_without_policy_keeps_reassigned_job() {
    run_case("capacity unavailable", "capacity", false);
}

#[test]
fn capacity_with_policy_keeps_reassigned_job() {
    run_case("capacity unavailable", "capacity", true);
}

#[test]
fn planner_model_unavailable_without_policy_keeps_reassigned_job() {
    run_planner_case("model unavailable", "model_unavailable", false);
}

#[test]
fn planner_model_unavailable_with_policy_keeps_reassigned_job() {
    run_planner_case("model unavailable", "model_unavailable", true);
}

#[test]
fn planner_weekly_quota_exhausted_without_policy_keeps_reassigned_job() {
    run_planner_case("weekly quota exhausted", "weekly_quota_exhausted", false);
}

#[test]
fn planner_weekly_quota_exhausted_with_policy_keeps_reassigned_job() {
    run_planner_case("weekly quota exhausted", "weekly_quota_exhausted", true);
}

#[test]
fn planner_capacity_without_policy_keeps_reassigned_job() {
    run_planner_case("capacity unavailable", "capacity", false);
}

#[test]
fn planner_capacity_with_policy_keeps_reassigned_job() {
    run_planner_case("capacity unavailable", "capacity", true);
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time after epoch")
        .as_secs()
}

/// 以 UTC+8 把 unix 秒（取該分鐘）印成 codex 的「Dec 27th, 2026 7:01 AM」。
fn codex_local_text(unix: u64) -> String {
    let local = unix + 8 * 3600;
    let days = (local / 86400) as i64;
    // civil_from_days（Howard Hinnant）。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let names = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let suffix = match (day % 10, day) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    let minutes = local % 86400 / 60;
    let (hour, minute) = (minutes / 60, minutes % 60);
    let clock12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    let meridiem = if hour < 12 { "AM" } else { "PM" };
    format!(
        "{} {day}{suffix}, {year} {clock12}:{minute:02} {meridiem}",
        names[(month - 1) as usize]
    )
}

fn iso_utc(unix: u64, shift_secs: u64) -> String {
    // 與 codex_local_text 相同的民曆換算，輸出 rollout 用的時間（shift 為 0 時是 UTC）。
    let local = unix + shift_secs;
    let (days, rest) = ((local / 86400) as i64, local % 86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn usage_limit_scenario(model: &str, reset_unix: u64) -> serde_json::Value {
    let fixture = include_str!("fixtures/codex-usage-limit.jsonl");
    let text = codex_local_text(reset_unix);
    let stdout = fixture
        .replace("Dec 27th, 2026 7:01 AM", &text)
        .trim_end()
        .to_owned();
    let now = unix_now();
    serde_json::json!({
        "paid_call": false,
        "model": model,
        "stdout": stdout,
        "exit_code": 1,
        "codex_rollout_time": {
            "local": iso_utc(now, 8 * 3600).replace(':', "-"),
            "utc": format!("{}Z", iso_utc(now, 0)),
        },
        "codex_thread_id": "thread-usage-limit",
    })
}

#[test]
fn codex_usage_limit_reassigns_and_stops_codex_until_reset() {
    for (reset_in, failure, with_policy) in [
        (64 * 3600, "weekly_quota_exhausted", false),
        (64 * 3600, "weekly_quota_exhausted", true),
        (4 * 3600, "model_unavailable", true),
    ] {
        run_fixture_case(
            common::worktree_cleanup::ready_builder_fixture(),
            "",
            failure,
            with_policy,
            Some(reset_in),
        );
    }
}

fn terminal_exit(exit_code: i32) -> thala_domain::job::TerminalRecord {
    let (runtime, mut config, connection, job) = common::worktree_cleanup::ready_builder_fixture();
    let mut scenario = usage_limit_scenario(&job.agent_model.model, unix_now() + 64 * 3600);
    scenario["exit_code"] = exit_code.into();
    let path = runtime.write_scenario(&scenario).expect("write scenario");
    common::launch::add_fake_harness_environment(
        &mut config,
        runtime
            .fake_harness_env("codex", &path)
            .expect("fake codex environment"),
    );
    config.inherited_env.remove("THALA_FAKE_AS");
    let wrappers =
        common::core_loop::launch_fake_ready_job(&config, &connection, RUNTIME_INSTANCE, &job)
            .expect("launch job");
    for mut wrapper in wrappers {
        assert!(wrapper.wait().expect("wait wrapper").success());
    }
    let mut pending = vec![std::path::PathBuf::from(&config.paths.runtime_root)];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)
            .expect("read runtime root")
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.file_name().is_some_and(|name| name == "terminal.json") {
                return thala_daemon::envelope_io::read_json(&path).expect("read terminal");
            }
        }
    }
    panic!("terminal.json 不存在");
}

#[test]
fn codex_usage_limit_text_is_ignored_when_the_job_exits_zero() {
    use thala_domain::agent::FailureMarker::WeeklyQuotaExhausted;
    assert!(!terminal_exit(0)
        .failure_markers
        .contains(&WeeklyQuotaExhausted));
    assert!(terminal_exit(1)
        .failure_markers
        .contains(&WeeklyQuotaExhausted));
}
