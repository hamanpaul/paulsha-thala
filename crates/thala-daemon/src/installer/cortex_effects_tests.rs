//! cortex 外部效果掃描測試：只用暫存目錄與合成資料。
use super::cortex_effects::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

struct Roots {
    _t: tempfile::TempDir,
    coord: std::path::PathBuf,
    ctl: std::path::PathBuf,
}

fn roots() -> Roots {
    let t = tempfile::tempdir().unwrap();
    let coord = t.path().join("coordinator");
    let ctl = t.path().join("control");
    fs::create_dir_all(&coord).unwrap();
    fs::create_dir_all(&ctl).unwrap();
    Roots { _t: t, coord, ctl }
}

fn put(root: &Path, rel: &str, bytes: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn scan(r: &Roots) -> Result<CortexEffectsView, super::cortex_scan::CortexScanError> {
    scan_cortex_effects(&r.coord, &ControlRef::Dir(r.ctl.clone()))
}

fn kinds(v: &CortexEffectsView) -> Vec<&'static str> {
    v.pending.iter().map(|e| e.kind.as_str()).collect()
}

fn request(id: &str) -> String {
    json!({"schema_version": 1, "req_id": id, "type": "t", "args": {},
           "requested_by": "u", "created_at": "t"})
    .to_string()
}

fn row(run: &str, ship: Option<&str>) -> Value {
    let mut r = json!({"run_id": run, "claim_key": "k", "snapshot_hash": "h",
        "source_revisions": {}, "provider_revision": "p", "authority_digest": "d",
        "workflow_step_ids": []});
    if let Some(p) = ship {
        r["ship"] = json!({"phase": p});
    }
    r
}

fn journal(rows: Vec<Value>) -> String {
    let runs: serde_json::Map<String, Value> = rows
        .into_iter()
        .map(|r| (r["run_id"].as_str().unwrap().to_string(), r))
        .collect();
    json!({"schema": "cortex-delivery-journal/v1", "runs": runs}).to_string()
}

fn ev(kind: &str, id: &str, seq: u64, extra: Value) -> String {
    let mut v = json!({"schema_version": 1, "kind": kind, "reservation_id": id, "sequence": seq});
    if let Some(o) = extra.as_object() {
        for (k, x) in o {
            v[k] = x.clone();
        }
    }
    v.to_string()
}

fn quota(r: &Roots, lines: &[String]) {
    put(
        &r.coord,
        "quota-reservations/reservations.jsonl",
        &(lines.join("\n") + "\n"),
    );
}

fn spec(job: &str) -> String {
    json!({"spec_version": 1, "instance": "i", "job_id": job, "unit": "u", "command": [],
           "working_directory": "/srv/w", "log_path": "/srv/l", "env": {}})
    .to_string()
}

fn snapshot(root: &Path) -> BTreeMap<String, (Vec<u8>, String)> {
    fn walk(d: &Path, base: &Path, out: &mut BTreeMap<String, (Vec<u8>, String)>) {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            let md = fs::metadata(&p).unwrap();
            let perm = format!("{:?}", md.permissions());
            if md.is_dir() {
                out.insert(rel, (Vec::new(), perm));
                walk(&p, base, out);
            } else {
                out.insert(rel, (fs::read(&p).unwrap(), perm));
            }
        }
    }
    let mut m = BTreeMap::new();
    walk(root, root, &mut m);
    m
}

#[test]
fn clean_roots_total_zero() {
    let r = roots();
    put(&r.coord, "jobs.json", "{}");
    put(&r.ctl, "requests/a.json", &request("a"));
    put(&r.ctl, "done/a.json", "{}");
    put(
        &r.coord,
        "delivery-journal.json",
        &journal(vec![row("r1", Some("done"))]),
    );
    quota(
        &r,
        &[
            ev("reserve", "q", 0, json!({})),
            ev("release", "q", 1, json!({})),
        ],
    );
    put(&r.coord, "commit-spool/commits.bundle", "x");
    let v = scan(&r).unwrap();
    assert_eq!(v.total(), 0);
    assert_eq!(v.residual.len(), 1);
    assert_eq!(v.residual[0].path, "requests/a.json");
}

#[test]
fn no_control_declared_is_recorded() {
    let r = roots();
    let v = scan_cortex_effects(&r.coord, &ControlRef::None).unwrap();
    assert_eq!(v.total(), 0);
    assert_eq!(v.control, ControlRef::None);
    let v = scan(&r).unwrap();
    assert_eq!(v.control, ControlRef::Dir(r.ctl.clone()));
}

#[test]
fn control_request_pending_and_residual() {
    let r = roots();
    put(&r.ctl, "requests/p.json", &request("p"));
    put(&r.ctl, "requests/d.json", &request("d"));
    put(&r.ctl, "done/d.json", "{}");
    let v = scan(&r).unwrap();
    assert_eq!(kinds(&v), ["control_request_pending"]);
    let e = &v.pending[0];
    assert_eq!(
        (e.root, e.path.as_str(), e.id.as_deref()),
        (EffectRootKind::Control, "requests/p.json", Some("p"))
    );
    assert_eq!(v.total(), 1);
    assert_eq!(v.residual.len(), 1);
}

#[test]
fn delivery_phases() {
    let r = roots();
    put(
        &r.coord,
        "delivery-journal.json",
        &journal(vec![
            row("a", Some("merged")),
            row("b", None),
            row("c", Some("weird-phase")),
            row("d", Some("done")),
        ]),
    );
    let v = scan(&r).unwrap();
    let got: Vec<_> = v
        .pending
        .iter()
        .map(|e| (e.id.clone().unwrap(), e.detail.clone().unwrap()))
        .collect();
    assert_eq!(
        got,
        [("a", "merged"), ("b", "no_ship"), ("c", "weird-phase")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
    );
    assert!(v
        .pending
        .iter()
        .all(|e| e.kind == EffectKind::DeliveryNotDone));
}

#[test]
fn transactions_unconverged() {
    let r = roots();
    put(&r.coord, "planning-transactions/t1.json", "{}");
    put(&r.coord, "workflow-report-transactions/t2.json", "{}");
    let v = scan(&r).unwrap();
    assert_eq!(kinds(&v), ["transaction_unconverged"; 2]);
    assert_eq!(v.pending[0].path, "planning-transactions/t1.json");
}

#[test]
fn temp_residue_both_roots() {
    let r = roots();
    for n in [
        ".jobs.json.1.tmp",
        ".jobs.json.1.backup.tmp",
        ".jobs.json.1.rollback.bak",
        ".delivery-journal.json.1.tmp",
    ] {
        put(&r.coord, n, "");
    }
    put(&r.coord, "jobs.json", "{}");
    put(&r.ctl, "requests/.x.tmp", "");
    put(&r.ctl, "done/.y.tmp", "");
    let v = scan(&r).unwrap();
    assert_eq!(kinds(&v), ["temp_residue"; 6]);
    assert_eq!(
        v.pending
            .iter()
            .filter(|e| e.root == EffectRootKind::Control)
            .count(),
        2
    );
}

#[test]
fn quota_open_states() {
    let r = roots();
    quota(
        &r,
        &[
            ev("reserve", "a", 0, json!({})),
            ev("renew", "a", 1, json!({})),
            ev("bind", "a", 2, json!({})),
            ev(
                "reconcile",
                "a",
                3,
                json!({"resolution": "confirmed-alive"}),
            ),
            ev("reserve", "b", 0, json!({})),
            ev("reserve", "c", 0, json!({})),
            ev("bind", "c", 1, json!({})),
            ev(
                "reconcile",
                "c",
                2,
                json!({"resolution": "confirmed-terminated"}),
            ),
            ev("reserve", "d", 0, json!({})),
            ev("bind", "d", 1, json!({})),
            ev("settle", "d", 2, json!({})),
        ],
    );
    let v = scan(&r).unwrap();
    let got: Vec<_> = v
        .pending
        .iter()
        .map(|e| (e.id.clone().unwrap(), e.detail.clone().unwrap()))
        .collect();
    assert_eq!(
        got,
        [("a", "bound"), ("b", "reserved")].map(|(a, b)| (a.to_string(), b.to_string()))
    );
}

#[test]
fn job_spec_unmatched() {
    let r = roots();
    put(
        &r.coord,
        "jobs.json",
        &json!({"schema_version": 2, "jobs": [{"job_id": "j1"}]}).to_string(),
    );
    put(&r.coord, "job-specs/p/a.json", &spec("j1"));
    put(&r.coord, "job-specs/p/b.json", &spec("j2"));
    let v = scan(&r).unwrap();
    assert_eq!(kinds(&v), ["job_spec_unmatched"]);
    assert_eq!(v.pending[0].path, "job-specs/p/b.json");
    assert_eq!(v.pending[0].id.as_deref(), Some("j2"));
}

#[test]
fn commit_part_files() {
    let r = roots();
    put(&r.coord, "commit-spool/a/commits.bundle.part", "x");
    put(&r.coord, "commit-spool/a/commits.bundle", "x");
    put(&r.coord, "commit-spool/build-logs/l.log", "x");
    let v = scan(&r).unwrap();
    assert_eq!(kinds(&v), ["commit_bundle_partial"]);
    assert_eq!(v.pending[0].path, "commit-spool/a/commits.bundle.part");
}

fn assert_err(r: &Roots, needle: &str) {
    let e = scan(r).expect_err("應回傳錯誤");
    assert!(e.to_string().contains(needle), "錯誤 {e} 應含 {needle}");
}

#[test]
fn errors_control_request() {
    let r = roots();
    put(&r.ctl, "requests/a.json", "{not json");
    assert_err(&r, "a.json");
    put(
        &r.ctl,
        "requests/a.json",
        r#"{"schema_version":1,"req_id":"a"}"#,
    );
    assert_err(&r, "缺少必要欄位");
    put(
        &r.ctl,
        "requests/a.json",
        &request("a").replace("\"schema_version\":1", "\"schema_version\":2"),
    );
    assert_err(&r, "schema_version");
}

#[test]
fn errors_unreadable_dirs() {
    let r = roots();
    let missing = r.ctl.join("nope");
    let e = scan_cortex_effects(&r.coord, &ControlRef::Dir(missing)).unwrap_err();
    assert!(e.to_string().contains("nope"));
    let e = scan_cortex_effects(&r.coord.join("gone"), &ControlRef::None).unwrap_err();
    assert!(e.to_string().contains("gone"));
    // requests 是檔案而不是目錄：無法讀取
    let r = roots();
    put(&r.ctl, "requests", "x");
    assert_err(&r, "requests");
}

#[test]
fn errors_journal() {
    let r = roots();
    put(&r.coord, "delivery-journal.json", "[]");
    assert_err(&r, "delivery-journal.json");
    put(
        &r.coord,
        "delivery-journal.json",
        r#"{"schema":"x","runs":{}}"#,
    );
    assert_err(&r, "schema");
    put(
        &r.coord,
        "delivery-journal.json",
        r#"{"schema":"cortex-delivery-journal/v1","runs":{"a":{"run_id":"a"}}}"#,
    );
    assert_err(&r, "缺少必要欄位");
    put(&r.coord, "delivery-journal.json", "{bad");
    assert_err(&r, "不是合法 JSON");
}

#[test]
fn errors_quota() {
    let r = roots();
    let cases: Vec<(Vec<String>, &str)> = vec![
        (vec!["{bad".into()], "第 1 行"),
        (
            vec![ev("reserve", "a", 0, json!({}))
                .replace("\"schema_version\":1", "\"schema_version\":2")],
            "schema_version",
        ),
        (vec![ev("nope", "a", 0, json!({}))], "未知 kind"),
        (
            vec![
                ev("reserve", "a", 0, json!({})),
                ev("reconcile", "a", 1, json!({"resolution": "maybe"})),
            ],
            "resolution",
        ),
        (
            vec![
                ev("reserve", "a", 0, json!({})),
                ev("settle", "a", 1, json!({})),
            ],
            "不得從",
        ),
        (
            vec![
                ev("reserve", "a", 0, json!({})),
                ev("release", "a", 1, json!({})),
                ev("renew", "a", 2, json!({})),
            ],
            "之後不得再有事件",
        ),
        (
            vec![
                ev("reserve", "a", 0, json!({})),
                ev("renew", "a", 2, json!({})),
            ],
            "連號",
        ),
        (vec![ev("reserve", "a", 1, json!({}))], "連號"),
    ];
    for (lines, needle) in cases {
        quota(&r, &lines);
        assert_err(&r, needle);
    }
}

#[test]
fn errors_job_spec() {
    let r = roots();
    put(&r.coord, "job-specs/p/a.json", &spec("j1"));
    assert_err(&r, "jobs.json");
    put(&r.coord, "jobs.json", r#"{"jobs":[]}"#);
    assert_err(&r, "schema_version");
    put(&r.coord, "jobs.json", r#"{"schema_version":1,"jobs":[]}"#);
    assert_err(&r, "schema_version");
    put(&r.coord, "jobs.json", r#"{"schema_version":2}"#);
    assert_err(&r, "jobs");
    put(
        &r.coord,
        "job-specs/p/a.json",
        &spec("j1").replace("\"spec_version\":1", "\"spec_version\":3"),
    );
    assert_err(&r, "spec_version");
    put(&r.coord, "job-specs/p/a.json", "{x");
    assert_err(&r, "a.json");
    put(&r.coord, "job-specs/p/a.json", r#"{"spec_version":1}"#);
    assert_err(&r, "缺少必要欄位");
}

#[test]
fn scan_is_read_only() {
    let r = roots();
    put(
        &r.coord,
        "jobs.json",
        &json!({"schema_version": 2, "jobs": []}).to_string(),
    );
    put(
        &r.coord,
        "delivery-journal.json",
        &journal(vec![row("a", None)]),
    );
    put(&r.coord, "job-specs/p/a.json", &spec("zz"));
    put(&r.coord, ".jobs.json.1.tmp", "t");
    put(&r.coord, "commit-spool/x.part", "p");
    quota(&r, &[ev("reserve", "a", 0, json!({}))]);
    put(&r.ctl, "requests/a.json", &request("a"));
    put(&r.ctl, "requests/b.json", &request("b"));
    put(&r.ctl, "done/b.json", "{}");
    let (c0, k0) = (snapshot(&r.coord), snapshot(&r.ctl));
    let v = scan(&r).unwrap();
    assert!(v.total() >= 6);
    assert_eq!(snapshot(&r.coord), c0);
    assert_eq!(snapshot(&r.ctl), k0);
}
