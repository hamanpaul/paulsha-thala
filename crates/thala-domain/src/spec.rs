use crate::authorization::{AgentModel, IndependenceRequirement};
use crate::digest::Digest;
use crate::ids::{AcceptanceCriterionId, CandidateId, GateId, SpecId};
use crate::snapshot::SnapshotKind;
use crate::workflow::TaskClass;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Incomplete { missing: Vec<&'static str> },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CompletenessWire {
    Complete,
    Incomplete { missing: Vec<String> },
}

impl<'de> Deserialize<'de> for Completeness {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let missing_names = [
            "task_class",
            "sizing_inputs",
            "uncertainty",
            "candidate_context",
            "agent_model_context",
        ];
        match CompletenessWire::deserialize(deserializer)? {
            CompletenessWire::Complete => Ok(Self::Complete),
            CompletenessWire::Incomplete { missing } => {
                let missing = missing
                    .into_iter()
                    .map(|name| {
                        missing_names
                            .iter()
                            .copied()
                            .find(|known| *known == name)
                            .ok_or_else(|| serde::de::Error::custom("unknown JEV field"))
                    })
                    .collect::<Result<Vec<_>, D::Error>>()?;
                Ok(Self::Incomplete { missing })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub id: SpecId,
    pub version: u32,
    pub goal: String,
    pub scope: String,
    pub non_goals: Vec<String>,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<AcceptanceCriterion>,
    pub derived_from: Option<CandidateId>,
    pub jev_fields: JevTypedFields,
}

impl Spec {
    pub fn validate(&self) -> Result<(), Vec<SpecError>> {
        let mut errors = Vec::new();
        let mut ids = BTreeSet::new();

        for criterion in &self.acceptance_criteria {
            if criterion.id.0.trim().is_empty() {
                errors.push(SpecError::CriterionIdEmpty);
            } else if !ids.insert(criterion.id.clone()) {
                errors.push(SpecError::CriterionIdDuplicate(criterion.id.clone()));
            }
        }

        for criterion in &self.acceptance_criteria {
            for scenario in &criterion.gherkin {
                for (then, mapped_id) in &scenario.then {
                    if !ids.contains(mapped_id) {
                        errors.push(SpecError::GherkinThenUnmapped {
                            criterion: criterion.id.clone(),
                            then: then.clone(),
                        });
                    }
                }
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }

    pub fn content_digest(&self) -> Digest {
        Digest::of(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecError {
    #[error("驗收標準需要穩定 ID")]
    CriterionIdEmpty,
    #[error("驗收標準 ID 重複：{0}")]
    CriterionIdDuplicate(AcceptanceCriterionId),
    #[error("Gherkin Then 未對應到驗收標準：{then}")]
    GherkinThenUnmapped {
        criterion: AcceptanceCriterionId,
        then: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceCriterion {
    pub id: AcceptanceCriterionId,
    pub statement: String,
    pub verification: VerificationKind,
    pub gherkin: Vec<GherkinScenario>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationKind {
    MachineGate {
        gate: GateId,
    },
    Review {
        independence: IndependenceRequirement,
    },
    GitSnapshot {
        kind: SnapshotKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GherkinScenario {
    pub title: String,
    pub given: Vec<String>,
    pub when: Vec<String>,
    pub then: Vec<(String, AcceptanceCriterionId)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JevTypedFields {
    pub task_class: Option<TaskClass>,
    pub sizing_inputs: Option<SizingInputs>,
    pub uncertainty: Option<String>,
    pub candidate_context: Option<String>,
    pub agent_model_context: Vec<AgentModel>,
}

impl JevTypedFields {
    pub fn completeness(&self) -> Completeness {
        let mut missing = Vec::new();
        if self.task_class.is_none() {
            missing.push("task_class");
        }
        if self.sizing_inputs.is_none() {
            missing.push("sizing_inputs");
        }
        if self.uncertainty.as_deref().map_or(true, str::is_empty) {
            missing.push("uncertainty");
        }
        if self
            .candidate_context
            .as_deref()
            .map_or(true, str::is_empty)
        {
            missing.push("candidate_context");
        }
        if self.agent_model_context.is_empty() {
            missing.push("agent_model_context");
        }

        if missing.is_empty() {
            Completeness::Complete
        } else {
            Completeness::Incomplete { missing }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizingInputs {
    pub criteria_count: u32,
    pub touched_areas: Vec<String>,
}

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
    fn spec_validate_reports_three_specified_errors() {
        assert_eq!(
            spec(vec![criterion("")]).validate(),
            Err(vec![SpecError::CriterionIdEmpty])
        );

        assert_eq!(
            spec(vec![criterion("AC-1"), criterion("AC-1")]).validate(),
            Err(vec![SpecError::CriterionIdDuplicate(
                AcceptanceCriterionId("AC-1".to_owned())
            )])
        );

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

    #[test]
    fn spec_validate_accepts_cross_criterion_then_mapping() {
        let mut ac1 = criterion("AC-1");
        ac1.gherkin.push(GherkinScenario {
            title: "scenario".to_owned(),
            given: Vec::new(),
            when: Vec::new(),
            then: vec![(
                "result appears".to_owned(),
                AcceptanceCriterionId("AC-2".to_owned()),
            )],
        });
        let ac2 = criterion("AC-2");

        assert_eq!(spec(vec![ac1.clone(), ac2.clone()]).validate(), Ok(()));
        assert_eq!(spec(vec![ac2.clone(), ac1.clone()]).validate(), Ok(()));

        let mut unmapped = ac1;
        unmapped.gherkin[0].then = vec![(
            "result appears".to_owned(),
            AcceptanceCriterionId("AC-3".to_owned()),
        )];

        assert_eq!(
            spec(vec![unmapped, ac2]).validate(),
            Err(vec![SpecError::GherkinThenUnmapped {
                criterion: AcceptanceCriterionId("AC-1".to_owned()),
                then: "result appears".to_owned(),
            }])
        );
    }

    #[test]
    fn jev_completeness_reports_missing_fields_and_complete_state() {
        let missing = spec(Vec::new()).jev_fields.completeness();
        assert_eq!(
            missing,
            Completeness::Incomplete {
                missing: vec![
                    "task_class",
                    "sizing_inputs",
                    "uncertainty",
                    "candidate_context",
                    "agent_model_context",
                ]
            }
        );

        let mut complete = spec(Vec::new()).jev_fields;
        complete.task_class =
            Some(serde_json::from_value(serde_json::json!("normal_development")).unwrap());
        complete.sizing_inputs = Some(SizingInputs {
            criteria_count: 1,
            touched_areas: vec!["domain".to_owned()],
        });
        complete.uncertainty = Some("low".to_owned());
        complete.candidate_context = Some("candidate".to_owned());
        complete.agent_model_context = vec![AgentModel {
            harness: "codex".to_owned(),
            model: "gpt-6-luna".to_owned(),
        }];
        assert_eq!(complete.completeness(), Completeness::Complete);
    }

    #[test]
    fn jev_completeness_round_trips() {
        let incomplete = Completeness::Incomplete {
            missing: vec!["task_class", "sizing_inputs"],
        };
        let encoded = serde_json::to_string(&incomplete).unwrap();
        let decoded: Completeness = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, incomplete);
        assert!(serde_json::from_str::<Completeness>(
            r#"{"incomplete":{"missing":["future_field"]}}"#
        )
        .is_err());
    }
}
