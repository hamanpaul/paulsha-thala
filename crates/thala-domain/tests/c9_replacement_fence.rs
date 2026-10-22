//! §13.4 WP13: the C9 replacement fence is a pure state machine with no ClaimFacts path, so
//! assert_both_paths is not applicable to these fixtures.

use std::collections::BTreeSet;

use proptest::prelude::*;
use thala_domain::replacement_fence::{
    fence_apply, DeleteRefusal, FenceEvent, FenceOutcome, FenceState, ReplacementFence,
};

fn apply(fence: &ReplacementFence, event: FenceEvent) -> (ReplacementFence, FenceOutcome) {
    fence_apply(fence, &event)
}

fn established_fence() -> ReplacementFence {
    let (scanned, _) = apply(&ReplacementFence::default(), FenceEvent::AuthorityScan);
    apply(&scanned, FenceEvent::Establish).0
}

#[test]
fn c9_r1_create_before_fence_seen_by_second_scan() {
    let (scanned, _) = apply(&ReplacementFence::default(), FenceEvent::AuthorityScan);
    let (created, outcome) = apply(
        &scanned,
        FenceEvent::LegacyCreateClaim {
            id: "legacy-x".into(),
            by: "legacy-writer".into(),
        },
    );
    assert_eq!(outcome, FenceOutcome::CreateAccepted);
    let established = apply(&created, FenceEvent::Establish).0;
    let (rescanned, outcome) = apply(&established, FenceEvent::AuthorityScan);
    assert_eq!(
        outcome,
        FenceOutcome::Stop {
            non_terminal: vec!["legacy-x".into()],
            attempts: 0,
            git_ops: 0,
            writers: Vec::new(),
        }
    );
    assert_eq!(
        apply(&rescanned, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteRefused(DeleteRefusal::NonTerminalClaims)
    );
}

#[test]
fn c9_r1_create_after_fence_fails_closed() {
    let (scanned, _) = apply(&ReplacementFence::default(), FenceEvent::AuthorityScan);
    let (with_existing, outcome) = apply(
        &scanned,
        FenceEvent::LegacyCreateClaim {
            id: "legacy-existing".into(),
            by: "legacy-writer".into(),
        },
    );
    assert_eq!(outcome, FenceOutcome::CreateAccepted);
    let fence = apply(&with_existing, FenceEvent::Establish).0;
    let legacy_claims_before = fence.legacy_claims.clone();
    let (after_rejected_create, outcome) = apply(
        &fence,
        FenceEvent::LegacyCreateClaim {
            id: "legacy-late".into(),
            by: "legacy-writer".into(),
        },
    );
    assert_eq!(outcome, FenceOutcome::CreateRejected);
    assert_eq!(after_rejected_create.legacy_claims, legacy_claims_before);
}

#[test]
fn c9_r2_writer_blocked_and_no_delete_while_alive() {
    let established = established_fence();
    let (after_write, write_outcome) = apply(
        &established,
        FenceEvent::WriterWrite {
            writer: "writer-a".into(),
        },
    );
    assert_eq!(write_outcome, FenceOutcome::WriteRejected);
    let (restarted, restart_outcome) = apply(
        &after_write,
        FenceEvent::WriterRestart {
            writer: "writer-a".into(),
        },
    );
    assert_eq!(restart_outcome, FenceOutcome::WriteRejected);
    assert_eq!(
        apply(&restarted, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteRefused(DeleteRefusal::WritersAlive)
    );
}

#[test]
fn c9_delete_requires_post_shutdown_scan() {
    let established = established_fence();
    let stopped = apply(&established, FenceEvent::StopLegacy).0;
    assert_eq!(
        apply(&stopped, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
    );

    let (scanned, outcome) = apply(&stopped, FenceEvent::AuthorityScan);
    assert_eq!(outcome, FenceOutcome::Scanned { clean: true });
    assert_eq!(
        apply(&scanned, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteAllowed
    );

    let (restarted, outcome) = apply(
        &scanned,
        FenceEvent::WriterRestart {
            writer: "writer-a".into(),
        },
    );
    assert_eq!(outcome, FenceOutcome::WriteRejected);
    let stopped_writer = apply(
        &restarted,
        FenceEvent::WriterStopped {
            writer: "writer-a".into(),
        },
    )
    .0;
    assert_eq!(
        apply(&stopped_writer, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
    );

    assert_eq!(
        apply(&established, FenceEvent::RequestDestructiveDelete).1,
        FenceOutcome::DeleteRefused(DeleteRefusal::LegacyNotStopped)
    );
}

#[test]
fn c9_pre_establish_writer_write_blocks_delete_until_stopped() {
    let initial = ReplacementFence::default();
    let events_refused = [
        FenceEvent::StopLegacy,
        FenceEvent::AuthorityScan,
        FenceEvent::WriterWrite {
            writer: "writer-a".into(),
        },
        FenceEvent::Establish,
        FenceEvent::RequestDestructiveDelete,
    ];
    let mut state = initial.clone();
    let mut last_outcome = None;
    for event in &events_refused {
        let (next, outcome) = fence_apply(&state, event);
        state = next;
        last_outcome = Some(outcome);
    }
    assert_eq!(
        last_outcome,
        Some(FenceOutcome::DeleteRefused(DeleteRefusal::WritersAlive))
    );
    // Exercise the property oracle with the same fixed counterexample. A clean
    // scan before this pre-fence write cannot authorize deleting a live writer.
    assert!(!delete_allowed_by_sequence(&initial, &events_refused[..4]));

    let (next, stopped_outcome) = fence_apply(
        &state,
        &FenceEvent::WriterStopped {
            writer: "writer-a".into(),
        },
    );
    assert_eq!(stopped_outcome, FenceOutcome::Stopped);
    let (_next, delete_outcome) = fence_apply(&next, &FenceEvent::RequestDestructiveDelete);
    assert_eq!(delete_outcome, FenceOutcome::DeleteAllowed);
    let mut settled = events_refused[..4].to_vec();
    settled.push(FenceEvent::WriterStopped {
        writer: "writer-a".into(),
    });
    assert!(delete_allowed_by_sequence(&initial, &settled));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../proptest-regressions/c9_bounded_model_check.txt"
                ),
            ),
        )),
        ..ProptestConfig::default()
    })]

    #[test]
    fn c9_bounded_model_check(
        event_codes in prop::collection::vec(0u8..13, 0..=10),
        pending_attempts in 0u32..=2,
        unreconciled_git_ops in 0u32..=2
    ) {
        let alphabet = event_alphabet();
        let events = event_codes
            .into_iter()
            .map(|code| alphabet[usize::from(code)].clone())
            .collect::<Vec<_>>();
        prop_assert!(events.len() <= 10);

        let initial = ReplacementFence {
            pending_attempts,
            unreconciled_git_ops,
            ..ReplacementFence::default()
        };
        let mut state = initial.clone();
        let mut history = Vec::new();
        let mut scan_outcomes = Vec::new();

        for event in &events {
            let old_claim_ids = state.legacy_claims.keys().cloned().collect::<BTreeSet<_>>();
            let (next, outcome) = fence_apply(&state, event);
            let new_claim_ids = next.legacy_claims.keys().cloned().collect::<BTreeSet<_>>();
            prop_assert!(old_claim_ids.is_subset(&new_claim_ids));
            if state.state == FenceState::Established
                && matches!(event, FenceEvent::LegacyCreateClaim { .. })
            {
                prop_assert_eq!(&outcome, &FenceOutcome::CreateRejected);
                prop_assert_eq!(new_claim_ids, old_claim_ids);
            }

            if matches!(event, FenceEvent::RequestDestructiveDelete) {
                let expected = delete_allowed_by_sequence(&initial, &history);
                prop_assert_eq!(outcome == FenceOutcome::DeleteAllowed, expected);
                let monitored = monitor_state(&initial, &history);
                let blocked = !monitored.live_writers.is_empty()
                    || !monitored.legacy_claims.is_empty()
                    || monitored.pending_attempts > 0
                    || monitored.unreconciled_git_ops > 0;
                if blocked {
                    prop_assert!(matches!(outcome, FenceOutcome::DeleteRefused(_)));
                }
            }
            if matches!(event, FenceEvent::AuthorityScan) {
                scan_outcomes.push((history.len(), outcome.clone()));
            }
            history.push(event.clone());
            state = next;
        }

        let first_establish = history
            .iter()
            .position(|event| matches!(event, FenceEvent::Establish));
        if let Some(establish_index) = first_establish {
            for (create_index, event) in history.iter().enumerate() {
                let FenceEvent::LegacyCreateClaim { id, .. } = event else {
                    continue;
                };
                if create_index >= establish_index {
                    continue;
                }
                if let Some((scan_index, scan_outcome)) = scan_outcomes
                    .iter()
                    .find(|(scan_index, _)| *scan_index > establish_index)
                {
                    let FenceOutcome::Stop { non_terminal, .. } = scan_outcome else {
                        prop_assert!(false, "post-establish scan failed to report a legacy claim");
                        continue;
                    };
                    let expected_non_terminal =
                        monitor_state(&initial, &history[..=*scan_index]).legacy_claims;
                    prop_assert!(expected_non_terminal.contains(id));
                    prop_assert_eq!(
                        non_terminal,
                        &expected_non_terminal.into_iter().collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}

fn event_alphabet() -> [FenceEvent; 13] {
    [
        FenceEvent::AuthorityScan,
        FenceEvent::LegacyCreateClaim {
            id: "legacy-a".into(),
            by: "writer-a".into(),
        },
        FenceEvent::LegacyCreateClaim {
            id: "legacy-b".into(),
            by: "writer-b".into(),
        },
        FenceEvent::Establish,
        FenceEvent::StopLegacy,
        FenceEvent::WriterWrite {
            writer: "writer-a".into(),
        },
        FenceEvent::WriterRestart {
            writer: "writer-a".into(),
        },
        FenceEvent::WriterRestart {
            writer: "writer-b".into(),
        },
        FenceEvent::WriterStopped {
            writer: "writer-a".into(),
        },
        FenceEvent::WriterStopped {
            writer: "writer-b".into(),
        },
        FenceEvent::AttemptSettled,
        FenceEvent::GitOpReconciled,
        FenceEvent::RequestDestructiveDelete,
    ]
}

fn delete_allowed_by_sequence(initial: &ReplacementFence, events: &[FenceEvent]) -> bool {
    let current_state = monitor_state(initial, events);
    let currently_clean = current_state.legacy_claims.is_empty()
        && current_state.pending_attempts == 0
        && current_state.unreconciled_git_ops == 0
        && current_state.live_writers.is_empty();
    if !currently_clean {
        return false;
    }
    if !events
        .iter()
        .any(|event| matches!(event, FenceEvent::Establish))
    {
        return false;
    }
    let Some(last_stop) = events
        .iter()
        .rposition(|event| matches!(event, FenceEvent::StopLegacy))
    else {
        return false;
    };

    events
        .iter()
        .enumerate()
        .skip(last_stop + 1)
        .filter(|(_, event)| matches!(event, FenceEvent::AuthorityScan))
        .any(|(scan_index, _)| {
            let state_at_scan = monitor_state(initial, &events[..=scan_index]);
            let clean_at_scan = state_at_scan.legacy_claims.is_empty()
                && state_at_scan.pending_attempts == 0
                && state_at_scan.unreconciled_git_ops == 0
                && state_at_scan.live_writers.is_empty();
            let no_later_writer_restart_or_legacy_create =
                !events[scan_index + 1..].iter().any(|event| {
                    matches!(
                        event,
                        FenceEvent::WriterRestart { .. } | FenceEvent::LegacyCreateClaim { .. }
                    )
                });
            clean_at_scan && no_later_writer_restart_or_legacy_create
        })
}

#[derive(Default)]
struct SequenceMonitor {
    established: bool,
    legacy_claims: BTreeSet<String>,
    pending_attempts: u32,
    unreconciled_git_ops: u32,
    live_writers: BTreeSet<String>,
}

fn monitor_state(initial: &ReplacementFence, events: &[FenceEvent]) -> SequenceMonitor {
    let mut state = SequenceMonitor {
        pending_attempts: initial.pending_attempts,
        unreconciled_git_ops: initial.unreconciled_git_ops,
        legacy_claims: initial.legacy_claims.keys().cloned().collect(),
        live_writers: initial.live_writers.clone(),
        ..SequenceMonitor::default()
    };
    for event in events {
        match event {
            FenceEvent::LegacyCreateClaim { id, .. } if !state.established => {
                state.legacy_claims.insert(id.clone());
            }
            FenceEvent::Establish => state.established = true,
            FenceEvent::WriterWrite { writer } if !state.established => {
                state.live_writers.insert(writer.clone());
            }
            FenceEvent::WriterRestart { writer } => {
                state.live_writers.insert(writer.clone());
            }
            FenceEvent::WriterStopped { writer } => {
                state.live_writers.remove(writer);
            }
            FenceEvent::AttemptSettled => {
                state.pending_attempts = state.pending_attempts.saturating_sub(1);
            }
            FenceEvent::GitOpReconciled => {
                state.unreconciled_git_ops = state.unreconciled_git_ops.saturating_sub(1);
            }
            FenceEvent::AuthorityScan
            | FenceEvent::LegacyCreateClaim { .. }
            | FenceEvent::WriterWrite { .. }
            | FenceEvent::StopLegacy
            | FenceEvent::RequestDestructiveDelete => {}
        }
    }
    state
}
