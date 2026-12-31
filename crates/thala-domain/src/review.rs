//! 審查收斂規則（#26）。reviewer 為每筆 finding 標示嚴重度，Core 決定哪些要阻擋。
//!
//! 不阻擋的 finding 不進 evidence，仍留在 job 結果，核准 ship candidate 時一併列給主 agent。

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::candidate::{Candidate, CandidateOrigin};
use crate::evidence::{
    Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Finding, FindingDisposition,
};
use crate::facts::ClaimFacts;
use crate::ids::CandidateId;
use crate::job::{Job, JobOutcome};

/// 審查失敗滿這個次數後，後續審查只有 high 會阻擋。
pub const FAILED_REVIEWS_BEFORE_NARROWING: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingSeverityKind {
    High,
    Medium,
    Low,
}

/// reviewer 輸出的一筆 finding。沒有標示嚴重度時視為 high。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewFindingRecord {
    pub id: String,
    pub disposition: FindingDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<FindingSeverityKind>,
}

impl ReviewFindingRecord {
    fn blocks(&self, failed_reviews: u32) -> bool {
        // 規格問題與再審要由主 agent 或下一次審查處理，不能因為嚴重度而略過。
        if matches!(
            self.disposition,
            FindingDisposition::SpecIssue | FindingDisposition::ReReview
        ) {
            return true;
        }
        match self.severity {
            None | Some(FindingSeverityKind::High) => true,
            Some(FindingSeverityKind::Medium) => failed_reviews < FAILED_REVIEWS_BEFORE_NARROWING,
            Some(FindingSeverityKind::Low) => false,
        }
    }
}

/// 依先前的失敗次數，留下要阻擋的 finding。沒有剩下任何一筆時審查通過。
pub fn blocking_findings(findings: Vec<ReviewFindingRecord>, failed_reviews: u32) -> Vec<Finding> {
    findings
        .into_iter()
        .filter(|finding| finding.blocks(failed_reviews))
        .map(|finding| Finding {
            id: finding.id,
            disposition: finding.disposition,
        })
        .collect()
}

/// 這個 candidate 和它修復自的每一個 candidate，由新到舊。修復 job 產出的 candidate 沒有 lineage parent，
/// 上一個記在產出它的 job 輸入。遇到不適用目前 spec 的 candidate 就停止。
pub fn repair_chain<'a>(facts: &'a ClaimFacts, candidate: &CandidateId) -> Vec<&'a Candidate> {
    let find = |id: &CandidateId| facts.candidates.iter().find(|value| &value.id == id);
    let mut visited = BTreeSet::new();
    std::iter::successors(find(candidate), |current| {
        let previous = current
            .lineage
            .parent
            .as_ref()
            .or_else(|| match &current.lineage.origin {
                CandidateOrigin::JobOutput(origin) => facts
                    .jobs
                    .iter()
                    .find(|job| &job.r#ref == origin)?
                    .input
                    .candidate_input
                    .as_ref(),
                _ => None,
            });
        find(previous?)
    })
    .take_while(|current| {
        visited.insert(&current.id) && crate::next_step::candidate_serves_spec(facts, current)
    })
    .collect()
}

fn failed_review_on(evidence: &Evidence, candidate: &CandidateId) -> bool {
    evidence.accepted
        && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
        && matches!(evidence.verdict, EvidenceVerdict::Fail { .. })
        && matches!(&evidence.subject, EvidenceSubject::Candidate(id) if id == candidate)
}

/// 這個 candidate 之前，修復過程中有幾個 candidate 審查失敗。同一個 candidate 由多位 reviewer 審查只算一次。
pub fn failed_reviews(facts: &ClaimFacts, candidate: &CandidateId) -> u32 {
    let count = repair_chain(facts, candidate)
        .into_iter()
        .skip(1)
        .filter(|previous| {
            facts
                .evidence
                .iter()
                .any(|evidence| failed_review_on(evidence, &previous.id))
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// 上一個審查失敗的 candidate 與當時要求修復的 finding。目前的 candidate 就是修復的結果。
pub fn previous_failure<'a>(
    facts: &'a ClaimFacts,
    candidate: &CandidateId,
) -> Option<(&'a Candidate, Vec<Finding>)> {
    repair_chain(facts, candidate)
        .into_iter()
        .skip(1)
        .find_map(|previous| {
            let findings = facts
                .evidence
                .iter()
                .filter(|evidence| failed_review_on(evidence, &previous.id))
                .flat_map(|evidence| crate::next_step::repair_findings(facts, evidence))
                .collect::<Vec<_>>();
            (!findings.is_empty()).then_some((previous, findings))
        })
}

/// 目前 spec 版本下，reviewer 提出但沒有阻擋的 finding，依審查先後排列。相同內容只列一次。
/// 只看審查已形成 evidence 的 job，所以沒有被採信的審查不會混進來。
pub fn deferred_findings(facts: &ClaimFacts) -> Vec<ReviewFindingRecord> {
    let mut reviews = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted && matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
        })
        .filter_map(|evidence| {
            let job = facts.jobs.iter().find(|job| job.r#ref == evidence.origin)?;
            let result = facts
                .pending_results
                .iter()
                .find(|result| result.binding.job == job.r#ref)?;
            let JobOutcome::Completed { payload } = &result.outcome else {
                return None;
            };
            let findings =
                Vec::<ReviewFindingRecord>::deserialize(payload.get("findings")?).ok()?;
            reviews_current_spec(facts, job).then_some((result.result_seq, evidence, findings))
        })
        .collect::<Vec<_>>();
    reviews.sort_by_key(|(seq, _, _)| *seq);
    let mut listed = BTreeSet::new();
    reviews
        .into_iter()
        .flat_map(|(_, evidence, findings)| {
            let blocking: &[Finding] = match &evidence.verdict {
                EvidenceVerdict::Fail { findings } => findings,
                _ => &[],
            };
            findings
                .into_iter()
                .filter(|finding| !blocking.iter().any(|value| value.id == finding.id))
                .collect::<Vec<_>>()
        })
        .filter(|finding| listed.insert(finding.id.clone()))
        .collect()
}

/// 核准 ship candidate 時接在問題後面的文字。內容是 reviewer 的原文，顯示前須先遮蔽憑證。
pub fn deferred_note(facts: &ClaimFacts) -> Option<String> {
    let deferred = deferred_findings(facts);
    if deferred.is_empty() {
        return None;
    }
    let mut note = format!("。另有 {} 則不阻擋的審查意見：", deferred.len());
    for (index, finding) in deferred.iter().enumerate() {
        let severity = match finding.severity {
            Some(FindingSeverityKind::Low) => "low",
            Some(FindingSeverityKind::Medium) => "medium",
            Some(FindingSeverityKind::High) | None => "high",
        };
        // 收成一行，避免看起來像另一個欄位或問題。
        let text = finding.id.split_whitespace().collect::<Vec<_>>().join(" ");
        note.push_str(&format!(" ({}) [{severity}] {text}", index + 1));
    }
    Some(note)
}

fn reviews_current_spec(facts: &ClaimFacts, job: &Job) -> bool {
    let candidate = job.input.candidate_input.as_ref().or_else(|| {
        let ship = job.input.ship_candidate_input.as_ref()?;
        let ship = facts
            .ship_candidates
            .iter()
            .find(|value| &value.id == ship)?;
        Some(&ship.source)
    });
    candidate.is_some_and(|id| {
        facts
            .candidates
            .iter()
            .any(|value| &value.id == id && crate::next_step::candidate_serves_spec(facts, value))
    })
}
