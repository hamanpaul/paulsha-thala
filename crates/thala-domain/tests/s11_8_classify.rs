use std::collections::BTreeSet;

use proptest::prelude::*;
use thala_domain::agent::{classify_failure, FailureMarker, HarnessFailureFacts};
use thala_domain::job::{FailureClass, Recovery};

fn facts(exit_code: Option<i32>, markers: &[FailureMarker]) -> HarnessFailureFacts {
    HarnessFailureFacts {
        exit_code,
        timed_out: false,
        killed_without_terminal: false,
        markers: markers.iter().copied().collect::<BTreeSet<_>>(),
    }
}

#[test]
fn s11_8_classify_failure_priority_table() {
    let rows = [
        (
            facts(
                Some(1),
                &[FailureMarker::AuthRequired, FailureMarker::ConfigInvalid],
            ),
            Some(FailureClass::Auth),
        ),
        (
            facts(
                Some(1),
                &[FailureMarker::ConfigInvalid, FailureMarker::SandboxDenied],
            ),
            Some(FailureClass::ExecutorConfig),
        ),
        (
            facts(
                Some(1),
                &[
                    FailureMarker::SandboxDenied,
                    FailureMarker::ModelUnavailable,
                ],
            ),
            Some(FailureClass::Sandbox),
        ),
        (
            facts(Some(1), &[FailureMarker::SandboxDenied]),
            Some(FailureClass::Sandbox),
        ),
        (
            facts(Some(1), &[FailureMarker::ModelUnavailable]),
            Some(FailureClass::ModelUnavailable),
        ),
        (
            facts(Some(1), &[FailureMarker::OptionIgnored]),
            Some(FailureClass::ContractViolation),
        ),
        (
            facts(
                Some(1),
                &[
                    FailureMarker::WeeklyQuotaExhausted,
                    FailureMarker::WeeklyQuotaLow,
                ],
            ),
            Some(FailureClass::WeeklyQuotaExhausted),
        ),
        (
            facts(Some(1), &[FailureMarker::WeeklyQuotaLow]),
            Some(FailureClass::WeeklyQuotaLow),
        ),
        (
            facts(Some(1), &[FailureMarker::FiveHourExhausted]),
            Some(FailureClass::ModelUnavailable),
        ),
        (
            facts(
                Some(1),
                &[FailureMarker::FiveHourExhausted, FailureMarker::RateLimited],
            ),
            Some(FailureClass::ModelUnavailable),
        ),
        (
            facts(Some(1), &[FailureMarker::RateLimited]),
            Some(FailureClass::RateLimited),
        ),
        (
            facts(
                Some(1),
                &[
                    FailureMarker::RateLimited,
                    FailureMarker::CapacityUnavailable,
                ],
            ),
            Some(FailureClass::RateLimited),
        ),
        (
            facts(Some(1), &[FailureMarker::CapacityUnavailable]),
            Some(FailureClass::Capacity),
        ),
        (
            facts(
                Some(1),
                &[
                    FailureMarker::CapacityUnavailable,
                    FailureMarker::OutputUnparseable,
                ],
            ),
            Some(FailureClass::Capacity),
        ),
        (
            facts(Some(1), &[FailureMarker::OutputUnparseable]),
            Some(FailureClass::OutputInvalid),
        ),
        (facts(Some(1), &[]), Some(FailureClass::Unknown)),
        (facts(Some(0), &[]), None),
    ];
    for (input, expected) in rows {
        assert_eq!(classify_failure(&input), expected);
    }
}

#[test]
fn classify_failure_timeout_precedes_markers_and_crash() {
    let mut input = facts(Some(1), &[FailureMarker::AuthRequired]);
    input.timed_out = true;
    input.killed_without_terminal = true;
    assert_eq!(classify_failure(&input), Some(FailureClass::Timeout));

    input.timed_out = false;
    assert_eq!(classify_failure(&input), Some(FailureClass::ProcessCrash));
}

proptest::proptest! {
    #[test]
    fn s11_8_classifier_table_covers_every_marker(
        marker_index in 0usize..11,
        timed_out in proptest::bool::ANY,
        killed_without_terminal in proptest::bool::ANY,
    ) {
        let rows = [
            (FailureMarker::RateLimited, FailureClass::RateLimited),
            (FailureMarker::WeeklyQuotaLow, FailureClass::WeeklyQuotaLow),
            (FailureMarker::WeeklyQuotaExhausted, FailureClass::WeeklyQuotaExhausted),
            (FailureMarker::FiveHourExhausted, FailureClass::ModelUnavailable),
            (FailureMarker::CapacityUnavailable, FailureClass::Capacity),
            (FailureMarker::AuthRequired, FailureClass::Auth),
            (FailureMarker::SandboxDenied, FailureClass::Sandbox),
            (FailureMarker::ConfigInvalid, FailureClass::ExecutorConfig),
            (FailureMarker::ModelUnavailable, FailureClass::ModelUnavailable),
            (FailureMarker::OptionIgnored, FailureClass::ContractViolation),
            (FailureMarker::OutputUnparseable, FailureClass::OutputInvalid),
        ];
        let (marker, class) = rows[marker_index];
        let input = HarnessFailureFacts {
            exit_code: Some(3),
            timed_out,
            killed_without_terminal,
            markers: BTreeSet::from([marker]),
        };
        let expected = if timed_out {
            FailureClass::Timeout
        } else if killed_without_terminal {
            FailureClass::ProcessCrash
        } else {
            class
        };
        prop_assert_eq!(classify_failure(&input), Some(expected));
    }
}

#[test]
fn s11_8_unknown_nonzero_exit_is_semantic_not_reassign() {
    let unknown = classify_failure(&facts(Some(3), &[])).unwrap();
    assert_eq!(unknown, FailureClass::Unknown);
    assert_eq!(unknown.recovery(), Recovery::Semantic);
}
