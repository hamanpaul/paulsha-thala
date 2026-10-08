use std::fs;
use std::path::PathBuf;
use thala_domain::digest::{canonical_json, Digest};
use thala_domain::workflow::Workflow;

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
fn platform_contract() {
    let directory = TempDirectory::new();
    let migration_digest = Digest::of(include_str!("../../thala-store/migrations/0001_init.sql"));
    let mut identities = Vec::new();

    for (name, fixture, expected_hex) in WORKFLOWS {
        let parsed: Workflow = serde_json::from_str(fixture).expect("fixture workflow parses");
        parsed.validate().expect("fixture workflow validates");
        let identity = identity_hex(&parsed);
        assert_eq!(
            identity, expected_hex,
            "{name} identity is a fixed contract"
        );
        assert_ne!(identity, migration_digest.to_string());

        let crlf = fixture.replace('\n', "\r\n");
        let path = directory.0.join(format!("{name}.json"));
        fs::write(&path, crlf).expect("write CRLF fixture under tempdir");
        let read_back = fs::read_to_string(path).expect("read CRLF fixture");
        let parsed_crlf: Workflow =
            serde_json::from_str(&read_back).expect("CRLF workflow JSON parses");
        assert_eq!(
            identity_hex(&parsed_crlf),
            expected_hex,
            "{name} CRLF identity"
        );

        let round_trip: Workflow = serde_json::from_str(
            &serde_json::to_string(&parsed_crlf).expect("workflow serializes"),
        )
        .expect("serialized workflow parses");
        assert_eq!(round_trip, parsed_crlf, "{name} round trip is value based");
        identities.push(identity);
    }
    assert_eq!(identities.len(), 6);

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
        fs::remove_dir_all(&self.0).expect("remove temporary fixture directory");
    }
}
