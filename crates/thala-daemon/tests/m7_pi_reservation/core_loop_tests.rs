use super::{dispatch_ready, load_claim_facts_for_tick, tests::core_api_fixture};
use thala_domain::authorization::ApiFallback;
use thala_domain::budget::Units;
use thala_domain::facts::ClaimFacts;
use thala_domain::job::{capacity_neutral_facts, reconcile_pending_ready, JobState};
use thala_domain::next_step::{derive_next_step, Derivation, NextAction};
use thala_domain::ports::DeterministicFallback;
use thala_testkit::builders::facts_git_for_test;

fn actions(facts: &ClaimFacts) -> Vec<NextAction> {
    let Derivation::Continue(step) =
        derive_next_step(facts, &facts_git_for_test(facts), &DeterministicFallback)
    else {
        panic!("claim 應仍在進行");
    };
    step.actions().to_vec()
}

#[test]
fn m7_pi_keeps_its_last_api_reservation_across_ticks_without_a_policy() {
    let (db, persisted, config, pi) = core_api_fixture("pi-one-job", 50, 50);
    let load = |now| {
        let mut facts =
            load_claim_facts_for_tick(&db, &persisted.claim.id, "pi-runtime", now, &config)
                .unwrap();
        assert!(facts.scheduling.is_none());
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.authorization.allowed_agent_models = vec![pi.agent_model.clone()];
        facts
    };
    let initial = load(10);
    let first = actions(&initial);
    let [NextAction::ReadyJob(ready)] = first.as_slice() else {
        panic!("應能派出第一個 pi job，得到 {first:?}");
    };
    dispatch_ready(&db, &config, &initial, ready, 10).unwrap();
    for now in 11..=13 {
        let facts = load(now);
        assert_eq!(facts.resources.api_budget_remaining, Units(0));
        let [job] = facts.jobs.as_slice() else {
            panic!("只能有一個 attempt")
        };
        assert_eq!(job.r#ref.attempt, 1);
        assert!(job.current && job.state == JobState::Ready);
        let current = actions(&facts);
        let neutral = actions(&capacity_neutral_facts(&facts));
        let outcome = reconcile_pending_ready(&facts, &current, &neutral);
        assert_eq!(
            outcome.keep_pending,
            std::slice::from_ref(&job.r#ref),
            "{current:?} {outcome:?}"
        );
        assert!(outcome.supersede.is_empty() && outcome.dispatch.is_empty());
        assert!(matches!(outcome.effective_actions.as_slice(),
            [NextAction::ReadyJob(kept)] if kept.attempt == 1 && kept.agent_model == pi.agent_model
        ));
    }

    // 預留只屬於原 stage、模型和 attempt，不授權另一個 job，也不取代 API 授權。
    let cannot_dispatch = |facts: &ClaimFacts| {
        assert!(!actions(facts)
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(_))));
    };
    let mut other = load(14);
    other.jobs[0].stage = "other".into();
    cannot_dispatch(&other);
    let mut other = load(14);
    other.authorization.allowed_agent_models[0].model = "other".into();
    cannot_dispatch(&other);
    let mut other = load(14);
    other.jobs[0].r#ref.attempt += 1;
    cannot_dispatch(&other);
    let mut forbidden = load(14);
    forbidden.authorization.api_fallback = ApiFallback::Forbidden;
    cannot_dispatch(&forbidden);

    let mut changed = config;
    changed.api_profiles[0].reserve_units_per_job = Units(51);
    let facts =
        load_claim_facts_for_tick(&db, &persisted.claim.id, "pi-runtime", 15, &changed).unwrap();
    assert!(facts.api_reserved_jobs.is_empty());

    // 新版本的總上限比既有預留少，扣回自己後仍不足，不能把負餘額先當成零。
    changed.api_profiles[0].reserve_units_per_job = Units(50);
    changed.api_profiles[0].budget_version = 2;
    changed.api_budget_limits.insert("p".into(), Units(49));
    let facts =
        load_claim_facts_for_tick(&db, &persisted.claim.id, "pi-runtime", 16, &changed).unwrap();
    assert!(facts.api_reserved_jobs.is_empty(), "新版預算不足");
}

#[test]
fn m7_pi_another_profiles_balance_cannot_keep_an_underfunded_job() {
    let (db, persisted, mut config, pi) = core_api_fixture("pi-two-profiles", 50, 50);
    config.api_profiles[0].endpoint = thala_domain::agent::ApiEndpointKind::Anthropic;
    let mut other = config.api_profiles[0].clone();
    other.profile = "q".into();
    other.models = vec!["other".into()];
    config.api_profiles.push(other);
    config.api_budget_limits.insert("q".into(), Units(100));
    let load = |config: &crate::config::DaemonConfig, now| {
        let mut facts =
            load_claim_facts_for_tick(&db, &persisted.claim.id, "pi-runtime", now, config).unwrap();
        facts.authorization.api_fallback = ApiFallback::AllowedAfterSubscriptions;
        facts.authorization.allowed_agent_models = vec![pi.agent_model.clone()];
        facts
    };
    let initial = load(&config, 10);
    let first = actions(&initial);
    let [NextAction::ReadyJob(ready)] = first.as_slice() else {
        panic!("應能派出第一個 pi job，得到 {first:?}");
    };
    dispatch_ready(&db, &config, &initial, ready, 10).unwrap();
    let enough = load(&config, 11);
    assert_eq!(enough.resources.api_budget_remaining, Units(100));
    assert!(enough.api_reserved_jobs.contains(&enough.jobs[0].r#ref));
    assert!(matches!(
        actions(&enough).as_slice(),
        [NextAction::ReadyJob(_)]
    ));

    // q 的餘額不讓 p 的新 job 過關；p 只有原 stage 能用自己的預留。
    let mut another_stage = enough.clone();
    another_stage.jobs[0].stage = "other-stage".into();
    assert!(!actions(&another_stage)
        .iter()
        .any(|a| matches!(a, NextAction::ReadyJob(_))));
    assert!(another_stage
        .api_budget_models
        .as_ref()
        .unwrap()
        .contains("other"));

    // p 即使拿回自己的 50 也只剩 49。q 的 100 不可用於 p。
    config.api_profiles[0].budget_version = 2;
    config.api_budget_limits.insert("p".into(), Units(49));
    let insufficient = load(&config, 12);
    assert_eq!(insufficient.resources.api_budget_remaining, Units(100));
    assert!(
        !actions(&insufficient)
            .iter()
            .any(|a| matches!(a, NextAction::ReadyJob(_))),
        "不可拿 q 的餘額保留 p 的 job"
    );
    assert!(insufficient.api_reserved_jobs.is_empty());
}
