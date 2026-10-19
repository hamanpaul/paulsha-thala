#!/usr/bin/env python3
"""Generate the image-owned default DaemonConfig from shipped command tables."""

import json
import pathlib
import sys


def main() -> int:
    if len(sys.argv) != 3:
        raise SystemExit("usage: generate-default-config.py <harness-dir> <output>")

    harness_dir = pathlib.Path(sys.argv[1])
    output = pathlib.Path(sys.argv[2])
    # The container launch path leases from uid_pools; persona_uids alone is Local-only.
    # Use the same image-owned assignments that create-accounts.py consumes.
    uid_pairs = {}
    for raw_line in pathlib.Path(__file__).with_name("uids.env").read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if line and not line.startswith("#"):
            key, value = line.split("=", 1)
            uid_pairs[key] = [[int(uid), int(uid)] for uid in value.split()]
    uid_pools = {
        name: uid_pairs[f"THALA_{name.upper()}_UIDS"]
        for name in ("planner", "builder", "reviewer", "candidate_test")
    }
    harness_tables = [
        json.loads((harness_dir / f"{name}.json").read_text(encoding="utf-8"))
        for name in ("codex", "claude", "agy")
    ]
    config = {
        "paths": {
            "state_dir": "/state",
            "state_db": "/state/state.db",
            "runtime_root": "/claim/runtime",
            "worktree_root": "/claim/worktrees",
            "isolation_root": "/claim/isolation",
            "job_home_root": "/claim/job-homes",
            "skill_mount_root": "/claim/skill-mounts",
            "skills_root": "/skills/current",
            "skill_cache_root": "/claim/skill-cache",
            "credential_source_home": "/run/thala-cred-src",
            "monitor_endpoint": "/state/monitor.sock",
            "release_root": "/releases",
            "credential_source_dir": "/run/thala-cred-src",
            "credential_cache_dir": "/run/thala/cred",
            "candidate_test_root": "/claim/candidate-test",
            "job_tmp_root": "/claim/tmp",
            "attempt_objects_root": "/claim/attempt-objects",
            "release_probe_root": "/claim/release-probe",
            "import_quarantine_root": "/git/.thala-import",
        },
        "repo_dir": "/git/repo",
        "harness_tables": harness_tables,
        "harness_executables": {},
        "persona_uids": {name: uid_pools[name][0] for name in ("planner", "builder", "reviewer")},
        "uid_pools": uid_pools,
        "core_uid": uid_pairs["THALA_CORE_UID"][0],
        "same_uid_execution_enabled": False,
        "discovery_concurrency": 3,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {"planner": 900, "builder": 3600, "reviewer": 1800},
        "gate_timeout_secs": 3600,
        "straggler_grace_secs": 10,
        "kill_grace_secs": 10,
        "retention_secs": 3600,
        "tick_interval_ms": 1000,
        "worktree_capacity": 8,
        "job_git_identity": ["Thala Agent", "agent@localhost"],
        "powershell_bin": "/usr/bin/pwsh",
        "inherited_env": {
            "PATH": "/opt/harness/bin:/opt/node/bin:/opt/rust/cargo/bin:/opt/thala/bin:/usr/local/bin:/usr/bin:/bin",
            "RUSTUP_HOME": "/opt/rust/rustup",
        },
        "toolchain_executables": {
            "cargo": "/opt/rust/cargo/bin/cargo",
            "rustc": "/opt/rust/cargo/bin/rustc",
            "git": "/usr/bin/git",
            "python3": "/usr/bin/python3",
            "node": "/opt/node/bin/node",
        },
        "deployment": "container",
        "repo_id": "",
        "discovery_interval_secs": 600,
        "skill_scan_interval_secs": 60,
        "credential_poll_secs": 30,
        "discovery_uid": uid_pairs["THALA_DISCOVERY_UID"][0],
        "forge_uid": uid_pairs["THALA_FORGE_UID"][0],
        "api_budget_limits": {},
        "docker_api_reachable_ack": False,
        "docker_probe_secs": 300,
        "release_probe_uid": uid_pairs["THALA_RELEASE_PROBE_UID"][0],
        "release_probe_timeout_secs": 10,
        "storage_probe_secs": 30,
        "quota_reservation_pct": {"planner": 2, "builder": 5, "reviewer": 3},
        "weekly_quota_ttl_secs": 21600,
        "forge": None,
        "disk": {
            "warn_bytes": 107374182400,
            "critical_bytes": 10737418240,
            "critical_pauses_launch": True,
        },
        "release_health_secs": 120,
        "backup_keep": 3,
        "log_file_max_bytes": 52428800,
        "object_import_timeout_secs": 120,
    }
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
