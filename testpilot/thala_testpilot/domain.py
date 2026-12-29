"""直接從待測樹取出私有函式，用小規模參考算法核對行為後才量測。"""

from __future__ import annotations

import hashlib
import os
import re

from .build import PROBES, compile_probe
from .compare import baseline
from .measure import create_snapshots
from .process import Run, check
from .timings import record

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
    "job_lookup": {"next_step": "job_lookup jobs_by_reference"},
    "candidate_stage": {"next_step": "candidate_stage_lookup id_lookup"},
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
    if name == "stable_order":
        return probe(run, name, "", clock="thread_cpu")
    if name == "json_input":
        code = "\n".join(
            f'const {key}:&str=include_str!(r#"{run.root / path}"#);'
            for key, path in (
                ("PLAN", "crates/thala-testkit/plans/development_m2.json"),
                (
                    "WORKFLOW",
                    "crates/thala-domain/tests/fixtures/workflow/development.json",
                ),
            )
        )
        return probe(run, name, code, clock="thread_cpu")
    if name == "doctor_merge":
        source = (run.root / "crates/thala-daemon/src/bin/thala-daemon.rs").read_text()
        return probe(
            run, name, functions(source, "merge_store_doctor_entries"), clock="wall"
        )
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


def throttle_functions(src: str) -> str:
    names = "throttle_observed_by derive_throttle_state"
    if "fn derive_sorted_throttle_state(" in src:
        names += " derive_sorted_throttle_state"
    return names


def daemon_support(run: Run, name: str, ref: bool) -> str:
    root = run.root / "crates/thala-daemon/src"
    if name == "provider_throttle":
        src = (root / "harvest/throttle.rs").read_text()
        attrs = ["const THROTTLE_CLOCK_SKEW_SECS"]
        names = throttle_functions(src)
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
    if name == "provider_throttle":
        # 兩端都能是已支援迭代器的版本，只有接受切片的舊介面才需複製。
        if "events_for_provider: &[ProviderThrottleRecord]" in defs:
            adapter = functions(
                (PROBES / "provider_states.rs").read_text(), "derive_from_slice"
            )
            defs += "\npub(crate) " + adapter.replace(
                "fn derive_from_slice", "fn derive"
            )
        else:
            defs += "\npub(crate) use derive_throttle_state as derive;"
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


def extract(source: str, pattern: str, label: str) -> str:
    matches = re.findall(pattern, source, re.MULTILINE | re.DOTALL)
    check(len(matches) == 1, f"缺少唯一的 {label}")
    return matches[0]


def review_order(run: Run) -> str:
    src = (run.root / "crates/thala-domain/src/next_step.rs").read_text()
    names = "evidence_order latest_evidence_by_identity"
    if "fn evidence_order_sequence_complete(" in src:
        names += " evidence_order_sequence_complete"
        start = r"let use_evidence_seq = evidence_order_sequence_complete\(facts, &seen_evidence\);"
    else:
        start = r"if applicable.len\(\) == seen_evidence.len\(\) \{"
    sort = extract(
        src,
        rf"^        {start}.*?(?=^        for evidence in seen_evidence \{{)",
        "審查 evidence 排序",
    )
    if "evidence_order_sequence_complete" in names:
        # 早期實作在排序後才逐筆排除已納入的審查。只取該分支的篩選條件。
        skip = extract(
            src,
            r"^                if (!applicable\s+\.iter\(\)\s+\.any\(\|applicable\| applicable.id == evidence.id\))\s+\{",
            "審查 ID 比對",
        )
        sort += "\nseen_evidence.retain(|evidence| " + skip + ");"
    return (
        functions(src, names)
        + """
    pub(super) fn diagnostics<'a>(
      facts: &'a ClaimFacts, mut seen_evidence: Vec<&'a Evidence>, applicable: &[&'a Evidence]
    ) -> Vec<&'a Evidence>{
    """
        + sort
        + "\nseen_evidence\n}"
    )


def sample_windows(run: Run) -> str:
    src = (run.root / "crates/thala-daemon/src/trial_sampler.rs").read_text()
    period = extract(src, r"^const SAMPLE_PERIOD_MS:[^\n]+;$", "取樣間隔")
    names = "sample_matches"
    if "fn sample_matches_at(" in src:
        names += " sample_matches_at"
    matches = functions(src, names).replace(
        "fn sample_matches(", "pub(super) fn sample_matches("
    )
    index = extract(
        src, r"^struct SampleIndex<'a>.*?^impl<'a> SampleIndex<'a> \{.*?^\}", "樣本索引"
    )
    order = ""
    if "EventOrder" in index:
        order = extract(
            src,
            r"^#\[derive\([^\n]+\)\]\nenum EventOrder \{.*?^impl EventOrder \{.*?^\}",
            "事件順序",
        )
    return "\n".join(
        [
            period,
            matches,
            order,
            "pub(super) "
            + index.replace("    fn new(", "    pub(super) fn new(").replace(
                "    fn matching<", "    pub(super) fn matching<"
            ),
        ]
    )


def pending_ready(run: Run) -> str:
    src = (run.root / "crates/thala-domain/src/job.rs").read_text()
    code = "use thala_domain::{job::*,ids::StageId};use std::collections::{BTreeMap,BTreeSet};\n"
    names = "reconcile_pending_ready ready_action_same_binding"
    if "fn ready_actions_by_stage(" in src:
        code += extract(src, r"^struct ReadyActions<.*?^\}$", "ReadyActions") + "\n"
        names += " ready_actions_by_stage"
    else:
        names += " duplicate_ready_stage_conflicts deduplicate_ready_actions"
    return code + functions(src, names)


def order_pair(run: Run, name: str) -> dict:
    sources = {
        "sample_windows": sample_windows,
        "review_order": review_order,
        "pending_ready": pending_ready,
    }
    check(name in sources, "未知的順序比對")
    before, rev = baseline(run)
    code = "\n".join(
        "mod " + key + " {\nuse super::*;\n" + sources[name](ctx) + "\n}"
        for key, ctx in (("original", before), ("candidate", run))
    )
    return {"baseline": rev, **probe(run, name, code, clock="thread_cpu")}


def snapshot_encoding(run: Run) -> dict:
    src = (run.root / "crates/thala-domain/src/snapshot.rs").read_text()
    fields = extract(src, r"^macro_rules! sorted_fields \{.*?^\}", "snapshot 欄位順序")
    method = extract(
        src, r"^    fn append_canonical\(&self,.*?^    \}", "snapshot 編碼"
    )
    support = (
        fields
        + "\n"
        + functions(src, "append_array append_model append_quota append_discovery")
        + "\nimpl Canonical for SnapshotBody {\n"
        + method
        + "\n}"
    )
    db = run.work / "data.db"
    create_snapshots(run, compile_probe(run, "snapshots"), db, "30000")
    tool = compile_probe(run, "snapshot_encoding", support=support)
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    checks = 0
    rounds = 8
    for kind, count in (("quota", 24000), ("agent_capability", 6000)):
        trial = run.run("taskset", "-c", cpu, tool, db, kind, str(rounds))
        status = trial.stderr.read_text().split()
        check(
            status[:3] == ["checked", kind, str(count)]
            and len(status) == 4
            and int(status[-1]) > 0,
            "未核對全部 snapshot",
        )
        checks += count
        for idx, line in enumerate(trial.text().splitlines()):
            label, seq, mode, ns = line.split()
            current, offset = divmod(idx, 4)
            variant = (current + offset) % 4
            check(
                (label, int(seq), int(mode)) == (kind, current, variant)
                and int(ns) > 0,
                "編碼計時順序不同",
            )
            rows.append(
                {
                    "workload": kind + ("-reuse" if variant >= 2 else "-fresh"),
                    "version": "candidate" if variant % 2 else "baseline",
                    "round": current + 1,
                    "ns": int(ns),
                    "bytes": int(status[3]),
                }
            )
        check(len(trial.text().splitlines()) == rounds * 4, "編碼計時輪數不足")
    return {
        "cpu": int(cpu),
        "checks": checks,
        "source_sha256": hashlib.sha256(support.encode()).hexdigest(),
        **record(run, rows),
    }


def next_steps(run: Run, name: str) -> dict:
    check(
        name in ("candidate_references", "finding_order", "child_names"),
        "沒有這組下一步量測",
    )
    before, rev = baseline(run)
    modules = []
    for label, ctx in (("old", before), ("new", run)):
        text = (ctx.root / "crates/thala-domain/src/next_step.rs").read_text()
        if name == "child_names":
            code = functions(
                text, "builder_stage integrator_stage spawned_integrator_child_names"
            ).replace(
                "fn spawned_integrator_child_names(",
                "pub(super) fn spawned_integrator_child_names(",
            )
        elif name == "candidate_references":
            names = "candidate_ref_producers"
            if "fn candidates_without_ref(" in text:
                names += " candidates_without_ref id_lookup"
                missing = extract(
                    text,
                    r"^        && (candidates_without_ref\(facts\)\.next\(\).is_some\(\));$",
                    "未建立的 candidate ref",
                )
            else:
                missing = extract(
                    text,
                    r"^        && (facts\.candidates\.iter\(\).any\(\|candidate\| \{\n            candidate\.accepted\.is_some\(\).*?^        \}\));$",
                    "未建立的 candidate ref",
                )
            code = functions(text, names).replace(
                "fn candidate_ref_producers(", "pub(super) fn candidate_ref_producers("
            )
            code += "\npub(super) fn missing(facts:&ClaimFacts)->bool{" + missing + "}"
        else:
            names = "evidence_dispositions first_spec_issue_finding "
            names += (
                "effective_findings"
                if "fn effective_findings" in text
                else "effective_finding_disposition"
            )
            code = functions(text, names).replace(
                "fn evidence_dispositions(", "pub(super) fn evidence_dispositions("
            )
        modules += [
            "mod " + label + " { use super::*;",
            code.replace("crate::", "thala_domain::"),
            "}",
        ]
    return {"baseline": rev, **probe(run, name, "\n".join(modules), clock="thread_cpu")}
