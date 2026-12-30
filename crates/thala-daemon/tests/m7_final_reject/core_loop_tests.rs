use super::m5_wp7_tests::{queue_claim, tick};
use super::tests::m4_fixture_config;
use super::TargetTipWatch;
use thala_domain::closure::Closure;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::ids::{DecisionId, NonEmptyString};
use thala_domain::next_step::Question;
use thala_git::fixture::RepoFixture;
use thala_store::facts::{load_claim_facts, load_derived_view};
use thala_store::write::request_answer;

#[test]
fn m7_final_reject_closes_head_and_advances_queue() {
    let mut fixture = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let first = queue_claim(&mut fixture, &db, "first", &base, b"a\n", true, false);
    let next = queue_claim(&mut fixture, &db, "next", &base, b"b\n", true, false);
    let config = m4_fixture_config(&fixture, &first);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let mut tips = TargetTipWatch::default();
    tick(&db, &config, &mut fixture, &mut tips);
    let view = |claim| load_derived_view(&db, claim).unwrap().unwrap();
    let question = Question::FinalApproval(first.ship_candidates[0].id.clone());
    assert!(view(&first.claim.id).questions.contains(&question));
    assert!(
        load_claim_facts(&db, &first.claim.id)
            .unwrap()
            .merge_queue
            .is_head
    );
    assert!(
        !load_claim_facts(&db, &next.claim.id)
            .unwrap()
            .merge_queue
            .is_head
    );

    let reason = NonEmptyString::new("不核准這次合併").unwrap();
    let request = AnswerRequest {
        claim: first.claim.id.clone(),
        question,
        answer: AnswerRecord::Reject {
            reason: reason.clone(),
        },
        origin: DecisionOrigin::MainAgentCli,
    };
    let id = request_answer(&db, &request).unwrap();
    let pending = request_answer(
        &db,
        &AnswerRequest {
            answer: AnswerRecord::Approve,
            ..request
        },
    )
    .unwrap();
    tick(&db, &config, &mut fixture, &mut tips);

    let outcome = |id: &str| {
        db.query_row(
            "SELECT outcome FROM answer_requests WHERE request_id = ?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    let closed = load_claim_facts(&db, &first.claim.id).unwrap();
    let decided_by = DecisionId::from(format!("answer-{id}"));
    assert_eq!(outcome(&id), "applied");
    assert!(closed.decisions.iter().any(|decision| decision.id == decided_by
        && matches!(&decision.kind, DecisionKind::Reject { reason: stored } if stored == &reason)));
    assert_eq!(
        closed.claim.closure,
        Some(Closure::Reject { reason, decided_by })
    );
    assert_eq!(outcome(&pending), "claim_closed");
    assert_eq!(closed.merge_queue.position, None);
    let terminal = view(&first.claim.id);
    assert!(terminal.closed && terminal.questions.is_empty());
    tick(&db, &config, &mut fixture, &mut TargetTipWatch::default());
    assert!(
        load_claim_facts(&db, &next.claim.id)
            .unwrap()
            .merge_queue
            .is_head
    );
    assert!(view(&next.claim.id)
        .questions
        .contains(&Question::FinalApproval(next.ship_candidates[0].id.clone())));
    assert_eq!(
        fixture.cli.resolve_ref("refs/heads/main").unwrap(),
        Some(base)
    );
}
