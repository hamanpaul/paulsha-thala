#[cfg(test)]
#[path = "m2_test_support.rs"]
pub(crate) mod m2_test_support;

use crate::candidate::CandidateOrigin;
use crate::decision::DecisionKind;
use crate::facts::ClaimFacts;
use crate::ids::{BranchName, ClaimId, DomainError, Seq, ShipCandidateId, WorktreeId};
use crate::job::JobRef;
use crate::persona::Persona;
use crate::plan::{Stage, StageInput};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeIntent {
    pub id: WorktreeId,
    pub job: JobRef,
    pub claim: ClaimId,
    pub path: String,
    pub branch: Option<BranchName>,
    pub temp_ref: Option<String>,
}

/// stage 的 worktree 是否建在 ship candidate 的合併樹上（有 temp_ref）。
/// worktree 與 input_manifest 的 expected_build 共用此判斷（#110）。
pub fn stage_checks_out_ship_tree(stage: &Stage) -> bool {
    stage
        .inputs
        .iter()
        .any(|input| matches!(input, StageInput::ShipCandidate))
}

pub fn worktree_intent_for(
    job: &JobRef,
    stage: &Stage,
    claim: &ClaimId,
    ship_candidate: Option<&ShipCandidateId>,
    root: &str,
) -> WorktreeIntent {
    let id = WorktreeId(format!("{}@{}", job.job, job.attempt));
    // 逐段 `Path::join` 組路徑，分隔符由平台決定（Windows 不混用 `/`）。去掉尾端 `/` 後若為空
    // （原字串拼接的 root 為 "" 或 "/"），以 "/" 為底，避免 `Path::new("")` 變成相對路徑。
    let trimmed_root = root.trim_end_matches('/');
    let base = if trimmed_root.is_empty() {
        "/"
    } else {
        trimmed_root
    };
    let path = Path::new(base)
        .join(claim.to_string())
        .join(job.job.to_string())
        .join(job.attempt.to_string())
        .to_string_lossy()
        .into_owned();
    let branch = (stage.persona == Persona::Builder)
        .then(|| BranchName(format!("thala/{}/{}/{}", claim, stage.id, job.attempt)));
    let temp_ref = stage_checks_out_ship_tree(stage)
        .then(|| ship_candidate.map(|candidate| format!("refs/thala/ship/{claim}/{candidate}")))
        .flatten();
    WorktreeIntent {
        id,
        job: job.clone(),
        claim: claim.clone(),
        path,
        branch,
        temp_ref,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeEvent {
    Intended,
    Created,
    Deleted,
    CleanupFailed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRecord {
    pub intent: WorktreeIntent,
    pub events: Vec<(Seq, WorktreeEvent)>,
}

impl WorktreeRecord {
    pub fn is_created(&self) -> bool {
        self.events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Created))
            && !self.is_deleted()
    }

    pub fn is_deleted(&self) -> bool {
        self.events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Deleted))
    }

    pub fn apply(&self, seq: Seq, event: WorktreeEvent) -> Result<WorktreeRecord, DomainError> {
        if self.events.last().is_some_and(|(last, _)| seq <= *last) {
            return Err(DomainError::WorktreeEventIllegal);
        }
        let has_intended = self
            .events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Intended));
        let has_created = self
            .events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Created));
        let has_deleted = self.is_deleted();
        let valid = match event {
            WorktreeEvent::Intended => self.events.is_empty(),
            WorktreeEvent::Created => has_intended && !has_created && !has_deleted,
            // Recovery may retire an Intended record directly when its path is absent.
            WorktreeEvent::Deleted => (has_created || has_intended) && !has_deleted,
            WorktreeEvent::CleanupFailed { .. } => has_created && !has_deleted,
        };
        if !valid {
            return Err(DomainError::WorktreeEventIllegal);
        }
        let mut updated = self.clone();
        updated.events.push((seq, event));
        Ok(updated)
    }
}

pub fn worktree_apply(
    record: &WorktreeRecord,
    seq: Seq,
    event: WorktreeEvent,
) -> Result<WorktreeRecord, DomainError> {
    record.apply(seq, event)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCondition {
    pub process_exited: bool,
    pub terminal_collected: bool,
    pub output_preserved: bool,
    pub not_referenced: bool,
}

fn superseded_unlaunched(facts: &ClaimFacts, job: &crate::job::Job) -> bool {
    !job.current
        && matches!(job.state, crate::job::JobState::Ready)
        && job.last_runtime_envelope.is_none()
        && !facts.launch_pending_jobs.contains(&job.r#ref)
}

/// Derive whether a registered worktree can be removed from the current claim facts.
pub fn worktree_condition(facts: &ClaimFacts, record: &WorktreeRecord) -> WorktreeCondition {
    let job = facts.jobs.iter().find(|job| job.r#ref == record.intent.job);
    let unlaunched = job.is_some_and(|job| superseded_unlaunched(facts, job));
    let process_exited = unlaunched
        || job
            .and_then(|job| job.last_runtime_envelope.as_ref())
            .is_some_and(|envelope| {
                matches!(
                    crate::job::liveness(envelope, &facts.current_runtime_instance_id),
                    crate::job::Liveness::Impossible(_)
                )
            });
    let terminal_collected = unlaunched
        || job.is_some_and(|job| {
            matches!(
                &job.state,
                crate::job::JobState::Terminal { collected: true }
            )
        });

    let outputs = facts
        .candidates
        .iter()
        .filter(|candidate| {
            if let Some(accepted) = &candidate.accepted {
                accepted.by_job.as_ref() == Some(&record.intent.job)
            } else {
                matches!(&candidate.lineage.origin, CandidateOrigin::JobOutput(origin) if origin == &record.intent.job)
            }
        })
        .collect::<Vec<_>>();
    let has_not_retained_decision = facts.decisions.iter().any(|decision| {
        matches!(
            &decision.kind,
            DecisionKind::CandidateNotRetained { job, .. }
                if job == &record.intent.job
        )
    });
    let output_preserved = if unlaunched || job.map_or(true, |job| job.persona != Persona::Builder)
    {
        true
    } else if outputs.is_empty() {
        has_not_retained_decision
    } else {
        outputs.iter().all(|candidate| {
            if candidate.accepted.is_some() {
                facts.candidate_refs.iter().any(|reference| {
                    reference.candidate == candidate.id && reference.recycled_by.is_none()
                })
            } else {
                has_not_retained_decision
            }
        })
    };
    let output_ids = outputs
        .iter()
        .map(|candidate| candidate.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let referenced_by_another_claim = output_ids
        .iter()
        .any(|candidate| facts.cleanup_candidate_references.contains(candidate));
    let not_referenced = !referenced_by_another_claim
        && !facts.jobs.iter().any(|current| {
            // 依 m3-wp12b-r9-rulings (a)：已收取的 job 已消費其輸入，候選由 ref 保存，不再參照 builder worktree。
            current.current
                && !matches!(
                    &current.state,
                    crate::job::JobState::Terminal { collected: true }
                )
                && (current
                    .input
                    .candidate_input
                    .as_ref()
                    .is_some_and(|candidate| output_ids.contains(candidate))
                    || current
                        .input
                        .ship_candidate_input
                        .as_ref()
                        .is_some_and(|ship_id| {
                            facts
                                .ship_candidates
                                .iter()
                                .find(|ship| &ship.id == ship_id)
                                .is_some_and(|ship| output_ids.contains(&ship.source))
                        }))
        })
        && !facts.children.iter().any(|child| {
            child
                .terminal_candidate
                .as_ref()
                .is_some_and(|id| output_ids.contains(id))
        });

    WorktreeCondition {
        process_exited,
        terminal_collected,
        output_preserved,
        not_referenced,
    }
}

/// Extends the original worktree condition with durable process-tree exit records.
pub fn worktree_condition_with_exit(
    facts: &ClaimFacts,
    record: &WorktreeRecord,
) -> WorktreeCondition {
    let mut condition = worktree_condition(facts, record);
    condition.process_exited |= facts.exited_process_trees.contains(&record.intent.job);
    condition
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeReason {
    ProcessStillRunning,
    TerminalNotCollected,
    OutputNotPreserved,
    StillReferenced,
    NotCreated,
    AlreadyDeleted,
    NotRegistered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeOutcome {
    Delete,
    Keep { reasons: Vec<WorktreeReason> },
}

pub fn worktree_cleanup(record: &WorktreeRecord, cond: &WorktreeCondition) -> WorktreeOutcome {
    if record.is_deleted() {
        return WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::AlreadyDeleted],
        };
    }
    if !record.is_created() {
        return WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotCreated],
        };
    }
    let mut reasons = Vec::new();
    if !cond.process_exited {
        reasons.push(WorktreeReason::ProcessStillRunning);
    }
    if !cond.terminal_collected {
        reasons.push(WorktreeReason::TerminalNotCollected);
    }
    if !cond.output_preserved {
        reasons.push(WorktreeReason::OutputNotPreserved);
    }
    if !cond.not_referenced {
        reasons.push(WorktreeReason::StillReferenced);
    }
    if reasons.is_empty() {
        WorktreeOutcome::Delete
    } else {
        WorktreeOutcome::Keep { reasons }
    }
}

pub fn classify_directory(
    path: &str,
    exists: bool,
    records: &[WorktreeRecord],
) -> Result<WorktreeEvent, WorktreeOutcome> {
    let Some(record) = records
        .iter()
        .rev()
        .find(|record| record.intent.path == path && !record.is_deleted())
        .or_else(|| {
            records
                .iter()
                .rev()
                .find(|record| record.intent.path == path)
        })
    else {
        return Err(WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotRegistered],
        });
    };
    if record.is_deleted() {
        return Err(WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::AlreadyDeleted],
        });
    }
    // A live Created record is already reconciled. No event should be appended.
    if record
        .events
        .iter()
        .any(|(_, event)| matches!(event, WorktreeEvent::Created))
    {
        return Err(WorktreeOutcome::Keep {
            reasons: Vec::new(),
        });
    }
    if exists {
        Ok(WorktreeEvent::Created)
    } else {
        Ok(WorktreeEvent::Deleted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeFacts {
    pub worktrees: Vec<WorktreeRecord>,
    pub local_branches: BTreeSet<BranchName>,
    pub temporary_refs: BTreeSet<String>,
}

pub fn cleanup_zero(facts: &WorktreeFacts) -> Result<(), Vec<String>> {
    let mut residuals: Vec<String> = facts
        .worktrees
        .iter()
        .filter(|record| record.is_created())
        .map(|record| format!("worktree:{}", record.intent.path))
        .collect();
    residuals.extend(
        facts
            .local_branches
            .iter()
            .map(|branch| format!("branch:{branch}")),
    );
    residuals.extend(
        facts
            .temporary_refs
            .iter()
            .map(|reference| format!("ref:{reference}")),
    );
    if residuals.is_empty() {
        Ok(())
    } else {
        Err(residuals)
    }
}

#[cfg(test)]
#[path = "m2_domain_type_tests/worktree.rs"]
mod m2_worktree_wp1_tests;
