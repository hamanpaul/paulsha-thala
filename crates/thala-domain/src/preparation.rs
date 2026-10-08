use crate::ids::{BudgetId, PreparationId};
use crate::spec::Spec;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preparation {
    pub id: PreparationId,
    pub spec_draft: Spec,
    pub budget: BudgetId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SpecId;
    use crate::spec::JevTypedFields;

    #[test]
    fn preparation_is_pure_serializable_data() {
        let value = Preparation {
            id: PreparationId("prep".into()),
            budget: BudgetId("budget".into()),
            spec_draft: Spec {
                id: SpecId("spec".into()),
                version: 1,
                goal: "goal".into(),
                scope: "scope".into(),
                non_goals: vec![],
                constraints: vec![],
                acceptance_criteria: vec![],
                derived_from: None,
                jev_fields: JevTypedFields {
                    task_class: None,
                    sizing_inputs: None,
                    uncertainty: None,
                    candidate_context: None,
                    agent_model_context: vec![],
                },
            },
        };
        let encoded = serde_json::to_string(&value).unwrap();
        assert_eq!(
            serde_json::from_str::<Preparation>(&encoded).unwrap(),
            value
        );
    }
}
