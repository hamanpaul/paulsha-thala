//! §13.4 WP13: static platform contracts have no ClaimFacts path, so assert_both_paths is not applicable.

use std::fs;
use std::path::PathBuf;
use thala_domain::digest::{canonical_json, Digest};
use thala_domain::workflow::{Workflow, WorkflowIdentity};

const WORKFLOWS: [(&str, &str, &str); 6] = [
    (
        "classify_children",
        include_str!("fixtures/workflow/classify_children.json"),
        "efc60c4f54b6b6f9da066eaf5719f35c0796de58b543039b90958ff928b8a760",
    ),
    (
        "multi_producer_integrate",
        include_str!("fixtures/workflow/multi_producer_integrate.json"),
        "9b03b60e1a42e37921acbbf8ee0f811164a77211c93d60f8e0aea54b4361cc0c",
    ),
    (
        "cross_validation",
        include_str!("fixtures/workflow/cross_validation.json"),
        "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847",
    ),
    (
        "generate_select",
        include_str!("fixtures/workflow/generate_select.json"),
        "dfca37d7f0abcfa0ad9faea4815fe1b2d09f90b70dd03cc3e05d88fdcb5834fb",
    ),
    (
        "compare_tournament",
        include_str!("fixtures/workflow/compare_tournament.json"),
        "aa423d7cd1cb97758e710476b8b34f81519148195a48e2393ae9de7734bb4419",
    ),
    (
        "satisfy_until_done",
        include_str!("fixtures/workflow/satisfy_until_done.json"),
        "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6",
    ),
];

#[test]
fn platform_contract_a_crlf_paths_and_identity() {
    let directory = TempDirectory::new();

    for (name, fixture, expected_hex) in WORKFLOWS {
        let parsed = parse_workflow(name, fixture);
        assert_eq!(identity_hex(&parsed), expected_hex, "{name} fixed identity");

        let crlf = fixture.replace('\n', "\r\n");
        let path = directory.0.join(format!("{name}.json"));
        fs::write(&path, crlf)
            .unwrap_or_else(|error| panic!("{name} CRLF fixture writes under tempdir: {error}"));
        let read_back = fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("{name} CRLF fixture reads from tempdir: {error}"));
        assert!(read_back.contains("\r\n"), "{name} file retains CRLF bytes");
        let parsed_crlf = parse_workflow(name, &read_back);
        assert_eq!(
            identity_hex(&parsed_crlf),
            expected_hex,
            "{name} CRLF identity"
        );
    }
}

#[test]
fn platform_contract_b_canonical_json_preserves_crlf() {
    let crlf_value = "first\r\nsecond";
    assert_eq!(
        canonical_json(&crlf_value),
        br#""first\r\nsecond""#,
        "canonical JSON preserves CRLF bytes inside string values"
    );
    assert_eq!(
        Digest::of(&crlf_value).to_string(),
        "d7cf44a8f17d379d604ec1a1548c605a3311ae4b9981d8ec0517de778d5ea8b6",
        "CRLF string digest is a fixed cross-platform contract"
    );
}

#[test]
fn platform_contract_c_workflow_serialization_round_trip() {
    for (name, fixture, _) in WORKFLOWS {
        let parsed = parse_workflow(name, fixture);
        let serialized = serde_json::to_string(&parsed)
            .unwrap_or_else(|error| panic!("{name} workflow serializes: {error}"));
        let round_trip: Workflow = serde_json::from_str(&serialized)
            .unwrap_or_else(|error| panic!("{name} serialized workflow parses: {error}"));
        assert_eq!(round_trip, parsed, "{name} round trip is value based");
    }
}

#[test]
fn platform_contract_d_migration_sql_is_not_an_identity_input() {
    let migration_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../thala-store/migrations/0001_init.sql");
    let migration_sql = fs::read_to_string(&migration_path).unwrap_or_else(|error| {
        panic!(
            "read migration SQL at {}: {error}",
            migration_path.display()
        )
    });
    let migration_digest = Digest::of(&migration_sql);
    let changed_migration_sql = format!("{migration_sql}\n-- identity probe");
    let changed_migration_digest = Digest::of(&changed_migration_sql);
    assert_ne!(migration_digest, changed_migration_digest);

    // This function type is the contract: workflow identity accepts only a Workflow, so a
    // migration SQL digest cannot enter its input. Compare every fixed workflow identity across
    // both observed SQL digests; neither migration revision changes an identity.
    let identity: fn(&Workflow) -> WorkflowIdentity = Workflow::identity;

    for (name, fixture, expected_hex) in WORKFLOWS {
        let parsed = parse_workflow(name, fixture);
        let value_before_migration_change = identity(&parsed);
        let migration_digest_after_change = changed_migration_digest;
        assert_ne!(migration_digest, migration_digest_after_change);
        let reparsed = parse_workflow(name, fixture);
        let value_after_migration_change = identity(&reparsed);
        assert_eq!(
            value_before_migration_change, value_after_migration_change,
            "{name} identity is unchanged when migration SQL changes"
        );
        assert_eq!(
            value_before_migration_change,
            parsed.identity(),
            "{name} identity uses the workflow value"
        );
        let identity_hex = serde_json::from_value::<String>(
            serde_json::to_value(value_before_migration_change).expect("identity JSON"),
        )
        .expect("workflow identity serializes as lowercase hex");
        assert_eq!(identity_hex, expected_hex, "{name} identity contract");
    }
}

fn parse_workflow(name: &str, fixture: &str) -> Workflow {
    let parsed: Workflow = serde_json::from_str(fixture)
        .unwrap_or_else(|error| panic!("{name} fixture workflow parses: {error}"));
    parsed
        .validate()
        .unwrap_or_else(|errors| panic!("{name} fixture workflow validates: {errors:?}"));
    parsed
}

fn identity_hex(workflow: &Workflow) -> String {
    serde_json::from_value(serde_json::to_value(workflow.identity()).expect("identity JSON"))
        .expect("workflow identity serializes as lowercase hex")
}

struct TempDirectory(PathBuf);

impl TempDirectory {
    fn new() -> Self {
        let root = std::env::temp_dir();
        for attempt in 0..1000 {
            let path = root.join(format!(
                "thala-platform-contract-{}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create temporary fixture directory: {error}"),
            }
        }
        panic!("could not allocate a unique temporary fixture directory");
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            if error.kind() != std::io::ErrorKind::NotFound {
                eprintln!("platform fixture temporary directory cleanup failed: {error}");
            }
        }
    }
}
