"""以候選版的記錄型別，比對兩版稽核與外連報表的實際函式。"""

from __future__ import annotations

from .compare import baseline
from .domain import extract, functions, probe
from .process import Run, check


def source(run: Run, path: str) -> str:
    return (
        (run.root / "crates/thala-daemon/src/cli_m5" / path)
        .read_text()
        .replace("pub(super)", "pub(crate)")
    )


def record_type(src: str, name: str) -> str:
    return extract(src, r"^(?:pub(?:\(crate\))? )?struct " + name + r" \{.*?^\}$", name)


def member(src: str, name: str) -> str:
    return extract(src, r"^    (?:pub\(crate\) )?fn " + name + r"\(.*?^    \}$", name)


def receipts(ctx: Run) -> str:
    ops = source(ctx, "ops.rs")
    text = source(ctx, "report/audit.rs")
    return (
        functions(ops, "ops_action_hash receipt_verdicts_in_window").replace(
            "fn ops_action_hash(", "pub(super) fn ops_action_hash("
        )
        + "\n"
        + functions(text, "render_ops_text").replace(
            "crate::cli_m5::ops::IdleOp", "IdleOp"
        )
    )


def routes(ctx: Run) -> str:
    end = source(ctx, "report/finalize.rs")
    draft = source(ctx, "report/evidence_draft.rs")
    bits = functions(draft, "latest_per_route overlap_combination")
    return (
        functions(end, "concurrent_routes")
        + "\n"
        + bits.replace("\nfn ", "\npub(super) fn ").replace(
            "fn latest_per_route(", "pub(super) fn latest_per_route("
        )
    )


def shared_routes(ctx: Run) -> str:
    end = source(ctx, "report/finalize.rs")
    windows = extract(end, r"^impl CertifiedWindows \{.*?^\}$", "CertifiedWindows")
    return "\n".join(
        [
            "#[derive(Clone, Debug, PartialEq, Eq)]",
            record_type(end, "RouteIsolationEvidence"),
            record_type(end, "CertifiedWindow"),
            record_type(end, "CertifiedWindows"),
            "impl CertifiedWindows {",
            *(member(windows, n) for n in ("new", "without_time_limit", "covers")),
            "}",
            functions(end, "route_key overlap_in_certified_window isolated_overlap"),
        ]
    )


def evidence(run: Run, name: str) -> dict:
    before, rev = baseline(run)
    if name == "receipts":
        code = receipts
        ops = source(run, "ops.rs")
        parts = [
            "#[derive(Debug, Clone, PartialEq, Eq)]",
            record_type(ops, "ReceiptAuditView"),
            "#[derive(Clone)]",
            record_type(ops, "IdleOp"),
            member(ops, "exit_action"),
            member(ops, "exit_receipt"),
        ]
    else:
        check(name == "routes", "未知的報表比較")
        code = routes
        end = source(run, "report/finalize.rs")
        common = shared_routes(run)
        check(common == shared_routes(before), "認證視窗的共用函式不同")
        parts = [
            common,
            "impl CertifiedWindows {",
            member(end, "intersects"),
            "}",
            "impl RouteIsolationEvidence {",
            member(end, "matches_route"),
            "}",
            member(end, "route"),
        ]
    for label, ctx in (("old", before), ("new", run)):
        parts += ["mod " + label + " { use super::*;", code(ctx), "}"]
    return {"baseline": rev, **probe(run, name, "\n".join(parts), clock="thread_cpu")}
