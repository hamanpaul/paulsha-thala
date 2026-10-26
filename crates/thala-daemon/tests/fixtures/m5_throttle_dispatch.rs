// F-THR1 / F-THR3: harvest persisted terminal output, then run the production
// claim processing path through selection, admission, dispatch and stored trace.
// Removing the provider deadline filter must dispatch the throttled first model.

fn throttle_dispatch_claim(
    connection: &Connection,
    config: &DaemonConfig,
    id: &str,
    models: &[AgentModel],
    now: u64,
) -> (Vec<AgentModel>, thala_domain::resource::FallbackTrace) {
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let mut facts = ClaimFactsBuilder::new(id).build();
    facts.authorization.allowed_agent_models = models.to_vec();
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
        );
        assert!(
            dispatched.is_empty(),
            "Retry-After must block the only provider at {now}"
        );
        assert!(trace.selected.is_none());
        assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    }
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "retry-fallback", &models, 2_119);
    assert_eq!(dispatched, vec![models[1].clone()]);
    assert_eq!(trace.selected, Some(models[1].clone()));
    assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "retry-recovered", &models, 2_120);
    assert_eq!(dispatched, vec![models[0].clone()]);
    assert!(trace.excluded.is_empty(), "the deadline is exclusive");
}

#[test]
fn m5_thr3_harvest_cooling_filters_dispatch_until_deadline() {
    let root = tempfile::tempdir().unwrap();
    let (connection, mut config, budget, facts) = crate::harvest::harvest_fixture(root.path());
    config
        .api_budget_limits
        .insert("anthropic".into(), Units(200));
    let models = throttle_dispatch_profiles(&connection, &mut config);
    let freeze = crate::harvest::throttle_freeze();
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
        throttle_dispatch_claim(&connection, &config, "cooling-fallback", &models, 2_305);
    assert_eq!(dispatched, vec![models[1].clone()]);
    assert!(trace.excluded.iter().any(|(model, _)| model == &models[0]));
    let (dispatched, _) =
        throttle_dispatch_claim(&connection, &config, "cooling-blocked", &models[..1], 2_305);
    assert!(dispatched.is_empty());
    let (dispatched, trace) =
        throttle_dispatch_claim(&connection, &config, "cooling-recovered", &models, 2_306);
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
    let models = [claude.clone(), copilot.clone()];
    let (dispatched, trace) = throttle_dispatch_claim(
        &connection,
        &config,
        "cross-harness-fallback",
        &models,
        2_119,
    );
    assert_eq!(dispatched, vec![copilot]);
    assert!(trace.excluded.iter().any(|(model, _)| model == &claude));
    let (dispatched, trace) = throttle_dispatch_claim(
        &connection,
        &config,
        "cross-harness-recovered",
        &models,
        2_120,
    );
    assert_eq!(dispatched, vec![claude]);
    assert!(trace.excluded.is_empty());
}
