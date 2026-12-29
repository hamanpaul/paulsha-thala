"""以相同輸入核對前次決定、重啟後未收取的 job，及 watch 取樣的完整報表。"""

import json
import os
import random
from pathlib import Path

from .build import PROBES, compile_probe, digest
from .compare import baseline
from .domain import extract, functions
from .process import Run, check
from .timings import record


def watch_cases(samples: Path):
    samples.mkdir()
    seed = random.Random(25111)
    lines = [
        b"",
        b"\t",
        b"\xff",
        b"\r",
        b"\r\r",
        b"false",
        b"[]",
        b"null",
        b"not JSON",
        b'{"x":null}',
        b'{"loadavg":false}',
        b'{"loadavg":4e900}',
        b'{"loadavg":"\\ud8ff"}',
        b'{"loadavg":"\\ud83d\\ude46"}',
        b'{"loadavg":1,"loadavg":true}',
        b'{"loadavg":"x\\u000b\\n\\r"}',
        b'{"loadavg":0.0}',
        b'{"loadavg":-0}',
        b'{"loadavg":["",1]}',
        b'{"loadavg":{ "nested":true}}',
        b'{"loadavg":42,"a":' + b"[" * 128 + b"]" * 128 + b"}",
        b'{"loadavg":2,"x":1e+',
        b'{"loadavg":null}',
        b"\0" + b"\t" * 7,
        b'{"loadavg":"\x80"}',
        b'{"loadavg":"a"}\xc1',
        b'{"loadavg":"a"} \t\x0b',
        b'{"loadavg":"a"} \t\r',
        b'{"loadavg":"a"} \t\r\r',
        "　\t".encode(),
        '{"loadavg":"人☃"}'.encode(),
    ]
    for n in [8190, 8191, 8192, 8193, 65535, 65536, 65537]:
        lines.append(b'{"runtime":"' + b"x" * n + b'","loadavg":"42"}')
    for i in range(320):
        v = (
            lines[i]
            if i < len(lines)
            else b"".join(
                seed.choice(lines)
                + seed.choice([b"\n", b"\r\n", b"\r", b"\r\r\n", b""])
                for _ in range(seed.randrange(1, 22))
            )
        )
        (samples / str(i)).write_bytes(v)

    return ["1", samples, samples / "absent", *(samples / str(n) for n in range(320))]


def watch_files(samples: Path):
    for label, n, k, r in [
        ("normal", 256, 96, 32),
        ("long", 16384, 3950, 1),
        ("damaged", 8192, 3950, 1),
    ]:
        path = samples / (label + ".jsonl")
        with path.open("wb") as out:
            for i in range(n):
                row = {
                    field: "a" * k
                    for field in [
                        "envelope",
                        "runtime",
                        "throttle",
                        "jev",
                        "docker_system_df",
                    ]
                }
                row["loadavg"] = f"0.34 0.30 0.38 1/810 {i}"
                row["disk_free_bytes"] = 230400000000
                row["other_long_running_containers"] = 4
                out.write(json.dumps(row, separators=(",", ":")).encode() + b"\n")
            if label == "damaged":
                out.write(b"\n\xff\n")

        yield label, (str(r), path)


def subtree(ctx: Run):
    root = ctx.root / "crates/thala-store/src"
    facts = (root / "facts.rs").read_text()
    child = (root / "facts/m5.rs").read_text()
    decoder = extract(
        facts,
        r"^trait FromJson: Sized \{.*?^macro_rules! impl_from_json \{.*?^\}$",
        "JSON 欄位解碼",
    )
    defs = "load_budgets required decode"
    if "fn budget_row(" in facts:
        defs += " budget_row decode_quoted text_column"
    return "\n".join(
        [
            decoder,
            "impl_from_json!(BudgetScope);",
            functions(facts, defs),
            "mod m5 {use super::*;",
            extract(child, r"^macro_rules! untag \{.*?^\}$", "帳本分類解碼"),
            functions(
                child, "unsigned seq_of subtree_claims subtree_budgets_and_ledger"
            ),
            "}",
        ]
    )


def support(ctx: Run, name: str):
    root = ctx.root / "crates/thala-daemon/src/cli_m5/report"
    if name == "report_samples":
        appendix = (root / "appendix.rs").read_text().split("#[cfg(test)]", 1)[0]
        render = (PROBES / "report_samples_fn.rs").read_text()
        return "mod appendix {\n" + appendix + "\n" + render + "\n}"
    if name == "subtree_budgets":
        return subtree(ctx)
    if name == "cancel_claims":
        facts = (ctx.root / "crates/thala-store/src/facts.rs").read_text()
        body = "thala_store::facts::load_uncollected_launched_claims(c)"
        if "pub fn load_uncollected_launched_claims(" not in facts:
            body = """let jobs = thala_store::facts::load_uncollected_launched_jobs(c)?;
            Ok(jobs.iter().map(|job| job.claim.clone()).collect())"""
        return "\n".join(
            (
                functions((PROBES / "job_rows.rs").read_text(), "seed"),
                (PROBES / "cpu.rs").read_text(),
                "fn load(c:&Connection)->Result<BTreeSet<ClaimId>,StoreError>{"
                + body
                + "}",
            )
        )
    if name == "runtime_history":
        facts = (ctx.root / "crates/thala-store/src/facts.rs").read_text()
        body = "thala_store::facts::visit_runtime_restarts(c,seq,send)"
        if "pub fn visit_runtime_restarts(" not in facts:
            body = """
            let all=thala_store::facts::load_runtime_instances(c)?;
            for pair in all.windows(2).filter(|p|p[1].1>seq){
                send(&pair[0].0.runtime_instance_id,&pair[1].0.runtime_instance_id);
            }
            Ok(())
            """
        return (
            (PROBES / "cpu.rs").read_text()
            + """
            fn visit(c:&Connection, seq:Seq, send:&mut dyn FnMut(&str,&str))->Result<(),StoreError>{
        """
            + body
            + "}"
        )
    if name == "harvest_ledger":
        tests = ctx.root / "crates/thala-store/tests"
        wp3 = (tests / "wp3_store_api.rs").read_text()
        shared = (tests / "common/m3.rs").read_text()
        imports = wp3.split("fn launched_record(", 1)[0].replace("mod common;", "")
        return "\n".join(
            (
                "#[allow(dead_code)] mod common {pub mod m3 {",
                shared,
                "}}",
                imports,
                functions(wp3, "launched_record pi_dispatch_record api_budget"),
                (PROBES / "cpu.rs").read_text(),
            )
        )
    if name == "dispatch_inputs":
        m3 = (ctx.root / "crates/thala-store/tests/common/m3.rs").read_text()
        return (
            "#[allow(dead_code)] mod m3 {\n"
            + m3
            + "\n}\n"
            + (PROBES / "cpu.rs").read_text()
        )
    if name == "report_gates":
        appendix = (root / "appendix.rs").read_text()
        defs = [
            functions((PROBES / "job_rows.rs").read_text(), "seed"),
            functions(appendix, "quota_skips refreshed_grants count"),
            (PROBES / "cpu.rs").read_text(),
        ]
        call = "fn metrics(connection:&Connection, claims:&BTreeSet<&ClaimId>)->(Option<Vec<JobRef>>,Option<u32>,Vec<serde_json::Value>){"
        if "fn job_metrics(" in appendix:
            defs += [
                extract(appendix, r"^struct JobMetrics \{.*?^\}$", "報表的 job 結果"),
                functions(appendix, "job_metrics"),
                call,
                "let m = job_metrics(connection, claims); (m.jobs,m.auth_failures,m.gate_scopes) }",
            ]
        else:
            defs += [
                functions(appendix, "auth_failures gate_scopes"),
                call,
                extract(
                    appendix,
                    r"^    (let jobs(?:: Option<Vec<JobRef>>)? = claims.*?;)\n    let metrics = SideMetrics",
                    "報表的 job 清單",
                ),
                "(jobs,auth_failures(connection, claims),gate_scopes(connection, claims)) }",
            ]
        return "\n".join(defs)
    if name == "evidence_selection":
        source = (
            ctx.root / "crates/thala-store/tests/write_transitions.rs"
        ).read_text()
        return (
            functions(source, "insert_origin_result")
            + "\n"
            + (PROBES / "cpu.rs").read_text()
        )
    if name == "job_inputs":
        return (
            functions((PROBES / "job_rows.rs").read_text(), "seed")
            + "\n"
            + (PROBES / "cpu.rs").read_text()
        )
    if name in ("trial_usage", "digest_text", "claim_definitions"):
        return (PROBES / "cpu.rs").read_text()
    if name == "provider_history":
        facts = (ctx.root / "crates/thala-store/src/facts.rs").read_text()
        body = "thala_store::facts::load_judgment_provider_ids(c)"
        if "pub fn load_judgment_provider_ids(" not in facts:
            body = "Ok(load_judgment_provider_calls(c)?.into_iter().map(|call|call.provider_id).collect())"
        return (
            (PROBES / "cpu.rs").read_text()
            + "fn ids(c:&Connection)->Result<BTreeSet<String>,StoreError>{"
            + body
            + "}"
        )
    if name == "prior_jobs":
        return ""
    check(name == "restart_report", "未知的報表比對")
    x = (root / "x3.rs").read_text()
    fixture = extract(
        x, r"^    fn job_ref\(.*?^    fn launched\(.*?^    \}$", "X3 的 job 建構函式"
    )
    seed = functions((PROBES / "job_rows.rs").read_text(), "seed")
    if "struct StageJobs" in x:
        parts = extract(
            x, r"^struct Launch \{.*?^struct StageJobs \{.*?^\}$", "重啟狀態"
        )
        streaming = "fn count_restart_losses" in x
        parts += functions(
            x,
            "record_job "
            + ("count_restart_losses" if streaming else "restart_lost_jobs"),
        )
        parts += """
        type Collected=BTreeMap<(ClaimId,StageId),StageJobs>;
        fn push(data:&mut Collected,job:Job){record_job(data,job);}
        fn load(c:&Connection,id:&ClaimId,data:&mut Collected){
            thala_store::facts::visit_jobs(c,id,&mut|j|push(data,j)).unwrap();
        }
        fn count(data:&Collected,exits:&BTreeMap<JobRef,String>,rs:&[(String,String)])->u32{
        """
        if streaming:
            parts += """
                let mut lost = 0;
                let mut count = count_restart_losses(data,exits,&mut lost);
                for (a,b) in rs {count(a,b);}
                drop(count);
                lost
            }"""
        else:
            parts += """
                restart_lost_jobs(data,exits,rs.iter().map(|(a,b)|(a.as_str(),b.as_str())))
            }"""
    else:
        parts = functions(x, "restart_lost_jobs recovered")
        parts += """
        type Collected=Vec<Job>;
        fn push(data:&mut Collected,job:Job){data.push(job)}
        fn load(c:&Connection,id:&ClaimId,data:&mut Collected){
            data.extend(thala_store::facts::load_jobs(c,id).unwrap());
        }
        fn count(data:&Collected,exits:&BTreeMap<JobRef,String>,rs:&[(String,String)])->u32{
            restart_lost_jobs(data,exits,rs)
        }"""
    return f"{seed}\n{fixture}\n{parts}"


def restart_sizes(run: Run, tools):
    for k, n in [
        ("matched", 50000),
        ("restarts", 24000),
        ("retry", 12000),
        ("exits", 11000),
    ]:
        yield k, (k, str(n))
    _, ctx, tool = tools[0]
    for n, k, per in (
        (30, 3, 0),
        (128, 4, 0),
        (8000, 80, 0),
        (240, 3, 0),
        (14000, 1, 0),
        (100, 1, 0),
        (8192, 1, 8192),
        (8000, 80, 10),
    ):
        key = f"db-{n}-{k}-{per}"
        path = run.work / (key + ".db")
        ctx.run(tool, "seed", str(n), path, str(k), str(per))
        yield key, ("db", str(n), path)


def report_inputs(run: Run, name: str) -> dict:
    before, rev = baseline(run)
    tools = [
        (label, ctx, compile_probe(ctx, name, support=support(ctx, name)))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    args = []
    if name == "report_samples":
        samples = run.work / "watch"
        args = watch_cases(samples)
        checks = 322
        sizes = watch_files(samples)
    elif name == "restart_report":
        checks = 32768
        sizes = restart_sizes(run, tools)
    elif name == "cancel_claims":
        checks = 3 * 16
        sizes = []
        _, ctx, tool = tools[0]
        for n, claims, repeat in [
            (0, 1, 4000),
            (1, 1, 1500),
            (12, 4, 600),
            (384, 8, 90),
            (6144, 32, 4),
            (65536, 1, 1),
            (65536, 256, 1),
            (65536, 192, 1),
        ]:
            key = f"{n}-{claims}"
            path = run.work / (key + ".sqlite")
            ctx.run(tool, "seed", path, str(n), str(claims))
            sizes.append((key, ("read", path, str(repeat))))
    elif name == "runtime_history":
        checks = 16 * 12
        sizes = []
        _, ctx, tool = tools[0]
        for n, width, repeat in [
            (0, 16, 1500),
            (1, 16, 1500),
            (10, 16, 500),
            (2048, 16, 8),
            (65536, 16, 1),
            (262144, 16, 1),
            (2048, 8192, 1),
        ]:
            key = f"{n}-{width}"
            path = run.work / (key + ".sqlite")
            ctx.run(tool, "seed", path, str(n), str(width))
            for seq in [0, n] if n in (65536, 2048) else [0]:
                sizes.append((f"{key}-{seq}", ("read", path, str(seq), str(repeat))))
    elif name == "harvest_ledger":
        checks = 24
        sizes = []
        _, ctx, tool = tools[0]
        for mode in ("claim", "api"):
            for n, kind in [
                (0, "balanced"),
                (16, "balanced"),
                (4096, "ties"),
                (16384, "balanced"),
                (131072, "pending"),
                (131072, "balanced"),
            ]:
                key = f"{mode}-{n}-{kind}"
                path = run.work / (key + ".sqlite")
                ctx.run(tool, "seed", path, mode, str(n), kind)
                sizes.append((key, ("read", path, mode)))
    elif name == "dispatch_inputs":
        checks = (48 + 72) * 3 + 72 + 128 * 2
        sizes = (
            (f"{source}-{n}-{mode}", (source, str(n), mode))
            for source in ("ledger", "reservation")
            for mode in ("read", "valid")
            for n in (0, 40, 4096, 32768)
        )
    elif name == "claim_definitions":
        checks = 32
        sizes = []
        _, ctx, tool = tools[0]
        for mode in ["tiny", "plan", "spec"]:
            for length in [0] if mode == "tiny" else [1024, 65536, 1048576, 8388608]:
                key = f"{mode}-{length}"
                path = run.work / (key + ".sqlite")
                ctx.run(tool, "seed", path, mode, str(length))
                sizes.append((key, ("read", path, "30" if length < 1048576 else "3")))
    elif name == "digest_text":
        checks = 64 * (128 + 6 + 4)
        sizes = (
            (mode, (mode,)) for mode in ["read", "write", "escaped", "first", "last"]
        )
    elif name == "report_gates":
        checks = 42 * 12
        sizes = (
            ("-".join(map(str, args)), tuple(map(str, args)))
            for args in [
                (30, 3, 30, 0, "all"),
                (240, 3, 1920, 0, "all"),
                (3000, 1, 6000, 0, "all"),
                (8000, 80, 16000, 0, "all"),
                (2048, 1, 4096, 2048, "all"),
                (3000, 1, 6000, 0, "results"),
                (2048, 1, 4096, 2048, "results"),
            ]
        )
    elif name == "job_inputs":
        checks = 2048
        sizes = (
            (f"{mode}-{n}", (mode, str(n), str(reps)))
            for mode, n, reps in [
                ("same", 1, 2000),
                ("same", 16, 500),
                ("same", 4096, 6),
                ("same", 32768, 1),
                ("unique", 16, 500),
                ("unique", 4096, 6),
                ("groups", 4096, 6),
                ("nested", 4096, 6),
                ("wide", 1024, 3),
            ]
        )
    elif name == "provider_history":
        checks = 19 * 14 + (13 + 7) * 3
        sizes = []
        _, ctx, tool = tools[0]
        for n, providers, width, repeat in [
            (0, 1, 12, 1200),
            (8, 2, 12, 500),
            (4096, 2, 12, 6),
            (65536, 2, 12, 1),
            (8192, 8192, 12, 2),
            (2048, 2, 8192, 1),
        ]:
            key = f"{n}-{providers}-{width}"
            path = run.work / (key + ".sqlite")
            ctx.run(tool, "seed", path, str(n), str(providers), str(width))
            for mode in ("ids", "records", "usage", "month", "border"):
                sizes.append((f"{mode}-{key}", (mode, path, str(repeat))))
    elif name == "trial_usage":
        checks = 4000
        sizes = (
            (str(n), (str(n), str(it)))
            for n, it in [
                (0, 1000),
                (1, 750),
                (8, 500),
                (128, 100),
                (4096, 4),
                (32768, 1),
            ]
        )
    elif name == "evidence_selection":
        checks = 64
        sizes = []
        _, ctx, tool = tools[0]
        for count, width, reps in [
            (0, 0, 60),
            (8, 10, 30),
            (2048, 10, 3),
            (16384, 10, 1),
            (65536, 10, 1),
            (2048, 8192, 1),
        ]:
            key = f"{count}-{width}"
            path = run.work / (key + ".sqlite")
            ctx.run(tool, "seed", path, str(count), str(width))
            sizes.append((key, ("read", path, str(reps))))
    elif name == "subtree_budgets":
        checks = 2060
        sizes = (
            ("-".join(map(str, s[:4])), tuple(map(str, s)))
            for s in [
                (1, 1, 1, 0, 500),
                (1, 1, 8, 0, 500),
                (1, 1, 3, 4096, 7),
                (1, 3, 4, 256, 100),
                (4, 2, 3, 64, 120),
                (16, 2, 4, 0, 30),
                (32, 3, 5, 80, 8),
                (128, 3, 5, 0, 2),
                (512, 2, 4, 0, 1),
                (1024, 2, 4, 0, 1),
                (256, 1, 8, 3840, 1),
            ]
        )
    else:
        checks = 2048
        sizes = (
            (f"{n}-{m}", (str(n), str(m), str(reps)))
            for n, m, reps in [
                (4, 0, 500),
                (16, 16, 500),
                (128, 0, 250),
                (128, 128, 150),
                (2048, 0, 40),
                (2048, 2, 25),
                (2048, 2048, 10),
                (8192, 8192, 2),
                (16384, 16384, 1),
                (32768, 32768, 1),
            ]
        )
    a, b = (ctx.run(tool, *args) for _, ctx, tool in tools)
    check(
        len(a.text().splitlines()) == checks and digest(a.stdout) == digest(b.stdout),
        "測試輸出不相符或筆數有誤",
    )
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for key, params in sizes:
        expected = None
        for trial in range(4):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, *params)
                sha = digest(sample.stdout)
                if expected is None:
                    expected = sha
                check(
                    sample.stdout.stat().st_size > 0 and expected == sha,
                    "計時時輸出不符",
                )
                values = list(map(int, sample.stderr.read_text().split()))
                fields = (
                    ("ns", "cpu_ns")
                    if name
                    in (
                        "provider_history",
                        "trial_usage",
                        "job_inputs",
                        "evidence_selection",
                        "digest_text",
                        "report_gates",
                        "claim_definitions",
                        "harvest_ledger",
                        "dispatch_inputs",
                        "cancel_claims",
                        "runtime_history",
                    )
                    else ("ns",)
                )
                check(len(values) == len(fields) and min(values) > 0, "計時欄位不符")
                rows.append(
                    {
                        "workload": key,
                        "round": trial + 1,
                        "version": label,
                        **dict(zip(fields, values)),
                        "sha256": sha,
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "checks": checks,
        "sha256": digest(a.stdout),
        **record(run, rows),
    }
