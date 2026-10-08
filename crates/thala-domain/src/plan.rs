use crate::authorization::IndependenceRequirement;
use crate::digest::Digest;
use crate::gate::GateIdentity;
use crate::git_operation::GitOperationKind;
use crate::ids::{
    AcceptanceCriterionId, ChildName, ClaimId, GateId, GateRevision, PlanId, StageId,
    WorkflowIdentity,
};
use crate::persona::Persona;
use crate::ship_candidate::MergeStrategy;
use crate::snapshot::SnapshotKind;
use crate::spec::{Spec, VerificationKind};
use crate::workflow::Workflow;
use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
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
        GateIdentity(Digest::of((&self.gate, self.revision)))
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

impl<'de> Deserialize<'de> for PlanValidation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Wire {
            Valid,
            ValidLowConfidence { missing_jev_fields: Vec<String> },
            Invalid(Vec<PlanValidationError>),
        }

        let wire = Wire::deserialize(deserializer)?;
        match wire {
            Wire::Valid => Ok(Self::Valid),
            Wire::ValidLowConfidence { missing_jev_fields } => {
                let missing_jev_fields = missing_jev_fields
                    .into_iter()
                    .map(|field| match field.as_str() {
                        "task_class" => Ok("task_class"),
                        "sizing_inputs" => Ok("sizing_inputs"),
                        "uncertainty" => Ok("uncertainty"),
                        "candidate_context" => Ok("candidate_context"),
                        "agent_model_context" => Ok("agent_model_context"),
                        _ => Err(de::Error::custom("unknown JEV field")),
                    })
                    .collect::<Result<Vec<_>, D::Error>>()?;
                Ok(Self::ValidLowConfidence { missing_jev_fields })
            }
            Wire::Invalid(errors) => Ok(Self::Invalid(errors)),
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
        Ok(()) => PlanValidation::Valid,
        Err(missing_jev_fields) => PlanValidation::ValidLowConfidence { missing_jev_fields },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::Digest;
    use crate::ids::{
        AcceptanceCriterionId, ClaimId, GateId, GateRevision, PlanId, SpecId, StageId,
        WorkflowIdentity,
    };
    use crate::persona::Persona;
    use crate::spec::{AcceptanceCriterion, GherkinScenario, JevTypedFields, Spec};
    use std::collections::{BTreeMap, BTreeSet};

    fn workflow() -> Workflow {
        serde_json::from_value(serde_json::json!({
            "kind": "satisfy_until_done",
            "version": 1,
            "producers": [
                {"name": "build", "persona": "builder", "input": "spec", "output": "candidate"},
                {"name": "review", "persona": "reviewer", "input": {"candidate_of": "build"}, "output": "review"}
            ],
            "children": [],
            "fan_in": {"all_of": {"of": "producers"}},
            "params": {"satisfy_until_done": {}},
            "bindings": []
        }))
        .unwrap()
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

        let (mut plan, spec, workflow) = valid_pair();
        plan.workflow = WorkflowIdentity(Digest([1; 32]));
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
}
