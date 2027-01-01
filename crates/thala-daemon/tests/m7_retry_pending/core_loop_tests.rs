//! 重試用完後的等待與接續（#36、#60）。推導規則在 `thala-domain` 的 `m7_retry_pending`。
use super::m5_wp7_tests::{queue_claim, queue_claim_files_with_resync_and_configure, tick};
use super::tests::m4_fixture_config;
use super::TargetTipWatch;
use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionKind, DecisionOrigin};
use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{ClaimId, CommitId, StageId};
use thala_domain::next_step::{BlockedReason, Question};
use thala_domain::retry::RetryAnswerRecord;
use thala_git::fixture::RepoFixture;
use thala_store::connection::Connection;
use thala_store::facts::{load_claim_facts, load_derived_view};
use thala_store::write::request_answer;

fn outcome(db: &Connection, id: &str) -> String {
    db.query_row(
        "SELECT outcome FROM answer_requests WHERE request_id = ?1",
        [id],
        |row| row.get(0),
    )
    .unwrap()
}

/// 已排入合併佇列，但 gate 失敗、需要重新建置的 claim。
pub(super) fn failed_gate_claim(
    fixture: &mut RepoFixture,
    db: &Connection,
    base: &CommitId,
    retry_limit: u32,
) -> ClaimFacts {
    queue_claim_files_with_resync_and_configure(
        fixture,
        db,
        "first",
        base,
        &[("first.txt", b"a\n")],
        true,
        false,
        false,
        |facts| {
            facts.authorization.retry_limit = retry_limit;
            facts
                .evidence
                .iter_mut()
                .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
                .unwrap()
                .verdict = EvidenceVerdict::Fail {
                findings: vec![Finding {
                    id: "unit failed".into(),
                    disposition: FindingDisposition::Repair,
                }],
            };
        },
    )
}

#[test]
fn waiting_claim_lets_the_next_one_merge_and_resumes_after_the_decision() {
    let mut fixture = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    // 第一張已排在合併首位，但 gate 失敗後沒有重試次數可用。
    let first = failed_gate_claim(&mut fixture, &db, &base, 0);
    let next = queue_claim(&mut fixture, &db, "next", &base, b"b\n", true, false);
    let config = m4_fixture_config(&fixture, &first);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let position = |claim: &ClaimId| load_claim_facts(&db, claim).unwrap().merge_queue.position;
    assert_eq!(position(&first.claim.id), Some(0));

    let mut tips = TargetTipWatch::default();
    tick(&db, &config, &mut fixture, &mut tips);
    let question = Question::ResolveBlocked(BlockedReason::RetryExhausted(StageId::from("build")));
    let view = load_derived_view(&db, &first.claim.id).unwrap().unwrap();
    assert_eq!(view.questions, vec![question.clone()]);
    assert!(view.rendered.actions.join(" ").contains("待處理"));
    assert_eq!(position(&first.claim.id), None);
    assert_eq!(position(&next.claim.id), Some(0));
    let ready = |claim: &ClaimId| {
        load_claim_facts(&db, claim)
            .unwrap()
            .jobs
            .iter()
            .filter(|job| job.stage == StageId::from("build") && job.current)
            .count()
    };
    let before = ready(&first.claim.id);

    let ask = |answer| {
        request_answer(
            &db,
            &AnswerRequest {
                claim: first.claim.id.clone(),
                question: question.clone(),
                answer,
                origin: DecisionOrigin::MainAgentCli,
            },
        )
        .unwrap()
    };
    let approve = ask(AnswerRecord::Approve);
    tick(&db, &config, &mut fixture, &mut tips);
    assert_eq!(outcome(&db, &approve), "answer_not_applicable");
    assert_eq!(ready(&first.claim.id), before);

    let retry = ask(AnswerRecord::Retry(RetryAnswerRecord {
        additional: 1,
        agent_model: None,
    }));
    tick(&db, &config, &mut fixture, &mut tips);
    assert_eq!(outcome(&db, &retry), "applied");
    let facts = load_claim_facts(&db, &first.claim.id).unwrap();
    assert!(facts.decisions.iter().any(|decision| matches!(
        &decision.kind,
        DecisionKind::BlockedResolved { reason_resolved } if reason_resolved.starts_with("retry_granted:")
    )));
    tick(&db, &config, &mut fixture, &mut tips);
    let view = load_derived_view(&db, &first.claim.id).unwrap().unwrap();
    assert!(!view.questions.contains(&question), "{:?}", view.rendered);
}

#[test]
fn reserved_job_is_released_when_the_stage_starts_waiting() {
    let mut fixture = RepoFixture::init(false);
    let db = thala_store::connection::open_fixture_in_memory().unwrap();
    let base = fixture.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
    let claim = failed_gate_claim(&mut fixture, &db, &base, 1);
    let config = m4_fixture_config(&fixture, &claim);
    std::fs::create_dir_all(&config.paths.skills_root).unwrap();
    std::fs::create_dir_all(&config.paths.skill_cache_root).unwrap();
    let reserved = || {
        db.query_row(
            "SELECT count(*) FROM jobs WHERE claim_id = ?1 AND state = 'ready' AND is_current = 1",
            [claim.claim.id.as_ref()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    let held = || {
        db.query_row(
            "SELECT count(*) FROM subscription_reservations JOIN jobs USING (job_id, attempt)
             WHERE claim_id = ?1 AND released_seq IS NULL",
            [claim.claim.id.as_ref()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    let mut tips = TargetTipWatch::default();
    tick(&db, &config, &mut fixture, &mut tips);
    assert_eq!(reserved(), 1);
    assert_eq!(held(), 1);

    // 啟動前收緊上限，這個 stage 改為等待決定。
    let mut authorization = load_claim_facts(&db, &claim.claim.id)
        .unwrap()
        .authorization;
    authorization.version += 1;
    authorization.retry_limit = 0;
    thala_store::write::insert_authorization_version(
        &db,
        &claim.claim.id,
        authorization.version,
        &authorization,
    )
    .unwrap();
    tick(&db, &config, &mut fixture, &mut tips);
    let view = load_derived_view(&db, &claim.claim.id).unwrap().unwrap();
    assert!(
        view.rendered.actions.join(" ").contains("待處理"),
        "{:?}",
        view.rendered
    );
    assert_eq!(reserved(), 0);
    assert_eq!(held(), 0);
}
