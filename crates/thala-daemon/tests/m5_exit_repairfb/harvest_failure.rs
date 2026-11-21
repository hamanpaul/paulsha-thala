//! M5 出關 R101-B（F8）：前次 builder attempt 以 harvest 失敗（`branch_mutation`）結束且沒有 candidate 時，
//! 下一次 builder prompt 除了 P7 綁定的 review findings，還要帶該次失敗的 attempt 編號、failure_class 與
//! 「不得改寫歷史、要移除 commit 只能 git revert」的固定提示，否則重試 prompt 逐 byte 相同、確定性耗盡。
//! 每個情境同時以純 facts 與經 SQLite 寫入再載入的 facts 驗證。

use std::collections::{BTreeMap, BTreeSet};

use thala_domain::evidence::{
    Evidence, EvidenceProducer, EvidenceVerdict, Finding, FindingDisposition,
};
use thala_domain::facts::ClaimFacts;
use thala_domain::ids::{CandidateId, EvidenceId, JobId, ReservationId, Seq, StageId};
use thala_domain::job::{
    FailureClass, InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
    RuntimeEnvelope, Shell,
};
use thala_domain::persona::Persona;
use thala_testkit::builders::{builder_model, persist_claim_facts_for_test, ClaimFactsBuilder};

const BUILD: &str = "build";
const REVIEW: &str = "r101b-review: add the missing regression for the close branch";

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
            "job-r101b-unit-gate"
        } else {
            "job-r101b-review"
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

/// builder 的第 `attempt` 次修復：已收取、沒有 candidate，結果為 `outcome`（Failed 分類或 Completed）。
fn add_failed_builder_attempt(
    facts: &mut ClaimFacts,
    candidate: &CandidateId,
    attempt: u32,
    seq: u64,
    outcome: JobOutcome,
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
        runtime_instance_id: format!("r101b-builder-runtime-{attempt}"),
        pid: 7100 + u64::from(attempt),
        process_start_time: 71,
        process_group_id: 7100 + u64::from(attempt),
        nonce: format!("r101b-builder-{attempt}"),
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
        reservation: ReservationId::from(format!("reservation-r101b-build-{attempt}")),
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
        outcome,
        used_skills: Vec::new(),
        result_seq: Seq(seq),
        terminal_exit: Some(0),
    });
    facts.jobs.push(job);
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

const HINT: &str = "git revert <sha>";

fn failed(class: FailureClass) -> JobOutcome {
    JobOutcome::Failed(class)
}

fn section(prompt: &str) -> &str {
    prompt
        .split("# BuilderHarvestFailure")
        .nth(1)
        .map(|rest| rest.split("\n# ").next().unwrap_or(rest))
        .unwrap_or("")
}

/// review Fail → builder 以 branch_mutation 失敗：下一次 prompt 含 review findings、前次失敗分類與 revert 提示，
/// 且與前一次 prompt 不同；之後再失敗一次（@4 → @5 prompt）仍帶，並指向最新失敗的 attempt。
#[test]
fn m5_exit_r101b_branch_mutation_failure_is_carried_with_review_findings() {
    let (mut facts, candidate) = fixture("claim-r101b-branch-mutation");
    seed_fixture_seq(&mut facts);
    push_evidence(
        &mut facts,
        false,
        "r101b-review-fail-1",
        1,
        fail(REVIEW),
        100,
    );
    let before: Vec<_> = builder_prompts(&facts);
    for (path, prompt) in &before {
        assert!(
            !prompt.contains("# BuilderHarvestFailure"),
            "{path}:\n{prompt}"
        );
    }
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        3,
        200,
        failed(FailureClass::BranchMutation),
    );
    let after = builder_prompts(&facts);
    for ((path, old), (_, new)) in before.iter().zip(&after) {
        assert!(
            new.contains(REVIEW),
            "{path}: P7 review findings kept:\n{new}"
        );
        assert!(
            new.contains("builder attempt: job-build-1@1\n"),
            "{path}:\n{new}"
        );
        let s = section(new);
        assert!(
            s.contains("job-build-1@3"),
            "{path}: attempt number:\n{new}"
        );
        assert!(
            s.contains("branch_mutation"),
            "{path}: failure class:\n{new}"
        );
        assert!(s.contains(HINT), "{path}: revert hint:\n{new}");
        for word in ["reset", "rebase", "amend", "squash", "force"] {
            assert!(s.contains(word), "{path}: {word}:\n{new}");
        }
        assert_ne!(old, new, "{path}: retry prompt must differ");
    }
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        4,
        300,
        failed(FailureClass::BranchMutation),
    );
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            section(&prompt).contains("job-build-1@4"),
            "{path}:\n{prompt}"
        );
        assert!(prompt.contains(REVIEW), "{path}:\n{prompt}");
    }
}

/// 沒有 candidate 可修復（第一次 attempt 就 branch_mutation）時仍要帶失敗段落。
#[test]
fn m5_exit_r101b_failure_section_without_prior_review_findings() {
    let (mut facts, candidate) = fixture("claim-r101b-no-findings");
    seed_fixture_seq(&mut facts);
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        2,
        200,
        failed(FailureClass::BranchMutation),
    );
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            section(&prompt).contains("branch_mutation"),
            "{path}:\n{prompt}"
        );
    }
}

/// 正常路徑（前次 attempt 沒有 harvest 失敗）、或失敗後已有更新的成功 attempt，不加這段；
/// 非 harvest 層分類（timeout）也不加。
#[test]
fn m5_exit_r101b_no_section_on_normal_path_or_other_classes() {
    let (mut facts, candidate) = fixture("claim-r101b-normal");
    seed_fixture_seq(&mut facts);
    push_evidence(
        &mut facts,
        false,
        "r101b-review-fail-1",
        1,
        fail(REVIEW),
        100,
    );
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            !prompt.contains("# BuilderHarvestFailure"),
            "{path}:\n{prompt}"
        );
    }
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        3,
        200,
        failed(FailureClass::Timeout),
    );
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            !prompt.contains("# BuilderHarvestFailure"),
            "{path}:\n{prompt}"
        );
    }
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        4,
        300,
        failed(FailureClass::BranchMutation),
    );
    add_failed_builder_attempt(
        &mut facts,
        &candidate,
        5,
        400,
        JobOutcome::Completed {
            payload: serde_json::json!({"summary": "ok"}),
        },
    );
    for (path, prompt) in builder_prompts(&facts) {
        assert!(
            !prompt.contains("# BuilderHarvestFailure"),
            "{path}: superseded failure leaked:\n{prompt}"
        );
        assert!(prompt.contains(REVIEW), "{path}:\n{prompt}");
    }
}
