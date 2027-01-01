use crate::authorization::IndependenceRequirement;
use crate::digest::Digest;
use crate::ids::{AcceptanceCriterionId, ChildName, NonEmptyString};
use crate::persona::Persona;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type ProducerName = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum WorkflowKind {
    ClassifyChildren,
    MultiProducerIntegrate,
    CrossValidation,
    GenerateSelect,
    CompareTournament,
    SatisfyUntilDone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub kind: WorkflowKind,
    pub version: u32,
    pub producers: Vec<ProducerRole>,
    pub children: Vec<ChildClaimDeclaration>,
    pub fan_in: FanIn,
    pub params: KindParams,
    pub bindings: Vec<ArtifactEvidenceBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProducerRole {
    pub name: ProducerName,
    pub persona: Persona,
    pub input: ProducerInput,
    pub output: ProducerOutput,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum ProducerInput {
    Spec,
    CandidateOf(ProducerName),
    TerminalOutputOf(ChildName),
    AllChildren,
    AllProducers,
    ShipCandidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum ProducerOutput {
    Candidate,
    Review,
    Plan,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimDeclaration {
    pub name: ChildName,
    pub workflow: WorkflowIdentity,
    pub spec_template: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum FanInSet {
    Children,
    Producers,
    Reviews,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum FanIn {
    AllOf { of: BTreeSet<FanInSet> },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionContract {
    pub selector: ProducerName,
    pub criteria: Vec<AcceptanceCriterionId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum ComparisonSchedule {
    RoundRobin,
    SingleElimination,
}

impl ComparisonSchedule {
    pub(crate) fn required_comparisons(self, count: usize) -> usize {
        match self {
            Self::RoundRobin => count.saturating_mul(count.saturating_sub(1)) / 2,
            Self::SingleElimination => count.saturating_sub(1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum KindParams {
    ClassifyChildren {
        classifier: ProducerName,
    },
    MultiProducerIntegrate {
        integrator: ProducerName,
    },
    CrossValidation {
        required_independent_reviews: u8,
        independence: IndependenceRequirement,
    },
    GenerateSelect {
        generators: u8,
        selection: SelectionContract,
    },
    CompareTournament {
        comparisons: ComparisonSchedule,
    },
    SatisfyUntilDone {},
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum BindingSource {
    Producer(ProducerName),
    Child(ChildName),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEvidenceBinding {
    pub from: BindingSource,
    pub satisfies: Vec<AcceptanceCriterionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkflowIdentity(Digest);

impl Workflow {
    /// 每一步都一次通過時的 job 數，含規劃，不含 gate 與子 claim。
    pub fn minimum_jobs(&self) -> u64 {
        let roles = self
            .producers
            .iter()
            .map(|role| match (&self.params, role.output) {
                // 規劃本身就是拆分。
                (_, ProducerOutput::Plan) => 0,
                // 比較至少要有兩個方案，由同一個 stage 依序產出。
                (KindParams::CompareTournament { .. }, ProducerOutput::Candidate) => 2,
                _ => crate::plan::producer_stage_ids(self, &role.name).len() as u64,
            });
        1 + roles.sum::<u64>()
    }

    pub fn identity(&self) -> WorkflowIdentity {
        WorkflowIdentity(Digest::of(self))
    }

    pub fn validate(&self) -> Result<(), Vec<WorkflowError>> {
        let mut errors = Vec::new();
        let producer_names: BTreeSet<_> = self.producers.iter().map(|p| p.name.as_str()).collect();
        let child_names: BTreeSet<_> = self.children.iter().map(|c| c.name.as_ref()).collect();
        if self.producers.is_empty() {
            errors.push(WorkflowError::NoProducers);
        }
        if producer_names.len() != self.producers.len() {
            errors.push(WorkflowError::ProducerNameDuplicate(
                first_duplicate(self.producers.iter().map(|p| p.name.as_str()))
                    .unwrap_or_default()
                    .to_owned(),
            ));
        }
        if child_names.len() != self.children.len() {
            errors.push(WorkflowError::ChildNameDuplicate(
                first_duplicate(self.children.iter().map(|c| c.name.as_ref()))
                    .map(ChildName::from)
                    .unwrap_or_else(|| ChildName::from("")),
            ));
        }

        let mut graph: BTreeMap<&str, &str> = BTreeMap::new();
        for producer in &self.producers {
            match &producer.input {
                ProducerInput::CandidateOf(source) => {
                    if !producer_names.contains(source.as_str()) {
                        errors.push(WorkflowError::UnknownProducerRef(source.clone()));
                    }
                    graph.insert(producer.name.as_str(), source.as_str());
                }
                ProducerInput::TerminalOutputOf(child) if !child_names.contains(child.as_ref()) => {
                    errors.push(WorkflowError::UnknownChildRef(child.clone()));
                }
                _ => {}
            }
        }
        if let Some(cycle) = find_cycle(graph) {
            errors.push(WorkflowError::CycleInChaining(
                cycle.into_iter().map(str::to_owned).collect(),
            ));
        }

        let kind_matches = matches!(
            (&self.kind, &self.params),
            (
                WorkflowKind::ClassifyChildren,
                KindParams::ClassifyChildren { .. }
            ) | (
                WorkflowKind::MultiProducerIntegrate,
                KindParams::MultiProducerIntegrate { .. }
            ) | (
                WorkflowKind::CrossValidation,
                KindParams::CrossValidation { .. }
            ) | (
                WorkflowKind::GenerateSelect,
                KindParams::GenerateSelect { .. }
            ) | (
                WorkflowKind::CompareTournament,
                KindParams::CompareTournament { .. }
            ) | (
                WorkflowKind::SatisfyUntilDone,
                KindParams::SatisfyUntilDone {}
            )
        );
        if !kind_matches {
            errors.push(WorkflowError::KindParamsMismatch);
        }
        match &self.params {
            KindParams::ClassifyChildren { classifier }
                if !producer_names.contains(classifier.as_str()) =>
            {
                errors.push(WorkflowError::UnknownProducerRef(classifier.clone()));
            }
            KindParams::MultiProducerIntegrate { integrator } => {
                if !producer_names.contains(integrator.as_str()) {
                    errors.push(WorkflowError::IntegratorNotProducer);
                }
            }
            KindParams::CrossValidation {
                required_independent_reviews,
                ..
            } if *required_independent_reviews < 2 => {
                errors.push(WorkflowError::CrossValidationRequiresAtLeastTwo);
            }
            KindParams::GenerateSelect { selection, .. }
                if !producer_names.contains(selection.selector.as_str()) =>
            {
                errors.push(WorkflowError::SelectorNotProducer);
            }
            _ => {}
        }
        let fan_in_empty = match &self.fan_in {
            FanIn::AllOf { of } => of.is_empty(),
        };
        if fan_in_empty {
            errors.push(WorkflowError::FanInSetEmpty);
        }
        for binding in &self.bindings {
            match &binding.from {
                BindingSource::Producer(name) if !producer_names.contains(name.as_str()) => {
                    errors.push(WorkflowError::UnknownProducerRef(name.clone()));
                }
                BindingSource::Child(name) if !child_names.contains(name.as_ref()) => {
                    errors.push(WorkflowError::UnknownChildRef(name.clone()));
                }
                _ => {}
            }
        }
        errors.sort_by_key(|err| format!("{err:?}"));
        errors.dedup();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn first_duplicate<'a>(mut values: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut seen = BTreeSet::new();
    values.find(|value| !seen.insert(*value))
}

fn find_cycle<'a>(mut graph: BTreeMap<&'a str, &'a str>) -> Option<Vec<&'a str>> {
    // 每個名稱只有一條出邊。從最小的剩餘名稱出發，已走過且沒有環的路徑可直接略過。
    let mut path = Vec::new();
    while let Some((start, mut current)) = graph.pop_first() {
        if graph.is_empty() {
            return (start == current).then(|| vec![start, current]);
        }
        path.clear();
        path.push(start);
        while let Some(next) = graph.remove(current) {
            path.push(current);
            current = next;
        }
        // 走到這次的路徑內才構成環，保留首次重複的名稱作為首尾。
        if let Some(pos) = path.iter().position(|node| *node == current) {
            path.drain(..pos);
            path.push(current);
            return Some(path);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowError {
    KindParamsMismatch,
    UnknownProducerRef(ProducerName),
    UnknownChildRef(ChildName),
    CycleInChaining(Vec<ProducerName>),
    ProducerNameDuplicate(ProducerName),
    ChildNameDuplicate(ChildName),
    NoProducers,
    CrossValidationRequiresAtLeastTwo,
    FanInSetEmpty,
    IntegratorNotProducer,
    SelectorNotProducer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum TaskClass {
    ComplexIssueDecomposition,
    Research,
    RefactorAlternatives,
    EvaluationComparison,
    NormalDevelopment,
}

pub fn default_workflow(task_class: TaskClass) -> WorkflowKind {
    match task_class {
        TaskClass::ComplexIssueDecomposition => WorkflowKind::ClassifyChildren,
        TaskClass::Research => WorkflowKind::MultiProducerIntegrate,
        TaskClass::RefactorAlternatives => WorkflowKind::GenerateSelect,
        TaskClass::EvaluationComparison => WorkflowKind::CompareTournament,
        TaskClass::NormalDevelopment => WorkflowKind::SatisfyUntilDone,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingOverride {
    pub proposed: WorkflowKind,
    pub reason: NonEmptyString,
}

pub fn route(task_class: TaskClass, override_: Option<&RoutingOverride>) -> WorkflowKind {
    override_.map_or_else(|| default_workflow(task_class), |value| value.proposed)
}

/// 父 claim 驗收某個子 claim 成果的標準。
pub fn child_criterion(name: &ChildName) -> AcceptanceCriterionId {
    AcceptanceCriterionId(format!("child-{name}"))
}

fn role(
    name: &str,
    persona: Persona,
    input: ProducerInput,
    output: ProducerOutput,
) -> ProducerRole {
    ProducerRole {
        name: name.to_owned(),
        persona,
        input,
        output,
    }
}

fn build(name: &str, input: ProducerInput) -> ProducerRole {
    role(name, Persona::Builder, input, ProducerOutput::Candidate)
}

fn review(name: &str, input: ProducerInput) -> ProducerRole {
    role(name, Persona::Reviewer, input, ProducerOutput::Review)
}

fn of(source: &str) -> ProducerInput {
    ProducerInput::CandidateOf(source.to_owned())
}

/// 子 claim 的流程：建置、審查，直到通過。不規定驗收標準的 id，合併前的 gate 由父 claim 執行。
pub fn child_workflow() -> Workflow {
    Workflow {
        kind: WorkflowKind::SatisfyUntilDone,
        version: 2,
        producers: vec![
            build("build", ProducerInput::Spec),
            review("review", of("build")),
        ],
        children: Vec::new(),
        fan_in: FanIn::AllOf {
            of: BTreeSet::from([FanInSet::Producers]),
        },
        params: KindParams::SatisfyUntilDone {},
        bindings: Vec::new(),
    }
}

/// 送件使用的進階流程，都有獨立審查。一般流程與交叉驗證沿用第 1 版定義，回傳 None。
/// 調查研究與拆分的子 claim 由送件者列出，父 claim 負責整合。
pub fn reviewed_workflow(
    kind: WorkflowKind,
    children: Vec<ChildClaimDeclaration>,
) -> Option<Workflow> {
    let integrate = [
        build("integrate", ProducerInput::AllChildren),
        review("review", of("integrate")),
    ];
    let (producers, fan_in, params) = match kind {
        WorkflowKind::SatisfyUntilDone | WorkflowKind::CrossValidation => return None,
        WorkflowKind::GenerateSelect => (
            vec![
                build("gen", ProducerInput::Spec),
                review("select", ProducerInput::AllProducers),
                review("review", of("gen")),
            ],
            BTreeSet::from([FanInSet::Producers]),
            KindParams::GenerateSelect {
                generators: 3,
                selection: SelectionContract {
                    selector: "select".to_owned(),
                    criteria: Vec::new(),
                },
            },
        ),
        WorkflowKind::CompareTournament => (
            vec![
                build("gen", ProducerInput::Spec),
                review("compare", ProducerInput::AllProducers),
                review("review", of("gen")),
            ],
            BTreeSet::from([FanInSet::Reviews]),
            KindParams::CompareTournament {
                comparisons: ComparisonSchedule::RoundRobin,
            },
        ),
        WorkflowKind::MultiProducerIntegrate => (
            integrate.to_vec(),
            BTreeSet::from([FanInSet::Children, FanInSet::Producers]),
            KindParams::MultiProducerIntegrate {
                integrator: "integrate".to_owned(),
            },
        ),
        WorkflowKind::ClassifyChildren => (
            [role(
                "classifier",
                Persona::Planner,
                ProducerInput::Spec,
                ProducerOutput::Plan,
            )]
            .into_iter()
            .chain(integrate)
            .collect(),
            BTreeSet::from([FanInSet::Children]),
            KindParams::ClassifyChildren {
                classifier: "classifier".to_owned(),
            },
        ),
    };
    Some(Workflow {
        kind,
        version: 2,
        producers,
        bindings: children
            .iter()
            .map(|child| ArtifactEvidenceBinding {
                from: BindingSource::Child(child.name.clone()),
                satisfies: vec![child_criterion(&child.name)],
            })
            .collect(),
        children,
        fan_in: FanIn::AllOf { of: fan_in },
        params,
    })
}

#[cfg(test)]
pub(crate) fn test_satisfy_until_done() -> Workflow {
    Workflow {
        kind: WorkflowKind::SatisfyUntilDone,
        version: 1,
        producers: vec![
            ProducerRole {
                name: "build".to_owned(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            },
            ProducerRole {
                name: "review".to_owned(),
                persona: Persona::Reviewer,
                input: ProducerInput::CandidateOf("build".to_owned()),
                output: ProducerOutput::Review,
            },
        ],
        children: Vec::new(),
        fan_in: FanIn::AllOf {
            of: BTreeSet::from([FanInSet::Producers]),
        },
        params: KindParams::SatisfyUntilDone {},
        bindings: vec![ArtifactEvidenceBinding {
            from: BindingSource::Producer("build".to_owned()),
            satisfies: vec![AcceptanceCriterionId("AC-1".to_owned())],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workflow(kind: WorkflowKind, params: KindParams) -> Workflow {
        let mut value = test_satisfy_until_done();
        value.kind = kind;
        value.params = params;
        value
    }

    #[test]
    fn workflow_satisfy_until_done_is_valid_and_round_trips() {
        let workflow = test_satisfy_until_done();
        assert_eq!(workflow.validate(), Ok(()));
        let json = serde_json::to_string(&workflow).unwrap();
        let decoded: Workflow = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, workflow);
        assert_eq!(decoded.identity(), workflow.identity());
    }

    #[test]
    fn workflow_fixture_identities_are_stable_and_round_trip() {
        let fixtures = [
            (
                "classify_children",
                include_str!("../tests/fixtures/workflow/classify_children.json"),
                "efc60c4f54b6b6f9da066eaf5719f35c0796de58b543039b90958ff928b8a760",
            ),
            (
                "multi_producer_integrate",
                include_str!("../tests/fixtures/workflow/multi_producer_integrate.json"),
                "9b03b60e1a42e37921acbbf8ee0f811164a77211c93d60f8e0aea54b4361cc0c",
            ),
            (
                "cross_validation",
                include_str!("../tests/fixtures/workflow/cross_validation.json"),
                "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847",
            ),
            (
                "generate_select",
                include_str!("../tests/fixtures/workflow/generate_select.json"),
                "dfca37d7f0abcfa0ad9faea4815fe1b2d09f90b70dd03cc3e05d88fdcb5834fb",
            ),
            (
                "compare_tournament",
                include_str!("../tests/fixtures/workflow/compare_tournament.json"),
                "aa423d7cd1cb97758e710476b8b34f81519148195a48e2393ae9de7734bb4419",
            ),
            (
                "satisfy_until_done",
                include_str!("../tests/fixtures/workflow/satisfy_until_done.json"),
                "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6",
            ),
            (
                "nested",
                include_str!("../tests/fixtures/workflow/nested.json"),
                "5da3bce93cdd5b0e7470d5a36e0b2ad8641e351f3ee9391cd8b3d5c44324db5f",
            ),
            (
                "chained",
                include_str!("../tests/fixtures/workflow/chained.json"),
                "2bc8ee02c50de224ca5552c3e5239cefcf8894294e11e65027e876fdd5f25c5b",
            ),
        ];
        for (name, json, expected_identity) in fixtures {
            let workflow: Workflow =
                serde_json::from_str(json).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(workflow.validate(), Ok(()), "{name}");
            let decoded: Workflow =
                serde_json::from_str(&serde_json::to_string(&workflow).unwrap()).unwrap();
            assert_eq!(decoded, workflow, "{name}");
            assert_eq!(
                workflow.identity().0.to_string(),
                expected_identity,
                "{name}"
            );
        }
    }

    #[test]
    fn nested_child_fixtures_reference_the_satisfy_until_done_identity() {
        let satisfy: Workflow = serde_json::from_str(include_str!(
            "../tests/fixtures/workflow/satisfy_until_done.json"
        ))
        .unwrap();
        let satisfy_identity = satisfy.identity();
        for json in [
            include_str!("../tests/fixtures/workflow/classify_children.json"),
            include_str!("../tests/fixtures/workflow/nested.json"),
        ] {
            let parent: Workflow = serde_json::from_str(json).unwrap();
            assert!(!parent.children.is_empty());
            assert!(parent
                .children
                .iter()
                .all(|child| child.workflow == satisfy_identity));
        }
    }

    #[test]
    fn workflow_rejects_every_runtime_key() {
        let value = serde_json::to_value(test_satisfy_until_done()).unwrap();
        for key in [
            "current_node",
            "round",
            "retry",
            "next_action",
            "recovery",
            "agent",
            "model",
            "harness",
        ] {
            let mut with_runtime = value.clone();
            with_runtime[key] = serde_json::json!("runtime");
            assert!(
                serde_json::from_value::<Workflow>(with_runtime).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn workflow_rejects_runtime_keys_inside_params_and_fan_in() {
        let mut cross_validation = test_satisfy_until_done();
        cross_validation.kind = WorkflowKind::CrossValidation;
        cross_validation.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: IndependenceRequirement::DifferentAgentModel,
        };
        let mut params = serde_json::to_value(&cross_validation).unwrap();
        params["params"]["cross_validation"]["agent"] = serde_json::json!("codex");
        assert!(serde_json::from_value::<Workflow>(params).is_err());

        let mut fan_in = serde_json::to_value(test_satisfy_until_done()).unwrap();
        fan_in["fan_in"]["all_of"]["retry"] = serde_json::json!(3);
        assert!(serde_json::from_value::<Workflow>(fan_in).is_err());
    }

    #[test]
    fn workflow_validate_reports_missing_producers_and_wrong_params() {
        let mut value = workflow(
            WorkflowKind::CrossValidation,
            KindParams::SatisfyUntilDone {},
        );
        value.producers.clear();
        assert!(value
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::NoProducers));
        assert!(value
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::KindParamsMismatch));
    }

    #[test]
    fn workflow_validate_reports_each_reference_and_ownership_error() {
        let mut value = test_satisfy_until_done();
        value.producers[1].input = ProducerInput::CandidateOf("missing".to_owned());
        value.producers[1].name = "build".to_owned();
        value.children.push(ChildClaimDeclaration {
            name: ChildName("child".to_owned()),
            workflow: WorkflowIdentity(Digest([0; 32])),
            spec_template: String::new(),
        });
        value.children.push(value.children[0].clone());
        value.fan_in = FanIn::AllOf {
            of: BTreeSet::new(),
        };
        let errors = value.validate().unwrap_err();
        for expected in [
            WorkflowError::ProducerNameDuplicate("build".to_owned()),
            WorkflowError::ChildNameDuplicate(ChildName("child".to_owned())),
            WorkflowError::UnknownProducerRef("missing".to_owned()),
            WorkflowError::FanInSetEmpty,
        ] {
            assert!(
                errors.contains(&expected),
                "missing {expected:?} from {errors:?}"
            );
        }

        let mut child_ref = test_satisfy_until_done();
        child_ref.producers[0].input =
            ProducerInput::TerminalOutputOf(ChildName("lost".to_owned()));
        assert!(child_ref
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::UnknownChildRef(ChildName(
                "lost".to_owned()
            ))));

        let mut classifier = workflow(
            WorkflowKind::ClassifyChildren,
            KindParams::ClassifyChildren {
                classifier: "lost".to_owned(),
            },
        );
        assert!(classifier
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::UnknownProducerRef("lost".to_owned())));
        classifier.kind = WorkflowKind::MultiProducerIntegrate;
        classifier.params = KindParams::MultiProducerIntegrate {
            integrator: "lost".to_owned(),
        };
        assert!(classifier
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::IntegratorNotProducer));
        classifier.kind = WorkflowKind::GenerateSelect;
        classifier.params = KindParams::GenerateSelect {
            generators: 1,
            selection: SelectionContract {
                selector: "lost".to_owned(),
                criteria: Vec::new(),
            },
        };
        assert!(classifier
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::SelectorNotProducer));
    }

    #[test]
    fn workflow_cycle_starts_at_first_repeat_of_first_path_in_name_order() {
        let mut value = test_satisfy_until_done();
        value.bindings.clear();
        let mut set_edges = |edges: &[(&str, &str)]| {
            value.producers = edges
                .iter()
                .map(|&(from, to)| ProducerRole {
                    name: from.into(),
                    persona: Persona::Builder,
                    input: if to.is_empty() {
                        ProducerInput::Spec
                    } else {
                        ProducerInput::CandidateOf(to.into())
                    },
                    output: ProducerOutput::Candidate,
                })
                .collect();
            value.validate()
        };
        use WorkflowError::{CycleInChaining, ProducerNameDuplicate, UnknownProducerRef};
        let cycle =
            |names: &[&str]| CycleInChaining(names.iter().map(|name| (*name).into()).collect());
        assert_eq!(
            set_edges(&[("b", "z"), ("z", ""), ("a", "b"), ("c", "b")]),
            Ok(())
        );
        // 最早的起點 a 通到 z、y。即使 b 自己成環，仍須先報 z、y、z。
        assert_eq!(
            set_edges(&[("b", "b"), ("y", "z"), ("z", "y"), ("a", "z")]),
            Err(vec![cycle(&["z", "y", "z"])])
        );
        assert_eq!(
            set_edges(&[("a", "c"), ("b", "c"), ("c", "missing"), ("d", "d")]),
            Err(vec![
                cycle(&["d", "d"]),
                UnknownProducerRef("missing".into())
            ])
        );
        assert_eq!(
            set_edges(&[("a", "a"), ("a", "b"), ("b", "b")]),
            Err(vec![cycle(&["b", "b"]), ProducerNameDuplicate("a".into())])
        );
    }

    #[test]
    fn workflow_validate_reports_cycle_and_cross_validation_minimum() {
        let mut value = test_satisfy_until_done();
        value.producers[0].input = ProducerInput::CandidateOf("review".to_owned());
        assert!(value
            .validate()
            .unwrap_err()
            .iter()
            .any(|e| matches!(e, WorkflowError::CycleInChaining(_))));

        let mut cross = workflow(
            WorkflowKind::CrossValidation,
            KindParams::CrossValidation {
                required_independent_reviews: 1,
                independence: IndependenceRequirement::DifferentAgentModel,
            },
        );
        assert!(cross
            .validate()
            .unwrap_err()
            .contains(&WorkflowError::CrossValidationRequiresAtLeastTwo));
        cross.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: IndependenceRequirement::DifferentAgentModel,
        };
        assert_eq!(cross.validate(), Ok(()));
    }

    #[test]
    fn workflow_default_and_override_routes_are_deterministic() {
        let cases = [
            (
                TaskClass::ComplexIssueDecomposition,
                WorkflowKind::ClassifyChildren,
            ),
            (TaskClass::Research, WorkflowKind::MultiProducerIntegrate),
            (
                TaskClass::RefactorAlternatives,
                WorkflowKind::GenerateSelect,
            ),
            (
                TaskClass::EvaluationComparison,
                WorkflowKind::CompareTournament,
            ),
            (TaskClass::NormalDevelopment, WorkflowKind::SatisfyUntilDone),
        ];
        for (task, expected) in cases {
            assert_eq!(default_workflow(task), expected);
            assert_eq!(route(task, None), expected);
        }
        let override_ = RoutingOverride {
            proposed: WorkflowKind::CrossValidation,
            reason: NonEmptyString::new("review separately").unwrap(),
        };
        assert_eq!(
            route(TaskClass::NormalDevelopment, Some(&override_)),
            WorkflowKind::CrossValidation
        );
        assert!(serde_json::from_str::<RoutingOverride>(
            r#"{"proposed":"cross_validation","reason":"  "}"#
        )
        .is_err());
    }

    #[test]
    fn workflow_errors_cover_remaining_kind_and_binding_refs() {
        let mut classify = workflow(
            WorkflowKind::ClassifyChildren,
            KindParams::ClassifyChildren {
                classifier: "build".to_owned(),
            },
        );
        classify.kind = WorkflowKind::CrossValidation;
        classify.params = KindParams::CrossValidation {
            required_independent_reviews: 2,
            independence: IndependenceRequirement::DifferentHarness,
        };
        classify.bindings.push(ArtifactEvidenceBinding {
            from: BindingSource::Producer("absent".to_owned()),
            satisfies: vec![],
        });
        classify.bindings.push(ArtifactEvidenceBinding {
            from: BindingSource::Child(ChildName("absent".to_owned())),
            satisfies: vec![],
        });
        let errors = classify.validate().unwrap_err();
        assert!(errors.contains(&WorkflowError::UnknownProducerRef("absent".to_owned())));
        assert!(errors.contains(&WorkflowError::UnknownChildRef(ChildName(
            "absent".to_owned()
        ))));
    }
}
