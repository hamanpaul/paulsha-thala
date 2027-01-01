//! R44: persistent Core regression; every repository and state path is temporary.
use super::*;
use thala_domain::authorization::IndependenceRequirement;
use thala_domain::ids::{BranchName, PlanId};
use thala_domain::job::{InputManifest, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_domain::persona::Persona;
use thala_domain::plan::Plan;
use thala_git::fixture::RepoFixture;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn fixture(
    high_risk: bool,
) -> (
    RepoFixture,
    StoreConnectionReceipt,
    ClaimFacts,
    Plan,
    DaemonConfig,
) {
    fixture_with(high_risk, |_| {})
}

pub(super) fn fixture_with(
    high_risk: bool,
    change: impl FnOnce(&mut ClaimFacts),
) -> (
    RepoFixture,
    StoreConnectionReceipt,
    ClaimFacts,
    Plan,
    DaemonConfig,
) {
    let repo = RepoFixture::init(false);
    let target = repo.commit_file("README.md", b"R44\n", "R44 fixture");
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.claim.target_branch = BranchName::from("main");
    facts.merge_queue.current_tip = target.clone();
    facts.authorization.require_plan_review_on_risk = true;
    facts.authorization.independence = IndependenceRequirement::DifferentAgentModel;
    change(&mut facts);
    for source in facts.gate_sources.values_mut() {
        *source = target.clone();
    }
    facts.budgets.push(
        thala_domain::budget::Budget::new(
            "r44-budget".into(),
            thala_domain::budget::BudgetScope::Claim,
            BudgetOwner::Claim(facts.claim.id.clone()),
            Units(1000),
        )
        .unwrap(),
    );
    let mut plan = facts.plan.take().unwrap();
    // This fixture isolates routing; harness/skill discovery has separate gates.
    for stage in &mut plan.stages {
        stage.required_skill_names.clear();
        stage.required_skill_digests.clear();
    }
    plan.id = PlanId::from("r44-plan");
    plan.revision = 1;
    plan.planning_risk.modifies_gate_infrastructure = high_risk;
    facts.decisions.retain(|d| {
        !matches!(
            d.kind,
            thala_domain::decision::DecisionKind::PlanAdopted { .. }
        )
    });
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|m| m.harness == "codex")
        .unwrap()
        .clone();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "r44-runtime".into(),
        pid: 42,
        process_start_time: 1,
        process_group_id: 42,
        nonce: "r44-planner".into(),
    };
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("r44-planner"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: "planning".into(),
        persona: Persona::Planner,
        agent_model: model.clone(),
        shell: Shell::Bash,
        stage_contract_digest: Digest::of(&"r44-planner"),
        input: InputManifest {
            skill_list_digest: plan.skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: "r44-planner-reservation".into(),
        generation: 0,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope),
        current: true,
    };
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "r44-runtime".into(),
            resolved_agent_model: model,
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        },
        used_skills: vec![],
        result_seq: Seq(facts.observed_seq.0 + 10),
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
    let connection = crate::migrated_store::open(&repo.dir.path().join("r44.db"));
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let config = super::tests::m4_fixture_config(&repo, &facts);
    (repo, connection, facts, plan, config)
}

fn counts(connection: &Connection) -> (i64, i64) {
    connection.query_row("SELECT (SELECT count(*) FROM plans WHERE plan_id = 'r44-plan' AND adopted_decision_id IS NOT NULL), (SELECT count(*) FROM decisions WHERE decision_id LIKE 'core-plan-%')", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
}

#[test]
fn m5_r44_high_risk_dispatches_independent_review_before_build() {
    let (mut repo, connection, facts, _, config) = fixture(true);
    process_claim(
        &connection,
        &config,
        "r44-runtime",
        JobIsolation::UidSeparated,
        &mut repo.cli,
        &facts.claim.id,
        100,
    )
    .unwrap();
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let reviewers: Vec<_> = loaded
        .jobs
        .iter()
        .filter(|j| j.persona == Persona::Reviewer)
        .collect();
    assert_eq!(
        reviewers.len(),
        1,
        "high-risk plan must dispatch a reviewer"
    );
    assert_ne!(reviewers[0].agent_model, facts.jobs[0].agent_model);
    assert!(!loaded.jobs.iter().any(|j| j.persona == Persona::Builder));
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44_missing_review_preserves_unadopted_plan_without_decision() {
    let (repo, connection, facts, plan, _) = fixture(true);
    crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id)
        .expect("waiting for plan review is not an adoption error");
    assert_eq!(counts(&connection), (0, 0));
    let stored: String = connection
        .query_row(
            "SELECT content_json FROM plans WHERE plan_id = ?1 AND revision = 1",
            [plan.id.as_ref()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(serde_json::from_str::<Plan>(&stored).unwrap(), plan);
}

#[test]
fn m5_r44_low_risk_adoption_still_dispatches_builder() {
    let (mut repo, connection, facts, plan, config) = fixture(false);
    process_claim(
        &connection,
        &config,
        "r44-runtime",
        JobIsolation::UidSeparated,
        &mut repo.cli,
        &facts.claim.id,
        100,
    )
    .unwrap();
    assert_eq!(counts(&connection), (1, 1));
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.plan, Some(plan));
    assert!(loaded.jobs.iter().any(|j| j.persona == Persona::Builder));
    assert!(!loaded.jobs.iter().any(|j| j.persona == Persona::Reviewer));
}

fn tick(
    repo: &mut RepoFixture,
    connection: &Connection,
    facts: &ClaimFacts,
    config: &DaemonConfig,
) {
    process_claim(
        connection,
        config,
        "r44-runtime",
        JobIsolation::UidSeparated,
        &mut repo.cli,
        &facts.claim.id,
        100,
    )
    .unwrap();
}

fn reviewer(connection: &Connection, facts: &ClaimFacts) -> Job {
    thala_store::facts::load_jobs(connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .find(|j| j.persona == Persona::Reviewer && j.current && j.state == JobState::Ready)
        .expect("R44 reviewer job")
}

fn review_payload(plan: &Plan, verdict: &str) -> serde_json::Value {
    serde_json::json!({"subject": {"plan": {"plan": plan.id, "revision": plan.revision}}, "verdict": verdict, "reason": "R44 review reason"})
}

fn review_result(
    job: &Job,
    payload: serde_json::Value,
) -> (thala_domain::job::LaunchRecord, JobResult) {
    use thala_domain::job::{LaunchKind, LaunchRecord};
    let launch = LaunchRecord {
        format_version: 1,
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        stage: job.stage.clone(),
        persona: job.persona,
        kind: LaunchKind::Harness,
        agent_model: job.agent_model.clone(),
        shell: job.shell,
        shell_program: "bash".into(),
        stage_contract_digest: job.stage_contract_digest,
        input_manifest_digest: job.input.digest(),
        skill_list_digest: job.input.skill_list_digest,
        materialized_skills: vec![],
        skill_mount: "skills".into(),
        runtime_instance_id: "r44-runtime".into(),
        nonce: format!("r44-review-{}-{}", job.r#ref.job, job.r#ref.attempt),
        isolation: JobIsolation::UidSeparated,
        worktree_path: None,
        job_home: "home".into(),
        argv: vec![],
        env: BTreeMap::new(),
        uid_gid: None,
        timeout_secs: 60,
        launch_commit: None,
        worktrees_before: BTreeSet::new(),
        seed_digests: job.input.seed_inputs.clone(),
        checkout_baseline_digest: None,
        build_input: None,
    };
    let result = JobResult {
        binding: JobResultBinding {
            job: job.r#ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: "r44-runtime".into(),
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed { payload },
        used_skills: vec![],
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    (launch, result)
}

fn collect_review(
    connection: &Connection,
    facts: &ClaimFacts,
    plan: &Plan,
    verdict: &str,
) -> thala_domain::evidence::Evidence {
    collect_review_with(connection, facts, plan, verdict, |_| {})
}

fn collect_review_with(
    connection: &Connection,
    facts: &ClaimFacts,
    plan: &Plan,
    verdict: &str,
    change: impl FnOnce(&mut thala_domain::evidence::Evidence),
) -> thala_domain::evidence::Evidence {
    let job = reviewer(connection, facts);
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "r44-runtime".into(),
        pid: 43,
        process_start_time: 2,
        process_group_id: 43,
        nonce: format!("r44-review-{}-{}", job.r#ref.job, job.r#ref.attempt),
    };
    thala_store::write::launch_job(connection, &job.r#ref, &envelope, 100).unwrap();
    let loaded = thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap();
    let job = loaded.jobs.iter().find(|j| j.r#ref == job.r#ref).unwrap();
    let (launch, result) = review_result(job, review_payload(plan, verdict));
    let mut evidence = crate::harvest::build_evidence(&loaded, job, &launch, &result)
        .expect("Plan review payload must produce evidence");
    change(&mut evidence);
    let (settle, release) = crate::harvest::settlement_entries(connection, job).unwrap();
    thala_store::write::harvest_job_result(
        connection,
        &thala_store::write::HarvestRecord {
            job: job.r#ref.clone(),
            result,
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: Some(evidence.clone()),
            settle,
            release,
            quota: None,
            quality: None,
        },
        101,
    )
    .unwrap();
    evidence
}

#[test]
fn m5_r44_pass_adopts_then_builds_and_restart_replay_is_exactly_once() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    let original_review = reviewer(&connection, &facts);
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(
        reviewer(&connection, &facts).r#ref,
        original_review.r#ref,
        "waiting tick must keep the same durable attempt"
    );
    assert_eq!(counts(&connection), (0, 0));
    drop(connection);
    let connection = thala_store::connection::open_path(&repo.dir.path().join("r44.db")).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(reviewer(&connection, &facts).r#ref, original_review.r#ref);
    let evidence = collect_review(&connection, &facts, &plan, "pass");
    assert_eq!(
        evidence.subject,
        thala_domain::evidence::EvidenceSubject::Plan {
            plan: plan.id.clone(),
            revision: plan.revision
        }
    );
    assert!(evidence.accepted);
    drop(connection);
    let connection = thala_store::connection::open_path(&repo.dir.path().join("r44.db")).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (1, 1));
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.plan, Some(plan));
    assert!(loaded.jobs.iter().any(|j| j.persona == Persona::Builder));
    assert!(loaded.decisions.iter().any(|d| matches!(&d.kind, thala_domain::decision::DecisionKind::PlanAdopted { plan_review: Some(id), .. } if id == &evidence.id)));
    let before: (i64, i64, i64) = connection.query_row("SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM evidence), (SELECT count(*) FROM decisions)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    drop(connection);
    let connection = thala_store::connection::open_path(&repo.dir.path().join("r44.db")).unwrap();
    for _ in 0..3 {
        tick(&mut repo, &connection, &facts, &config);
    }
    let after = connection.query_row("SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM evidence), (SELECT count(*) FROM decisions)", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))).unwrap();
    assert_eq!(
        after, before,
        "restart replay cannot duplicate jobs/evidence/decisions"
    );
}

#[test]
fn m5_r44_review_fail_replans_same_model_and_next_revision() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    collect_review(&connection, &facts, &plan, "fail");
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (0, 0));
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let replan = loaded
        .jobs
        .iter()
        .find(|j| j.persona == Persona::Planner && j.r#ref.attempt == 2)
        .expect("Fail must return to planner");
    assert_eq!(
        replan.agent_model, facts.jobs[0].agent_model,
        "semantic failure cannot change planner model"
    );
    let stage = thala_domain::next_step::stage_for_ready_job(&loaded, &replan.stage).unwrap();
    let mut prompt = String::new();
    crate::launch::r44_test_prompt(&mut prompt, &loaded, &stage);
    assert!(prompt.contains("R44 review reason"));
    let json = prompt
        .split("<!-- plan-json -->\n")
        .nth(1)
        .unwrap()
        .split("\n<!-- /plan-json -->")
        .next()
        .unwrap();
    let revised: Plan = serde_json::from_str(json).unwrap();
    assert_eq!(revised.id, plan.id);
    assert_eq!(revised.revision, 2);
    assert_eq!(
        revised.planning_risk, plan.planning_risk,
        "replan skeleton must preserve rejected risk flags"
    );
}

#[test]
fn m5_r44_wrong_subject_revision_verdict_and_unaccepted_never_adopt() {
    use thala_domain::evidence::{EvidenceSubject, EvidenceVerdict};
    for case in ["subject", "revision", "fail", "unaccepted"] {
        let (mut repo, connection, facts, plan, config) = fixture(true);
        tick(&mut repo, &connection, &facts, &config);
        let evidence = collect_review_with(&connection, &facts, &plan, "pass", |e| match case {
            "subject" => {
                e.subject = EvidenceSubject::Spec(thala_domain::ids::SpecVersionRef {
                    spec_id: facts.spec.id.clone(),
                    version: facts.spec.version,
                })
            }
            "revision" => {
                e.subject = EvidenceSubject::Plan {
                    plan: plan.id.clone(),
                    revision: plan.revision + 1,
                }
            }
            "fail" => e.verdict = EvidenceVerdict::Fail { findings: vec![] },
            "unaccepted" => e.accepted = false,
            _ => unreachable!(),
        });
        assert!(
            thala_domain::plan::validate_plan_review(&plan, &facts.authorization, Some(&evidence))
                .is_err(),
            "{case}"
        );
        tick(&mut repo, &connection, &facts, &config);
        assert_eq!(counts(&connection), (0, 0), "{case}");
        let loaded = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
        assert!(
            !loaded.iter().any(|j| j.persona == Persona::Builder),
            "{case}"
        );
    }
}

#[test]
fn m5_r44_plan_review_prompt_and_payload_bind_exact_subject_and_revision() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    let job = reviewer(&connection, &facts);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let stage = thala_domain::next_step::stage_for_ready_job(&loaded, &job.stage).unwrap();
    let mut prompt = String::new();
    crate::launch::r44_test_prompt(&mut prompt, &loaded, &stage);
    let payload: serde_json::Value = serde_json::from_str(
        prompt
            .split("<!-- plan-review-json -->\n")
            .nth(1)
            .unwrap()
            .split("\n<!-- /plan-review-json -->")
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(payload["subject"], review_payload(&plan, "pass")["subject"]);
    assert!(prompt.contains("只填 verdict 與 reason"));
    assert!(prompt.contains(&serde_json::to_string_pretty(&plan).unwrap()));
    for case in [
        "pass",
        "fail",
        "subject",
        "revision",
        "empty_reason",
        "unknown_verdict",
        "extra_field",
    ] {
        let mut payload = review_payload(&plan, "pass");
        match case {
            "fail" => payload["verdict"] = "fail".into(),
            "subject" => {
                payload["subject"] =
                    serde_json::json!({"plan": {"plan": "other", "revision": plan.revision}})
            }
            "revision" => payload["subject"]["plan"]["revision"] = (plan.revision + 1).into(),
            "empty_reason" => payload["reason"] = "  ".into(),
            "unknown_verdict" => payload["verdict"] = "preferred".into(),
            "extra_field" => payload["accepted"] = true.into(),
            _ => (),
        }
        let (launch, result) = review_result(&job, payload);
        let evidence = crate::harvest::build_evidence(&loaded, &job, &launch, &result);
        assert_eq!(
            evidence.is_some(),
            matches!(case, "pass" | "fail"),
            "{case}"
        );
    }
}

#[test]
fn m5_r44_adoption_transaction_rolls_back_decision_and_restarts() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    collect_review(&connection, &facts, &plan, "pass");
    connection.execute_batch("CREATE TEMP TRIGGER r44_interrupt_adoption BEFORE UPDATE OF adopted_decision_id ON plans WHEN NEW.plan_id = 'r44-plan' BEGIN SELECT RAISE(ABORT, 'R44 injected adoption interruption'); END;").unwrap();
    assert!(
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).is_err()
    );
    assert_eq!(
        counts(&connection),
        (0, 0),
        "decision and adoption must roll back together"
    );
    drop(connection);
    let connection = thala_store::connection::open_path(&repo.dir.path().join("r44.db")).unwrap();
    assert!(
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).unwrap()
    );
    assert!(
        !crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).unwrap()
    );
    assert_eq!(counts(&connection), (1, 1));
}

#[test]
fn m5_r44_no_independent_allowed_model_blocks_without_weakening_review() {
    let (mut repo, connection, facts, _, config) = fixture_with(true, |facts| {
        facts
            .authorization
            .allowed_agent_models
            .retain(|m| m.harness == "codex");
    });
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (0, 0));
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(!loaded.jobs.iter().any(|j| j.persona != Persona::Planner));
    let Derivation::Continue(step) =
        derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
    else {
        panic!("open claim");
    };
    assert!(
        step.actions().iter().any(|a| matches!(
            a,
            NextAction::Blocked {
                reason: BlockedReason::NoEligibleAgentModel
            }
        )),
        "{:?}",
        step.actions()
    );
}

#[test]
fn m5_r44f_none_single_model_blocks_visibly_and_resumes_after_authorization() {
    let (mut repo, connection, facts, _, config) = fixture_with(true, |facts| {
        facts.authorization.independence = IndependenceRequirement::None;
        facts
            .authorization
            .allowed_agent_models
            .retain(|m| m.harness == "codex");
    });
    assert_eq!(facts.authorization.allowed_agent_models.len(), 1);
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (0, 0));
    let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
    assert!(jobs.iter().all(|j| j.persona == Persona::Planner));
    let view = thala_store::facts::load_derived_view(&connection, &facts.claim.id)
        .unwrap()
        .unwrap();
    assert!(
        view.rendered
            .actions
            .iter()
            .any(|a| a.contains("無可用 plan reviewer")),
        "{view:?}"
    );
    drop(connection);
    let connection = thala_store::connection::open_path(&repo.dir.path().join("r44.db")).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(
        thala_store::facts::load_jobs(&connection, &facts.claim.id)
            .unwrap()
            .len(),
        jobs.len()
    );
    let mut authorization = fixture(true).2.authorization;
    authorization.independence = IndependenceRequirement::None;
    authorization.version = facts.authorization.version + 1;
    thala_store::write::insert_authorization(&connection, &facts.claim.id, &authorization).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    assert_ne!(
        reviewer(&connection, &facts).agent_model,
        facts.jobs[0].agent_model
    );
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44f_none_multiple_models_selects_non_planner() {
    let (mut repo, connection, facts, _, config) = fixture_with(true, |facts| {
        facts.authorization.independence = IndependenceRequirement::None;
    });
    assert!(facts.authorization.allowed_agent_models.len() > 1);
    tick(&mut repo, &connection, &facts, &config);
    assert_ne!(
        reviewer(&connection, &facts).agent_model,
        facts.jobs[0].agent_model
    );
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44f_none_rejects_self_review_at_launch_and_evidence_adoption() {
    use thala_domain::agent::{launch_recheck_for, SkillSupport};
    let (mut repo, connection, facts, plan, config) = fixture_with(true, |facts| {
        facts.authorization.independence = IndependenceRequirement::None;
    });
    tick(&mut repo, &connection, &facts, &config);
    let mut job = reviewer(&connection, &facts);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    job.agent_model = facts.jobs[0].agent_model.clone();
    assert!(
        !launch_recheck_for(
            &job,
            &loaded,
            true,
            true,
            SkillSupport::MaterializedDirectory,
            JobIsolation::UidSeparated,
            true,
            true,
            100
        )
        .authorization_applies
    );
    collect_review_with(&connection, &facts, &plan, "pass", |e| {
        e.provenance.agent_model = facts.jobs[0].agent_model.clone();
    });
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(
        counts(&connection),
        (0, 0),
        "self-review evidence cannot authorize adoption"
    );
    assert!(!thala_store::facts::load_jobs(&connection, &facts.claim.id)
        .unwrap()
        .iter()
        .any(|j| j.persona == Persona::Builder));
}

#[test]
fn m5_r44f_low_risk_invalid_plan_keeps_legacy_decision() {
    let (repo, connection, facts, _, _) = fixture_with(false, |facts| {
        facts.plan.as_mut().unwrap().gate_pins.clear();
    });
    assert!(
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).is_err()
    );
    assert_eq!(counts(&connection), (0, 1));
}

#[test]
fn m5_r44_high_risk_without_review_requirement_preserves_original_adoption() {
    let (mut repo, connection, facts, _, config) = fixture_with(true, |facts| {
        facts.authorization.require_plan_review_on_risk = false;
    });
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (1, 1));
    let loaded = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
    assert!(loaded.iter().any(|j| j.persona == Persona::Builder));
    assert!(!loaded.iter().any(|j| j.persona == Persona::Reviewer));
}

#[test]
fn m5_r44_review_fail_revision_retry_limit_has_existing_actionable_block() {
    for reuse_revision in [false, true] {
        let (mut repo, connection, facts, mut plan, config) = fixture(true);
        assert_eq!(facts.authorization.retry_limit, 2);
        for revision in 1..=2 {
            tick(&mut repo, &connection, &facts, &config);
            if !(reuse_revision && revision == 2) {
                collect_review(&connection, &facts, &plan, "fail");
            }
            tick(&mut repo, &connection, &facts, &config);
            assert_eq!(counts(&connection), (0, 0));
            if revision == 1 {
                let job = thala_store::facts::load_jobs(&connection, &facts.claim.id)
                    .unwrap()
                    .into_iter()
                    .find(|j| j.persona == Persona::Planner && j.state == JobState::Ready)
                    .unwrap();
                if !reuse_revision {
                    plan.revision = 2;
                }
                let envelope = RuntimeEnvelope {
                    runtime_instance_id: "r44-runtime".into(),
                    pid: 44,
                    process_start_time: 3,
                    process_group_id: 44,
                    nonce: "r44-replan".into(),
                };
                thala_store::write::launch_job(&connection, &job.r#ref, &envelope, 100).unwrap();
                let (_, result) = review_result(&job, serde_json::to_value(&plan).unwrap());
                let (settle, release) =
                    crate::harvest::settlement_entries(&connection, &job).unwrap();
                thala_store::write::harvest_job_result(
                    &connection,
                    &thala_store::write::HarvestRecord {
                        job: job.r#ref,
                        result,
                        isolation: JobIsolation::UidSeparated,
                        candidate: None,
                        evidence: None,
                        settle,
                        release,
                        quota: None,
                        quality: None,
                    },
                    101,
                )
                .unwrap();
            }
        }
        let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        let Derivation::Continue(step) =
            derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
        else {
            panic!("open claim");
        };
        assert!(
            step.actions().iter().any(|a| matches!(
                a,
                NextAction::Blocked {
                    reason: BlockedReason::RetryExhausted(_)
                }
            ) || matches!(a, NextAction::AskMainAgent(_))),
            "{:?}",
            step.actions()
        );
        assert!(!loaded
            .jobs
            .iter()
            .any(|j| j.persona == Persona::Planner && j.r#ref.attempt > 2));
    }
}

#[test]
fn m5_r44_latest_independence_is_rechecked_before_launch() {
    use thala_domain::agent::{launch_recheck_for, SkillSupport};
    let (mut repo, connection, facts, _, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    let mut job = reviewer(&connection, &facts);
    let mut loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let recheck = |job: &Job, facts: &ClaimFacts| {
        launch_recheck_for(
            job,
            facts,
            true,
            true,
            SkillSupport::MaterializedDirectory,
            JobIsolation::UidSeparated,
            true,
            true,
            100,
        )
    };
    assert!(recheck(&job, &loaded).authorization_applies);
    job.agent_model = facts.jobs[0].agent_model.clone();
    job.agent_model.model = "r44-other-model".into();
    let mut latest = loaded.authorization.clone();
    latest.allowed_agent_models.push(job.agent_model.clone());
    latest.independence = IndependenceRequirement::DifferentAgentModel;
    loaded.latest_authorization = Some(latest.clone());
    assert!(recheck(&job, &loaded).authorization_applies);
    latest.independence = IndependenceRequirement::DifferentHarness;
    loaded.latest_authorization = Some(latest);
    assert!(
        !recheck(&job, &loaded).authorization_applies,
        "latest DifferentHarness must be enforced before spawn"
    );
}

#[test]
fn m5_r44_running_review_is_waiting_and_does_not_dispatch_again() {
    let (mut repo, connection, facts, _, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    let job = reviewer(&connection, &facts);
    thala_store::write::launch_job(
        &connection,
        &job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "r44-runtime".into(),
            pid: 43,
            process_start_time: 2,
            process_group_id: 43,
            nonce: format!("r44-review-{}-{}", job.r#ref.job, job.r#ref.attempt),
        },
        100,
    )
    .unwrap();
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let Derivation::Continue(step) =
        derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
    else {
        panic!("open claim");
    };
    assert!(step.actions().iter().any(|a| matches!(a, NextAction::Waiting(thala_domain::next_step::WaitingCondition::RunningJob(r)) if r == &job.r#ref)), "{:?}", step.actions());
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(
        thala_store::facts::load_jobs(&connection, &facts.claim.id)
            .unwrap()
            .len(),
        loaded.jobs.len()
    );
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44_invalid_plan_does_not_leave_an_adoption_decision() {
    let (mut repo, connection, facts, plan, config) = fixture_with(true, |facts| {
        facts.plan.as_mut().unwrap().gate_pins.clear();
    });
    tick(&mut repo, &connection, &facts, &config);
    collect_review(&connection, &facts, &plan, "pass");
    assert!(
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).is_err()
    );
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44_conflicting_plan_content_remains_an_error() {
    let (repo, connection, facts, mut plan, _) = fixture(true);
    plan.tasks.push(thala_domain::plan::PlanTask {
        text: "conflicting content".into(),
        done: false,
    });
    thala_store::write::insert_plan(&connection, &plan).unwrap();
    let error = crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id)
        .unwrap_err();
    assert!(error.to_string().contains("內容不一致"), "{error}");
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn m5_r44_tier_enabled_plan_review_uses_planner_before_any_candidate() {
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    let (mut repo, connection, facts, _, mut config) = fixture(true);
    let planner = &facts.jobs[0].agent_model;
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    config.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "r44-tier".into(),
        entries: facts
            .authorization
            .allowed_agent_models
            .iter()
            .map(|model| ModelCapabilityRecord {
                agent_model: model.clone(),
                tier: if model == planner {
                    CapabilityTierKind::Tier1
                } else {
                    CapabilityTierKind::Tier3
                },
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "r44-tier".into(),
            })
            .collect(),
    });
    crate::tier_set::record_configured_tier_set(&connection, &config, 100).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    let review = reviewer(&connection, &facts);
    assert_ne!(&review.agent_model, planner);
    assert_eq!(counts(&connection), (0, 0));
    assert!(
        thala_store::facts::load_candidates(&connection, &facts.claim.id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn m5_fixpkg_b_plan_review_core_binds_missing_subject_but_rejects_mismatch() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    let job = reviewer(&connection, &facts);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    for verdict in ["pass", "fail"] {
        let (launch, result) = review_result(
            &job,
            serde_json::json!({"verdict":verdict,"reason":"core binds seed"}),
        );
        let evidence = crate::harvest::build_evidence(&loaded, &job, &launch, &result)
            .expect("missing subject is bound by Core from the exact stage seed");
        assert_eq!(
            evidence.subject,
            thala_domain::next_step::plan_review::subject(&plan)
        );
        assert_eq!(
            matches!(
                evidence.verdict,
                thala_domain::evidence::EvidenceVerdict::Pass
            ),
            verdict == "pass"
        );
        for wrong in [
            serde_json::json!({"plan":{"plan":"other","revision":plan.revision}}),
            serde_json::json!({"plan":{"plan":plan.id,"revision":plan.revision+1}}),
            serde_json::Value::Null,
        ] {
            let mut payload = serde_json::json!({"verdict":verdict,"reason":"wrong subject"});
            payload["subject"] = wrong;
            let (launch, result) = review_result(&job, payload);
            assert!(crate::harvest::build_evidence(&loaded, &job, &launch, &result).is_none());
        }
        let mut tampered = job.clone();
        tampered.input.seed_inputs.clear();
        assert!(crate::harvest::build_evidence(&loaded, &tampered, &launch, &result).is_none());
    }
}

#[test]
fn m5_fixpkg_d_high_tier_planner_has_different_model_reviewer_without_tier_filter() {
    use thala_domain::capability::{
        CapabilityEvidenceKind, CapabilityTierKind, CapabilityTierSetRecord, ModelCapabilityRecord,
        ReviewerTierRuleKind,
    };
    let (mut repo, connection, facts, _, mut config) = fixture(true);
    config.reviewer_tier_rule = ReviewerTierRuleKind::ReviewerAboveBuilder;
    config.capability_tiers = Some(CapabilityTierSetRecord {
        revision: "fixpkg-d".into(),
        entries: facts
            .authorization
            .allowed_agent_models
            .iter()
            .map(|model| ModelCapabilityRecord {
                agent_model: model.clone(),
                tier: CapabilityTierKind::Tier3,
                evidence_source: CapabilityEvidenceKind::OwnerAssignment,
                evidence_revision: "fixpkg-d".into(),
            })
            .collect(),
    });
    crate::tier_set::record_configured_tier_set(&connection, &config, 100).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    let review = reviewer(&connection, &facts);
    assert_ne!(review.agent_model, facts.jobs[0].agent_model);
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn sizing_without_child_allowance_asks_before_review_or_build() {
    let (mut repo, _connection, mut facts, mut plan, config) = fixture(false);
    facts.authorization.child_claim_allowance = None;
    plan.planning_risk.sizing_not_green = true;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let connection =
        thala_store::connection::open_path(&repo.dir.path().join("sizing.db")).unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    let persisted = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(!persisted
        .jobs
        .iter()
        .any(|job| matches!(job.persona, Persona::Reviewer | Persona::Builder)));
    assert!(persisted.plan.is_none());
    let Derivation::Continue(step) =
        derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
    else {
        panic!("claim must remain open");
    };
    assert!(
        step.actions()
            .iter()
            .any(|action| matches!(action, NextAction::AskMainAgent(_))),
        "expected a split question: {:?}",
        step.actions()
    );
    assert!(
        !step
            .actions()
            .iter()
            .any(|action| matches!(action, NextAction::ReadyJob(_))),
        "must not dispatch: {:?}",
        step.actions()
    );
    let question = step
        .actions()
        .iter()
        .find_map(|action| match action {
            NextAction::AskMainAgent(question) => Some(question.clone()),
            _ => None,
        })
        .unwrap();
    let kind = thala_domain::decision::decision_for_answer(
        &question,
        &thala_domain::decision::AnswerRecord::Approve,
        &facts,
    )
    .unwrap();
    facts.decisions.push(thala_domain::decision::Decision {
        id: "sizing-answer".into(),
        claim: Some(facts.claim.id.clone()),
        kind,
        seq: Seq(200),
    });
    let Derivation::Continue(step) =
        derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
    else {
        panic!("claim must remain open")
    };
    assert!(step.actions().iter().any(
        |action| matches!(action, NextAction::ReadyJob(job) if job.persona == Persona::Reviewer)
    ));
    plan.revision += 1;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let Derivation::Continue(step) =
        derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
    else {
        panic!("claim must remain open")
    };
    assert!(
        step.actions()
            .iter()
            .any(|action| matches!(action, NextAction::AskMainAgent(_))),
        "new plan requires a new answer"
    );
}

#[test]
fn sizing_question_does_not_change_unmarked_plan_review() {
    let (mut repo, _, facts, _, config) = fixture(true);
    let Derivation::Continue(step) =
        derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
    else {
        panic!("claim must remain open");
    };
    assert!(step.actions().iter().any(
        |action| matches!(action, NextAction::ReadyJob(job) if job.persona == Persona::Reviewer)
    ));
    assert!(!step.actions().iter().any(|action| matches!(
        action,
        NextAction::AskMainAgent(thala_domain::next_step::Question::SplitPlan { .. })
    )));
}

#[test]
fn d7_allowance_without_child_declaration_cannot_build() {
    for require_review in [false, true] {
        for declared in [false, true] {
            let (mut repo, _, mut facts, mut plan, config) = fixture_with(true, |facts| {
                facts.authorization.require_plan_review_on_risk = require_review;
                facts.authorization.child_claim_allowance =
                    Some(thala_domain::child_claim::ChildClaimAllowanceRecord {
                        allowed_children: BTreeSet::new(),
                        budget_units_per_child: Units(30),
                        total_budget_units: Units(90),
                        max_children: 4,
                    });
                if declared {
                    let mut child_workflow = facts.workflow.clone();
                    child_workflow.kind =
                        thala_domain::workflow::WorkflowKind::MultiProducerIntegrate;
                    facts
                        .workflow
                        .children
                        .push(thala_domain::workflow::ChildClaimDeclaration {
                            name: "research".into(),
                            workflow: child_workflow.identity(),
                            spec_template: "{}".into(),
                        });
                    facts.claim.workflow = facts.workflow.identity();
                    facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
                }
            });
            plan.planning_risk.sizing_not_green = true;
            facts.pending_results[0].outcome = JobOutcome::Completed {
                payload: serde_json::to_value(&plan).unwrap(),
            };
            let connection =
                thala_store::connection::open_path(&repo.dir.path().join("d7.db")).unwrap();
            write_claim_facts_fixture(&connection, &facts).unwrap();
            for _ in 0..2 {
                tick(&mut repo, &connection, &facts, &config);
            }
            let loaded =
                thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
            assert_eq!(counts(&connection), (0, 0));
            assert!(loaded.plan.is_none());
            assert!(!loaded
                .jobs
                .iter()
                .any(|j| matches!(j.persona, Persona::Builder | Persona::Reviewer)));
            let planners: Vec<_> = loaded
                .jobs
                .iter()
                .filter(|j| j.persona == Persona::Planner)
                .collect();
            if declared {
                assert_eq!(planners.len(), 2);
                assert_eq!(planners[1].r#ref.attempt, 2);
                assert_eq!(planners[1].agent_model, planners[0].agent_model);
                assert_eq!(planners[1].stage, planners[0].stage);
                let Derivation::Continue(step) =
                    derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
                else {
                    panic!("open claim")
                };
                assert!(!step.actions().iter().any(|a| matches!(
                    a,
                    NextAction::AskMainAgent(
                        thala_domain::next_step::Question::SplitPlan { .. }
                            | thala_domain::next_step::Question::ApproveChildClaim(_)
                    )
                )));
            } else {
                assert_eq!(planners.len(), 1);
                let Derivation::Continue(step) =
                    derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
                else {
                    panic!("open claim")
                };
                assert!(step.actions().iter().any(|a| matches!(
                    a,
                    NextAction::AskMainAgent(thala_domain::next_step::Question::SplitPlan { .. })
                )));
            }
        }
    }
}

#[test]
fn d7_allowance_without_declaration_answer_is_bound_to_digest() {
    for require_review in [false, true] {
        let (mut repo, _, mut facts, mut plan, config) = fixture_with(true, |facts| {
            facts.authorization.require_plan_review_on_risk = require_review;
            facts.authorization.child_claim_allowance =
                Some(thala_domain::child_claim::ChildClaimAllowanceRecord {
                    allowed_children: BTreeSet::new(),
                    budget_units_per_child: Units(30),
                    total_budget_units: Units(90),
                    max_children: 4,
                });
        });
        plan.planning_risk.sizing_not_green = true;
        facts.pending_results[0].outcome = JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        };
        let Derivation::Continue(step) =
            derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
        else {
            panic!("open claim")
        };
        let question = step
            .actions()
            .iter()
            .find_map(|a| match a {
                NextAction::AskMainAgent(
                    q @ thala_domain::next_step::Question::SplitPlan { .. },
                ) => Some(q.clone()),
                _ => None,
            })
            .expect("split question");
        let kind = thala_domain::decision::decision_for_answer(
            &question,
            &thala_domain::decision::AnswerRecord::Approve,
            &facts,
        )
        .unwrap();
        facts.decisions.push(thala_domain::decision::Decision {
            id: "d7-answer".into(),
            claim: Some(facts.claim.id.clone()),
            kind,
            seq: Seq(200),
        });
        let connection =
            thala_store::connection::open_path(&repo.dir.path().join("d7-answer.db")).unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        tick(&mut repo, &connection, &facts, &config);
        if require_review {
            assert_eq!(counts(&connection), (0, 0));
            reviewer(&connection, &facts);
        } else {
            assert_eq!(counts(&connection), (1, 1));
        }
        plan.revision += 1;
        facts.pending_results[0].outcome = JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        };
        let Derivation::Continue(step) =
            derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
        else {
            panic!("open claim")
        };
        assert!(step.actions().iter().any(|a| matches!(
            a,
            NextAction::AskMainAgent(thala_domain::next_step::Question::SplitPlan { .. })
        )));
    }
}

fn d7_declared_fixture() -> (
    RepoFixture,
    StoreConnectionReceipt,
    ClaimFacts,
    Plan,
    DaemonConfig,
) {
    fixture_with(true, |facts| {
        facts.authorization.child_claim_allowance =
            Some(thala_domain::child_claim::ChildClaimAllowanceRecord {
                allowed_children: BTreeSet::new(),
                budget_units_per_child: Units(30),
                total_budget_units: Units(90),
                max_children: 4,
            });
        let mut child = facts.workflow.clone();
        child.kind = thala_domain::workflow::WorkflowKind::MultiProducerIntegrate;
        facts
            .workflow
            .children
            .push(thala_domain::workflow::ChildClaimDeclaration {
                name: "research".into(),
                workflow: child.identity(),
                spec_template: "{}".into(),
            });
        facts.claim.workflow = facts.workflow.identity();
        facts.plan.as_mut().unwrap().workflow = facts.workflow.identity();
    })
}

fn d7_harvest_replan(connection: &Connection, facts: &ClaimFacts, plan: &Plan) {
    let job = thala_store::facts::load_jobs(connection, &facts.claim.id)
        .unwrap()
        .into_iter()
        .find(|j| {
            j.persona == Persona::Planner && j.r#ref.attempt == 2 && j.state == JobState::Ready
        })
        .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "r44-runtime".into(),
        pid: 44,
        process_start_time: 3,
        process_group_id: 44,
        nonce: "d7-replan".into(),
    };
    thala_store::write::launch_job(connection, &job.r#ref, &envelope, 100).unwrap();
    let (_, result) = review_result(&job, serde_json::to_value(plan).unwrap());
    let (settle, release) = crate::harvest::settlement_entries(connection, &job).unwrap();
    thala_store::write::harvest_job_result(
        connection,
        &thala_store::write::HarvestRecord {
            job: job.r#ref,
            result,
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle,
            release,
            quota: None,
            quality: None,
        },
        101,
    )
    .unwrap();
}

#[test]
fn d7_omitted_reference_exhausts_retries() {
    let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
    assert_eq!(facts.authorization.retry_limit, 2);
    plan.planning_risk.sizing_not_green = true;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let connection =
        thala_store::connection::open_path(&repo.dir.path().join("d7-retry.db")).unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    plan.revision += 1;
    d7_harvest_replan(&connection, &facts, &plan);
    tick(&mut repo, &connection, &facts, &config);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let Derivation::Continue(step) =
        derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
    else {
        panic!("open claim")
    };
    assert!(
        step.actions().iter().any(|a| matches!(
            a,
            NextAction::Blocked {
                reason: BlockedReason::RetryExhausted(_)
            } | NextAction::AskMainAgent(thala_domain::next_step::Question::ResolveBlocked(
                BlockedReason::RetryExhausted(_)
            ))
        )),
        "{:?}",
        step.actions()
    );
    assert!(!loaded
        .jobs
        .iter()
        .any(|j| j.persona == Persona::Planner && j.r#ref.attempt >= 3));
    assert_eq!(counts(&connection), (0, 0));
}

#[test]
fn d7_replan_with_child_reference_is_reviewed_and_adopted() {
    let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
    plan.planning_risk.sizing_not_green = true;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let connection =
        thala_store::connection::open_path(&repo.dir.path().join("d7-repaired.db")).unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    plan.revision += 1;
    *plan.acceptance_mapping.values_mut().next().unwrap() =
        thala_domain::plan::AcceptanceProducer::ChildClaim("research".into());
    d7_harvest_replan(&connection, &facts, &plan);
    tick(&mut repo, &connection, &facts, &config);
    reviewer(&connection, &facts);
    collect_review(&connection, &facts, &plan, "pass");
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (1, 1));
    let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
    assert!(!jobs
        .iter()
        .any(|j| j.persona == Persona::Planner && j.r#ref.attempt >= 3));
}

#[test]
fn d7_allowance_unmarked_plan_preserves_routing() {
    for require_review in [false, true] {
        let (mut repo, _, mut facts, plan, _) = d7_declared_fixture();
        facts.authorization.require_plan_review_on_risk = require_review;
        assert!(!plan.planning_risk.sizing_not_green);
        let connection =
            thala_store::connection::open_path(&repo.dir.path().join("d7-unmarked.db")).unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let config = super::tests::m4_fixture_config(&repo, &facts);
        let Derivation::Continue(step) =
            derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
        else {
            panic!("open claim")
        };
        assert!(!step.actions().iter().any(|a| matches!(
            a,
            NextAction::AskMainAgent(
                thala_domain::next_step::Question::SplitPlan { .. }
                    | thala_domain::next_step::Question::ApproveChildClaim(_)
            )
        )));
        tick(&mut repo, &connection, &facts, &config);
        let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
        assert_eq!(
            jobs.iter()
                .filter(|j| j.persona == Persona::Planner)
                .count(),
            1
        );
        if require_review {
            reviewer(&connection, &facts);
            assert_eq!(counts(&connection), (0, 0));
        } else {
            assert_eq!(counts(&connection), (1, 1));
        }
    }
}

#[test]
fn d7_review_fail_prompt_does_not_report_sizing_gap() {
    let (mut repo, connection, facts, plan, config) = fixture(true);
    tick(&mut repo, &connection, &facts, &config);
    collect_review(&connection, &facts, &plan, "fail");
    tick(&mut repo, &connection, &facts, &config);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let job = loaded
        .jobs
        .iter()
        .find(|j| j.persona == Persona::Planner && j.r#ref.attempt == 2)
        .expect("Fail must return to planner");
    let stage = thala_domain::next_step::stage_for_ready_job(&loaded, &job.stage).unwrap();
    let mut prompt = String::new();
    crate::launch::r44_test_prompt(&mut prompt, &loaded, &stage);
    assert!(prompt.contains("R44 review reason"));
    assert!(!prompt.contains("acceptance_mapping 沒有對到 workflow.children 的可用宣告"));
}

#[test]
fn d7_sizing_repair_prompt_preserves_risk_and_explains_gap() {
    let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
    plan.planning_risk.sizing_not_green = true;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let connection =
        thala_store::connection::open_path(&repo.dir.path().join("d7-prompt.db")).unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let job = loaded
        .jobs
        .iter()
        .find(|j| j.persona == Persona::Planner && j.r#ref.attempt == 2)
        .unwrap();
    let stage = thala_domain::next_step::stage_for_ready_job(&loaded, &job.stage).unwrap();
    let mut prompt = String::new();
    crate::launch::r44_test_prompt(&mut prompt, &loaded, &stage);
    assert!(prompt.contains("acceptance_mapping 沒有對到 workflow.children 的可用宣告"));
    assert!(prompt.contains("research"));
    assert!(prompt.contains("allowed_children"));
    let json = prompt
        .split("<!-- plan-json -->\n")
        .nth(1)
        .unwrap()
        .split("\n<!-- /plan-json -->")
        .next()
        .unwrap();
    let revised: Plan = serde_json::from_str(json).unwrap();
    assert_eq!(revised.revision, 2);
    assert_eq!(revised.planning_risk, plan.planning_risk);
}

#[test]
fn d7_sizing_question_explains_missing_declarations() {
    for mode in 0..3 {
        let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
        facts.workflow.children.clear();
        if mode == 1 {
            facts
                .workflow
                .children
                .push(thala_domain::workflow::ChildClaimDeclaration {
                    name: "bad/name".into(),
                    workflow: facts.workflow.identity(),
                    spec_template: "{}".into(),
                });
        }
        if mode == 2 {
            facts.authorization.child_claim_allowance = None;
        }
        facts.claim.workflow = facts.workflow.identity();
        plan.workflow = facts.workflow.identity();
        plan.planning_risk.sizing_not_green = true;
        facts.pending_results[0].outcome = JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        };
        let Derivation::Continue(step) =
            derive_core_step(&facts, &mut repo.cli, &config.harness_tables)
        else {
            panic!("open claim")
        };
        let view = thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 0);
        let label = view
            .rendered
            .actions
            .iter()
            .find(|s| s.contains("approve"))
            .unwrap();
        if mode == 2 {
            assert_eq!(label, "plan 的 sizing_not_green 且未授權拆分子 claim；請主 agent 拆分並撤回此 claim，或回答 approve 繼續原 plan（仍須通過適用的 plan review）");
        } else {
            for expected in [
                "child_claim_allowance",
                "workflow.children",
                "allowed_children",
                "逐項核准",
                "approve 繼續原 plan",
            ] {
                assert!(label.contains(expected), "{label}");
            }
            if mode == 0 {
                assert!(label.contains("workflow.children 為空"));
            } else {
                assert!(label.contains("bad/name：名稱不合法"));
            }
        }
    }
}

fn d7_assert_child_flow(
    repo: &mut RepoFixture,
    connection: &Connection,
    facts: &ClaimFacts,
    config: &DaemonConfig,
    preauthorized: bool,
) {
    use thala_domain::child_claim::ChildAuthorizationSourceKind;
    use thala_domain::decision::{Decision, DecisionKind};
    use thala_domain::ids::{ChildName, ClaimId, DecisionId};
    use thala_domain::next_step::Question;

    let loaded = thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap();
    let Derivation::Continue(step) =
        derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
    else {
        panic!("open claim")
    };
    if !preauthorized {
        assert!(step.actions().iter().any(|a| matches!(a, NextAction::AskMainAgent(Question::ApproveChildClaim(name)) if name == &ChildName::from("research"))), "{:?}", step.actions());
        assert!(!step
            .actions()
            .iter()
            .any(|a| matches!(a, NextAction::CreateChildClaim(_))));
        thala_store::write::insert_decision(
            connection,
            &Decision {
                id: DecisionId::from("d7-approve-research"),
                claim: Some(facts.claim.id.clone()),
                kind: DecisionKind::ChildClaimAuthorized {
                    child: ClaimId::from("research"),
                    name: ChildName::from("research"),
                },
                seq: Seq(500),
            },
        )
        .unwrap();
    }
    let loaded = thala_store::facts::load_claim_facts(connection, &facts.claim.id).unwrap();
    let Derivation::Continue(step) =
        derive_core_step(&loaded, &mut repo.cli, &config.harness_tables)
    else {
        panic!("open claim")
    };
    let expected = if preauthorized {
        ChildAuthorizationSourceKind::ParentAllowance
    } else {
        ChildAuthorizationSourceKind::MainAgentDecision
    };
    assert!(step.actions().iter().any(|a| matches!(a, NextAction::CreateChildClaim(intent) if intent.name == ChildName::from("research") && intent.source == expected)), "{:?}", step.actions());
}

#[test]
fn d7_valid_child_declaration_uses_existing_child_flow() {
    for preauthorized in [false, true] {
        let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
        let declaration = facts.workflow.children[0].clone();
        facts.workflow = serde_json::from_str(include_str!(
            "../../../thala-domain/tests/fixtures/workflow/classify_children.json"
        ))
        .unwrap();
        facts.workflow.children = vec![declaration];
        for binding in &mut facts.workflow.bindings {
            binding.from = thala_domain::workflow::BindingSource::Child("research".into());
        }
        let mut template = serde_json::to_value(&facts.spec).unwrap();
        template["id"] = "{parent_claim}+{child_name}".into();
        // 子 claim 不合併，不能要求合併前的 gate。
        template["acceptance_criteria"]
            .as_array_mut()
            .unwrap()
            .retain(|criterion| criterion["verification"]["review"].is_object());
        facts.workflow.children[0].spec_template = serde_json::to_string(&template).unwrap();
        facts.claim.workflow = facts.workflow.identity();
        plan.workflow = facts.workflow.identity();
        plan.stages.push(thala_domain::plan::Stage {
            id: "classifier".into(),
            persona: Persona::Planner,
            inputs: vec![thala_domain::plan::StageInput::Spec],
            outputs: vec![thala_domain::plan::StageOutput::Plan],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        });
        if preauthorized {
            facts
                .authorization
                .child_claim_allowance
                .as_mut()
                .unwrap()
                .allowed_children
                .insert("research".into());
        }
        plan.planning_risk.sizing_not_green = true;
        for mapping in plan.acceptance_mapping.values_mut() {
            *mapping = thala_domain::plan::AcceptanceProducer::ChildClaim("research".into());
        }
        facts.pending_results[0].outcome = JobOutcome::Completed {
            payload: serde_json::to_value(&plan).unwrap(),
        };
        let connection =
            thala_store::connection::open_path(&repo.dir.path().join("d7-valid-flow.db")).unwrap();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        tick(&mut repo, &connection, &facts, &config);
        reviewer(&connection, &facts);
        let jobs = thala_store::facts::load_jobs(&connection, &facts.claim.id).unwrap();
        assert!(!jobs
            .iter()
            .any(|j| j.persona == Persona::Planner && j.r#ref.attempt > 1));
        assert_eq!(counts(&connection), (0, 0));
        collect_review(&connection, &facts, &plan, "pass");
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).unwrap();
        assert_eq!(counts(&connection), (1, 1));
        d7_assert_child_flow(&mut repo, &connection, &facts, &config, preauthorized);
    }
}

#[test]
fn d7_revised_child_reference_uses_existing_child_flow() {
    let (mut repo, _, mut facts, mut plan, config) = d7_declared_fixture();
    let declaration = facts.workflow.children[0].clone();
    facts.workflow = serde_json::from_str(include_str!(
        "../../../thala-domain/tests/fixtures/workflow/classify_children.json"
    ))
    .unwrap();
    facts.workflow.children = vec![declaration];
    for binding in &mut facts.workflow.bindings {
        binding.from = thala_domain::workflow::BindingSource::Child("research".into());
    }
    let mut template = serde_json::to_value(&facts.spec).unwrap();
    template["id"] = "{parent_claim}+{child_name}".into();
    // 子 claim 不合併，不能要求合併前的 gate。
    template["acceptance_criteria"]
        .as_array_mut()
        .unwrap()
        .retain(|criterion| criterion["verification"]["review"].is_object());
    facts.workflow.children[0].spec_template = serde_json::to_string(&template).unwrap();
    facts.claim.workflow = facts.workflow.identity();
    plan.workflow = facts.workflow.identity();
    plan.stages.push(thala_domain::plan::Stage {
        id: "classifier".into(),
        persona: Persona::Planner,
        inputs: vec![thala_domain::plan::StageInput::Spec],
        outputs: vec![thala_domain::plan::StageOutput::Plan],
        required_skill_digests: BTreeSet::new(),
        required_skill_names: BTreeSet::new(),
    });
    plan.planning_risk.sizing_not_green = true;
    facts.pending_results[0].outcome = JobOutcome::Completed {
        payload: serde_json::to_value(&plan).unwrap(),
    };
    let connection =
        thala_store::connection::open_path(&repo.dir.path().join("d7-revision-flow.db")).unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    tick(&mut repo, &connection, &facts, &config);
    plan.revision += 1;
    for mapping in plan.acceptance_mapping.values_mut() {
        *mapping = thala_domain::plan::AcceptanceProducer::ChildClaim("research".into());
    }
    d7_harvest_replan(&connection, &facts, &plan);
    tick(&mut repo, &connection, &facts, &config);
    reviewer(&connection, &facts);
    collect_review(&connection, &facts, &plan, "pass");
    crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).unwrap();
    assert_eq!(counts(&connection), (1, 1));
    d7_assert_child_flow(&mut repo, &connection, &facts, &config, false);
}

#[test]
fn m7_plan_adoption_uses_latest_review_requirement() {
    for required in [false, true] {
        let (mut repo, connection, facts, plan, config) = fixture_with(true, |facts| {
            facts.authorization.require_plan_review_on_risk = !required;
        });
        let mut latest = facts.authorization.clone();
        latest.version += 1;
        latest.require_plan_review_on_risk = required;
        thala_store::write::insert_authorization(&connection, &facts.claim.id, &latest).unwrap();
        tick(&mut repo, &connection, &facts, &config);
        if required {
            assert_eq!(counts(&connection), (0, 0));
            assert!(collect_review(&connection, &facts, &plan, "pass").accepted);
            tick(&mut repo, &connection, &facts, &config);
        }
        assert_eq!(counts(&connection), (1, 1));
        let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(loaded.plan, Some(plan));
        assert_eq!(
            loaded.jobs.iter().any(|j| j.persona == Persona::Reviewer),
            required
        );
        assert!(loaded.jobs.iter().any(|j| j.persona == Persona::Builder));
        latest.version += 1;
        latest.require_plan_review_on_risk = !required;
        thala_store::write::insert_authorization(&connection, &facts.claim.id, &latest).unwrap();
        tick(&mut repo, &connection, &facts, &config);
        let replay = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
        assert_eq!(counts(&connection), (1, 1));
        assert_eq!(replay.jobs, loaded.jobs);
    }
}

#[test]
fn m7_plan_adoption_rechecks_tightened_authorization_after_decision() {
    let (mut repo, connection, facts, plan, config) = fixture_with(true, |facts| {
        facts.authorization.require_plan_review_on_risk = false;
    });
    // 模擬免審 decision 已提交，採納交易尚未完成時授權收緊。
    connection.execute_batch("CREATE TEMP TRIGGER interrupt_adoption BEFORE UPDATE OF adopted_decision_id ON plans BEGIN SELECT RAISE(ABORT, '中斷採納'); END;").unwrap();
    assert!(
        crate::harvest::resume_planner_adoptions(&connection, &repo.cli, &facts.claim.id).is_err()
    );
    assert_eq!(counts(&connection), (0, 1));
    connection
        .execute_batch("DROP TRIGGER interrupt_adoption")
        .unwrap();
    let saved = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    let decision = saved
        .decisions
        .iter()
        .find(|d| d.id.as_ref().starts_with("core-plan-"))
        .unwrap();
    let mut latest = facts.authorization.clone();
    latest.version += 1;
    latest.require_plan_review_on_risk = true;
    thala_store::write::insert_authorization(&connection, &facts.claim.id, &latest).unwrap();
    let stale = thala_store::write::adopt_plan_with_review(
        &connection,
        &plan,
        &decision.id,
        None,
        facts.authorization.version,
        &|_| true,
    )
    .unwrap_err();
    assert!(stale.to_string().contains("授權已變更"));
    let error =
        thala_store::write::adopt_plan(&connection, &plan.id, plan.revision, &decision.id, &|_| {
            true
        })
        .unwrap_err();
    assert!(error.to_string().contains("PlanReviewMissing"));
    tick(&mut repo, &connection, &facts, &config);
    assert_eq!(counts(&connection), (0, 1));
    let pass = collect_review(&connection, &facts, &plan, "pass");
    tick(&mut repo, &connection, &facts, &config);
    let loaded = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.plan, Some(plan));
    assert!(loaded.decisions.iter().any(|d| matches!(&d.kind, thala_domain::decision::DecisionKind::PlanAdopted { plan_review: Some(id), .. } if id == &pass.id)));
    assert!(loaded.jobs.iter().any(|j| j.persona == Persona::Builder));
}
