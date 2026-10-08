use crate::candidate::{Candidate, CandidateOrigin, SubjectSurfaces, Surface};
use crate::decision::{DecisionKind, FinalApproval};
use crate::digest::Digest;
use crate::evidence::{
    evidence_applicability, Applicability, Evidence, EvidenceProducer, EvidenceSubject,
    EvidenceVerdict,
};
use crate::facts::ClaimFacts;
use crate::gate::GateIdentity;
use crate::ids::{
    AcceptanceCriterionId, BranchName, CandidateId, ClaimId, CommitId, DecisionId, EvidenceId,
    RepoId, Seq, ShipCandidateId, TreeId,
};
use crate::next_step::{AcceptanceCriterionEvaluation, CriterionVerdict};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    MergeCommit,
    Squash,
    Rebase,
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
    ApprovalMissing,
    ApprovalNeedsRenewal(ApprovalRenewalReason),
    NotQueueHead,
    TargetMoved {
        expected: CommitId,
        actual: CommitId,
    },
    Conflict,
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
    let mut visited = Vec::new();
    let mut conflict_resolution_seen = false;
    let mut resync_only = true;
    loop {
        if &cursor.id == ancestor {
            return if conflict_resolution_seen {
                LineageRelation::ConflictResolutionDescendant
            } else if resync_only {
                LineageRelation::ResyncDescendant
            } else {
                LineageRelation::Unrelated
            };
        }
        if visited.contains(&cursor.id) {
            return LineageRelation::Unrelated;
        }
        visited.push(cursor.id.clone());
        match &cursor.lineage.origin {
            crate::candidate::CandidateOrigin::Resync { .. } => {}
            crate::candidate::CandidateOrigin::ConflictResolution { .. } => {
                conflict_resolution_seen = true;
                resync_only = false;
            }
            _ => return LineageRelation::Unrelated,
        }
        let Some(parent) = cursor.lineage.parent.as_ref() else {
            return LineageRelation::Unrelated;
        };
        if parent == ancestor {
            return if conflict_resolution_seen {
                LineageRelation::ConflictResolutionDescendant
            } else if resync_only {
                LineageRelation::ResyncDescendant
            } else {
                LineageRelation::Unrelated
            };
        }
        let Some(parent_candidate) = lineage.iter().find(|candidate| &candidate.id == parent)
        else {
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
    let mut visited = Vec::new();
    let mut cursor = src;
    loop {
        if visited.contains(&cursor.id) {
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
        visited.push(cursor.id.clone());
        path.push(cursor.id.clone());
        cursor = lineage.iter().find(|candidate| &candidate.id == parent)?;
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
    for region in &resolution.regions {
        let inside = hunks.iter().any(|hunk| {
            hunk.file == region.file && hunk.start <= region.start && region.end <= hunk.end
        });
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
    /// Ordered oldest to newest; `Evidence` itself has no sequence field.
    pub integration_evidence: Vec<Evidence>,
    pub current_surfaces: SubjectSurfaces,
    pub pinned_gates: Vec<GateIdentity>,
    pub approval: Option<(DecisionId, ApprovalApplicability)>,
    pub is_queue_head: bool,
    pub has_approved_conflict_resolution_child: bool,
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
    evaluate_ship_eligibility(&eligibility_context(facts, sc, evals), sc, source_commit)
}

fn eligibility_context(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    evals: &[AcceptanceCriterionEvaluation],
) -> EligibilityContext {
    let required_criteria = facts
        .spec
        .acceptance_criteria
        .iter()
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
    let required_integration_gates = facts
        .gates
        .iter()
        .filter(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
        .map(|gate| gate.identity())
        .filter(|identity| pinned_gates.contains(identity))
        .collect();
    let observed_seq = facts
        .snapshots
        .values()
        .map(|snapshot| snapshot.observed_seq)
        .max()
        .unwrap_or(Seq(0));
    let current_surfaces = facts
        .candidates
        .iter()
        .find(|candidate| candidate.id == sc.source)
        .map(|source| {
            let projected = sc.surfaces(source, facts.spec.content_digest());
            SubjectSurfaces::new(projected.surfaces, observed_seq)
        })
        .unwrap_or_else(|| SubjectSurfaces::new(BTreeMap::new(), observed_seq));
    let approval = latest_approval(
        facts,
        sc,
        &required_integration_gates,
        &current_surfaces,
        &pinned_gates,
    );
    let has_approved_conflict_resolution_child = facts.children.iter().any(|child| {
        let Some(candidate_id) = &child.terminal_candidate else {
            return false;
        };
        let Some(candidate) = facts
            .candidates
            .iter()
            .find(|candidate| &candidate.id == candidate_id)
        else {
            return false;
        };
        if !matches!(
            &candidate.lineage.origin,
            CandidateOrigin::ConflictResolution { ship_candidate, .. } if ship_candidate == &sc.id
        ) {
            return false;
        }
        facts.decisions.iter().any(|decision| {
            (decision.claim == Some(child.id.clone())
                && matches!(
                    &decision.kind,
                    DecisionKind::FinalApproval(approval)
                        if approval.source_candidate == candidate.id
                ))
                || matches!(
                    &decision.kind,
                    DecisionKind::DerivedApproval { new_source, .. }
                        if new_source == &candidate.id
                )
        })
    });
    EligibilityContext {
        required_criteria,
        satisfied_criteria,
        required_integration_gates,
        integration_evidence: facts.evidence.clone(),
        current_surfaces,
        pinned_gates,
        approval,
        is_queue_head: facts.merge_queue.is_head,
        has_approved_conflict_resolution_child,
        actual_target: facts.merge_queue.current_tip.clone(),
    }
}

fn latest_approval(
    facts: &ClaimFacts,
    sc: &ShipCandidate,
    required_gates: &BTreeSet<GateIdentity>,
    current_surfaces: &SubjectSurfaces,
    pinned_gates: &[GateIdentity],
) -> Option<(DecisionId, ApprovalApplicability)> {
    let decision = facts
        .decisions
        .iter()
        .filter(|decision| decision.claim.as_ref() == Some(&facts.claim.id))
        .filter(|decision| match &decision.kind {
            DecisionKind::FinalApproval(_) => true,
            DecisionKind::DerivedApproval { new_source, .. } => new_source == &sc.source,
            _ => false,
        })
        .max_by_key(|decision| decision.seq)?;
    match &decision.kind {
        DecisionKind::FinalApproval(approval) => {
            let source = facts
                .candidates
                .iter()
                .find(|candidate| candidate.id == sc.source)?;
            let first_unpassed_gate = required_gates.iter().find(|gate| {
                !facts.evidence.iter().rev().any(|evidence| {
                    evidence.accepted
                        && evidence.subject == EvidenceSubject::ShipCandidate(sc.id.clone())
                        && evidence.producer == (EvidenceProducer::Gate { identity: **gate })
                        && evidence_applicability(
                            evidence,
                            &EvidenceSubject::ShipCandidate(sc.id.clone()),
                            current_surfaces,
                            pinned_gates,
                        ) == Applicability::Applicable
                        && matches!(evidence.verdict, EvidenceVerdict::Pass)
                })
            });
            let integration_all_pass = first_unpassed_gate.map_or(Ok(()), |gate| Err(*gate));
            Some((
                decision.id.clone(),
                approval_applicability(
                    approval,
                    source,
                    &facts.candidates,
                    facts.spec.version,
                    integration_all_pass,
                ),
            ))
        }
        DecisionKind::DerivedApproval { .. } => {
            Some((decision.id.clone(), ApprovalApplicability::Reusable))
        }
        _ => None,
    }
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
    if sc.conflict.is_some() && !inputs.has_approved_conflict_resolution_child {
        blockers.push(ShipBlocker::Conflict);
    }
    for criterion in inputs
        .required_criteria
        .difference(&inputs.satisfied_criteria)
    {
        blockers.push(ShipBlocker::CriterionNotSatisfied(criterion.clone()));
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
                let applicable = evidence_applicability(
                    evidence,
                    &EvidenceSubject::ShipCandidate(sc.id.clone()),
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
            blockers.push(ShipBlocker::ApprovalNeedsRenewal(reason.clone()));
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
            integration_evidence: inputs.integration_evidence.clone(),
            current_surfaces: inputs.current_surfaces.clone(),
            pinned_gates: inputs.pinned_gates.clone(),
            approval: inputs.approval.clone(),
            is_queue_head: inputs.is_queue_head,
            has_approved_conflict_resolution_child: inputs.has_approved_conflict_resolution_child,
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
    use crate::job::JobRef;
    use crate::persona::Persona;
    use crate::workflow::WorkflowKind;
    use std::collections::BTreeMap;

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
            required_surfaces: BTreeMap::from([(
                Surface::Base,
                Digest::of(&sc.expected_target.commit),
            )]),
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
                BTreeMap::from([(Surface::Base, Digest::of(&sc.expected_target.commit))]),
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
    fn approval_applicability_checks_work_diff_before_spec_version() {
        let src = source();
        let approval = FinalApproval {
            work_diff: WorkDiffId::from("old-diff"),
            spec_version: 1,
            source_candidate: src.id.clone(),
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
        };
        assert_eq!(
            approval_applicability(&approval, &unrelated_resync, &[unrelated_parent], 1, Ok(())),
            ApprovalApplicability::NeedsRenewal(ApprovalRenewalReason::SourceCandidateChanged {
                lineage: LineageRelation::Unrelated,
            })
        );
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
        let mut facts = crate::facts::tests::test_claim_facts();
        let sc = ship(false);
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
            ShipEligibility::NotEligible(blockers)
                if blockers.contains(&ShipBlocker::NotQueueHead)
                    && !blockers.contains(&ShipBlocker::CriterionNotSatisfied(criterion))
        ));
    }
}
