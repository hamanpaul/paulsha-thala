#![cfg(feature = "test-support")]
//! 裁定說明與修訂 spec 的指令回應（#189）。
mod common;

use std::fs;
use thala_domain::next_step::Question;

struct Site {
    fixture: common::monitor::Fixture,
    config: thala_daemon::config::DaemonConfig,
}

impl Site {
    fn new() -> Self {
        let fixture = common::monitor::Fixture::new();
        let config = common::cli::config(&fixture.runtime).unwrap();
        Self { fixture, config }
    }

    /// 寫入 JSON 檔後執行指令，回傳退出碼、stdout 與 stderr。
    fn run(&self, args: &[&str], body: &serde_json::Value) -> (Option<i32>, String, String) {
        let path = self.fixture.runtime.root.path().join("input.json");
        fs::write(&path, serde_json::to_vec(body).unwrap()).unwrap();
        let mut args = args.to_vec();
        args.push(path.to_str().unwrap());
        let output = common::cli::run(&self.fixture.runtime, &self.config, &args).unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }
}

#[test]
fn decide_names_the_field_it_cannot_keep_and_stores_the_ruling() {
    let site = Site::new();
    let claim = &site.fixture.claim;
    let connection = site.fixture.open_database();
    let mut view = site.fixture.view.clone();
    view.questions = vec![Question::FindingDisposition {
        evidence: site.fixture.evidence.clone(),
        finding: "與 spec 衝突的意見".into(),
    }];
    thala_store::write::persist_derived_view(&connection, &view).unwrap();
    let requests = || -> Vec<String> {
        connection
            .prepare("SELECT answer_json FROM answer_requests WHERE claim_id = ?1")
            .unwrap()
            .query_map([claim.as_ref()], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let decide = [
        "decide",
        "--claim",
        claim.as_ref(),
        "--question",
        "0",
        "--answer",
    ];

    let dropped =
        serde_json::json!({"disposition": {"disposition": "repair", "reason": "照 spec"}});
    let (code, _, stderr) = site.run(&decide, &dropped);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("AnswerRecord 格式錯誤") && stderr.contains("reason"));
    assert!(requests().is_empty());

    let ruling = serde_json::json!({"ruling": {"disposition": "repair", "note": "照 spec 原文"}});
    let (code, _, stderr) = site.run(&decide, &ruling);
    assert_eq!(code, Some(0), "{stderr}");
    let stored = requests();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].contains("照 spec 原文"), "{stored:?}");
}

#[test]
fn revise_spec_explains_the_effect_and_refuses_a_version_that_would_be_ignored() {
    let site = Site::new();
    let claim = &site.fixture.claim;
    let connection = site.fixture.open_database();
    let mut spec = thala_store::facts::load_claim_facts(&connection, claim)
        .unwrap()
        .spec;
    let revise = ["submit", "--revise-spec", claim.as_ref(), "--file"];
    spec.version += 2;
    let (code, stdout, stderr) = site.run(&revise, &serde_json::to_value(&spec).unwrap());
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.contains("重新規劃") && stdout.contains("不沿用"),
        "{stdout}"
    );

    // 比已提交的最新版舊，寫入後也不會生效。
    spec.version -= 1;
    let (code, _, stderr) = site.run(&revise, &serde_json::to_value(&spec).unwrap());
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("提高版本"), "{stderr}");
}
