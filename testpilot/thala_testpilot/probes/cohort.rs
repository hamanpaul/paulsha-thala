use rusqlite::{params, Connection};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Instant,
};
use thala_domain::{
    budget::{Budget, BudgetOwner, BudgetScope, Units},
    digest::Digest,
    ids::{BudgetId, BuildId, ClaimId, NonEmptyString},
    intervention::counted_intervention_kinds,
    measurement::*,
    projection::{SubmitPlacementRecord, SubmitRecord},
    trial::{EnvelopeLimitKind, HarnessEnvelopeRecord, TrialEnvelopeRecord},
    workflow::Workflow,
};
use thala_store::{
    connection::{open_path, open_read_only, StoreError},
    facts, write,
};
use thala_testkit::builders::ClaimFactsBuilder;

struct Submission {
    record: SubmitRecord,
    workflow: Workflow,
}

fn seed(path: &Path, items: usize, total: usize, detail: usize) {
    let db = open_path(path).unwrap();
    let freeze = installed(&db);
    let workflow: Workflow = serde_json::from_str(WORKFLOW).unwrap();
    let mut claims = Vec::new();
    for i in 1..=items {
        let data = frozen(
            submission(
                &format!("root-{i}"),
                workflow.clone(),
                Some(&format!("#{i}")),
                "m5-trial",
            ),
            &freeze,
        );
        claims.push(
            submit(
                &db,
                &data,
                &SubmitPlacementRecord::default(),
                &registry(&[i as u64]),
            )
            .unwrap(),
        );
    }
    // 同序號時按 id 排序。交錯放入兩種計數、未計數及沒有歸屬的紀錄。
    let tx = db.unchecked_transaction().unwrap();
    let mut insert = tx
        .prepare(
            "INSERT INTO interventions (
        intervention_id, claim_id, taxonomy_revision, kind, source, actions_json,
        detail, occurred_unix, recorded_unix, recorded_seq)
        VALUES (?1,?2,?3,?4,'main_agent_declared',?5,?6,1000,1000,?7)",
        )
        .unwrap();
    let text = "d".repeat(detail);
    for i in 0..total {
        let claim = claims.get(i % items.max(1)).filter(|_| i % 7 != 0);
        let (kind, actions) = if claim.is_none() {
            ("break_glass", r#"["direct_db"]"#)
        } else {
            (["submission", "manual_retry", "takeover"][i % 3], "[]")
        };
        insert
            .execute(params![
                format!("row-{}", total - i),
                claim.map(ClaimId::as_ref),
                TAXONOMY_REVISION,
                kind,
                actions,
                text,
                i / 5
            ])
            .unwrap();
    }
    drop(insert);
    tx.commit().unwrap();
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let path = Path::new(&args[1]);
    let items: usize = args[2].parse().unwrap();
    if args.len() == 5 {
        return seed(
            path,
            items,
            args[3].parse().unwrap(),
            args[4].parse().unwrap(),
        );
    }
    let db = open_read_only(path).unwrap();
    let (freeze, installed) = facts::load_active_measurement_freeze(&db).unwrap().unwrap();
    let table = PriceTableRecord {
        revision: "test".into(),
        effective_date: "2026-10-01".into(),
        currency: "USD".into(),
        entries: vec![],
    };
    let start = Instant::now();
    let views = facts::load_cohort_items(&db, &freeze, installed, &table, 1200).unwrap();
    eprintln!("{}", start.elapsed().as_nanos());
    assert_eq!(views.len(), items);
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &views).unwrap();
    println!("{:x}", hash.finalize());
}
