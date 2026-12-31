#!/usr/bin/env python3
# a0doc-r4 §0.3 的直接部署位置與 thala-ctl 設定：
# THALA_DEPLOYMENT：部署種類 direct。以 --container 產生單一帳號容器的 container-shared。
# THALA_HOST_ROOT：設定目錄 C，也是操作紀錄位置。
# THALA_DIRECT_CONFIG：C/daemon.json，對應 unit 的 THALA_CONFIG。
# THALA_DIRECT_UNIT：instance 的 user unit。
# THALA_DIRECT_RUN_DIR：R，對應 unit 的 THALA_RUN_DIR 與 credential_cache_dir。
# THALA_DIRECT_RUNTIMES：runtime 目錄 P，對應 program_root 的 P/current/thala。
import argparse
import json
import os
import re
import shlex
import stat
import subprocess
import sys
import tempfile


def fail(message):
    raise ValueError(message)


def build(args, uid):
    if uid == 0:
        fail("不可使用 root 執行")
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,31}", args.instance):
        fail("instance 格式不符")
    for name, path in (("config", args.config), ("runtimes-dir", args.runtimes_dir)):
        if not re.fullmatch(r"/[A-Za-z0-9._/@+-]+", path):
            fail(name + " 路徑格式不符")
    # 單一帳號容器的程式在 image 內，暫存在容器的 tmpfs。
    run_dir = "/run/thala" if args.container else f"/run/user/{uid}/thala-{args.instance}"
    program = "/opt/thala" if args.container else args.runtimes_dir + "/current/thala"
    unit = f"thala-{args.instance}.service"
    with open(args.config, encoding="utf-8") as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != uid or info.st_mode & 0o077:
            fail("daemon.json 擁有者或權限不符")
        config = json.load(source)
    for key, expected in (("deployment", "local"), ("same_uid_execution_enabled", True), ("managed_release", True)):
        if type(config.get(key)) is not type(expected) or config.get(key) != expected:
            fail("daemon.json " + key + " 不符")
    paths = config.get("paths")
    if not isinstance(paths, dict):
        fail("daemon.json paths 不符")
    for key, expected in (("program_root", program), ("credential_cache_dir", run_dir + "/cred")):
        if paths.get(key) != expected:
            fail("daemon.json paths." + key + " 不符")
    if args.container:
        check_container_paths(args.config, config)
        return environment(args, "container-shared", unit, run_dir)
    result = subprocess.run([args.systemctl, "--user", "show", "-p", "LoadState", "-p", "Environment", unit], capture_output=True, text=True, check=False)
    if result.returncode:
        fail("systemctl 查詢失敗: " + result.stderr.strip())
    properties = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
    state = properties.get("LoadState")
    if state == "not-found":
        print("unit 尚未安裝，略過 Environment 檢查", file=sys.stderr)
    elif state == "loaded":
        loaded = {}
        for item in shlex.split(properties.get("Environment", "")):
            if "=" in item:
                key, value = item.split("=", 1)
                loaded[key] = value
        for key, expected in (("THALA_CONFIG", args.config), ("THALA_RUN_DIR", run_dir)):
            if loaded.get(key) != expected:
                fail("unit Environment " + key + " 不符")
    else:
        fail("unit LoadState 無效: " + str(state))
    return environment(args, "direct", unit, run_dir)


def check_container_paths(path, config):
    # 只有設定目錄與資料目錄會掛進容器，其他路徑在容器內不存在。
    paths = config["paths"]
    data = os.path.dirname(str(paths.get("state_dir", "")))
    used = {key: value for key, value in paths.items() if key not in ("program_root", "credential_cache_dir")}
    used["repo_dir"] = config.get("repo_dir")
    used["monitor_consumer.endpoint"] = (config.get("monitor_consumer") or {}).get("endpoint")
    for repo in config.get("repos") or []:
        used["repos." + str(repo.get("repo_id"))] = repo.get("repo_dir")
    outside = [key for key, value in used.items()
               if value and not os.path.normpath(str(value)).startswith(data + "/")]
    if not data.startswith("/") or data == "/" or outside:
        fail("daemon.json 的資料路徑必須在同一個目錄下: " + ", ".join(outside))
    if not re.fullmatch(r"/[A-Za-z0-9._/@+-]+", data):
        fail("資料目錄路徑格式不符")
    root = os.path.dirname(path)
    if os.path.basename(root) != "config":
        fail("daemon.json 必須放在專用的 config 目錄，例如 C/config/daemon.json")
    if os.path.commonpath([root, data]) in (root, data):
        fail("設定目錄與資料目錄不可互相包含")


def host_root(args):
    # 單一帳號容器會掛載 config 目錄，操作紀錄與 ctl.env 放在上一層。
    directory = os.path.dirname(args.config)
    return os.path.dirname(directory) if args.container else directory


def environment(args, deployment, unit, run_dir):
    return (f"THALA_DEPLOYMENT={deployment}\nTHALA_HOST_ROOT={host_root(args)}\n"
            f"THALA_DIRECT_CONFIG={args.config}\nTHALA_DIRECT_UNIT={unit}\n"
            f"THALA_DIRECT_RUN_DIR={run_dir}\nTHALA_DIRECT_RUNTIMES={args.runtimes_dir}\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("write", "check"))
    parser.add_argument("--instance", default="default")
    parser.add_argument("--config", required=True)
    parser.add_argument("--runtimes-dir", required=True)
    parser.add_argument("--output")
    parser.add_argument("--container", action="store_true", help="單一帳號容器")
    parser.add_argument("--systemctl", default="systemctl")
    args = parser.parse_args()
    try:
        content = build(args, os.geteuid()).encode()
        output = args.output or os.path.join(host_root(args), "ctl.env")
        try:
            with open(output, "rb") as existing:
                matches = existing.read() == content
                if args.command == "write" and matches and stat.S_IMODE(os.fstat(existing.fileno()).st_mode) != 0o600:
                    fail("env 檔權限不符，必須為 0600")
        except FileNotFoundError:
            matches = False
        if args.command == "check":
            if not matches:
                fail("env 檔內容不符")
        elif not matches:
            directory = os.path.dirname(os.path.abspath(output))
            fd, temporary = tempfile.mkstemp(prefix=".ctl-env-", dir=directory)
            try:
                with os.fdopen(fd, "wb") as target:
                    os.fchmod(target.fileno(), 0o600)
                    target.write(content)
                os.replace(temporary, output)
            finally:
                if os.path.exists(temporary):
                    os.unlink(temporary)
    except (OSError, ValueError, TypeError, json.JSONDecodeError) as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
