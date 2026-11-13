#!/usr/bin/env python3
"""T0-06 evidence inputs and product finalization for a caller-owned T0 run.

The journey owner must first complete J2, real host/CLI J13, J14 and the workload.
This module does not replace those steps, manufacture job results or RC results,
or write UID/egress summaries. R5 observations are always marked as simulated.
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path
import re
import subprocess
from datetime import datetime, timezone

SOURCE = "t0-simulated-external-evidence-not-t1-t2"
OWNER_EMAIL = "t0-owner@example.invalid"
FINAL_FILES = frozenset({"report.json", "report.md", "follow-up-issues.json", "manifest.json"})


class EvidenceError(RuntimeError):
    """Evidence is incomplete or does not belong to the caller's run."""


def json_bytes(value: object) -> bytes:
    return (json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode()


def control_files(freeze: dict, issues: list[dict], report: dict, *, image_id: str) -> dict[str, bytes]:
    """Explicitly simulated direct-subagent events; the product reparses usage and digest."""
    registered = {(row["issue"]["repo"], row["issue"]["issue"]) for row in issues}
    files = {}
    for item in report["items"]:
        pair = item["item"]
        key = (pair["repo"], pair["issue"])
        if key not in registered or pair["repo"] != freeze["target_repo"]:
            raise EvidenceError("control pair is outside the frozen registry")
        name = pair["repo"].replace("/", "#") + "#" + pair["issue"]
        if not re.fullmatch(r"[A-Za-z0-9._#-]+", name):
            raise EvidenceError("unsafe control pair filename")
        raw = (json.dumps({"type": "system", "subtype": "init", "model": "claude-haiku-5-5"}) + "\n"
               + json.dumps({"type": "result", "num_turns": 1, "usage": {
                   "input_tokens": 19, "output_tokens": 7,
                   "cache_read_input_tokens": 11, "cache_creation_input_tokens": 5}}) + "\n").encode()
        sample = {
            "pair": pair, "control_issue": 801, "arm": "direct_subagent",
            "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},
            "reviewer": {"harness": "claude", "model": "claude-sonnet-5-5"},
            "usage_source": "harness_events", "raw_usage_digest": hashlib.sha256(raw).hexdigest(),
            "size_bucket": "small", "harness_version": SOURCE, "image_id": image_id,
            "base_commit": freeze["base_commit"], "started_unix": 100, "finished_unix": 190,
            "input_tokens": 19, "output_tokens": 7, "cache_read_tokens": 11,
            "cache_write_tokens": 5, "requests": 1, "first_review_passed": True,
            "mergeable": True, "integration_gate_passed": True, "scratch_merged": True,
            "regression_found": False, "rework_rounds": 0, "interventions": 0,
            "load_avg_start_milli": 0, "notes": SOURCE + "; simulated control arm only",
        }
        files[f"control-group/{name}.json"] = json_bytes(sample)
        files[f"control-group/raw/{name}.direct-subagent.jsonl"] = raw
    if not files:
        raise EvidenceError("control evidence requires actual cohort report items")
    return files


def lane_signoffs(base: list[dict], report: dict) -> list[dict]:
    """Fixture-owner signoffs bind the actual lane IDs returned by the product."""
    records = [dict(row) for row in base]
    for lane, _ in report["lanes"]:
        record = {"signoff_id": lane["signoff"], "subject": "lane_open",
                  "subject_ref": lane["lane_id"], "note": SOURCE,
                  "signed_date": "2026-11-13"}
        matching = [row for row in records if row["signoff_id"] == record["signoff_id"]]
        if len(matching) > 1:
            raise EvidenceError("a signoff ID is duplicated in the fixture")
        if matching and matching[0] != record:
            existing = matching[0]
            scenario = re.fullmatch(r"so-t0-fake-(inj-\d{2})", record["signoff_id"])
            scenario_ref = scenario.group(1).upper() if scenario else None
            is_fixture_scenario = (
                scenario_ref is not None
                and existing.get("subject") == "lane_open"
                and existing.get("subject_ref") == scenario_ref
                and "T0 fake 彩排素材，非 T1/T2 實證" in existing.get("note", "")
                and f"故障注入 {scenario_ref}" in existing.get("note", "")
                and existing.get("signed_date") == record["signed_date"]
            )
            already_bound = (
                existing.get("subject") == "lane_open"
                and existing.get("subject_ref") == record["subject_ref"]
                and existing.get("note", "").endswith("; T0 lane binding=" + record["subject_ref"])
            )
            if is_fixture_scenario:
                existing["subject_ref"] = record["subject_ref"]
                existing["note"] += "; T0 lane binding=" + record["subject_ref"]
            elif not already_bound:
                raise EvidenceError("a signoff ID is already bound to another fixture subject")
        elif not matching:
            records.append(record)
    return records


def require_run(adapter) -> None:
    runtime = adapter.runtime
    if runtime.name != f"thala-m5-t0-{runtime.run_id}-runtime":
        raise EvidenceError("only the caller's exact T0 runtime is accepted")
    adapter._verify()


def configure_fixture_owner(adapter) -> None:
    """Before J2 starts the fixture daemon, select the explicitly simulated owner identity."""
    require_run(adapter)
    runtime = adapter.runtime
    if not adapter._scenario_ready:
        raise EvidenceError("install the adapter scenario before configuring evidence")
    configs = []
    for path in (runtime.config_dir / "daemon.json", adapter._fixture_config_file):
        if path.is_symlink() or not path.resolve().is_relative_to(runtime.run_root.resolve()):
            raise EvidenceError("fixture config is outside the current run")
        config = json.loads(path.read_bytes())
        config["owner_git_identities"] = [OWNER_EMAIL]
        configs.append((path, config))
    for path, config in configs:
        path.write_bytes(json_bytes(config))


def require_shadow_converged(report: dict) -> None:
    """Consume actual worker results; never synthesize shadow outcomes to clear blocker (v)."""
    rows = report.get("shadow")
    if not isinstance(rows, list) or not rows:
        raise EvidenceError("product shadow audit is missing")
    if any(not isinstance(row, dict) or type(row.get("pending_results")) is not int
           or row["pending_results"] != 0 for row in rows):
        raise EvidenceError("product shadow results have not converged")


def exec_fixture(adapter, command: str, *, binary: str, input_value=None) -> dict:
    """The fixture validates the inspected /state mount independently inside the container."""
    if command not in {"evidence-material", "seed-evidence"}:
        raise EvidenceError("unsupported evidence fixture command")
    require_run(adapter)
    runtime = adapter.runtime
    record = runtime.inspect()
    sources = [mount["Source"] for mount in record["Mounts"]
               if mount.get("Destination") == "/state" and mount.get("Type") == "volume"
               and mount.get("Name") == runtime.volumes["state"]]
    if len(sources) != 1:
        raise EvidenceError("state mount does not match the registered T0 volume")
    output = adapter._docker("exec", "-i", "--user", "thala-core", runtime.name,
                             binary, command, "--db", "/state/state.db",
                             "--state-mountpoint", sources[0],
                             input_bytes=None if input_value is None else json_bytes(input_value))
    value = json.loads(output)
    if value.get("source") != SOURCE:
        raise EvidenceError("fixture response lacks the simulated source marker")
    return value


def classify_approval_ops(adapter) -> list[dict]:
    """R26/R27: classify only the workload's actual approvals via the product CLI.

    Unknown commands remain blockers. Never edit the private ops chain or synthesize
    a Clean summary. Signoffs are explicitly simulated and committed by prepare_checkout.
    """
    require_run(adapter)
    runtime = adapter.runtime
    before = adapter.cli("intervene", "unclassified")
    (runtime.run_root / "unclassified-before.txt").write_text(before)
    ops = runtime.host_root / "audit/ops.jsonl"
    if ops.is_symlink() or not ops.is_file():
        raise EvidenceError("private host ops evidence is missing")
    actions = {row["op_id"]: row for row in map(json.loads, ops.read_text().splitlines())}
    pending = [line.split("\t")[0].strip() for line in before.splitlines() if "\tcandidates=" in line]
    records = []
    for op_id in pending:
        action = actions.get(op_id, {})
        if (action.get("command") != "exec decide"
                or action.get("claim") not in {"m5-t0-cohort-1", "m5-t0-cohort-2",
                                               "m5-t0-cohort-3", "m5-t0-coverage"}
                or set(action.get("flag_names", [])) != {"--claim", "--question", "--answer"}):
            raise EvidenceError("unclassified op is not a T0 workload approval: " + op_id)
        signoff = "so-t0-approval-" + op_id
        response = adapter.cli("intervene", "unclassified", "--classify", op_id,
                               "--as", "final_approval", "--signoff", signoff,
                               "--reason", SOURCE + "; workload final approval")
        with (runtime.run_root / "approval-classification.jsonl").open("a") as stream:
            stream.write(json.dumps({"op_id": op_id, "source": SOURCE, "response": response}) + "\n")
        records.append({"signoff_id": signoff, "subject": "not_counted_classification",
                        "subject_ref": op_id, "note": SOURCE + "; workload final approval",
                        "signed_date": datetime.now(timezone.utc).strftime("%Y-%m-%d")})
    after = adapter.cli("intervene", "unclassified")
    (runtime.run_root / "unclassified-after.txt").write_text(after)
    if "未分類的營運動作：無" not in after or "\tcandidates=" in after:
        raise EvidenceError("formal classification left unresolved ops")
    return records


def prepare_checkout(adapter, report: dict, *, raw: dict, approval_signoffs=()) -> Path:
    """Create a fresh evidence branch from the frozen base, with a fixture-owner commit.

    Returns the host checkout. Caller must configure OWNER_EMAIL as the isolated runtime's
    owner identity before reporting. It is never substituted for a real owner's signature.
    """
    require_run(adapter)
    runtime = adapter.runtime
    if raw.get("source") != SOURCE:
        raise EvidenceError("external material must retain its simulated source marker")
    bundle = runtime.config_dir / "m5-exit"
    freeze = json.loads((bundle / "freeze.json").read_bytes())
    if raw.get("freeze") != freeze["freeze_digest"] or report.get("freeze") != freeze["freeze_digest"]:
        raise EvidenceError("evidence, report and freeze disagree")
    issues = json.loads((bundle / "issues.json").read_bytes())
    base_signoffs = json.loads((bundle / "signoffs.json").read_bytes())
    files = {name: (bundle / name).read_bytes() for name in ("freeze.json", "price-table.json", "issues.json")}
    files.update(control_files(freeze, issues, report, image_id=runtime.image_id))
    files["signoffs.json"] = json_bytes(lane_signoffs(base_signoffs + list(approval_signoffs), report))
    files["t0-external-material.json"] = json_bytes(raw)
    files["egress/t0-simulated.jsonl"] = b"".join(json_bytes(event).replace(b"\n", b"") + b"\n"
                                                          for event in raw["host_events"])
    files["t0-provenance.json"] = json_bytes({"source": SOURCE, "run_id": runtime.run_id,
                                            "image_id": runtime.image_id, "source_tree": runtime.source_tree})
    checkout = runtime.run_root / "evidence-checkout"
    if checkout.exists():
        raise EvidenceError("refusing to overwrite an evidence checkout")
    env = dict(runtime.docker_env, **runtime.temporary_environment(), GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL="/dev/null", GIT_AUTHOR_NAME="T0 simulated owner",
               GIT_COMMITTER_NAME="T0 simulated owner", GIT_AUTHOR_EMAIL=OWNER_EMAIL,
               GIT_COMMITTER_EMAIL=OWNER_EMAIL)

    def git(*args: str) -> str:
        output = subprocess.run(["git", *args], env=env, capture_output=True, text=True, timeout=120)
        if output.returncode:
            raise EvidenceError("isolated evidence Git operation failed: " + output.stderr[-800:])
        return output.stdout.strip()

    git("clone", "--no-hardlinks", "--no-checkout", str(runtime.run_root / "fixture-repo"), str(checkout))
    git("-C", str(checkout), "checkout", "-b", freeze["evidence_branch"], freeze["base_commit"])
    out = checkout / "docs" / "m5-exit"
    if out.exists():
        raise EvidenceError("frozen source already contains evidence output; refusing to replace it")
    for name, contents in files.items():
        path = out / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(contents)
    git("-C", str(checkout), "add", "docs/m5-exit")
    git("-C", str(checkout), "commit", "-m", "T0 simulated owner evidence; not T1/T2")
    return checkout


def verify_finalized(out: Path) -> dict:
    """Check the four formal output files and every manifest digest without rewriting bytes."""
    if not all((out / name).is_file() and not (out / name).is_symlink() for name in FINAL_FILES):
        raise EvidenceError("formal finalizer did not produce all four files")
    report = json.loads((out / "report.json").read_bytes())
    if report.get("finalizable") is not True or report.get("blockers") != []:
        raise EvidenceError("formal report is not finalizable")
    manifest = json.loads((out / "manifest.json").read_bytes())
    if not isinstance(manifest, dict) or not FINAL_FILES.difference({"manifest.json"}).issubset(manifest):
        raise EvidenceError("manifest omits formal output")
    actual = {path.relative_to(out).as_posix() for path in out.rglob("*")
              if path.is_file() and path != out / "manifest.json"}
    if set(manifest) != actual:
        raise EvidenceError("manifest does not cover exactly the evidence files")
    for name, digest in manifest.items():
        relative = Path(name)
        if relative.is_absolute() or ".." in relative.parts:
            raise EvidenceError("manifest path escapes evidence directory")
        path = out / relative
        if not path.is_file() or path.is_symlink() or not path.resolve().is_relative_to(out.resolve()):
            raise EvidenceError("manifest member is not a regular evidence file")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise EvidenceError("manifest digest mismatch: " + name)
    return {"files": sorted(FINAL_FILES), "manifest_entries": len(manifest), "finalizable": True}


def finalize_evidence(adapter, *, fixture_binary: str, rc_subset_dir: Path | None = None) -> dict:
    """Consume a settled workload and optional real T0-08 outputs, then invoke both product commands.

    The caller owns J13/J14/J20/J24 and resource cleanup. Missing routes, bypass violations,
    absent RC results and other blockers remain product REFUSED responses. No passing RC
    record is manufactured. Evidence is copied back even when the finalizer refuses.
    """
    require_run(adapter)
    runtime = adapter.runtime
    approval_signoffs = classify_approval_ops(adapter)
    raw = exec_fixture(adapter, "evidence-material", binary=fixture_binary)
    (runtime.run_root / "external-material.json").write_bytes(json_bytes(raw))
    seeded = exec_fixture(adapter, "seed-evidence", binary=fixture_binary, input_value=raw)
    (runtime.run_root / "external-material-seeded.json").write_bytes(json_bytes(seeded))
    if seeded.get("witness_findings") != []:
        raise EvidenceError("store mutation audit has findings after external observation import")
    output = adapter.cli("report", "--cohort", "--format", "json")
    start = output.find("{")
    if start < 0:
        raise EvidenceError("cohort report has no JSON payload")
    report, _ = json.JSONDecoder().raw_decode(output[start:])
    require_shadow_converged(report)
    checkout = prepare_checkout(adapter, report, raw=raw, approval_signoffs=approval_signoffs)
    out = checkout / "docs/m5-exit"
    if rc_subset_dir is not None:
        if rc_subset_dir.is_symlink() or not rc_subset_dir.resolve().is_relative_to(runtime.run_root.resolve()):
            raise EvidenceError("RC evidence must be explicitly staged inside this run")
        records = list(rc_subset_dir.glob("*.json"))
        if not records:
            raise EvidenceError("RC evidence directory has no result records")
        (out / "rc-subset").mkdir()
        for path in records:
            if path.is_symlink() or not path.is_file():
                raise EvidenceError("RC evidence must be regular files")
            value = json.loads(path.read_bytes())
            if (set(value) != {"build", "passed"} or type(value["passed"]) is not bool
                    or not re.fullmatch(r"[0-9a-f]{64}", value["build"])
                    or path.stem != value["build"]):
                raise EvidenceError("RC evidence does not match its build filename/schema")
            (out / "rc-subset" / path.name).write_bytes(path.read_bytes())
    # The host hook has already removed command values and maintains the private hash chain.
    # Preserve its current bytes as evidence; the formal report still reads the live private file.
    ops = runtime.host_root / "audit/ops.jsonl"
    if not ops.is_file() or ops.is_symlink():
        raise EvidenceError("private host ops evidence is missing")
    (out / "ops.jsonl").write_bytes(ops.read_bytes())
    container_checkout = "/claim/m5-t0/evidence-checkout"
    container_out = container_checkout + "/docs/m5-exit"
    adapter._docker("exec", "--user", "0", runtime.name,
                    "test", "!", "-e", container_checkout)
    adapter._docker("cp", str(checkout), f"{runtime.name}:{container_checkout}")
    adapter._docker("exec", "--user", "0", runtime.name, "chown", "-R",
                    "thala-core:thala-core", container_checkout)
    final_host = runtime.run_root / "final-evidence"
    if final_host.exists():
        raise EvidenceError("refusing to overwrite preserved final evidence")
    try:
        draft = adapter.cli("report", "--evidence-draft", "--out", container_out,
                            "--host-egress", container_out + "/egress")
        (runtime.run_root / "evidence-draft.txt").write_text(draft, encoding="utf-8")
        final = adapter.cli("report", "--finalize", "--out", container_out,
                            "--host-egress", container_out + "/egress",
                            "--signoffs", container_out + "/signoffs.json",
                            "--bypass-audit", "--target-ref", "m5-trial")
        (runtime.run_root / "finalize.txt").write_text(final, encoding="utf-8")
    except Exception as error:
        (runtime.run_root / "finalize-refused.txt").write_text(str(error), encoding="utf-8")
        raise
    finally:
        adapter._docker("cp", f"{runtime.name}:{container_out}", str(final_host))
    return {"source": SOURCE, "checkout": str(checkout), "out": str(final_host),
            **verify_finalized(final_host)}
