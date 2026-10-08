use crate::ids::{BranchName, ClaimId, CommitId, RepoId, Seq};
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

pub fn merge_queue_apply(q: &MergeQueue, ev: &MergeQueueEvent) -> MergeQueue {
    let mut queue = q.clone();
    match ev {
        MergeQueueEvent::ClaimReady { claim, seq } => {
            if !queue.entries.iter().any(|entry| &entry.claim == claim) {
                queue.entries.push(MergeQueueEntry {
                    claim: claim.clone(),
                    ready_seq: *seq,
                });
                queue.entries.sort_by_key(|entry| entry.ready_seq);
            }
        }
        MergeQueueEvent::HeadMerged { claim, ready_seq } => {
            if queue
                .entries
                .first()
                .is_some_and(|head| &head.claim == claim && head.ready_seq == *ready_seq)
            {
                queue.entries.remove(0);
            }
        }
        MergeQueueEvent::ClaimClosed(claim) | MergeQueueEvent::ClaimNotReady(claim) => {
            queue.entries.retain(|entry| &entry.claim != claim);
        }
    }
    queue
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeQueueView {
    pub position: Option<usize>,
    pub is_head: bool,
    pub ahead: Vec<ClaimId>,
    pub current_tip: CommitId,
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
        let applied = merge_queue_apply(&q, &ev);
        assert_eq!(
            applied
                .entries
                .iter()
                .map(|entry| entry.claim.as_ref())
                .collect::<Vec<_>>(),
            ["a", "c", "b"]
        );
        assert_eq!(merge_queue_apply(&applied, &ev), applied);
        assert_eq!(merge_queue_apply(&q, &ev).entries.len(), 3);
    }

    #[test]
    fn merge_queue_apply_head_merged_removes_only_the_head() {
        let q = queue();
        let applied = merge_queue_apply(
            &q,
            &MergeQueueEvent::HeadMerged {
                claim: ClaimId::from("a"),
                ready_seq: Seq(3),
            },
        );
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
        let first = merge_queue_apply(&q, &event);
        let replayed = merge_queue_apply(&first, &event);
        assert_eq!(
            replayed.entries, first.entries,
            "a stale replay must not remove the new head"
        );
    }

    #[test]
    fn merge_queue_apply_claim_closed_removes_that_claim() {
        let q = queue();
        let applied = merge_queue_apply(&q, &MergeQueueEvent::ClaimClosed(ClaimId::from("a")));
        assert_eq!(applied.entries.len(), 1);
        assert_eq!(applied.entries[0].claim, ClaimId::from("b"));
    }

    #[test]
    fn merge_queue_apply_claim_not_ready_removes_that_claim() {
        let q = queue();
        let applied = merge_queue_apply(&q, &MergeQueueEvent::ClaimNotReady(ClaimId::from("b")));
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
