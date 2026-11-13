#!/usr/bin/env python3
"""T0-12 J25 positive baseline and F-T0-2 raw-byte determinism (R9).

Short-window development only. Formal 1800s acceptance belongs to the orchestrator.
complete_positive_baseline() returns a reusable seed for T0-10: actual RC inputs,
DB/Git snapshot, ops and the original successful J25 output are preserved.
All external observations remain explicitly T0 simulated, never T1/T2 evidence.
"""
from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import time
import traceback

from m5_t0_blockers_core import (SnapshotCase, host_preflight, no_final_files,
                                 read, safe_root, save, validate_seed)
from m5_t0_evidence import FINAL_FILES, configure_fixture_owner, finalize_evidence, verify_finalized
from m5_t0_upgrade import Images, T0_RC_FIXTURES, build_id, formal_command, verify_subset

HERE = Path(__file__).resolve().parent
SOURCE = "t0-simulated-report-determinism-not-t1-t2"


class ReportError(RuntimeError):
    pass


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def compare_bytes(first: Path, second: Path) -> dict:
    """No JSON parsing, normalization, exclusions or masking in the equality oracle."""
    a, b = first.read_bytes(), second.read_bytes()
    result = {"first_sha256": sha(a), "second_sha256": sha(b),
              "first_size": len(a), "second_size": len(b), "equal": a == b}
    if a != b:
        offset = next((i for i, pair in enumerate(zip(a, b)) if pair[0] != pair[1]), min(len(a), len(b)))
        result["first_difference_offset"] = offset
    return result


def compare_finalized(first: Path, second: Path) -> dict:
    verify_finalized(first)
    verify_finalized(second)
    # Also compare every manifest-covered input; a differing extra file cannot hide.
    names = {"manifest.json", *read(first / "manifest.json"), *read(second / "manifest.json")}
    comparisons = {name: compare_bytes(first / name, second / name) for name in sorted(names)}
    return {"passed": all(row["equal"] for row in comparisons.values()), "files": comparisons}


def require_converged(case: SnapshotCase) -> dict:
    report = case.report()
    if (len(report["items"]) != 3 or any(row["outcome"] == "open" for row in report["items"])
            or read(case.out / "freeze.json")["regression_window_secs"] != 0
            or any(row["pending_results"] != 0 for row in report["shadow"])):
        raise ReportError("snapshot requires three closed cohort items, converged shadow and R6 zero regression window")
    return report


def snapshot_suite(root: Path, binary: str = "thala") -> dict:
    """Two independent replicas of ONE immutable converged DB/Git/input seed.

    Both new output directories are populated with the same owner evidence before
    calling the formal finalizer. No daemon runs on these copies. The original
    successful J25 artifacts stay under prior-final for separate inspection.
    """
    root = safe_root(root)
    source = root / "seed"
    executable = Path(shutil.which(binary) or binary).resolve(strict=True)
    result = {"source": SOURCE, "passed": False, "binary_sha256": sha(executable.read_bytes()),
              "driver_sha256": sha(Path(__file__).read_bytes()), "cohort": {}, "finalized": {}}
    try:
        before = validate_seed(source)
        result["seed_sha256"] = before
        cases = []
        for name in ("first", "second"):
            dest = root / name
            shutil.copytree(source, dest, symlinks=True)
            case = SnapshotCase(dest, str(executable))
            no_final_files(case.out)
            require_converged(case)
            db_before = sha(case.db.read_bytes())
            for fmt in ("json", "text"):
                # Capture stdout bytes directly, including encoding and trailing newlines.
                args = [str(executable), "report", "--cohort", "--format", fmt,
                        "--price-table", str(case.out / "price-table.json"), "--ops-stdin"]
                done = subprocess.run(args, input=(dest / "ops.jsonl").read_bytes(),
                                      cwd=dest, env=case.env, capture_output=True, timeout=180)
                (dest / ("cohort." + fmt)).write_bytes(done.stdout)
                (dest / ("cohort." + fmt + ".stderr")).write_bytes(done.stderr)
                if done.returncode:
                    raise ReportError(f"raw cohort {fmt} failed with exit {done.returncode}")
            finalized = case.finalize()
            if finalized.returncode:
                raise ReportError("formal finalize failed: " + finalized.stdout + finalized.stderr)
            verify_finalized(case.out)
            if sha(case.db.read_bytes()) != db_before:
                raise ReportError("report changed the converged snapshot DB")
            cases.append(case)
            # Cross a wall-clock second so accidental current-time output is observable.
            if name == "first":
                time.sleep(2)
        result["cohort"] = {fmt: compare_bytes(cases[0].root / ("cohort." + fmt),
                                                  cases[1].root / ("cohort." + fmt))
                            for fmt in ("json", "text")}
        result["finalized"] = compare_finalized(cases[0].out, cases[1].out)
        if validate_seed(source) != before:
            raise ReportError("source seed changed during determinism check")
        result["seed_unchanged"] = True
        result["passed"] = (all(row["equal"] for row in result["cohort"].values())
                            and result["finalized"]["passed"])
    except Exception:
        result["error"] = traceback.format_exc()
    finally:
        save(root / "result.json", result)
    return result


def run_rc_subset(adapter, *, release_image: str) -> Path:
    """R17 formal B-11 entry, pinned to THIS runtime's actual build; no upgrade on main run."""
    from m5_t0_evidence import require_run
    require_run(adapter)
    r = adapter.runtime
    if "THALA_M5_RC_SCENARIO" in os.environ:
        raise ReportError("formal RC refuses inherited THALA_M5_RC_SCENARIO, including empty")
    raw = r._require(r._docker("image", "inspect", release_image), "pin T0-12 ci-release")
    release = r._json_one(raw, "pin T0-12 ci-release")
    labels = release.get("Config", {}).get("Labels") or {}
    if (labels.get("thala.flavor") != "ci-release"
            or labels.get("org.opencontainers.image.revision") != r.source_tree):
        raise ReportError("RC ci-release must match this runtime's source tree")
    images = Images(r.source_tree, release["Id"], r.image_id, "")
    freeze = read(r.config_dir / "m5-exit/freeze.json")
    if freeze["rc_build_id"] != images.build or freeze["rc_subset_fixtures"] != T0_RC_FIXTURES:
        raise ReportError("freeze must bind this build and the R17 subset before installation")
    out = r.run_root / "rc-evidence"
    out.mkdir()  # Never reuse a previous result, even in this run.
    guard_dir = r.run_root / "rc-bin"
    guard_dir.mkdir()
    info = {"images": [images.release, images.test], "docker": shutil.which(r.docker),
            "guard": str(Path(adapter._guard_dir()) / "docker"), "env": r.docker_env}
    save(r.run_root / "rc-transport.json", info)
    (guard_dir / "docker").write_text('''#!/usr/bin/env python3
import json,os,pathlib,subprocess,sys
root=pathlib.Path(os.environ['T0_ROOT']); info=json.loads((root/'rc-transport.json').read_text())
args=sys.argv[1:]
with (root/'rc-docker-calls.jsonl').open('a') as log: log.write(json.dumps(args)+'\\n')
# The existing adapter guard validates every container/volume name and ownership.
if args[:2]==['image','inspect'] and args[-1] in info['images']:
    cmd=[info['docker'],*args]
else:
    cmd=[info['guard'],*args]
sys.exit(subprocess.run(cmd,env=info['env']).returncode)
''')
    (guard_dir / "docker").chmod(0o700)
    env = dict(r.docker_env, **r.temporary_environment(),
               PATH=str(guard_dir) + ":" + r.docker_env["PATH"], T0_ROOT=str(r.run_root),
               THALA_M5_EXIT_DIR=str(out), THALA_M5_T0_HOST_ROOT=str(r.host_root),
               THALA_M5_T0_VOLUME_MAP=json.dumps({"thala-" + key: name for key, name in r.volumes.items()}))
    command = formal_command(images)
    done = subprocess.run(command, cwd=r.run_root, env=env, stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=600)
    (r.run_root / "rc-subset.stdout").write_bytes(done.stdout)
    (r.run_root / "rc-subset.stderr").write_bytes(done.stderr)
    save(r.run_root / "rc-subset-command.json", {"argv": command, "returncode": done.returncode,
                                               "source_tree": r.source_tree, "build": images.build})
    path = out / "rc-subset" / (images.build + ".json")
    if done.returncode:
        raise ReportError("formal RC subset failed; inspect rc-subset stdout/stderr/details")
    verify_subset(path, images.build, passed=True)
    return path.parent


def snapshot_root(runtime) -> str:
    return "/claim/m5-t0/thala-m5-t0-" + runtime.run_id + "-report"


def complete_positive_baseline(adapter, *, release_image: str) -> dict:
    """Reusable T0-10 prerequisite; caller owns J13/J14, workload and cleanup.

    Returns only after formal RC and J25 succeed with no blocker. The seed contains
    actual RC bytes, independent Git copies and a SQLite backup, without final files.
    """
    r = adapter.runtime
    subset = run_rc_subset(adapter, release_image=release_image)
    final = finalize_evidence(adapter, fixture_binary="/usr/local/libexec/thala-m5-t0-fixture",
                              rc_subset_dir=subset)
    verify_finalized(Path(final["out"]))
    root = snapshot_root(r)
    adapter._docker("exec", "--user", "0", r.name, "mkdir", root)
    adapter._docker("exec", "--user", "0", r.name, "chown", "thala-core:thala-core", root)
    for filename in ("m5_t0_report.py", "m5_t0_blockers_core.py", "m5_t0_evidence.py", "m5_t0_upgrade.py",
                     "m5_t0_runtime.py", "m5_t0_adapter.py"):
        staged = r.run_root / filename
        shutil.copyfile(HERE / filename, staged)
        adapter._docker("cp", str(staged), r.name + ":/claim/m5-t0/" + filename)
    staged = r.run_root / "report-cohort-claim.json"
    shutil.copyfile(HERE / "fixtures/m5-t0/cohort-claim.json", staged)
    adapter._docker("cp", str(staged), r.name + ":/claim/m5-t0/report-cohort-claim.json")
    ops = r.host_root / "audit/ops.jsonl"
    adapter._docker("cp", str(ops), r.name + ":/claim/m5-t0/report-ops.jsonl")
    adapter._docker("exec", "--user", "0", r.name, "chown", "thala-core:thala-core",
                    "/claim/m5-t0/report-ops.jsonl")
    script = '''import pathlib,shutil,sqlite3,sys
root=pathlib.Path(sys.argv[1]); seed=root/'seed'; seed.mkdir()
with sqlite3.connect('file:/state/state.db?mode=ro',uri=True) as source, sqlite3.connect(seed/'state.db') as dest:
    source.backup(dest)
shutil.copytree('/git/repo',seed/'repo',symlinks=True)
shutil.copytree('/claim/m5-t0/evidence-checkout',seed/'evidence',symlinks=True)
for src,name in [('/etc/thala/daemon.json','daemon.json'),('/claim/m5-t0/report-cohort-claim.json','cohort-claim.json'),('/claim/m5-t0/report-ops.jsonl','ops.jsonl')]: shutil.copyfile(src,seed/name)
shutil.copyfile(seed/'evidence/docs/m5-exit/price-table.json',seed/'original-price.json')
(root/'prior-final').mkdir()
for name in ('report.json','report.md','follow-up-issues.json','manifest.json'):
    shutil.move(seed/'evidence/docs/m5-exit'/name,root/'prior-final'/name)
'''
    adapter._docker("exec", "--user", "thala-core", r.name, "python3", "-c", script, root)
    return {"source": SOURCE, "finalize": final, "snapshot_root": root, "build": build_id(r.source_tree)}


def run_snapshot_suite(adapter) -> dict:
    """Always export the complete snapshot and result, including failed byte comparisons."""
    r = adapter.runtime
    root = snapshot_root(r)
    execution_error = None
    try:
        adapter._docker("exec", "--user", "thala-core", r.name, "python3",
                        "/claim/m5-t0/m5_t0_report.py", "--snapshot-suite", root, timeout=900)
    except Exception:
        execution_error = traceback.format_exc()
        (r.run_root / "report-snapshot-execution-error.txt").write_text(execution_error)
    data = adapter._docker("exec", "--user", "thala-core", r.name,
                           "tar", "-czf", "-", "-C", root, ".", timeout=180)
    archive_path = r.run_root / "report-snapshot.tar.gz"
    archive_path.write_bytes(data)
    destination = r.run_root / "report-snapshot"
    destination.mkdir()
    with tarfile.open(archive_path, "r:gz") as archive:
        archive.extractall(destination, filter="data")
    result = (read(destination / "result.json") if (destination / "result.json").is_file()
              else {"passed": False, "error": "snapshot driver 未產生 result.json"})
    if execution_error:
        result.update(execution_error=execution_error, passed=False)
    return result


def m5_t0_2_rehearsal_report_deterministic_twice(adapter) -> dict:
    """Named F-T0-2 entry; requires complete_positive_baseline() on the same run."""
    return run_snapshot_suite(adapter)


def live_run(args) -> dict:
    from m5_t0_runtime import Runtime
    from m5_t0_adapter import RuntimeAdapter
    from m5_t0_workload import run_workload

    repo = HERE.parents[1]
    progress = repo / "target/m5-t0-12/progress.md"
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
        note("建立本 run runtime，執行 J2／正式 J13／J14")
        r.create()
        created = True
        result.update(run_root=str(r.run_root), image_id=r.image_id, source_tree=r.source_tree)
        a.install_harness_scenario()
        configure_fixture_owner(a)
        result["setup"] = a.install_fake_freeze(source_tree=r.source_tree,
            stamp=datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ"),
            parallel_window_secs=args.parallel_window_secs, rc_subset_fixtures=T0_RC_FIXTURES)
        note("J13／J14 通過，開始短窗口 workload")
        workload = run_workload(a, run_id=r.run_id, timeout_s=600,
                                parallel_window_secs=args.parallel_window_secs, smoke=True)
        save(r.run_root / "workload.json", workload)
        note("workload 收斂；執行本 build 正式 RC 子集與 J25 正向定稿")
        result["baseline"] = complete_positive_baseline(a, release_image=args.release_image)
        note("J25 blocker=∅；同一 snapshot 比較兩次原始 cohort 與兩份新定稿目錄")
        result["suite"] = m5_t0_2_rehearsal_report_deterministic_twice(a)
        result["passed"] = result["suite"]["passed"]
    except Exception:
        result["error"] = traceback.format_exc()
        note("FAIL：" + result["error"])
    finally:
        result["snapshot_errors"] = r._save_failure_evidence() if created else []
        if result["snapshot_errors"]:
            r.preserve_volumes_on_cleanup = True
        result["cleanup_errors"] = r.cleanup()
        if result["snapshot_errors"] or result["cleanup_errors"] or not created:
            result["passed"] = False
        save(repo / "target/m5-t0-12/acceptance.json", result)
        if created:
            save(r.run_root / "acceptance.json", result)
        note(f"完成：passed={result['passed']}；snapshot={result['snapshot_errors']}；cleanup={result['cleanup_errors']}")
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--snapshot-suite", type=Path)
    parser.add_argument("--binary", default="thala")
    parser.add_argument("--run-id")
    parser.add_argument("--image", default="thala-ci-test:t0-rehearsal-12")
    parser.add_argument("--release-image", default="thala-ci-release:t0-rehearsal-12")
    parser.add_argument("--source-tree")
    parser.add_argument("--rehearsal-branch", default="wt/m5-core/m5-t0-rehearsal-12")
    parser.add_argument("--parallel-window-secs", type=int, default=120)
    args = parser.parse_args()
    if args.snapshot_suite:
        result = snapshot_suite(args.snapshot_suite, args.binary)
    else:
        if not args.run_id or not args.source_tree or not 1 <= args.parallel_window_secs < 1800:
            parser.error("live smoke requires --run-id, --source-tree and a window in 1..1799")
        result = live_run(args)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
