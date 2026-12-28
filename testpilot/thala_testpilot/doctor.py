"""核對 doctor 啟動時的衍生、合併及整檔寫出。"""

from __future__ import annotations

import itertools
import json
import os
import sqlite3
import stat
import sys
from contextlib import closing

from .build import compile_probe, digest
from .compare import baseline
from .distribution import samples
from .domain import extract, functions
from .measure import example
from .process import Run, check
from .timings import build_pair, record

# 輸入列數、去重後由 store 產生的記錄數。
COUNTS = {
    "alert": (16384, 16384),
    "model": (12000, 12000),
    "rare": (16384, 16383),
    "repeat": (100000, 40),
    "clean": (1000000, 0),
    "sparse": (1000000, 10),
    "bad": (20000, 0),
}
VERDICTS = {
    "alert": (
        "NULL",
        "NULL",
        "1",
        """json_object('judgment_proxy_bypass',json_object('local_addrs',json_array(printf('192.0.2.1:%d',n+10000)),'hosts',json_array()))""",
    ),
    "model": (
        "'job-'||(1+(n%20))",
        "1",
        "1",
        """json_object('violation',json_object('job',NULL,'remote_addrs',json_array(printf('192.0.2.1:%d',n+10000)),'hosts',json_array('test.example')))""",
    ),
    "repeat": (
        "'job-'||(1+(n%20))",
        "1",
        "1",
        """CASE WHEN n%3=0 THEN '"clean"' ELSE '{"violation":{"job":null,"remote_addrs":["192.0.2.10:443"],"hosts":[]}}' END""",
    ),
    "clean": ("'job-'||(1+(n%20))", "1", "0", """'"clean"'"""),
    "sparse": (
        "'job-'||(1+(n%20))",
        "1",
        "n%2048=0",
        """CASE WHEN n%4096=0 THEN '{"violation":{"job":null,"remote_addrs":["192.0.2.10:443"],"hosts":[]}}' ELSE '"clean"' END""",
    ),
    "bad": (
        "NULL",
        "NULL",
        "1",
        """CASE WHEN n=20000 THEN '"invalid"' ELSE '"no_samples"' END""",
    ),
}

# 最後兩筆才有相同內容，覆蓋大部分記錄都不同的情況。
VERDICTS["rare"] = (
    *VERDICTS["alert"][:3],
    VERDICTS["alert"][3].replace("n+10000", "min(n,16383)+10000"),
)


def fill(db, kind: str, n: int):
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute("PRAGMA foreign_keys=ON")
        samples(conn, "mini", 4)
        job, attempt, suspect, value = VERDICTS[kind]
        conn.execute(
            f"""WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?)
            INSERT INTO egress_verdicts(session,job_id,attempt,egress_suspect,verdict_json,recorded_unix,recorded_seq)
            SELECT 'session-'||n,{job},{attempt},{suspect},{value},1700000000+n,n from ids""",
            (n,),
        )
        conn.execute(
            "UPDATE state_witness SET expected_rows=? WHERE table_name='egress_verdicts'",
            (n,),
        )
        conn.execute("UPDATE sequence SET next=? WHERE name='facts'", (n + 1,))
        check(
            conn.execute("SELECT count(*) FROM egress_verdicts").fetchone() == (n,),
            "外連記錄筆數不符",
        )
        check(
            conn.execute("PRAGMA quick_check").fetchall() == [("ok",)],
            "doctor 輸入不完整",
        )


# 末列損壞時使用 97 個 job，使原有一筆摘要不一致與一筆隔離告警都應該保留。
WITNESSES = {
    "short": (16, 16),
    "many": (4096, 4096),
    "all": (16384, 16384),
    "repeated": (4096, 2048),
    "unrelated": (50000, 0),
    "broken": (4096, 2),
    "mixed": (4096, 1024),
}


def fill_witness(db, kind: str, n: int):
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute("PRAGMA foreign_keys=ON")
        conn.execute(
            """WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<?1)
          INSERT INTO interventions(intervention_id,taxonomy_revision,kind,source,
               actions_json,detail,detection_key,occurred_unix,recorded_unix,recorded_seq)
          SELECT 'int-'||n,'r1','break_glass','detected_by_witness',
            CASE WHEN ?2='broken' AND n=?1 THEN '["invalid"]' ELSE '["direct_db"]' END,
            CASE WHEN ?2='unrelated' THEN hex(zeroblob(1024)) ELSE 'detail' END,
            CASE
              WHEN ?2='unrelated' THEN 'ops:'||n
              WHEN ?2='mixed' AND n%4=1 THEN 'worktree:no-attempt-'||n
              WHEN ?2='mixed' AND n%4=2 THEN 'worktree:task-'||n||':bad'
              WHEN ?2='mixed' AND n%4=3 THEN 'ops:'||n
              WHEN ?2='repeated' THEN 'worktree:job-'||((n+1)/2)||CASE WHEN n%2=0 THEN ':01' ELSE ':1' END
              WHEN ?2='mixed' THEN 'worktree:job:with:colon-'||n||':2'
              ELSE 'worktree:job-'||n||':1' END,
            n,n,n FROM ids""",
            (n, kind),
        )
        conn.execute(
            "UPDATE state_witness SET expected_rows=? WHERE table_name='interventions'",
            (n,),
        )
        conn.execute("UPDATE sequence SET next=? WHERE name='facts'", (n + 1,))
        check(
            conn.execute("SELECT count(*) FROM interventions").fetchone() == (n,),
            "介入紀錄筆數不符",
        )
        check(
            conn.execute("PRAGMA quick_check").fetchall() == [("ok",)],
            "介入紀錄輸入不完整",
        )


def doctor_cycle(run: Run, source: str = "egress") -> dict:
    check(source in ("witness", "egress"), "未知的 doctor 資料來源")
    counts, seed = (WITNESSES, fill_witness) if source == "witness" else (COUNTS, fill)
    before, rev = baseline(run)
    main = "crates/thala-daemon/src/bin/thala-daemon.rs"
    # 中間組使用新版讀取，合併和寫檔仍以本次指定的基準為準。
    src = (before.root / main).read_text()

    def merge(text):
        return """
        use std::collections::BTreeSet;
        fn finish(state: &str, mut entries: Vec<DoctorEntry>, derived: Vec<DoctorEntry>, container: Option<DoctorEntry>) {
            merge_store_doctor_entries(&mut entries, derived);
            write_daemon_doctor(state, entries, container).unwrap();
        }
        """ + functions(text, "write_daemon_doctor merge_store_doctor_entries")

    if "fn merge_store_doctor_entries(" in src:
        support = merge(src)
    else:
        support = (
            functions(src, "write_daemon_doctor merge_container_doctor_entry")
            + """
        fn finish(state: &str, mut entries: Vec<DoctorEntry>, derived: Vec<DoctorEntry>, container: Option<DoctorEntry>) {
            for entry in derived {
                if !entries.contains(&entry) { entries.push(entry); }
            }
            write_daemon_doctor(state,&entries,container).unwrap();
        }
        """
        )
    support = (
        "mod original {\nuse super::*;\n"
        + support.replace("fn finish(", "pub(super) fn finish(")
        + "\n}\n"
    )
    old = compile_probe(
        before, "doctor_cycle", support=support + "use original::finish;"
    )
    new = compile_probe(
        run, "doctor_cycle", support=support + merge((run.root / main).read_text())
    )
    init = example(run)
    tools = {"baseline": (before, old), "read": (run, new), "candidate": (run, new)}
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for name, (count, expected) in counts.items():
        root = run.work / name
        run.run(
            init,
            "prepare-jobs",
            root,
            "97" if name == "broken" else "20",
            "60",
            "30",
            "claude",
        )
        db = root / "db"
        seed(db, name, count)
        reference = None
        path = root / "daemon-doctor.json"
        for trial, order in enumerate(itertools.permutations(tools), 1):
            for version in order:
                ctx, tool = tools[version]
                path.unlink(missing_ok=True)
                sample = ctx.run("taskset", "-c", cpu, tool, db, root, version)
                derived, read, total = map(int, sample.text().split())
                check(
                    derived == expected and 0 < read <= total,
                    "doctor 衍生筆數或時間不符",
                )
                sha = digest(path)
                if reference is None:
                    output = json.loads(path.read_bytes())
                    check(
                        len(output) == expected + 2
                        and output[0]["detail"] == "begin"
                        and output[-1]["detail"] == "end",
                        "doctor 原有條目或容器條目不符",
                    )
                    reference = sha
                check(reference == sha, "doctor 檔案內容或順序不符")
                rows.append(
                    {
                        "workload": name,
                        "version": version,
                        "round": trial,
                        "ns": total,
                        "read_ns": read,
                        "entries": derived,
                        "sha256": sha,
                        **sample.metrics(),
                    }
                )
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


def history_source(ctx: Run) -> str:
    base = ctx.root / "crates/thala-daemon/src"
    folder = base / "cli_m5/report"
    draft = (folder / "evidence_draft.rs").read_text()
    src = (folder / "finalize.rs").read_text().replace("pub(super)", "pub(crate)")
    helpers = (
        "egress_finding_line history_findings disclosed_lines host_protection_targets"
    )
    parts = [
        extract(
            src,
            r"^#\[derive\(Clone, Serialize, Deserialize\)\]\n#\[serde\(deny_unknown_fields\)\]\npub\(crate\) struct RouteIsolationEvidence \{.*?^\}$",
            "RouteIsolationEvidence",
        ),
        extract(src, r"^pub\(crate\) struct TrialJob \{.*?^\}$", "TrialJob"),
        functions(src, helpers),
    ]
    if "fn clean_routes(" in draft:
        parts.append(functions(draft, "clean_route clean_routes"))
    else:
        parts.append(functions(draft, "last_probe clean_route"))
        parts.append("""fn clean_routes(jobs:&[TrialJob],probes:&[IsolationProbeRecord])->Vec<RouteIsolationEvidence>{
            jobs.iter().filter_map(|job| clean_route(job,probes)).collect()
        }""")
    if "fn report_history(" in src:
        parts.extend(
            [
                functions(src, "report_history"),
                extract(
                    src,
                    r"^#\[derive\(Default\)\]\npub\(in crate::cli_m5\) struct DistinctLines[^\n]*\n\nimpl DistinctLines \{.*?^\}$",
                    "DistinctLines",
                ),
                extract(
                    (base / "trial_sampler.rs").read_text(),
                    r"^pub\(crate\) struct EgressHistory<'a>[^\n]*\n\nimpl<'a> EgressHistory<'a> \{.*?^\}$",
                    "EgressHistory",
                ),
                """
            fn findings(rows:&[EgressVerdictRecord],jobs:&[TrialJob])->Vec<(Option<String>,Vec<String>)>{
                let history=EgressHistory::new(rows);
                let mut out=Vec::new();
                for j in jobs{
                    out.push(history_findings(j.job.job.as_ref(),history.records(Some(&j.job))));
                }
                out.push(history_findings("container",&history.container(0,1800000000)));
                out
            }""",
            ]
        )
    else:
        parts.extend(
            [
                functions(src, "job_history_records container_history_records"),
                """
        fn report_history(db:&Connection,_:&[TrialJob],_:u64,_:u64)->Result<Vec<EgressVerdictRecord>,StoreError>{
            facts::load_egress_verdicts(db,None)
        }
        fn findings(rows:&[EgressVerdictRecord],jobs:&[TrialJob])->Vec<(Option<String>,Vec<String>)>{
            let mut out=Vec::new();
            for j in jobs{
                out.push(history_findings(j.job.job.as_ref(),&job_history_records(rows,&j.job)));
            }
            out.push(history_findings("container",&container_history_records(rows,0,1800000000)));
            out
        }""",
            ]
        )
    return (
        "\n".join(parts)
        .replace("pub(in crate::cli_m5)", "pub(crate)")
        .replace("pub(super)", "pub(crate)")
    )


def history(run: Run) -> dict:
    before, rev = baseline(run)
    tools = [
        (label, ctx, compile_probe(ctx, "history", support=history_source(ctx)))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    init = example(run)
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for kind in (256, 2048, 8192, 16384, *COUNTS):
        if isinstance(kind, int):
            params = ("probes", str(kind))
            key = f"probes-{kind}"
        else:
            root = run.work / kind
            run.run(init, "prepare-jobs", root, "20", "60", "30", "claude")
            fill(root / "db", kind, COUNTS[kind][0])
            params = (root / "db",)
            key = kind
        expected = None
        for trial in range(6):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, *params)
                sha = digest(sample.stdout)
                if expected is None:
                    expected = sha
                check(sha == expected, "歷史記錄的阻擋原因、揭露或順序不同")
                count, outputs, t = map(int, sample.stderr.read_text().split())
                with sample.stdout.open("rb") as stream:
                    check(
                        (stream.read(6) == b"error:") == (key == "bad"), "錯誤輸出不符"
                    )
                if isinstance(kind, int):
                    check(
                        count == kind * 2 + 2 * ((kind + 52) // 53)
                        and outputs == kind - (kind + 52) // 53,
                        "乾淨路線的探針結果不符",
                    )
                else:
                    check(
                        outputs == (0 if key == "bad" else 21),
                        "歷史每個 job 或容器的結果數不符",
                    )
                rows.append(
                    {
                        "workload": key,
                        "version": label,
                        "round": trial + 1,
                        "ns": t,
                        "records": count,
                        "outputs": outputs,
                        "sha256": sha,
                        **sample.metrics(),
                    }
                )
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


def doctor_output(run: Run) -> dict:
    before, rev = baseline(run)
    tools = build_pair(run, before, "doctor_output")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for name, count, repeat in [
        ("empty", 0, 0),
        ("one", 1, 4),
        ("edge", 3, 1023),
        ("many", 65536, 8),
        ("wide", 1, 1048576),
    ]:
        root = run.work / name
        report = root / "daemon-doctor.json"
        expected = None
        for trial in range(4):
            for version, ctx, tool in tools[::-1] if trial % 2 else tools:
                if root.exists():
                    (root / "daemon-doctor.json.tmp").write_bytes(b"old")
                sample = ctx.run(
                    "taskset", "-c", cpu, tool, root, str(count), str(repeat)
                )
                status, elapsed = sample.text().split()
                check(status == "ok" and int(elapsed) > 0, "doctor 報告寫入失敗")
                info = report.stat()
                check(
                    (info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode))
                    == (root.stat().st_uid, root.stat().st_gid, 0o640),
                    "擁有者或權限不同",
                )
                check(list(root.iterdir()) == [report], "留下未清理的暫存檔")
                sha = digest(report)
                if expected is None:
                    check(
                        len(json.loads(report.read_bytes())) == count,
                        "doctor 報告筆數不同",
                    )
                    expected = sha
                check(sha == expected, "doctor 報告的位元組或順序不同")
                rows.append(
                    {
                        "workload": name,
                        "round": trial + 1,
                        "version": version,
                        "ns": int(elapsed),
                        "bytes": info.st_size,
                        "sha256": sha,
                        **sample.metrics(),
                    }
                )
    errors = {}
    for case in ("size", "rename", "stale"):
        for version, ctx, tool in tools:
            root = run.work / (case + "-" + version)
            root.mkdir()
            report = root / "daemon-doctor.json"
            stale = root / "daemon-doctor.json.tmp"
            wrapper = []
            if case == "rename":
                report.mkdir()
            else:
                report.write_bytes(b"old")
                if case == "stale":
                    stale.mkdir()
                else:
                    # 只在子行程限制檔案長度。保留第一個 write 的成功部分，再檢查失敗清理。
                    wrapper = [
                        sys.executable,
                        "-I",
                        "-c",
                        (
                            "import os,resource,signal,sys\n"
                            "signal.signal(signal.SIGXFSZ,signal.SIG_IGN)\n"
                            "resource.setrlimit(resource.RLIMIT_FSIZE,(8192,8192))\n"
                            "os.execv(sys.argv[1],sys.argv[1:])"
                        ),
                    ]
            sample = ctx.run(*wrapper, tool, root, "2", "32768")
            value = sample.text().strip()
            check(
                value.startswith("err ") and errors.setdefault(case, value) == value,
                "doctor 寫入失敗時錯誤不同",
            )
            check(
                report.is_dir() if case == "rename" else report.read_bytes() == b"old",
                "舊報告被覆寫",
            )
            check(
                set(root.iterdir())
                == ({report, stale} if case == "stale" else {report}),
                "失敗後目錄內容不同",
            )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "error_cases": len(errors),
        "errors": errors,
        **record(run, rows),
    }
