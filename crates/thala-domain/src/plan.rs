#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::Digest;
    use crate::ids::{
        AcceptanceCriterionId, ClaimId, GateId, GateRevision, PlanId, SpecId, StageId,
        WorkflowIdentity,
    };
    use crate::spec::{
        AcceptanceCriterion, GherkinScenario, JevTypedFields, Spec, VerificationKind,
    };
    use crate::workflow::Workflow;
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
        let (mut plan, mut spec, workflow) = valid_pair();

        spec.acceptance_criteria[0].id = AcceptanceCriterionId(String::new());
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::CriterionWithoutId
        ));

        let (mut plan, mut spec, workflow) = valid_pair();
        plan.acceptance_mapping.clear();
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::CriterionUnmapped(AcceptanceCriterionId("AC-1".to_owned()))
        ));

        let (mut plan, mut spec, workflow) = valid_pair();
        spec.acceptance_criteria[0].verification = VerificationKind::MachineGate {
            gate: GateId("other-gate".to_owned()),
        };
        assert!(has_error(
            validate_plan(&plan, &spec, &workflow),
            PlanValidationError::AutomatedCriterionNotPinned(AcceptanceCriterionId(
                "AC-1".to_owned()
            ))
        ));

        let (mut plan, mut spec, workflow) = valid_pair();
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
