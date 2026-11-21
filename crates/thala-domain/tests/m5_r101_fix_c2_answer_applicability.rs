//! R101-C2：`decision_for_answer` 拒絕 Approve 也無法前進的耗盡原因；其他 BlockedReason 行為不變。

use thala_domain::decision::{decision_for_answer, AnswerError, AnswerRecord, DecisionKind};
use thala_domain::ids::StageId;
use thala_domain::next_step::{BlockedReason, Question};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn m5_r101_c2_exhausted_reasons_reject_approve_as_not_applicable() {
    let facts = ClaimFactsBuilder::new("claim-r101-c2-domain").build();
    for reason in [
        BlockedReason::RetryExhausted(StageId::from("build")),
        BlockedReason::AdversarialReviewExhausted { rounds: 8 },
    ] {
        assert_eq!(
            decision_for_answer(
                &Question::ResolveBlocked(reason.clone()),
                &AnswerRecord::Approve,
                &facts
            ),
            Err(AnswerError::AnswerNotApplicable),
            "{reason:?}"
        );
    }
}

#[test]
fn m5_r101_c2_other_blocked_reasons_still_resolve() {
    let facts = ClaimFactsBuilder::new("claim-r101-c2-domain").build();
    let kind = decision_for_answer(
        &Question::ResolveBlocked(BlockedReason::NoEligibleAgentModel),
        &AnswerRecord::Approve,
        &facts,
    );
    assert!(
        matches!(kind, Ok(DecisionKind::BlockedResolved { .. })),
        "{kind:?}"
    );
}
