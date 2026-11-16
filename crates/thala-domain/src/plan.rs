use crate::authorization::{Authorization, IndependenceRequirement};
use crate::digest::Digest;
use crate::gate::{ship_required_gate_ids, Gate, GateIdentity};
use crate::git_operation::GitOperationKind;
use crate::ids::{
    AcceptanceCriterionId, ChildName, ClaimId, CommitId, DomainError, GateId, GateRevision, PlanId,
    StageId,
};
use crate::persona::Persona;
use crate::ship_candidate::MergeStrategy;
use crate::snapshot::SnapshotKind;
use crate::spec::{Spec, VerificationKind};
use crate::workflow::{ProducerName, Workflow, WorkflowIdentity};
use crate::{
    evidence::{Evidence, EvidenceProducer, EvidenceSubject, EvidenceVerdict},
    skill::{SkillListSnapshot, SkillValidation},
};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: PlanId,
    pub claim: ClaimId,
    pub revision: u32,
    pub spec_version: u32,
    pub workflow: WorkflowIdentity,
    pub stages: Vec<Stage>,
    pub gate_pins: Vec<GatePin>,
    pub acceptance_mapping: BTreeMap<AcceptanceCriterionId, AcceptanceProducer>,
    pub merge_strategy: MergeStrategy,
    pub required_closing_operations: BTreeSet<GitOperationKind>,
    pub tasks: Vec<PlanTask>,
    pub planning_risk: PlanningRisk,
    pub skill_list_digest: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanTask {
    pub text: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub id: StageId,
    pub persona: Persona,
    pub inputs: Vec<StageInput>,
    pub outputs: Vec<StageOutput>,
    pub required_skill_digests: BTreeSet<Digest>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub required_skill_names: BTreeSet<String>,
}

impl Stage {
    pub fn contract_digest(&self) -> Digest {
        Digest::of(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageInput {
    Spec,
    CurrentCandidate,
    ShipCandidate,
    ChildOutput(ChildName),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageOutput {
    Candidate,
    Evidence { gate: GateId },
    Review,
    Plan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceProducer {
    Stage(StageId),
    ChildClaim(ChildName),
    GitSnapshot(SnapshotKind),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatePin {
    pub gate: GateId,
    pub revision: GateRevision,
}

impl GatePin {
    pub fn identity(&self) -> GateIdentity {
        GateIdentity(Digest::of(&(&self.gate, self.revision)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningRisk {
    pub sizing_not_green: bool,
    pub planner_uncertainty: bool,
    pub privileged_git_operation: bool,
    pub modifies_gate_infrastructure: bool,
    pub crosses_repo_or_domain: bool,
}

impl PlanningRisk {
    pub fn is_high(&self) -> bool {
        self.sizing_not_green
            || self.planner_uncertainty
            || self.privileged_git_operation
            || self.modifies_gate_infrastructure
            || self.crosses_repo_or_domain
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanValidation {
    Valid,
    ValidLowConfidence {
        missing_jev_fields: Vec<&'static str>,
    },
    Invalid(Vec<PlanValidationError>),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlanValidationWire {
    Valid,
    ValidLowConfidence { missing_jev_fields: Vec<String> },
    Invalid(Vec<PlanValidationError>),
}

impl<'de> Deserialize<'de> for PlanValidation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match PlanValidationWire::deserialize(deserializer)? {
            PlanValidationWire::Valid => Ok(Self::Valid),
            PlanValidationWire::ValidLowConfidence { missing_jev_fields } => {
                let missing_jev_fields = missing_jev_fields
                    .into_iter()
                    .map(|field| match field.as_str() {
                        "task_class" => Ok("task_class"),
                        "sizing_inputs" => Ok("sizing_inputs"),
                        "uncertainty" => Ok("uncertainty"),
                        "candidate_context" => Ok("candidate_context"),
                        "agent_model_context" => Ok("agent_model_context"),
                        _ => Err(serde::de::Error::custom(format!(
                            "unknown missing JEV field: {field}"
                        ))),
                    })
                    .collect::<Result<Vec<_>, D::Error>>()?;
                Ok(Self::ValidLowConfidence { missing_jev_fields })
            }
            PlanValidationWire::Invalid(errors) => Ok(Self::Invalid(errors)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanValidationError {
    CriterionWithoutId,
    CriterionUnmapped(AcceptanceCriterionId),
    AutomatedCriterionNotPinned(AcceptanceCriterionId),
    ReviewCriterionWithoutIndependence(AcceptanceCriterionId),
    GherkinThenUnmapped {
        criterion: AcceptanceCriterionId,
        then: String,
    },
    SpecVersionMismatch,
    WorkflowMismatch,
    StageIdDuplicate(StageId),
    UnknownStageInMapping(StageId),
    BindingCriterionUnknown(AcceptanceCriterionId),
    GatePinUnresolved(GatePin),
    GateSourceUnknown(GatePin),
    GateSourceNotOnTarget(GatePin),
    ShipGateNotPinned(GateId),
    ShipGateWithoutCriterion(GateId),
    GatePinDowngradeUnflagged(GatePin),
    RequiredSkillUnresolved {
        stage: StageId,
        name: String,
    },
    ProducerWithoutStage(ProducerName),
    PlanReviewMissing,
}

pub fn resolve_required_skills(
    names: &BTreeSet<String>,
    list: &SkillListSnapshot,
) -> Result<BTreeSet<Digest>, DomainError> {
    let mut resolved = BTreeSet::new();
    for name in names {
        let Some(entry) = list.entries.iter().find(|entry| &entry.name == name) else {
            return Err(DomainError::RequiredSkillUnresolved { name: name.clone() });
        };
        match &entry.validation {
            SkillValidation::Valid => {
                resolved.insert(entry.digest);
            }
            SkillValidation::Invalid { .. } => {
                return Err(DomainError::RequiredSkillUnresolved { name: name.clone() });
            }
        }
    }
    Ok(resolved)
}

#[allow(clippy::too_many_arguments)]
pub fn validate_plan_against_gates(
    plan: &Plan,
    previous: Option<&Plan>,
    gates: &[Gate],
    sources: &BTreeMap<GateIdentity, CommitId>,
    on_target: &dyn Fn(&CommitId) -> bool,
    skills: &SkillListSnapshot,
    spec: &Spec,
    workflow: &Workflow,
) -> Result<(), Vec<PlanValidationError>> {
    let mut errors = Vec::new();
    for pin in &plan.gate_pins {
        let Some(gate) = gates.iter().find(|gate| gate.identity() == pin.identity()) else {
            errors.push(PlanValidationError::GatePinUnresolved(pin.clone()));
            continue;
        };
        match sources.get(&gate.identity()) {
            None => errors.push(PlanValidationError::GateSourceUnknown(pin.clone())),
            Some(source) if !on_target(source) => {
                errors.push(PlanValidationError::GateSourceNotOnTarget(pin.clone()))
            }
            Some(_) => {}
        }
    }

    let ship_required = ship_required_gate_ids(gates);
    let criterion_gates: BTreeSet<_> = spec
        .acceptance_criteria
        .iter()
        .filter_map(|criterion| match &criterion.verification {
            VerificationKind::MachineGate { gate } => Some(gate.clone()),
            _ => None,
        })
        .collect();
    for id in &ship_required {
        if !plan.gate_pins.iter().any(|pin| &pin.gate == id) {
            errors.push(PlanValidationError::ShipGateNotPinned(id.clone()));
        }
        if !criterion_gates.contains(id) {
            errors.push(PlanValidationError::ShipGateWithoutCriterion(id.clone()));
        }
    }

    for pin in &plan.gate_pins {
        if plan.planning_risk.modifies_gate_infrastructure {
            continue;
        }
        let previous_revision = previous
            .and_then(|old| {
                old.gate_pins
                    .iter()
                    .find(|old_pin| old_pin.gate == pin.gate)
            })
            .map(|old_pin| old_pin.revision);
        let latest_required_revision = if ship_required.contains(&pin.gate) {
            gates
                .iter()
                .filter(|gate| gate.id == pin.gate)
                .map(|gate| gate.revision)
                .max()
        } else {
            None
        };
        if previous_revision.is_some_and(|revision| pin.revision < revision)
            || latest_required_revision.is_some_and(|revision| pin.revision < revision)
        {
            errors.push(PlanValidationError::GatePinDowngradeUnflagged(pin.clone()));
        }
    }

    for stage in &plan.stages {
        match resolve_required_skills(&stage.required_skill_names, skills) {
            Err(error) => {
                let name = match error {
                    DomainError::RequiredSkillUnresolved { name } => name,
                    other => other.to_string(),
                };
                errors.push(PlanValidationError::RequiredSkillUnresolved {
                    stage: stage.id.clone(),
                    name,
                });
            }
            Ok(resolved) => {
                // §13.8 wp5-dev-12：digest 漂移只在採信當下那份清單（`plan.skill_list_digest`）上才是
                // 錯誤；清單更新後舊 plan 不因此 PlanInvalid，新 job 依 §6.6 取聯集（§7.5(a)）。
                if plan.skill_list_digest != skills.list_digest() {
                    continue;
                }
                for digest in resolved.difference(&stage.required_skill_digests) {
                    if let Some(entry) = skills.entries.iter().find(|entry| entry.digest == *digest)
                    {
                        errors.push(PlanValidationError::RequiredSkillUnresolved {
                            stage: stage.id.clone(),
                            name: entry.name.clone(),
                        });
                    }
                }
            }
        }
    }

    let stage_ids: BTreeSet<_> = plan.stages.iter().map(|stage| stage.id.as_ref()).collect();
    for producer in &workflow.producers {
        if !stage_ids.contains(producer.name.as_str()) {
            errors.push(PlanValidationError::ProducerWithoutStage(
                producer.name.clone(),
            ));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// R47: repo ship gates apply only when shipping is authorized. Explicit spec gates
/// remain mandatory even for a claim without ship permission; gate provenance is unchanged.
pub fn applicable_plan_gates<'a>(
    gates: &'a [Gate],
    auth: &Authorization,
    spec: &Spec,
) -> Vec<&'a Gate> {
    let ship = auth
        .allowed_git_operations
        .contains(&GitOperationKind::FormShipCandidate)
        || auth
            .allowed_git_operations
            .contains(&GitOperationKind::Merge);
    let ship_required = ship_required_gate_ids(gates);
    gates
        .iter()
        .filter(|gate| {
            ship || !ship_required.contains(&gate.id) || spec.acceptance_criteria.iter().any(|ac| {
        matches!(&ac.verification, VerificationKind::MachineGate { gate: id } if id == &gate.id)
    })
        })
        .collect()
}

/// Authorization comes from persisted claim facts, never from the proposed plan.
#[allow(clippy::too_many_arguments)]
pub fn validate_plan_for_authorization(
    plan: &Plan,
    previous: Option<&Plan>,
    gates: &[Gate],
    sources: &BTreeMap<GateIdentity, CommitId>,
    on_target: &dyn Fn(&CommitId) -> bool,
    skills: &SkillListSnapshot,
    spec: &Spec,
    workflow: &Workflow,
    auth: &Authorization,
) -> Result<(), Vec<PlanValidationError>> {
    let applicable = applicable_plan_gates(gates, auth, spec)
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    validate_plan_against_gates(
        plan,
        previous,
        &applicable,
        sources,
        on_target,
        skills,
        spec,
        workflow,
    )
}

/// Expand a declarative role's multiplicity into stable stage IDs without changing
/// workflow identity or introducing execution state. Legacy single-stage plans remain valid.
pub fn producer_stage_ids(workflow: &Workflow, name: &str) -> Vec<StageId> {
    use crate::workflow::{KindParams, ProducerOutput};
    let Some(role) = workflow.producers.iter().find(|role| role.name == name) else {
        return Vec::new();
    };
    let (output, required) = match workflow.params {
        KindParams::CrossValidation {
            required_independent_reviews,
            ..
        } => (ProducerOutput::Review, required_independent_reviews),
        KindParams::GenerateSelect { generators, .. } => (ProducerOutput::Candidate, generators),
        _ => return vec![StageId::from(name)],
    };
    let roles = workflow
        .producers
        .iter()
        .filter(|role| role.output == output)
        .collect::<Vec<_>>();
    let count = if role.output == output && roles.first().is_some_and(|first| first.name == name) {
        usize::from(required)
            .saturating_sub(roles.len())
            .saturating_add(1)
    } else {
        1
    };
    let mut ids = vec![StageId::from(name)];
    let mut index = 2;
    while ids.len() < count {
        let id = format!("{name}-{index}");
        if !workflow.producers.iter().any(|role| role.name == id) {
            ids.push(StageId::from(id));
        }
        index += 1;
    }
    ids
}

/// A cross-validation role's expanded stages produce evidence for the same criterion.
pub fn review_stage_serves(workflow: &Workflow, mapped: &StageId, actual: &StageId) -> bool {
    mapped == actual
        || (matches!(
            workflow.params,
            crate::workflow::KindParams::CrossValidation { .. }
        ) && producer_stage_ids(workflow, mapped.as_ref()).contains(actual))
}

pub fn validate_plan_review(
    plan: &Plan,
    auth: &Authorization,
    plan_review: Option<&Evidence>,
) -> Result<(), PlanValidationError> {
    if !plan.planning_risk.is_high() || !auth.require_plan_review_on_risk {
        return Ok(());
    }
    let Some(evidence) = plan_review else {
        return Err(PlanValidationError::PlanReviewMissing);
    };
    if evidence.subject
        != (EvidenceSubject::Plan {
            plan: plan.id.clone(),
            revision: plan.revision,
        })
        || !matches!(evidence.producer, EvidenceProducer::Reviewer { .. })
        || !matches!(evidence.verdict, EvidenceVerdict::Pass)
        || !evidence.accepted
    {
        return Err(PlanValidationError::PlanReviewMissing);
    }
    Ok(())
}

pub fn validate_plan(plan: &Plan, spec: &Spec, workflow: &Workflow) -> PlanValidation {
    let mut errors = Vec::new();
    if plan.spec_version != spec.version {
        errors.push(PlanValidationError::SpecVersionMismatch);
    }
    if plan.workflow != workflow.identity() {
        errors.push(PlanValidationError::WorkflowMismatch);
    }

    let criterion_ids: BTreeSet<_> = spec
        .acceptance_criteria
        .iter()
        .filter(|criterion| !criterion.id.0.trim().is_empty())
        .map(|criterion| criterion.id.clone())
        .collect();
    for binding in &workflow.bindings {
        for criterion in &binding.satisfies {
            if !criterion_ids.contains(criterion) {
                errors.push(PlanValidationError::BindingCriterionUnknown(
                    criterion.clone(),
                ));
            }
        }
    }

    let pinned_gates: BTreeSet<_> = plan.gate_pins.iter().map(|pin| pin.gate.clone()).collect();

    for criterion in &spec.acceptance_criteria {
        let id = &criterion.id;
        if id.0.trim().is_empty() {
            errors.push(PlanValidationError::CriterionWithoutId);
        }
        if !plan.acceptance_mapping.contains_key(id) {
            errors.push(PlanValidationError::CriterionUnmapped(id.clone()));
        }
        match &criterion.verification {
            VerificationKind::MachineGate { gate } if !pinned_gates.contains(gate) => {
                errors.push(PlanValidationError::AutomatedCriterionNotPinned(id.clone()));
            }
            VerificationKind::Review {
                independence: IndependenceRequirement::None,
            } => errors.push(PlanValidationError::ReviewCriterionWithoutIndependence(
                id.clone(),
            )),
            VerificationKind::MachineGate { .. }
            | VerificationKind::Review { .. }
            | VerificationKind::GitSnapshot { .. } => {}
        }

        for scenario in &criterion.gherkin {
            for (then, mapped_id) in &scenario.then {
                if !criterion_ids.contains(mapped_id) {
                    errors.push(PlanValidationError::GherkinThenUnmapped {
                        criterion: id.clone(),
                        then: then.clone(),
                    });
                }
            }
        }
    }

    let mut stage_ids = BTreeSet::new();
    for stage in &plan.stages {
        if !stage_ids.insert(stage.id.clone()) {
            errors.push(PlanValidationError::StageIdDuplicate(stage.id.clone()));
        }
    }
    for producer in plan.acceptance_mapping.values() {
        if let AcceptanceProducer::Stage(stage) = producer {
            if !stage_ids.contains(stage) {
                errors.push(PlanValidationError::UnknownStageInMapping(stage.clone()));
            }
        }
    }

    if !errors.is_empty() {
        return PlanValidation::Invalid(errors);
    }

    match spec.jev_fields.completeness() {
        crate::spec::Completeness::Complete => PlanValidation::Valid,
        crate::spec::Completeness::Incomplete { missing } => PlanValidation::ValidLowConfidence {
            missing_jev_fields: missing,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::AgentModel;
    use crate::digest::Digest;
    use crate::ids::{
        AcceptanceCriterionId, ClaimId, GateId, GateRevision, PlanId, SpecId, StageId,
    };
    use crate::persona::Persona;
    use crate::spec::{AcceptanceCriterion, GherkinScenario, JevTypedFields, SizingInputs, Spec};
    use std::collections::{BTreeMap, BTreeSet};

    fn workflow() -> Workflow {
        crate::workflow::test_satisfy_until_done()
    }

    fn criterion(id: &str, verification: VerificationKind) -> AcceptanceCriterion {
        AcceptanceCriterion {
            id: AcceptanceCriterionId(id.to_owned()),
            statement: "criterion".to_owned(),
            verification,
            gherkin: Vec::new(),
        }
    }

    fn spec(criteria: Vec<AcceptanceCriterion>) -> Spec {
        Spec {
            id: SpecId("spec".to_owned()),
            version: 1,
            goal: "goal".to_owned(),
            scope: "scope".to_owned(),
            non_goals: Vec::new(),
            constraints: Vec::new(),
            acceptance_criteria: criteria,
            derived_from: None,
            jev_fields: JevTypedFields {
                task_class: None,
                sizing_inputs: None,
                uncertainty: None,
                candidate_context: None,
                agent_model_context: Vec::new(),
            },
        }
    }

    fn valid_pair() -> (Plan, Spec, Workflow) {
        let workflow = workflow();
        let gate = GateId("gate".to_owned());
        let stage = StageId("build".to_owned());
        let spec = spec(vec![criterion(
            "AC-1",
            VerificationKind::MachineGate { gate: gate.clone() },
        )]);
        let plan = Plan {
            id: PlanId("plan".to_owned()),
            claim: ClaimId("claim".to_owned()),
            revision: 1,
            spec_version: 1,
            workflow: workflow.identity(),
            stages: vec![Stage {
                id: stage.clone(),
                persona: Persona::Builder,
                inputs: vec![StageInput::Spec],
                outputs: vec![StageOutput::Evidence { gate: gate.clone() }],
                required_skill_digests: BTreeSet::new(),

                required_skill_names: BTreeSet::new(),
            }],
            gate_pins: vec![GatePin {
                gate,
                revision: GateRevision(1),
            }],
            acceptance_mapping: BTreeMap::from([(
                AcceptanceCriterionId("AC-1".to_owned()),
                AcceptanceProducer::Stage(stage),
            )]),
            merge_strategy: MergeStrategy::MergeCommit,
            required_closing_operations: BTreeSet::new(),
            tasks: Vec::new(),
            planning_risk: PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([0; 32]),
        };
        (plan, spec, workflow)
    }

    fn has_error(result: PlanValidation, expected: PlanValidationError) -> bool {
        matches!(result, PlanValidation::Invalid(errors) if errors.contains(&expected))
    }

    #[test]
    fn planning_risk_is_high_when_any_risk_flag_is_set() {
        let base = PlanningRisk {
            sizing_not_green: false,
            planner_uncertainty: false,
            privileged_git_operation: false,
            modifies_gate_infrastructure: false,
            crosses_repo_or_domain: false,
        };
        assert!(!base.is_high());
        for index in 0..5 {
            let mut risk = base.clone();
            match index {
                0 => risk.sizing_not_green = true,
                1 => risk.planner_uncertainty = true,
                2 => risk.privileged_git_operation = true,
                3 => risk.modifies_gate_infrastructure = true,
                _ => risk.crosses_repo_or_domain = true,
            }
            assert!(risk.is_high(), "risk flag {index}");
        }
    }

    #[test]
    fn s8_validate_plan_reports_nine_errors_individually() {
        let (plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].id = AcceptanceCriterionId(String::new());
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::CriterionWithoutId
        ));

        let (mut plan, spec, workflow) = valid_pair();
        plan.acceptance_mapping.clear();
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::CriterionUnmapped(AcceptanceCriterionId("AC-1".to_owned()))
        ));

        let (plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].verification = VerificationKind::MachineGate {
            gate: GateId("other-gate".to_owned()),
        };
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::AutomatedCriterionNotPinned(AcceptanceCriterionId(
                "AC-1".to_owned()
            ))
        ));

        let (plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].verification = VerificationKind::Review {
            independence: IndependenceRequirement::None,
        };
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::ReviewCriterionWithoutIndependence(AcceptanceCriterionId(
                "AC-1".to_owned()
            ))
        ));

        let (plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].gherkin.push(GherkinScenario {
            title: "scenario".to_owned(),
            given: Vec::new(),
            when: Vec::new(),
            then: vec![(
                "result appears".to_owned(),
                AcceptanceCriterionId("AC-2".to_owned()),
            )],
        });
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::GherkinThenUnmapped {
                criterion: AcceptanceCriterionId("AC-1".to_owned()),
                then: "result appears".to_owned(),
            }
        ));

        let (mut plan, spec, workflow) = valid_pair();
        plan.spec_version = 2;
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::SpecVersionMismatch
        ));

        let (plan, spec, mut workflow) = valid_pair();
        workflow.version += 1;
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::WorkflowMismatch
        ));

        let (mut plan, spec, workflow) = valid_pair();
        plan.stages.push(plan.stages[0].clone());
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::StageIdDuplicate(StageId("build".to_owned()))
        ));

        let (mut plan, spec, workflow) = valid_pair();
        plan.acceptance_mapping.insert(
            AcceptanceCriterionId("AC-1".to_owned()),
            AcceptanceProducer::Stage(StageId("missing".to_owned())),
        );
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::UnknownStageInMapping(StageId("missing".to_owned()))
        ));
    }

    #[test]
    fn s8_validate_plan_returns_valid_low_confidence_when_jev_fields_are_missing() {
        let (plan, spec, workflow) = valid_pair();

        assert!(matches!(
            validate_plan(&plan, &spec, &workflow),
            PlanValidation::ValidLowConfidence { missing_jev_fields } if !missing_jev_fields.is_empty()
        ));
    }

    #[test]
    fn s8_validate_plan_returns_valid_when_criteria_and_jev_fields_are_complete() {
        let (plan, mut spec, workflow) = valid_pair();
        spec.jev_fields.task_class =
            Some(serde_json::from_value(serde_json::json!("normal_development")).unwrap());
        spec.jev_fields.sizing_inputs = Some(SizingInputs {
            criteria_count: 1,
            touched_areas: vec!["domain".to_owned()],
        });
        spec.jev_fields.uncertainty = Some("low".to_owned());
        spec.jev_fields.candidate_context = Some("candidate".to_owned());
        spec.jev_fields.agent_model_context = vec![AgentModel {
            harness: "codex".to_owned(),
            model: "gpt-6-luna".to_owned(),
        }];

        assert_eq!(
            validate_plan(&plan, &spec, &workflow),
            PlanValidation::Valid
        );
    }

    #[test]
    fn s8_validate_plan_rejects_unknown_binding_criterion() {
        let (plan, spec, mut workflow) = valid_pair();
        workflow
            .bindings
            .push(crate::workflow::ArtifactEvidenceBinding {
                from: crate::workflow::BindingSource::Producer("build".into()),
                satisfies: vec![AcceptanceCriterionId("unknown".into())],
            });
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::BindingCriterionUnknown(AcceptanceCriterionId("unknown".into()))
        ));
    }

    #[test]
    fn plan_validation_round_trips_jev_field_names() {
        let validation = PlanValidation::ValidLowConfidence {
            missing_jev_fields: vec!["task_class", "candidate_context"],
        };

        let encoded = serde_json::to_string(&validation).unwrap();
        let decoded: PlanValidation = serde_json::from_str(&encoded).unwrap();

        assert_eq!(decoded, validation);
        assert!(serde_json::from_str::<PlanValidation>(
            r#"{"valid_low_confidence":{"missing_jev_fields":["future_field"]}}"#
        )
        .is_err());
    }

    #[test]
    fn s8_validate_plan_rejects_empty_ids_in_gherkin_mapping_consistently() {
        let (plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].id = AcceptanceCriterionId(String::new());
        spec.acceptance_criteria[0].gherkin.push(GherkinScenario {
            title: "empty criterion id".to_owned(),
            given: Vec::new(),
            when: Vec::new(),
            then: vec![(
                "result appears".to_owned(),
                AcceptanceCriterionId(String::new()),
            )],
        });

        let spec_errors = spec.validate().unwrap_err();
        assert!(spec_errors.contains(&crate::spec::SpecError::CriterionIdEmpty));
        assert!(
            spec_errors.contains(&crate::spec::SpecError::GherkinThenUnmapped {
                criterion: AcceptanceCriterionId(String::new()),
                then: "result appears".to_owned(),
            })
        );

        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::GherkinThenUnmapped {
                criterion: AcceptanceCriterionId(String::new()),
                then: "result appears".to_owned(),
            }
        ));
    }
}
#[cfg(test)]
#[path = "m2_domain_type_tests/plan.rs"]
mod m2_plan_wp1_tests;
