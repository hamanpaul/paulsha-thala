use std::collections::BTreeSet;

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
    let (fence, outcome) = apply(
        &established_fence(),
        FenceEvent::LegacyCreateClaim {
            id: "legacy-late".into(),
            by: "legacy-writer".into(),
        },
    );
    assert_eq!(outcome, FenceOutcome::CreateRejected);
    assert!(!fence.legacy_claims.contains_key("legacy-late"));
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
fn c9_bounded_model_check() {
    // Enumerate every transition over a finite representative event alphabet for ten steps.
    // Two claim and writer identities cover set membership and repeated-event behavior without
    // allowing unbounded strings to make the state space infinite.
    let events = [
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
    ];
    let mut frontier = vec![(ReplacementFence::default(), Vec::<FenceEvent>::new())];
    let mut visited = BTreeSet::from([
        serde_json::to_string(&ReplacementFence::default()).expect("initial state serializes")
    ]);

    for _depth in 0..10 {
        let mut next_frontier = Vec::new();
        for (fence, history) in frontier {
            for event in &events {
                let previous_claims: BTreeSet<_> = fence.legacy_claims.keys().cloned().collect();
                let (next, outcome) = fence_apply(&fence, event);
                let next_claims: BTreeSet<_> = next.legacy_claims.keys().cloned().collect();
                assert!(
                    previous_claims.is_subset(&next_claims),
                    "legacy claim keys must be monotone: {history:?} + {event:?}"
                );

                if matches!(event, FenceEvent::RequestDestructiveDelete) {
                    let blocked = !fence.live_writers.is_empty()
                        || fence.legacy_claims.values().any(|terminal| !terminal)
                        || fence.pending_attempts > 0
                        || fence.unreconciled_git_ops > 0;
                    if blocked {
                        assert!(
                            matches!(outcome, FenceOutcome::DeleteRefused(_)),
                            "delete crossed an active authority: {history:?}"
                        );
                    }
                    let authorized = fence.state == FenceState::Established
                        && fence.legacy_stopped
                        && fence.clean_scan_after_stop
                        && !blocked;
                    assert_eq!(
                        outcome == FenceOutcome::DeleteAllowed,
                        authorized,
                        "delete authorization disagreed with fence state: {history:?}"
                    );
                    if outcome == FenceOutcome::DeleteAllowed {
                        assert!(has_clean_scan_after_last_stop(&history));
                    }
                }

                if let FenceEvent::AuthorityScan = event {
                    if next.state == FenceState::Established
                        && !next.legacy_stopped
                        && next.legacy_claims.values().any(|terminal| !terminal)
                    {
                        let FenceOutcome::Stop { non_terminal, .. } = &outcome else {
                            panic!("the second scan must report open legacy claims: {history:?}");
                        };
                        assert_eq!(
                            non_terminal,
                            &next
                                .legacy_claims
                                .iter()
                                .filter_map(|(id, terminal)| (!terminal).then_some(id.clone()))
                                .collect::<Vec<_>>()
                        );
                    }
                }

                let mut next_history = history.clone();
                next_history.push(event.clone());
                let encoded = serde_json::to_string(&next).expect("fence state serializes");
                if visited.insert(encoded) {
                    next_frontier.push((next, next_history));
                }
            }
        }
        frontier = next_frontier;
        if frontier.is_empty() {
            break;
        }
    }
}

fn has_clean_scan_after_last_stop(events: &[FenceEvent]) -> bool {
    let Some(stop) = events
        .iter()
        .rposition(|event| matches!(event, FenceEvent::StopLegacy))
    else {
        return false;
    };
    let Some(scan) = events[stop + 1..]
        .iter()
        .rposition(|event| matches!(event, FenceEvent::AuthorityScan))
        .map(|index| stop + 1 + index)
    else {
        return false;
    };
    let mut fence = ReplacementFence::default();
    let mut scan_was_clean = false;
    for (index, event) in events.iter().enumerate() {
        let (next, outcome) = fence_apply(&fence, event);
        fence = next;
        if index == scan {
            scan_was_clean = outcome == FenceOutcome::Scanned { clean: true };
        }
    }
    scan_was_clean
        && !events[scan + 1..].iter().any(|event| {
            matches!(
                event,
                FenceEvent::WriterRestart { .. } | FenceEvent::LegacyCreateClaim { .. }
            )
        })
}
