//! 同案經驗：來源、存放與使用回報。
mod common;

use std::collections::BTreeMap;

use common::m3::{dispatch_record, seeded_m3};
use rusqlite::{params, Connection};
use thala_domain::experience::{bundle_digest, ExperienceKind, ExperienceUsageKind};
use thala_domain::ids::ClaimId;
use thala_store::connection::open_fixture_in_memory;
use thala_store::facts::{
    load_issue_experience, load_memory_bundle, load_memory_usage, load_workflow_stats,
    mutation_audit_findings, witness_check,
};
use thala_store::write::{
    dispatch_job, record_memory_bundle, record_memory_usage, DispatchOutcome,
};

struct Fixture(Connection);

impl Fixture {
    fn new() -> Self {
        let conn = open_fixture_in_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO workflows(workflow_identity,kind,version,definition_json)
             VALUES('w','satisfy_until_done',1,'{}');",
        )
        .unwrap();
        Self(conn)
    }

    fn claim(&self, id: &str, repo: &str, issue: Option<&str>, seq: u64) {
        let content =
            serde_json::json!({"goal": format!("{id} 的目標"), "jev_fields": {"task_class": null}});
        self.0
            .execute(
                "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES(?1,1,?2,'d',?3)",
                params![id, content.to_string(), seq],
            )
            .unwrap();
        self.0
            .execute(
                "INSERT INTO claims(claim_id,root_claim_id,issue_ref,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
                 VALUES(?1,?1,?2,?3,'main',?1,1,'w',1,?4)",
                params![id, issue, repo, seq],
            )
            .unwrap();
        self.0
            .execute("INSERT INTO claim_clock VALUES(?1,?2)", params![id, seq])
            .unwrap();
    }

    fn job(&self, claim: &str, job: &str, persona: &str, input: &str, payload: &str, seq: u64) {
        self.0
            .execute(
                "INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
                 VALUES(?1,1,?2,?3,?3,'codex','m','bash','d','d',?4,'d','r','launched',?5)",
                params![job, claim, persona, input, seq],
            )
            .unwrap();
        self.0
            .execute(
                "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,acceptance,terminal_exit)
                 VALUES(?1,1,?2,'{}','completed',?3,'applied',0)",
                params![job, seq, payload],
            )
            .unwrap();
    }

    fn evidence(&self, claim: &str, job: &str, producer: &str, findings: &str, seq: u64) {
        let (gate, round) = match producer {
            "gate" => (Some("g"), None),
            _ => (None, Some(1)),
        };
        let accepted = (producer != "unaccepted").then_some(seq);
        let producer = if producer == "gate" {
            "gate"
        } else {
            "reviewer"
        };
        self.0
            .execute(
                "INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,findings_json,provenance_json,accepted,created_seq,accepted_seq)
                 VALUES('e-'||?1,?2,'candidate','x',?3,?4,?5,?6,1,'[]','{}','fail',?7,'{}',?8,?1,?9)",
                params![seq, claim, producer, gate, round, job, findings, accepted.is_some(), accepted],
            )
            .unwrap();
    }

    fn decide(&self, claim: &str, kind: &str, content: serde_json::Value, seq: u64) {
        self.0
            .execute(
                "INSERT INTO decisions(decision_id,claim_id,kind,content_json,created_seq) VALUES('d-'||?1,?2,?3,?4,?1)",
                params![seq, claim, kind, content.to_string()],
            )
            .unwrap();
    }

    fn close(&self, claim: &str, kind: &str, closure: &str, seq: u64) {
        self.0
            .execute(
                "UPDATE claims SET closure_kind=?2,closure_json=?3,closure_seq=?4 WHERE claim_id=?1",
                params![claim, kind, closure, seq],
            )
            .unwrap();
    }

    /// 依 seq 排列的種類、來源與內容。
    fn experience(&self, claim: &str) -> Vec<(ExperienceKind, String, String)> {
        let mut records =
            load_issue_experience(&self.0, &ClaimId::from(claim), str::to_owned).unwrap();
        records.sort_by_key(|record| record.seq);
        records
            .into_iter()
            .map(|record| (record.kind, record.source, record.text))
            .collect()
    }
}

fn finding(id: &str) -> String {
    serde_json::json!([{"id": id, "disposition": "repair"}]).to_string()
}

#[test]
fn later_claim_sees_rulings_findings_blockers_and_outcomes() {
    use ExperienceKind::*;
    let db = Fixture::new();
    for (index, id) in ["done", "withdrawn", "now"].iter().enumerate() {
        db.claim(id, "org/one", Some("7"), index as u64 + 1);
    }
    db.job(
        "done",
        "build",
        "builder",
        "{}",
        r#"{"summary":"改用行程樹辨識"}"#,
        10,
    );
    db.job("done", "review", "reviewer", "{}", "{}", 11);
    db.evidence("done", "review", "reviewer", &finding("沒有核對行程"), 12);
    db.evidence("done", "review", "reviewer", &finding("建議改名"), 13);
    // 同一筆意見先裁定要修，後來改為不修，只看最後一次。
    for (seq, disposition, note) in [
        (14, serde_json::json!("repair"), "先修"),
        (
            15,
            serde_json::json!({"dismissed": {"reason": "沿用名稱"}}),
            "名稱不改",
        ),
    ] {
        db.decide(
            "done",
            "finding_disposition_override",
            serde_json::json!({"finding_ruling": {
                "evidence": "e-13", "finding": "建議改名", "disposition": disposition, "note": note,
            }}),
            seq,
        );
    }
    db.close(
        "done",
        "done",
        r#"{"done":{"closing_operations":[],"merge_commit":"c0ffee","merge_operation":"o","ship_candidate":"s"}}"#,
        16,
    );
    db.job(
        "withdrawn",
        "blocked",
        "builder",
        "{}",
        r#"{"blocker":{"kind":"spec_conflict","evidence":"e","finding":"要改 scripts","reason":"不在範圍內"}}"#,
        20,
    );
    db.close(
        "withdrawn",
        "reject",
        r#"{"decided_by":"owner","reason":"規格修訂後重送"}"#,
        21,
    );

    assert_eq!(
        db.experience("now"),
        [
            (Finding, "e-12".into(), "沒有核對行程".into()),
            (Ruling, "d-15".into(), "名稱不改（原意見：建議改名）".into()),
            (
                Merged,
                "c0ffee".into(),
                "目標：done 的目標\n做法：改用行程樹辨識".into()
            ),
            (
                Blocker,
                "blocked@1".into(),
                "不在範圍內（對應的意見：要改 scripts）".into()
            ),
            (Withdrawn, "withdrawn".into(), "規格修訂後重送".into()),
        ]
    );
}

#[test]
fn other_repo_other_issue_own_records_and_gate_noise_are_excluded() {
    let db = Fixture::new();
    db.claim("other-repo", "org/two", Some("7"), 1);
    db.claim("other-issue", "org/one", Some("8"), 2);
    db.claim("no-issue", "org/one", None, 3);
    db.claim("gate-only", "org/one", Some("7"), 4);
    db.claim("now", "org/one", Some("7"), 5);
    db.claim("also-no-issue", "org/one", None, 6);
    for (index, id) in ["other-repo", "other-issue", "no-issue", "gate-only", "now"]
        .iter()
        .enumerate()
    {
        let seq = 10 + index as u64;
        db.job(id, id, "reviewer", "{}", "{}", seq);
        let producer = if *id == "gate-only" {
            "gate"
        } else {
            "reviewer"
        };
        db.evidence(id, id, producer, &finding(id), seq + 10);
    }
    db.evidence(
        "gate-only",
        "gate-only",
        "unaccepted",
        &finding("未採用"),
        40,
    );
    assert_eq!(db.experience("now"), []);
    assert_eq!(db.experience("also-no-issue"), []);
    // 較早的 claim 看不到後來的。
    assert_eq!(db.experience("gate-only"), []);
    db.claim("later", "org/one", Some("7"), 50);
    assert_eq!(
        db.experience("later"),
        [(ExperienceKind::Finding, "e-24".into(), "now".into())]
    );
}

#[test]
fn secrets_are_scrubbed_before_the_goal_is_shortened() {
    let db = Fixture::new();
    // 憑證跨過目標的截短位置。
    let id = format!("{} SECRET", "字".repeat(145));
    db.claim(&id, "org/one", Some("7"), 1);
    db.claim("now", "org/one", Some("7"), 2);
    db.close(
        &id,
        "done",
        r#"{"done":{"closing_operations":[],"merge_commit":"c0ffee","merge_operation":"o","ship_candidate":"s"}}"#,
        3,
    );
    let records = load_issue_experience(&db.0, &ClaimId::from("now"), |text| {
        text.replace("SECRET", "***")
    })
    .unwrap();
    assert!(records[0].text.contains(" ***") && !records[0].text.contains("SEC"));
}

#[test]
fn stats_work_before_the_database_is_migrated() {
    let mut conn = Connection::open_in_memory().unwrap();
    thala_store::migrate::migrate_with(&mut conn, &thala_store::migrate::MIGRATIONS[..8], None)
        .unwrap();
    let stats = load_workflow_stats(&conn, None, None, None).unwrap();
    assert!(stats.same_issue.usage.is_empty());
}

#[test]
fn bundle_is_stored_once_and_must_exist_before_dispatch() {
    let (conn, facts, budget) = seeded_m3(2);
    let records = vec![thala_domain::experience::ExperienceRecord {
        kind: ExperienceKind::Finding,
        claim: ClaimId::from("earlier"),
        source: "e-1".into(),
        text: "沒有核對行程".into(),
        seq: thala_domain::ids::Seq(1),
    }];
    let digest = bundle_digest(&records);
    let mut record = dispatch_record(&facts, &budget, "with-memory", 1);
    record.job.input.memory_bundle = Some(digest);
    assert!(dispatch_job(&conn, &record, 8, 10)
        .unwrap_err()
        .to_string()
        .contains("不存在的經驗"));

    assert_eq!(record_memory_bundle(&conn, &records).unwrap(), digest);
    assert_eq!(record_memory_bundle(&conn, &records).unwrap(), digest);
    let stored: u64 = conn
        .query_row("SELECT count(*) FROM memory_bundles", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored, 1);
    assert_eq!(
        load_memory_bundle(&conn, &digest).unwrap(),
        Some(records.clone())
    );
    assert_eq!(
        load_memory_bundle(&conn, &bundle_digest(&[])).unwrap(),
        None
    );
    assert_eq!(
        dispatch_job(&conn, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );

    // 重複收取時保留第一次的回報。
    let job = &record.job.r#ref;
    record_memory_usage(
        &conn,
        job,
        &BTreeMap::from([(1, ExperienceUsageKind::Applied)]),
    )
    .unwrap();
    record_memory_usage(
        &conn,
        job,
        &BTreeMap::from([(1, ExperienceUsageKind::NotRead)]),
    )
    .unwrap();
    assert_eq!(
        load_memory_usage(&conn, job).unwrap(),
        BTreeMap::from([(1, ExperienceUsageKind::Applied)])
    );
    assert!(witness_check(&conn).unwrap().is_empty());
    assert!(mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn stats_compare_follow_up_claims_with_and_without_experience() {
    let db = Fixture::new();
    for (index, (id, issue)) in [
        ("first", Some("7")),
        ("without", Some("7")),
        ("with", Some("7")),
        ("open", Some("7")),
        ("other", Some("8")),
    ]
    .into_iter()
    .enumerate()
    {
        db.claim(id, "org/one", issue, index as u64 + 1);
    }
    let bundle = r#"{"memory_bundle":"abc"}"#;
    for (id, input, seq) in [
        ("without", "{\"memory_bundle\":null}", 10),
        ("with", bundle, 20),
    ] {
        db.job(id, id, "builder", input, "{}", seq);
    }
    db.evidence("without", "without", "reviewer", &finding("x"), 30);
    db.0.execute(
        "INSERT INTO memory_usage VALUES('with',1,1,'applied',1),('with',1,2,'applied',1),('with',1,3,'not_read',1)",
        [],
    )
    .unwrap();
    for (seq, id) in ["first", "without", "with", "other"].iter().enumerate() {
        db.close(id, "reject", r#"{"reason":"r"}"#, 50 + seq as u64);
    }
    let stats = load_workflow_stats(&db.0, None, None, None)
        .unwrap()
        .same_issue;
    assert_eq!(
        (
            stats.with_experience.closed,
            stats.without_experience.closed
        ),
        (1, 1)
    );
    let first = &stats.without_experience.first_review_pass;
    assert_eq!((first.numerator, first.denominator), (0, 1));
    assert_eq!(stats.with_experience.first_review_pass.missing, 1);
    assert_eq!(
        stats.usage,
        BTreeMap::from([
            (ExperienceUsageKind::Applied, 2),
            (ExperienceUsageKind::NotRead, 1)
        ])
    );
}
