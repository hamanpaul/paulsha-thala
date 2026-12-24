use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::BudgetId;
use thala_domain::projection::SubmitRecord;
use thala_store::{
    connection::{open_in_memory, StoreError},
    write,
};
use thala_testkit::builders::{write_expiring_authorization_fixture, ClaimFactsBuilder};

#[test]
fn expiry_is_refused_atomically_at_all_authorization_entries() {
    let conn = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-test").build();
    let budget = Budget::new(
        BudgetId::from("expiry-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(50),
    )
    .unwrap();
    let mut record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec.clone(),
        authorization: facts.authorization.clone(),
        budget,
        workflow: facts.workflow.kind,
    };
    let snapshot = || -> Vec<i64> {
        [
            "claims",
            "specs",
            "authorization",
            "budgets",
            "notifications",
        ]
        .iter()
        .map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
        .chain(std::iter::once(
            conn.query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap(),
        ))
        .collect()
    };
    let refused = |result: Result<(), StoreError>, needle: &str| match result {
        Err(StoreError::InvalidData(s)) => {
            assert!(s.starts_with("REFUSED"), "{s}");
            assert!(s.contains(needle), "{s} 應含 {needle}");
        }
        other => panic!("應拒絕：{other:?}"),
    };
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let expiry = |at: u64, restore| {
        Some(AuthorizationExpiryRecord {
            expires_at_unix: at,
            restore,
        })
    };
    let facts_seq = || -> i64 { snapshot().last().copied().unwrap() };

    // 新送件：沒有可還原的版本。
    record.authorization.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::WithParent);
    let before = snapshot();
    refused(
        write::submit_claim(&conn, &record, &facts.workflow).map(|_| ()),
        "--revise-authorization",
    );
    assert_eq!(snapshot(), before);
    // 版本 5 還原到 1 的新送件同樣拒絕。
    record.authorization.version = 5;
    record.authorization.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::Version(1));
    refused(
        write::submit_claim(&conn, &record, &facts.workflow).map(|_| ()),
        "--revise-authorization",
    );
    assert_eq!(snapshot(), before);
    // 期限為 0 是格式錯誤，不是 REFUSED。
    record.authorization.expiry = expiry(0, AuthorizationRestoreKind::Version(1));
    assert!(
        matches!(write::submit_claim(&conn, &record, &facts.workflow), Err(StoreError::InvalidData(s)) if !s.starts_with("REFUSED"))
    );
    assert_eq!(snapshot(), before);
    record.authorization.version = 1;
    record.authorization.expiry = None;
    write::submit_claim(&conn, &record, &facts.workflow).unwrap();

    // 兩個修訂入口各自拒絕每一種無效條件。
    let mut revised = record.authorization.clone();
    revised.version = 2;
    let entries: [(&str, Box<dyn Fn(&_) -> Result<(), StoreError>>); 2] = [
        (
            "version",
            Box::new(|a| write::insert_authorization_version(&conn, &record.claim, 2, a)),
        ),
        (
            "plain",
            Box::new(|a| write::insert_authorization(&conn, &record.claim, a)),
        ),
    ];
    for (name, insert) in &entries {
        let cases = [
            (
                expiry(42, AuthorizationRestoreKind::Version(1)),
                "到期時間已過",
            ),
            (
                expiry(now(), AuthorizationRestoreKind::Version(1)),
                "到期時間已過",
            ),
            (
                expiry(4_000_000_000, AuthorizationRestoreKind::Version(1)),
                "",
            ),
            (
                expiry(4_000_000_000, AuthorizationRestoreKind::WithParent),
                "沒有 spawn 紀錄",
            ),
        ];
        for (index, (case, needle)) in cases.into_iter().enumerate() {
            if index == 2 {
                continue; // 合格案例在下方成功寫入。
            }
            revised.expiry = case;
            let before = snapshot();
            refused(insert(&revised), needle);
            assert_eq!(snapshot(), before, "{name} 案例 {index} 不得寫入");
        }
    }
    // 目標版本不存在：版本 3 指向不存在的版本 2 以外的版本。
    let mut missing = record.authorization.clone();
    missing.version = 4;
    missing.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::Version(3));
    let before = snapshot();
    refused(
        write::insert_authorization_version(&conn, &record.claim, 4, &missing),
        "還原目標不存在",
    );
    refused(
        write::insert_authorization(&conn, &record.claim, &missing),
        "還原目標不存在",
    );
    assert_eq!(snapshot(), before);

    // 合格的 v2 與延長的 v3。
    revised.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::Version(1));
    write::insert_authorization_version(&conn, &record.claim, 2, &revised).unwrap();
    let after_v2 = facts_seq();
    assert!(after_v2 > before.last().copied().unwrap());
    let mut extended = revised.clone();
    extended.version = 3;
    extended.expiry = expiry(4_000_000_100, AuthorizationRestoreKind::Version(1));
    write::insert_authorization(&conn, &record.claim, &extended).unwrap();

    // 還原目標本身帶 expiry：以夾具寫入 v4，再嘗試還原到 v4。
    let mut bad_target = record.authorization.clone();
    bad_target.version = 4;
    bad_target.expiry = expiry(4_000_000_000, AuthorizationRestoreKind::Version(1));
    write_expiring_authorization_fixture(&conn, &record.claim, &bad_target).unwrap();
    let mut over = record.authorization.clone();
    over.version = 5;
    over.expiry = expiry(4_000_000_200, AuthorizationRestoreKind::Version(4));
    let before = snapshot();
    refused(
        write::insert_authorization_version(&conn, &record.claim, 5, &over),
        "還原目標不可帶到期條件",
    );
    refused(
        write::insert_authorization(&conn, &record.claim, &over),
        "還原目標不可帶到期條件",
    );
    assert_eq!(snapshot(), before);
}
