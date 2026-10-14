//! 依 m3-wp12b-r9-rulings (a)：worktree 條件 (4) not_referenced 的參照掃描排除
//! `Terminal { collected: true }` 的 job；未收取（Ready／Launched／Terminal 未收取）仍算參照。

use thala_domain::closure::Closure;
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{DecisionId, NonEmptyString, Seq, WorktreeId};
use thala_domain::job::{Job, JobRef, JobState};
use thala_domain::worktree::{worktree_condition, WorktreeEvent, WorktreeIntent, WorktreeRecord};
use thala_testkit::builders::ClaimFactsBuilder;

fn builder_worktree(facts: &ClaimFacts) -> (WorktreeRecord, Job) {
    let candidate = facts.candidates.first().expect("fixture candidate");
    let thala_domain::candidate::CandidateOrigin::JobOutput(job_ref) = &candidate.lineage.origin
    else {
        panic!("fixture candidate comes from a builder job")
    };
    let builder = facts
        .jobs
        .iter()
        .find(|job| job.r#ref == *job_ref)
        .expect("builder job in fixture")
        .clone();
    let record = WorktreeRecord {
        intent: WorktreeIntent {
            id: WorktreeId(format!("{}@{}", job_ref.job, job_ref.attempt)),
            job: job_ref.clone(),
            claim: facts.claim.id.clone(),
            path: format!("/tmp/thala/{}/{}", facts.claim.id, job_ref.job),
            branch: None,
            temp_ref: None,
        },
        events: Vec::new(),
    }
    .apply(Seq(1), WorktreeEvent::Intended)
    .unwrap()
    .apply(Seq(2), WorktreeEvent::Created)
    .unwrap();
    (record, builder)
}

/// 建立一個「下游 gate job」參照 builder 候選：current=true、candidate_input 指向候選。
fn facts_with_gate_referencing_candidate(state: JobState) -> (ClaimFacts, WorktreeRecord) {
    let mut facts = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree-candidate", "T0")
        .build();
    facts.claim.closure = Some(Closure::Reject {
        reason: NonEmptyString::new("rejected").unwrap(),
        decided_by: DecisionId::from("reject-decision"),
    });
    let (record, builder) = builder_worktree(&facts);
    let candidate_id = facts.candidates[0].id.clone();
    let mut gate = builder;
    gate.r#ref = JobRef {
        job: "unit-gate".into(),
        attempt: 1,
    };
    gate.current = true;
    gate.state = state;
    gate.input.candidate_input = Some(candidate_id);
    facts.jobs.push(gate);
    (facts, record)
}

#[test]
fn wp12b_r9_collected_terminal_gate_does_not_reference_candidate() {
    let (facts, record) =
        facts_with_gate_referencing_candidate(JobState::Terminal { collected: true });
    assert!(worktree_condition(&facts, &record).not_referenced);
}

#[test]
fn wp12b_r9_uncollected_gate_still_references_candidate() {
    for state in [JobState::Ready, JobState::Terminal { collected: false }] {
        let (facts, record) = facts_with_gate_referencing_candidate(state.clone());
        assert!(
            !worktree_condition(&facts, &record).not_referenced,
            "state {state:?} must keep the candidate referenced"
        );
    }
}

#[test]
fn wp12b_r10_cross_claim_reference_collection_controls_cleanup() {
    let (mut facts, record) =
        facts_with_gate_referencing_candidate(JobState::Terminal { collected: true });
    let candidate = facts.candidates[0].id.clone();

    // The store supplies only references from consumers that have not been collected.
    facts.cleanup_candidate_references.insert(candidate.clone());
    assert!(!worktree_condition(&facts, &record).not_referenced);

    facts.cleanup_candidate_references.remove(&candidate);
    assert!(worktree_condition(&facts, &record).not_referenced);
}
