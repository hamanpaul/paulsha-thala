"""直接從待測樹取出私有函式，用小規模參考算法核對行為後才量測。"""

from __future__ import annotations

import hashlib
import re

from .build import PROBES, compile_probe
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
    if name != "running_jobs":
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
        "clock": "wall" if name == "running_jobs" else "thread_cpu",
        "source_sha256": hashlib.sha256(code.encode()).hexdigest(),
    }
