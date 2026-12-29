"""核對試跑和對照樣本如何依模型、profile 與包絡列歸屬。"""

import os

from .build import PROBES, compile_probe
from .compare import baseline
from .domain import extract, functions
from .process import Run, check
from .timings import record


def source(ctx: Run) -> str:
    return (
        (ctx.root / "crates/thala-daemon/src/cli_m5/trial_envelope.rs")
        .read_text()
        .replace("pub(super) fn ", "fn ")
    )


def harness(ctx: Run) -> str:
    return functions(
        (ctx.root / "crates/thala-daemon/src/cli_m5/mod.rs").read_text(), "harness_name"
    )


def envelope(run: Run, before: Run):
    old, new = source(before), source(run)
    fixture = extract(
        new,
        r"^    fn record\(harness: &str, model: &str\).*?^    fn row\(.*?^    \}$",
        "試跑紀錄",
    )
    return "\n".join(
        (
            fixture,
            harness(run),
            functions(old, "usage_records_for harness_tag claude_basis_rate").replace(
                "fn claude_basis_rate(", "fn old_rate("
            ),
            extract(
                new, r"^type EnvelopeKey[^\n]*\n^type EnvelopeUsage[^\n]*", "包絡列索引"
            ),
            functions(
                new, "envelope_key index_trial_usage row_usage claude_basis_rate"
            ).replace("fn claude_basis_rate(", "fn new_rate("),
        )
    )


def control(run: Run, before: Run):
    old, new = source(before), source(run)
    fixture = (run.root / "crates/thala-daemon/tests/m5_trial_gate.rs").read_text()
    freeze = (
        run.root / "crates/thala-domain/tests/fixtures/m5/f10-legacy-freeze.json"
    ).read_text()
    parts = [
        'const FREEZE:&str=r###"' + freeze + '"###;',
        functions(fixture, "control_sample"),
        extract(new, r"^struct EnvelopeRowUsage \{.*?^\}$", "包絡列"),
        harness(run),
    ]
    for label, text in (("old", old), ("new", new)):
        parts.append("mod " + label + " {use super::*;")
        names = "condition_label trial_units claude_basis_rate paired_reserve_units reservation_units control_units format_status claude_model_units"
        if label == "new":
            parts.append(
                extract(
                    text,
                    r"^#\[derive\(Clone\)\]\nstruct ControlUsage<'a> \{.*?^\}$",
                    "對照用量",
                )
            )
            parts.append(
                "#[derive(Default)]\n"
                + extract(text, r"^struct ControlTotals<'a> \{.*?^\}$", "對照加總")
            )
            names += " control_usage control_row_lookup control_by_row"
        else:
            names += " validate_control_samples estimate_control_samples expand_control_reviews control_used_for row_matches_sample harness_tag"
        parts.extend(
            (
                functions(text, names),
                (PROBES / ("control_" + label + ".rs")).read_text(),
                "}",
            )
        )
    return "\n".join(parts)


def trial_rows(run: Run, name: str) -> dict:
    before, rev = baseline(run)
    if name == "control_usage":
        support = control(run, before)
        cases = [
            (1, 0, 0, 500000),
            (1, 1, 0, 200000),
            (4, 16, 128, 5000),
            (64, 4096, 0, 10),
            (256, 4096, 64, 5),
            (4, 32768, 2048, 1),
            (256, 65536, 0, 1),
            (2, 8192, 32768, 1),
        ]
    else:
        check(name == "envelope_usage", "未知的用量測試")
        support = envelope(run, before)
        cases = [
            (1, 0, 200000),
            (1, 1, 200000),
            (1, 50, 30000),
            (4, 128, 3000),
            (8, 256, 500),
            (16, 512, 100),
            (64, 4096, 2),
            (128, 4096, 1),
            (256, 4096, 1),
        ]
    tool = compile_probe(
        run, name, support=support + "\n" + (PROBES / "cpu.rs").read_text()
    )
    result = list(map(int, run.run(tool).text().split()))
    if name == "envelope_usage":
        check(result == [295, 3327, 934, 1444, 58524], "用量歸屬或費率比對不完整")
    else:
        check(
            result == [6000, 42215, 6],
            "對照樣本比對不完整",
        )
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for case in cases:
        expected = None
        args = tuple(map(str, case))
        for trial in range(4):
            for version in ("new", "old") if trial % 2 else ("old", "new"):
                sample = run.run("taskset", "-c", cpu, tool, version, *args)
                fields = sample.text().split()
                check(fields[:-2] == [version, *args], "量測參數不同")
                ns, total = map(int, fields[-2:])
                if expected is None:
                    expected = total
                check(ns > 0 and expected == total, "用量合計不符")
                rows.append(
                    {
                        "workload": "-".join(args[:-1]),
                        "iterations": case[-1],
                        "version": "baseline" if version == "old" else "candidate",
                        "round": trial + 1,
                        "ns": ns,
                        "clock": "thread_cpu",
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "checks": 6000,
        "coverage": result,
        "cpu": int(cpu),
        **record(run, rows),
    }
