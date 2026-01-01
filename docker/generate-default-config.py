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
VERTEX_PROFILE = "google-vertex"
API_PROFILE_NAMES = {PI_PROFILE, VERTEX_PROFILE}
API_PROFILE_ENV_KEYS = {
    PI_PROFILE: set(),
    VERTEX_PROFILE: {"GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_LOCATION"},
}
U64_MAX = 0xFFFFFFFFFFFFFFFF

# m4-wp14c-codex-sandbox-rulings: the container (cap-drop=ALL, no-new-privileges) cannot create
# the user namespace codex's bubblewrap-based workspace-write sandbox needs, so every shell
# command fails. The image-owned container config therefore launches codex with
# danger-full-access and relies on Thala's outer isolation. The shipped table (used by local
# deployments) keeps workspace-write; no container security setting is relaxed.
CODEX_CONTAINER_SANDBOX = "danger-full-access"


SCHEDULING_POLICY_NAME = "scheduling.json"


def default_scheduling_policy_path():
    """倉庫內為 ../config/scheduling.json；image 內與腳本同目錄。"""
    here = pathlib.Path(__file__).resolve().parent
    for candidate in (here.parent / "config" / SCHEDULING_POLICY_NAME, here / SCHEDULING_POLICY_NAME):
        if candidate.is_file():
            return candidate
    return here.parent / "config" / SCHEDULING_POLICY_NAME


def derive_capability_tiers(path):
    """tier 與角色只以 scheduling.json 為準；預設 capability_tiers 由其 models 推導。"""
    policy = json.loads(path.read_text(encoding="utf-8"))
    return {
        "revision": policy["revision"],
        "entries": [
            {
                "agent_model": dict(m["agent_model"]),
                "tier": m["tier"],
                "evidence_source": m["evidence_source"],
                "evidence_revision": m["evidence_revision"],
            }
            for m in policy["models"]
        ],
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


CONCURRENCY_KEYS = {"global", "default_per_subscription", "per_subscription", "per_provider"}
PROVIDER_KEYS = {"anthropic", "google_vertex", "open_ai", "copilot", "github"}


def _positive_int(value):
    return isinstance(value, int) and not isinstance(value, bool) and 0 < value <= 0xFFFFFFFF


def _credential_shaped(value):
    patterns = (
        r"sk-[A-Za-z0-9_-]{20,}",
        r"ghp_[A-Za-z0-9]{30,}",
        r"github_pat_[A-Za-z0-9_]{20,}",
        r"AIza[A-Za-z0-9_-]{35}",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
    )
    return any(re.search(pattern, value) for pattern in patterns)


def _parse_profile_units(raw, flag):
    profile, separator, units = raw.partition("=")
    if (
        not separator
        or profile not in API_PROFILE_NAMES
        or len(units) > 20
        or re.fullmatch(r"[0-9]+", units) is None
    ):
        raise ValueError(f"invalid {flag}; expected PROFILE=UNITS for a shipped API profile")
    parsed = int(units)
    if parsed > U64_MAX:
        raise ValueError(f"invalid {flag}; units must fit an unsigned 64-bit integer")
    return profile, parsed


def _parse_provider_env(raw):
    profile, separator, assignment = raw.partition(":")
    key, equals, value = assignment.partition("=")
    if not separator or not equals or profile not in API_PROFILE_NAMES:
        raise ValueError("invalid --provider-env; expected PROFILE:KEY=VALUE for a shipped API profile")
    if key not in API_PROFILE_ENV_KEYS[profile]:
        raise ValueError("invalid --provider-env key for the selected API profile")
    if not value or any(character in value for character in "\n\r\0"):
        raise ValueError("invalid --provider-env value")
    if _credential_shaped(value):
        raise ValueError("invalid --provider-env value: credential-shaped values are not allowed")
    return profile, key, value


def load_concurrency_limits(path):
    """Load and shape-check a ConcurrencyLimitRecord JSON file (config.rs: positive u32 limits)."""
    try:
        value = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ValueError(f"cannot read file: {type(error).__name__}") from None
    if not isinstance(value, dict):
        raise ValueError("top level must be a JSON object")
    unknown = set(value) - CONCURRENCY_KEYS
    if unknown:
        raise ValueError(f"unknown key: {sorted(unknown)[0]!r}")
    for key in ("global", "default_per_subscription"):
        if not _positive_int(value.get(key)):
            raise ValueError(f"{key}: must be a positive integer")
    for key in ("per_subscription", "per_provider"):
        table = value.get(key, {})
        if not isinstance(table, dict):
            raise ValueError(f"{key}: must be an object")
        for name, limit in table.items():
            if key == "per_provider" and name not in PROVIDER_KEYS:
                raise ValueError(f"per_provider: unknown provider {name!r}")
            if not _positive_int(limit):
                raise ValueError(f"{key}.{name}: must be a positive integer")
    return value


# m5 §9.5 第 2 點／I-CP3：copilot 出貨表 identity_pointer=null、dispatch_enabled=false（Local 用，不改）。
# 容器視圖只有 owner 明示 --copilot-enable 才翻開；dispatch_enabled=true 必須有 identity 指標，
# 出貨表未定稿時帶入 crates/thala-daemon/src/agents/copilot.rs 的 COPILOT_IDENTITY_POINTER 候選值
# （docs/m5-spikes.md SP3 第 5 點：真 JSONL 路徑由 F-COP8 實機輸出確認）。
COPILOT_IDENTITY_POINTER = "assistant.message:/data/model"

COPILOT_ENABLE_HELP = (
    "容器視圖翻開 copilot 派工（dispatch_enabled=true，identity_pointer 未定稿時帶入候選 "
    + COPILOT_IDENTITY_POINTER
    + "）。前置：owner 已依 m5-owner-3a 啟用 copilot 非互動呼叫；用於 RC 上跑 F-COP8，"
    "F-COP8 通過後 T1 凍結才可用 route_version=full。未給則維持出貨表停派。"
    "discovery 回 owner_disabled 時 eligibility 與 launch recheck 仍拒派（F-COP2）。"
    "出貨表本身不變。"
    "啟用時宣告 Copilot 免費額度查詢端點。"
)

PI_ENABLE_HELP = (
    "容器視圖翻開 pi 派工（dispatch_enabled=true）。依據：m4 §14.5 的 O-01 到位與 F-B7 實機證據"
    "（anthropic profile）；google-vertex profile 另須 owner 填 provider_env 與 API budget（Q-A12），"
    "實機驗收為 F-VTX8。未給則維持出貨表與映像預設停派。出貨表本身不變。"
)


def container_harness_table(table, codex_accepted=False, copilot_enabled=False, pi_enabled=False):
    """Return the container-deployment view of a shipped harness table."""
    harness = table.get("harness")
    if harness == "copilot":
        if not copilot_enabled:
            return table
        pointer = table.get("identity_pointer") or COPILOT_IDENTITY_POINTER
        commands = {**table["commands"], "free_quota": ["https://api.github.com/copilot_internal/user"]}
        return {**table, "dispatch_enabled": True, "identity_pointer": pointer, "commands": commands}
    if harness == "pi":
        return {**table, "dispatch_enabled": True} if pi_enabled else table
    if harness != "codex":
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
    parser.add_argument("--measurement-input", type=pathlib.Path, help="typed frozen measurement input")
    parser.add_argument("--measurement-policy", type=pathlib.Path, help="complete non-secret API profiles and budgets")
    parser.add_argument("--codex-acceptance", type=pathlib.Path)
    parser.add_argument("--scheduling-policy", type=pathlib.Path, default=default_scheduling_policy_path(), help="預設 capability_tiers 的推導來源")
    parser.add_argument("--copilot-enable", action="store_true", help=COPILOT_ENABLE_HELP)
    parser.add_argument("--pi-enable", action="store_true", help=PI_ENABLE_HELP)
    parser.add_argument("--egress-allowlist", type=pathlib.Path, metavar="FILE")
    parser.add_argument("--concurrency-limits", type=pathlib.Path, metavar="FILE")
    parser.add_argument("--owner-git-identity", action="append", default=[], metavar="EMAIL")
    parser.add_argument("--repo-id", default="", metavar="ID")
    # m6 A2-1：路徑一律由這兩個前綴推導；預設值即容器布局（輸出與引入前逐欄相同）。
    parser.add_argument("--root-prefix", default="", metavar="DIR", help="prefix for state/claim/run/release/repo paths")
    parser.add_argument("--program-prefix", default="/opt", metavar="DIR", help="prefix for harness, node, rust and thala program trees")
    # m6 A3-3（設計 §3.4）：同 UID 模式，資料根目錄 S 與暫存根目錄 R 須同時明列。
    parser.add_argument("--same-uid-root", metavar="S", help="同 UID 模式的資料根目錄（絕對路徑，須與 --same-uid-run 併用）")
    parser.add_argument("--same-uid-run", metavar="R", help="同 UID 模式的暫存根目錄（絕對路徑，須與 --same-uid-root 併用）")
    parser.add_argument("--docker-api-reachable-ack", action="store_true", help="owner 明確接受 agent job 可經 Docker 取得主機 root 等效權限（owner 2026-12-16 Q31）；須與同 UID 旗標併用")
    parser.add_argument("--monitor-consumer-endpoint", metavar="PATH", help="monitor consumer 的絕對路徑，須與 --monitor-consumer-gid 併用")
    parser.add_argument("--monitor-consumer-gid", type=int, metavar="GID", help="monitor consumer 的正整數群組 ID，須與 --monitor-consumer-endpoint 併用")
    parser.add_argument("--managed-release", action="store_true", help="正式直接部署啟用 managed release，須與同 UID 旗標併用")
    parser.add_argument("--forge-repo", action="append", default=[], metavar="OWNER/REPO")
    parser.add_argument("--forge-hourly-limit", type=int, default=20)
    parser.add_argument("--forge-periodic-secs", type=int, default=3600)
    parser.add_argument("--jev-monthly-cap", metavar="MICROS|unlimited")
    parser.add_argument("--price-table-path", type=pathlib.Path, metavar="PATH")
    parser.add_argument("--api-budget", action="append", default=[], metavar="PROFILE=KILOTOKENS")
    parser.add_argument("--api-reserve", action="append", default=[], metavar="PROFILE=N")
    parser.add_argument("--provider-env", action="append", default=[], metavar="PROFILE:KEY=VALUE")
    args = parser.parse_args()
    if (args.monitor_consumer_endpoint is None) != (args.monitor_consumer_gid is None):
        parser.error("--monitor-consumer-endpoint and --monitor-consumer-gid must be given together")
    if args.monitor_consumer_endpoint is not None and not args.monitor_consumer_endpoint.startswith("/"):
        parser.error("--monitor-consumer-endpoint must be an absolute path")
    if args.monitor_consumer_gid is not None and args.monitor_consumer_gid <= 0:
        parser.error("--monitor-consumer-gid must be a positive integer")
    harness_dir = args.harness_dir
    output = args.output
    same_uid = args.same_uid_root is not None or args.same_uid_run is not None
    if args.docker_api_reachable_ack and not same_uid:
        parser.error("--docker-api-reachable-ack requires --same-uid-root and --same-uid-run")
    if args.managed_release and not same_uid:
        parser.error("--managed-release requires --same-uid-root and --same-uid-run")
    if same_uid:
        if args.same_uid_root is None or args.same_uid_run is None:
            parser.error("--same-uid-root and --same-uid-run must be given together")
        for label, value in (("--same-uid-root", args.same_uid_root), ("--same-uid-run", args.same_uid_run)):
            if not value.startswith("/"):
                parser.error(f"{label} must be an absolute path")
        if args.codex_acceptance is not None:
            parser.error("--same-uid-root cannot be combined with --codex-acceptance")
    codex_accepted = codex_acceptance_valid(args.codex_acceptance)
    egress_allowlist = None
    if args.egress_allowlist is not None:
        try:
            egress_allowlist = load_egress_allowlist(args.egress_allowlist)
        except ValueError as error:
            parser.error(f"invalid egress allowlist: {error}")
    concurrency_limits = None
    if args.concurrency_limits is not None:
        try:
            concurrency_limits = load_concurrency_limits(args.concurrency_limits)
        except ValueError as error:
            parser.error(f"invalid concurrency limits: {error}")
    for identity in args.owner_git_identity:
        if re.fullmatch(r"[^@\s]+@[^@\s]+", identity) is None:
            parser.error("invalid --owner-git-identity (expected an email address)")
    if args.repo_id != "" and (re.fullmatch(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)?", args.repo_id) is None
                               or any(part in (".", "..") for part in args.repo_id.split("/"))):
        parser.error("invalid --repo-id")
    judgment_monthly_cap = 0
    if args.jev_monthly_cap is not None:
        if args.jev_monthly_cap == "unlimited":
            judgment_monthly_cap = "unlimited"
        elif len(args.jev_monthly_cap) <= 20 and re.fullmatch(r"[0-9]+", args.jev_monthly_cap):
            judgment_monthly_cap = int(args.jev_monthly_cap)
            if judgment_monthly_cap > U64_MAX:
                parser.error("invalid --jev-monthly-cap; MICROS must fit an unsigned 64-bit integer")
        else:
            parser.error("invalid --jev-monthly-cap; expected MICROS or unlimited")
    api_budget_limits = {PI_PROFILE: PI_API_BUDGET_KILO_TOKENS}
    for raw in args.api_budget:
        try:
            profile, units = _parse_profile_units(raw, "--api-budget")
        except ValueError as error:
            parser.error(str(error))
        api_budget_limits[profile] = units
    api_reserves = {
        PI_PROFILE: PI_RESERVE_KILO_TOKENS_PER_JOB,
        VERTEX_PROFILE: PI_RESERVE_KILO_TOKENS_PER_JOB,
    }
    for raw in args.api_reserve:
        try:
            profile, units = _parse_profile_units(raw, "--api-reserve")
        except ValueError as error:
            parser.error(str(error))
        api_reserves[profile] = units
    provider_env = {profile: {} for profile in API_PROFILE_NAMES}
    seen_provider_env = set()
    for raw in args.provider_env:
        try:
            profile, key, value = _parse_provider_env(raw)
        except ValueError as error:
            parser.error(str(error))
        if (profile, key) in seen_provider_env:
            parser.error("duplicate --provider-env profile key")
        seen_provider_env.add((profile, key))
        provider_env[profile][key] = value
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
    # 同 UID 模式不讀 UID 配置檔：UID 欄位一律為 None／空表。
    uid_pairs = {}
    uid_pools = {}
    if not same_uid:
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
        harness_tables.append(
            container_harness_table(
                json.loads(table_json),
                codex_accepted,
                copilot_enabled=args.copilot_enable,
                pi_enabled=args.pi_enable,
            )
        )
    root = args.same_uid_root.rstrip("/") if same_uid else args.root_prefix.rstrip("/")
    prog = args.program_prefix.rstrip("/")
    for label, value in (("--root-prefix", root), ("--program-prefix", prog)):
        if value and not value.startswith("/"):
            parser.error(f"{label} must be an absolute path")
    config = {
        "paths": {
            "state_dir": f"{root}/state",
            "state_db": f"{root}/state/state.db",
            "runtime_root": f"{root}/claim/runtime",
            "worktree_root": f"{root}/claim/worktrees",
            "isolation_root": f"{root}/claim/isolation",
            "job_home_root": f"{root}/claim/job-homes",
            "skill_mount_root": f"{root}/claim/skill-mounts",
            "skills_root": f"{root}/skills/current",
            "skill_cache_root": f"{root}/claim/skill-cache",
            "credential_source_home": f"{root}/run/thala-cred-src",
            "monitor_endpoint": f"{root}/state/monitor.sock",
            "release_root": f"{root}/releases",
            "credential_source_dir": f"{root}/run/thala-cred-src",
            "credential_cache_dir": f"{root}/run/thala/cred",
            "candidate_test_root": f"{root}/claim/candidate-test",
            "job_tmp_root": f"{root}/claim/tmp",
            "attempt_objects_root": f"{root}/claim/attempt-objects",
            "release_probe_root": f"{root}/claim/release-probe",
            "import_quarantine_root": f"{root}/git/.thala-import",
            "program_root": f"{prog}/thala",
        },
        "repo_dir": f"{root}/git/repo",
        "harness_tables": harness_tables,
        "harness_executables": {},
        "persona_uids": {} if same_uid else {name: uid_pools[name][0] for name in ("planner", "builder", "reviewer")},
        "uid_pools": uid_pools,
        "core_uid": None if same_uid else uid_pairs["THALA_CORE_UID"][0],
        "same_uid_execution_enabled": same_uid,
        "discovery_concurrency": 3,
        "launch_quota_max_age_secs": 3600,
        "job_timeout_secs": {"planner": 900, "builder": 3600, "reviewer": 1800},
        "gate_timeout_secs": 7200,
        "straggler_grace_secs": 10,
        "kill_grace_secs": 10,
        "retention_secs": 3600,
        "tick_interval_ms": 1000,
        "worktree_capacity": 8,
        "job_git_identity": ["Thala Agent", "agent@localhost"],
        "powershell_bin": "/usr/bin/pwsh",
        "inherited_env": {
            "PATH": f"{prog}/harness/bin:{prog}/node/bin:{prog}/rust/cargo/bin:{prog}/thala/bin:/usr/local/bin:/usr/bin:/bin",
            "RUSTUP_HOME": f"{prog}/rust/rustup",
        },
        "toolchain_executables": {
            "cargo": f"{prog}/rust/cargo/bin/cargo",
            "rustc": f"{prog}/rust/cargo/bin/rustc",
            "git": "/usr/bin/git",
            "python3": "/usr/bin/python3",
            "node": f"{prog}/node/bin/node",
        },
        "deployment": "local" if same_uid else "container",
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
                "monthly_cost_cap_micros": judgment_monthly_cap,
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
        "capability_tiers": derive_capability_tiers(args.scheduling_policy),
        "repo_id": args.repo_id,
        "discovery_interval_secs": 600,
        "skill_scan_interval_secs": 60,
        "credential_poll_secs": 30,
        "discovery_uid": None if same_uid else uid_pairs["THALA_DISCOVERY_UID"][0],
        "forge_uid": None if same_uid else uid_pairs["THALA_FORGE_UID"][0],
        "judgment_uid": None if same_uid else uid_pairs["THALA_JUDGMENT_UID"][0],
        "judgment_proxy_uid": None if same_uid else uid_pairs["THALA_JUDGMENT_PROXY_UID"][0],
        # pi API budget (T-23 unit: kilo_tokens), m4-wp14-vendor-rulings: the owner set
        # USD 200 per month. Converted at Haiku 5.5's highest per-token price (output above a
        # 100K prompt, USD 2.50 per million tokens) times the 1.1 inference_geo multiplier:
        # 200 / 2.75 = 72.7M tokens, rounded down to 72,000 kilo_tokens so it cannot overspend.
        # The owner may raise it later (docs/runbook/j2.md).
        "api_budget_limits": api_budget_limits,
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
                "reserve_units_per_job": api_reserves[PI_PROFILE],
                "budget_version": 1,
            },
            {
                "profile": VERTEX_PROFILE,
                "endpoint": "google_vertex",
                # Recorded only: pi actual endpoint is determined by SDK (SP2 conclusion).
                "base_url": "https://aiplatform.googleapis.com",
                "models": ["gemini-4-argon"],
                "key_file": "pi/vertex-key",
                "unit_kind": "kilo_tokens",
                # 待 owner 依 Q-A12 定案
                "reserve_units_per_job": api_reserves[VERTEX_PROFILE],
                "budget_version": 1,
                "provider_env": provider_env[VERTEX_PROFILE],
            },
        ],
        "docker_api_reachable_ack": False,
        "docker_probe_secs": 300,
        "release_probe_uid": None if same_uid else uid_pairs["THALA_RELEASE_PROBE_UID"][0],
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
    if args.managed_release:
        config["managed_release"] = True
    if same_uid:
        for name in ("cargo-clippy", "cargo-fmt", "clippy-driver", "rustdoc", "rustfmt"):
            config["toolchain_executables"][name] = f"{prog}/rust/cargo/bin/{name}"
        # 主機上的 /proc/net 取樣涵蓋整個主機；同 UID 部署不跑 M5 試跑。
        config["egress_sampling"] = False
        config["docker_api_reachable_ack"] = args.docker_api_reachable_ack
        # 設計 §3.4：憑證來源與快取明列，避免觸發 load_config 的 Local 預設改寫；不啟用 provider。
        config["paths"]["credential_source_home"] = f"{root}/credential-source"
        config["paths"]["credential_source_dir"] = f"{root}/credential-source"
        config["paths"]["credential_cache_dir"] = f"{args.same_uid_run.rstrip('/')}/cred"
        config["judgment_providers"] = []
    if args.measurement_input is not None:
        if args.measurement_policy is None:
            parser.error("--measurement-input requires --measurement-policy")
        data = json.loads(args.measurement_input.read_text(encoding="utf-8"))
        policy = json.loads(args.measurement_policy.read_text(encoding="utf-8"))
        if data.get("schema_version") != 1:
            parser.error("invalid measurement input schema")
        config["capability_tiers"] = data["tier_set"]
        config["api_profiles"] = policy["api_profiles"]
        config["api_budget_limits"] = policy["api_budget_limits"]
        for table in config["harness_tables"]:
            models = [m["model"] for m in data["required_routes"] if m["harness"] == table["harness"]]
            table["models"] = models
            table["dispatch_enabled"] = bool(models)
        if any(m["harness"] == "codex" for m in data["required_routes"]) and not codex_accepted:
            parser.error("measurement Codex route requires acceptance")
    elif args.measurement_policy is not None:
        parser.error("--measurement-policy requires --measurement-input")
    if egress_allowlist is not None:
        config["egress_allowlist"] = egress_allowlist
    if concurrency_limits is not None:
        config["concurrency_limits"] = concurrency_limits
    if args.monitor_consumer_endpoint is not None:
        config["monitor_consumer"] = {"endpoint": args.monitor_consumer_endpoint, "gid": args.monitor_consumer_gid}
    if args.price_table_path is not None:
        config["price_table_path"] = str(args.price_table_path)
    if args.owner_git_identity:
        config["owner_git_identities"] = list(args.owner_git_identity)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
