//! #105：load_claim_facts 只讀取並解析每個 kind 最後會被採用的那一列，
//! 結果須與「全表掃描、同 kind 後者覆蓋前者」的舊語意逐 kind 相同。
use rusqlite::Connection;
use std::collections::BTreeMap;
use thala_domain::git_operation::{GitOperation, GitOperationKind, GitOperationResult};
use thala_domain::ids::{BranchName, ClaimId, CommitId, OperationId, RepoId, Seq, SnapshotId};
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::facts::{load_claim_facts, load_snapshot};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn tip(repo: &str, branch: &str, commit: &str, seq: u64) -> Snapshot {
    Snapshot::new(
        SnapshotKind::GitTargetTip,
        Seq(seq),
        SnapshotBody::GitTargetTip(TargetTip {
            repo: RepoId::from(repo),
            branch: BranchName::from(branch),
            commit: CommitId::from(commit),
        }),
    )
    .unwrap()
}

fn pull_request(number: u64, seq: u64) -> Snapshot {
    Snapshot::new(
        SnapshotKind::PullRequest,
        Seq(seq),
        SnapshotBody::PullRequest {
            number,
            head: CommitId::from(format!("head-{number}-{seq}")),
            reviews: Vec::new(),
            comments: Vec::new(),
            state: "open".into(),
        },
    )
    .unwrap()
}

fn provider(name: &str, healthy: bool, seq: u64) -> Snapshot {
    Snapshot::new(
        SnapshotKind::ProviderStatus,
        Seq(seq),
        SnapshotBody::ProviderStatus {
            provider: name.into(),
            healthy,
        },
    )
    .unwrap()
}

fn capability(seq: u64) -> Snapshot {
    Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(seq),
        SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: Vec::new(),
        },
    )
    .unwrap()
}

fn kind_text(kind: SnapshotKind) -> String {
    serde_json::to_string(&kind)
        .unwrap()
        .trim_matches('"')
        .to_owned()
}

/// 舊語意的參考實作：全表（排除隔離）依 (observed_seq, snapshot_id) 遞增走訪，
/// 屬於該 claim 的列依 kind 覆蓋。
fn reference(
    connection: &Connection,
    claim_repo: &RepoId,
    claim_branch: &BranchName,
    pr_numbers: &[u64],
) -> BTreeMap<SnapshotKind, Snapshot> {
    let mut statement = connection
        .prepare(
            "SELECT snapshot_id FROM snapshots s
             WHERE NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
             ORDER BY observed_seq, snapshot_id",
        )
        .unwrap();
    let ids: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = BTreeMap::new();
    for id in ids {
        let snapshot = load_snapshot(connection, &SnapshotId::from(id)).unwrap();
        let belongs = match &snapshot.body {
            SnapshotBody::GitTargetTip(t) => &t.repo == claim_repo && &t.branch == claim_branch,
            SnapshotBody::PullRequest { number, .. } => pr_numbers.contains(number),
            _ => true,
        };
        if belongs {
            out.insert(snapshot.kind, snapshot);
        }
    }
    out
}

fn record_pull_request(connection: &Connection, claim: &ClaimId, number: u64) {
    thala_store::write::insert_git_operation(
        connection,
        &GitOperation {
            id: OperationId::from(format!("op-pr-{number}")),
            claim: claim.clone(),
            kind: GitOperationKind::CreatePullRequest,
            expected_source: None,
            expected_target: None,
            strategy: None,
            expected_result: None,
            ship_candidate: None,
            candidate: None,
            child_candidate: None,
            requested_seq: Seq(9_000),
            result: Some(GitOperationResult::Succeeded {
                receipt: None,
                ship_candidate: None,
                pr_number: Some(number),
                archive: None,
                completed_seq: Seq(9_001),
                resync: None,
            }),
        },
    )
    .unwrap();
}

#[test]
fn latest_snapshot_per_kind_matches_full_scan_semantics() {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    let repo = facts.claim.repo.clone();
    let branch = facts.claim.target_branch.clone();
    let insert = |s: &Snapshot| thala_store::write::insert_snapshot(&connection, s).unwrap();

    // 同 kind 多列。
    insert(&provider("a", true, 1_000));
    insert(&provider("b", false, 1_010));
    // observed_seq 相同、snapshot_id 不同：取 id 較大者。
    let tie_a = provider("tie-a", true, 1_020);
    let tie_b = provider("tie-b", true, 1_020);
    insert(&tie_a);
    insert(&tie_b);
    // 最新列被隔離：退回前一列。
    let isolated = capability(1_100);
    insert(&capability(1_050));
    insert(&isolated);
    thala_store::write::isolate_snapshot(&connection, &isolated.id, "測試用隔離").unwrap();
    // git_target_tip：最新的幾列屬於其他 repo / branch。
    insert(&tip(repo.as_ref(), branch.as_ref(), "own-new", 1_200));
    insert(&tip("other/repo", branch.as_ref(), "foreign-repo", 1_210));
    insert(&tip(repo.as_ref(), "other-branch", "foreign-branch", 1_220));
    // pull_request：最新一列不屬於該 claim，較舊的兩列中 78 屬於。
    insert(&pull_request(78, 1_300));
    insert(&pull_request(78, 1_310));
    insert(&pull_request(77, 1_320));
    record_pull_request(&connection, &facts.claim.id, 78);

    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    let expected = reference(&connection, &repo, &branch, &[78]);
    assert_eq!(loaded.snapshots, expected);

    let expected_provider = if tie_a.id > tie_b.id { &tie_a } else { &tie_b };
    assert_eq!(
        loaded.snapshots.get(&SnapshotKind::ProviderStatus),
        Some(expected_provider)
    );
    assert_eq!(
        loaded.snapshots[&SnapshotKind::AgentCapability].observed_seq,
        Seq(1_050)
    );
    match &loaded.snapshots[&SnapshotKind::GitTargetTip].body {
        SnapshotBody::GitTargetTip(t) => assert_eq!(t.commit, CommitId::from("own-new")),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        loaded.snapshots[&SnapshotKind::PullRequest].observed_seq,
        Seq(1_310)
    );
}

#[test]
fn kind_without_matching_row_is_absent() {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    // 只有不屬於該 claim 的 pull_request，不會出現在結果。
    thala_store::write::insert_snapshot(&connection, &pull_request(77, 1_000)).unwrap();
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert!(!loaded.snapshots.contains_key(&SnapshotKind::PullRequest));
}

fn insert_raw(
    connection: &Connection,
    id: &str,
    kind: SnapshotKind,
    seq: i64,
    body: &str,
    digest: &str,
) {
    connection
        .execute(
            "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
             VALUES (?1, ?2, ?3, 'resource_race', ?4, ?5)",
            rusqlite::params![id, kind_text(kind), seq, body, digest],
        )
        .unwrap();
}

#[test]
fn unparsable_row_that_is_never_selected_is_not_read() {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    thala_store::write::insert_snapshot(&connection, &capability(2_000)).unwrap();
    // 較舊且永遠不會被採用的壞列。
    insert_raw(
        &connection,
        "broken-old",
        SnapshotKind::AgentCapability,
        1,
        "{not json",
        "x",
    );
    let loaded = load_claim_facts(&connection, &facts.claim.id).unwrap();
    assert_eq!(
        loaded.snapshots[&SnapshotKind::AgentCapability].observed_seq,
        Seq(2_000)
    );
}

#[test]
fn digest_mismatch_on_selected_row_still_fails() {
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &ClaimFactsBuilder::t0()).unwrap();
    let good = capability(2_000);
    let body = serde_json::to_string(&good.body).unwrap();
    // 以正確 id 但錯誤 digest 的列作為最新列。
    let newest = capability(3_000);
    let newest_body = serde_json::to_string(&newest.body).unwrap();
    assert_eq!(body, newest_body);
    insert_raw(
        &connection,
        newest.id.as_ref(),
        SnapshotKind::AgentCapability,
        3_000,
        &newest_body,
        "sha256:wrong",
    );
    let error = load_claim_facts(&connection, &facts.claim.id).unwrap_err();
    assert!(
        matches!(&error, StoreError::InvalidData(message) if message.contains("digest")),
        "{error:?}"
    );
}
