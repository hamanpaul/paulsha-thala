//! cortex live writer 偵測與組合測試：假介面＋暫存目錄＋合成資料。
use super::cortex_effects::ControlRef;
use super::cortex_writers::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Fake {
    inodes: BTreeMap<PathBuf, u64>,
    locks: Option<String>,
    pids: Vec<u32>,
    cmdlines: BTreeMap<u32, Result<Option<Vec<u8>>, String>>,
    system: Option<String>,
    user: Option<String>,
}

impl Fake {
    fn clean() -> Self {
        Fake {
            locks: Some(String::new()),
            system: Some(String::new()),
            user: Some(String::new()),
            ..Default::default()
        }
    }
}

impl WriterProbePort for Fake {
    fn inode_of(&self, p: &Path) -> Result<Option<u64>, String> {
        Ok(self.inodes.get(p).copied())
    }
    fn proc_locks(&self) -> Result<String, String> {
        self.locks.clone().ok_or_else(|| "locks 壞了".into())
    }
    fn list_pids(&self) -> Result<Vec<u32>, String> {
        Ok(self.pids.clone())
    }
    fn cmdline(&self, pid: u32) -> Result<Option<Vec<u8>>, String> {
        self.cmdlines.get(&pid).cloned().unwrap_or(Ok(None))
    }
    fn list_units(&self, user: bool) -> Result<String, String> {
        let s = if user { &self.user } else { &self.system };
        s.clone().ok_or_else(|| "systemctl 失敗".into())
    }
}

fn flock_line(pid: u32, ino: u64) -> String {
    format!("1: FLOCK  ADVISORY  WRITE {pid} 08:01:{ino} 0 EOF\n")
}

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let c = t.path().join("coordinator");
    let k = t.path().join("control");
    fs::create_dir_all(&c).unwrap();
    fs::create_dir_all(&k).unwrap();
    (t, c, k)
}

fn lock_paths(c: &Path, k: &Path) -> [PathBuf; 3] {
    [
        k.join("manager.lock"),
        c.join("jobs.json.transaction.lock"),
        c.join("delivery-journal.json.lock"),
    ]
}

#[test]
fn each_lock_held_is_writer_with_path_and_pid() {
    let (_t, c, k) = dirs();
    for (i, p) in lock_paths(&c, &k).into_iter().enumerate() {
        let mut f = Fake::clean();
        f.inodes.insert(p.clone(), 100 + i as u64);
        f.locks = Some(flock_line(4242, 100 + i as u64));
        let w = detect_lock_writers(&f, &c, &ControlRef::Dir(k.clone())).unwrap();
        assert_eq!(w, [format!("lock:{} pid=4242", p.display())]);
    }
}

#[test]
fn each_lock_unheld_or_missing_is_not_writer() {
    let (_t, c, k) = dirs();
    let mut f = Fake::clean();
    // 鎖檔存在但持有者是別的 inode，或只是等待者
    for (i, p) in lock_paths(&c, &k).into_iter().enumerate() {
        f.inodes.insert(p, 100 + i as u64);
    }
    f.locks = Some(format!(
        "{}2: -> FLOCK  ADVISORY  WRITE 9 08:01:100 0 EOF\n3: POSIX  ADVISORY  WRITE 9 08:01:101 0 EOF\n",
        flock_line(7, 999)
    ));
    assert!(detect_lock_writers(&f, &c, &ControlRef::Dir(k.clone()))
        .unwrap()
        .is_empty());
    // 鎖檔不存在不是錯誤（連 /proc/locks 壞了也無須讀）
    let mut g = Fake::clean();
    g.locks = None;
    assert!(detect_lock_writers(&g, &c, &ControlRef::Dir(k))
        .unwrap()
        .is_empty());
}

#[test]
fn lock_scan_rechecks_changing_list_and_keeps_inode_and_pid_order() {
    let files = [("a".into(), 7), ("b".into(), 5), ("c".into(), 7)];
    let mut reads = [
        flock_line(72, 82),
        flock_line(71, 82),
        [
            flock_line(3, 7),
            flock_line(6, 5),
            flock_line(1, 7),
            flock_line(3, 7),
        ]
        .concat(),
    ]
    .into_iter();
    let result = lock_holders(&files, || Ok(reads.next().unwrap())).unwrap();
    assert_eq!(
        result.into_iter().collect::<Vec<_>>(),
        [(0, 1), (0, 3), (1, 6), (2, 1), (2, 3)]
    );

    let mut stable = [flock_line(1, 8), flock_line(1, 8)].into_iter();
    assert!(lock_holders(&files, || Ok(stable.next().unwrap()))
        .unwrap()
        .is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn lock_scan_rechecks_identical_multi_page_lists_before_reporting_no_writer() {
    let files = [("a".into(), 7)];
    let line = flock_line(1, 8);
    let many = line.repeat(rustix::param::page_size() / line.len() + 1);
    let mut reads = [many.clone(), many.clone(), many.clone(), flock_line(3, 7)].into_iter();
    let result = lock_holders(&files, || Ok(reads.next().unwrap())).unwrap();
    assert_eq!(result.into_iter().collect::<Vec<_>>(), [(0, 3)]);
    let mut passes = 0;
    assert!(lock_holders(&files, || {
        passes += 1;
        Ok(many.clone())
    })
    .unwrap()
    .is_empty());
    assert_eq!(passes, 4);
}

#[test]
fn lock_scan_keeps_late_errors_and_stops_on_unrelated_churn() {
    let files = [("a".into(), 7)];
    let mut reads = [Ok(flock_line(1, 5)), Err("讀取失敗".to_owned())].into_iter();
    assert_eq!(
        lock_holders(&files, || reads.next().unwrap()).unwrap_err(),
        "讀取失敗"
    );
    for bad in ["1: POSIX ADVISORY WRITE 7", "1: FLOCK ADVISORY WRITE 7 bad"] {
        let data = flock_line(1, 7) + bad;
        assert!(lock_holders(&files, || Ok(data.clone())).is_err());
    }
    let mut passes = 0;
    let result = lock_holders(&files, || {
        passes += 1;
        assert!(passes <= 8);
        Ok(flock_line(passes, 5))
    })
    .unwrap();
    assert!(result.is_empty());
    assert_eq!(passes, 8);
}

#[test]
fn no_control_skips_manager_lock() {
    let (_t, c, k) = dirs();
    let mut f = Fake::clean();
    f.inodes.insert(k.join("manager.lock"), 5);
    f.locks = Some(flock_line(1, 5));
    assert!(detect_lock_writers(&f, &c, &ControlRef::None)
        .unwrap()
        .is_empty());
}

#[test]
fn unparseable_or_unreadable_locks_is_error() {
    let (_t, c, _k) = dirs();
    let mut f = Fake::clean();
    f.inodes.insert(c.join("jobs.json.transaction.lock"), 5);
    f.locks = Some("garbage\n".into());
    assert!(detect_lock_writers(&f, &c, &ControlRef::None).is_err());
    f.locks = None;
    assert!(detect_lock_writers(&f, &c, &ControlRef::None).is_err());
}

#[test]
fn cortex_processes_listed_with_module_without_arg_values() {
    let mut f = Fake::clean();
    f.pids = vec![30, 10, 20];
    f.cmdlines.insert(
        10,
        Ok(Some(
            b"python3\0-m\0paulsha_cortex.coordinator.manager_daemon\0--token=SECRET\0".to_vec(),
        )),
    );
    f.cmdlines.insert(20, Ok(Some(b"bash\0-c\0ls\0".to_vec())));
    f.cmdlines.insert(30, Ok(None)); // 已結束
    let w = detect_process_writers(&f).unwrap();
    assert_eq!(
        w,
        ["process:pid=10 module=paulsha_cortex.coordinator.manager_daemon"]
    );
    assert!(!w[0].contains("SECRET"));
}

#[test]
fn unreadable_cmdline_is_error() {
    let mut f = Fake::clean();
    f.pids = vec![1, 2];
    f.cmdlines.insert(2, Err("權限不足".into()));
    assert!(detect_process_writers(&f).is_err());
}

#[test]
fn systemd_active_states_listed_both_scopes() {
    let mut f = Fake::clean();
    f.system = Some(
        "cortex-manager.service loaded active running m\n\
         cortex-monitor.service loaded inactive dead m\n\
         cortex-egress-proxy.service loaded activating start p\n\
         cortex-job@a.service loaded deactivating stop j\n\
         cortex-job-jit-ro@b.service loaded reloading x j\n\
         cortex-reviewer-job@c.service loaded failed failed j\n\
         cortex-gate-job@d.service loaded active running j\n\
         cortex-job-run-1.service loaded active running j\n\
         other.service loaded active running o\n\
         ● cortex-job-ro@e.service loaded active running j\n"
            .into(),
    );
    f.user = Some(
        "cortex-manager.service loaded active running m\n\
         cortex-manager.timer loaded active waiting t\n\
         cortex-monitor.service loaded inactive dead m\n\
         other.service loaded active running o\n"
            .into(),
    );
    let w = detect_systemd_writers(&f).unwrap();
    assert_eq!(
        w,
        [
            "systemd:system:cortex-manager.service state=active",
            "systemd:system:cortex-egress-proxy.service state=activating",
            "systemd:system:cortex-job@a.service state=deactivating",
            "systemd:system:cortex-job-jit-ro@b.service state=reloading",
            "systemd:system:cortex-gate-job@d.service state=active",
            "systemd:system:cortex-job-run-1.service state=active",
            "systemd:system:cortex-job-ro@e.service state=active",
            "systemd:user:cortex-manager.service state=active",
            "systemd:user:cortex-manager.timer state=active",
        ]
    );
}

#[test]
fn systemctl_failure_or_garbage_is_error() {
    let mut f = Fake::clean();
    f.user = None;
    assert!(detect_systemd_writers(&f).is_err());
    let mut g = Fake::clean();
    g.system = Some("only-one-field\n".into());
    assert!(detect_systemd_writers(&g).is_err());
    let mut h = Fake::clean();
    h.system = Some("a.service loaded weird x d\n".into());
    assert!(detect_systemd_writers(&h).is_err());
}

fn doc(workflows: Vec<Value>, jobs: Vec<Value>) -> String {
    json!({"schema_version": 2, "seq": 0, "jobs": jobs, "slices": [],
           "workflows": workflows, "legacy_records": {}})
    .to_string()
}

fn ongoing(work: &str) -> Value {
    json!({
        "run_id": "r1", "work_id": work, "repo": "demo", "claim_key": "claim:v1:x",
        "source_revision": "1", "workspace_root": "/srv/demo", "combo": "feature-oneshot",
        "current_phase": "build", "steps": [], "issue_refs": [], "openspec_refs": [],
        "pr_refs": [], "attempts": {}, "evidence_refs": [], "facets": [],
        "gate_status": "pending", "created_at": "t", "updated_at": "t"
    })
}

fn root_with(
    works: &[&str],
    active_jobs: usize,
    pending_req: bool,
) -> (tempfile::TempDir, CortexAuthorityRef) {
    let (t, c, k) = dirs();
    let jobs = (0..active_jobs)
        .map(|i| json!({"job_id": format!("j{i}"), "status": "running"}))
        .collect();
    let wf = works.iter().map(|w| ongoing(w)).collect();
    fs::write(c.join("jobs.json"), doc(wf, jobs)).unwrap();
    if pending_req {
        fs::create_dir_all(k.join("requests")).unwrap();
        let req = json!({"schema_version": 1, "req_id": "p", "type": "t", "args": {},
                         "requested_by": "u", "created_at": "t"});
        fs::write(k.join("requests/p.json"), req.to_string()).unwrap();
    }
    (
        t,
        CortexAuthorityRef {
            coordinator: c,
            control: ControlRef::Dir(k),
            owner_rulings: Vec::new(),
        },
    )
}

#[test]
fn all_clean_gives_zero_record() {
    let (_t, r) = root_with(&[], 0, false);
    let rec = scan_legacy_roots(&Fake::clean(), &[r]).unwrap();
    assert!(rec.non_terminal_claims.is_empty());
    assert_eq!((rec.active_attempts, rec.pending_effects), (0, 0));
    assert!(rec.live_writers.is_empty());
    assert!(rec.scanned_unix > 0);
}

#[test]
fn multi_root_totals_and_same_name_not_merged() {
    let (_t1, r1) = root_with(&["same"], 2, true);
    let (_t2, r2) = root_with(&["same"], 1, false);
    let mut f = Fake::clean();
    f.inodes
        .insert(r1.coordinator.join("jobs.json.transaction.lock"), 77);
    f.locks = Some(flock_line(55, 77));
    f.pids = vec![9];
    f.cmdlines
        .insert(9, Ok(Some(b"python\0-m\0paulsha_cortex.x\0".to_vec())));
    let rec = scan_legacy_roots(&f, &[r1.clone(), r2.clone()]).unwrap();
    assert_eq!(rec.non_terminal_claims.len(), 2);
    assert_ne!(rec.non_terminal_claims[0], rec.non_terminal_claims[1]);
    assert!(rec.non_terminal_claims[0].contains(&r1.coordinator.display().to_string()));
    assert!(rec.non_terminal_claims[1].contains(&r2.coordinator.display().to_string()));
    assert_eq!((rec.active_attempts, rec.pending_effects), (3, 1));
    // 程序訊號是全機的，只出現一次
    assert_eq!(rec.live_writers.len(), 2);
}

#[test]
fn any_source_error_fails_whole_scan() {
    let (_t1, good) = root_with(&[], 0, false);
    let (_t2, bad) = root_with(&[], 0, false);
    fs::write(bad.coordinator.join("jobs.json"), "not json").unwrap();
    assert!(scan_legacy_roots(&Fake::clean(), &[good.clone(), bad]).is_err());
    let mut f = Fake::clean();
    f.pids = vec![1];
    f.cmdlines.insert(1, Err("拒絕".into()));
    assert!(scan_legacy_roots(&f, std::slice::from_ref(&good)).is_err());
    let mut g = Fake::clean();
    g.system = None;
    assert!(scan_legacy_roots(&g, &[good]).is_err());
    assert!(scan_legacy_roots(&Fake::clean(), &[]).is_err());
}

#[cfg(unix)]
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, u32)> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let mode = fs::metadata(&p).unwrap().permissions().mode();
            if p.is_dir() {
                stack.push(p.clone());
                out.push((p, Vec::new(), mode));
            } else {
                out.push((p.clone(), fs::read(&p).unwrap(), mode));
            }
        }
    }
    out.sort();
    out
}

#[cfg(unix)]
#[test]
fn scan_leaves_root_untouched() {
    let (t, r) = root_with(&["w"], 1, true);
    let ControlRef::Dir(k) = r.control.clone() else {
        unreachable!()
    };
    fs::write(r.coordinator.join("jobs.json.transaction.lock"), "").unwrap();
    let mut f = Fake::clean();
    f.inodes
        .insert(r.coordinator.join("jobs.json.transaction.lock"), 3);
    let before = snapshot(t.path());
    scan_legacy_roots(&f, std::slice::from_ref(&r)).unwrap();
    assert_eq!(before, snapshot(t.path()));
    assert!(!k.join("manager.lock").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn real_probe_sees_flock_held_by_self() {
    let (_t, c, _k) = dirs();
    let lock = c.join("jobs.json.transaction.lock");
    let held = fs::File::create(&lock).unwrap();
    // 未持有：不得列為 writer
    assert!(detect_lock_writers(&SystemProbePort, &c, &ControlRef::None)
        .unwrap()
        .is_empty());
    held.lock().unwrap();
    let w = detect_lock_writers(&SystemProbePort, &c, &ControlRef::None).unwrap();
    assert_eq!(
        w,
        [format!(
            "lock:{} pid={}",
            lock.display(),
            std::process::id()
        )]
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn real_probe_unsupported_off_linux() {
    assert!(detect_process_writers(&SystemProbePort).is_err());
}

#[test]
fn authority_rulings_bind_retirement_and_reject_unused_or_invalid() {
    use super::cortex_scan::{
        canonical_json_hash, scan_cortex_root_with_rulings, CortexOwnerRulingRecord,
    };
    let (_t, mut root) = root_with(&[], 0, false);
    let evidence = json!({"schema":"cortex-work-retire-delivered/v2", "repo":"demo", "work_id":"w", "run_id":"r1"});
    let dir = root.coordinator.join("evidence/work-retire-delivered");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("r1-aa.json"), evidence.to_string()).unwrap();
    let mut workflow = ongoing("w");
    workflow["status"] = json!("superseded");
    workflow["evidence_refs"] = json!(["/srv/coord/evidence/work-retire-delivered/r1-aa.json"]);
    fs::write(
        root.coordinator.join("jobs.json"),
        doc(vec![workflow], vec![]),
    )
    .unwrap();
    let ruling = CortexOwnerRulingRecord {
        ruling: "Q27".into(),
        run_id: "r1".into(),
        retire_evidence_sha256: canonical_json_hash(&evidence),
    };
    assert_eq!(
        scan_legacy_roots(&Fake::clean(), &[root.clone()])
            .unwrap()
            .non_terminal_claims
            .len(),
        1
    );
    root.owner_rulings = vec![ruling.clone()];
    assert!(scan_legacy_roots(&Fake::clean(), &[root.clone()])
        .unwrap()
        .non_terminal_claims
        .is_empty());
    assert_eq!(
        scan_cortex_root_with_rulings(&root.coordinator, &root.owner_rulings)
            .unwrap()
            .reject_works,
        1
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
        root.owner_rulings = vec![changed.clone()];
        assert!(scan_legacy_roots(&Fake::clean(), &[root.clone()])
            .unwrap_err()
            .to_string()
            .contains(&changed.run_id));
    }
    root.owner_rulings = vec![CortexOwnerRulingRecord {
        retire_evidence_sha256: "bad".into(),
        ..ruling.clone()
    }];
    assert!(scan_legacy_roots(&Fake::clean(), &[root.clone()]).is_err());
    root.owner_rulings = vec![ruling.clone(), ruling];
    assert!(scan_legacy_roots(&Fake::clean(), &[root]).is_err());
}

#[test]
fn authority_rulings_json_compatibility_and_unknown_fields() {
    let (_t, root) = root_with(&[], 0, false);
    let old = format!(
        "{{\"coordinator\":{},\"control\":{}}}",
        serde_json::to_string(&root.coordinator).unwrap(),
        serde_json::to_string(&root.control).unwrap()
    );
    let parsed: CortexAuthorityRef = serde_json::from_str(&old).unwrap();
    assert!(parsed.owner_rulings.is_empty());
    assert_eq!(
        serde_json::to_string(&parsed).unwrap().as_bytes(),
        old.as_bytes()
    );
    let mut value: Value = serde_json::from_str(&old).unwrap();
    value["owner_rulings"] =
        json!([{ "ruling":"Q27", "run_id":"r1", "retire_evidence_sha256":"0".repeat(64) }]);
    let parsed: CortexAuthorityRef = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(parsed.owner_rulings.len(), 1);
    value["owner_rulings"][0]["unknown"] = json!(true);
    assert!(serde_json::from_value::<CortexAuthorityRef>(value).is_err());
}

#[test]
fn user_units_exclude_unrelated_desktop_services() {
    let mut probe = Fake::clean();
    probe.user = Some(
        [
            "gnome-session-monitor.service",
            "gvfs-udisks2-volume-monitor.service",
            "pipewire-session-manager.service",
            "cortex-manager.service",
            "hippo-monitor.service",
            "cortex-job-x.service",
        ]
        .iter()
        .map(|name| format!("{name} loaded active running\n"))
        .collect(),
    );
    assert_eq!(
        detect_systemd_writers(&probe).unwrap(),
        [
            "systemd:user:cortex-manager.service state=active",
            "systemd:user:hippo-monitor.service state=active",
            "systemd:user:cortex-job-x.service state=active",
        ]
    );
}

/// 裁決已套用的根（run r1 以 retire 證據加 owner 裁決結案），另附 journal 列與可選的 control request。
fn ruled_root(
    journal_rows: &[(&str, Option<&str>)],
    ruling_run: Option<&str>,
    pending_req: bool,
) -> CortexAuthorityRef {
    use super::cortex_scan::{canonical_json_hash, CortexOwnerRulingRecord};
    let (t, mut root) = root_with(&[], 0, pending_req);
    std::mem::forget(t);
    let evidence = json!({"schema":"cortex-work-retire-delivered/v2", "repo":"demo", "work_id":"w", "run_id":"r1"});
    let dir = root.coordinator.join("evidence/work-retire-delivered");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("r1-aa.json"), evidence.to_string()).unwrap();
    let mut workflow = ongoing("w");
    workflow["status"] = json!("superseded");
    workflow["evidence_refs"] = json!(["/srv/coord/evidence/work-retire-delivered/r1-aa.json"]);
    fs::write(
        root.coordinator.join("jobs.json"),
        doc(vec![workflow], vec![]),
    )
    .unwrap();
    let runs: serde_json::Map<String, Value> = journal_rows
        .iter()
        .map(|(id, phase)| {
            let mut r = json!({"run_id": id, "claim_key": "k", "snapshot_hash": "h",
                "source_revisions": {}, "provider_revision": "p", "authority_digest": "d",
                "workflow_step_ids": []});
            if let Some(p) = phase {
                r["ship"] = json!({"phase": p});
            }
            (id.to_string(), r)
        })
        .collect();
    fs::write(
        root.coordinator.join("delivery-journal.json"),
        json!({"schema": "cortex-delivery-journal/v1", "runs": runs}).to_string(),
    )
    .unwrap();
    if let Some(run_id) = ruling_run {
        root.owner_rulings = vec![CortexOwnerRulingRecord {
            ruling: "Q27".into(),
            run_id: run_id.into(),
            retire_evidence_sha256: canonical_json_hash(&evidence),
        }];
    }
    root
}

#[test]
fn merged_run_with_applied_ruling_is_settled_not_pending() {
    let root = ruled_root(&[("r1", Some("merged"))], Some("r1"), false);
    let rec = scan_legacy_roots(&Fake::clean(), &[root]).unwrap();
    assert_eq!(rec.pending_effects, 0);
    assert_eq!(rec.settled_by_ruling, ["r1 phase=merged"]);
}

#[test]
fn other_phase_no_ruling_or_other_run_still_pending() {
    for phase in [Some("pushed"), None] {
        let root = ruled_root(&[("r1", phase)], Some("r1"), false);
        let rec = scan_legacy_roots(&Fake::clean(), &[root]).unwrap();
        assert_eq!(rec.pending_effects, 1, "{phase:?}");
        assert!(rec.settled_by_ruling.is_empty());
    }
    // 沒有裁決：merged 照舊計入。
    let root = ruled_root(&[("r1", Some("merged"))], None, false);
    let rec = scan_legacy_roots(&Fake::clean(), &[root]).unwrap();
    assert_eq!(rec.pending_effects, 1);
    assert!(rec.settled_by_ruling.is_empty());
    // 裁決套用於 r1，但 merged 的是另一個 run：仍計入，r1 沒有 journal 列。
    let root = ruled_root(&[("r2", Some("merged"))], Some("r1"), false);
    let rec = scan_legacy_roots(&Fake::clean(), &[root]).unwrap();
    assert_eq!(rec.pending_effects, 1);
    assert!(rec.settled_by_ruling.is_empty());
}

#[test]
fn other_effect_kinds_unaffected_by_settlement() {
    let root = ruled_root(&[("r1", Some("merged"))], Some("r1"), true);
    let rec = scan_legacy_roots(&Fake::clean(), &[root]).unwrap();
    assert_eq!(rec.pending_effects, 1);
    assert_eq!(rec.settled_by_ruling.len(), 1);
}

#[test]
fn legacy_scan_record_json_without_new_field_still_reads() {
    use thala_domain::replacement_fence::LegacyScanRecord;
    let old = r#"{"non_terminal_claims":[],"active_attempts":0,"pending_effects":0,"live_writers":[],"scanned_unix":1}"#;
    let rec: LegacyScanRecord = serde_json::from_str(old).unwrap();
    assert!(rec.settled_by_ruling.is_empty());
    assert!(!serde_json::to_string(&rec)
        .unwrap()
        .contains("settled_by_ruling"));
}
