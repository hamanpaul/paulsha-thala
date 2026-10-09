mod common;

use common::{assert_paths, fixture};
use thala_domain::persona::Persona;
use thala_domain::workflow::{
    ArtifactEvidenceBinding, BindingSource, FanIn, FanInSet, KindParams, ProducerInput,
    ProducerOutput, ProducerRole, Workflow, WorkflowKind,
};
use thala_testkit::judgment_stub::JudgmentStub;

#[test]
fn workflow_schema() {
    let fixture = fixture();
    let derivation = assert_paths(&fixture.facts, &fixture.git, &JudgmentStub::unavailable());
    assert!(matches!(
        derivation,
        thala_domain::next_step::Derivation::Continue(_)
    ));

    let fixtures = pinned_workflows();
    assert_eq!(
        fixtures.len(),
        9,
        "eight legacy fixtures plus development.json"
    );
    for (json, expected_identity) in fixtures {
        let workflow: Workflow = serde_json::from_str(json).unwrap();
        assert_eq!(workflow.validate(), Ok(()));
        let identity = serde_json::to_value(workflow.identity()).unwrap();
        assert_eq!(identity.as_str(), Some(expected_identity));
        let round_trip: Workflow =
            serde_json::from_str(&serde_json::to_string(&workflow).unwrap()).unwrap();
        assert_eq!(round_trip, workflow);
        assert_eq!(
            serde_json::to_value(round_trip.identity()).unwrap(),
            identity
        );
    }

    let valid: Workflow =
        serde_json::from_str(include_str!("fixtures/workflow/satisfy_until_done.json")).unwrap();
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
        let mut value = serde_json::to_value(&valid).unwrap();
        value[key] = serde_json::json!("runtime");
        assert!(serde_json::from_value::<Workflow>(value).is_err(), "{key}");
    }
}

#[test]
fn workflow_schema_nine_fixtures_pinned() {
    let fixtures = pinned_workflows();
    assert_eq!(fixtures.len(), 9);
    for (json, expected_identity) in fixtures {
        let workflow: Workflow = serde_json::from_str(json).unwrap();
        assert_eq!(workflow.validate(), Ok(()));
        assert_eq!(
            serde_json::to_value(workflow.identity()).unwrap().as_str(),
            Some(expected_identity)
        );
    }

    let development: Workflow =
        serde_json::from_str(include_str!("fixtures/workflow/development.json")).unwrap();
    assert_eq!(development.kind, WorkflowKind::SatisfyUntilDone);
    assert_eq!(
        development.producers,
        vec![
            ProducerRole {
                name: "build".into(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            },
            ProducerRole {
                name: "review".into(),
                persona: Persona::Reviewer,
                input: ProducerInput::CandidateOf("build".into()),
                output: ProducerOutput::Review,
            },
        ]
    );
    assert!(development.children.is_empty());
    assert_eq!(
        development.fan_in,
        FanIn::AllOf {
            of: [FanInSet::Producers].into_iter().collect(),
        }
    );
    assert_eq!(development.params, KindParams::SatisfyUntilDone {});
    assert_eq!(
        development.bindings,
        vec![ArtifactEvidenceBinding {
            from: BindingSource::Producer("review".into()),
            satisfies: vec!["AC-review".into()],
        }]
    );
}

fn pinned_workflows() -> [(&'static str, &'static str); 9] {
    [
        (
            include_str!("fixtures/workflow/classify_children.json"),
            "efc60c4f54b6b6f9da066eaf5719f35c0796de58b543039b90958ff928b8a760",
        ),
        (
            include_str!("fixtures/workflow/multi_producer_integrate.json"),
            "9b03b60e1a42e37921acbbf8ee0f811164a77211c93d60f8e0aea54b4361cc0c",
        ),
        (
            include_str!("fixtures/workflow/cross_validation.json"),
            "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847",
        ),
        (
            include_str!("fixtures/workflow/generate_select.json"),
            "dfca37d7f0abcfa0ad9faea4815fe1b2d09f90b70dd03cc3e05d88fdcb5834fb",
        ),
        (
            include_str!("fixtures/workflow/compare_tournament.json"),
            "aa423d7cd1cb97758e710476b8b34f81519148195a48e2393ae9de7734bb4419",
        ),
        (
            include_str!("fixtures/workflow/satisfy_until_done.json"),
            "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6",
        ),
        (
            include_str!("fixtures/workflow/nested.json"),
            "5da3bce93cdd5b0e7470d5a36e0b2ad8641e351f3ee9391cd8b3d5c44324db5f",
        ),
        (
            include_str!("fixtures/workflow/chained.json"),
            "2bc8ee02c50de224ca5552c3e5239cefcf8894294e11e65027e876fdd5f25c5b",
        ),
        (
            include_str!("fixtures/workflow/development.json"),
            "476d12fe6d4b477eef2860886f95de2b9d6e7661d5d29812a0027532b9587127",
        ),
    ]
}
