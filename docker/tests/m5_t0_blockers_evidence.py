#!/usr/bin/env python3
"""F-T0-3 i..v: product CLI refusals from independent T0 DB/Git snapshots.

The live entry uses T0-12's same-run formal RC/J25 baseline for all 27 cases.
Offline legacy seeds may defer RC unless --include-rc is requested. Raw SQL is
confined to named negative j/k/v snapshots; triggers and witness stay active.
No positive RC result, UID verdict or egress summary is manufactured here.
"""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import tarfile
import time
import traceback

from m5_t0_blockers_core import (
    BlockerError, FINAL_FILES, HERE, SnapshotCase, host_preflight, letters,
    no_final_files, parse_refusal, read, safe_root, save, sql_read, validate_seed,
)

SOURCE = "t0-10-simulated-blocker-counterexamples-not-t1-t2"
EXPECTED = {
    "i": {"i"}, "i-unverified": {"i"}, "j": {"d", "j", "q", "s"}, "k": {"d", "k", "s"},
    "l-price": {"f", "l"}, "l-issues": {"l", "u"}, "m-missing": {"m"}, "m-unreadable": {"m"},
    "n": {"n"}, "o": {"o"}, "p": {"o", "p"},
    "q-uid": {"q"}, "q-value": {"q"}, "q-window": {"q"}, "q-attempt": {"q"},
    "r-missing": {"r"}, "r-build": {"r"}, "r-false": {"r"}, "r-extra": {"r"},
    "s": {"d", "s"}, "t-nohost": {"q", "t"}, "t-empty": {"q", "t"}, "t-violation": {"t"},
    "u-samples": {"u"}, "u-digest": {"u"}, "u-raw": {"u"}, "v": {"d", "v"},
}


def compare_case(key, baseline, actual, expected_messages, out):
    """R23: exact multiset and letter delta, including preserved baseline messages."""
    no_final_files(out)
    expected = EXPECTED[key]
    if expected & letters(baseline):
        raise BlockerError("baseline already contains target or necessary companion")
    if letters(actual) - letters(baseline) != expected:
        raise BlockerError(f"{key}: unexpected delta: {actual}; baseline={baseline}")
    if letters(expected_messages) != expected or Counter(actual) != Counter(baseline) + Counter(expected_messages):
        raise BlockerError(f"{key}: unexpected messages: {actual}; expected={baseline + expected_messages}")
    return {"case": key, "target": key[0], "expected": sorted(expected),
            "messages": expected_messages, "baseline_messages": baseline,
            "actual_messages": actual, "final_files_absent": sorted(FINAL_FILES), "passed": True}


def rc_ready(baseline, *, include_rc):
    if baseline not in ([], ["(r) last_build_rc_subset_not_passed"]):
        raise BlockerError(f"baseline has unexpected unresolved blockers: {baseline}")
    if include_rc and baseline:
        raise BlockerError("r requires T0-12 baseline with successful formal finalize")
    return include_rc


def snapshot_root(runtime) -> str:
    """Do not collide with T0-09's a..h snapshot in the same T0-13 run."""
    return "/claim/m5-t0/thala-m5-t0-" + runtime.run_id + "-blockers-evidence"


def prepare_snapshot_root(adapter) -> str:
    root = snapshot_root(adapter.runtime)
    adapter._docker("exec", "--user", "0", adapter.runtime.name, "mkdir", root)
    adapter._docker("exec", "--user", "0", adapter.runtime.name, "chown",
                    "thala-core:thala-core", root)
    return root


class EvidenceCase(SnapshotCase):
    def __init__(self, root, binary):
        super().__init__(root, binary)
        self.bypass = True

    def finalize(self):
        args = ["report", "--finalize", "--out", str(self.out), "--signoffs",
                str(self.out / "signoffs.json"), "--host-egress", str(self.out / "egress"),
                "--ops-stdin", "--forge-wait-secs", "0"]
        if self.bypass:
            args += ["--bypass-audit", "--target-ref", "m5-trial"]
        return self.cli(*args, stdin=(self.root / "ops.jsonl").read_text(), check=False)

    def git(self, repo, *args):
        return self.command(["git", "-C", str(self.root / repo), *args]).stdout.strip()

    def commit_signoffs(self, rows):
        save(self.out / "signoffs.json", rows)
        self.git("evidence", "add", "docs/m5-exit/signoffs.json")
        self.git("evidence", "commit", "-m", "T0 simulated negative owner signoffs")

    def negative_sql(self, statements):
        """Never attest negative writes, disable triggers, or mutate source/live DB."""
        evidence = {"source": SOURCE, "negative_only": True, "statements": statements}
        if self.db.is_symlink() or self.db.resolve() != (self.root / "state.db").absolute():
            raise BlockerError("negative SQL DB must be the real case snapshot")
        try:
            with sqlite3.connect(self.db) as conn:
                conn.execute("PRAGMA foreign_keys=ON")
                evidence["triggers_before"] = conn.execute(
                    "SELECT name,sql FROM sqlite_master WHERE type='trigger' ORDER BY name").fetchall()
                for statement, parameters in statements:
                    conn.execute(statement, parameters)
                evidence["triggers_after"] = conn.execute(
                    "SELECT name,sql FROM sqlite_master WHERE type='trigger' ORDER BY name").fetchall()
                if evidence["triggers_before"] != evidence["triggers_after"] or conn.execute("PRAGMA foreign_key_check").fetchall():
                    raise BlockerError("negative fixture changed triggers or violated foreign keys")
        except Exception:
            evidence["error"] = traceback.format_exc()
            raise
        finally:
            save(self.root / "negative-sql.json", evidence)

    def draft(self):
        # Product generates both summaries from raw source-marked events and DB facts.
        for relative in ("uid-recheck.json", "egress/summary.json"):
            (self.out / relative).unlink()
        self.cli("report", "--evidence-draft", "--out", str(self.out),
                 "--host-egress", str(self.out / "egress"))

    def inject(self, key):
        if key.startswith("r-"):
            paths = sorted((self.out / "rc-subset").glob("*.json"))
            if not paths:
                raise BlockerError("T0-12 RC inputs are missing")
            # The report's last build is the only relevant RC lock. Require the caller's
            # exact file rather than guessing by filesystem order when there are many.
            if len(paths) == 1:
                path = paths[0]
            else:
                last = self.report()["build_cohorts"][-1]["build"]
                path = self.out / "rc-subset" / (last + ".json")
            original = read(path)
            if original != {"build": path.stem, "passed": True}:
                raise BlockerError("last-build RC input is not a strict passing record")
            if key == "r-missing": path.unlink()
            elif key == "r-build": save(path, {"build": "wrong-t0-build", "passed": True})
            elif key == "r-false": save(path, {"build": path.stem, "passed": False})
            elif key == "r-extra": save(path, dict(original, source=SOURCE))
            return ["(r) last_build_rc_subset_not_passed"]
        freeze = read(self.out / "freeze.json")
        if key in {"i", "i-unverified"}:
            self.cli("intervene", "record", "--kind", "break_glass", "--detail", SOURCE,
                     "--action", "direct_workspace", "--occurred", str(int(time.time())))
            ids = sql_read(self.db, "SELECT intervention_id FROM interventions WHERE detail=?", (SOURCE,))
            if len(ids) != 1: raise BlockerError("missing break-glass record")
            if key == "i-unverified":
                self.cli("intervene", "follow-up", "--intervention", ids[0][0], "--issue", "5")
                # Daemon never runs on snapshots. No forge response exists, so the
                # normal follow_up_issue_verdict must retain Unverifiable.
                if sql_read(self.db, "SELECT count(*) FROM follow_up_issue_checks WHERE issue='5'")[0][0]:
                    raise BlockerError("negative follow-up unexpectedly has a forge check")
            return ["(i) break_glass_without_follow_up=" + ids[0][0]]
        if key == "j":
            # An incident on a real window job invalidates that window irrespective of
            # incident seq (window_view). One per certified window, deduplicated by job.
            report = self.report()
            jobs = set()
            for window in report["parallel_windows"]:
                if not window["certified"]: continue
                candidates = []
                for claim in window["claims"]:
                    candidates += sql_read(self.db, "SELECT j.job_id,j.attempt,j.claim_id FROM jobs j "
                        "JOIN job_result_clock r USING(job_id,attempt) WHERE j.claim_id=? "
                        "AND j.launched_unix<=? AND r.terminal_unix>=? ORDER BY j.job_id,j.attempt",
                        (claim, window["end_unix"], window["start_unix"]))
                if not candidates: raise BlockerError("certified window has no real job")
                jobs.add(tuple(candidates[0]))
            if not jobs: raise BlockerError("baseline lacks certified windows")
            statements = []
            seq = sql_read(self.db, "SELECT next FROM sequence WHERE name='facts'")[0][0]
            for index, (job, attempt, claim) in enumerate(sorted(jobs)):
                statements.append(("INSERT INTO isolation_incidents VALUES (?,?,?,?,?,?,?,?,?)",
                    (f"t0-negative-incident-{index}", job, attempt, claim, "before_harvest", "leak", SOURCE, int(time.time()), seq)))
            self.negative_sql(statements)
            # owner R63：(q) 只承認認證視窗內的路由重疊，視窗失效後 (q) 必然一併擋下。
            return [f"(d) witness_mismatches={len(jobs) + 1}", "(j) no_certified_parallel_window",
                    "(q) F-ISO8 missing or inconsistent trial harness evidence",
                    "(s) UnattestedMutation"]
        if key == "k":
            opened = self.cli("trial", "lane", "open", "--kind", "coverage", "--reason", SOURCE,
                              "--signoff", "so-t0-negative-cap").stdout
            lane = opened.split("lane=", 1)[1].split()[0]
            rows = read(self.out / "signoffs.json")
            rows.append({"signoff_id": "so-t0-negative-cap", "subject": "lane_open", "subject_ref": lane,
                         "note": SOURCE, "signed_date": "2026-11-14"})
            self.commit_signoffs(rows)
            cap = freeze["lane_caps"]["coverage"]
            prototype = sql_read(self.db, "SELECT * FROM claims WHERE parent_claim_id IS NULL "
                                 "AND target_branch='m5-trial' ORDER BY claim_id LIMIT 1")[0]
            columns = [row[1] for row in sql_read(self.db, "PRAGMA table_info(claims)")]
            statements = []
            for index in range(cap + 1):
                row = dict(zip(columns, prototype))
                claim = f"t0-negative-over-cap-{index}"
                row.update(claim_id=claim, root_claim_id=claim, issue_ref=None,
                           closure_kind=None, closure_json=None, closure_seq=None)
                statements += [("INSERT INTO claims VALUES (" + ",".join("?" for _ in columns) + ")",
                                tuple(row[column] for column in columns)),
                               ("INSERT INTO claim_lanes VALUES (?,?)", (claim, lane))]
            # No claim_clock is fabricated: these intentionally bypassed submission
            # records are excluded from cohort and job evidence but counted by lane_root_claims.
            self.negative_sql(statements)
            return [f"(d) witness_mismatches={cap + 3}", f"(k) lane {lane} claims={cap + 1} > {cap}",
                    "(s) UnattestedMutation"]
        if key == "l-price":
            report = self.report()
            members = {claim for item in report["items"] for claim in item["claims"] + item["child_claims"]}
            jobs = set()
            for claim in members:
                jobs.update(sql_read(self.db, "SELECT j.job_id,j.attempt FROM jobs j JOIN job_usage u "
                                     "USING(job_id,attempt) WHERE j.claim_id=?", (claim,)))
            if not jobs:
                raise BlockerError("price digest counterexample requires actual cohort usage")
            table = read(self.out / "price-table.json")
            table["revision"] += "-negative"
            save(self.out / "price-table.json", table)
            return [f"(f) unpriced_jobs={len(jobs)}", "(l) price_table_digest"]
        if key == "l-issues":
            (self.out / "issues.json").unlink()
            return ["(l) issue_registry_digest", "(u) control samples missing"]
        if key == "m-missing":
            self.bypass = False
            return ["(m) bypass=None"]
        if key == "m-unreadable":
            self.git("repo", "update-ref", "-d", "refs/heads/m5-trial")
            return ["(m) bypass=Some(TargetUnreadable)"]
        if key == "n":
            # Protected trial checkout short-circuits all locks. A foreign checkout
            # exercises (n) together with the exact unchanged baseline locks (R23).
            self.git("evidence", "checkout", "-b", "t0-negative-evidence")
            return [f"(n) out_checkout_head=t0-negative-evidence != {freeze['evidence_branch']}"]
        if key == "o":
            lane = self.report()["lanes"][0][0]
            rows = [row for row in read(self.out / "signoffs.json") if row["signoff_id"] != lane["signoff"]]
            self.commit_signoffs(rows)
            return ["(o) signoff_gaps=lane_open:" + lane["lane_id"]]
        if key == "p":
            # Store-backed submit/cancel; regenerate typed summaries for the later
            # closure boundary so this scenario does not accidentally test stale egress.
            claim = read(self.root / "cohort-claim.json")
            claim["claim"] = "m5-t0-negative-withdrawn"
            claim["issue"] = "4"
            claim["spec"]["id"] = "spec-m5-t0-negative-withdrawn"
            claim["budget"]["id"] = "budget-m5-t0-negative-withdrawn"
            claim["budget"]["owner"]["claim"] = claim["claim"]
            claim["authorization"]["measurement_freeze"] = freeze["freeze_digest"]
            save(self.root / "withdrawn.json", claim)
            self.cli("submit", "--file", str(self.root / "withdrawn.json"))
            self.cli("cancel", claim["claim"], "--reason", SOURCE)
            self.draft()
            pair = freeze["target_repo"] + "#4"
            return ["(o) signoff_gaps=withdrawal:" + pair, "(p) withdrawn_without_signoff=" + pair]
        if key.startswith("q-"):
            path = self.out / "uid-recheck.json"
            if key == "q-uid": path.unlink()
            else:
                value = read(path)
                if key == "q-window": value["routes"][0]["window_ms"][1] += 1
                elif key == "q-value":
                    value["routes"][0]["before"]["uid"] += 1
                    value["routes"][0]["after"]["uid"] += 1
                else: value["routes"][0]["job"]["attempt"] += 1
                save(path, value)
            return ["(q) F-ISO8 missing or inconsistent trial harness evidence"]
        if key == "s":
            self.cli("ops", "receipt", "--op", f"{int(time.time() * 1000)}-90010", "--head", "0" * 64)
            return ["(d) witness_mismatches=1", "(s) OpsReceiptMismatch"]
        if key == "t-nohost":
            for path in (self.out / "egress").glob("*.jsonl"): path.unlink()
            # Invalid JSONL makes host observation unavailable, an explicit NoHostEvidence input.
            (self.out / "egress/t0-negative.jsonl").write_text("invalid-t0-host-event\n")
            return ["(q) F-EGR9 missing trial harness evidence", "(t) host egress or summary missing or invalid"]
        if key == "t-empty":
            for path in (self.out / "egress").glob("*.jsonl"): path.unlink()
            (self.out / "egress/t0-negative-empty.jsonl").write_text("")
            self.draft()
            summary = read(self.out / "egress/summary.json")
            failed = [row for row in summary["jobs"] if row["agent_model"]["harness"] != "local"]
            if not failed or any(row["verdict"] != "no_host_evidence" for row in failed):
                raise BlockerError("empty host events did not produce NoHostEvidence")
            return [f"(t) job {row['job']['job']}@{row['job']['attempt']} egress evidence is not Clean or does not match"
                    for row in failed] + ["(q) F-EGR9 missing Clean trial harness evidence",
                        "(t) F-EGR13 container egress evidence is not Clean or does not match"]
        if key == "t-violation":
            summary = read(self.out / "egress/summary.json")
            at = summary["window_ms"][0]
            if any(row["window_ms"][0] <= at <= row["window_ms"][1] for row in summary["jobs"]):
                raise BlockerError("container-only negative event needs a pre-job trial boundary")
            # M5 出關整合修正包 P8a（owner R84）：模型外連只揭露、不擋 (t)；容器層的反例改用仍阻擋的
            # host 保護類目標（docker API 埠 2376、沒有 daemon 探針樣本）。
            event = {"observed_unix_ms": at, "container_addr": "192.0.2.2:59999",
                     "remote_addr": "198.51.100.99:2376", "proto": "tcp", "sni": None,
                     "dns_qname": None, "session": SOURCE}
            (self.out / "egress/t0-negative.jsonl").write_text(json.dumps(event) + "\n")
            self.draft()
            verdicts = read(self.out / "egress/summary.json")["container"]
            if not any(isinstance(v, dict) and "violation" in v for v in verdicts):
                raise BlockerError(f"raw negative event did not produce Violation: {verdicts}")
            return ["(t) F-EGR13 容器層 host 保護違規（docker API）：198.51.100.99:2376"]
        if key.startswith("u-"):
            group = self.out / "control-group"
            if key == "u-samples":
                for path in group.glob("*.json"): path.unlink()
                return ["(u) control samples missing"]
            path = sorted(group.glob("*.json"))[0]
            sample = read(path)
            if key == "u-digest":
                sample.pop("raw_usage_digest")
                save(path, sample)
                # Strict sample deserialization aborts the group read; finalize
                # intentionally falls back to no samples (report.rs).
                return ["(u) control samples missing"]
            raw = group / "raw" / (path.stem + ".direct-subagent.jsonl")
            raw.write_bytes(raw.read_bytes() + b"\n")
            pair = sample["pair"]
            return [f"(u) control {pair['repo']}#{pair['issue']}: raw_usage_digest"]
        if key == "v":
            row = sql_read(self.db, "SELECT * FROM judgment_shadow_inputs ORDER BY shadow_id LIMIT 1")
            if not row: raise BlockerError("baseline lacks real shadow input")
            columns = [r[1] for r in sql_read(self.db, "PRAGMA table_info(judgment_shadow_inputs)")]
            value = dict(zip(columns, row[0]))
            request = json.loads(value["request_json"])
            request["input"] = {"opaque": {"source": SOURCE}}
            value.update(shadow_id="t0-negative-pending-shadow", request_json=json.dumps(request),
                         request_digest=hashlib.sha256(json.dumps(request, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()).hexdigest())
            self.negative_sql([("INSERT INTO judgment_shadow_inputs VALUES (" + ",".join("?" for _ in columns) + ")",
                                tuple(value[column] for column in columns))])
            return ["(d) witness_mismatches=1", "(v) shadow_pending_results=1"]
        raise BlockerError("unknown evidence case: " + key)


def snapshot_suite(root, binary, *, include_rc=False):
    root = safe_root(root)
    source = root / "seed"
    executable = Path(shutil.which(binary) or binary).resolve(strict=True)
    result = {"source": SOURCE, "passed": False, "cases": [], "baseline": None,
              "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "core_driver_sha256": hashlib.sha256((HERE / "m5_t0_blockers_core.py").read_bytes()).hexdigest(),
              "binary_sha256": hashlib.sha256(executable.read_bytes()).hexdigest(), "deferred": []}
    try:
        result["seed_sha256"] = validate_seed(source)
        baseline_root = root / "baseline"
        shutil.copytree(source, baseline_root, symlinks=True)
        case = EvidenceCase(baseline_root, binary)
        no_final_files(case.out)
        report = case.report()
        if (len(report["items"]) != 3 or any(i["outcome"] == "open" for i in report["items"])
                or read(case.out / "freeze.json")["regression_window_secs"] != 0):
            raise BlockerError("baseline requires three closed cohorts and zero regression window")
        finalized = case.finalize()
        if finalized.returncode == 0:
            from m5_t0_evidence import verify_finalized
            verify_finalized(case.out)
            baseline = []
        else:
            baseline = parse_refusal(finalized)
            no_final_files(case.out)
        use_rc = rc_ready(baseline, include_rc=include_rc)
        result["baseline"] = {"blockers": baseline, "finalized": not baseline}
        for key in EXPECTED:
            if key.startswith("r-") and not use_rc:
                result["deferred"].append({"case": key, "reason": "等待 T0-12 無 r 且正式定稿成功的基準"})
                continue
            dest = root / key
            shutil.copytree(source, dest, symlinks=True)
            case = EvidenceCase(dest, binary)
            try:
                messages = case.inject(key)
                inputs_before = {str(path.relative_to(case.out)): hashlib.sha256(path.read_bytes()).hexdigest()
                                 for path in sorted(case.out.rglob("*")) if path.is_file()}
                save(dest / "expected.json", {"source": SOURCE, "messages": messages,
                                              "set": sorted(EXPECTED[key]), "input_sha256": inputs_before})
                actual = parse_refusal(case.finalize())
                inputs_after = {str(path.relative_to(case.out)): hashlib.sha256(path.read_bytes()).hexdigest()
                                for path in sorted(case.out.rglob("*")) if path.is_file()}
                if inputs_after != inputs_before:
                    raise BlockerError("formal refusal changed evidence inputs")
                result["cases"].append(compare_case(key, baseline, actual, messages, case.out))
            except Exception:
                result["cases"].append({"case": key, "target": key[0], "passed": False,
                                        "error": traceback.format_exc()})
            save(root / "result.json", result)
        if validate_seed(source) != result["seed_sha256"]:
            raise BlockerError("source seed changed during counterexamples")
        result["passed"] = bool(result["cases"]) and all(c["passed"] for c in result["cases"])
        result["full_i_to_v_acceptance"] = result["passed"] and not result["deferred"] and not baseline
    except Exception:
        result["error"] = traceback.format_exc()
        raise
    finally:
        save(root / "result.json", result)
    return result


def retire_exported_staging(adapter, root, destination, result):
    """Keep one complete host export before retiring this run's duplicated cases.

    Twenty-three independent Git/DB copies otherwise make Runtime's second,
    volume-wide snapshot capture the same evidence again in a large memory buffer.
    The live DB, Git repo and host inputs stay present for Runtime's R11 capture.
    """
    if root != snapshot_root(adapter.runtime):
        raise BlockerError("refusing to retire foreign snapshot staging")
    if validate_seed(destination / "seed") != result["seed_sha256"]:
        raise BlockerError("host seed export differs; retain container staging")
    script = """import pathlib,shutil,sys
sys.path.insert(0, '/claim/m5-t0')
from m5_t0_blockers_core import safe_root
root = safe_root(pathlib.Path(sys.argv[1]))
# Keep the top-level directory: its root-owned parent is deliberately not writable.
for child in root.iterdir():
    if child.is_dir() and not child.is_symlink():
        shutil.rmtree(child)
    else:
        child.unlink()
"""
    adapter._docker("exec", "--user", "thala-core", adapter.runtime.name, "python3", "-c",
                    script, root, timeout=180)
    result["case_copies_removed_after_export"] = True


def run_snapshot_suite(adapter, *, include_rc=False) -> dict:
    """Keep the suite on the registered claim volume; export even on CLI failure.

    Docker cp does not reliably expose tmpfs contents. Read the archive from the
    running container's mount namespace and keep it before extracting anything.
    """
    runtime = adapter.runtime
    root = snapshot_root(runtime)
    execution_error = None
    try:
        adapter._docker("exec", "--user", "thala-core", runtime.name, "python3",
                        "/claim/m5-t0/m5_t0_blockers_evidence.py", "--snapshot-suite", root,
                        *(["--include-rc"] if include_rc else []),
                        timeout=900)
    except Exception:
        execution_error = traceback.format_exc()
        (runtime.run_root / "snapshot-execution-error.txt").write_text(execution_error)
    finally:
        data = adapter._docker("exec", "--user", "thala-core", runtime.name,
                               "tar", "-czf", "-", "-C", root, ".", timeout=180)
        archive_path = runtime.run_root / "blockers-evidence.tar.gz"
        archive_path.write_bytes(data)
        destination = runtime.run_root / "blockers-evidence"
        destination.mkdir()
        with tarfile.open(archive_path, "r:gz") as archive:
            archive.extractall(destination, filter="data")
    result = read(destination / "result.json")
    retire_exported_staging(adapter, root, destination, result)
    if execution_error:
        result["execution_error"] = execution_error
        result["passed"] = False
    result.update(container_snapshot_root=root, export_directory=str(destination),
                  archive=str(archive_path))
    return result


def run_blockers_evidence(adapter, *, positive_baseline=None, release_image=None) -> dict:
    """T0-13 entry for every i..v counterexample, including the four r cases.

    Caller owns Runtime + adapter, J2/J13/J14, a closed workload, and R11 cleanup.
    Freeze must bind this build and T0_RC_FIXTURES before installation. Supply
    either release_image to run T0-12's formal RC/J25 helper, or its same-run
    complete_positive_baseline() return value to reuse an already prepared seed.
    The formal finalizer revalidates the seed before any negative runs; an r-only
    refusal is never accepted here. Returns exported suite evidence and paths.
    """
    from m5_t0_report import complete_positive_baseline, snapshot_root as positive_root
    from m5_t0_evidence import require_run

    require_run(adapter)
    if positive_baseline is not None and release_image is not None:
        raise BlockerError("supply either positive_baseline or release_image")
    if positive_baseline is None:
        if not release_image:
            raise BlockerError("all i..v cases require T0-12 baseline or release_image")
        positive_baseline = complete_positive_baseline(adapter, release_image=release_image)
    r = adapter.runtime
    source_root = positive_root(r)
    if positive_baseline.get("snapshot_root") != source_root:
        raise BlockerError("positive baseline must belong to this run")
    root = prepare_snapshot_root(adapter)
    for filename in ("m5_t0_blockers_core.py", "m5_t0_blockers_evidence.py", "m5_t0_evidence.py"):
        staged = r.run_root / filename
        shutil.copyfile(HERE / filename, staged)
        adapter._docker("cp", str(staged), r.name + ":/claim/m5-t0/" + filename)
    script = '''import pathlib,shutil,sys
sys.path.insert(0, '/claim/m5-t0')
from m5_t0_blockers_core import validate_seed,no_final_files
source,root=map(pathlib.Path,sys.argv[1:])
validate_seed(source/'seed')
no_final_files(source/'seed/evidence/docs/m5-exit')
shutil.copytree(source/'seed',root/'seed',symlinks=True)
shutil.copytree(source/'prior-final',root/'prior-final',symlinks=True)
'''
    adapter._docker("exec", "--user", "thala-core", r.name, "python3", "-c", script,
                    source_root, root, timeout=180)
    result = run_snapshot_suite(adapter, include_rc=True)
    result["positive_baseline"] = positive_baseline
    result["passed"] = result["passed"] and result["full_i_to_v_acceptance"]
    return result


def live_run(args) -> dict:
    from m5_t0_runtime import Runtime
    from m5_t0_adapter import RuntimeAdapter
    from m5_t0_workload import run_workload
    from m5_t0_evidence import configure_fixture_owner
    from m5_t0_upgrade import T0_RC_FIXTURES

    repo = HERE.parents[1]
    progress = repo / "target/m5-t0-10/progress.md"
    progress.parent.mkdir(parents=True, exist_ok=True)

    def note(message):
        line = datetime.now(timezone.utc).isoformat() + " " + message
        print(line, flush=True)
        with progress.open("a") as stream:
            stream.write("\n- " + line + "\n")

    class PreflightAdapter(RuntimeAdapter):
        def cli(self, *command, **kwargs):
            if command[:3] == ("trial", "freeze", "install"):
                host_preflight(self)
            return super().cli(*command, **kwargs)

    r = Runtime(args.run_id, image=args.image, expected_source_tree=args.source_tree)
    a = PreflightAdapter(r, thala_ctl=repo / "scripts/container/thala-ctl",
                         rehearsal_branch=args.rehearsal_branch)
    result = {"source": SOURCE, "run_id": args.run_id, "passed": False,
              "formal_1800s_acceptance": False, "parallel_window_secs": args.parallel_window_secs}
    created = False
    try:
        note("建立本 run runtime")
        r.create()
        created = True
        result.update(run_root=str(r.run_root), image_id=r.image_id, source_tree=r.source_tree)
        a.install_harness_scenario()
        configure_fixture_owner(a)
        result["setup"] = a.install_fake_freeze(source_tree=r.source_tree,
            stamp=datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ"),
            parallel_window_secs=args.parallel_window_secs, rc_subset_fixtures=T0_RC_FIXTURES)
        note("正式 host/CLI J13 與 J14 通過，開始短窗口 workload")
        workload = run_workload(a, run_id=r.run_id, timeout_s=600,
                                parallel_window_secs=args.parallel_window_secs, smoke=True)
        save(r.run_root / "workload.json", workload)
        note("workload 完成；單一入口執行正式 RC／J25 與全部 i～v 反例")
        result["suite"] = run_blockers_evidence(a, release_image=args.release_image)
        result["passed"] = result["suite"]["passed"]
    except Exception:
        result["error"] = traceback.format_exc()
        note("FAIL：" + result["error"])
    finally:
        # R11：只有本次 create() 成功、取得 run_root 所有權後才保存現場；保存失敗時保留 volume 並判 FAIL。
        result["snapshot_errors"] = r._save_failure_evidence() if created else []
        if result["snapshot_errors"]:
            r.preserve_volumes_on_cleanup = True
        result["cleanup_errors"] = r.cleanup()
        if result["snapshot_errors"] or result["cleanup_errors"] or not created:
            result["passed"] = False
        save(repo / "target/m5-t0-10/acceptance.json", result)
        if created and r.run_root.exists():
            save(r.run_root / "acceptance.json", result)
        note(f"完成：passed={result['passed']}；snapshot={result['snapshot_errors']}；cleanup={result['cleanup_errors']}")
    return result


def parser():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--snapshot-suite", type=Path)
    p.add_argument("--binary", default="thala")
    p.add_argument("--include-rc", action="store_true", help="offline snapshot: require a successful T0-12 baseline and run r too; live always runs all cases")
    p.add_argument("--run-id")
    p.add_argument("--image", default="thala-ci-test:t0-rehearsal-10")
    p.add_argument("--release-image", default="thala-ci-release:t0-rehearsal-10")
    p.add_argument("--source-tree")
    p.add_argument("--rehearsal-branch", default="wt/m5-core/m5-t0-rehearsal-10")
    p.add_argument("--parallel-window-secs", type=int, default=120)
    return p


def main():
    p = parser()
    args = p.parse_args()
    if args.snapshot_suite:
        result = snapshot_suite(args.snapshot_suite, args.binary, include_rc=args.include_rc)
    else:
        if not args.run_id or not args.source_tree or not 1 <= args.parallel_window_secs < 1800:
            p.error("live smoke requires --run-id, --source-tree and a window in 1..1799")
        result = live_run(args)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
