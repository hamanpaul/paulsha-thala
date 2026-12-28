"""直接從待測樹取出私有函式，用小規模參考算法核對行為後才量測。"""

from __future__ import annotations

import hashlib
import re

from .build import PROBES, compile_probe
from .compare import baseline
from .process import Run, check

FUNCTIONS = {
    "selector_reviews": {"next_step": "id_lookup has_selector_review"},
    "child_outputs": {
        "next_step": "job_lookup jobs_by_reference candidates_by_id",
        "child_claim": "child_output_integrated child_output_lookup",
    },
    "candidate_sources": {
        "next_step": (
            "candidate_selections selected_current_candidate candidates_by_id id_lookup "
            "latest_current_selection candidate_order candidates_current_for_facts "
            "current_candidates_unordered current_source_for candidate_descendants"
        )
    },
    "dispatch_balance": {
        "next_step": "stage_budget_filter stage_dispatch_balance",
        "budget": "apply_amount balance_for_entries",
    },
    "running_jobs": {"next_step": "running_job_for_stage"},
}


def functions(source: str, names: str) -> str:
    pieces = []
    for name in names.split():
        # 只接受 rustfmt 排版的頂層函式。若改了名稱或移入模組，要求更新這組量測。
        matches = re.findall(
            r"^(?:pub(?:\(crate\))? )?fn " + re.escape(name) + r"\b[^\n]*\n.*?^\}$",
            source,
            re.MULTILINE | re.DOTALL,
        )
        check(len(matches) == 1, f"缺少唯一的待測函式 {name}")
        check(
            not re.search(r"\n(?:pub(?:\(crate\))? )?fn ", matches[0]),
            "待測函式格式已改變",
        )
        pieces.append(matches[0])
    return "\n".join(pieces)


def domain(run: Run, name: str) -> dict:
    check(name in FUNCTIONS, "沒有這組領域量測")
    folder = run.root / "crates/thala-domain/src"
    code = "\n".join(
        functions((folder / (module + ".rs")).read_text(), names)
        for module, names in FUNCTIONS[name].items()
    )
    # 從不同模組擷取的私有函式在量測時位於同一層。
    code = code.replace("crate::next_step::", "").replace("crate::", "thala_domain::")
    return probe(
        run, name, code, clock="wall" if name == "running_jobs" else "thread_cpu"
    )


def probe(run: Run, name: str, code: str, *, clock: str) -> dict:
    if clock == "thread_cpu":
        code += "\n" + (PROBES / "cpu.rs").read_text()
    tool = compile_probe(run, name, support=code)
    sample = run.run(tool, cwd=run.work)
    count, *lines = sample.text().splitlines()
    workloads = {}
    for line in lines:
        key, a, b = line.split()
        check(key not in workloads and min(int(a), int(b)) >= 0, "計時記錄重複或無效")
        workloads[key] = {"reference_ns": int(a), "candidate_ns": int(b)}
    return {
        **sample.metrics(),
        "checks": int(count),
        "workloads": len(workloads),
        "samples": workloads,
        "clock": clock,
        "source_sha256": hashlib.sha256(code.encode()).hexdigest(),
    }


def daemon_support(run: Run, name: str, ref: bool) -> str:
    root = run.root / "crates/thala-daemon/src"
    if name == "provider_throttle":
        src = (root / "harvest/throttle.rs").read_text()
        attrs = ["const THROTTLE_CLOCK_SKEW_SECS"]
        names = "throttle_observed_by derive_throttle_state"
        if not ref:
            names += " derive_sorted_throttle_state"
    else:
        src = (root / "trial_sampler.rs").read_text()
        attrs = [
            "const CONNECTION_NAME_LEAD_MS",
            "const CONNECTION_NAME_LOOKBACK_MS",
            "type NameEvidence",
        ]
        names = "named_event join_connection_names"
    lines = []
    for prefix in attrs:
        found = re.findall("^" + prefix + r"\b[^\n]+;$", src, re.MULTILINE)
        check(len(found) == 1, f"找不到唯一的 {prefix}")
        lines.append(found[0])
    defs = functions(src, names).replace(
        "\nfn join_connection_names(", "\npub(super) fn join_connection_names("
    )
    module = "original" if ref else "candidate"
    return (
        "mod " + module + " {\nuse super::*;\n" + "\n".join(lines) + "\n" + defs + "\n}"
    )


def daemon_pair(run: Run, name: str) -> dict:
    check(name in {"provider_throttle", "connection_names"}, "沒有這組 daemon 量測")
    before, rev = baseline(run)
    code = daemon_support(before, name, True) + "\n" + daemon_support(run, name, False)
    return {
        "baseline": rev,
        **probe(
            run,
            name,
            code,
            clock="wall" if name == "provider_throttle" else "thread_cpu",
        ),
    }
