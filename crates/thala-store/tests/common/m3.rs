use std::collections::{BTreeMap, BTreeSet};

use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
use thala_domain::ids::{BudgetId, JobId, LedgerEntryId, ReservationId, Seq, StageId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
use thala_domain::persona::Persona;
use thala_store::connection::{open_fixture_in_memory, Connection};
use thala_store::write::DispatchRecord;
use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

/// VACUUM INTO 建立的副本尚未啟用 WAL。先完成模式切換，避免兩條連線
/// 在派工的同步點之前爭用排他鎖，讓另一條連線永遠等不到同伴。
pub fn prepare_dispatch_database(conn: &Connection, path: &std::path::Path) {
    conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    drop(thala_store::connection::open_path(path).unwrap());
}

pub fn seeded_m3(max_jobs: u32) -> (Connection, thala_domain::facts::ClaimFacts, Budget) {
    let connection = open_fixture_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.max_concurrent_jobs_global = max_jobs;
    facts.authorization.max_concurrent_jobs_per_subscription = max_jobs;
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let budget = Budget::new(
        BudgetId::from("wp4-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .unwrap();
    thala_store::write::insert_budget(&connection, &budget).unwrap();
    (connection, facts, budget)
}

pub fn seeded_m3_with_planner(
    max_jobs: u32,
) -> (Connection, thala_domain::facts::ClaimFacts, Budget) {
    let connection = open_fixture_in_memory().unwrap();
    let mut facts = ClaimFactsBuilder::development_m3().build();
    facts.authorization.max_concurrent_jobs_global = max_jobs;
    facts.authorization.max_concurrent_jobs_per_subscription = max_jobs;
    let mut planner_stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap()
        .clone();
    planner_stage.id = StageId::from("planner");
    planner_stage.persona = Persona::Planner;
    facts.plan.as_mut().unwrap().stages.push(planner_stage);
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let budget = Budget::new(
        BudgetId::from("wp4-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(100),
    )
    .unwrap();
    thala_store::write::insert_budget(&connection, &budget).unwrap();
    (connection, facts, budget)
}

pub fn dispatch_record(
    facts: &thala_domain::facts::ClaimFacts,
    budget: &Budget,
    job_name: &str,
    attempt: u32,
) -> DispatchRecord {
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from("build"))
        .unwrap();
    let job = Job {
        r#ref: JobRef {
            job: JobId::from(job_name),
            attempt,
        },
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from(format!("reservation-{job_name}-{attempt}")),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let entry = |suffix, kind| LedgerEntry {
        id: LedgerEntryId::from(format!("{suffix}-{job_name}-{attempt}")),
        budget: budget.id.clone(),
        reservation: job.reservation.clone(),
        kind,
        amount: Units(10),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    DispatchRecord {
        estimate: entry("estimate", LedgerKind::Estimate),
        reserve: entry("reserve", LedgerKind::Reserve),
        job,
    }
}

/// Legacy pi fixtures use the Anthropic endpoint; preserve their inputs under the additive contract.
pub fn pi_provider_mapping(
    model: &thala_domain::authorization::AgentModel,
) -> BTreeMap<thala_domain::authorization::AgentModel, thala_domain::measurement::ProviderClassKind>
{
    if model.harness != "pi" {
        return Default::default();
    }
    BTreeMap::from([(
        model.clone(),
        thala_domain::measurement::ProviderClassKind::Classified(
            thala_domain::trial::ProviderKind::Anthropic,
        ),
    )])
}
