use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceState {
    #[default]
    NotEstablished,
    Established,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplacementFence {
    pub state: FenceState,
    pub legacy_stopped: bool,
    pub clean_scan_after_stop: bool,
    pub legacy_claims: BTreeMap<String, bool>,
    pub pending_attempts: u32,
    pub unreconciled_git_ops: u32,
    pub live_writers: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceEvent {
    AuthorityScan,
    LegacyCreateClaim { id: String, by: String },
    Establish,
    StopLegacy,
    WriterWrite { writer: String },
    WriterRestart { writer: String },
    WriterStopped { writer: String },
    AttemptSettled,
    GitOpReconciled,
    RequestDestructiveDelete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceOutcome {
    Scanned {
        clean: bool,
    },
    Stop {
        non_terminal: Vec<String>,
        attempts: u32,
        git_ops: u32,
        writers: Vec<String>,
    },
    CreateAccepted,
    CreateRejected,
    WriteRejected,
    Stopped,
    DeleteAllowed,
    DeleteRefused(DeleteRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteRefusal {
    FenceNotEstablished,
    LegacyNotStopped,
    NoScanAfterStop,
    NonTerminalClaims,
    AttemptsPending,
    GitOpsUnreconciled,
    WritersAlive,
}

pub fn fence_apply(
    fence: &ReplacementFence,
    event: &FenceEvent,
) -> (ReplacementFence, FenceOutcome) {
    let mut next = fence.clone();
    let outcome = match event {
        FenceEvent::AuthorityScan => {
            let clean = is_clean(&next);
            next.clean_scan_after_stop = next.legacy_stopped && clean;
            let unresolved_authority = next.legacy_claims.values().any(|terminal| !terminal)
                || next.pending_attempts > 0
                || next.unreconciled_git_ops > 0
                || !next.live_writers.is_empty();
            if next.state == FenceState::Established
                && (!next.legacy_stopped || unresolved_authority)
            {
                stop_outcome(&next)
            } else {
                FenceOutcome::Scanned { clean }
            }
        }
        FenceEvent::LegacyCreateClaim { id, by: _ } => {
            next.clean_scan_after_stop = false;
            if next.state == FenceState::Established {
                FenceOutcome::CreateRejected
            } else {
                next.legacy_claims.entry(id.clone()).or_insert(false);
                FenceOutcome::CreateAccepted
            }
        }
        FenceEvent::Establish => {
            next.state = FenceState::Established;
            stop_outcome(&next)
        }
        FenceEvent::StopLegacy => {
            next.legacy_stopped = true;
            next.clean_scan_after_stop = false;
            FenceOutcome::Stopped
        }
        FenceEvent::WriterWrite { writer } => {
            if next.state == FenceState::Established {
                FenceOutcome::WriteRejected
            } else {
                next.live_writers.insert(writer.clone());
                FenceOutcome::Scanned { clean: false }
            }
        }
        FenceEvent::WriterRestart { writer } => {
            next.live_writers.insert(writer.clone());
            next.clean_scan_after_stop = false;
            if next.state == FenceState::Established {
                // Keep the StopLegacy marker so a later refusal can distinguish
                // "stopped, then restarted" from "never stopped". The live writer
                // blocks deletion until WriterStopped, and the cleared scan requires
                // a fresh AuthorityScan.
                FenceOutcome::WriteRejected
            } else {
                FenceOutcome::Scanned { clean: false }
            }
        }
        FenceEvent::WriterStopped { writer } => {
            next.live_writers.remove(writer);
            FenceOutcome::Stopped
        }
        FenceEvent::AttemptSettled => {
            next.pending_attempts = next.pending_attempts.saturating_sub(1);
            FenceOutcome::Scanned {
                clean: is_clean(&next),
            }
        }
        FenceEvent::GitOpReconciled => {
            next.unreconciled_git_ops = next.unreconciled_git_ops.saturating_sub(1);
            FenceOutcome::Scanned {
                clean: is_clean(&next),
            }
        }
        FenceEvent::RequestDestructiveDelete => match delete_refusal(&next) {
            Some(refusal) => FenceOutcome::DeleteRefused(refusal),
            None => FenceOutcome::DeleteAllowed,
        },
    };
    (next, outcome)
}

fn is_clean(fence: &ReplacementFence) -> bool {
    fence.legacy_claims.values().all(|terminal| *terminal)
        && fence.pending_attempts == 0
        && fence.unreconciled_git_ops == 0
        && fence.live_writers.is_empty()
}

fn stop_outcome(fence: &ReplacementFence) -> FenceOutcome {
    FenceOutcome::Stop {
        non_terminal: fence
            .legacy_claims
            .iter()
            .filter_map(|(id, terminal)| (!terminal).then_some(id.clone()))
            .collect(),
        attempts: fence.pending_attempts,
        git_ops: fence.unreconciled_git_ops,
        writers: fence.live_writers.iter().cloned().collect(),
    }
}

fn delete_refusal(fence: &ReplacementFence) -> Option<DeleteRefusal> {
    if fence.state != FenceState::Established {
        return Some(DeleteRefusal::FenceNotEstablished);
    }
    if fence.legacy_claims.values().any(|terminal| !terminal) {
        return Some(DeleteRefusal::NonTerminalClaims);
    }
    if fence.pending_attempts > 0 {
        return Some(DeleteRefusal::AttemptsPending);
    }
    if fence.unreconciled_git_ops > 0 {
        return Some(DeleteRefusal::GitOpsUnreconciled);
    }
    if !fence.live_writers.is_empty() {
        return Some(DeleteRefusal::WritersAlive);
    }
    if !fence.legacy_stopped {
        return Some(DeleteRefusal::LegacyNotStopped);
    }
    if !fence.clean_scan_after_stop {
        return Some(DeleteRefusal::NoScanAfterStop);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(fence: &ReplacementFence, event: FenceEvent) -> (ReplacementFence, FenceOutcome) {
        fence_apply(fence, &event)
    }

    fn established_fence() -> ReplacementFence {
        let initial = ReplacementFence::default();
        let (scanned, _) = apply(&initial, FenceEvent::AuthorityScan);
        let (established, _) = apply(&scanned, FenceEvent::Establish);
        established
    }

    fn stop(fence: &ReplacementFence) -> ReplacementFence {
        apply(fence, FenceEvent::StopLegacy).0
    }

    #[test]
    fn c9_r1_create_before_fence_seen_by_second_scan() {
        let (scanned, _) = apply(&ReplacementFence::default(), FenceEvent::AuthorityScan);
        let (with_claim, accepted) = apply(
            &scanned,
            FenceEvent::LegacyCreateClaim {
                id: "legacy-claim".into(),
                by: "legacy-writer".into(),
            },
        );
        assert_eq!(accepted, FenceOutcome::CreateAccepted);
        let (established, _) = apply(&with_claim, FenceEvent::Establish);
        let (rescanned, outcome) = apply(&established, FenceEvent::AuthorityScan);
        assert_eq!(
            outcome,
            FenceOutcome::Stop {
                non_terminal: vec!["legacy-claim".into()],
                attempts: 0,
                git_ops: 0,
                writers: vec![],
            }
        );
        assert_eq!(
            apply(&rescanned, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NonTerminalClaims)
        );
    }

    #[test]
    fn c9_r1_create_after_fence_fails_closed() {
        let fence = established_fence();
        let (fence, outcome) = apply(
            &fence,
            FenceEvent::LegacyCreateClaim {
                id: "late-claim".into(),
                by: "legacy-writer".into(),
            },
        );
        assert_eq!(outcome, FenceOutcome::CreateRejected);
        assert!(!fence.legacy_claims.contains_key("late-claim"));
    }

    #[test]
    fn c9_r2_writer_blocked_and_no_delete_while_alive() {
        let fence = established_fence();
        let (fence, write_outcome) = apply(
            &fence,
            FenceEvent::WriterWrite {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(write_outcome, FenceOutcome::WriteRejected);
        let (fence, restart_outcome) = apply(
            &fence,
            FenceEvent::WriterRestart {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(restart_outcome, FenceOutcome::WriteRejected);
        assert_eq!(
            apply(&fence, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::WritersAlive)
        );
    }

    #[test]
    fn c9_delete_requires_post_shutdown_scan() {
        let established = established_fence();
        let stopped = stop(&established);
        assert_eq!(
            apply(&stopped, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
        );

        let (clean_scan, scan_outcome) = apply(&stopped, FenceEvent::AuthorityScan);
        assert_eq!(scan_outcome, FenceOutcome::Scanned { clean: true });
        assert_eq!(
            apply(&clean_scan, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );

        let (restarted, restart_outcome) = apply(
            &clean_scan,
            FenceEvent::WriterRestart {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(restart_outcome, FenceOutcome::WriteRejected);
        let (stopped_writer, _) = apply(
            &restarted,
            FenceEvent::WriterStopped {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(
            apply(&stopped_writer, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::NoScanAfterStop)
        );

        assert_eq!(
            apply(&established, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::LegacyNotStopped)
        );

        let (stopped_before_establish, _) =
            apply(&ReplacementFence::default(), FenceEvent::StopLegacy);
        let (scanned_before_establish, _) =
            apply(&stopped_before_establish, FenceEvent::AuthorityScan);
        let (established_after_scan, _) = apply(&scanned_before_establish, FenceEvent::Establish);
        assert_eq!(
            apply(
                &established_after_scan,
                FenceEvent::RequestDestructiveDelete
            )
            .1,
            FenceOutcome::DeleteAllowed
        );

        let stopped = stop(&established);
        let (clean_scan, _) = apply(&stopped, FenceEvent::AuthorityScan);
        let (after_rejected_write, write_outcome) = apply(
            &clean_scan,
            FenceEvent::WriterWrite {
                writer: "writer-a".into(),
            },
        );
        assert_eq!(write_outcome, FenceOutcome::WriteRejected);
        assert_eq!(
            apply(&after_rejected_write, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );
    }

    #[test]
    fn fence_stop_and_delete_report_attempts_and_git_operations() {
        let mut fence = ReplacementFence {
            pending_attempts: 2,
            unreconciled_git_ops: 3,
            ..ReplacementFence::default()
        };
        fence.live_writers.insert("writer-a".into());
        let (established, outcome) = apply(&fence, FenceEvent::Establish);
        assert_eq!(
            outcome,
            FenceOutcome::Stop {
                non_terminal: vec![],
                attempts: 2,
                git_ops: 3,
                writers: vec!["writer-a".into()],
            }
        );

        let mut attempts_pending = established.clone();
        attempts_pending.pending_attempts = 1;
        attempts_pending.unreconciled_git_ops = 0;
        attempts_pending.live_writers.clear();
        attempts_pending.legacy_stopped = true;
        attempts_pending.clean_scan_after_stop = true;
        assert_eq!(
            apply(&attempts_pending, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::AttemptsPending)
        );
        let (settled, _) = apply(&attempts_pending, FenceEvent::AttemptSettled);
        assert_eq!(settled.pending_attempts, 0);
        assert_eq!(
            apply(&settled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );

        let mut git_ops_unreconciled = established;
        git_ops_unreconciled.pending_attempts = 0;
        git_ops_unreconciled.unreconciled_git_ops = 1;
        git_ops_unreconciled.live_writers.clear();
        git_ops_unreconciled.legacy_stopped = true;
        git_ops_unreconciled.clean_scan_after_stop = true;
        assert_eq!(
            apply(&git_ops_unreconciled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteRefused(DeleteRefusal::GitOpsUnreconciled)
        );
        let (reconciled, _) = apply(&git_ops_unreconciled, FenceEvent::GitOpReconciled);
        assert_eq!(reconciled.unreconciled_git_ops, 0);
        assert_eq!(
            apply(&reconciled, FenceEvent::RequestDestructiveDelete).1,
            FenceOutcome::DeleteAllowed
        );
    }
}
