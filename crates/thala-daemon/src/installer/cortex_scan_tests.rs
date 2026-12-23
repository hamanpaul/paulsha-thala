//! cortex 掃描器測試：只用暫存目錄與合成資料（路徑前綴 /srv）。
use super::cortex_scan::*;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const REPO: &str = "example-org/demo-repo";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
/// 合成的 work_authority_digest（cortex 以它同時作為 run 的 source_revision）。
const S: &str = "5555555555555555555555555555555555555555555555555555555555555555";
const M: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

fn wf(run: &str, work: &str, status: Option<&str>) -> Value {
    let mut w = json!({
        "run_id": run, "work_id": work, "repo": REPO, "claim_key": "claim:v1:x",
        "source_revision": S, "workspace_root": "/srv/demo", "combo": "feature-oneshot",
        "current_phase": "build", "steps": [], "issue_refs": [], "openspec_refs": [],
        "pr_refs": [], "attempts": {}, "evidence_refs": [], "facets": [],
        "gate_status": "pending", "created_at": "t", "updated_at": "t"
    });
    if let Some(s) = status {
        w["status"] = json!(s);
    }
    w
}

fn doc(workflows: Vec<Value>, slices: Vec<Value>, jobs: Vec<Value>) -> Value {
    json!({"schema_version": 2, "seq": 0, "jobs": jobs, "slices": slices,
           "workflows": workflows, "legacy_records": {}})
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn write_doc(root: &Path, d: &Value) {
    put(root, "jobs.json", d.to_string().as_bytes());
}

/// 以 cortex 的寫法寫 abandon 證據（authority_digest＝source_revision、檔名為整份內容的 canonical 雜湊）。
fn abandon(root: &Path, run: &str, work: &str, tamper: bool) -> String {
    let digest = if tamper {
        "0".repeat(64)
    } else {
        S.to_string()
    };
    abandon_with(root, run, work, &digest, |_| {}, |h| h)
}

/// 可在寫檔前改內容（mutate）或改檔名雜湊（rename），用來造各種無效證據。
fn abandon_with(
    root: &Path,
    run: &str,
    work: &str,
    digest: &str,
    mutate: impl FnOnce(&mut Value),
    rename: impl FnOnce(String) -> String,
) -> String {
    let mut o = json!({"schema": "cortex-work-abandon/v1", "repo": REPO, "work_id": work,
        "run_id": run, "actor": "owner", "reason": "測試 é", "authority_digest": digest});
    let name = format!("{run}-{}.json", rename(canonical_json_hash(&o)));
    mutate(&mut o);
    put(
        root,
        &format!("evidence/work-abandon/{name}"),
        serde_json::to_string_pretty(&o).unwrap().as_bytes(),
    );
    format!("/srv/coord/evidence/work-abandon/{name}")
}

fn retire(root: &Path, run: &str, work: &str) -> String {
    let o = json!({"schema": "cortex-work-retire-delivered/v2", "repo": REPO, "work_id": work, "run_id": run});
    let name = format!("{run}-aa.json");
    put(
        root,
        &format!("evidence/work-retire-delivered/{name}"),
        o.to_string().as_bytes(),
    );
    format!("/srv/coord/evidence/work-retire-delivered/{name}")
}

/// 寫 completion 檔並回傳 (path, hash)。
fn completion(root: &Path, run: &str, bad_hash: bool) -> (String, String) {
    let o = json!({"schema_version": 1, "slice_id": "s", "candidate": C,
        "work_authority": {"run_id": run, "merge_commit": M}});
    let name = format!("{run}-review-{C}.json");
    put(
        root,
        &format!("evidence/completion/{name}"),
        o.to_string().as_bytes(),
    );
    let h = if bad_hash {
        "f".repeat(64)
    } else {
        canonical_json_hash(&o)
    };
    (format!("/srv/coord/evidence/completion/{name}"), h)
}

fn done_run(root: &Path, run: &str, work: &str, bad_hash: bool) -> Value {
    let (p, h) = completion(root, run, bad_hash);
    let mut w = wf(run, work, Some("done"));
    w["completion_record_path"] = json!(p);
    w["completion_record_hash"] = json!(h);
    w["completion_record_revision"] = json!(C);
    w["pr_candidate"] = json!(C);
    w["merge_revision"] = json!(M);
    w
}

fn with_ev(mut w: Value, refs: Vec<String>) -> Value {
    w["evidence_refs"] = json!(refs);
    w
}

fn scan(d: &Value) -> (tempfile::TempDir, CortexScanView) {
    let t = tempfile::tempdir().unwrap();
    write_doc(t.path(), d);
    let v = scan_cortex_root(t.path()).unwrap();
    (t, v)
}

fn setup(f: impl FnOnce(&Path) -> Value) -> CortexScanView {
    let t = tempfile::tempdir().unwrap();
    let d = f(t.path());
    write_doc(t.path(), &d);
    scan_cortex_root(t.path()).unwrap()
}

fn codes(v: &CortexScanView) -> Vec<String> {
    v.undecided.iter().map(|u| u.reason.code()).collect()
}

#[test]
fn example1_predecessor_abandon_successor_done() {
    let v = setup(|r| {
        let a = with_ev(
            wf("run-a", "alpha", Some("superseded")),
            vec![abandon(r, "run-a", "alpha", false)],
        );
        doc(
            vec![a, done_run(r, "run-b", "alpha", false)],
            vec![],
            vec![],
        )
    });
    assert_eq!(
        (v.done_works, v.reject_works, v.undecided_count()),
        (1, 0, 0)
    );
}

#[test]
fn example2_abandon_rejects() {
    let v = setup(|r| {
        let a = with_ev(
            wf("run-a", "beta", Some("superseded")),
            vec![abandon(r, "run-a", "beta", false)],
        );
        doc(vec![a], vec![], vec![])
    });
    assert_eq!(
        (v.done_works, v.reject_works, v.undecided_count()),
        (0, 1, 0)
    );
}

#[test]
fn example3_retire_only_is_undecided_and_flow_refs_counted() {
    let v = setup(|r| {
        let a = wf("run-a", "gamma", Some("superseded"));
        let mut b = with_ev(
            wf("run-b", "gamma", Some("superseded")),
            vec![retire(r, "run-b", "gamma")],
        );
        b["evidence_refs"]
            .as_array_mut()
            .unwrap()
            .push(json!("/srv/coord/evidence/planning-recovery/x.json"));
        doc(vec![a, b], vec![], vec![])
    });
    assert_eq!(codes(&v), ["retire_only"]);
    assert!(v.undecided[0].basis.contains("流程證據 1 筆"));
    assert_eq!(v.undecided[0].work_id.as_deref(), Some("gamma"));
}

#[test]
fn ongoing_is_undecided_even_with_default_status() {
    let (_t, v) = scan(&doc(vec![wf("r1", "w", None)], vec![], vec![]));
    assert_eq!(codes(&v), ["ongoing"]);
}

#[test]
fn missing_empty_and_digest_mismatch_evidence_invalid() {
    let v = setup(|_| {
        let missing = with_ev(
            wf("r1", "w1", Some("superseded")),
            vec!["/srv/c/evidence/work-abandon/none.json".into()],
        );
        let empty = with_ev(
            wf("r2", "w2", Some("superseded")),
            vec!["/srv/c/evidence/work-abandon/e.json".into()],
        );
        doc(vec![missing, empty], vec![], vec![])
    });
    assert_eq!(codes(&v), ["evidence_invalid", "evidence_invalid"]);
    assert!(v.undecided[0].basis.contains("不存在"));

    let t = tempfile::tempdir().unwrap();
    put(t.path(), "evidence/work-abandon/e.json", b"");
    let e = with_ev(
        wf("r2", "w2", Some("superseded")),
        vec!["/srv/c/evidence/work-abandon/e.json".into()],
    );
    let bad = with_ev(
        wf("r3", "w3", Some("superseded")),
        vec![abandon(t.path(), "r3", "w3", true)],
    );
    write_doc(t.path(), &doc(vec![e, bad], vec![], vec![]));
    let v = scan_cortex_root(t.path()).unwrap();
    assert_eq!(codes(&v), ["evidence_invalid", "evidence_invalid"]);
    assert!(v.undecided[0].basis.contains("0 byte"));
    assert!(v.undecided[1].basis.contains("authority_digest"));
}

#[test]
fn no_evidence_and_pr_refs() {
    let v = setup(|r| {
        let a = wf("r1", "w1", Some("superseded"));
        let mut b = with_ev(
            wf("r2", "w2", Some("superseded")),
            vec![abandon(r, "r2", "w2", false)],
        );
        b["pr_refs"] = json!(["example-org/demo-repo#1"]);
        doc(vec![a, b], vec![], vec![])
    });
    assert_eq!(codes(&v), ["no_evidence", "abandoned_with_pr_refs"]);
    assert_eq!(v.reject_works, 0);
}

#[test]
fn completion_hash_mismatch_and_missing() {
    let v = setup(|r| {
        let a = done_run(r, "r1", "w1", true);
        let mut b = done_run(r, "r2", "w2", false);
        b["completion_record_path"] = json!("/srv/c/evidence/completion/absent.json");
        let mut c = done_run(r, "r3", "w3", false);
        c["merge_revision"] = json!("0".repeat(40));
        doc(vec![a, b, c], vec![], vec![])
    });
    assert_eq!(codes(&v), ["completion_invalid"; 3]);
    assert!(v.undecided[0].basis.contains("雜湊"));
    assert!(v.undecided[1].basis.contains("不存在"));
    assert!(v.undecided[2].basis.contains("merge_revision"));
}

#[test]
fn predecessor_without_evidence_with_done_successor() {
    let v = setup(|r| {
        doc(
            vec![
                wf("r1", "w", Some("superseded")),
                done_run(r, "r2", "w", false),
            ],
            vec![],
            vec![],
        )
    });
    assert_eq!(codes(&v), ["predecessor_source_changed"]);
    assert_eq!(v.undecided[0].run_ids, ["r1", "r2"]);
}

#[test]
fn predecessor_retire_only_and_invalid() {
    let v = setup(|r| {
        let a = with_ev(
            wf("r1", "w1", Some("superseded")),
            vec![retire(r, "r1", "w1")],
        );
        let b = with_ev(
            wf("r3", "w2", Some("superseded")),
            vec!["/srv/c/evidence/work-abandon/no.json".into()],
        );
        doc(
            vec![
                a,
                done_run(r, "r2", "w1", false),
                b,
                done_run(r, "r4", "w2", false),
            ],
            vec![],
            vec![],
        )
    });
    assert_eq!(
        codes(&v),
        ["predecessor_retire_only", "predecessor_evidence_invalid"]
    );
}

#[test]
fn rejects_bad_registry() {
    let t = tempfile::tempdir().unwrap();
    assert!(scan_cortex_root(t.path()).is_err());
    put(t.path(), "jobs.json", b"{not json");
    let e = scan_cortex_root(t.path()).unwrap_err();
    assert!(e.path.ends_with("jobs.json"));
    let mut d = doc(vec![], vec![], vec![]);
    d["schema_version"] = json!(1);
    write_doc(t.path(), &d);
    assert!(scan_cortex_root(t.path())
        .unwrap_err()
        .reason
        .contains("schema_version"));
    let mut d = doc(vec![], vec![], vec![]);
    d.as_object_mut().unwrap().remove("slices");
    write_doc(t.path(), &d);
    assert!(scan_cortex_root(t.path()).is_err());
    let mut w = wf("r", "w", None);
    w.as_object_mut().unwrap().remove("claim_key");
    write_doc(t.path(), &doc(vec![w], vec![], vec![]));
    assert!(scan_cortex_root(t.path())
        .unwrap_err()
        .reason
        .contains("claim_key"));
}

#[test]
fn same_work_in_two_roots_not_merged() {
    let a = setup(|r| {
        doc(
            vec![with_ev(
                wf("r1", "w", Some("superseded")),
                vec![abandon(r, "r1", "w", false)],
            )],
            vec![],
            vec![],
        )
    });
    let b = setup(|_| doc(vec![wf("r1", "w", None)], vec![], vec![]));
    assert_eq!((a.reject_works, a.undecided_count()), (1, 0));
    assert_eq!((b.reject_works, b.undecided_count()), (0, 1));
}

#[test]
fn slices_each_state_and_active_jobs() {
    let v = setup(|r| {
        put(
            r,
            &format!("evidence/completion/sl1-review-{C}.json"),
            b"{}",
        );
        let mut slices = Vec::new();
        for (id, st, c) in [
            ("sl1", "completed", Some(C)),
            ("sl2", "completed", Some("zz")),
            ("sl3", "completed", None),
        ] {
            slices.push(json!({"slice_id": id, "state": st, "candidate": c}));
        }
        for st in [
            "pending",
            "building",
            "dispatched",
            "running",
            "exited",
            "reviewing",
            "verified",
            "needs_human",
            "failed",
            "superseded",
        ] {
            slices.push(json!({"slice_id": format!("x-{st}"), "state": st, "candidate": null, "owner_identity": "o1"}));
        }
        let jobs = vec![
            json!({"job_id": "j1", "status": "dispatched"}),
            json!({"job_id": "j2", "status": "running"}),
            json!({"job_id": "j3", "status": "exited"}),
            json!({"job_id": "j4", "status": "failed"}),
        ];
        doc(vec![], slices, jobs)
    });
    assert_eq!(v.done_slices, 1);
    assert_eq!(v.undecided_count(), 12);
    assert_eq!(codes(&v)[..2], ["completion_missing", "completion_missing"]);
    assert_eq!(v.undecided[2].reason.code(), "pending");
    assert_eq!(v.undecided[2].owner_identity.as_deref(), Some("o1"));
    assert_eq!(v.active_attempt_job_ids, ["j1", "j2"]);
    assert_eq!(v.active_attempt_count(), 2);
}

#[test]
fn owner_ruling_binds_valid_retire_evidence() {
    let t = tempfile::tempdir().unwrap();
    let reference = retire(t.path(), "r1", "w");
    let evidence = json!({"schema": "cortex-work-retire-delivered/v2", "repo": REPO, "work_id": "w", "run_id": "r1"});
    let ruling = CortexOwnerRulingRecord {
        ruling: "Q27".into(),
        run_id: "r1".into(),
        retire_evidence_sha256: canonical_json_hash(&evidence),
    };
    let run = with_ev(wf("r1", "w", Some("superseded")), vec![reference]);
    write_doc(t.path(), &doc(vec![run.clone()], vec![], vec![]));
    let baseline = scan_cortex_root(t.path()).unwrap();
    assert_eq!(codes(&baseline), ["retire_only"]);
    let view = scan_cortex_root_with_rulings(t.path(), std::slice::from_ref(&ruling)).unwrap();
    assert_eq!(view.reject_works, 1);
    assert!(view.undecided.is_empty());
    assert_eq!(
        view.owner_rulings_applied.as_slice(),
        std::slice::from_ref(&ruling)
    );
    for changed in [
        CortexOwnerRulingRecord {
            run_id: "other".into(),
            ..ruling.clone()
        },
        CortexOwnerRulingRecord {
            retire_evidence_sha256: "0".repeat(64),
            ..ruling.clone()
        },
    ] {
        let view = scan_cortex_root_with_rulings(t.path(), std::slice::from_ref(&changed)).unwrap();
        assert_eq!(codes(&view), ["retire_only"]);
        assert_eq!(view.owner_rulings_unused, [changed]);
    }
    for invalid in [
        CortexOwnerRulingRecord {
            run_id: String::new(),
            ..ruling.clone()
        },
        CortexOwnerRulingRecord {
            retire_evidence_sha256: "A".repeat(64),
            ..ruling.clone()
        },
    ] {
        assert!(scan_cortex_root_with_rulings(t.path(), &[invalid]).is_err());
    }
    assert!(scan_cortex_root_with_rulings(t.path(), &[ruling.clone(), ruling.clone()]).is_err());
    for runs in [
        vec![run.clone(), wf("r2", "w", Some("ongoing"))],
        vec![run.clone(), done_run(t.path(), "r2", "w", false)],
        vec![with_ev(
            run.clone(),
            vec![
                retire(t.path(), "r1", "w"),
                abandon(t.path(), "r1", "w", false),
            ],
        )],
    ] {
        write_doc(t.path(), &doc(runs, vec![], vec![]));
        let plain = scan_cortex_root(t.path()).unwrap();
        let mut bound =
            scan_cortex_root_with_rulings(t.path(), std::slice::from_ref(&ruling)).unwrap();
        assert_eq!(
            bound.owner_rulings_unused.as_slice(),
            std::slice::from_ref(&ruling)
        );
        bound.owner_rulings_unused.clear();
        assert_eq!(plain, bound);
    }
    put(
        t.path(),
        "evidence/work-retire-delivered/r1-aa.json",
        b"{\"schema\":\"bad\"}",
    );
    write_doc(t.path(), &doc(vec![run], vec![], vec![]));
    let plain = scan_cortex_root(t.path()).unwrap();
    let mut bound = scan_cortex_root_with_rulings(t.path(), &[ruling]).unwrap();
    bound.owner_rulings_unused.clear();
    assert_eq!(plain, bound);
}

fn abandon_verdict(
    digest: &str,
    mutate: impl FnOnce(&mut Value),
    rename: impl FnOnce(String) -> String,
    mutate_run: impl FnOnce(&mut Value),
) -> Vec<String> {
    let t = tempfile::tempdir().unwrap();
    let ev = abandon_with(t.path(), "r1", "w1", digest, mutate, rename);
    let mut run = with_ev(wf("r1", "w1", Some("superseded")), vec![ev]);
    mutate_run(&mut run);
    write_doc(t.path(), &doc(vec![run], vec![], vec![]));
    codes(&scan_cortex_root(t.path()).unwrap())
}

#[test]
fn abandon_cortex_format_accepted_and_invalid_variants_rejected() {
    let ok = |_: &mut Value| {};
    assert!(abandon_verdict(S, ok, |h| h, ok).is_empty());
    // 內容被改但檔名不變：檔名雜湊不符。
    let bad = abandon_verdict(S, |o| o["reason"] = json!("改過"), |h| h, ok);
    assert_eq!(bad, ["evidence_invalid"]);
    // 檔名雜湊錯誤。
    assert_eq!(
        abandon_verdict(S, ok, |_| "1".repeat(64), ok),
        ["evidence_invalid"]
    );
    // authority_digest 不是十六進位 / 與 source_revision 不同。
    assert_eq!(
        abandon_verdict(
            &"g".repeat(64),
            ok,
            |h| h,
            |r| r["source_revision"] = json!("g".repeat(64))
        ),
        ["evidence_invalid"]
    );
    assert_eq!(
        abandon_verdict(&"a".repeat(64), ok, |h| h, ok),
        ["evidence_invalid"]
    );
    // 大寫十六進位即使與 source_revision 相同、檔名雜湊正確也無效。
    assert_eq!(
        abandon_verdict(
            &"A".repeat(64),
            ok,
            |h| h,
            |r| r["source_revision"] = json!("A".repeat(64))
        ),
        ["evidence_invalid"]
    );
    // 缺少或非字串的 source_revision。
    let no_rev = |r: &mut Value| {
        r.as_object_mut().unwrap().remove("source_revision");
    };
    assert_eq!(abandon_verdict(S, ok, |h| h, no_rev), ["evidence_invalid"]);
    assert_eq!(
        abandon_verdict(S, ok, |h| h, |r| r["source_revision"] = json!(7)),
        ["evidence_invalid"]
    );
    // run_id 綁定不符。
    assert_eq!(
        abandon_verdict(S, |o| o["run_id"] = json!("other"), |h| h, ok),
        ["evidence_invalid"]
    );
}

#[test]
fn done_run_with_two_cortex_abandon_predecessors_is_done() {
    let v = setup(|r| {
        let a = with_ev(
            wf("run-a", "alpha", Some("superseded")),
            vec![abandon(r, "run-a", "alpha", false)],
        );
        let b = with_ev(
            wf("run-b", "alpha", Some("superseded")),
            vec![abandon(r, "run-b", "alpha", false)],
        );
        doc(
            vec![a, b, done_run(r, "run-c", "alpha", false)],
            vec![],
            vec![],
        )
    });
    assert_eq!(
        (v.done_works, v.reject_works, v.undecided_count()),
        (1, 0, 0)
    );
}

#[test]
fn invalid_source_revision_does_not_affect_other_runs() {
    for bad in [None, Some(json!(7))] {
        let v = setup(|r| {
            let mut a = with_ev(
                wf("run-a", "alpha", Some("superseded")),
                vec![abandon(r, "run-a", "alpha", false)],
            );
            match bad.clone() {
                None => {
                    a.as_object_mut().unwrap().remove("source_revision");
                }
                Some(x) => a["source_revision"] = x,
            }
            let b = with_ev(
                wf("run-b", "beta", Some("superseded")),
                vec![abandon(r, "run-b", "beta", false)],
            );
            doc(vec![a, b], vec![], vec![])
        });
        assert_eq!(codes(&v), ["evidence_invalid"]);
        assert_eq!(v.reject_works, 1);
    }
}
