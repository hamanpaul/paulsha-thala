#![cfg(feature = "test-support")]

mod common;

use thala_daemon::core_loop::m5_child_claims;
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn claim_authorization_is_visible_to_doctor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let writer = thala_store::connection::open_path(&path).unwrap();
    let facts = ClaimFactsBuilder::new("claim-atomic-fixture").build();
    thala_store::write::insert_spec(&writer, &facts.spec).unwrap();
    thala_store::write::insert_workflow(&writer, &facts.workflow).unwrap();
    let reader = thala_store::connection::open_path(&path).unwrap();
    thala_store::write::insert_claim_with_authorization_for_fixture(
        &writer,
        &facts.claim,
        &facts.authorization,
        facts.latest_authorization.as_ref(),
    )
    .unwrap();
    m5_child_claims::doctor_entries(&reader, 0).unwrap();
    println!("doctor after atomic claim and authorization: success");
}

#[test]
fn ready_builder_is_inserted_after_reserve() {
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    let connection = thala_store::connection::open_in_memory().unwrap();
    connection.execute_batch("CREATE TRIGGER fixture_require_reserve BEFORE INSERT ON jobs WHEN NOT EXISTS (SELECT 1 FROM budget_ledger WHERE reservation_id = NEW.reservation_id AND kind = 'reserve') BEGIN SELECT RAISE(ABORT, 'reserve missing'); END;").unwrap();
    let mut facts = ClaimFactsBuilder::new("claim-reserve-fixture").build();
    let model = facts
        .authorization
        .allowed_agent_models
        .iter()
        .find(|model| model.harness == "codex")
        .unwrap()
        .model
        .clone();
    let discovery = DiscoveryRecord {
        harness: HarnessKind::Codex,
        unavailable_reason: None,
        cli_present: true,
        version: Some("fixture".into()),
        available_models: vec![model],
        login: LoginState::LoggedIn,
        quota_readable: false,
        skill_support: SkillSupport::MaterializedDirectory,
        signals: Default::default(),
        observed_unix: 0,
        login_failure_valid_until_unix: None,
    };
    common::launch::install_ready_builder_fixture(
        &connection,
        &mut facts,
        "fixture-head".into(),
        discovery,
        None,
    )
    .unwrap();
}
