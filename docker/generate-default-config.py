#!/usr/bin/env python3
"""Generate the image-owned default DaemonConfig from shipped command tables."""

import argparse
import json
import pathlib
import re

# The single M4 pi API profile (provider Anthropic, model claude-haiku-5-5 for testing).
PI_PROFILE = "anthropic"
PI_API_BUDGET_KILO_TOKENS = 72000
PI_RESERVE_KILO_TOKENS_PER_JOB = 200

# m4-wp14c-codex-sandbox-rulings: the container (cap-drop=ALL, no-new-privileges) cannot create
# the user namespace codex's bubblewrap-based workspace-write sandbox needs, so every shell
# command fails. The image-owned container config therefore launches codex with
# danger-full-access and relies on Thala's outer isolation. The shipped table (used by local
# deployments) keeps workspace-write; no container security setting is relaxed.
CODEX_CONTAINER_SANDBOX = "danger-full-access"


# m5-owner-63/-69: Tier3 remains reviewer-only. Codex luna is Tier2 only after
# WP18 RC acceptance is registered (replaces m5-owner-62 exclusion).
TIER_TABLE_REVISION = "m5-owner-63"
CODEX_TIER_TABLE_REVISION = "m5-owner-69"


def tier_entry(harness, model, tier, revision=TIER_TABLE_REVISION):
    return {
        "agent_model": {"harness": harness, "model": model},
        "tier": tier,
        "evidence_source": "owner_assignment",
        "evidence_revision": revision,
    }


def codex_acceptance_valid(path):
    """Host registration only; preflight additionally binds rc_build_id to T1 freeze."""
    if path is None:
        return False
    try:
        record = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if not isinstance(record, dict):
        return False
    return (
        all(record.get(key) == "Pass" for key in ("f_cdx4", "uid_recheck", "f_egr9"))
        and all(isinstance(record.get(key), str) and re.fullmatch(r"[0-9a-f]{64}", record[key])
                for key in ("rc_build_id", "evidence_digest"))
        and all(isinstance(record.get(key), str) and record[key].strip()
                for key in ("registered_by", "registered_at"))
    )


EGRESS_HARNESSES = ("codex", "claude", "agy", "pi", "copilot")


def load_egress_allowlist(path):
    """Load and shape-check a harness -> hostnames JSON file (m5 D-5). No hostnames live here.

    trial_sampler resolves each entry with an exact DNS lookup, so wildcards are rejected.
    Raises ValueError with a message that never echoes file content beyond key names.
    """
    try:
        value = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ValueError(f"cannot read file: {type(error).__name__}") from None
    if not isinstance(value, dict):
        raise ValueError("top level must be a JSON object")
    result = {}
    for harness, hosts in value.items():
        if harness not in EGRESS_HARNESSES:
            raise ValueError(f"unknown harness key: {harness!r}")
        if not isinstance(hosts, list) or not hosts:
            raise ValueError(f"{harness}: must be a non-empty array")
        for host in hosts:
            if (
                not isinstance(host, str)
                or re.fullmatch(r"[a-z0-9]([a-z0-9.-]*[a-z0-9])?", host) is None
                or ".." in host
            ):
                raise ValueError(f"{harness}: invalid hostname entry")
        result[harness] = list(hosts)
    return result


def container_harness_table(table, codex_accepted=False):
    """Return the container-deployment view of a shipped harness table."""
    if table.get("harness") != "codex":
        return table
    argv = list(table["launch_argv"])
    index = argv.index("--sandbox")
    if argv[index + 1] != "workspace-write":
        raise SystemExit("codex launch_argv no longer carries --sandbox workspace-write")
    argv[index + 1] = CODEX_CONTAINER_SANDBOX
    # WP10-0 confirmed Codex 0.162.1 accepts these depth flags after `exec`.
    exec_index = argv.index("exec")
    argv[exec_index + 1 : exec_index + 1] = [
        "--disable",
        "plugins",
        "--disable",
        "remote_plugin",
        "--disable",
        "apps",
    ]
    # m5-owner-5/-62 established fail-closed container stop; m5-owner-69 allows
    # enabling only after WP18 evidence is accepted and registered.
    return {**table, "launch_argv": argv, "dispatch_enabled": bool(codex_accepted)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("harness_dir", type=pathlib.Path)
    parser.add_argument("output", type=pathlib.Path)
    parser.add_argument("--codex-acceptance", type=pathlib.Path)
    parser.add_argument("--egress-allowlist", type=pathlib.Path, metavar="FILE")
    parser.add_argument("--forge-repo", action="append", default=[], metavar="OWNER/REPO")
    parser.add_argument("--forge-hourly-limit", type=int, default=20)
    parser.add_argument("--forge-periodic-secs", type=int, default=3600)
    args = parser.parse_args()
    harness_dir = args.harness_dir
    output = args.output
    codex_accepted = codex_acceptance_valid(args.codex_acceptance)
    egress_allowlist = None
    if args.egress_allowlist is not None:
        try:
            egress_allowlist = load_egress_allowlist(args.egress_allowlist)
        except ValueError as error:
            parser.error(f"invalid egress allowlist: {error}")
    for repo_slug in args.forge_repo:
        if re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo_slug) is None:
            parser.error(f"invalid forge repo slug: {repo_slug!r}")
    forge_repos = set(args.forge_repo)
    if len(forge_repos) > 1:
        parser.error("forge config supports only one distinct repository")
    forge = None
    if forge_repos:
        if not 0 <= args.forge_hourly_limit <= 0xFFFFFFFF:
            parser.error("--forge-hourly-limit must fit an unsigned 32-bit integer")
        if not 0 <= args.forge_periodic_secs <= 0xFFFFFFFFFFFFFFFF:
            parser.error("--forge-periodic-secs must fit an unsigned 64-bit integer")
        forge = {
            "repo_slug": next(iter(forge_repos)),
            "token_file": "forge/token",
            "hourly_request_limit": args.forge_hourly_limit,
            "periodic_secs": args.forge_periodic_secs,
        }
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
    harness_tables = []
    for name in ("codex", "claude", "agy", "pi", "copilot"):
        table_path = harness_dir / f"{name}.json"
        try:
            table_json = table_path.read_text(encoding="utf-8")
        except FileNotFoundError:
            raise SystemExit(
                f"generate-default-config: missing shipped harness table: {table_path}"
            ) from None
        harness_tables.append(container_harness_table(json.loads(table_json), codex_accepted))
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
        # m5 §4.12／§9.3：容器預設開啟 /proc/net 取樣器（core_loop 每 tick 呼叫 sampler_tick）。
        "egress_sampling": True,
        # m5 §4.12／§4.11a／§10.5（r4、r5；m5-owner-14、-16、-22、-23、-24、-58）。
        # 容器預設：shadow 錄製開啟；jev 列的 monthly_cost_cap_micros 預設 0＝不註冊，
        # owner 填 "unlimited" 或正數後才啟用（WP14-0 裁決 3 (a)）。Local 設定不含此區塊。
        "shadow_recording": True,
        "judgment_providers": [
            {
                "provider_id": "jev",
                "kind": "jev",
                "model": "jev-latest",
                "qualification": {
                    "model_rev": "jev-latest",
                    "criteria_rev": "m5-q-1",
                    "schema_rev": "m5-outbound-1",
                    "domain": "thala",
                    "dataset_rev": "m5-dataset-1",
                },
                "question_revision": "m5-q-1",
                "credential_file": "jev/key",
                "points": [
                    "sizing_and_usage_forecast",
                    "agent_model_selection",
                    "cost_control_option_evaluation",
                    "model_capability_evidence",
                ],
                "timeout_ms": 20000,
                "connect_timeout_ms": 5000,
                "max_attempts": 2,
                "max_calls_per_hour": 120,
                "monthly_cost_cap_micros": 0,
                "per_call_upper_bound_micros": 300,
            },
        ],
        "shadow_routes": {
            "sizing_and_usage_forecast": "jev",
            "agent_model_selection": "jev",
            "cost_control_option_evaluation": "jev",
            "model_capability_evidence": "jev",
        },
        "judgment_proxy_port": 39443,
        "shadow_queue_capacity": 1024,
        "reviewer_tier_rule": "reviewer_above_builder",
        "capability_tiers": {
            "revision": CODEX_TIER_TABLE_REVISION if codex_accepted else TIER_TABLE_REVISION,
            "entries": [
                tier_entry("claude", "claude-haiku-5-5", "tier1"),
                tier_entry("copilot", "mai-code-1.1-flash", "tier1"),
                tier_entry("pi", "gemini-4-argon", "tier2"),
                tier_entry("claude", "claude-sonnet-5-5", "tier3"),
            ] + ([tier_entry("codex", "gpt-6-luna", "tier1", CODEX_TIER_TABLE_REVISION)] if codex_accepted else []),
        },
        "repo_id": "",
        "discovery_interval_secs": 600,
        "skill_scan_interval_secs": 60,
        "credential_poll_secs": 30,
        "discovery_uid": uid_pairs["THALA_DISCOVERY_UID"][0],
        "forge_uid": uid_pairs["THALA_FORGE_UID"][0],
        # pi API budget (T-23 unit: kilo_tokens), m4-wp14-vendor-rulings: the owner set
        # USD 200 per month. Converted at Haiku 5.5's highest per-token price (output above a
        # 100K prompt, USD 2.50 per million tokens) times the 1.1 inference_geo multiplier:
        # 200 / 2.75 = 72.7M tokens, rounded down to 72,000 kilo_tokens so it cannot overspend.
        # The owner may raise it later (docs/runbook/j2.md).
        "api_budget_limits": {PI_PROFILE: PI_API_BUDGET_KILO_TOKENS},
        "api_profiles": [
            {
                "profile": PI_PROFILE,
                "endpoint": "anthropic",
                # Recorded only: pi always calls the official Anthropic endpoint (M4 supports
                # no other endpoint; m4-wp14-vendor-r1-rulings (3)).
                "base_url": "https://api.anthropic.com",
                "models": ["claude-haiku-5-5"],
                "key_file": "pi/key",
                "unit_kind": "kilo_tokens",
                "reserve_units_per_job": PI_RESERVE_KILO_TOKENS_PER_JOB,
                "budget_version": 1,
            },
            {
                "profile": "google-vertex",
                "endpoint": "google_vertex",
                # Recorded only: pi actual endpoint is determined by SDK (SP2 conclusion).
                "base_url": "https://aiplatform.googleapis.com",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                # 待 owner 依 Q-A12 定案
                "reserve_units_per_job": PI_RESERVE_KILO_TOKENS_PER_JOB,
                "budget_version": 1,
                "provider_env": {},
            },
        ],
        "docker_api_reachable_ack": False,
        "docker_probe_secs": 300,
        "release_probe_uid": uid_pairs["THALA_RELEASE_PROBE_UID"][0],
        "release_probe_timeout_secs": 10,
        "storage_probe_secs": 30,
        "quota_reservation_pct": {"planner": 2, "builder": 5, "reviewer": 3},
        "weekly_quota_ttl_secs": 21600,
        "forge": forge,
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
    if egress_allowlist is not None:
        config["egress_allowlist"] = egress_allowlist
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
