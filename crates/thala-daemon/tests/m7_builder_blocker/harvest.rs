use super::validate_builder_blocker;
use serde_json::{json, Value};
use thala_domain::evidence::{EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition};
use thala_domain::facts::ClaimFacts;
use thala_domain::job::{FailureClass, Job, JobOutcome};
use thala_domain::persona::Persona;
use thala_testkit::builders::ClaimFactsBuilder;

fn repair() -> (ClaimFacts, Job, Value) {
    let mut facts = ClaimFactsBuilder::new("repair-report")
        .accepted_candidate("repair-tree", "T0")
        .build();
    let mut job = facts
        .jobs
        .iter()
        .find(|j| j.persona == Persona::Builder)
        .unwrap()
        .clone();
    job.r#ref.attempt += 1;
    job.input.candidate_input = Some(facts.candidates[0].id.clone());
    let review = facts
        .evidence
        .iter_mut()
        .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap();
    review.verdict = EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: "修正要求".into(),
            disposition: FindingDisposition::Repair,
        }],
    };
    let payload = json!({"blocker": {
        "kind":"spec_conflict", "evidence": review.id, "finding":"修正要求",
        "reason":"需要調整 scope"
    }});
    (facts, job, payload)
}

fn collect(facts: &ClaimFacts, job: &Job, payload: Value, unchanged: bool) -> JobOutcome {
    let mut outcome = JobOutcome::Completed { payload };
    validate_builder_blocker(facts, job, &mut outcome, unchanged);
    outcome
}

#[test]
fn m7_builder_blocker_reason_fits_2000_bytes_without_splitting_utf8() {
    let (facts, job, mut payload) = repair();
    for (reason, expected) in [
        ("a".repeat(2_001), "a".repeat(2_000)),
        ("理".repeat(667), "理".repeat(666)),
        (format!("{}理由", " ".repeat(2_000)), "理由".to_owned()),
    ] {
        payload["blocker"]["reason"] = json!(reason);
        let result = collect(&facts, &job, payload.clone(), true);
        let blocker = result.builder_blocker().unwrap();
        assert_eq!(blocker.reason.as_str().len(), expected.len());
        assert_eq!(blocker.reason.as_str(), expected);
    }
}

#[test]
fn m7_builder_blocker_requires_an_unchanged_tree_and_typed_payload() {
    let (facts, job, mut payload) = repair();
    for kind in ["spec_conflict", "not_fixable_by_file_changes"] {
        payload["blocker"]["kind"] = json!(kind);
        let result = collect(&facts, &job, payload.clone(), true);
        assert_eq!(
            result,
            JobOutcome::Completed {
                payload: payload.clone()
            }
        );
        assert_eq!(
            collect(&facts, &job, payload.clone(), false),
            JobOutcome::Failed(FailureClass::OutputInvalid)
        );
    }
    for (key, value) in [
        ("kind", "other"),
        ("reason", " "),
        ("unexpected", "pass"),
        ("evidence", "unknown"),
        ("finding", "unknown"),
    ] {
        let mut invalid = payload.clone();
        invalid["blocker"][key] = json!(value);
        assert_eq!(
            collect(&facts, &job, invalid, true),
            JobOutcome::Failed(FailureClass::OutputInvalid),
            "{key}"
        );
    }
    payload["accepted"] = json!(true);
    assert_eq!(
        collect(&facts, &job, payload, true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
}

#[test]
fn m7_builder_blocker_cannot_refer_to_another_input_or_superseded_review() {
    let (mut facts, job, payload) = repair();
    let mut other = job.clone();
    other.input.candidate_input = Some("other".into());
    assert_eq!(
        collect(&facts, &other, payload.clone(), true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    other = job.clone();
    other.claim = "other".into();
    assert_eq!(
        collect(&facts, &other, payload.clone(), true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
    let mut pass = facts
        .evidence
        .iter()
        .find(|e| matches!(e.producer, EvidenceProducer::Reviewer { .. }))
        .unwrap()
        .clone();
    facts
        .evidence_seq
        .insert(pass.id.clone(), thala_domain::ids::Seq(10));
    pass.id = "newer-pass".into();
    pass.verdict = EvidenceVerdict::Pass;
    facts
        .evidence_seq
        .insert(pass.id.clone(), thala_domain::ids::Seq(20));
    facts.evidence.push(pass);
    assert_eq!(
        collect(&facts, &job, payload, true),
        JobOutcome::Failed(FailureClass::OutputInvalid)
    );
}
