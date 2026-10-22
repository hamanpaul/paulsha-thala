use crate::git_operation::MergeReconciliation;
use crate::ids::{BranchName, ClaimId, CommitId, OperationId, RepoId, Seq, TreeId};
use crate::ship_candidate::MergeStrategy;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeQueueKey {
    pub repo: RepoId,
    pub branch: BranchName,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeQueueEntry {
    pub claim: ClaimId,
    pub ready_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeQueue {
    pub key: MergeQueueKey,
    pub entries: Vec<MergeQueueEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeQueueEvent {
    ClaimReady { claim: ClaimId, seq: Seq },
    HeadMerged { claim: ClaimId, ready_seq: Seq },
    ClaimClosed(ClaimId),
    ClaimNotReady(ClaimId),
}

pub fn merge_queue_apply(
    q: &MergeQueue,
    ev: &MergeQueueEvent,
) -> Result<(MergeQueue, bool), MergeQueueEvent> {
    let mut queue = q.clone();
    let applied = match ev {
        MergeQueueEvent::ClaimReady { claim, seq } => {
            if queue.entries.iter().any(|entry| &entry.claim == claim) {
                false
            } else {
                queue.entries.push(MergeQueueEntry {
                    claim: claim.clone(),
                    ready_seq: *seq,
                });
                queue.entries.sort_by_key(|entry| entry.ready_seq);
                true
            }
        }
        MergeQueueEvent::HeadMerged { claim, ready_seq } => {
            if queue
                .entries
                .first()
                .is_some_and(|head| &head.claim == claim && head.ready_seq == *ready_seq)
            {
                queue.entries.remove(0);
            } else if !queue.entries.iter().any(|entry| &entry.claim == claim) {
                return Ok((queue, false));
            } else {
                return Err(ev.clone());
            }
            true
        }
        MergeQueueEvent::ClaimClosed(claim) | MergeQueueEvent::ClaimNotReady(claim) => {
            let original_len = queue.entries.len();
            queue.entries.retain(|entry| &entry.claim != claim);
            queue.entries.len() != original_len
        }
    };
    Ok((queue, applied))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeQueueView {
    pub position: Option<usize>,
    pub is_head: bool,
    pub ahead: Vec<ClaimId>,
    pub current_tip: CommitId,
}

/// Merge 的意圖紀錄：CAS 之前在獨立交易寫入；重做時沿用、不重算（D-15）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeIntentRecord {
    pub operation: OperationId,
    pub planned_commit: CommitId,
    pub planned_tree: TreeId,
    pub expected_old: CommitId,
    pub strategy: MergeStrategy,
    pub created_seq: Seq,
}

pub fn queue_event_after_merge(
    view: &MergeQueueView,
    claim: &ClaimId,
    ready_seq: Seq,
    reconciliation: &MergeReconciliation,
) -> Option<MergeQueueEvent> {
    if view.position != Some(0) || !view.is_head {
        return None;
    }

    match reconciliation {
        MergeReconciliation::Done { .. } | MergeReconciliation::ReceiptMissingRecovered { .. } => {
            Some(MergeQueueEvent::HeadMerged {
                claim: claim.clone(),
                ready_seq,
            })
        }
        _ => None,
    }
}

impl MergeQueue {
    pub fn view_for(&self, claim: &ClaimId, tip: CommitId) -> MergeQueueView {
        let position = self.entries.iter().position(|entry| &entry.claim == claim);
        let ahead = position
            .map(|position| {
                self.entries[..position]
                    .iter()
                    .map(|entry| entry.claim.clone())
                    .collect()
            })
            .unwrap_or_default();
        MergeQueueView {
            position,
            is_head: position == Some(0),
            ahead,
            current_tip: tip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> MergeQueue {
        MergeQueue {
            key: MergeQueueKey {
                repo: RepoId::from("repo"),
                branch: BranchName::from("main"),
            },
            entries: vec![
                MergeQueueEntry {
                    claim: ClaimId::from("a"),
                    ready_seq: Seq(3),
                },
                MergeQueueEntry {
                    claim: ClaimId::from("b"),
                    ready_seq: Seq(7),
                },
            ],
        }
    }

    #[test]
    fn merge_queue_apply_claim_ready_is_fifo_and_idempotent() {
        let q = queue();
        let ev = MergeQueueEvent::ClaimReady {
            claim: ClaimId::from("c"),
            seq: Seq(5),
        };
        let (applied, changed) = merge_queue_apply(&q, &ev).unwrap();
        assert!(changed);
        assert_eq!(
            applied
                .entries
                .iter()
                .map(|entry| entry.claim.as_ref())
                .collect::<Vec<_>>(),
            ["a", "c", "b"]
        );
        let (replayed, replayed_change) = merge_queue_apply(&applied, &ev).unwrap();
        assert_eq!(replayed, applied);
        assert!(!replayed_change);
        assert_eq!(merge_queue_apply(&q, &ev).unwrap().0.entries.len(), 3);
    }

    #[test]
    fn merge_queue_apply_head_merged_removes_only_the_head() {
        let q = queue();
        let (applied, changed) = merge_queue_apply(
            &q,
            &MergeQueueEvent::HeadMerged {
                claim: ClaimId::from("a"),
                ready_seq: Seq(3),
            },
        )
        .unwrap();
        assert!(changed);
        assert_eq!(
            applied
                .entries
                .iter()
                .map(|entry| entry.claim.as_ref())
                .collect::<Vec<_>>(),
            ["b"]
        );
    }

    #[test]
    fn replayed_head_merged_event_does_not_remove_the_next_claim() {
        let q = queue();
        let event = MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("a"),
            ready_seq: Seq(3),
        };
        let (first, first_change) = merge_queue_apply(&q, &event).unwrap();
        assert!(first_change);
        let (replayed, replayed_change) = merge_queue_apply(&first, &event).unwrap();
        assert_eq!(
            replayed.entries, first.entries,
            "a stale replay must not remove the new head"
        );
        assert!(!replayed_change);
    }

    #[test]
    fn stale_head_merged_distinguishes_sequence_and_non_head_mismatches() {
        let q = queue();
        let wrong_sequence_event = MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("a"),
            ready_seq: Seq(4),
        };
        let sequence_outcome = merge_queue_apply(&q, &wrong_sequence_event);
        assert_eq!(sequence_outcome.unwrap_err(), wrong_sequence_event);

        let non_head_event = MergeQueueEvent::HeadMerged {
            claim: ClaimId::from("b"),
            ready_seq: Seq(7),
        };
        let non_head_outcome = merge_queue_apply(&q, &non_head_event);
        assert_eq!(non_head_outcome.unwrap_err(), non_head_event);
    }

    #[test]
    fn merge_queue_apply_claim_closed_removes_that_claim() {
        let q = queue();
        let (applied, changed) =
            merge_queue_apply(&q, &MergeQueueEvent::ClaimClosed(ClaimId::from("a"))).unwrap();
        assert!(changed);
        assert_eq!(applied.entries.len(), 1);
        assert_eq!(applied.entries[0].claim, ClaimId::from("b"));
    }

    #[test]
    fn merge_queue_apply_claim_not_ready_removes_that_claim() {
        let q = queue();
        let (applied, changed) =
            merge_queue_apply(&q, &MergeQueueEvent::ClaimNotReady(ClaimId::from("b"))).unwrap();
        assert!(changed);
        assert_eq!(applied.entries.len(), 1);
        assert_eq!(applied.entries[0].claim, ClaimId::from("a"));
    }

    #[test]
    fn merge_queue_view_for_derives_head_position_and_ahead() {
        let q = queue();
        assert_eq!(
            q.view_for(&ClaimId::from("a"), CommitId::from("tip-1")),
            MergeQueueView {
                position: Some(0),
                is_head: true,
                ahead: vec![],
                current_tip: CommitId::from("tip-1"),
            }
        );
        assert_eq!(
            q.view_for(&ClaimId::from("b"), CommitId::from("tip-2")),
            MergeQueueView {
                position: Some(1),
                is_head: false,
                ahead: vec![ClaimId::from("a")],
                current_tip: CommitId::from("tip-2"),
            }
        );
        let missing = q.view_for(&ClaimId::from("missing"), CommitId::from("tip-3"));
        assert_eq!(missing.position, None);
        assert!(!missing.is_head);
        assert!(missing.ahead.is_empty());
    }
}
