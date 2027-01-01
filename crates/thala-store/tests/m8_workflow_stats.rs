//! 工作流程統計：分母、分子與成效的定義。
use rusqlite::{params, Connection};
use thala_domain::projection::{WorkflowStatsView, WorkflowUsageView};
use thala_domain::workflow::WorkflowKind;
use thala_store::connection::open_fixture_in_memory;
use thala_store::facts::load_workflow_stats;

const KINDS: [&str; 6] = [
    "satisfy_until_done",
    "classify_children",
    "multi_producer_integrate",
    "generate_select",
    "compare_tournament",
    "cross_validation",
];

struct Fixture {
    conn: Connection,
    next: u64,
}

struct NewClaim<'a> {
    id: &'a str,
    kind: &'a str,
    class: Option<&'a str>,
    issue: Option<&'a str>,
    parent: Option<&'a str>,
    repo: &'a str,
}

fn claim<'a>(id: &'a str, kind: &'a str, class: &'a str) -> NewClaim<'a> {
    NewClaim {
        id,
        kind,
        class: Some(class),
        issue: None,
        parent: None,
        repo: "org/one",
    }
}

impl Fixture {
    fn new() -> Self {
        let conn = open_fixture_in_memory().unwrap();
        // 子 claim 的生成授權另有測試，這裡只需要父子關係。
        conn.execute_batch("DROP TRIGGER claim_clock_child_requires_spawn")
            .unwrap();
        for kind in KINDS {
            conn.execute(
                "INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES(?1,?1,1,'{}')",
                [kind],
            )
            .unwrap();
        }
        Self { conn, next: 1 }
    }

    fn seq(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn spec(&mut self, claim: &str, version: u32, class: Option<&str>) {
        let seq = self.seq();
        let content = serde_json::json!({"jev_fields": {"task_class": class}}).to_string();
        self.conn
            .execute(
                "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq) VALUES(?1,?2,?3,'d',?4)",
                params![claim, version, content, seq],
            )
            .unwrap();
    }

    fn submit(&mut self, new: NewClaim<'_>, unix: u64) {
        self.spec(new.id, 1, new.class);
        let seq = self.seq();
        self.conn
            .execute(
                "INSERT INTO claims(claim_id,root_claim_id,parent_claim_id,issue_ref,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
                 VALUES(?1,?2,?3,?4,?5,'main',?1,1,?6,1,?7)",
                params![new.id, new.parent.unwrap_or(new.id), new.parent, new.issue, new.repo, new.kind, seq],
            )
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO claim_clock VALUES(?1,?2)",
                params![new.id, unix],
            )
            .unwrap();
    }

    fn close(&mut self, claim: &str, kind: &str) {
        let seq = self.seq();
        self.conn
            .execute(
                "UPDATE claims SET closure_kind=?2,closure_json='{\"reason\":\"r\"}',closure_seq=?3 WHERE claim_id=?1",
                params![claim, kind, seq],
            )
            .unwrap();
    }

    fn job(
        &mut self,
        claim: &str,
        stage: &str,
        attempt: u32,
        persona: &str,
        outcome: &str,
        unix: u64,
    ) {
        let seq = self.seq();
        let job = format!("{claim}-{stage}");
        self.conn
            .execute(
                "INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,created_seq)
                 VALUES(?1,?2,?3,?4,?5,'codex','m','bash','d','d','{}','d','r','launched',?6)",
                params![job, attempt, claim, stage, persona, seq],
            )
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,failure_class,acceptance,terminal_exit) VALUES(?1,?2,?3,'{}',?4,?5,'applied',0)",
                params![job, attempt, seq, outcome, (outcome == "failed").then_some("timeout")],
            )
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO job_result_clock VALUES(?1,?2,?3)",
                params![job, attempt, unix],
            )
            .unwrap();
    }

    fn usage(&self, claim: &str, stage: &str, attempt: u32, source: &str, each: u64) {
        self.conn
            .execute(
                "INSERT INTO job_usage(job_id,attempt,agent_harness,agent_model,source,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,settled_units,recorded_seq) VALUES(?1,?2,'codex','m',?3,?4,?4,?4,?4,1,1)",
                params![format!("{claim}-{stage}"), attempt, source, each],
            )
            .unwrap();
    }

    fn review(&mut self, claim: &str, stage: &str, attempt: u32, subject: &str, verdict: &str) {
        let seq = self.seq();
        self.conn
            .execute(
                "INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,review_round,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,accepted,created_seq,accepted_seq)
                 VALUES(?1,?2,?3,'x','reviewer',?4,?5,?4,'[]','{}',?6,'{}',1,?7,?7)",
                params![format!("ev-{seq}"), claim, subject, attempt, format!("{claim}-{stage}"), verdict, seq],
            )
            .unwrap();
    }

    fn decide(&mut self, claim: &str, kind: &str, origin: &str, unix: u64) {
        let seq = self.seq();
        let id = format!("d-{seq}");
        // 各種決定的欄位限制另有測試，這裡只看種類與來源。
        self.conn
            .pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO decisions(decision_id,claim_id,kind,content_json,created_seq,origin) VALUES(?1,?2,?3,'{}',?4,?5)",
                params![id, claim, kind, seq, origin],
            )
            .unwrap();
        self.conn
            .pragma_update(None, "ignore_check_constraints", false)
            .unwrap();
        self.conn
            .execute(
                "INSERT INTO decision_clock VALUES(?1,?2,NULL)",
                params![id, unix],
            )
            .unwrap();
    }

    fn stats(&self) -> WorkflowStatsView {
        load_workflow_stats(&self.conn, None, None, None).unwrap()
    }
}

fn of(stats: &WorkflowStatsView, kind: WorkflowKind) -> &WorkflowUsageView {
    stats
        .workflows
        .iter()
        .find(|usage| usage.workflow == kind)
        .unwrap()
}

#[test]
fn every_submitted_claim_counts_once() {
    let mut db = Fixture::new();
    db.submit(
        claim("normal", "satisfy_until_done", "normal_development"),
        100,
    );
    db.submit(
        claim("parent", "classify_children", "complex_issue_decomposition"),
        101,
    );
    for id in ["parent+a", "parent+b"] {
        db.submit(
            NewClaim {
                class: None,
                issue: Some("7"),
                parent: Some("parent"),
                ..claim(id, "satisfy_until_done", "")
            },
            102,
        );
    }
    db.submit(
        claim("withdrawn", "cross_validation", "normal_development"),
        103,
    );
    db.close("withdrawn", "reject");
    db.submit(
        claim("revised", "satisfy_until_done", "normal_development"),
        104,
    );
    db.spec("revised", 2, Some("research"));
    db.conn
        .execute(
            "UPDATE claims SET spec_version=2 WHERE claim_id='revised'",
            [],
        )
        .unwrap();

    let stats = db.stats();
    assert_eq!(stats.claims.len(), 6);
    let counted: u64 = stats.workflows.iter().map(|usage| usage.claims).sum();
    assert_eq!(counted, 6);
    let normal = of(&stats, WorkflowKind::SatisfyUntilDone);
    // 修訂後改為調查研究的那張，流程和任務類型不符，也沒有理由。
    assert_eq!(
        (
            normal.claims,
            normal.from_split,
            normal.by_task_class,
            normal.unrecorded
        ),
        (4, 2, 1, 1)
    );
    // 撤回的那張用了交叉驗證，任務類型卻是一般開發。
    assert_eq!(normal.missed, 1);
    let split = of(&stats, WorkflowKind::ClassifyChildren);
    assert_eq!((split.claims, split.missed), (1, 0));
    // 修訂後改為調查研究，仍是原本的一張 claim。
    let research = of(&stats, WorkflowKind::MultiProducerIntegrate);
    assert_eq!((research.claims, research.missed), (0, 1));
    assert_eq!(of(&stats, WorkflowKind::CrossValidation).claims, 1);
    assert_eq!(of(&stats, WorkflowKind::GenerateSelect).claims, 0);
    assert_eq!(of(&stats, WorkflowKind::CompareTournament).claims, 0);
    assert_eq!(stats.issues.len(), 1);
    assert_eq!((&*stats.issues[0].issue, stats.issues[0].claims), ("7", 2));
}

#[test]
fn period_and_repo_select_by_submission() {
    let mut db = Fixture::new();
    for (id, unix, repo) in [
        ("a", 99, "org/one"),
        ("b", 100, "org/one"),
        ("c", 199, "org/two"),
        ("d", 200, "org/one"),
    ] {
        db.submit(
            NewClaim {
                repo,
                ..claim(id, "satisfy_until_done", "normal_development")
            },
            unix,
        );
    }
    let ids = |repo, start, end| {
        load_workflow_stats(&db.conn, repo, start, end)
            .unwrap()
            .claims
            .iter()
            .map(|claim| claim.claim.as_ref().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(None, Some(100), Some(200)), ["b", "c"]);
    assert_eq!(ids(Some("org/one"), Some(100), None), ["b", "d"]);
    assert_eq!(ids(Some("org/none"), None, None), Vec::<String>::new());
}

#[test]
fn outcomes_use_closed_claims_only() {
    let mut db = Fixture::new();
    // 第一張：第一次審查未過，重做一次。另有一次逾時，不算重工。
    db.submit(
        claim("one", "satisfy_until_done", "normal_development"),
        1000,
    );
    db.job("one", "plan-review", 1, "reviewer", "completed", 1010);
    db.review("one", "plan-review", 1, "spec", "pass");
    db.job("one", "build", 1, "builder", "failed", 1020);
    db.job("one", "build", 2, "builder", "completed", 1030);
    db.job("one", "review", 1, "reviewer", "completed", 1040);
    db.review("one", "review", 1, "candidate", "fail");
    db.job("one", "build", 3, "builder", "completed", 1050);
    db.job("one", "review", 2, "reviewer", "completed", 1060);
    db.review("one", "review", 2, "candidate", "pass");
    db.usage("one", "build", 2, "harness_events", 10);
    db.usage("one", "build", 3, "unobservable", 0);
    db.usage("one", "review", 1, "harness_events", 5);
    db.decide("one", "plan_adopted", "core", 1015);
    db.decide("one", "blocked_resolved", "main_agent_cli", 1045);
    db.decide("one", "final_approval", "main_agent_cli", 1100);
    db.close("one", "done");
    // 第二張：兩個審查都一次通過。plan 審查未過，不算首次審查。
    db.submit(
        claim("two", "satisfy_until_done", "normal_development"),
        2000,
    );
    db.job("two", "build", 1, "builder", "completed", 2010);
    db.job("two", "plan-review", 1, "reviewer", "completed", 2005);
    db.review("two", "plan-review", 1, "spec", "fail");
    for stage in ["review-a", "review-b"] {
        db.job("two", stage, 1, "reviewer", "completed", 2300);
        db.review("two", stage, 1, "ship_candidate", "pass");
    }
    db.usage("two", "build", 1, "harness_events", 20);
    db.close("two", "done");
    // 第三張：兩個審查有一個未過。
    db.submit(
        claim("three", "satisfy_until_done", "normal_development"),
        3000,
    );
    db.job("three", "build", 1, "builder", "completed", 3010);
    for (stage, verdict) in [("review-a", "pass"), ("review-b", "fail")] {
        db.job("three", stage, 1, "reviewer", "completed", 3020);
        db.review("three", stage, 1, "candidate", verdict);
    }
    db.usage("three", "build", 1, "unobservable", 0);
    db.decide("three", "reject", "main_agent_cli", 3050);
    db.close("three", "reject");
    // 第四張還沒結案，第五張沒有審查就撤回。
    db.submit(
        claim("four", "satisfy_until_done", "normal_development"),
        4000,
    );
    db.job("four", "build", 1, "builder", "completed", 4010);
    db.job("four", "build", 2, "builder", "completed", 4020);
    db.decide("four", "blocked_resolved", "main_agent_cli", 4030);
    db.usage("four", "build", 1, "harness_events", 1_000);
    db.submit(
        claim("five", "satisfy_until_done", "normal_development"),
        5000,
    );
    db.close("five", "reject");

    let stats = db.stats();
    let usage = of(&stats, WorkflowKind::SatisfyUntilDone);
    assert_eq!((usage.claims, usage.closed), (5, 4));
    let first = &usage.first_review_pass;
    assert_eq!(
        (first.numerator, first.denominator, first.missing),
        (1, 3, 1)
    );
    assert_eq!((usage.rework, usage.interventions), (1, 1));
    // 60 與 80，讀不到用量的兩張不列入。
    assert_eq!(usage.median_tokens, Some(70));
    // 100、300、50，第五張沒有任何時間。
    assert_eq!(usage.median_elapsed_secs, Some(100));
}

#[test]
fn interventions_are_rulings_revisions_and_recorded_actions() {
    let mut db = Fixture::new();
    db.submit(
        claim("one", "satisfy_until_done", "normal_development"),
        1000,
    );
    db.decide(
        "one",
        "finding_disposition_override",
        "main_agent_cli",
        1001,
    );
    let decision: String = db
        .conn
        .query_row("SELECT decision_id FROM decisions", [], |row| row.get(0))
        .unwrap();
    db.decide("one", "finding_disposition_override", "core", 1002);
    db.decide("one", "final_approval", "main_agent_cli", 1005);
    let approval: String = db
        .conn
        .query_row(
            "SELECT decision_id FROM decisions WHERE kind='final_approval'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    db.decide("one", "spec_adopted", "core", 1003);
    // 核准子 claim 會連帶寫一筆授權變更，兩者都是流程的步驟。
    db.decide("one", "child_claim_authorized", "main_agent_cli", 1004);
    db.decide("one", "authorization_changed", "main_agent_cli", 1004);
    let insert = |id: &str,
                  claim: Option<&str>,
                  kind: &str,
                  decision: Option<&str>,
                  detected: bool| {
        db.conn
            .execute(
                "INSERT INTO interventions(intervention_id,claim_id,taxonomy_revision,kind,source,actions_json,detail,decision_id,detection_key,occurred_unix,recorded_unix,recorded_seq)
                 VALUES(?1,?2,'t',?3,?4,'[\"direct_db\"]','x',?5,?6,1,1,1)",
                params![id, claim, kind, if detected { "detected_by_witness" } else { "main_agent_declared" }, decision, detected.then_some(id)],
            )
            .unwrap();
    };
    insert("counted", Some("one"), "takeover", None, false);
    insert("not-counted", Some("one"), "submission", None, false);
    insert(
        "same-decision",
        Some("one"),
        "malfunction_decision",
        Some(&decision),
        false,
    );
    // 綁定的決定本身不計入時，介入仍要算。
    insert(
        "approval",
        Some("one"),
        "malfunction_decision",
        Some(&approval),
        false,
    );
    insert("unattributed", None, "break_glass", None, false);
    insert("retracted", Some("one"), "break_glass", None, true);
    db.conn
        .execute(
            "INSERT INTO intervention_retractions VALUES('retracted','s','誤報',2,2)",
            [],
        )
        .unwrap();
    db.close("one", "done");
    assert_eq!(
        of(&db.stats(), WorkflowKind::SatisfyUntilDone).interventions,
        4
    );
}

#[test]
fn issue_with_many_normal_claims_suggests_splitting() {
    let mut db = Fixture::new();
    let add = |db: &mut Fixture, id: &'static str, repo: &'static str, parent| {
        db.submit(
            NewClaim {
                issue: Some("29"),
                repo,
                parent,
                ..claim(id, "satisfy_until_done", "normal_development")
            },
            100,
        );
    };
    add(&mut db, "a", "org/one", None);
    add(&mut db, "b", "org/one", None);
    add(&mut db, "child", "org/one", Some("a"));
    add(&mut db, "gone", "org/one", None);
    db.close("gone", "reject");
    add(&mut db, "other-repo", "org/two", None);
    let stats = db.stats();
    assert_eq!(
        stats
            .issues
            .iter()
            .map(|issue| (issue.repo.as_ref(), issue.claims, issue.consider_split))
            .collect::<Vec<_>>(),
        [("org/one", 4, false), ("org/two", 1, false)]
    );
    add(&mut db, "c", "org/one", None);
    assert!(db.stats().issues[0].consider_split);
}

#[test]
fn reminder_needs_twenty_consecutive_claims() {
    let mut db = Fixture::new();
    db.submit(claim("first", "classify_children", "normal_development"), 1);
    assert_eq!(db.stats().same_workflow, None);
    for index in 0..19 {
        db.submit(
            claim(
                &format!("n{index}"),
                "satisfy_until_done",
                "normal_development",
            ),
            2,
        );
    }
    // 子 claim 的流程由父 claim 決定，不列入。
    db.submit(
        NewClaim {
            parent: Some("first"),
            ..claim("first+x", "cross_validation", "normal_development")
        },
        3,
    );
    assert_eq!(db.stats().same_workflow, None);
    db.submit(claim("last", "satisfy_until_done", "normal_development"), 4);
    assert_eq!(
        db.stats().same_workflow,
        Some(WorkflowKind::SatisfyUntilDone)
    );
}

#[test]
fn the_second_alternative_is_not_rework() {
    let mut db = Fixture::new();
    for (id, kind, builds) in [
        ("compared", "compare_tournament", 2),
        ("compared-repaired", "compare_tournament", 3),
        ("compared-stopped", "compare_tournament", 1),
        ("selected", "generate_select", 2),
    ] {
        db.submit(claim(id, kind, "normal_development"), 100);
        for attempt in 1..=builds {
            db.job(id, "gen", attempt, "builder", "completed", 110);
        }
        db.close(id, "done");
    }
    let stats = db.stats();
    assert_eq!(of(&stats, WorkflowKind::CompareTournament).rework, 1);
    // 多案擇優的每個方案有自己的 stage，同一個 stage 做兩次就是重工。
    assert_eq!(of(&stats, WorkflowKind::GenerateSelect).rework, 1);
}
