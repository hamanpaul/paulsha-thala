use thala_domain::closure::Closure;
use thala_domain::ids::{ChildName, ClaimId, DecisionId, NonEmptyString};
use thala_domain::workflow::{BindingSource, Workflow};
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::facts::load_claim_facts;
use thala_testkit::builders::{
    satisfy_until_done_workflow, write_claim_facts_fixture, ClaimFactsBuilder,
};

fn workflows() -> (Workflow, Workflow) {
    let parent: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/classify_children.json"
    ))
    .unwrap();
    let child: Workflow = serde_json::from_str(include_str!(
        "../../thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    ))
    .unwrap();
    (parent, child)
}

fn seeded_parent(
    parent_workflow: Workflow,
    child_workflow: &Workflow,
) -> (rusqlite::Connection, thala_domain::facts::ClaimFacts) {
    let mut facts = ClaimFactsBuilder::t0();
    facts.workflow = parent_workflow.clone();
    facts.claim.workflow = parent_workflow.identity();
    let connection = open_in_memory().unwrap();
    thala_store::write::insert_workflow(&connection, child_workflow).unwrap();
    thala_store::write::insert_workflow(&connection, &satisfy_until_done_workflow()).unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    (connection, facts)
}

fn insert_child(
    connection: &rusqlite::Connection,
    parent: &thala_domain::claim::Claim,
    workflow: &Workflow,
    id: &str,
) {
    let mut child = parent.clone();
    child.id = ClaimId::from(id);
    child.root = parent.id.clone();
    child.parent = Some(parent.id.clone());
    child.workflow = workflow.identity();
    child.closure = None;
    thala_store::write::insert_claim(connection, &child).unwrap();
}

#[test]
fn child_reject_closure_roundtrips_as_a_domain_closure() {
    let (mut parent_workflow, child_workflow) = workflows();
    parent_workflow
        .children
        .retain(|declaration| declaration.name == ChildName::from("child_a"));
    parent_workflow
        .bindings
        .retain(|binding| binding.from != BindingSource::Child(ChildName::from("child_b")));
    let (connection, facts) = seeded_parent(parent_workflow, &child_workflow);
    insert_child(&connection, &facts.claim, &child_workflow, "child-a-claim");
    let closure = Closure::Reject {
        reason: NonEmptyString::new("declined").unwrap(),
        decided_by: DecisionId::from("decision-reject-child"),
    };
    thala_store::write::close_claim(
        &connection,
        &ClaimId::from("child-a-claim"),
        &closure,
        1_800_000_000,
        90 * 24 * 60 * 60,
    )
    .unwrap();
    assert!(thala_store::write::close_claim(
        &connection,
        &ClaimId::from("child-a-claim"),
        &closure,
        1_800_000_001,
        90 * 24 * 60 * 60,
    )
    .is_err());

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.children.len(), 1);
    assert_eq!(loaded.children[0].name, ChildName::from("child_a"));
    assert_eq!(loaded.children[0].closure, Some(closure));
}

#[test]
fn same_workflow_identity_for_multiple_child_names_fails_closed() {
    let (parent_workflow, child_workflow) = workflows();
    let (connection, facts) = seeded_parent(parent_workflow, &child_workflow);
    insert_child(&connection, &facts.claim, &child_workflow, "child-a-claim");
    insert_child(&connection, &facts.claim, &child_workflow, "child-b-claim");

    let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
    assert!(
        matches!(
            &error,
            StoreError::InvalidData(message) if message.contains("無法判定 child name")
        ),
        "expected an ambiguity error, got {error:?}"
    );
}

#[test]
fn children_resolved_by_child_name() {
    let (parent_workflow, child_workflow) = workflows();
    let (connection, facts) = seeded_parent(parent_workflow, &child_workflow);
    let child_name = ChildName::from("child_b");
    connection
        .execute(
            "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, repo, target_branch,
                                spec_id, spec_version, workflow_identity, authorization_version,
                                created_seq, child_name)
             VALUES (?1, ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 900, ?9)",
            rusqlite::params![
                "named-child-claim",
                facts.claim.id.as_ref(),
                facts.claim.repo.as_ref(),
                facts.claim.target_branch.as_ref(),
                facts.claim.spec.spec_id.as_ref(),
                facts.claim.spec.version,
                serde_json::to_value(child_workflow.identity())
                    .unwrap()
                    .as_str()
                    .unwrap(),
                facts.claim.authorization_version,
                child_name.as_ref(),
            ],
        )
        .unwrap();

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(loaded.children.len(), 1);
    assert_eq!(loaded.children[0].id, ClaimId::from("named-child-claim"));
    assert_eq!(loaded.children[0].name, child_name);
}
