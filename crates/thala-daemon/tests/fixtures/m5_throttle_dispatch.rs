// F-THR1 / F-THR3: harvest persisted terminal output, then run the production
// claim processing path through selection, admission, dispatch and stored trace.
// Removing the provider deadline filter must dispatch the throttled first model.

fn throttle_dispatch_claim(
    connection: &Connection,
    config: &DaemonConfig,
    id: &str,
    models: &[AgentModel],
    now: u64,
    wait_not_blocked: bool,
) -> (Vec<AgentModel>, thala_domain::resource::FallbackTrace) {
    let models_in = models.to_vec();
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let mut facts = ClaimFactsBuilder::new(id).build();
    facts.authorization.allowed_agent_models = models.to_vec();
    if let Some((freeze, _)) = thala_store::facts::load_active_measurement_freeze(connection).unwrap() {
        facts.authorization.measurement_freeze = Some(freeze.freeze_digest);
    }
    facts.authorization.api_fallback =
        thala_domain::authorization::ApiFallback::AllowedAfterSubscriptions;
    facts.authorization.max_concurrent_jobs_global = 32;
    facts.authorization.max_concurrent_jobs_per_subscription = 32;
    facts.authorization.same_uid_opt_in = true;
    // Give each observation its own sequence when sharing a database with harvest.
    let seq = current_facts_seq(connection).unwrap();
    facts.snapshots = facts
        .snapshots
        .iter()
        .enumerate()
        .map(|(index, (kind, snapshot))| {
            (
                *kind,
                thala_domain::snapshot::Snapshot::new(
                    *kind,
                    Seq(seq.0 + 1 + index as u64),
                    snapshot.body.clone(),
                )
                .unwrap(),
            )
        })
        .collect();
    write_claim_facts_fixture(connection, &facts).unwrap();
    thala_store::write::insert_budget(
        connection,
        &Budget::new(
            BudgetId::from(format!("{id}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    )
    .unwrap();
    let mut git = GitCli::open(&config.repo_dir).unwrap();
    process_claim(
        connection,
        config,
        "throttle-selection-runtime",
        JobIsolation::SameUidOptIn,
        &mut git,
        &facts.claim.id,
        now,
    )
    .unwrap();
    let stored = thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap();
    let models = stored
        .jobs
        .iter()
        .map(|job| job.agent_model.clone())
        .collect();
    let view = thala_store::facts::load_derived_view(connection, &facts.claim.id)
        .unwrap()
        .expect("production claim processing must persist a view");
    let trace = view
        .rendered
        .selection_traces
        .values()
        .next()
        .unwrap_or_else(|| panic!("missing selection: {view:?}; jobs: {:?}", stored.jobs))
        .clone();
    // F-THR1: the cooling overlay is derivation-local. The stored authorization
    // keeps every allowed model and no synthesized subscription row persists.
    assert_eq!(
        stored.authorization.allowed_agent_models, models_in,
        "cooling must not rewrite the stored authorization"
    );
    for (table, column) in [
        ("subscription_reservations", "subscription"),
        ("snapshots", "body_json"),
        ("budget_ledger", "reservation_id"),
    ] {
        let leaked: i64 = connection
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE {column} LIKE '%provider-throttle:%'"),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(leaked, 0, "provider-throttle:* leaked into {table}");
    }
    if wait_not_blocked {
        assert!(
            view.questions.is_empty()
                && view
                    .rendered
                    .actions
                    .iter()
                    .all(|action| !action.contains("目前受阻")),
            "a cooling provider must wait, not Block or Ask: {:?}",
            view.rendered.actions
        );
    }
    for job in &stored.jobs {
        assert_eq!(job.state, JobState::Ready);
        assert_eq!(
            thala_store::facts::load_job_selection_trace(connection, &job.r#ref)
                .unwrap()
                .as_ref(),
            Some(&trace),
            "the dispatch trace must record the actual selection"
        );
    }
    (models, trace)
}

fn throttle_dispatch_profiles(
    connection: &Connection,
    config: &mut DaemonConfig,
) -> Vec<AgentModel> {
    use thala_domain::agent::{ApiEndpointKind, SkillSupport};
    let mut anthropic = config.api_profiles[0].clone();
    anthropic.profile = "anthropic".into();
    anthropic.endpoint = ApiEndpointKind::Anthropic;
    anthropic.models = vec!["claude-haiku-5-5".into()];
    config.api_profiles.push(anthropic);
    config.worktree_capacity = 32;
    let models: Vec<_> = config
        .api_profiles
        .iter()
        .map(|profile| AgentModel {
            harness: "pi".into(),
            model: profile.models[0].clone(),
        })
        .collect();
    thala_store::write::persist_discovery_batch(
        connection,
        &SnapshotBody::AgentCapability {
            available: models.clone(),
            discovered: vec![DiscoveryRecord {
                harness: HarnessKind::Pi,
                unavailable_reason: None,
                cli_present: true,
                version: Some("offline-fixture".into()),
                available_models: models.iter().map(|model| model.model.clone()).collect(),
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::Unknown,
                signals: BTreeSet::new(),
                observed_unix: 2_000,
                login_failure_valid_until_unix: None,
            }],
        },
        None,
        2_000,
    )
    .unwrap();
    fallback::ensure_configured_api_budgets(connection, config).unwrap();
    models
}

#[test]
fn m5_thr1_harvest_retry_after_filters_dispatch_until_deadline() {
    let root = tempfile::tempdir().unwrap();
    let (connection, mut config, budget, facts) = crate::harvest::harvest_fixture(root.path());
    // Configure the second profile before its budget is created.
    config
        .api_budget_limits
        .insert("anthropic".into(), Units(200));
    let models = throttle_dispatch_profiles(&connection, &mut config);
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    crate::harvest::run_and_harvest_job(
        root.path(),
        &connection,
        &config,
        &budget,
        &facts.claim.id,
        stage,
        plan.skill_list_digest,
        &models[0],
        "dispatch-retry-429",
        BTreeSet::from([thala_domain::agent::FailureMarker::RateLimited]),
        Some(120),
        2_000,
    )
    .unwrap();

    for now in [2_000, 2_119] {
        let (dispatched, trace) = throttle_dispatch_claim(
            &connection,
            &config,
            &format!("retry-blocked-{now}"),
            &models[..1],
            now,
            // pi models stay narrowed out of the candidate set (see
            // derive_core_step_for_tick), so a lone throttled pi model may
            // still derive Blocked; only the dispatch outcome is asserted.
            false,
        );
        assert!(
            dispatched.is_empty(),
            "Retry-After must block the only provider at {now}"
        );
        assert!(trace.selected.is_none());
        assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    }
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "retry-fallback", &models, 2_119, true);
    assert_eq!(dispatched, vec![models[1].clone()]);
    assert_eq!(trace.selected, Some(models[1].clone()));
    assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "retry-recovered", &models, 2_120, true);
    assert_eq!(dispatched, vec![models[0].clone()]);
    assert!(trace.excluded.is_empty(), "the deadline is exclusive");
}

// 此處另有 ClaimFactsBuilder 的 Codex／Claude 角色與 Anthropic pi builder；
// 明示它們的 tier／角色，不能把 throttle 專用的兩模型凍結當作完整授權名單。
fn throttle_dispatch_freeze() -> thala_domain::measurement::MeasurementFreezeRecord {
    let mut freeze = crate::harvest::throttle_freeze();
    let mut input = freeze.measurement_input.take().unwrap();
    for entry in thala_testkit::m5_input::claim_builder().tier_set.entries {
        if !input.required_routes.contains(&entry.agent_model) {
            input.planners.push(entry.agent_model.clone());
            input.required_routes.push(entry.agent_model.clone());
            input.tier_set.entries.push(entry);
        }
    }
    let anthropic = thala_testkit::m5_input::model("pi", "claude-haiku-5-5");
    input.builders.push(anthropic.clone());
    input.required_routes.push(anthropic.clone());
    input.tier_set.entries.push(thala_domain::capability::ModelCapabilityRecord {
        agent_model: anthropic,
        tier: thala_domain::capability::CapabilityTierKind::Tier1,
        evidence_source: thala_domain::capability::CapabilityEvidenceKind::OwnerAssignment,
        evidence_revision: "throttle-dispatch-fixture".into(),
    });
    input.tier_set.revision = "throttle-dispatch-fixture".into();
    thala_testkit::m5_input::attach(&mut freeze, input);
    freeze
}

#[test]
fn m5_thr3_harvest_cooling_filters_dispatch_until_deadline() {
    let root = tempfile::tempdir().unwrap();
    let (connection, mut config, budget, facts) = crate::harvest::harvest_fixture(root.path());
    config
        .api_budget_limits
        .insert("anthropic".into(), Units(200));
    let models = throttle_dispatch_profiles(&connection, &mut config);
    let freeze = throttle_dispatch_freeze();
    thala_testkit::m5_input::bind_seeded_claims(&connection, &freeze);
    thala_store::write::install_measurement_freeze(&connection, &freeze, 1_000).unwrap();
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    for n in 1..=6 {
        crate::harvest::run_and_harvest_job(
            root.path(),
            &connection,
            &config,
            &budget,
            &facts.claim.id,
            stage,
            plan.skill_list_digest,
            &models[0],
            &format!("dispatch-cooling-{n}"),
            BTreeSet::from([thala_domain::agent::FailureMarker::RateLimited]),
            None,
            2_000 + n,
        )
        .unwrap();
    }
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "cooling-fallback", &models, 2_305, true);
    assert_eq!(dispatched, vec![models[1].clone()]);
    assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    let (dispatched, _) =
        throttle_dispatch_claim(&connection, &config, "cooling-blocked", &models[..1], 2_305, false);
    assert!(dispatched.is_empty());
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "cooling-recovered", &models, 2_306, true);
    assert_eq!(dispatched, vec![models[0].clone()]);
    assert!(trace.excluded.is_empty());
}

#[test]
fn m5_thr1_harvest_retry_after_filters_other_harness_for_same_provider() {
    let root = tempfile::tempdir().unwrap();
    let (connection, mut config, budget, facts) = crate::harvest::harvest_fixture(root.path());
    config.api_profiles[0].endpoint = thala_domain::agent::ApiEndpointKind::Anthropic;
    config.api_profiles[0].models = vec!["claude-haiku-5-5".into()];
    config.worktree_capacity = 32;
    let pi = AgentModel {
        harness: "pi".into(),
        model: "claude-haiku-5-5".into(),
    };
    let claude = AgentModel {
        harness: "claude".into(),
        model: "claude-haiku-5-5".into(),
    };
    let copilot = AgentModel {
        harness: "copilot".into(),
        model: "mai-code-1.1-flash".into(),
    };
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    crate::harvest::run_and_harvest_job(
        root.path(),
        &connection,
        &config,
        &budget,
        &facts.claim.id,
        stage,
        plan.skill_list_digest,
        &pi,
        "cross-harness-429",
        BTreeSet::from([thala_domain::agent::FailureMarker::RateLimited]),
        Some(120),
        2_000,
    )
    .unwrap();
    // F-THR1: the only available provider is cooling; the claim must wait
    // (neither Blocked nor Ask) and still dispatch nothing.
    let (dispatched, trace) = throttle_dispatch_claim(
        &connection,
        &config,
        "cross-harness-lone",
        std::slice::from_ref(&claude),
        2_119,
        true,
    );
    assert!(dispatched.is_empty());
    assert!(trace.selected.is_none());
    let models = [claude.clone(), copilot.clone()];
    let (dispatched, trace) = throttle_dispatch_claim(
        &connection,
        &config,
        "cross-harness-fallback",
        &models,
        2_119,
        true,
    );
    assert_eq!(dispatched, vec![copilot]);
    assert!(trace.excluded.iter().any(|(model, _)| model == &claude));
    let (dispatched, trace) = throttle_dispatch_claim(
        &connection,
        &config,
        "cross-harness-recovered",
        &models,
        2_120,
        true,
    );
    assert_eq!(dispatched, vec![claude]);
    assert!(trace.excluded.is_empty());
}

// F-THR4: the last terminal leaves 7199 elapsed cooling seconds. The next
// production Core tick must suspend using only persisted history and its clock.
// Calling suspension only from harvest leaves this test with zero spans.
#[test]
fn m5_thr4_core_tick_crosses_suspend_threshold_without_new_terminal_once() {
    use thala_domain::trial::{
        EnvelopeLimitKind, HarnessEnvelopeRecord, ProviderKind, ProviderThrottleRecord,
        SuspensionCauseKind,
    };

    let root = tempfile::tempdir().unwrap();
    let (connection, config, budget, facts) = crate::harvest::harvest_fixture(root.path());
    let mut freeze = throttle_dispatch_freeze();
    freeze.envelope.per_harness.push(HarnessEnvelopeRecord {
        harness: HarnessKind::Claude,
        model: Some("claude-haiku-5-5".into()),
        profile: None,
        limit: EnvelopeLimitKind::KiloTokens(10_000),
        share_basis_points: None,
    });
    freeze.freeze_digest = thala_domain::measurement::freeze_digest(&freeze);
    // Historical terminal time lets the real tick advance by at least two
    // seconds without a sleep or changing the process/system clock.
    let last_429 = unix_now() - 2;
    let first_cooling = last_429 - 7_199;
    thala_testkit::m5_input::bind_seeded_claims(&connection, &freeze);
    thala_store::write::install_measurement_freeze(&connection, &freeze, first_cooling - 1)
        .unwrap();
    // 24 adjacent 300s spans followed by an overlapping 25th span:
    // [first_cooling, last_429 + 300), with 7199s elapsed at last_429.
    for n in 0..149 {
        let observed_unix = if n < 144 {
            first_cooling + (n / 6) * 300
        } else {
            last_429
        };
        thala_store::write::record_provider_throttle(
            &connection,
            &ProviderThrottleRecord {
                id: String::new(),
                provider: ProviderKind::GoogleVertex,
                observed_unix,
                retry_after_secs: None,
                job: None,
            },
        )
        .unwrap();
    }
    for _ in 0..6 {
        thala_store::write::record_provider_throttle(
            &connection,
            &ProviderThrottleRecord {
                id: String::new(),
                provider: ProviderKind::Anthropic,
                observed_unix: last_429,
                retry_after_secs: None,
                job: None,
            },
        )
        .unwrap();
    }
    let plan = facts.plan.as_ref().unwrap();
    let stage = plan
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    crate::harvest::run_and_harvest_job(
        root.path(),
        &connection,
        &config,
        &budget,
        &facts.claim.id,
        stage,
        plan.skill_list_digest,
        &AgentModel {
            harness: "pi".into(),
            model: "gemini-4-argon".into(),
        },
        "last-throttle-terminal",
        BTreeSet::from([thala_domain::agent::FailureMarker::RateLimited]),
        None,
        last_429,
    )
    .unwrap();
    assert!(
        thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
            .unwrap()
            .is_empty(),
        "7199 elapsed seconds must not suspend during the last harvest"
    );
    assert!(
        thala_store::facts::load_uncollected_launched_jobs(&connection)
            .unwrap()
            .is_empty()
    );
    let events = thala_store::facts::load_provider_throttle_events(&connection).unwrap();
    assert_eq!(events.len(), 156);
    // Block claim derivation too: trial cooling must be checked every tick,
    // independently of whether any claim can derive a next step.
    crate::gates::set_gate(&connection, "ReleaseSwitch", true).unwrap();
    drop(connection);
    let connection = thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
    let mut git = GitCli::open(&config.repo_dir).unwrap();
    let mut watch = TargetTipWatch::default();
    let mut first_span = None;
    for _ in 0..3 {
        run_tick(
            &connection,
            &config,
            "throttle-clock-runtime",
            JobIsolation::SameUidOptIn,
            &mut git,
            &mut watch,
        )
        .unwrap();
        let spans =
            thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest).unwrap();
        assert_eq!(
            spans.len(),
            1,
            "a clock-only tick must suspend exactly once"
        );
        assert_eq!(spans[0].1, SuspensionCauseKind::ProviderThrottle);
        assert!(spans[0].2 >= last_429 + 2);
        assert!(spans[0].2 < last_429 + 300);
        assert_eq!(spans[0].3, None);
        assert_eq!(
            first_span.get_or_insert_with(|| spans[0].clone()),
            &spans[0]
        );
        assert_eq!(
            thala_store::facts::load_provider_throttle_events(&connection).unwrap(),
            events
        );
    }
}

// F-THR1 / review #2: a bad earlier job must not starve terminal collection,
// settlement or the cleanup phase. Only failed throttle persistence fences dispatch.
#[test]
fn m5_thr1_core_tick_isolates_job_errors_and_still_settles_and_cleans_up() {
    use std::fs;
    use thala_domain::agent::FailureMarker;
    use thala_domain::ids::{JobId, WorktreeId};
    use thala_domain::job::{JobRef, RuntimeRecord, TerminalRecord};
    use thala_domain::worktree::{WorktreeEvent, WorktreeIntent};

    for case in [
        "malformed_launch",
        "identity_mismatch",
        "unreadable_launch",
        "throttle_write",
    ] {
        let root = tempfile::tempdir().unwrap();
        let (connection, config, budget, facts) = crate::harvest::harvest_fixture(root.path());
        let plan = facts.plan.as_ref().unwrap();
        let stage = plan
            .stages
            .iter()
            .find(|stage| stage.persona == Persona::Reviewer)
            .unwrap();
        // Keep both real dispatched jobs pending until the production batch runs.
        connection
            .execute_batch(
                "CREATE TEMP TRIGGER defer_harvest BEFORE INSERT ON job_results
             BEGIN SELECT RAISE(ABORT, 'defer fixture harvest'); END;",
            )
            .unwrap();
        let job_ids = if case == "throttle_write" {
            vec!["broken-first", "healthy-second", "throttle-third"]
        } else {
            vec!["broken-first", "healthy-second"]
        };
        for id in &job_ids {
            let mut stage = stage.clone();
            stage.id = StageId::from(*id);
            let error = crate::harvest::run_and_harvest_job(
                root.path(),
                &connection,
                &config,
                &budget,
                &facts.claim.id,
                &stage,
                plan.skill_list_digest,
                &AgentModel {
                    harness: "pi".into(),
                    model: "gemini-4-argon".into(),
                },
                id,
                BTreeSet::new(),
                None,
                2_000,
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("defer fixture harvest"),
                "{error}"
            );
        }
        connection
            .execute_batch("DROP TRIGGER defer_harvest")
            .unwrap();
        let pending = thala_store::facts::load_uncollected_launched_jobs(&connection).unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|job| job.r#ref.job.as_ref())
                .collect::<Vec<_>>(),
            job_ids
        );

        let broken = root.path().join("job-broken-first@1");
        match case {
            "malformed_launch" => fs::write(broken.join("launch.json"), b"{").unwrap(),
            "identity_mismatch" => {
                let mut runtime: RuntimeRecord =
                    crate::envelope_io::read_json(broken.join("runtime.json")).unwrap();
                runtime.job.job = JobId::from("different-job");
                crate::envelope_io::write_json_atomic(broken.join("runtime.json"), &runtime)
                    .unwrap();
            }
            "unreadable_launch" => {
                // A directory is unreadable as JSON even when this fixture runs as root.
                fs::remove_file(broken.join("launch.json")).unwrap();
                fs::create_dir(broken.join("launch.json")).unwrap();
            }
            "throttle_write" => {
                for id in ["broken-first", "throttle-third"] {
                    let path = root.path().join(format!("job-{id}@1/terminal.json"));
                    let mut terminal: TerminalRecord =
                        crate::envelope_io::read_json(&path).unwrap();
                    terminal.failure_markers.insert(FailureMarker::RateLimited);
                    crate::envelope_io::write_json_atomic(path, &terminal).unwrap();
                }
                connection.execute_batch(
                    "CREATE TEMP TRIGGER fail_throttle BEFORE INSERT ON provider_throttle_events
                     WHEN NEW.job_id = 'broken-first'
                     BEGIN SELECT RAISE(ABORT, 'injected throttle write failure'); END;"
                ).unwrap();
            }
            _ => unreachable!(),
        }
        let healthy = root.path().join("job-healthy-second@1");
        let mut terminal: TerminalRecord =
            crate::envelope_io::read_json(healthy.join("terminal.json")).unwrap();
        terminal.exit_code = Some(0);
        terminal.payload = Some(serde_json::json!({"findings": []}));
        crate::envelope_io::write_json_atomic(healthy.join("terminal.json"), &terminal).unwrap();
        fs::write(healthy.join("stdout.log"),
            b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"model\":\"gemini-4-argon\",\"usage\":{\"input\":1200,\"output\":800,\"cacheRead\":0,\"cacheWrite\":0,\"totalTokens\":2000}}}\n"
        ).unwrap();
        let healthy_ref = JobRef {
            job: JobId::from("healthy-second"),
            attempt: 1,
        };

        // A retired worktree's branch is removed only in cleanup::run after harvest.
        let branch = BranchName::from("thala/claim-thr1/retired/1");
        let mut git = GitCli::open(root.path()).unwrap();
        git.run_with_timeout(["branch", branch.as_ref(), "HEAD"], Duration::from_secs(10))
            .unwrap();
        let intent = WorktreeIntent {
            id: WorktreeId("retired-for-harvest".into()),
            job: healthy_ref.clone(),
            claim: facts.claim.id.clone(),
            path: root
                .path()
                .join("claim-thr1/retired/1")
                .to_string_lossy()
                .into(),
            branch: Some(branch.clone()),
            temp_ref: None,
        };
        thala_store::write::insert_worktree_intent(&connection, &intent).unwrap();
        thala_store::write::append_worktree_event(&connection, &intent.id, &WorktreeEvent::Deleted)
            .unwrap();
        crate::gates::set_gate(&connection, "DiskCritical", true).unwrap();
        let mut watch = TargetTipWatch::default();
        for _ in 0..2 {
            let tick = run_tick(
                &connection,
                &config,
                "harvest-isolation-runtime",
                JobIsolation::SameUidOptIn,
                &mut git,
                &mut watch,
            );
            let result: (String, String) = connection
                .query_row(
                    "SELECT outcome, acceptance FROM job_results WHERE job_id = 'healthy-second'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("a bad earlier job must not prevent the later completed result");
            assert_eq!(result, ("completed".into(), "applied".into()), "{case}");
            tick.expect("job-local errors must not abort the tick or skip cleanup");
            assert_eq!(
                thala_store::facts::load_uncollected_launched_jobs(&connection)
                    .unwrap()
                    .len(),
                1
            );
            assert!(
                git.resolve_ref(&format!("refs/heads/{branch}"))
                    .unwrap()
                    .is_none(),
                "cleanup skipped: {case}"
            );
            let usage = thala_store::facts::load_job_usage(&connection, &healthy_ref)
                .unwrap()
                .unwrap();
            assert_eq!((usage.input_tokens, usage.output_tokens), (1200, 800));
            let settled_usage: i64 = connection
                .query_row(
                    "SELECT settled_units FROM job_usage WHERE job_id = 'healthy-second'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(settled_usage, 2);
            let released: i64 = connection.query_row(
                "SELECT amount FROM budget_ledger WHERE reservation_id = 'api:healthy-second:1' AND kind = 'release'",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(
                released, 8,
                "unused API reservation must be released: {case}"
            );
            let settled: i64 = connection.query_row(
                "SELECT count(*) FROM budget_ledger WHERE job_id = 'healthy-second' AND kind = 'settle'",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(
                settled,
                2,
                "claim and API reservations must settle exactly once: {case}; {:?}",
                thala_store::facts::load_ledger(&connection, &facts.claim.id).unwrap()
            );
            let drain = thala_store::facts::load_dispatch_gates(&connection)
                .unwrap()
                .iter()
                .any(|gate| {
                    gate.reason == thala_domain::release::DispatchGateReason::Drain
                        && gate.closed_seq.is_none()
                });
            assert_eq!(
                drain,
                case == "throttle_write",
                "a later 429 must not clear an earlier failed write's dispatch fence"
            );
        }
        crate::gates::set_gate(&connection, "DiskCritical", false).unwrap();
        assert_eq!(
            crate::gates::dispatch_open(&connection).unwrap(),
            case != "throttle_write"
        );
    }
}

// F-THR1 / review #1 #2: a cooling non-pi model is overlaid on the resource
// section in two stages and never removed from any Authorization.
fn two_stage_derivation(
    case: &str,
    models: &[AgentModel],
    owner_disabled_copilot: bool,
    cool_claude: bool,
) -> (thala_domain::facts::ClaimFacts, Derivation) {
    two_stage_derivation_with(case, models, owner_disabled_copilot, cool_claude, None)
}

fn two_stage_derivation_with(
    case: &str,
    models: &[AgentModel],
    owner_disabled_copilot: bool,
    cool_claude: bool,
    claude_row_retry_after: Option<u64>,
) -> (thala_domain::facts::ClaimFacts, Derivation) {
    let root = tempfile::tempdir().unwrap();
    let (connection, config, _, _) = crate::harvest::harvest_fixture(root.path());
    two_stage_derivation_in(
        &connection, config, case, models, owner_disabled_copilot, cool_claude, claude_row_retry_after,
    )
}

fn two_stage_derivation_in(
    connection: &Connection,
    mut config: DaemonConfig,
    case: &str,
    models: &[AgentModel],
    owner_disabled_copilot: bool,
    cool_claude: bool,
    claude_row_retry_after: Option<u64>,
) -> (thala_domain::facts::ClaimFacts, Derivation) {
    use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
    use thala_testkit::builders::ClaimFactsBuilder;
    config.worktree_capacity = 32;
    config.api_profiles[0].endpoint = thala_domain::agent::ApiEndpointKind::Anthropic;
    config.api_profiles[0].models = vec!["claude-haiku-5-5".into()];
    if cool_claude {
        thala_store::write::record_provider_throttle(
            connection,
            &thala_domain::trial::ProviderThrottleRecord {
                id: String::new(),
                provider: thala_domain::trial::ProviderKind::Anthropic,
                observed_unix: 2_000,
                retry_after_secs: Some(120),
                job: None,
            },
        )
        .unwrap();
    }
    let mut facts = ClaimFactsBuilder::new(case).build();
    facts.authorization.allowed_agent_models = models.to_vec();
    facts.authorization.api_fallback = thala_domain::authorization::ApiFallback::Forbidden;
    facts.authorization.max_concurrent_jobs_global = 32;
    facts.authorization.max_concurrent_jobs_per_subscription = 32;
    facts.authorization.same_uid_opt_in = true;
    facts.latest_authorization = Some(facts.authorization.clone());
    facts.budgets.push(
        Budget::new(
            BudgetId::from(format!("{case}-budget")),
            BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(100),
        )
        .unwrap(),
    );
    let discovered = if owner_disabled_copilot {
        vec![DiscoveryRecord {
            harness: HarnessKind::Copilot,
            unavailable_reason: Some(thala_domain::agent::UnavailableReasonKind::OwnerDisabled),
            cli_present: true,
            version: None,
            available_models: Vec::new(),
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: thala_domain::agent::SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 2_000,
            login_failure_valid_until_unix: None,
        }]
    } else {
        Vec::new()
    };
    facts.snapshots.insert(
        SnapshotKind::AgentCapability,
        Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(facts.observed_seq.0),
            SnapshotBody::AgentCapability {
                available: models
                    .iter()
                    .filter(|model| !(owner_disabled_copilot && model.harness == "copilot"))
                    .cloned()
                    .collect(),
                discovered,
            },
        )
        .unwrap(),
    );
    if let Some(retry_after) = claude_row_retry_after {
        // A harvested subscription row that already carries a Retry-After.
        facts.resources.subscriptions.push(
            thala_domain::resource::SubscriptionAvailability {
                subscription: "claude-harvested".into(),
                agent_model: models[0].clone(),
                weekly_remaining_pct: None,
                five_hour_exhausted: false,
                rate_limited_retry_after_secs: Some(retry_after),
                credential_ok: true,
                cli_present: true,
                weekly_reset_unix: None,
                five_hour_reset_unix: None,
                observed_unix: None,
                valid_until_unix: None,
                weekly_observed_unix: None,
                five_hour_observed_unix: None,
            },
        );
    }
    let before = facts.clone();
    let mut git = GitCli::open(&config.repo_dir).unwrap();
    let derivation = derive_core_step_for_tick(connection, &facts, &mut git, &config, 2_050)
        .unwrap();
    // The derivation works on a copy: the caller's facts are untouched.
    assert_eq!(
        facts.authorization.allowed_agent_models, before.authorization.allowed_agent_models
    );
    assert_eq!(
        facts.latest_authorization.as_ref().unwrap().allowed_agent_models,
        before.latest_authorization.as_ref().unwrap().allowed_agent_models
    );
    (facts, derivation)
}

fn tt_model(harness: &str, model: &str) -> AgentModel {
    AgentModel {
        harness: harness.into(),
        model: model.into(),
    }
}

fn waits_for_retry_after(step: &NextStep) -> bool {
    step.actions().iter().any(|action| {
        matches!(
            action,
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::RateLimitRetryAfter { .. })
        )
    })
}

fn no_block_or_ask(step: &NextStep) -> bool {
    step.actions().iter().all(|action| {
        !matches!(action, NextAction::Blocked { .. } | NextAction::AskMainAgent(_))
    })
}

#[test]
fn m5_thr1_cooling_claude_with_owner_disabled_copilot_waits_not_blocked() {
    let models = [
        tt_model("claude", "claude-haiku-5-5"),
        tt_model("copilot", "mai-code-1.1-flash"),
    ];
    let (_, derivation) = two_stage_derivation("tt-a", &models, true, true);
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(no_block_or_ask(&step), "{:?}", step.actions());
    assert!(waits_for_retry_after(&step), "{:?}", step.actions());
    assert!(step.actions().iter().all(|a| !matches!(a, NextAction::ReadyJob(_))));
}

#[test]
fn m5_thr1_cooling_claude_falls_back_to_codex_without_rewriting_authorization() {
    let models = [
        tt_model("claude", "claude-haiku-5-5"),
        tt_model("codex", "gpt-6-luna"),
    ];
    let (_, derivation) = two_stage_derivation("tt-b", &models, false, true);
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(no_block_or_ask(&step), "{:?}", step.actions());
    let ready: Vec<_> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ready, vec![models[1].clone()], "{:?}", step.actions());
    assert!(step
        .selection_traces
        .values()
        .all(|trace| trace.excluded.iter().any(|(model, _)| model == &models[0])));
}

#[test]
fn m5_thr1_lone_cooling_claude_waits() {
    let models = [tt_model("claude", "claude-haiku-5-5")];
    let (_, derivation) = two_stage_derivation("tt-c", &models, false, true);
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(no_block_or_ask(&step), "{:?}", step.actions());
    assert!(waits_for_retry_after(&step), "{:?}", step.actions());
}

#[test]
fn m5_thr1_no_cooling_leaves_derivation_unchanged() {
    let models = [tt_model("claude", "claude-haiku-5-5")];
    let (_, derivation) = two_stage_derivation("tt-n", &models, false, false);
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(!waits_for_retry_after(&step), "{:?}", step.actions());
}

#[test]
fn m5_thr1_cooling_claude_row_with_retry_after_still_falls_back_to_codex() {
    let models = [
        tt_model("claude", "claude-haiku-5-5"),
        tt_model("codex", "gpt-6-luna"),
    ];
    let (_, derivation) = two_stage_derivation_with("tt-d", &models, false, true, Some(70));
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(no_block_or_ask(&step), "{:?}", step.actions());
    assert!(!waits_for_retry_after(&step), "{:?}", step.actions());
    let ready: Vec<_> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::ReadyJob(job) => Some(job.agent_model.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ready, vec![models[1].clone()], "{:?}", step.actions());
    assert!(step
        .selection_traces
        .values()
        .all(|trace| trace.excluded.iter().any(|(model, _)| model == &models[0])));
}

#[test]
fn m5_thr1_cooling_claude_row_retry_after_waits_with_max_when_no_alternative() {
    let models = [
        tt_model("claude", "claude-haiku-5-5"),
        tt_model("copilot", "mai-code-1.1-flash"),
    ];
    let (_, derivation) = two_stage_derivation_with("tt-e", &models, true, true, Some(70));
    let Derivation::Continue(step) = derivation else {
        panic!("expected Continue");
    };
    assert!(no_block_or_ask(&step), "{:?}", step.actions());
    let waits: Vec<Option<u64>> = step
        .actions()
        .iter()
        .filter_map(|action| match action {
            NextAction::Waiting(thala_domain::next_step::WaitingCondition::RateLimitRetryAfter {
                retry_after_secs,
                ..
            }) => Some(*retry_after_secs),
            _ => None,
        })
        .collect();
    // Cooling ends at least 70 s after `now` here; the wait is max(70, remaining).
    assert!(
        waits.iter().any(|secs| secs.is_some_and(|s| s >= 70)),
        "{:?}",
        step.actions()
    );
}

#[test]
fn m5_thr1_unrelated_cooldown_preserves_actions_and_selection_traces() {
    let models = [tt_model("codex", "gpt-6-luna")];
    // 共用同一個提交，確保兩次推導只有冷卻狀態不同，跨秒也能比對完整的 current_tip。
    let root = tempfile::tempdir().unwrap();
    let (connection, config, _, _) = crate::harvest::harvest_fixture(root.path());
    let derive = |cool| {
        two_stage_derivation_in(
            &connection, config.clone(), "tt-unrelated", &models, false, cool, None,
        )
    };
    let (_, baseline) = derive(false);
    let (_, other) = derive(true);
    assert_eq!(other, baseline);
}

#[test]
fn m5_thr1_pi_and_subscription_cooling_share_provider_and_wait() {
    let models = [
        tt_model("claude", "claude-haiku-5-5"),
        tt_model("pi", "claude-haiku-5-5"),
    ];
    let (_, derivation) = two_stage_derivation_with("tt-mixed", &models, false, true, Some(95));
    let Derivation::Continue(step) = derivation else {
        panic!("冷卻中應等待");
    };
    assert!(waits_for_retry_after(&step), "{:?}", step.actions());
    assert!(no_block_or_ask(&step));
    assert!(!step.selection_traces.is_empty());
    for trace in step.selection_traces.values() {
        for model in &models {
            assert!(trace.excluded.iter().any(|(excluded, reason)| {
                excluded == model && reason == "provider 限流退避或冷卻至 2120"
            }), "{:?}", trace.excluded);
        }
    }
}
