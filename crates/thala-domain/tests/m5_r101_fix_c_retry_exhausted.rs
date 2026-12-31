//! R101-C（F9）：`Blocked(RetryExhausted)` 時不得提出回答 Approve 也無效的 `ResolveBlocked` 問題。
//!
//! 彩排 cohort #7：build 重試耗盡後投影顯示「請主 agent 處理阻塞」，主 agent 回答 Approve 寫入
//! `BlockedResolved`，但推導不讀它（重試數只增不減），同一個問題再出現，每回答一次還多一筆介入。
//! 修正：投影不再把這個問題列入 `questions`，渲染文字改為明確的下一步（撤回，或 owner 提交新版授權）。
//! 2026-12-31 owner 決定（#36、#60）：重試用完改為待處理，提供再給幾次、換模型與撤回，因此重新列出問題。
//! 其他 BlockedReason 的問題行為不變。

use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::StageId;
use thala_domain::next_step::{
    derive_next_step, BlockedReason, Derivation, NextAction, NextStep, Question,
};
use thala_domain::ports::DeterministicFallback;
use thala_domain::projection::derived_view_for;
use thala_testkit::builders::{facts_git_for_test, ClaimFactsBuilder};

fn exhausted_step() -> (ClaimFacts, NextStep) {
    let mut facts = ClaimFactsBuilder::new("claim-r101-c")
        .accepted_candidate("tree-r101-c", "T0")
        .build();
    let unit = facts
        .evidence
        .iter_mut()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }))
        .expect("fixture has unit gate evidence");
    unit.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "unit failed".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    facts.authorization.retry_limit = 0;
    facts.blocked_deadline_passed = true;
    let git = facts_git_for_test(&facts);
    let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback) else {
        panic!("claim must stay open");
    };
    (facts, step)
}

fn is_retry_exhausted_ask(question: &Question) -> bool {
    matches!(
        question,
        Question::ResolveBlocked(BlockedReason::RetryExhausted(_))
    )
}

#[test]
fn m5_r101_c_retry_exhausted_offers_a_decision_with_effective_options() {
    let (facts, step) = exhausted_step();
    // 前提：推導本身仍 Blocked(RetryExhausted)（M1 行為不變），且截止後仍帶 ResolveBlocked 動作。
    assert!(step.actions().iter().any(|action| matches!(
        action,
        NextAction::Blocked { reason: BlockedReason::RetryExhausted(stage) }
            if stage == &StageId::from("build")
    )));
    assert!(step
        .actions()
        .iter()
        .any(|action| matches!(action, NextAction::AskMainAgent(q) if is_retry_exhausted_ask(q))));

    let view = derived_view_for(&step, &facts, &facts.workflow, 10);
    // #36、#60：有「再給幾次」與「換模型」可選之後，這個問題重新列出。只有核准仍不接受。
    assert_eq!(
        view.questions
            .iter()
            .filter(|question| is_retry_exhausted_ask(question))
            .count(),
        1,
        "{:?}",
        view.questions
    );
    assert_eq!(
        thala_domain::decision::decision_for_answer(
            &view.questions[0],
            &thala_domain::decision::AnswerRecord::Approve,
            &facts
        ),
        Err(thala_domain::decision::AnswerError::AnswerNotApplicable)
    );
    let rendered = view.rendered.actions.join(" | ");
    assert!(!rendered.contains("請主 agent 處理阻塞"), "{rendered}");
    assert!(rendered.contains("待處理"), "{rendered}");
    assert!(rendered.contains("再給幾次或換模型"), "{rendered}");
    assert!(rendered.contains("thala cancel"), "{rendered}");
    assert!(
        rendered.contains("thala submit --revise-authorization"),
        "{rendered}"
    );
    assert!(rendered.contains("build"), "{rendered}");
}

#[test]
fn m5_r101_c_other_blocked_questions_are_still_offered() {
    let (facts, mut step) = exhausted_step();
    for reason in [
        BlockedReason::NoEligibleAgentModel,
        BlockedReason::InputManifestUnavailable,
    ] {
        step = NextStep::new(
            NextAction::Blocked {
                reason: reason.clone(),
            },
            vec![NextAction::AskMainAgent(Question::ResolveBlocked(
                reason.clone(),
            ))],
            Vec::new(),
            step.trace.clone(),
        );
        let view = derived_view_for(&step, &facts, &facts.workflow, 10);
        assert_eq!(
            view.questions,
            vec![Question::ResolveBlocked(reason.clone())],
            "{reason:?}"
        );
        assert!(
            view.rendered
                .actions
                .iter()
                .any(|label| label.contains("請主 agent 處理阻塞")),
            "{:?}",
            view.rendered.actions
        );
    }
}

#[test]
fn m5_r101_c_adversarial_review_exhausted_projects_no_approvable_question() {
    let (facts, step) = exhausted_step();
    let reason = BlockedReason::AdversarialReviewExhausted { rounds: 8 };
    let step = NextStep::new(
        NextAction::Blocked {
            reason: reason.clone(),
        },
        vec![NextAction::AskMainAgent(Question::ResolveBlocked(reason))],
        Vec::new(),
        step.trace.clone(),
    );
    let view = derived_view_for(&step, &facts, &facts.workflow, 10);
    assert!(view.questions.is_empty(), "{:?}", view.questions);
    let rendered = view.rendered.actions.join(" | ");
    assert!(!rendered.contains("請主 agent 處理阻塞"), "{rendered}");
    assert!(rendered.contains("8 輪上限"), "{rendered}");
    assert!(rendered.contains("thala cancel"), "{rendered}");
    assert!(
        rendered.contains("--revise-authorization")
            && rendered.contains("adversarial_review_limit"),
        "{rendered}"
    );
}
