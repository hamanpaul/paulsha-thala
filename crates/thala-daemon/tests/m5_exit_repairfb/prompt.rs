//! M5 出關整合修正包 P7（R73 彩排實測）：修復意見綁到目前仍有效的失敗 evidence 所屬的 candidate。
//!
//! builder attempt 沒有產出新 candidate（`CandidateNotRetained`）時，下一次 builder prompt 仍要帶
//! 該 candidate 上尚未被同一 gate／reviewer 較新 evidence 蓋過的 Fail；已被較新 Pass 蓋過的舊 Fail
//! 不得出現。每個情境同時以純 facts 與經 SQLite 寫入再載入的 facts 驗證。

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::decision::{Decision, DecisionKind, FindingRulingRecord};
use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{
    CandidateId, CommitId, DecisionId, EvidenceId, JobId, NonEmptyString, ReservationId, Seq,
    StageId,
};
use thala_domain::job::{
    InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
    Shell,
};
use thala_domain::persona::Persona;
use thala_testkit::builders::{builder_model, persist_claim_facts_for_test, ClaimFactsBuilder};

const BUILD: &str = "build";
const FIRST_GATE: &str = "test p7_first_gate_failure ... FAILED";
const RERUN_GATE: &str = "test p7_rerun_gate_failure ... FAILED";
const REVIEW: &str = "p7-review: add the missing regression for the close branch";

/// 已採信 candidate（job-build-1@1 產出），fixture 自帶 AC-1 unit gate 與 AC-2 review 的 Pass。
fn fixture(claim: &str) -> (ClaimFacts, CandidateId) {
    let facts = ClaimFactsBuilder::new(claim)
        .accepted_candidate(&format!("tree-{claim}"), "T0")
        .build();
    let candidate = facts.candidates[0].id.clone();
    (facts, candidate)
}

fn fail(text: &str) -> EvidenceVerdict {
    EvidenceVerdict::Fail {
        findings: vec![Finding {
            id: text.into(),
            disposition: FindingDisposition::Repair,
        }],
    }
}

fn template(facts: &ClaimFacts, gate: bool) -> Evidence {
    facts
        .evidence
        .iter()
        .find(|evidence| matches!(evidence.producer, EvidenceProducer::Gate { .. }) == gate)
        .expect("fixture carries unit gate and review evidence")
        .clone()
}

/// 同一個 gate／reviewer 的下一份 evidence（新的 job attempt），依序附加並發 evidence 序號。
fn push_evidence(
    facts: &mut ClaimFacts,
    gate: bool,
    id: &str,
    attempt: u32,
    verdict: EvidenceVerdict,
    seq: u64,
) -> EvidenceId {
    let mut evidence = template(facts, gate);
    evidence.id = EvidenceId::from(id);
    evidence.origin = JobRef {
        job: JobId::from(if gate {
            "job-p7-unit-gate"
        } else {
            "job-p7-review"
        }),
        attempt,
    };
    evidence.verdict = verdict;
    facts.evidence_seq.insert(evidence.id.clone(), Seq(seq));
    facts.evidence.push(evidence);
    EvidenceId::from(id)
}

/// fixture 自帶的 Pass 都早於本測試的任何 evidence。
fn seed_fixture_seq(facts: &mut ClaimFacts) {
    for evidence in &facts.evidence {
        facts
            .evidence_seq
            .entry(evidence.id.clone())
            .or_insert(Seq(1));
    }
}

/// builder 的第 `attempt` 次修復：已收取、Completed，harvest 因沒有新 commit 記 `CandidateNotRetained`。
fn add_unchanged_builder_attempt(
    facts: &mut ClaimFacts,
    candidate: &CandidateId,
    attempt: u32,
    seq: u64,
) {
    let job_ref = JobRef {
        job: JobId::from("job-build-1"),
        attempt,
    };
    let stage = facts
        .plan
        .as_ref()
        .and_then(|plan| plan.stages.iter().find(|stage| stage.id.as_ref() == BUILD))
        .expect("fixture plan has a builder stage")
        .clone();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: format!("p7-builder-runtime-{attempt}"),
        pid: 7100 + u64::from(attempt),
        process_start_time: 71,
        process_group_id: 7100 + u64::from(attempt),
        nonce: format!("p7-builder-{attempt}"),
    };
    let job = Job {
        r#ref: job_ref.clone(),
        claim: facts.claim.id.clone(),
        stage: stage.id.clone(),
        persona: Persona::Builder,
        agent_model: builder_model(),
        shell: Shell::Bash,
        stage_contract_digest: stage.contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: Some(candidate.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from(format!("reservation-p7-build-{attempt}")),
        generation: 1,
        state: JobState::Terminal { collected: true },
        last_runtime_envelope: Some(envelope.clone()),
        current: true,
    };
    facts.pending_results.push(JobResult {
        binding: JobResultBinding {
            job: job_ref.clone(),
            stage_contract_digest: job.stage_contract_digest,
            input_manifest_digest: job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"summary": "沒有可修改之處"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(seq),
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
    facts.decisions.push(Decision {
        id: DecisionId::from(format!("p7-not-retained-{attempt}")),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::CandidateNotRetained {
            commit: CommitId::from(format!("p7-launch-commit-{attempt}")),
            job: job_ref,
            reason: NonEmptyString::new("builder 輸出未保留為 candidate").unwrap(),
        },
        seq: Seq(seq),
    });
}

/// 下一次 builder launch 的 prompt：純 facts 與經 store 寫入再載入的 facts 都要相同地帶出修復意見。
fn builder_prompts(facts: &ClaimFacts) -> Vec<(&'static str, String)> {
    let reloaded = persist_claim_facts_for_test(facts).expect("persist and reload fixture facts");
    [("pure", facts), ("store", &reloaded)]
        .into_iter()
        .map(|(path, facts)| {
            let stage = facts
                .plan
                .as_ref()
                .unwrap()
                .stages
                .iter()
                .find(|stage| stage.id == StageId::from(BUILD))
                .unwrap();
            let mut prompt = String::new();
            super::append(&mut prompt, facts, stage);
            (path, prompt)
        })
        .collect()
}

fn assert_repair((path, prompt): &(&str, String), present: &[&str], absent: &[&str]) {
    assert!(
        prompt.contains("# SemanticRepair"),
        "{path}: repair section missing:\n{prompt}"
    );
    assert!(
        prompt.contains("builder attempt: job-build-1@1\n"),
        "{path}: findings belong to the attempt that produced the candidate:\n{prompt}"
    );
    for text in present {
        assert!(prompt.contains(text), "{path}: missing {text}:\n{prompt}");
    }
    for text in absent {
        assert!(
            !prompt.contains(text),
            "{path}: superseded {text} leaked:\n{prompt}"
        );
    }
}

#[test]
fn m7_review_prompt_only_carries_current_confirmed_dismissals() {
    let (mut facts, candidate) = fixture("confirm-review");
    seed_fixture_seq(&mut facts);
    let dismissed = |reason| FindingDisposition::Dismissed {
        reason: NonEmptyString::new(reason).unwrap(),
    };
    let evidence = push_evidence(
        &mut facts,
        false,
        "review-to-confirm",
        2,
        EvidenceVerdict::Fail {
            findings: vec![Finding {
                id: REVIEW.into(),
                disposition: dismissed("原審查"),
            }],
        },
        20,
    );
    let prompt = |facts: &ClaimFacts, id: &CandidateId| {
        let mut text = String::new();
        super::append_confirmed_dismissals(&mut text, facts, id);
        text
    };
    assert!(prompt(&facts, &candidate).is_empty());
    for (seq, reason) in [(22, "主 agent 已確認\n`範圍`"), (21, "較舊處置")] {
        facts.decisions.push(Decision {
            id: DecisionId::from(format!("confirmed-{seq}")),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FindingDispositionOverride {
                evidence: evidence.clone(),
                finding: REVIEW.into(),
                disposition: dismissed(reason),
            },
            seq: Seq(seq),
        });
    }
    let text = prompt(&facts, &candidate);
    assert!(
        text.contains(REVIEW) && text.contains("review-to-confirm"),
        "{text}"
    );
    assert!(
        text.contains(r"主 agent 已確認\n\u0060範圍\u0060"),
        "{text}"
    );
    assert!(!text.contains("原審查") && !text.contains("較舊處置"));
    assert!(prompt(&facts, &CandidateId::from("other")).is_empty());
    push_evidence(
        &mut facts,
        false,
        "review-pass",
        3,
        EvidenceVerdict::Pass,
        23,
    );
    assert!(prompt(&facts, &candidate).is_empty());
}

/// (a) gate Fail → builder 無變更 → P1 的 gate 重跑仍 Fail：帶最新那次 gate 的 findings。
#[test]
fn m5_exit_p7_gate_refail_after_unchanged_builder_carries_latest_gate_findings() {
    let (mut facts, candidate) = fixture("claim-p7-gate-refail");
    seed_fixture_seq(&mut facts);
    push_evidence(&mut facts, true, "p7-unit-fail-1", 1, fail(FIRST_GATE), 100);
    add_unchanged_builder_attempt(&mut facts, &candidate, 2, 200);
    push_evidence(&mut facts, true, "p7-unit-fail-2", 2, fail(RERUN_GATE), 300);
    for prompt in builder_prompts(&facts) {
        assert_repair(&prompt, &[RERUN_GATE], &[FIRST_GATE]);
    }
}

/// (b) gate Fail → builder 無變更 → gate 重跑 Pass → review Fail：只帶 review 意見，不帶被 Pass 蓋過的舊 gate Fail。
#[test]
fn m5_exit_p7_gate_pass_then_review_fail_carries_only_review_findings() {
    let (mut facts, candidate) = fixture("claim-p7-gate-pass-review-fail");
    seed_fixture_seq(&mut facts);
    push_evidence(&mut facts, true, "p7-unit-fail-1", 1, fail(FIRST_GATE), 100);
    add_unchanged_builder_attempt(&mut facts, &candidate, 2, 200);
    push_evidence(
        &mut facts,
        true,
        "p7-unit-pass-2",
        2,
        EvidenceVerdict::Pass,
        300,
    );
    push_evidence(&mut facts, false, "p7-review-fail-2", 2, fail(REVIEW), 400);
    for prompt in builder_prompts(&facts) {
        assert_repair(&prompt, &[REVIEW], &[FIRST_GATE]);
    }
}

/// (c) R73：review Fail → builder 無變更（連續數次）：之後每次 builder prompt 都仍帶 review 意見。
#[test]
fn m5_exit_p7_review_fail_survives_unchanged_builder_attempts() {
    let (mut facts, candidate) = fixture("claim-p7-review-fail");
    seed_fixture_seq(&mut facts);
    push_evidence(&mut facts, false, "p7-review-fail-1", 1, fail(REVIEW), 100);
    // attempt 2 的 prompt（修正前也有）；attempt 3～5 的 prompt 是 R73 看到修復意見消失之處。
    for prompt in builder_prompts(&facts) {
        assert_repair(&prompt, &[REVIEW], &[]);
    }
    for attempt in 2..=4 {
        add_unchanged_builder_attempt(&mut facts, &candidate, attempt, 100 * u64::from(attempt));
        for prompt in builder_prompts(&facts) {
            assert_repair(&prompt, &[REVIEW], &[]);
        }
    }
}

/// 對不到目前 spec 任何驗收標準的 Fail（例如 gate 沒有對應 AC，`criteria` 為空）：修正前也會帶入，
/// builder 無變更之後仍要帶；同一 gate 較新的 Pass 一樣蓋過它。
#[test]
fn m5_exit_p7_failure_without_spec_criterion_survives_and_is_superseded_by_pass() {
    const UNMAPPED: &str = "test p7_unmapped_gate_failure ... FAILED";
    let (mut facts, candidate) = fixture("claim-p7-unmapped");
    seed_fixture_seq(&mut facts);
    let failed = push_evidence(
        &mut facts,
        true,
        "p7-unmapped-fail-1",
        1,
        fail(UNMAPPED),
        100,
    );
    let unmap = |facts: &mut ClaimFacts, id: &EvidenceId| {
        let evidence = facts.evidence.iter_mut().find(|e| &e.id == id).unwrap();
        evidence.criteria.clear();
    };
    unmap(&mut facts, &failed);
    add_unchanged_builder_attempt(&mut facts, &candidate, 2, 200);
    for prompt in builder_prompts(&facts) {
        assert_repair(&prompt, &[UNMAPPED], &[]);
    }
    let pass = push_evidence(
        &mut facts,
        true,
        "p7-unmapped-pass-2",
        2,
        EvidenceVerdict::Pass,
        300,
    );
    unmap(&mut facts, &pass);
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            !prompt.contains(UNMAPPED),
            "{path}: superseded unmapped Fail leaked:\n{prompt}"
        );
    }
}

#[test]
fn m7_builder_blocker_contract_only_accompanies_repair_feedback() {
    let (mut facts, _) = fixture("repair-blocker");
    for (_, prompt) in builder_prompts(&facts) {
        assert!(!prompt.contains("not_fixable_by_file_changes"));
    }
    seed_fixture_seq(&mut facts);
    let mut review = fail(REVIEW);
    if let EvidenceVerdict::Fail { findings } = &mut review {
        findings.push(Finding {
            id: "已由主 agent 排除".into(),
            disposition: FindingDisposition::Repair,
        });
    }
    let evidence = push_evidence(&mut facts, false, "review-blocker", 2, review, 100);
    facts.decisions.push(Decision {
        id: DecisionId::from("dismiss-one"),
        claim: Some(facts.claim.id.clone()),
        kind: DecisionKind::FindingDispositionOverride {
            evidence,
            finding: "已由主 agent 排除".into(),
            disposition: FindingDisposition::Dismissed {
                reason: NonEmptyString::new("超出範圍").unwrap(),
            },
        },
        seq: Seq(200),
    });
    for prompt in builder_prompts(&facts) {
        assert_repair(
            &prompt,
            &[
                REVIEW,
                "review-blocker",
                "spec_conflict",
                "not_fixable_by_file_changes",
                "\"blocker\"",
            ],
            &["已由主 agent 排除"],
        );
    }
}

/// 主 agent 附說明的裁定（#189）：builder 與 reviewer 都要看到，只帶目前有效的那一筆。
#[test]
fn m7_main_agent_ruling_reaches_the_next_builder_and_reviewer() {
    const HEADING: &str = "# 主 agent 的裁定";
    let (mut facts, _) = fixture("main-agent-ruling");
    seed_fixture_seq(&mut facts);
    let evidence = push_evidence(&mut facts, false, "review-ruled", 2, fail(REVIEW), 100);
    let prompts = |facts: &ClaimFacts| {
        let reloaded = persist_claim_facts_for_test(facts).unwrap();
        let mut found = Vec::new();
        for facts in [facts, &reloaded] {
            for stage in &facts.plan.as_ref().unwrap().stages {
                let mut text = String::new();
                super::append(&mut text, facts, stage);
                found.push((stage.persona, text));
            }
        }
        assert!(found
            .iter()
            .any(|(persona, _)| *persona == Persona::Builder));
        assert!(found
            .iter()
            .any(|(persona, _)| *persona == Persona::Reviewer));
        found
    };
    let decide = |facts: &mut ClaimFacts, seq: u64, kind: DecisionKind| {
        facts.decisions.push(Decision {
            id: DecisionId::from(format!("ruling-{seq}")),
            claim: Some(facts.claim.id.clone()),
            kind,
            seq: Seq(seq),
        })
    };
    let ruling = |note: &str| {
        DecisionKind::FindingRuling(FindingRulingRecord {
            evidence: evidence.clone(),
            finding: REVIEW.into(),
            disposition: FindingDisposition::Repair,
            note: NonEmptyString::new(note).unwrap(),
        })
    };
    let plain = || DecisionKind::FindingDispositionOverride {
        evidence: evidence.clone(),
        finding: REVIEW.into(),
        disposition: FindingDisposition::Repair,
    };

    // 沒有說明的回答維持原樣。
    decide(&mut facts, 200, plain());
    assert!(prompts(&facts)
        .iter()
        .all(|(_, text)| !text.contains(HEADING)));

    decide(&mut facts, 201, ruling("較早的裁定"));
    decide(&mut facts, 202, ruling("改用 `close` 分支\n不要動 spec"));
    for (persona, text) in prompts(&facts) {
        if persona == Persona::Planner {
            assert!(!text.contains(HEADING));
            continue;
        }
        assert!(text.contains(HEADING) && text.contains(REVIEW), "{text}");
        assert!(
            text.contains(r"改用 \u0060close\u0060 分支\n不要動 spec"),
            "{text}"
        );
        assert!(!text.contains("較早的裁定"), "{text}");
        assert_eq!(
            text.contains("仍須依驗收標準獨立審查"),
            persona == Persona::Reviewer
        );
    }

    // 之後改用不附說明的回答，或採納新版 spec，舊裁定都不再帶入。
    let mut answered = facts.clone();
    decide(&mut answered, 203, plain());
    assert!(prompts(&answered)
        .iter()
        .all(|(_, text)| !text.contains(HEADING)));
    let adopted = DecisionKind::SpecAdopted {
        spec: facts.claim.spec.clone(),
        derived_from: None,
    };
    decide(&mut facts, 204, adopted);
    assert!(prompts(&facts)
        .iter()
        .all(|(_, text)| !text.contains(HEADING)));
}

/// 採納新版 spec 後，舊 candidate 的審查意見不再要求 builder 修復（#189）。
#[test]
fn m7_adopted_spec_revision_drops_feedback_from_older_candidates() {
    let (mut facts, _) = fixture("revised-spec-feedback");
    seed_fixture_seq(&mut facts);
    push_evidence(&mut facts, false, "review-old-spec", 2, fail(REVIEW), 100);
    for prompt in builder_prompts(&facts) {
        assert_repair(&prompt, &[REVIEW], &[]);
    }
    facts.spec.version += 1;
    facts.spec_latest_version = facts.spec.version;
    facts.claim.spec.version = facts.spec.version;
    facts.plan.as_mut().unwrap().spec_version = facts.spec.version;
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.id == StageId::from(BUILD))
        .unwrap();
    let mut prompt = String::new();
    super::append(&mut prompt, &facts, stage);
    assert!(!prompt.contains("# SemanticRepair"), "{prompt}");
    assert!(!prompt.contains(REVIEW), "{prompt}");
}
