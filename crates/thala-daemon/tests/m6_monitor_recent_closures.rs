#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::projection::{MonitorQuery, MonitorReply};

#[test]
fn empty_recent_closures() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let MonitorReply::RecentClosures { closures, next } =
        fixture.request(MonitorQuery::RecentClosures {
            limit: 2,
            before: None,
        })
    else {
        panic!("recent closures reply")
    };
    assert!(closures.is_empty());
    assert!(next.is_none());
}

#[test]
fn pages_order_and_new_closures() {
    use thala_domain::projection::ClosureCursorView;
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let db = fixture.open_database();
    let mut ids = Vec::new();
    for (i, time) in [10, 20, 20, 30, 40].into_iter().enumerate() {
        let (id, _) = fixture.seed_claim(&format!("closed-{i}"));
        thala_store::write::cancel_claim(&db, &id, "reason", time, 60).unwrap();
        ids.push(id);
    }
    let page = |before: Option<ClosureCursorView>, limit| {
        let MonitorReply::RecentClosures { closures, next } =
            fixture.request(MonitorQuery::RecentClosures { limit, before })
        else {
            panic!("page")
        };
        (
            closures
                .into_iter()
                .map(|row| row.claim)
                .collect::<Vec<_>>(),
            next,
        )
    };
    assert_eq!(page(None, 0), (vec![], None));
    assert_eq!(
        page(None, 1000).0,
        vec![
            ids[4].clone(),
            ids[3].clone(),
            ids[2].clone(),
            ids[1].clone(),
            ids[0].clone()
        ]
    );
    let (first, cursor) = page(None, 2);
    assert_eq!(first, vec![ids[4].clone(), ids[3].clone()]);
    let (new, _) = fixture.seed_claim("newer");
    thala_store::write::cancel_claim(&db, &new, "reason", 50, 60).unwrap();
    let (second, cursor) = page(cursor, 2);
    assert_eq!(second, vec![ids[2].clone(), ids[1].clone()]);
    let (third, cursor) = page(cursor, 2);
    assert_eq!(third, vec![ids[0].clone()]);
    assert!(cursor.is_none());
    db.execute(
        "UPDATE claims SET closure_unix = NULL WHERE claim_id = ?1",
        [ids[4].as_ref()],
    )
    .unwrap();
    assert_eq!(page(None, 100).0.last(), Some(&ids[4]));
}

#[test]
fn limit_and_json_size() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let db = fixture.open_database();
    for i in 0..101 {
        let (id, _) = fixture.seed_claim(&format!("limit-{i}"));
        thala_store::write::cancel_claim(&db, &id, "reason", i + 1, 60).unwrap();
    }
    let MonitorReply::RecentClosures { closures, next } =
        fixture.request(MonitorQuery::RecentClosures {
            limit: 1000,
            before: None,
        })
    else {
        panic!("page")
    };
    assert_eq!(closures.len(), 100);
    assert!(next.is_some());
    let reason = "x".repeat(2_200_000);
    for i in 0..2 {
        let (id, _) = fixture.seed_claim(&format!("large-{i}"));
        thala_store::write::cancel_claim(&db, &id, &reason, 1000 + i, 60).unwrap();
    }
    let MonitorReply::RecentClosures { closures, next } =
        fixture.request(MonitorQuery::RecentClosures {
            limit: 2,
            before: None,
        })
    else {
        panic!("large page")
    };
    assert_eq!(closures.len(), 1);
    assert!(next.is_some());
    let MonitorReply::RecentClosures { closures, .. } =
        fixture.request(MonitorQuery::RecentClosures {
            limit: 1,
            before: next,
        })
    else {
        panic!("continuation")
    };
    assert_eq!(closures.len(), 1);
    let (id, _) = fixture.seed_claim("oversize");
    thala_store::write::cancel_claim(&db, &id, &"y".repeat(4_200_000), 2000, 60).unwrap();
    assert!(matches!(
        fixture.request(MonitorQuery::RecentClosures {
            limit: 1,
            before: None
        }),
        MonitorReply::Error(thala_domain::projection::MonitorError::Malformed)
    ));
}

#[test]
fn final_page_fits_without_next_at_json_boundary() {
    for count in [1, 2] {
        let fixture = Fixture::new();
        let _server = fixture.start_server();
        let db = fixture.open_database();
        let mut ids = Vec::new();
        for i in 0..count {
            let (id, _) = fixture.seed_claim(&format!("boundary-{i}"));
            thala_store::write::cancel_claim(&db, &id, "x", i + 1, 60).unwrap();
            ids.push(id);
        }
        let query = || MonitorQuery::RecentClosures {
            limit: 100,
            before: None,
        };
        let baseline = fixture.request(query());
        let size = serde_json::to_vec(&baseline).unwrap().len() + 1;
        let reason = "x".repeat(1 + 4 * 1024 * 1024 - size);
        let payload: String = db
            .query_row(
                "SELECT closure_json FROM claims WHERE claim_id = ?1",
                [ids[0].as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        let mut payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        payload["reason"] = reason.into();
        db.execute_batch("DROP TRIGGER claims_closure_immutable")
            .unwrap();
        db.execute(
            "UPDATE claims SET closure_json = ?1 WHERE claim_id = ?2",
            rusqlite::params![payload.to_string(), ids[0].as_ref()],
        )
        .unwrap();
        let reply = fixture.request(query());
        assert_eq!(
            serde_json::to_vec(&reply).unwrap().len() + 1,
            4 * 1024 * 1024
        );
        let MonitorReply::RecentClosures { closures, next } = reply else {
            panic!("final page")
        };
        assert_eq!(closures.len(), count as usize);
        assert!(next.is_none());
    }
}

#[test]
fn a_full_page_still_validates_the_extra_row_but_not_later_rows() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let db = fixture.open_database();
    let (bad, _) = fixture.seed_claim("invalid-closure");
    db.execute(
        "UPDATE claims SET closure_unix=1, closure_seq=1, closure_kind='done', closure_json='{}'
         WHERE claim_id = ?1",
        [bad.as_ref()],
    )
    .unwrap();
    // 確認以 JSON 跳脫後的長度分頁。兩筆原始字串合計仍小於 4 MiB。
    let reason = "\n\"\\界".repeat(250_000);
    for time in [2, 3] {
        let (id, _) = fixture.seed_claim(&format!("escaped-{time}"));
        thala_store::write::cancel_claim(&db, &id, &reason, time, 60).unwrap();
    }
    let page = |limit| {
        fixture.request(MonitorQuery::RecentClosures {
            limit,
            before: None,
        })
    };
    assert!(
        matches!(page(0), MonitorReply::RecentClosures { closures, next: None } if closures.is_empty())
    );
    // limit=1 僅讀前兩筆。limit=2 的第二筆雖已放不下，仍須檢查損壞的第三筆。
    assert!(
        matches!(page(1), MonitorReply::RecentClosures { closures, next: Some(_) } if closures.len() == 1)
    );
    assert!(matches!(
        page(2),
        MonitorReply::Error(thala_domain::projection::MonitorError::Malformed)
    ));
}

#[test]
fn first_row_after_cursor_too_large_only_after_json_escaping() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let db = fixture.open_database();
    let (large, _) = fixture.seed_claim("escaped-oversize");
    let reason = "x\n".repeat(1_420_000);
    thala_store::write::cancel_claim(&db, &large, &reason, 1, 60).unwrap();
    let (small, _) = fixture.seed_claim("newer");
    thala_store::write::cancel_claim(&db, &small, "ok", 2, 60).unwrap();

    let page = |before| fixture.request(MonitorQuery::RecentClosures { before, limit: 100 });
    let MonitorReply::RecentClosures { closures, next } = page(None) else {
        panic!("第一頁應容得下最新一筆");
    };
    assert_eq!(closures.len(), 1);
    assert_eq!(closures[0].claim, small);
    assert!(next.is_some());
    assert!(matches!(
        page(next),
        MonitorReply::Error(thala_domain::projection::MonitorError::Malformed)
    ));
}
