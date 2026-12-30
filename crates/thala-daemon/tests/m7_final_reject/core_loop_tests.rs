use super::m5_wp7_tests::{queue_claim, tick};
use super::tests::m4_fixture_config;
use super::TargetTipWatch;
use thala_domain::closure::Closure;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::ids::{DecisionId, NonEmptyString};
use thala_domain::next_step::Question;
use thala_git::fixture::RepoFixture;
use thala_store::connection::{open_path, Connection};
use thala_store::facts::{load_claim_facts, load_derived_view, load_pending_answer_requests};
use thala_store::write::request_answer;

fn outcome(db: &Connection, id: &str) -> String {
    db.query_row(
        "SELECT outcome FROM answer_requests WHERE request_id = ?1",
        [id],
        |row| row.get(0),
    )
    .unwrap()
}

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

    let closed = load_claim_facts(&db, &first.claim.id).unwrap();
    let decided_by = DecisionId::from(format!("answer-{id}"));
    assert_eq!(outcome(&db, &id), "applied");
    assert!(closed.decisions.iter().any(|decision| decision.id == decided_by
        && matches!(&decision.kind, DecisionKind::Reject { reason: stored } if stored == &reason)));
    assert_eq!(
        closed.claim.closure,
        Some(Closure::Reject { reason, decided_by })
    );
    assert_eq!(outcome(&db, &pending), "claim_closed");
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

#[test]
fn m7_final_approval_cannot_be_overridden_by_a_queued_reject() {
    let mut fixture = RepoFixture::init(false);
    let path = fixture.dir.path().join("answers.sqlite");
    let db = open_path(&path).unwrap();
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let first = queue_claim(&mut fixture, &db, "first", &base, b"a\n", true, false);
    let config = m4_fixture_config(&fixture, &first);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let mut tips = TargetTipWatch::default();
    tick(&db, &config, &mut fixture, &mut tips);
    let claim = &first.claim.id;
    let question = Question::FinalApproval(first.ship_candidates[0].id.clone());
    let view = load_derived_view(&db, claim).unwrap().unwrap();
    assert!(view.questions.contains(&question));

    let request = AnswerRequest {
        claim: claim.clone(),
        question,
        answer: AnswerRecord::Approve,
        origin: DecisionOrigin::MainAgentCli,
    };
    let approved = request_answer(&db, &request).unwrap();
    let rejected = request_answer(
        &db,
        &AnswerRequest {
            answer: AnswerRecord::Reject {
                reason: NonEmptyString::new("較晚送達的拒絕").unwrap(),
            },
            ..request
        },
    )
    .unwrap();
    tick(&db, &config, &mut fixture, &mut tips);
    let facts = load_claim_facts(&db, claim).unwrap();
    assert!(facts.claim.closure.is_none(), "{:?}", facts.claim.closure);
    assert!(facts.merge_queue.is_head);
    assert!(facts.decisions.iter().any(|decision| {
        decision.id == DecisionId::from(format!("answer-{approved}"))
            && matches!(decision.kind, DecisionKind::FinalApproval(_))
    }));

    assert_eq!(outcome(&db, &approved), "applied");
    assert_eq!(outcome(&db, &rejected), "question_not_open");
    assert!(load_pending_answer_requests(&db, claim).unwrap().is_empty());

    // 重啟後下一輪沿用核准合併，不可再次套用舊拒絕。
    drop(db);
    let db = open_path(&path).unwrap();
    tick(&db, &config, &mut fixture, &mut TargetTipWatch::default());
    let facts = load_claim_facts(&db, claim).unwrap();
    assert!(!matches!(facts.claim.closure, Some(Closure::Reject { .. })));
    assert!(!facts
        .decisions
        .iter()
        .any(|decision| { decision.id == DecisionId::from(format!("answer-{rejected}")) }));
    assert_eq!(outcome(&db, &approved), "applied");
    assert_eq!(outcome(&db, &rejected), "question_not_open");
    assert_ne!(
        fixture.cli.resolve_ref("refs/heads/main").unwrap(),
        Some(base)
    );
}
