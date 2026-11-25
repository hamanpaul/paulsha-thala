use super::tests::{m4_fixture_config, m4_ship_fixture};
use super::*;
use thala_domain::closure::Closure;
use thala_domain::ids::{ClaimId, DecisionId, NonEmptyString, Seq};
use thala_domain::merge_queue::MergeQueueEvent;

fn closed_head_fixture() -> (thala_git::fixture::RepoFixture, Connection, ClaimFacts) {
    let (fixture, connection, facts, _) = m4_ship_fixture();
    let key = thala_store::merge_queue::key_for(
        facts.claim.repo.clone(),
        facts.claim.target_branch.clone(),
    );
    let closed = ClaimId::from("m5-v8-a");
    let mut closed_claim = facts.claim.clone();
    closed_claim.id = closed.clone();
    closed_claim.root = closed.clone();
    closed_claim.parent = None;
    closed_claim.issue = None;
    closed_claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("legacy closed queue entry").unwrap(),
        decided_by: DecisionId::from("m5-v8-legacy-close"),
    });
    thala_store::write::insert_claim(&connection, &closed_claim).unwrap();
    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimNotReady(facts.claim.id.clone()),
    )
    .unwrap();
    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimReady {
            claim: closed,
            seq: Seq(0),
        },
    )
    .unwrap();
    thala_store::merge_queue::apply_event(
        &connection,
        &key,
        &MergeQueueEvent::ClaimReady {
            claim: facts.claim.id.clone(),
            seq: Seq(0),
        },
    )
    .unwrap();
    (fixture, connection, facts)
}

fn queued_claims(connection: &Connection) -> Vec<String> {
    connection
        .prepare("SELECT claim_id FROM merge_queue ORDER BY ready_seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

#[test]
fn m5_v8_tick_reconciles_legacy_closed_claim_from_merge_queue() {
    let (mut fixture, connection, facts) = closed_head_fixture();
    assert_eq!(queued_claims(&connection), ["m5-v8-a", "wp9"]);

    let config = m4_fixture_config(&fixture, &facts);
    run_tick(
        &connection,
        &config,
        "m5-v8-runtime",
        JobIsolation::UidSeparated,
        &mut fixture.cli,
        &mut TargetTipWatch::default(),
    )
    .unwrap();

    assert_eq!(queued_claims(&connection), ["wp9"]);
    let head = thala_store::facts::load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(head.merge_queue.position, Some(0));
    assert!(head.merge_queue.is_head);
}

#[test]
fn m5_v8_doctor_reports_legacy_closed_claim_without_error_prefix() {
    let (_fixture, connection, _facts) = closed_head_fixture();

    let entries = crate::cli::store_doctor_entries(&connection, None).unwrap();
    let matching = entries
        .iter()
        .filter(|entry| entry.claim.as_ref() == Some(&ClaimId::from("m5-v8-a")))
        .collect::<Vec<_>>();
    assert_eq!(matching.len(), 1, "{entries:?}");
    assert_eq!(
        matching[0].kind,
        thala_domain::projection::DoctorKind::MergeQueueClosedClaim
    );
    assert!(
        !matching[0].detail.starts_with("error:"),
        "{}",
        matching[0].detail
    );
    assert!(matching[0].detail.contains("merge queue"));
}
