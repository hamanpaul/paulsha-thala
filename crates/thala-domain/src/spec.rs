#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{AcceptanceCriterionId, GateId, SpecId};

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

    fn criterion(id: &str) -> AcceptanceCriterion {
        AcceptanceCriterion {
            id: AcceptanceCriterionId(id.to_owned()),
            statement: "criterion".to_owned(),
            verification: VerificationKind::MachineGate {
                gate: GateId("gate".to_owned()),
            },
            gherkin: Vec::new(),
        }
    }

    #[test]
    fn validate_reports_empty_criterion_id() {
        assert_eq!(
            spec(vec![criterion("")]).validate(),
            Err(vec![SpecError::CriterionIdEmpty])
        );
    }

    #[test]
    fn validate_reports_duplicate_criterion_id() {
        assert_eq!(
            spec(vec![criterion("AC-1"), criterion("AC-1")]).validate(),
            Err(vec![SpecError::CriterionIdDuplicate(
                AcceptanceCriterionId("AC-1".to_owned())
            )])
        );
    }

    #[test]
    fn validate_reports_gherkin_then_without_criterion_mapping() {
        let mut unmapped = criterion("AC-1");
        unmapped.gherkin.push(GherkinScenario {
            title: "scenario".to_owned(),
            given: Vec::new(),
            when: Vec::new(),
            then: vec![(
                "result appears".to_owned(),
                AcceptanceCriterionId("AC-2".to_owned()),
            )],
        });

        assert_eq!(
            spec(vec![unmapped]).validate(),
            Err(vec![SpecError::GherkinThenUnmapped {
                criterion: AcceptanceCriterionId("AC-1".to_owned()),
                then: "result appears".to_owned(),
            }])
        );
    }
}
