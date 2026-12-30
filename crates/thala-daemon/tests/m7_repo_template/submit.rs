//! 驗證正式送件後的資料庫內容、重送拒絕和設定目錄鎖。
use super::{common, request, template, Site};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use thala_domain::closure::{Closure, DoneRecord};
use thala_domain::projection::SubmitRecord;
use thala_domain::ship_candidate::TargetTip;
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
use thala_store::connection::{open_path, Connection, StoreConnectionReceipt};
use thala_store::{facts, write};

impl Site {
    fn store(&self) -> StoreConnectionReceipt {
        let db = open_path(Path::new(&self.config.paths.state_db)).unwrap();
        for (repo, branch) in [("alpha", "main"), ("team/beta", "stable")] {
            let tip = TargetTip {
                repo: repo.into(),
                branch: branch.into(),
                commit: "base".into(),
            };
            write::insert_snapshot_if_changed(
                &db,
                SnapshotKind::GitTargetTip,
                SnapshotBody::GitTargetTip(tip),
                100,
            )
            .unwrap();
        }
        db
    }

    fn duplicate(&self, input: &Value) {
        let result = self.invoke(input, &["--from-template"]);
        let message = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(3), "{result:?}");
        assert!(
            message.contains("內容相同，若要重做請在送件檔寫明 `claim`"),
            "{message}"
        );
        assert!(result.stdout.is_empty());
    }
}

fn stored(db: &Connection, expected: &SubmitRecord) {
    let data = facts::load_claim_facts(db, &expected.claim).unwrap();
    assert_eq!(data.claim.repo.as_ref(), expected.repo);
    assert_eq!(data.claim.target_branch.as_ref(), expected.target_branch);
    assert_eq!(data.spec, expected.spec);
    assert_eq!(data.authorization, expected.authorization);
    assert_eq!(data.workflow.kind, expected.workflow);
    assert_eq!(
        facts::load_budgets(db, &expected.claim).unwrap(),
        [expected.budget.clone()]
    );
}

#[test]
fn saved_preview_never_rereads_template_and_cancelled_work_needs_a_new_claim() {
    let site = Site::new();
    let mut input = request("alpha");
    let mut defaults = template("alpha");
    site.put("alpha", &defaults);
    let reviewed = site.preview(&input);
    let original: SubmitRecord = serde_json::from_value(reviewed.clone()).unwrap();
    defaults["budget_limit"] = json!(3);
    defaults["authorization"]["same_uid_opt_in"] = json!(false);
    defaults["authorization"]["allowed_git_operations"] = json!([]);
    site.put("alpha", &defaults);
    let db = site.store();
    let output = site.invoke(&reviewed, &[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"claim":original.claim,"訊息":"已提交"})
    );
    stored(&db, &original);
    site.duplicate(&input);
    let cancel = common::cli::run(
        &site.runtime,
        &site.config,
        &[
            "cancel",
            original.claim.as_ref(),
            "--reason",
            "測試取消後再送件",
        ],
    )
    .unwrap();
    assert!(cancel.status.success(), "{cancel:?}");
    site.duplicate(&input);
    input["claim"] = json!("manual-rerun");
    let output = site.invoke(&input, &["--from-template", "--text"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 6, "{text}");
    for expected in [
        "manual-rerun",
        "alpha.json",
        "目標分支：main",
        "允許的模型：",
        "same_uid_opt_in：false",
        "budget：3",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let updated = facts::load_claim_facts(&db, &"manual-rerun".into()).unwrap();
    assert!(!updated.authorization.same_uid_opt_in);
    assert!(updated.authorization.allowed_git_operations.is_empty());
    assert_eq!(
        facts::load_budgets(&db, &updated.claim.id).unwrap()[0]
            .limit
            .0,
        3
    );
    stored(&db, &original);
}

#[test]
fn direct_template_reports_the_actual_authorization_and_rejects_even_a_done_duplicate() {
    let site = Site::new();
    let id = "team/beta";
    let path = site.put(id, &template(id));
    let mut input = request(id);
    input["authorization"] = template("alpha")["authorization"].take();
    input["authorization"]["same_uid_opt_in"] = json!(false);
    input["authorization"]["allowed_agent_models"] = json!([
        {"harness":"codex","model":"gpt-6-luna"}, {"harness":"claude","model":"claude-sonnet-5-5"}
    ]);
    let record: SubmitRecord = serde_json::from_value(site.preview(&input)).unwrap();
    let db = site.store();
    let output = site.invoke(&input, &["--from-template"]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let summary: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["claim"], json!(record.claim));
    assert_eq!(summary["template_file"], json!(path));
    assert_eq!(summary["target_branch"], "stable");
    assert_eq!(summary["same_uid_opt_in"], false);
    assert_eq!(summary["budget"], 8);
    assert!(
        text.lines()
            .any(|line| line.contains("codex/gpt-6-luna")
                && line.contains("claude/claude-sonnet-5-5")),
        "{text}"
    );
    fs::remove_file(path).unwrap();
    stored(&db, &record);
    let closure = Closure::Done(DoneRecord {
        ship_candidate: "ship".into(),
        merge_operation: "merge".into(),
        merge_commit: "commit".into(),
        closing_operations: vec![],
    });
    write::close_claim(&db, &record.claim, &closure, 1_000, 60).unwrap();
    site.put(id, &template(id));
    site.duplicate(&input);
    assert_eq!(
        facts::load_claim_facts(&db, &record.claim)
            .unwrap()
            .claim
            .closure,
        Some(closure)
    );
}
