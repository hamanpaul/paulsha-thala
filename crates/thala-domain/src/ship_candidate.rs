use crate::candidate::{Candidate, CandidateOrigin, SubjectSurfaces, Surface};
use crate::decision::{Decision, DecisionKind, FinalApproval};
use crate::digest::Digest;
use crate::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict,
};
use crate::facts::ClaimFacts;
use crate::gate::{ship_required_gate_ids, GateIdentity};
use crate::ids::{
    AcceptanceCriterionId, BranchName, CandidateId, ClaimId, CommitId, DecisionId, EvidenceId,
    GateId, RepoId, Seq, ShipCandidateId, TreeId,
};
use crate::judgment::{JudgmentInput, JudgmentOutcome, JudgmentPoint, JudgmentReply};
use crate::lookup::first_by_key;
use crate::next_step::{
    latest_evidence_by_identity, AcceptanceCriterionEvaluation, CriterionVerdict,
};
use crate::plan::{AcceptanceProducer, StageOutput};
use crate::workflow::WorkflowKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    MergeCommit,
    Squash,
    Rebase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShipRefRecord {
    pub ship_candidate: ShipCandidateId,
    pub claim: ClaimId,
    pub reference: String,
    pub created_seq: Seq,
    pub recycled_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetTip {
    pub repo: RepoId,
    pub branch: BranchName,
    pub commit: CommitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictHunk {
    pub file: String,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConflictInfo {
    pub hunks: Vec<ConflictHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShipCandidate {
    pub id: ShipCandidateId,
    pub claim: ClaimId,
    pub source: CandidateId,
    pub expected_target: TargetTip,
    pub strategy: MergeStrategy,
    pub result_tree: TreeId,
    pub conflict: Option<ConflictInfo>,
    pub created_seq: Seq,
}

impl ShipCandidate {
    pub fn new(
        claim: ClaimId,
        source: CandidateId,
        expected_target: TargetTip,
        strategy: MergeStrategy,
        result_tree: TreeId,
        conflict: Option<ConflictInfo>,
        created_seq: Seq,
    ) -> Self {
        let digest = Digest::of(&(&source, &expected_target, strategy));
        Self {
            id: ShipCandidateId(digest.to_string()),
            claim,
            source,
            expected_target,
            strategy,
            result_tree,
            conflict,
            created_seq,
        }
    }

    pub fn surfaces(&self, src: &Candidate, spec_digest: Digest) -> SubjectSurfaces {
        let mut surfaces = src.surfaces(spec_digest).surfaces;
        surfaces.insert(Surface::IntegrationTree, Digest::of(&self.result_tree));
        surfaces.insert(Surface::Base, Digest::of(&self.expected_target.commit));
        // This projection has no observed-sequence input; Seq(0) marks it unavailable.
        SubjectSurfaces::new(surfaces, crate::ids::Seq(0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
/// The checked merge contract is only constructible through `ship_eligibility`.
pub struct ShipBinding {
    ship_candidate: ShipCandidateId,
    source: CandidateId,
    source_commit: CommitId,
    expected_target: TargetTip,
    strategy: MergeStrategy,
    expected_result: crate::git_operation::ExpectedResult,
    integration_evidence: Vec<EvidenceId>,
    approval: DecisionId,
    approval_applicability: ApprovalApplicability,
}

impl ShipBinding {
    pub fn ship_candidate(&self) -> &ShipCandidateId {
        &self.ship_candidate
    }
    pub fn source(&self) -> &CandidateId {
        &self.source
    }
    pub fn source_commit(&self) -> &CommitId {
        &self.source_commit
    }
    pub fn expected_target(&self) -> &TargetTip {
        &self.expected_target
    }
    pub fn strategy(&self) -> MergeStrategy {
        self.strategy
    }
    pub fn expected_result(&self) -> &crate::git_operation::ExpectedResult {
        &self.expected_result
    }
    pub fn integration_evidence(&self) -> &[EvidenceId] {
        &self.integration_evidence
    }
    pub fn approval(&self) -> &DecisionId {
        &self.approval
    }
    pub fn approval_applicability(&self) -> &ApprovalApplicability {
        &self.approval_applicability
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum ShipEligibility {
    Eligible(ShipBinding),
    NotEligible(Vec<ShipBlocker>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipBlocker {
    CriterionNotSatisfied(AcceptanceCriterionId),
    IntegrationEvidenceMissing(GateIdentity),
    IntegrationEvidenceFailed(EvidenceId),
    IntegrationEvidenceNotApplicable(EvidenceId),
    SourceCandidateMissing,
    ApprovalMissing,
    ApprovalNeedsRenewal(ApprovalRenewalReason),
    NotQueueHead,
    TargetMoved {
        expected: CommitId,
        actual: CommitId,
    },
    Conflict,
    ShipGateNotPassed(crate::ids::GateId),
    SelectionMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalApplicability {
    Reusable,
    ReusableByLineage { via: Vec<CandidateId> },
    NeedsRenewal(ApprovalRenewalReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRenewalReason {
    WorkDiffChanged,
    SpecChanged,
    SourceCandidateChanged { lineage: LineageRelation },
    GateNotPassed(GateIdentity),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineageRelation {
    ResyncDescendant,
    ConflictResolutionDescendant,
    Unrelated,
}

pub fn approval_applicability(
    approval: &FinalApproval,
    src: &Candidate,
    lineage: &[Candidate],
    spec_version: u32,
    integration_all_pass: Result<(), GateIdentity>,
) -> ApprovalApplicability {
    let source_work_diff = match &src.identity {
        crate::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff,
        _ => return ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged),
    };
    if source_work_diff != &approval.work_diff {
        return ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged);
    }
    if spec_version != approval.spec_version {
        return ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SpecChanged);
    }
    if src.id != approval.source_candidate {
        match resync_lineage(&approval.source_candidate, src, lineage) {
            Some(via) => return ApprovalApplicability::ReusableByLineage { via },
            None => {
                return ApprovalApplicability::NeedsRenewal(
                    ApprovalRenewalReason::SourceCandidateChanged {
                        lineage: lineage_relation(&approval.source_candidate, src, lineage),
                    },
                )
            }
        }
    }
    match integration_all_pass {
        Ok(()) => ApprovalApplicability::Reusable,
        Err(gate) => {
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::GateNotPassed(gate))
        }
    }
}

fn lineage_relation(
    ancestor: &CandidateId,
    src: &Candidate,
    lineage: &[Candidate],
) -> LineageRelation {
    let mut cursor = src;
    let mut visited = BTreeSet::new();
    let mut by_id = first_by_key(lineage, |candidate| &candidate.id);
    let mut conflict_resolution_seen = false;
    loop {
        if &cursor.id == ancestor {
            return if conflict_resolution_seen {
                LineageRelation::ConflictResolutionDescendant
            } else {
                LineageRelation::ResyncDescendant
            };
        }
        if !visited.insert(&cursor.id) {
            return LineageRelation::Unrelated;
        }
        match &cursor.lineage.origin {
            crate::candidate::CandidateOrigin::Resync { .. } => {}
            crate::candidate::CandidateOrigin::ConflictResolution { .. } => {
                conflict_resolution_seen = true;
            }
            _ => return LineageRelation::Unrelated,
        }
        let Some(parent) = cursor.lineage.parent.as_ref() else {
            return LineageRelation::Unrelated;
        };
        if parent == ancestor {
            return if conflict_resolution_seen {
                LineageRelation::ConflictResolutionDescendant
            } else {
                LineageRelation::ResyncDescendant
            };
        }
        let Some(parent_candidate) = by_id(parent) else {
            return LineageRelation::Unrelated;
        };
        cursor = parent_candidate;
    }
}

fn resync_lineage(
    ancestor: &CandidateId,
    src: &Candidate,
    lineage: &[Candidate],
) -> Option<Vec<CandidateId>> {
    let mut path = Vec::new();
    let mut visited = BTreeSet::new();
    let mut by_id = first_by_key(lineage, |candidate| &candidate.id);
    let mut cursor = src;
    loop {
        if !visited.insert(&cursor.id) {
            return None;
        }
        if &cursor.id == ancestor {
            return Some(path);
        }
        let parent = cursor.lineage.parent.as_ref()?;
        if !matches!(
            &cursor.lineage.origin,
            crate::candidate::CandidateOrigin::Resync { .. }
        ) {
            return None;
        }
        path.push(cursor.id.clone());
        cursor = by_id(parent)?;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffRegion {
    pub file: String,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolutionDiff {
    pub regions: Vec<DiffRegion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionSurface {
    WithinHunks,
    OutsideHunks { first_violation: DiffRegion },
}

pub fn resolution_within_hunks(
    resolution: &ResolutionDiff,
    hunks: &[ConflictHunk],
) -> ResolutionSurface {
    // 同一檔案中連續的修改通常落在上一次命中的區段或相鄰區段。
    // 只有在反覆完整掃描時才需要索引，查詢順序仍決定第一個違規區段。
    let mut remaining = hunks.len().saturating_mul(4);
    let mut last = 0_usize;
    let mut by_start = false;
    let mut index = None;
    for region in &resolution.regions {
        let covers = |h: &ConflictHunk| {
            h.start <= region.start && region.end <= h.end && h.file == region.file
        };
        let inside = if hunks.len() <= 32 || remaining > 0 {
            if hunks.len() > 32 {
                let start = last.saturating_sub(1);
                if let Some(offset) = hunks[start..(last + 2).min(hunks.len())]
                    .iter()
                    .position(covers)
                {
                    last = start + offset;
                    continue;
                }
            }
            let found = hunks.iter().position(covers);
            if let Some(i) = found {
                last = i;
                remaining = remaining.saturating_sub(i + 1);
                by_start = remaining == 0
                    && hunks.len() > 32
                    && hunks.windows(2).all(|pair| pair[0].start <= pair[1].start);
            }
            found.is_some()
        } else {
            // 已按起點排列時，先查最晚的可能區段。若它不涵蓋整段，
            // 仍須檢查更早開始的區段以及同起點的其他檔案。
            if by_start {
                let end = hunks.partition_point(|h| h.start <= region.start);
                if hunks[..end].last().is_some_and(covers) {
                    continue;
                }
                by_start = false;
            }
            let sorted = index.get_or_insert_with(|| {
                let mut sorted: Vec<_> = hunks
                    .iter()
                    .map(|h| (h.file.as_str(), h.start, h.end))
                    .collect();
                sorted.sort_unstable();
                // 同檔、起點不晚於查詢起點的所有 hunk 中，有單一筆能包含整段
                // 等價於其中最大的終點涵蓋查詢終點。相鄰 hunk 不會被視為一筆。
                for i in 1..sorted.len() {
                    if sorted[i].0 == sorted[i - 1].0 {
                        sorted[i].2 = sorted[i].2.max(sorted[i - 1].2);
                    }
                }
                sorted
            });
            let key = (region.file.as_str(), region.start);
            let i = sorted.partition_point(|&(file, start, _)| (file, start) <= key);
            i > 0 && sorted[i - 1].0 == region.file && region.end <= sorted[i - 1].2
        };
        if !inside {
            return ResolutionSurface::OutsideHunks {
                first_violation: region.clone(),
            };
        }
    }
    ResolutionSurface::WithinHunks
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EligibilityContext {
    pub required_criteria: BTreeSet<AcceptanceCriterionId>,
    pub satisfied_criteria: BTreeSet<AcceptanceCriterionId>,
    pub required_integration_gates: BTreeSet<GateIdentity>,
    pub required_ship_gate_blockers: BTreeSet<GateId>,
    pub selection_missing: bool,
    /// Ordered oldest to newest; `Evidence` itself has no sequence field.
    pub integration_evidence: Vec<Evidence>,
    pub current_surfaces: SubjectSurfaces,
    pub pinned_gates: Vec<GateIdentity>,
    pub approval: Option<(DecisionId, ApprovalApplicability)>,
    pub is_queue_head: bool,
    pub has_approved_conflict_resolution_candidate: bool,
    pub actual_target: CommitId,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShipEligibilityInputs {
    pub required_criteria: BTreeSet<AcceptanceCriterionId>,
    pub satisfied_criteria: BTreeSet<AcceptanceCriterionId>,
    pub required_integration_gates: BTreeSet<GateIdentity>,
    pub integration_evidence: Vec<Evidence>,
    pub current_surfaces: SubjectSurfaces,
    pub pinned_gates: Vec<GateIdentity>,
    pub approval: Option<(DecisionId, ApprovalApplicability)>,
    pub is_queue_head: bool,
    pub has_approved_conflict_resolution_child: bool,
    pub actual_target: CommitId,
}

pub fn ship_eligibility(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    source_commit: CommitId,
    evals: &[AcceptanceCriterionEvaluation],
) -> ShipEligibility {
    match eligibility_context(facts, sc, evals) {
        Ok(context) => evaluate_ship_eligibility(&context, sc, source_commit),
        Err(blocker) => ShipEligibility::NotEligible(vec![blocker]),
    }
}

fn eligibility_context(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    evals: &[AcceptanceCriterionEvaluation],
) -> Result<EligibilityContext, ShipBlocker> {
    let mut post_ship_criteria: BTreeSet<AcceptanceCriterionId> = facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| {
            matches!(
                criterion.verification,
                crate::spec::VerificationKind::GitSnapshot { .. }
            )
        })
        .map(|criterion| criterion.id.clone())
        .collect();
    if let Some(plan) = &facts.plan {
        post_ship_criteria.extend(plan.acceptance_mapping.iter().filter_map(
            |(criterion, producer)| {
                matches!(producer, crate::plan::AcceptanceProducer::GitSnapshot(_))
                    .then_some(criterion.clone())
            },
        ));
    }
    let integration_criteria = facts
        .plan
        .as_ref()
        .map(|plan| {
            plan.acceptance_mapping
                .iter()
                .filter_map(|(criterion, producer)| {
                    let AcceptanceProducer::Stage(stage_id) = producer else {
                        return None;
                    };
                    let stage = plan.stages.iter().find(|stage| &stage.id == stage_id)?;
                    let is_integration_gate = stage.outputs.iter().any(|output| {
                        let StageOutput::Evidence { gate } = output else {
                            return false;
                        };
                        pinned_gate_definition(facts, gate).is_some_and(|definition| {
                            definition
                                .evidence_surfaces
                                .contains(&Surface::IntegrationTree)
                        })
                    });
                    is_integration_gate.then_some(criterion.clone())
                })
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let required_criteria = facts
        .spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| {
            !post_ship_criteria.contains(&criterion.id)
                && !integration_criteria.contains(&criterion.id)
        })
        .map(|criterion| criterion.id.clone())
        .collect();
    let satisfied_criteria = evals
        .iter()
        .filter(|evaluation| matches!(evaluation.verdict, CriterionVerdict::Satisfied { .. }))
        .map(|evaluation| evaluation.id.clone())
        .collect();
    let pinned_gates: Vec<GateIdentity> = facts
        .plan
        .as_ref()
        .map(|plan| plan.gate_pins.iter().map(|pin| pin.identity()).collect())
        .unwrap_or_default();
    let inadmissible_evidence = crate::next_step::pending_evidence_admission_denials(facts);
    let required_integration_gates: BTreeSet<GateIdentity> = facts
        .gates
        .iter()
        .filter(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .map(|gate| gate.identity())
        .filter(|identity| pinned_gates.contains(identity))
        .collect();
    let source_candidate = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == sc.source && candidate.claim == facts.claim.id)
        .ok_or(ShipBlocker::SourceCandidateMissing)?;
    let spec_digest = facts
        .latest_spec
        .as_ref()
        .unwrap_or(&facts.spec)
        .content_digest();
    let projected = sc.surfaces(source_candidate, spec_digest);
    let current_surfaces = SubjectSurfaces::new(projected.surfaces, facts.observed_seq);
    let accepted_integration_evidence = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && !inadmissible_evidence.contains(&evidence.id)
                && evidence.subject == EvidenceSubject::ShipCandidate(sc.id.clone())
                && matches!(
                    evidence.producer,
                    EvidenceProducer::Gate { identity }
                        if required_integration_gates.contains(&identity)
                )
        })
        .collect::<Vec<_>>();
    let mut integration_evidence = Vec::new();
    for gate in &required_integration_gates {
        let for_gate = accepted_integration_evidence
            .iter()
            .copied()
            .filter(|evidence| evidence.producer == (EvidenceProducer::Gate { identity: *gate }))
            .collect::<Vec<_>>();
        let applicable = for_gate
            .iter()
            .copied()
            .filter(|evidence| {
                integration_evidence_applicability(evidence, sc, &current_surfaces, &pinned_gates)
                    == Applicability::Applicable
            })
            .collect::<Vec<_>>();
        let candidates = if applicable.is_empty() {
            &for_gate
        } else {
            &applicable
        };
        if let Some(latest) = latest_evidence_by_identity(facts, candidates, |_| *gate)
            .into_iter()
            .next()
        {
            integration_evidence.push(latest.clone());
        }
    }
    let mut required_ship_gate_blockers = BTreeSet::new();
    for gate_id in ship_required_gate_ids(&facts.gates) {
        let pin = facts
            .plan
            .as_ref()
            .and_then(|plan| plan.gate_pins.iter().find(|pin| pin.gate == gate_id));
        let Some(pin) = pin else {
            required_ship_gate_blockers.insert(gate_id);
            continue;
        };
        let identity = pin.identity();
        let has_pass = latest_ship_gate_evidence(
            facts,
            sc,
            identity,
            &current_surfaces,
            &pinned_gates,
            &inadmissible_evidence,
        )
        .is_some_and(|evidence| matches!(evidence.verdict, EvidenceVerdict::Pass));
        if !has_pass {
            required_ship_gate_blockers.insert(gate_id);
        }
    }
    let selection_missing = matches!(
        facts.workflow.kind,
        WorkflowKind::GenerateSelect | WorkflowKind::CompareTournament
    ) && !has_current_selection(facts);
    let approval = latest_approval(
        facts,
        sc,
        &required_integration_gates,
        &current_surfaces,
        &pinned_gates,
        &inadmissible_evidence,
    )?;
    let has_approved_conflict_resolution_candidate = facts.candidates.iter().any(|candidate| {
        candidate.claim == facts.claim.id
            && matches!(
                &candidate.lineage.origin,
                CandidateOrigin::ConflictResolution { ship_candidate, .. }
                    if ship_candidate == &sc.id
            )
            && conflict_resolution_candidate_is_approved(facts, candidate, &inadmissible_evidence)
    });
    Ok(EligibilityContext {
        required_criteria,
        satisfied_criteria,
        required_integration_gates,
        required_ship_gate_blockers,
        selection_missing,
        integration_evidence,
        current_surfaces,
        pinned_gates,
        approval,
        is_queue_head: facts.merge_queue.is_head,
        has_approved_conflict_resolution_candidate,
        actual_target: facts.merge_queue.current_tip.clone(),
    })
}

fn conflict_resolution_candidate_is_approved(
    facts: &ClaimFacts,
    candidate: &Candidate,
    inadmissible_evidence: &BTreeSet<EvidenceId>,
) -> bool {
    let latest_final = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
        .max_by_key(|decision| decision.seq);
    if let Some(Decision {
        kind: DecisionKind::FinalApproval(approval),
        ..
    }) = latest_final
    {
        if final_approval_matches_candidate(approval, candidate, facts.spec.version) {
            return true;
        }
    }
    facts.decisions.iter().any(|decision| {
        decision.claim.as_ref() == Some(&facts.claim.id)
            && matches!(
                &decision.kind,
                DecisionKind::DerivedApproval { new_source, .. }
                    if new_source == &candidate.id
            )
            && derived_approval_is_valid(
                facts,
                decision,
                &facts.claim.id,
                &candidate.id,
                inadmissible_evidence,
            )
    })
}

fn latest_approval(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    required_gates: &BTreeSet<GateIdentity>,
    current_surfaces: &SubjectSurfaces,
    pinned_gates: &[GateIdentity],
    inadmissible_evidence: &BTreeSet<EvidenceId>,
) -> Result<Option<(DecisionId, ApprovalApplicability)>, ShipBlocker> {
    let source = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == sc.source && candidate.claim == facts.claim.id)
        .ok_or(ShipBlocker::SourceCandidateMissing)?;
    let Some(decision) = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
        .max_by_key(|decision| decision.seq)
    else {
        return Ok(None);
    };
    let DecisionKind::FinalApproval(final_approval) = &decision.kind else {
        return Ok(None);
    };
    let first_unpassed_gate = required_gates.iter().find(|gate| {
        !latest_integration_evidence_passes(
            facts,
            sc,
            **gate,
            current_surfaces,
            pinned_gates,
            inadmissible_evidence,
        )
    });
    let integration_all_pass = first_unpassed_gate.map_or(Ok(()), |gate| Err(*gate));

    let final_applicability = approval_applicability(
        final_approval,
        source,
        &facts.candidates,
        facts.spec.version,
        integration_all_pass,
    );
    let derived = facts
        .decisions
        .iter()
        .filter(|candidate| candidate.claim.as_ref() == Some(&facts.claim.id))
        .filter(|candidate| {
            matches!(
                &candidate.kind,
                DecisionKind::DerivedApproval {
                    original,
                    new_source,
                    ..
                } if original == &decision.id && new_source == &sc.source
            )
        })
        .max_by_key(|candidate| candidate.seq);
    if let Some(derived) = derived {
        if derived_approval_is_valid(
            facts,
            derived,
            &facts.claim.id,
            &sc.source,
            inadmissible_evidence,
        ) && first_unpassed_gate.is_none()
        {
            return Ok(Some((derived.id.clone(), ApprovalApplicability::Reusable)));
        }
    }
    Ok(Some((decision.id.clone(), final_applicability)))
}

fn latest_integration_evidence_passes(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    gate: GateIdentity,
    current_surfaces: &SubjectSurfaces,
    pinned_gates: &[GateIdentity],
    inadmissible_evidence: &BTreeSet<EvidenceId>,
) -> bool {
    let evidence = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.accepted
                && !inadmissible_evidence.contains(&evidence.id)
                && evidence.subject == EvidenceSubject::ShipCandidate(sc.id.clone())
                && evidence.producer == (EvidenceProducer::Gate { identity: gate })
                && integration_evidence_applicability(evidence, sc, current_surfaces, pinned_gates)
                    == Applicability::Applicable
        })
        .collect::<Vec<_>>();
    latest_evidence_by_identity(facts, &evidence, |_| gate)
        .into_iter()
        .next()
        .is_some_and(|evidence| matches!(evidence.verdict, EvidenceVerdict::Pass))
}

fn integration_evidence_applicability(
    evidence: &Evidence,
    sc: &ShipCandidate,
    current_surfaces: &SubjectSurfaces,
    pinned_gates: &[GateIdentity],
) -> Applicability {
    for (surface, expected) in [
        (Surface::IntegrationTree, Digest::of(&sc.result_tree)),
        (Surface::Base, Digest::of(&sc.expected_target.commit)),
    ] {
        if evidence.required_surfaces.get(&surface) != Some(&expected) {
            return Applicability::NotApplicable(
                crate::evidence::NotApplicableReason::SurfaceChanged(surface),
            );
        }
    }
    evidence_applicability(
        evidence,
        &EvidenceSubject::ShipCandidate(sc.id.clone()),
        current_surfaces,
        pinned_gates,
    )
}

fn final_approval_matches_candidate(
    approval: &FinalApproval,
    candidate: &Candidate,
    spec_version: u32,
) -> bool {
    let work_diff_matches = matches!(
        &candidate.identity,
        crate::candidate::CandidateIdentity::Git { work_diff, .. }
            if work_diff == &approval.work_diff
    );
    let ship_candidate_matches = match &approval.ship_candidate_id {
        None => true,
        Some(ship_candidate_id) => matches!(
            &candidate.lineage.origin,
            crate::candidate::CandidateOrigin::ConflictResolution { ship_candidate, .. }
                if ship_candidate == ship_candidate_id
        ),
    };
    approval.source_candidate == candidate.id
        && approval.spec_version == spec_version
        && work_diff_matches
        && ship_candidate_matches
}

fn derived_approval_is_valid(
    facts: &ClaimFacts,
    derived: &Decision,
    claim: &ClaimId,
    new_source: &CandidateId,
    inadmissible_evidence: &BTreeSet<EvidenceId>,
) -> bool {
    let DecisionKind::DerivedApproval {
        original,
        new_source: bound_source,
        resolution_diff,
        reviewer_evidence,
        judgment,
        authorization_version,
    } = &derived.kind
    else {
        return false;
    };
    if derived.claim.as_ref() != Some(claim)
        || bound_source != new_source
        || *authorization_version != facts.authorization.version
        || *authorization_version != facts.authorization_latest_version
    {
        return false;
    }

    let Some(original_decision) = facts
        .decisions
        .iter()
        .find(|decision| decision.id == *original && decision.claim.as_ref() == Some(claim))
    else {
        return false;
    };
    let DecisionKind::FinalApproval(final_approval) = &original_decision.kind else {
        return false;
    };
    let latest_final_approval = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(claim))
        .filter(|decision| matches!(decision.kind, DecisionKind::FinalApproval(_)))
        .max_by_key(|decision| decision.seq);
    if match latest_final_approval {
        Some(latest) => latest.id != original_decision.id,
        None => true,
    } {
        return false;
    }
    let Some(candidate) = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == *new_source && candidate.claim == *claim)
    else {
        return false;
    };
    let CandidateOrigin::ConflictResolution {
        from,
        ship_candidate,
    } = &candidate.lineage.origin
    else {
        return false;
    };
    if from != &final_approval.source_candidate || candidate.lineage.parent.as_ref() != Some(from) {
        return false;
    }
    let Some(previous_ship) = facts
        .ship_candidates
        .iter()
        .find(|ship| ship.id == *ship_candidate)
    else {
        return false;
    };
    if previous_ship.claim != *claim
        || previous_ship.source != *from
        || previous_ship.conflict.is_none()
    {
        return false;
    }
    let Some(parent) = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == *from)
    else {
        return false;
    };
    if !final_approval_matches_candidate(final_approval, parent, facts.spec.version)
        || !matches!(
            &candidate.identity,
            crate::candidate::CandidateIdentity::Git { work_diff, .. }
                if work_diff == &final_approval.work_diff
        )
    {
        return false;
    }

    let Some(scope_judgment) = facts.judgments.iter().find(|entry| entry.id == *judgment) else {
        return false;
    };
    if scope_judgment.request.claim.as_ref() != Some(claim)
        || scope_judgment.request.point != JudgmentPoint::ConflictResolutionScope
        || scope_judgment.outcome != JudgmentOutcome::Adopted
    {
        return false;
    }
    let JudgmentInput::ConflictScope {
        ship_candidate: judged_ship,
        resolution,
        hunks,
    } = &scope_judgment.request.input
    else {
        return false;
    };
    let qualification_is_authorized = matches!(
        &scope_judgment.reply,
        JudgmentReply::Answer { qualification, .. }
            if facts.authorization.auto_adopt_judgment.get(&JudgmentPoint::ConflictResolutionScope)
                == Some(qualification)
    );
    let Some(conflict) = previous_ship.conflict.as_ref() else {
        return false;
    };
    if judged_ship != ship_candidate
        || conflict.hunks != *hunks
        || resolution.regions.is_empty()
        || Digest::of(resolution) != *resolution_diff
        || !matches!(
            resolution_within_hunks(resolution, hunks),
            ResolutionSurface::WithinHunks
        )
        || !matches!(
            &scope_judgment.reply,
            JudgmentReply::Answer { value, .. }
                if value.get("scope_unchanged").and_then(serde_json::Value::as_bool)
                    == Some(true)
        )
        || !qualification_is_authorized
    {
        return false;
    }

    let Some(evidence) = facts
        .evidence
        .iter()
        .find(|evidence| evidence.id == *reviewer_evidence)
    else {
        return false;
    };
    // §13.8 m2-adv-33：DerivedApproval 的 reviewer evidence 與 criterion 評估共用同一個可採過濾：
    // 未被本輪 pending result 的 admission 否決（含 HistoryOnly）；未接受者由下方
    // evidence_applicability 的 NotAccepted 排除。
    if evidence.claim != *claim
        || inadmissible_evidence.contains(&evidence.id)
        || evidence.subject != EvidenceSubject::Candidate(candidate.id.clone())
        || !matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
        || !matches!(evidence.verdict, EvidenceVerdict::Pass)
    {
        return false;
    }
    let candidate_surfaces = SubjectSurfaces::new(
        candidate
            .surfaces(
                facts
                    .latest_spec
                    .as_ref()
                    .unwrap_or(&facts.spec)
                    .content_digest(),
            )
            .surfaces,
        facts.observed_seq,
    );
    evidence_applicability(
        evidence,
        &EvidenceSubject::Candidate(candidate.id.clone()),
        &candidate_surfaces,
        &[],
    ) == Applicability::Applicable
}

fn pinned_gate_definition<'a>(facts: &'a ClaimFacts, id: &GateId) -> Option<&'a crate::gate::Gate> {
    let pin = facts
        .plan
        .as_ref()?
        .gate_pins
        .iter()
        .find(|pin| &pin.gate == id)?;
    let identity = pin.identity();
    facts.gates.iter().find(|gate| gate.identity() == identity)
}

fn latest_ship_gate_evidence<'a>(
    facts: &'a ClaimFacts,
    ship: &ShipCandidate,
    identity: GateIdentity,
    current_surfaces: &SubjectSurfaces,
    pinned_gates: &[GateIdentity],
    inadmissible_evidence: &BTreeSet<EvidenceId>,
) -> Option<&'a Evidence> {
    let subject = EvidenceSubject::ShipCandidate(ship.id.clone());
    let evidence = facts
        .evidence
        .iter()
        .filter(|evidence| {
            evidence.subject == subject
                && evidence.producer == (EvidenceProducer::Gate { identity })
                && evidence.accepted
                && !inadmissible_evidence.contains(&evidence.id)
                && evidence_applicability(evidence, &subject, current_surfaces, pinned_gates)
                    == Applicability::Applicable
        })
        .collect::<Vec<_>>();
    latest_evidence_by_identity(facts, &evidence, |_| identity)
        .into_iter()
        .next()
}

fn has_current_selection(facts: &ClaimFacts) -> bool {
    facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter_map(|decision| match &decision.kind {
            DecisionKind::CandidateSelected {
                selected,
                spec_version,
                ..
            } if *spec_version == facts.spec.version
                && facts.candidates.iter().any(|candidate| {
                    candidate.id == *selected
                        && candidate.claim == facts.claim.id
                        && crate::next_step::candidate_serves_spec(facts, candidate)
                        && candidate.accepted.is_some()
                }) =>
            {
                Some(decision.seq)
            }
            _ => None,
        })
        .max()
        .is_some()
}

fn evaluate_ship_eligibility(
    inputs: &EligibilityContext,
    sc: &ShipCandidate,
    source_commit: CommitId,
) -> ShipEligibility {
    let mut blockers = Vec::new();
    if inputs.actual_target != sc.expected_target.commit {
        blockers.push(ShipBlocker::TargetMoved {
            expected: sc.expected_target.commit.clone(),
            actual: inputs.actual_target.clone(),
        });
    }
    if !inputs.is_queue_head {
        blockers.push(ShipBlocker::NotQueueHead);
    }
    if sc.conflict.is_some() && !inputs.has_approved_conflict_resolution_candidate {
        blockers.push(ShipBlocker::Conflict);
    }
    for criterion in inputs
        .required_criteria
        .difference(&inputs.satisfied_criteria)
    {
        blockers.push(ShipBlocker::CriterionNotSatisfied(criterion.clone()));
    }
    blockers.extend(
        inputs
            .required_ship_gate_blockers
            .iter()
            .cloned()
            .map(ShipBlocker::ShipGateNotPassed),
    );
    if inputs.selection_missing {
        blockers.push(ShipBlocker::SelectionMissing);
    }
    let mut evidence_ids = Vec::new();
    for gate in &inputs.required_integration_gates {
        let evidence = inputs.integration_evidence.iter().rev().find(|ev| {
            ev.accepted
                && ev.subject == EvidenceSubject::ShipCandidate(sc.id.clone())
                && ev.producer == (EvidenceProducer::Gate { identity: *gate })
        });
        match evidence {
            None => blockers.push(ShipBlocker::IntegrationEvidenceMissing(*gate)),
            Some(evidence) => {
                let applicable = integration_evidence_applicability(
                    evidence,
                    sc,
                    &inputs.current_surfaces,
                    &inputs.pinned_gates,
                );
                if applicable != Applicability::Applicable {
                    blockers.push(ShipBlocker::IntegrationEvidenceNotApplicable(
                        evidence.id.clone(),
                    ));
                }
                if matches!(evidence.verdict, EvidenceVerdict::Fail { .. }) {
                    blockers.push(ShipBlocker::IntegrationEvidenceFailed(evidence.id.clone()));
                }
                if applicable == Applicability::Applicable
                    && matches!(evidence.verdict, EvidenceVerdict::Pass)
                {
                    evidence_ids.push(evidence.id.clone());
                }
            }
        }
    }
    let approval = match &inputs.approval {
        None => {
            blockers.push(ShipBlocker::ApprovalMissing);
            None
        }
        Some((_id, ApprovalApplicability::NeedsRenewal(reason))) => {
            let already_blocked_by_failed_integration = match reason {
                ApprovalRenewalReason::GateNotPassed(gate) => blockers.iter().any(|blocker| {
                    let ShipBlocker::IntegrationEvidenceFailed(evidence_id) = blocker else {
                        return false;
                    };
                    inputs.integration_evidence.iter().any(|evidence| {
                        &evidence.id == evidence_id
                            && evidence.producer == (EvidenceProducer::Gate { identity: *gate })
                    })
                }),
                _ => false,
            };
            if !already_blocked_by_failed_integration {
                blockers.push(ShipBlocker::ApprovalNeedsRenewal(reason.clone()));
            }
            None
        }
        Some((id, applicability)) => Some((id.clone(), applicability.clone())),
    };
    if !blockers.is_empty() {
        return ShipEligibility::NotEligible(blockers);
    }
    let Some((approval, approval_applicability)) = approval else {
        return ShipEligibility::NotEligible(vec![ShipBlocker::ApprovalMissing]);
    };
    ShipEligibility::Eligible(ShipBinding {
        ship_candidate: sc.id.clone(),
        source: sc.source.clone(),
        source_commit,
        expected_target: sc.expected_target.clone(),
        strategy: sc.strategy,
        expected_result: crate::git_operation::ExpectedResult::ResultTree(sc.result_tree.clone()),
        integration_evidence: evidence_ids,
        approval,
        approval_applicability,
    })
}

#[cfg(test)]
pub(crate) fn ship_eligibility_from_inputs(
    inputs: &ShipEligibilityInputs,
    sc: &ShipCandidate,
    source_commit: CommitId,
) -> ShipEligibility {
    evaluate_ship_eligibility(
        &EligibilityContext {
            required_criteria: inputs.required_criteria.clone(),
            satisfied_criteria: inputs.satisfied_criteria.clone(),
            required_integration_gates: inputs.required_integration_gates.clone(),
            required_ship_gate_blockers: BTreeSet::new(),
            selection_missing: false,
            integration_evidence: inputs.integration_evidence.clone(),
            current_surfaces: inputs.current_surfaces.clone(),
            pinned_gates: inputs.pinned_gates.clone(),
            approval: inputs.approval.clone(),
            is_queue_head: inputs.is_queue_head,
            has_approved_conflict_resolution_candidate: inputs
                .has_approved_conflict_resolution_child,
            actual_target: inputs.actual_target.clone(),
        },
        sc,
        source_commit,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::AgentModel;
    use crate::candidate::{CandidateIdentity, CandidateOrigin, Lineage};
    use crate::evidence::{
        Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
    };
    use crate::ids::{ClaimId, JobId, WorkDiffId};
    use crate::job::{JobOutcome, JobRef, JobResult, JobResultBinding, JobState, RuntimeEnvelope};
    use crate::persona::Persona;
    use crate::spec::AcceptanceCriterion;
    use crate::workflow::WorkflowKind;
    use std::collections::{BTreeMap, BTreeSet};

    fn source() -> Candidate {
        Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        )
    }
    fn ship(conflict: bool) -> ShipCandidate {
        ShipCandidate::new(
            ClaimId("claim".into()),
            source().id,
            TargetTip {
                repo: RepoId("repo".into()),
                branch: BranchName("main".into()),
                commit: CommitId::from("target"),
            },
            MergeStrategy::MergeCommit,
            TreeId::from("result"),
            conflict.then_some(ConflictInfo { hunks: vec![] }),
            Seq(1),
        )
    }
    fn integration(sc: &ShipCandidate, pass: bool, accepted: bool) -> Evidence {
        Evidence {
            id: EvidenceId("integration".into()),
            claim: sc.claim.clone(),
            subject: EvidenceSubject::ShipCandidate(sc.id.clone()),
            producer: EvidenceProducer::Gate {
                identity: GateIdentity(Digest([5; 32])),
            },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([
                (Surface::Base, Digest::of(&sc.expected_target.commit)),
                (Surface::IntegrationTree, Digest::of(&sc.result_tree)),
            ]),
            verdict: if pass {
                EvidenceVerdict::Pass
            } else {
                EvidenceVerdict::Fail { findings: vec![] }
            },
            origin: JobRef {
                job: JobId("job".into()),
                attempt: 1,
            },
            provenance: Provenance {
                agent_model: AgentModel {
                    harness: "h".into(),
                    model: "m".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted,
        }
    }
    fn inputs(sc: &ShipCandidate) -> ShipEligibilityInputs {
        ShipEligibilityInputs {
            required_criteria: BTreeSet::from([AcceptanceCriterionId("AC-1".into())]),
            satisfied_criteria: BTreeSet::from([AcceptanceCriterionId("AC-1".into())]),
            required_integration_gates: BTreeSet::from([GateIdentity(Digest([5; 32]))]),
            integration_evidence: vec![integration(sc, true, true)],
            current_surfaces: SubjectSurfaces::new(
                BTreeMap::from([
                    (Surface::Base, Digest::of(&sc.expected_target.commit)),
                    (Surface::IntegrationTree, Digest::of(&sc.result_tree)),
                ]),
                Seq(1),
            ),
            pinned_gates: vec![GateIdentity(Digest([5; 32]))],
            approval: Some((
                DecisionId("approval".into()),
                ApprovalApplicability::Reusable,
            )),
            is_queue_head: true,
            has_approved_conflict_resolution_child: false,
            actual_target: sc.expected_target.commit.clone(),
        }
    }

    fn facts_for(sc: &ShipCandidate) -> ClaimFacts {
        let mut facts = crate::facts::tests::test_claim_facts();
        let candidate = source();
        let work_diff = match &candidate.identity {
            crate::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            crate::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
        };
        facts.candidates = vec![candidate.clone()];
        facts.merge_queue.is_head = true;
        facts.merge_queue.current_tip = sc.expected_target.commit.clone();
        facts.decisions = vec![crate::decision::Decision {
            id: DecisionId::from("final-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff,
                spec_version: facts.spec.version,
                source_candidate: candidate.id,
                ship_candidate_id: None,
            }),
            seq: Seq(1),
        }];
        facts
    }

    fn integration_gate(facts: &mut ClaimFacts, gate_id: &str, pin: bool) -> GateIdentity {
        let gate = crate::gate::Gate {
            id: crate::ids::GateId::from(gate_id),
            revision: crate::ids::GateRevision(1),
            how_to_execute: "integration gate".into(),
            required_environment: "test".into(),
            evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        };
        let identity = gate.identity();
        facts.gates.push(gate.clone());
        let mut pins = facts
            .plan
            .as_ref()
            .map(|plan| plan.gate_pins.clone())
            .unwrap_or_default();
        if pin {
            pins.push(crate::plan::GatePin {
                gate: gate.id,
                revision: gate.revision,
            });
        }
        facts.plan = Some(crate::plan::Plan {
            id: crate::ids::PlanId::from("plan"),
            claim: facts.claim.id.clone(),
            revision: 1,
            spec_version: facts.spec.version,
            workflow: facts.workflow.identity(),
            stages: Vec::new(),
            gate_pins: pins,
            acceptance_mapping: BTreeMap::new(),
            merge_strategy: MergeStrategy::MergeCommit,
            required_closing_operations: BTreeSet::new(),
            tasks: Vec::new(),
            planning_risk: crate::plan::PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([3; 32]),
        });
        identity
    }

    fn attach_integration_evidence(
        facts: &mut ClaimFacts,
        sc: &ShipCandidate,
        gate: GateIdentity,
        pass: bool,
    ) {
        let mut evidence = integration(sc, pass, true);
        evidence.producer = EvidenceProducer::Gate { identity: gate };
        facts.evidence.push(evidence);
    }

    fn conflict_resolution_facts() -> (ClaimFacts, ShipCandidate, Candidate) {
        let mut sc = ship(true);
        let hunks = vec![ConflictHunk {
            file: "src/lib.rs".into(),
            start: 10,
            end: 20,
        }];
        sc.conflict = Some(ConflictInfo {
            hunks: hunks.clone(),
        });
        let mut facts = facts_for(&sc);
        let parent = facts.candidates[0].clone();
        let work_diff = match &parent.identity {
            crate::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            crate::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
        };
        let candidate = Candidate::new(
            facts.claim.id.clone(),
            crate::candidate::CandidateIdentity::Git {
                tree: TreeId::from("resolution-tree"),
                base: CommitId::from("base"),
                work_diff,
            },
            facts.spec.version,
            crate::candidate::Lineage {
                parent: Some(parent.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: parent.id,
                    ship_candidate: sc.id.clone(),
                },
            },
            None,
        );
        facts.candidates.push(candidate.clone());
        facts.ship_candidates.push(sc.clone());

        let resolution = ResolutionDiff {
            regions: vec![DiffRegion {
                file: "src/lib.rs".into(),
                start: 12,
                end: 15,
            }],
        };
        let qualification = crate::judgment::QualificationKey {
            model_rev: "model-rev".into(),
            criteria_rev: "criteria-rev".into(),
            schema_rev: "schema-rev".into(),
            domain: "conflict".into(),
            dataset_rev: "dataset-rev".into(),
        };
        facts.authorization.auto_adopt_judgment = BTreeMap::from([(
            crate::judgment::JudgmentPoint::ConflictResolutionScope,
            qualification.clone(),
        )]);
        let parent_claim = facts.claim.id.clone();
        let candidate_work_diff = match &candidate.identity {
            crate::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff,
            crate::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
        };
        let reviewer_evidence = Evidence {
            id: EvidenceId::from("scope-review"),
            claim: parent_claim.clone(),
            subject: EvidenceSubject::Candidate(candidate.id.clone()),
            producer: EvidenceProducer::Reviewer { round: 1 },
            criteria: BTreeSet::new(),
            required_surfaces: BTreeMap::from([
                (Surface::WorkDiff, Digest::of(candidate_work_diff)),
                (Surface::Spec, facts.spec.content_digest()),
            ]),
            verdict: EvidenceVerdict::Pass,
            origin: facts.jobs[0].r#ref.clone(),
            provenance: Provenance {
                agent_model: AgentModel {
                    harness: "reviewer".into(),
                    model: "test-model".into(),
                },
                persona: Persona::Reviewer,
                workflow_kind: WorkflowKind::SatisfyUntilDone,
                candidate_origin: Some(candidate.lineage.origin.clone()),
            },
            freshness: None,
            accepted: true,
        };
        facts.evidence.push(reviewer_evidence);
        facts.judgments.push(crate::judgment::Judgment {
            id: crate::ids::JudgmentId::from("scope-judgment"),
            request: crate::judgment::JudgmentRequest {
                point: crate::judgment::JudgmentPoint::ConflictResolutionScope,
                claim: Some(parent_claim.clone()),
                input: JudgmentInput::ConflictScope {
                    ship_candidate: sc.id.clone(),
                    resolution: resolution.clone(),
                    hunks,
                },
            },
            reply: JudgmentReply::Answer {
                value: serde_json::json!({ "scope_unchanged": true }),
                qualification,
            },
            outcome: JudgmentOutcome::Adopted,
            seq: Seq(2),
        });
        let original = facts.decisions[0].id.clone();
        facts.decisions.push(crate::decision::Decision {
            id: DecisionId::from("derived-approval"),
            claim: Some(parent_claim),
            kind: DecisionKind::DerivedApproval {
                original,
                new_source: candidate.id.clone(),
                resolution_diff: Digest::of(&resolution),
                reviewer_evidence: EvidenceId::from("scope-review"),
                judgment: crate::ids::JudgmentId::from("scope-judgment"),
                authorization_version: facts.authorization.version,
            },
            seq: Seq(3),
        });
        (facts, sc, candidate)
    }

    #[test]
    fn ship_eligibility_can_create_binding_when_all_inputs_hold() {
        let sc = ship(false);
        let result = ship_eligibility_from_inputs(&inputs(&sc), &sc, CommitId::from("source"));
        assert!(
            matches!(result, ShipEligibility::Eligible(binding) if binding.expected_target() == &sc.expected_target && binding.expected_result() == &crate::git_operation::ExpectedResult::ResultTree(sc.result_tree.clone()))
        );
    }

    #[test]
    fn ship_eligibility_allows_conflict_with_approved_resolution_child() {
        let sc = ship(true);
        let mut input = inputs(&sc);
        input.has_approved_conflict_resolution_child = true;

        assert!(matches!(
            ship_eligibility_from_inputs(&input, &sc, CommitId::from("source")),
            ShipEligibility::Eligible(_)
        ));
    }

    #[test]
    fn ship_eligibility_inputs_cover_every_ship_blocker() {
        let sc = ship(false);
        let base = inputs(&sc);
        let cases = [
            {
                let mut x = base.clone();
                x.satisfied_criteria.clear();
                (
                    x,
                    ShipBlocker::CriterionNotSatisfied(AcceptanceCriterionId("AC-1".into())),
                )
            },
            {
                let mut x = base.clone();
                x.integration_evidence.clear();
                (
                    x,
                    ShipBlocker::IntegrationEvidenceMissing(GateIdentity(Digest([5; 32]))),
                )
            },
            {
                let mut x = base.clone();
                x.integration_evidence[0] = integration(&sc, false, true);
                (
                    x,
                    ShipBlocker::IntegrationEvidenceFailed(EvidenceId("integration".into())),
                )
            },
            {
                let mut x = base.clone();
                x.integration_evidence[0] = integration(&sc, true, false);
                (
                    x,
                    ShipBlocker::IntegrationEvidenceMissing(GateIdentity(Digest([5; 32]))),
                )
            },
            {
                let mut x = base.clone();
                x.approval = None;
                (x, ShipBlocker::ApprovalMissing)
            },
            {
                let mut x = base.clone();
                x.approval = Some((
                    DecisionId("approval".into()),
                    ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SpecChanged),
                ));
                (
                    x,
                    ShipBlocker::ApprovalNeedsRenewal(ApprovalRenewalReason::SpecChanged),
                )
            },
            {
                let mut x = base.clone();
                x.is_queue_head = false;
                (x, ShipBlocker::NotQueueHead)
            },
            {
                let mut x = base.clone();
                x.actual_target = CommitId::from("moved");
                (
                    x,
                    ShipBlocker::TargetMoved {
                        expected: CommitId::from("target"),
                        actual: CommitId::from("moved"),
                    },
                )
            },
        ];
        for (input, expected) in cases {
            assert!(
                matches!(ship_eligibility_from_inputs(&input,&sc,CommitId::from("source")), ShipEligibility::NotEligible(blockers) if blockers.contains(&expected))
            );
        }
        let conflict = ship(true);
        assert!(
            matches!(ship_eligibility_from_inputs(&inputs(&conflict),&conflict,CommitId::from("source")), ShipEligibility::NotEligible(blockers) if blockers.contains(&ShipBlocker::Conflict))
        );
    }

    #[test]
    fn ship_eligibility_marks_accepted_evidence_not_applicable_for_surface_pin_or_freshness() {
        let sc = ship(false);
        let base = inputs(&sc);
        let mut surface_changed = base.clone();
        surface_changed.current_surfaces =
            SubjectSurfaces::new(BTreeMap::from([(Surface::Base, Digest([99; 32]))]), Seq(1));
        let mut unpinned = base.clone();
        unpinned.pinned_gates.clear();
        let mut stale = base.clone();
        stale.integration_evidence[0].freshness =
            Some(crate::evidence::FreshnessRule::ValidUntilSeq(Seq(0)));
        let cases = [surface_changed, unpinned, stale];
        for input in cases {
            assert_eq!(
                ship_eligibility_from_inputs(&input, &sc, CommitId::from("source")),
                ShipEligibility::NotEligible(vec![ShipBlocker::IntegrationEvidenceNotApplicable(
                    EvidenceId("integration".into())
                )])
            );
        }
    }

    #[test]
    fn ship_eligibility_blockers_follow_spec_order_and_report_applicability_and_verdict() {
        let sc = ship(true);
        let mut input = inputs(&sc);
        input.actual_target = CommitId::from("moved");
        input.is_queue_head = false;
        input.satisfied_criteria.clear();
        input.integration_evidence[0]
            .required_surfaces
            .insert(Surface::Base, Digest([0; 32]));
        input.integration_evidence[0].verdict = EvidenceVerdict::Fail { findings: vec![] };
        input.approval = None;
        assert_eq!(
            ship_eligibility_from_inputs(&input, &sc, CommitId::from("source")),
            ShipEligibility::NotEligible(vec![
                ShipBlocker::TargetMoved {
                    expected: CommitId::from("target"),
                    actual: CommitId::from("moved"),
                },
                ShipBlocker::NotQueueHead,
                ShipBlocker::Conflict,
                ShipBlocker::CriterionNotSatisfied(AcceptanceCriterionId("AC-1".into())),
                ShipBlocker::IntegrationEvidenceNotApplicable(EvidenceId("integration".into())),
                ShipBlocker::IntegrationEvidenceFailed(EvidenceId("integration".into())),
                ShipBlocker::ApprovalMissing,
            ])
        );
    }

    #[test]
    fn ship_eligibility_uses_latest_accepted_integration_evidence() {
        let sc = ship(false);
        let mut input = inputs(&sc);
        let mut unaccepted = integration(&sc, true, false);
        unaccepted.id = EvidenceId("unaccepted-pass".into());
        input.integration_evidence = vec![unaccepted];
        assert!(matches!(
            ship_eligibility_from_inputs(&input, &sc, CommitId::from("source")),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceMissing(GateIdentity(Digest([5; 32]))))
        ));

        let mut older_failure = integration(&sc, false, true);
        older_failure.id = EvidenceId("older-failure".into());
        let mut newest_pass = integration(&sc, true, true);
        newest_pass.id = EvidenceId("newest-pass".into());
        input.integration_evidence = vec![older_failure, newest_pass];
        assert!(matches!(
            ship_eligibility_from_inputs(&input, &sc, CommitId::from("source")),
            ShipEligibility::Eligible(binding)
                if binding.integration_evidence() == [EvidenceId("newest-pass".into())]
        ));
    }

    #[test]
    fn m2_adv_11_ship_and_criterion_use_sequence_order_after_vector_permutation() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        facts.ship_candidates.push(sc.clone());
        let gate = integration_gate(&mut facts, "integration-sequence", true);
        let criterion = AcceptanceCriterion {
            id: AcceptanceCriterionId::from("AC-INTEGRATION-SEQUENCE"),
            statement: "integration passes".into(),
            verification: crate::spec::VerificationKind::MachineGate {
                gate: crate::ids::GateId::from("integration-sequence"),
            },
            gherkin: Vec::new(),
        };
        facts.spec.acceptance_criteria = vec![criterion.clone()];
        let stage = crate::plan::Stage {
            id: crate::ids::StageId::from("integration-stage"),
            persona: Persona::Reviewer,
            inputs: vec![crate::plan::StageInput::ShipCandidate],
            outputs: vec![crate::plan::StageOutput::Evidence {
                gate: crate::ids::GateId::from("integration-sequence"),
            }],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };
        let plan = facts.plan.as_mut().unwrap();
        plan.stages = vec![stage.clone()];
        plan.acceptance_mapping.insert(
            criterion.id.clone(),
            crate::plan::AcceptanceProducer::Stage(stage.id),
        );

        let mut old_failure = integration(&sc, false, true);
        old_failure.id = EvidenceId::from("old-failure-seq-10");
        old_failure.producer = EvidenceProducer::Gate { identity: gate };
        old_failure.criteria.insert(criterion.id.clone());
        let mut new_pass = integration(&sc, true, true);
        new_pass.id = EvidenceId::from("new-pass-seq-20");
        new_pass.producer = EvidenceProducer::Gate { identity: gate };
        new_pass.criteria.insert(criterion.id.clone());
        facts.evidence = vec![new_pass.clone(), old_failure.clone()];
        facts.evidence_seq = BTreeMap::from([
            (old_failure.id.clone(), Seq(10)),
            (new_pass.id.clone(), Seq(20)),
        ]);

        let evaluate_with_active_ship = |facts: &ClaimFacts| {
            let mut reconciled = crate::next_step::reconcile_from_facts(facts);
            reconciled.active_ship = Some(sc.clone());
            crate::next_step::evaluate_criteria(
                facts,
                &reconciled,
                &crate::next_step::DefinitionStatus {
                    ok: true,
                    problems: Vec::new(),
                    low_confidence: Vec::new(),
                },
            )
        };
        let original_criteria = evaluate_with_active_ship(&facts);
        assert!(matches!(
            original_criteria[0].verdict,
            CriterionVerdict::Satisfied { .. }
        ));
        let original_ship = ship_eligibility(
            &facts,
            &sc,
            facts.merge_queue.current_tip.clone(),
            &original_criteria,
        );
        assert!(matches!(original_ship, ShipEligibility::Eligible(_)));

        let mut permuted = facts.clone();
        permuted.evidence.reverse();
        assert_eq!(evaluate_with_active_ship(&permuted), original_criteria);
        assert_eq!(
            ship_eligibility(
                &permuted,
                &sc,
                permuted.merge_queue.current_tip.clone(),
                &original_criteria,
            ),
            original_ship
        );
    }

    #[test]
    fn m2_adv_27_unmapped_ship_required_gate_uses_pending_admission_filter() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        facts.ship_candidates.push(sc.clone());
        let gate = crate::gate::Gate {
            id: crate::ids::GateId::from("unmapped-ship-gate"),
            revision: crate::ids::GateRevision(1),
            how_to_execute: "verify ship surface".into(),
            required_environment: "test".into(),
            evidence_surfaces: BTreeSet::from([Surface::Spec]),
            ship_required: true,
            implementation_paths: BTreeSet::from(["src/ship.rs".into()]),
        };
        let identity = gate.identity();
        facts.gates.push(gate.clone());
        facts.plan = Some(crate::plan::Plan {
            id: crate::ids::PlanId::from("plan"),
            claim: facts.claim.id.clone(),
            revision: 1,
            spec_version: facts.spec.version,
            workflow: facts.workflow.identity(),
            stages: Vec::new(),
            gate_pins: vec![crate::plan::GatePin {
                gate: gate.id.clone(),
                revision: gate.revision,
            }],
            acceptance_mapping: BTreeMap::new(),
            merge_strategy: MergeStrategy::MergeCommit,
            required_closing_operations: BTreeSet::new(),
            tasks: Vec::new(),
            planning_risk: crate::plan::PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([3; 32]),
        });

        let mut evidence = integration(&sc, true, true);
        evidence.id = EvidenceId::from("m2-adv-27-unmapped-gate-pass");
        evidence.producer = EvidenceProducer::Gate { identity };
        evidence.origin = JobRef {
            job: JobId::from("m2-adv-27-unmapped-gate-origin"),
            attempt: 1,
        };
        evidence.required_surfaces = BTreeMap::from([(Surface::Spec, facts.spec.content_digest())]);
        let mut origin = facts.jobs[0].clone();
        origin.r#ref = evidence.origin.clone();
        origin.persona = Persona::Reviewer;
        origin.agent_model = evidence.provenance.agent_model.clone();
        origin.input.candidate_input = None;
        origin.input.ship_candidate_input = Some(ShipCandidateId::from("different-ship"));
        origin.input.expected_build = None;
        origin.input.seed_inputs.clear();
        let runtime = RuntimeEnvelope {
            runtime_instance_id: "m2-adv-27-gate-runtime".into(),
            pid: 27,
            process_start_time: 27,
            process_group_id: 27,
            nonce: "m2-adv-27-gate-nonce".into(),
        };
        origin.state = JobState::Launched(runtime.clone());
        origin.last_runtime_envelope = Some(runtime.clone());
        let result = JobResult {
            binding: JobResultBinding {
                job: origin.r#ref.clone(),
                stage_contract_digest: origin.stage_contract_digest,
                input_manifest_digest: origin.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: origin.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(30),
            terminal_exit: Some(0),
        };
        facts.jobs.push(origin);
        facts.pending_results.push(result);
        facts.evidence.push(evidence.clone());

        let surfaces = SubjectSurfaces::new(
            sc.surfaces(&facts.candidates[0], facts.spec.content_digest())
                .surfaces,
            facts.observed_seq,
        );
        let denied = crate::next_step::pending_evidence_admission_denials(&facts);
        assert!(denied.contains(&evidence.id));
        assert_eq!(
            latest_ship_gate_evidence(&facts, &sc, identity, &surfaces, &[identity], &denied),
            None,
            "unmapped ship_required evidence cannot bypass admission filtering"
        );
        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(gate.id.clone()))
        ));

        let mut admissible = facts.clone();
        let origin = admissible
            .jobs
            .iter_mut()
            .find(|job| job.r#ref == evidence.origin)
            .unwrap();
        origin.input.ship_candidate_input = Some(sc.id.clone());
        let result = admissible
            .pending_results
            .iter_mut()
            .find(|result| result.binding.job == evidence.origin)
            .unwrap();
        result.binding.input_manifest_digest = origin.input.digest();
        let denied = crate::next_step::pending_evidence_admission_denials(&admissible);
        assert!(!denied.contains(&evidence.id));
        assert!(latest_ship_gate_evidence(
            &admissible,
            &sc,
            identity,
            &surfaces,
            &[identity],
            &denied,
        )
        .is_some_and(|latest| matches!(latest.verdict, EvidenceVerdict::Pass)));
        assert!(matches!(
            ship_eligibility(&admissible, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));
    }

    #[test]
    fn m2_adv_11_integration_gate_sequence_order_is_independent_of_other_gates() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        facts.ship_candidates.push(sc.clone());
        let gate_g = integration_gate(&mut facts, "integration-g", true);
        let gate_h = integration_gate(&mut facts, "integration-h", true);
        let criterion = AcceptanceCriterion {
            id: AcceptanceCriterionId::from("AC-INTEGRATION-G-ORDER"),
            statement: "integration G passes".into(),
            verification: crate::spec::VerificationKind::MachineGate {
                gate: crate::ids::GateId::from("integration-g"),
            },
            gherkin: Vec::new(),
        };
        facts.spec.acceptance_criteria = vec![criterion.clone()];
        let stage = crate::plan::Stage {
            id: crate::ids::StageId::from("integration-g-stage"),
            persona: Persona::Reviewer,
            inputs: vec![crate::plan::StageInput::ShipCandidate],
            outputs: vec![crate::plan::StageOutput::Evidence {
                gate: crate::ids::GateId::from("integration-g"),
            }],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };
        let plan = facts.plan.as_mut().unwrap();
        plan.stages = vec![stage.clone()];
        plan.acceptance_mapping.insert(
            criterion.id.clone(),
            crate::plan::AcceptanceProducer::Stage(stage.id),
        );

        let mut old_failure = integration(&sc, false, true);
        old_failure.id = EvidenceId::from("z-old-failure-g");
        old_failure.producer = EvidenceProducer::Gate { identity: gate_g };
        old_failure.criteria.insert(criterion.id.clone());
        let mut new_pass = integration(&sc, true, true);
        new_pass.id = EvidenceId::from("a-new-pass-g");
        new_pass.producer = EvidenceProducer::Gate { identity: gate_g };
        new_pass.criteria.insert(criterion.id.clone());
        let mut unrelated_gate = integration(&sc, true, true);
        unrelated_gate.id = EvidenceId::from("m-pass-h-without-seq");
        unrelated_gate.producer = EvidenceProducer::Gate { identity: gate_h };
        facts.evidence = vec![old_failure.clone(), unrelated_gate, new_pass.clone()];
        facts.evidence_seq = BTreeMap::from([
            (old_failure.id.clone(), Seq(10)),
            (new_pass.id.clone(), Seq(20)),
        ]);

        let evaluate_with_active_ship = |facts: &ClaimFacts| {
            let mut reconciled = crate::next_step::reconcile_from_facts(facts);
            reconciled.active_ship = Some(sc.clone());
            crate::next_step::evaluate_criteria(
                facts,
                &reconciled,
                &crate::next_step::DefinitionStatus {
                    ok: true,
                    problems: Vec::new(),
                    low_confidence: Vec::new(),
                },
            )
        };
        let criteria = evaluate_with_active_ship(&facts);
        assert!(matches!(
            criteria[0].verdict,
            CriterionVerdict::Satisfied { .. }
        ));
        let eligibility = ship_eligibility(
            &facts,
            &sc,
            facts.merge_queue.current_tip.clone(),
            &criteria,
        );
        assert!(matches!(eligibility, ShipEligibility::Eligible(_)));

        facts.evidence.reverse();
        assert_eq!(evaluate_with_active_ship(&facts), criteria);
        assert_eq!(
            ship_eligibility(
                &facts,
                &sc,
                facts.merge_queue.current_tip.clone(),
                &criteria,
            ),
            eligibility
        );
    }

    #[test]
    fn approval_applicability_checks_work_diff_before_spec_version() {
        let src = source();
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("old-diff"),
            spec_version: 1,
            source_candidate: src.id.clone(),
            ship_candidate_id: None,
        };
        assert_eq!(
            approval_applicability(&approval, &src, &[], 2, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged)
        );
    }

    #[test]
    fn approval_applicability_reports_conflict_resolution_descendant() {
        let ancestor = source();
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("diff"),
            spec_version: 1,
            source_candidate: ancestor.id.clone(),
            ship_candidate_id: None,
        };
        let descendant = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("resolved-tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: Some(ancestor.id.clone()),
                origin: CandidateOrigin::ConflictResolution {
                    from: ancestor.id.clone(),
                    ship_candidate: ShipCandidateId("ship".into()),
                },
            },
            None,
        );
        assert_eq!(
            approval_applicability(
                &approval,
                &descendant,
                std::slice::from_ref(&ancestor),
                1,
                Ok(())
            ),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
                lineage: LineageRelation::ConflictResolutionDescendant,
            })
        );
    }

    #[test]
    fn unrelated_resync_lineage_is_not_mislabeled_as_approval_descendant() {
        let approved = source();
        let unrelated_parent = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("unrelated-parent"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        let unrelated_resync = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("unrelated-resync"),
                base: CommitId::from("new-base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: Some(unrelated_parent.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: unrelated_parent.id.clone(),
                    new_base: CommitId::from("new-base"),
                },
            },
            None,
        );
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("diff"),
            spec_version: 1,
            source_candidate: approved.id,
            ship_candidate_id: None,
        };
        assert_eq!(
            approval_applicability(&approval, &unrelated_resync, &[unrelated_parent], 1, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
                lineage: LineageRelation::Unrelated,
            })
        );
    }

    #[test]
    fn approval_follows_first_matching_parents_and_requires_the_ancestor_for_reuse() {
        let ancestor = source();
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("diff"),
            spec_version: 1,
            source_candidate: ancestor.id.clone(),
            ship_candidate_id: None,
        };
        let mut path = vec![ancestor];
        for i in 0..64 {
            let parent = path.last().unwrap().id.clone();
            let mut child = source();
            child.id = CandidateId(format!("child-{i}"));
            child.lineage = Lineage {
                parent: Some(parent.clone()),
                origin: CandidateOrigin::Resync {
                    from: parent,
                    new_base: CommitId::from("base"),
                },
            };
            path.push(child);
        }
        let src = path.pop().unwrap();
        let check = |rows: &[Candidate]| approval_applicability(&approval, &src, rows, 1, Ok(()));
        let changed = |lineage| {
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
                lineage,
            })
        };
        assert_eq!(
            check(&path[1..]),
            changed(LineageRelation::ResyncDescendant)
        );
        let via = std::iter::once(&src)
            .chain(path[1..].iter().rev())
            .map(|c| c.id.clone())
            .collect();
        let mut other = path[1].clone();
        other.lineage.origin = CandidateOrigin::ConflictResolution {
            from: path[0].id.clone(),
            ship_candidate: ShipCandidateId("ship".into()),
        };
        path.push(other);
        assert_eq!(
            check(&path),
            ApprovalApplicability::ReusableByLineage { via }
        );
        path.swap(1, 64);
        assert_eq!(
            check(&path),
            changed(LineageRelation::ConflictResolutionDescendant)
        );
        path[1].lineage.parent = Some(src.id.clone());
        assert_eq!(check(&path), changed(LineageRelation::Unrelated));
    }

    #[test]
    fn resync_lineage_rejects_parent_cycles() {
        let mut first = source();
        let second = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("second-tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: Some(first.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: first.id.clone(),
                    new_base: CommitId::from("base"),
                },
            },
            None,
        );
        first.lineage = Lineage {
            parent: Some(second.id.clone()),
            origin: CandidateOrigin::Resync {
                from: second.id.clone(),
                new_base: CommitId::from("base"),
            },
        };
        assert_eq!(
            resync_lineage(
                &CandidateId("not-in-cycle".into()),
                &first,
                &[first.clone(), second]
            ),
            None
        );
    }

    #[test]
    fn ship_candidate_identity_and_surfaces_are_deterministic() {
        let src = source();
        let first = ship(false);
        let second = ship(false);
        assert_eq!(first.id, second.id);
        let surfaces = first.surfaces(&src, Digest([9; 32]));
        assert_eq!(
            surfaces.surfaces[&Surface::IntegrationTree],
            Digest::of(&first.result_tree)
        );
        assert_eq!(
            surfaces.surfaces[&Surface::Base],
            Digest::of(&first.expected_target.commit)
        );
        assert_eq!(
            surfaces.surfaces[&Surface::WorkDiff],
            Digest::of(&WorkDiffId::from("diff"))
        );
        assert_eq!(surfaces.surfaces[&Surface::Spec], Digest([9; 32]));
        assert_eq!(surfaces.observed_seq, Seq(0));
    }

    #[test]
    fn indexed_hunks_require_one_enclosing_range_and_keep_first_violation() {
        let mut hunks: Vec<_> = (0..64)
            .rev()
            .map(|i| ConflictHunk {
                file: "a".into(),
                start: i,
                end: i + 1,
            })
            .collect();
        hunks.push(ConflictHunk {
            file: "b".into(),
            start: 0,
            end: u32::MAX,
        });
        hunks.push(ConflictHunk {
            file: "a".into(),
            start: 1,
            end: 20,
        });
        let region = |file: &str, start, end| DiffRegion {
            file: file.into(),
            start,
            end,
        };
        let mut diff = ResolutionDiff {
            regions: vec![region("a", 0, 1); 10],
        };
        diff.regions
            .extend([region("a", 15, 20), region("b", 0, u32::MAX)]);
        assert_eq!(
            resolution_within_hunks(&diff, &hunks),
            ResolutionSurface::WithinHunks
        );
        let first = region("a", 19, 21);
        diff.regions.extend([first.clone(), region("c", 0, 1)]);
        assert_eq!(
            resolution_within_hunks(&diff, &hunks),
            ResolutionSurface::OutsideHunks {
                first_violation: first
            }
        );
    }

    #[test]
    fn non_adjacent_hunks_keep_the_longest_prefix_in_each_file() {
        let mut hunks: Vec<_> = (0..80)
            .map(|start| ConflictHunk {
                file: "a".into(),
                start,
                end: start + 1,
            })
            .collect();
        let mut regions: Vec<_> = [65, 77]
            .into_iter()
            .cycle()
            .take(12)
            .map(|start| DiffRegion {
                file: "a".into(),
                start,
                end: start + 1,
            })
            .collect();
        // 反覆跨越不相鄰的區段後，核對同起點、被包含、局部重疊與換檔。
        for (file, start, end) in [("a", 3, 20), ("a", 3, 22), ("a", 17, 27), ("b", 3, 8)] {
            hunks.push(ConflictHunk {
                file: file.into(),
                start,
                end,
            });
            regions.push(DiffRegion {
                file: file.into(),
                start,
                end,
            });
        }
        let mut diff = ResolutionDiff { regions };
        // 同一批資料再依起點排序。最後一個起點 3 的區段屬於另一個檔案，
        // 不能蓋掉前面起點同為 3、終點為 22 的區段。
        let mut ordered = hunks.clone();
        ordered.sort_by_key(|h| h.start);
        assert_eq!(
            resolution_within_hunks(&diff, &ordered),
            ResolutionSurface::WithinHunks
        );
        assert_eq!(
            resolution_within_hunks(&diff, &hunks),
            ResolutionSurface::WithinHunks
        );
        let first = DiffRegion {
            file: "a".into(),
            start: 3,
            end: 23,
        };
        diff.regions.extend([
            first.clone(),
            DiffRegion {
                file: "b".into(),
                start: 3,
                end: 22,
            },
        ]);
        assert_eq!(
            resolution_within_hunks(&diff, &hunks),
            ResolutionSurface::OutsideHunks {
                first_violation: first
            }
        );
    }

    #[test]
    fn resolution_within_hunks_table_has_five_cases() {
        let hunk = ConflictHunk {
            file: "a.rs".into(),
            start: 10,
            end: 40,
        };
        let cases = [
            (
                ResolutionDiff {
                    regions: vec![DiffRegion {
                        file: "a.rs".into(),
                        start: 12,
                        end: 20,
                    }],
                },
                ResolutionSurface::WithinHunks,
            ),
            (
                ResolutionDiff {
                    regions: vec![DiffRegion {
                        file: "a.rs".into(),
                        start: 41,
                        end: 42,
                    }],
                },
                ResolutionSurface::OutsideHunks {
                    first_violation: DiffRegion {
                        file: "a.rs".into(),
                        start: 41,
                        end: 42,
                    },
                },
            ),
            (
                ResolutionDiff {
                    regions: vec![DiffRegion {
                        file: "a.rs".into(),
                        start: 30,
                        end: 50,
                    }],
                },
                ResolutionSurface::OutsideHunks {
                    first_violation: DiffRegion {
                        file: "a.rs".into(),
                        start: 30,
                        end: 50,
                    },
                },
            ),
            (
                ResolutionDiff {
                    regions: vec![DiffRegion {
                        file: "b.rs".into(),
                        start: 12,
                        end: 20,
                    }],
                },
                ResolutionSurface::OutsideHunks {
                    first_violation: DiffRegion {
                        file: "b.rs".into(),
                        start: 12,
                        end: 20,
                    },
                },
            ),
            (
                ResolutionDiff {
                    regions: vec![
                        DiffRegion {
                            file: "a.rs".into(),
                            start: 12,
                            end: 20,
                        },
                        DiffRegion {
                            file: "a.rs".into(),
                            start: 50,
                            end: 60,
                        },
                    ],
                },
                ResolutionSurface::OutsideHunks {
                    first_violation: DiffRegion {
                        file: "a.rs".into(),
                        start: 50,
                        end: 60,
                    },
                },
            ),
        ];
        assert_eq!(cases.len(), 5);
        for (resolution, expected) in cases {
            assert_eq!(
                resolution_within_hunks(&resolution, std::slice::from_ref(&hunk)),
                expected
            );
        }
    }

    #[test]
    fn approval_applicability_has_four_states() {
        let src = source();
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("diff"),
            spec_version: 1,
            source_candidate: src.id.clone(),
            ship_candidate_id: None,
        };
        assert_eq!(
            approval_applicability(&approval, &src, &[], 1, Ok(())),
            ApprovalApplicability::Reusable
        );
        assert_eq!(
            approval_applicability(&approval, &src, &[], 2, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SpecChanged)
        );
        assert_eq!(
            approval_applicability(&approval, &src, &[], 1, Err(GateIdentity(Digest([1; 32])))),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::GateNotPassed(
                GateIdentity(Digest([1; 32]))
            ))
        );
        let mut changed = src.clone();
        changed.identity = CandidateIdentity::Git {
            tree: TreeId::from("new"),
            base: CommitId::from("base"),
            work_diff: WorkDiffId::from("new diff"),
        };
        assert_eq!(
            approval_applicability(&approval, &changed, &[], 1, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::WorkDiffChanged)
        );
        let resync = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("new-tree"),
                base: CommitId::from("new-base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: Some(src.id.clone()),
                origin: CandidateOrigin::Resync {
                    from: src.id.clone(),
                    new_base: CommitId::from("new-base"),
                },
            },
            None,
        );
        assert_eq!(
            approval_applicability(&approval, &resync, std::slice::from_ref(&src), 1, Ok(())),
            ApprovalApplicability::ReusableByLineage {
                via: vec![resync.id.clone()]
            }
        );
        let unrelated = Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("other-tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            None,
        );
        assert_eq!(
            approval_applicability(&approval, &unrelated, &[], 1, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
                lineage: LineageRelation::Unrelated
            })
        );
    }

    #[test]
    fn ship_eligibility_uses_claim_facts_and_criterion_evaluations() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        let criterion = AcceptanceCriterionId::from("AC-1");
        facts.spec.acceptance_criteria = vec![crate::spec::AcceptanceCriterion {
            id: criterion.clone(),
            statement: "criterion".into(),
            verification: crate::spec::VerificationKind::MachineGate {
                gate: crate::ids::GateId::from("gate"),
            },
            gherkin: Vec::new(),
        }];

        let missing = ship_eligibility(&facts, &sc, CommitId::from("source"), &[]);
        assert!(matches!(
            missing,
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::CriterionNotSatisfied(criterion.clone()))
        ));

        let satisfied = ship_eligibility(
            &facts,
            &sc,
            CommitId::from("source"),
            &[AcceptanceCriterionEvaluation {
                id: criterion.clone(),
                verdict: CriterionVerdict::Satisfied {
                    evidence: EvidenceId::from("evidence"),
                },
            }],
        );

        assert!(matches!(
            satisfied,
            ShipEligibility::Eligible(binding)
                if binding.approval() == &DecisionId::from("final-approval")
                    && binding.source_commit() == &CommitId::from("source")
        ));
    }

    #[test]
    fn ship_eligibility_from_facts_selects_final_approval_and_checks_target_and_queue() {
        let sc = ship(false);
        let facts = facts_for(&sc);
        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(binding)
                if binding.approval() == &DecisionId::from("final-approval")
        ));

        let mut moved = facts.clone();
        moved.merge_queue.current_tip = CommitId::from("moved-tip");
        assert!(matches!(
            ship_eligibility(&moved, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::TargetMoved {
                    expected: sc.expected_target.commit.clone(),
                    actual: CommitId::from("moved-tip"),
                })
        ));

        let mut not_head = facts.clone();
        not_head.merge_queue.is_head = false;
        assert!(matches!(
            ship_eligibility(&not_head, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::NotQueueHead)
        ));

        let mut renewal = facts;
        if let DecisionKind::FinalApproval(approval) = &mut renewal.decisions[0].kind {
            approval.work_diff = crate::ids::WorkDiffId::from("stale-diff");
        }
        assert!(matches!(
            ship_eligibility(&renewal, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ApprovalNeedsRenewal(
                    ApprovalRenewalReason::WorkDiffChanged
                ))
        ));
    }

    #[test]
    fn ship_eligibility_from_facts_prefers_a_newer_final_approval_over_old_derived_approval() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        let mut newer_final = facts.decisions[0].clone();
        newer_final.id = DecisionId::from("new-final-approval");
        newer_final.seq = Seq(2);
        facts.decisions.push(newer_final);
        facts.decisions.push(crate::decision::Decision {
            id: DecisionId::from("stale-derived-approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::DerivedApproval {
                original: DecisionId::from("final-approval"),
                new_source: sc.source.clone(),
                resolution_diff: Digest([1; 32]),
                reviewer_evidence: EvidenceId::from("missing-review"),
                judgment: crate::ids::JudgmentId::from("missing-judgment"),
                authorization_version: 1,
            },
            seq: Seq(3),
        });

        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(binding)
                if binding.approval() == &DecisionId::from("new-final-approval")
        ));
    }

    #[test]
    fn ship_eligibility_from_facts_ignores_post_ship_git_snapshot_criterion() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        let criterion = AcceptanceCriterionId::from("post-ship-pr");
        facts.spec.acceptance_criteria = vec![crate::spec::AcceptanceCriterion {
            id: criterion.clone(),
            statement: "pull request exists after merge".into(),
            verification: crate::spec::VerificationKind::GitSnapshot {
                kind: crate::snapshot::SnapshotKind::PullRequest,
            },
            gherkin: Vec::new(),
        }];
        integration_gate(&mut facts, "post-ship-pin", false);
        facts.plan.as_mut().unwrap().acceptance_mapping.insert(
            criterion,
            crate::plan::AcceptanceProducer::GitSnapshot(
                crate::snapshot::SnapshotKind::PullRequest,
            ),
        );

        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));
    }

    #[test]
    fn ship_eligibility_from_facts_requires_only_pinned_integration_gates_and_classifies_evidence()
    {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        let pinned = integration_gate(&mut facts, "pinned-integration", true);
        let unpinned = integration_gate(&mut facts, "unpinned-integration", false);
        attach_integration_evidence(&mut facts, &sc, pinned, true);
        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));
        assert_ne!(pinned, unpinned);

        let mut missing = facts_for(&sc);
        let required = integration_gate(&mut missing, "required", true);
        assert!(matches!(
            ship_eligibility(&missing, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceMissing(required))
        ));

        let mut failed = facts_for(&sc);
        let required = integration_gate(&mut failed, "failed", true);
        attach_integration_evidence(&mut failed, &sc, required, false);
        assert!(matches!(
            ship_eligibility(&failed, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceFailed(
                    EvidenceId::from("integration")
                ))
        ));

        let mut not_applicable = facts_for(&sc);
        let required = integration_gate(&mut not_applicable, "not-applicable", true);
        attach_integration_evidence(&mut not_applicable, &sc, required, true);
        not_applicable.evidence[0]
            .required_surfaces
            .insert(Surface::Base, Digest([99; 32]));
        assert!(matches!(
            ship_eligibility(&not_applicable, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceNotApplicable(
                    EvidenceId::from("integration")
                ))
        ));

        let mut freshness_unknown = facts_for(&sc);
        let required = integration_gate(&mut freshness_unknown, "freshness", true);
        attach_integration_evidence(&mut freshness_unknown, &sc, required, true);
        freshness_unknown.evidence[0].freshness =
            Some(crate::evidence::FreshnessRule::ValidUntilSeq(Seq(99)));
        freshness_unknown.observed_seq = Seq(0);
        assert!(matches!(
            ship_eligibility(&freshness_unknown, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceNotApplicable(
                    EvidenceId::from("integration")
                ))
        ));
    }

    #[test]
    fn ship_eligibility_freshness_uses_claim_facts_observed_seq() {
        let sc = ship(false);
        let mut observed_fresh = facts_for(&sc);
        let required = integration_gate(&mut observed_fresh, "fresh-seq", true);
        attach_integration_evidence(&mut observed_fresh, &sc, required, true);
        observed_fresh.evidence[0].freshness =
            Some(crate::evidence::FreshnessRule::ValidUntilSeq(Seq(10)));
        observed_fresh.observed_seq = Seq(4);
        observed_fresh.snapshots.clear();
        assert!(matches!(
            ship_eligibility(&observed_fresh, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));

        let mut observed_expired = facts_for(&sc);
        let required = integration_gate(&mut observed_expired, "expired-seq", true);
        attach_integration_evidence(&mut observed_expired, &sc, required, true);
        observed_expired.evidence[0].freshness =
            Some(crate::evidence::FreshnessRule::ValidUntilSeq(Seq(10)));
        observed_expired.observed_seq = Seq(11);
        assert!(matches!(
            ship_eligibility(&observed_expired, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::IntegrationEvidenceNotApplicable(
                    EvidenceId::from("integration")
                ))
        ));
    }

    #[test]
    fn ship_eligibility_from_facts_reports_a_missing_source_candidate_explicitly() {
        let sc = ship(false);
        let mut facts = facts_for(&sc);
        integration_gate(&mut facts, "required", true);
        facts.candidates.clear();

        assert_eq!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(vec![ShipBlocker::SourceCandidateMissing])
        );
        assert_eq!(
            latest_approval(
                &facts,
                &sc,
                &BTreeSet::new(),
                &SubjectSurfaces::new(BTreeMap::new(), facts.observed_seq),
                &[],
                &BTreeSet::new(),
            ),
            Err(ShipBlocker::SourceCandidateMissing)
        );
    }

    #[test]
    fn ship_eligibility_from_facts_accepts_conflict_resolution_candidate_final_approval() {
        let (mut facts, prior_sc, candidate) = conflict_resolution_facts();
        facts
            .decisions
            .retain(|decision| !matches!(decision.kind, DecisionKind::DerivedApproval { .. }));
        let sc = ShipCandidate::new(
            prior_sc.claim.clone(),
            candidate.id.clone(),
            prior_sc.expected_target.clone(),
            prior_sc.strategy,
            prior_sc.result_tree.clone(),
            prior_sc.conflict.clone(),
            prior_sc.created_seq,
        );
        let CandidateOrigin::ConflictResolution { from, .. } = &candidate.lineage.origin else {
            unreachable!();
        };
        let tracked_candidate = facts
            .candidates
            .iter_mut()
            .find(|tracked| tracked.id == candidate.id)
            .unwrap();
        tracked_candidate.lineage.origin = CandidateOrigin::ConflictResolution {
            from: from.clone(),
            ship_candidate: sc.id.clone(),
        };
        facts.ship_candidates = vec![sc.clone()];
        let work_diff = match &candidate.identity {
            crate::candidate::CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            crate::candidate::CandidateIdentity::Blob { .. } => unreachable!(),
        };
        if let DecisionKind::FinalApproval(approval) = &mut facts.decisions[0].kind {
            approval.work_diff = work_diff;
            approval.spec_version = facts.spec.version;
            approval.source_candidate = candidate.id;
        }

        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));
    }

    #[test]
    fn m2_adv_33_derived_approval_rejects_reviewer_evidence_denied_this_round() {
        // §13.8 m2-adv-33：DerivedApproval 的 reviewer evidence 必須通過與 criterion 評估相同的可採過濾。
        let (facts, sc, candidate) = conflict_resolution_facts();
        let resolved_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            candidate.id.clone(),
            sc.expected_target.clone(),
            sc.strategy,
            TreeId::from("resolved-tree"),
            None,
            Seq(4),
        );
        let derived = facts
            .decisions
            .iter()
            .find(|decision| matches!(decision.kind, DecisionKind::DerivedApproval { .. }))
            .unwrap()
            .clone();
        let reuses_derived = |facts: &ClaimFacts| {
            matches!(
                ship_eligibility(facts, &resolved_ship, CommitId::from("source"), &[]),
                ShipEligibility::Eligible(binding)
                    if binding.approval() == &DecisionId::from("derived-approval")
            )
        };

        // 把 scope-review 的 origin 換成真正的 reviewer job，並附一筆可對帳的 pending result。
        let with_reviewer_origin = |candidate_input: CandidateId, runtime_id: &str| {
            let mut facts = facts.clone();
            let origin_ref = JobRef {
                job: JobId::from("m2-adv-33-scope-reviewer"),
                attempt: 1,
            };
            let evidence = facts
                .evidence
                .iter_mut()
                .find(|evidence| evidence.id == EvidenceId::from("scope-review"))
                .unwrap();
            evidence.origin = origin_ref.clone();
            let provenance_model = evidence.provenance.agent_model.clone();
            let mut origin = facts.jobs[0].clone();
            origin.r#ref = origin_ref.clone();
            origin.persona = Persona::Reviewer;
            origin.agent_model = provenance_model;
            origin.input.candidate_input = Some(candidate_input);
            origin.input.ship_candidate_input = None;
            origin.input.expected_build = None;
            origin.input.seed_inputs.clear();
            let runtime = RuntimeEnvelope {
                runtime_instance_id: "m2-adv-33-runtime".into(),
                pid: 33,
                process_start_time: 33,
                process_group_id: 33,
                nonce: "m2-adv-33-nonce".into(),
            };
            origin.state = JobState::Launched(runtime.clone());
            origin.last_runtime_envelope = Some(runtime);
            let result = JobResult {
                binding: JobResultBinding {
                    job: origin_ref,
                    stage_contract_digest: origin.stage_contract_digest,
                    input_manifest_digest: origin.input.digest(),
                    runtime_instance_id: runtime_id.into(),
                    resolved_agent_model: origin.agent_model.clone(),
                    actual_build: None,
                },
                outcome: JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                },
                used_skills: Vec::new(),
                result_seq: Seq(40),
                terminal_exit: Some(0),
            };
            facts.jobs.push(origin);
            facts.pending_results.push(result);
            facts
        };

        // 正例：origin 測的就是 resolution candidate、結果可套用 → 不被否決，DerivedApproval 可沿用。
        let admissible = with_reviewer_origin(candidate.id.clone(), "m2-adv-33-runtime");
        let none_denied = crate::next_step::pending_evidence_admission_denials(&admissible);
        assert!(!none_denied.contains(&EvidenceId::from("scope-review")));
        assert!(derived_approval_is_valid(
            &admissible,
            &derived,
            &admissible.claim.id,
            &candidate.id,
            &none_denied
        ));
        assert!(conflict_resolution_candidate_is_approved(
            &admissible,
            &candidate,
            &none_denied
        ));

        // 反例零：reviewer evidence 未接受 → 不得沿用（即使沒有任何 pending result）。
        let mut unaccepted = facts.clone();
        unaccepted
            .evidence
            .iter_mut()
            .find(|evidence| evidence.id == EvidenceId::from("scope-review"))
            .unwrap()
            .accepted = false;
        let unaccepted_denied = crate::next_step::pending_evidence_admission_denials(&unaccepted);
        assert!(!derived_approval_is_valid(
            &unaccepted,
            &derived,
            &unaccepted.claim.id,
            &candidate.id,
            &unaccepted_denied
        ));
        assert!(!reuses_derived(&unaccepted));
        assert!(reuses_derived(&admissible));

        // 反例一：結果的 runtime instance 不符 → HistoryOnly → 本輪否決。
        let history_only = with_reviewer_origin(candidate.id.clone(), "foreign-runtime");
        let denied = crate::next_step::pending_evidence_admission_denials(&history_only);
        assert!(denied.contains(&EvidenceId::from("scope-review")));
        assert!(!derived_approval_is_valid(
            &history_only,
            &derived,
            &history_only.claim.id,
            &candidate.id,
            &denied
        ));
        assert!(!conflict_resolution_candidate_is_approved(
            &history_only,
            &candidate,
            &denied
        ));
        assert!(!reuses_derived(&history_only));

        // 反例二：origin 測的是另一個 candidate（subject 不是 job 的輸入）→ admission 否決。
        let other_input = facts
            .candidates
            .iter()
            .find(|tracked| tracked.id != candidate.id)
            .unwrap()
            .id
            .clone();
        let subject_mismatch = with_reviewer_origin(other_input, "m2-adv-33-runtime");
        let denied = crate::next_step::pending_evidence_admission_denials(&subject_mismatch);
        assert!(denied.contains(&EvidenceId::from("scope-review")));
        assert!(!derived_approval_is_valid(
            &subject_mismatch,
            &derived,
            &subject_mismatch.claim.id,
            &candidate.id,
            &denied
        ));
        assert!(!conflict_resolution_candidate_is_approved(
            &subject_mismatch,
            &candidate,
            &denied
        ));
        assert!(!reuses_derived(&subject_mismatch));
    }

    #[test]
    fn ship_eligibility_from_facts_checks_derived_approval_bindings() {
        let (facts, sc, candidate) = conflict_resolution_facts();
        let derived = facts
            .decisions
            .iter()
            .find(|decision| matches!(decision.kind, DecisionKind::DerivedApproval { .. }))
            .unwrap();
        assert!(derived_approval_is_valid(
            &facts,
            derived,
            &facts.claim.id,
            &candidate.id,
            &crate::next_step::pending_evidence_admission_denials(&facts),
        ));
        assert!(matches!(
            ship_eligibility(&facts, &sc, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(_)
        ));

        let resolved_ship = ShipCandidate::new(
            facts.claim.id.clone(),
            candidate.id.clone(),
            sc.expected_target.clone(),
            sc.strategy,
            TreeId::from("resolved-tree"),
            None,
            Seq(4),
        );
        assert!(matches!(
            ship_eligibility(&facts, &resolved_ship, CommitId::from("source"), &[]),
            ShipEligibility::Eligible(binding)
                if binding.approval() == &DecisionId::from("derived-approval")
                    && binding.approval_applicability() == &ApprovalApplicability::Reusable
        ));

        let mut stale_authorization = facts.clone();
        stale_authorization.authorization_latest_version += 1;
        let resolved_ship = ShipCandidate::new(
            stale_authorization.claim.id.clone(),
            candidate.id.clone(),
            sc.expected_target.clone(),
            sc.strategy,
            TreeId::from("resolved-tree"),
            None,
            Seq(4),
        );
        assert!(matches!(
            ship_eligibility(
                &stale_authorization,
                &resolved_ship,
                CommitId::from("source"),
                &[]
            ),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ApprovalNeedsRenewal(
                    ApprovalRenewalReason::SourceCandidateChanged {
                        lineage: LineageRelation::ConflictResolutionDescendant
                    }
                ))
        ));

        let mut stale_authorization_binding = facts.clone();
        let stale_derived = stale_authorization_binding
            .decisions
            .iter_mut()
            .find(|decision| matches!(decision.kind, DecisionKind::DerivedApproval { .. }))
            .unwrap();
        if let DecisionKind::DerivedApproval {
            authorization_version,
            ..
        } = &mut stale_derived.kind
        {
            *authorization_version += 1;
        }
        assert!(matches!(
            ship_eligibility(
                &stale_authorization_binding,
                &sc,
                CommitId::from("source"),
                &[]
            ),
            ShipEligibility::NotEligible(blockers) if blockers.contains(&ShipBlocker::Conflict)
        ));

        for invalidation in 0..6 {
            let mut invalid = derived.clone();
            if let DecisionKind::DerivedApproval {
                original,
                new_source,
                resolution_diff,
                reviewer_evidence,
                judgment,
                authorization_version,
            } = &mut invalid.kind
            {
                match invalidation {
                    0 => *original = DecisionId::from("wrong-original"),
                    1 => *new_source = CandidateId::from("wrong-source"),
                    2 => *resolution_diff = Digest([99; 32]),
                    3 => *reviewer_evidence = EvidenceId::from("wrong-evidence"),
                    4 => *judgment = crate::ids::JudgmentId::from("wrong-judgment"),
                    5 => *authorization_version += 1,
                    _ => unreachable!(),
                }
            }
            assert!(!derived_approval_is_valid(
                &facts,
                &invalid,
                &facts.claim.id,
                &candidate.id,
                &crate::next_step::pending_evidence_admission_denials(&facts)
            ));

            let mut invalid_facts = facts.clone();
            let stored_derived = invalid_facts
                .decisions
                .iter_mut()
                .find(|decision| decision.id == derived.id)
                .unwrap();
            stored_derived.kind = invalid.kind;
            let resolved_ship = ShipCandidate::new(
                invalid_facts.claim.id.clone(),
                candidate.id.clone(),
                sc.expected_target.clone(),
                sc.strategy,
                TreeId::from("resolved-tree"),
                None,
                Seq(4),
            );
            assert!(matches!(
                ship_eligibility(&invalid_facts, &resolved_ship, CommitId::from("source"), &[]),
                ShipEligibility::NotEligible(blockers)
                    if blockers.contains(&ShipBlocker::ApprovalNeedsRenewal(
                        ApprovalRenewalReason::SourceCandidateChanged {
                            lineage: LineageRelation::ConflictResolutionDescendant
                        }
                    ))
            ));
        }

        let mut not_adopted = facts.clone();
        not_adopted.judgments[0].outcome = JudgmentOutcome::Fallback;
        let resolved_ship = ShipCandidate::new(
            not_adopted.claim.id.clone(),
            candidate.id.clone(),
            sc.expected_target.clone(),
            sc.strategy,
            TreeId::from("resolved-tree"),
            None,
            Seq(4),
        );
        assert!(matches!(
            ship_eligibility(&not_adopted, &resolved_ship, CommitId::from("source"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ApprovalNeedsRenewal(
                    ApprovalRenewalReason::SourceCandidateChanged {
                        lineage: LineageRelation::ConflictResolutionDescendant
                    }
                ))
        ));
    }
}

#[cfg(test)]
mod wp5_ship_eligibility_tests {
    use super::*;
    use crate::candidate::{CandidateIdentity, Surface};
    use crate::decision::{Decision, DecisionKind, FinalApproval};
    use crate::evidence::{
        Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict, Provenance,
    };
    use crate::gate::Gate;
    use crate::ids::{DecisionId, GateId, GateRevision, Seq, TreeId};
    use crate::persona::Persona;
    use crate::workflow::{KindParams, WorkflowKind};
    use std::collections::BTreeSet;
    use thala_testkit::builders::ClaimFactsBuilder;

    fn facts_and_ship() -> (ClaimFacts, ShipCandidate) {
        let encoded = serde_json::to_value(
            ClaimFactsBuilder::development_m2()
                .accepted_candidate("source-tree", "T0")
                .build(),
        )
        .unwrap();
        let mut facts: ClaimFacts = serde_json::from_value(encoded).unwrap();
        let source = facts.candidates[0].clone();
        let work_diff = match &source.identity {
            CandidateIdentity::Git { work_diff, .. } => work_diff.clone(),
            CandidateIdentity::Blob { .. } => unreachable!("fixture source is Git"),
        };
        let target = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: facts.merge_queue.current_tip.clone(),
        };
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            source.id.clone(),
            target,
            MergeStrategy::MergeCommit,
            TreeId::from("integration-tree"),
            None,
            Seq(100),
        );
        facts.ship_candidates.push(ship.clone());
        facts.merge_queue.position = Some(0);
        facts.merge_queue.is_head = true;
        facts.decisions.push(Decision {
            id: DecisionId::from("approval"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff,
                spec_version: facts.spec.version,
                source_candidate: source.id,
                ship_candidate_id: None,
            }),
            seq: Seq(101),
        });
        let required_gate = Gate {
            id: GateId::from("ship-gate"),
            revision: GateRevision(1),
            how_to_execute: "check".into(),
            required_environment: String::new(),
            evidence_surfaces: BTreeSet::from([Surface::Base]),
            ship_required: true,
            implementation_paths: BTreeSet::from(["ci/check.sh".into()]),
        };
        facts
            .plan
            .as_mut()
            .unwrap()
            .gate_pins
            .push(crate::plan::GatePin {
                gate: required_gate.id.clone(),
                revision: required_gate.revision,
            });
        facts.gate_sources.insert(
            required_gate.identity(),
            facts.merge_queue.current_tip.clone(),
        );
        facts.gates.push(required_gate);
        (facts, ship)
    }

    fn ship_gate_evidence(
        facts: &ClaimFacts,
        ship: &ShipCandidate,
        producer: EvidenceProducer,
        id: &str,
    ) -> Evidence {
        let source = facts
            .candidates
            .iter()
            .find(|candidate| candidate.id == ship.source)
            .unwrap();
        let spec_digest = facts
            .latest_spec
            .as_ref()
            .unwrap_or(&facts.spec)
            .content_digest();
        Evidence {
            id: EvidenceId::from(id),
            claim: facts.claim.id.clone(),
            subject: EvidenceSubject::ShipCandidate(ship.id.clone()),
            producer,
            criteria: BTreeSet::new(),
            required_surfaces: ship.surfaces(source, spec_digest).surfaces,
            verdict: EvidenceVerdict::Pass,
            origin: facts.jobs[0].r#ref.clone(),
            provenance: Provenance {
                agent_model: facts.jobs[0].agent_model.clone(),
                persona: Persona::Reviewer,
                workflow_kind: facts.workflow.kind,
                candidate_origin: None,
            },
            freshness: None,
            accepted: true,
        }
    }

    #[test]
    fn c4_ship_eligibility_blocks_when_latest_ship_gate_is_not_passed() {
        let (facts, ship) = facts_and_ship();
        let result = ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]);
        let ShipEligibility::NotEligible(blockers) = result else {
            panic!("ship eligibility must fail without the required ship gate")
        };
        let gate = blockers
            .iter()
            .position(|blocker| {
                blocker == &ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate"))
            })
            .expect("missing required ship gate blocker");
        let criterion = blockers
            .iter()
            .position(|blocker| matches!(blocker, ShipBlocker::CriterionNotSatisfied(_)))
            .expect("criterion blockers remain earlier");
        let integration = blockers
            .iter()
            .position(|blocker| matches!(blocker, ShipBlocker::IntegrationEvidenceMissing(_)))
            .expect("integration blockers remain later");
        assert!(criterion < gate && gate < integration);
    }

    #[test]
    fn ship_gate_fail_verdict_blocks_eligibility() {
        let (mut facts, ship) = facts_and_ship();
        let pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("ship-gate"))
            .unwrap()
            .identity();
        let mut failed = ship_gate_evidence(
            &facts,
            &ship,
            EvidenceProducer::Gate { identity: pin },
            "ship-gate-fail",
        );
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        facts.evidence.push(failed);

        assert!(matches!(
            ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));
    }

    #[test]
    fn ship_gate_evidence_with_mixed_sequence_availability_uses_m1_order_as_a_group() {
        let (mut facts, ship) = facts_and_ship();
        let pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("ship-gate"))
            .unwrap()
            .identity();
        let mut passed = ship_gate_evidence(
            &facts,
            &ship,
            EvidenceProducer::Gate { identity: pin },
            "ship-gate-high-evidence-seq-pass",
        );
        let mut failed = ship_gate_evidence(
            &facts,
            &ship,
            EvidenceProducer::Gate { identity: pin },
            "ship-gate-m1-later-fail",
        );
        let fallback_origin = crate::job::JobRef {
            job: crate::ids::JobId::from("ship-gate-fallback-origin"),
            attempt: 1,
        };
        failed.origin = fallback_origin.clone();
        failed.verdict = EvidenceVerdict::Fail {
            findings: Vec::new(),
        };
        passed.origin = facts.jobs[0].r#ref.clone();
        facts.candidates[0].accepted.as_mut().unwrap().by_job = Some(fallback_origin);
        facts.candidates[0].accepted.as_mut().unwrap().seq = Seq(300);
        facts.evidence_seq.insert(passed.id.clone(), Seq(1_000));
        facts.evidence.extend([passed, failed.clone()]);

        assert!(matches!(
            ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));
    }

    #[test]
    fn ship_gate_pass_requires_the_current_plan_pin_and_gate_producer() {
        let (mut facts, ship) = facts_and_ship();
        let pin = facts
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("ship-gate"))
            .unwrap()
            .identity();
        facts.evidence.push(ship_gate_evidence(
            &facts,
            &ship,
            EvidenceProducer::Gate { identity: pin },
            "ship-gate-pass",
        ));
        let result = ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]);
        assert!(matches!(result, ShipEligibility::NotEligible(blockers)
            if !blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));

        let (mut unpinned, unpinned_ship) = facts_and_ship();
        unpinned
            .plan
            .as_mut()
            .unwrap()
            .gate_pins
            .retain(|pin| pin.gate != GateId::from("ship-gate"));
        let old_pin = crate::plan::GatePin {
            gate: GateId::from("ship-gate"),
            revision: GateRevision(1),
        }
        .identity();
        unpinned.evidence.push(ship_gate_evidence(
            &unpinned,
            &unpinned_ship,
            EvidenceProducer::Gate { identity: old_pin },
            "unpinned-pass",
        ));
        assert!(matches!(
            ship_eligibility(&unpinned, &unpinned_ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));

        let (mut old_revision, old_revision_ship) = facts_and_ship();
        let mut newer_gate = old_revision.gates.last().unwrap().clone();
        newer_gate.revision = GateRevision(2);
        old_revision.gates.push(newer_gate.clone());
        old_revision.evidence.push(ship_gate_evidence(
            &old_revision,
            &old_revision_ship,
            EvidenceProducer::Gate {
                identity: newer_gate.identity(),
            },
            "newer-unpinned-revision-pass",
        ));
        assert!(matches!(
            ship_eligibility(&old_revision, &old_revision_ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));

        let (mut non_gate, non_gate_ship) = facts_and_ship();
        non_gate.evidence.push(ship_gate_evidence(
            &non_gate,
            &non_gate_ship,
            EvidenceProducer::Reviewer { round: 1 },
            "reviewer-pass-is-not-a-gate-pass",
        ));
        assert!(matches!(
            ship_eligibility(&non_gate, &non_gate_ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::ShipGateNotPassed(GateId::from("ship-gate")))
        ));
    }

    #[test]
    fn eligibility_context_uses_pinned_gate_revision_after_reordering() {
        let (mut facts, ship) = facts_and_ship();
        let pinned_integration = Gate {
            id: GateId::from("revision-sensitive"),
            revision: GateRevision(1),
            how_to_execute: "integration check".into(),
            required_environment: String::new(),
            evidence_surfaces: BTreeSet::from([Surface::IntegrationTree]),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        };
        let unpinned_base_gate = Gate {
            revision: GateRevision(2),
            evidence_surfaces: BTreeSet::from([Surface::Base]),
            ..pinned_integration.clone()
        };
        facts
            .plan
            .as_mut()
            .unwrap()
            .gate_pins
            .push(crate::plan::GatePin {
                gate: pinned_integration.id.clone(),
                revision: pinned_integration.revision,
            });
        facts
            .gates
            .extend([pinned_integration.clone(), unpinned_base_gate.clone()]);

        let context = eligibility_context(&facts, &ship, &[]).unwrap();
        assert!(context
            .required_integration_gates
            .contains(&pinned_integration.identity()));
        assert!(!context
            .required_integration_gates
            .contains(&unpinned_base_gate.identity()));
        assert_eq!(
            pinned_gate_definition(&facts, &pinned_integration.id),
            Some(&pinned_integration)
        );

        facts.gates.reverse();
        let reordered = eligibility_context(&facts, &ship, &[]).unwrap();
        assert_eq!(
            reordered.required_integration_gates,
            context.required_integration_gates
        );
        assert_eq!(
            pinned_gate_definition(&facts, &pinned_integration.id),
            Some(&pinned_integration)
        );
    }

    #[test]
    fn ship_eligibility_requires_selection_for_generate_select_workflow() {
        let (mut facts, ship) = facts_and_ship();
        facts.workflow.kind = WorkflowKind::GenerateSelect;
        facts.workflow.params = KindParams::GenerateSelect {
            generators: 1,
            selection: crate::workflow::SelectionContract {
                selector: "review".into(),
                criteria: Vec::new(),
            },
        };
        let result = ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]);
        assert!(matches!(
            result,
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::SelectionMissing)
        ));
    }

    #[test]
    fn ship_eligibility_accepts_a_current_selection_for_generate_select_workflow() {
        let (mut facts, ship) = facts_and_ship();
        facts.workflow.kind = WorkflowKind::GenerateSelect;
        facts.workflow.params = KindParams::GenerateSelect {
            generators: 1,
            selection: crate::workflow::SelectionContract {
                selector: "review".into(),
                criteria: Vec::new(),
            },
        };
        let source = facts.candidates[0].id.clone();
        facts.decisions.push(Decision {
            id: DecisionId::from("current-selection"),
            claim: Some(facts.claim.id.clone()),
            kind: DecisionKind::CandidateSelected {
                selected: source.clone(),
                considered: BTreeSet::from([source]),
                selection_evidence: BTreeSet::new(),
                spec_version: facts.spec.version,
            },
            seq: Seq(200),
        });

        assert!(matches!(
            ship_eligibility(&facts, &ship, CommitId::from("source-commit"), &[]),
            ShipEligibility::NotEligible(blockers)
                if !blockers.contains(&ShipBlocker::SelectionMissing)
        ));
    }
}
