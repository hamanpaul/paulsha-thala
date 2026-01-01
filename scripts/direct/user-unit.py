#!/usr/bin/env python3
# Description 識別 instance；Type=simple 使用前景 init，tini -s 回收子程序。
# Environment 指定設定、執行目錄、daemon、PATH 與固定 locale。
# RuntimeDirectory 及模式讓 systemd 建立私有目錄；Preserve=no 清除殘留。
# KillMode 清理整個 cgroup；Restart 與 RestartSec 處理異常；TimeoutStopSec
# 留給 init 的 daemon 停止期限。Q13（owner 2026-12-16）規定記憶體
# 36G、不額外使用 swap、工作數 4096；Q31 規定 NoNewPrivileges。
# UMask 與容器相同，避免繼承 user manager 的預設值。
# 輸出交給 journal，停用速率限制避免遺失診斷；default.target 配合 linger。
# gb10 禁止非特權 user namespace，故不可使用 ProtectSystem、ProtectHome、
# PrivateTmp、PrivateDevices、PrivateMounts、TemporaryFileSystem、ReadOnlyPaths、
# InaccessiblePaths、BindPaths、LogNamespace；非 root 的 CapabilityBoundingSet 無意義。
import argparse
import json
import os
import pwd
import re
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


def check_uid(uid):
    if uid == 0:
        raise ValueError('不可使用 root 執行')


def build(args, uid):
    check_uid(uid)
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,31}', args.instance):
        raise ValueError('instance 格式不符')
    for name, value in [('runtimes-dir', args.runtimes_dir), ('config', args.config)]:
        if not re.fullmatch(r'/[A-Za-z0-9._/@+-]+', value):
            raise ValueError(name + ' 路徑格式不符')
    for name, value, suffixes in [('memory-max', args.memory_max, 'KMGT'),
                                  ('tasks-max', args.tasks_max, '')]:
        if value == 'infinity':
            continue
        match = re.fullmatch(r'([1-9][0-9]*)([' + suffixes + r']?)' if suffixes
                             else r'([1-9][0-9]*)()', value)
        if not match:
            raise ValueError(name + ' 格式不符')
        number, suffix = match.groups()
        # UINT64_MAX 是 systemd 的 infinity 保留值。
        if len(number) > 20 or int(number) * (1024 ** (suffixes.index(suffix) + 1) if suffix else 1) >= 2**64 - 1:
            raise ValueError(name + ' 超出範圍')
    prefix = args.runtimes_dir + '/current'
    if not (Path(prefix) / 'export.json').is_file():
        raise ValueError('runtime 缺少 export.json')
    for name in ['bin/tini', 'thala/bin/thala-init', 'thala/bin/thala-daemon']:
        path = Path(prefix) / name
        if not path.is_file() or not os.access(path, os.X_OK):
            raise ValueError('runtime 缺少可執行檔 ' + name)
    with open(args.config, encoding='utf-8') as source:
        info = os.fstat(source.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != uid or info.st_mode & 0o077:
            raise ValueError('daemon.json 擁有者或權限不符')
        config = json.load(source)
    run = f'/run/user/{uid}/thala-{args.instance}'
    expected = {'deployment': 'local', 'same_uid_execution_enabled': True,
                'core_uid': None, 'persona_uids': {}, 'managed_release': True}
    for key, value in expected.items():
        if key not in config or type(config[key]) is not type(value) or config[key] != value:
            raise ValueError('daemon.json ' + key + ' 不符')
    paths = config.get('paths')
    if not isinstance(paths, dict) or paths.get('program_root') != prefix + '/thala' or paths.get('credential_cache_dir') != run + '/cred':
        raise ValueError('daemon.json paths 不符')
    root = Path(args.host_root)
    user = pwd.getpwuid(uid).pw_name
    if not (root / 'var/lib/systemd/linger' / user).is_file():
        raise ValueError('linger 未啟用')
    controllers = root / f'sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers'
    if not {'memory', 'pids'}.issubset(controllers.read_text().split()):
        raise ValueError('cgroup 缺少 memory 或 pids controller')
    mountpoint = f'/run/user/{uid}'
    mounted = False
    for line in (root / 'proc/self/mountinfo').read_text().splitlines():
        parts = line.split()
        if '-' in parts:
            sep = parts.index('-')
            if len(parts) > max(4, sep + 1) and parts[4] == mountpoint:
                mounted = parts[sep + 1] == 'tmpfs'
    if not mounted:
        raise ValueError('run 目錄不是 tmpfs')
    info = (root / mountpoint.lstrip('/')).stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != uid or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError('run 目錄擁有者或權限不符')
    return f'''[Unit]
Description=Thala {args.instance} (direct, same UID)

[Service]
Type=simple
ExecStart={prefix}/bin/tini -s -- {prefix}/thala/bin/thala-init
Environment=THALA_CONFIG={args.config}
Environment=THALA_RUN_DIR=%t/thala-{args.instance}
Environment=THALA_DAEMON_BIN={prefix}/thala/bin/thala-daemon
Environment=PATH={prefix}/harness/bin:{prefix}/node/bin:{prefix}/rust/cargo/bin:{prefix}/thala/bin:/usr/local/bin:/usr/bin:/bin
Environment=LANG=C.UTF-8
RuntimeDirectory=thala-{args.instance}
RuntimeDirectoryMode=0700
RuntimeDirectoryPreserve=no
KillMode=control-group
Restart=on-failure
RestartSec=5
TimeoutStopSec=90
MemoryMax={args.memory_max}
MemorySwapMax=0
TasksMax={args.tasks_max}
NoNewPrivileges=yes
UMask=0022
StandardOutput=journal
StandardError=journal
LogRateLimitIntervalSec=0
LogRateLimitBurst=0

[Install]
WantedBy=default.target
'''


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('command', choices=['render', 'install'])
    parser.add_argument('--instance', default='default')
    parser.add_argument('--runtimes-dir', required=True)
    parser.add_argument('--config', required=True)
    parser.add_argument('--unit-dir', default=os.path.join(os.environ.get('XDG_CONFIG_HOME') or os.path.expanduser('~/.config'), 'systemd/user'))
    parser.add_argument('--memory-max', default='36G')
    parser.add_argument('--tasks-max', default='4096')
    parser.add_argument('--systemctl', default='systemctl')
    parser.add_argument('--enable', action='store_true')
    parser.add_argument('--replace', action='store_true')
    parser.add_argument('--host-root', default='/')
    args = parser.parse_args()
    try:
        content = build(args, os.geteuid())
        if args.command == 'render':
            sys.stdout.write(content)
            return 0
        directory = Path(args.unit_dir)
        target = directory / f'thala-{args.instance}.service'
        try:
            existing = target.read_text(encoding='utf-8')
        except FileNotFoundError:
            existing = None
        if existing != content:
            if existing is not None and not args.replace:
                raise ValueError('unit 內容不同；需要 --replace')
            directory.mkdir(parents=True, exist_ok=True)
            fd, temporary = tempfile.mkstemp(prefix='.thala-unit-', dir=directory)
            try:
                with os.fdopen(fd, 'w', encoding='utf-8') as output:
                    os.fchmod(output.fileno(), 0o644)
                    output.write(content)
                os.replace(temporary, target)
            finally:
                if os.path.exists(temporary):
                    os.unlink(temporary)
        subprocess.run([args.systemctl, '--user', 'daemon-reload'], check=True)
        if args.enable:
            subprocess.run([args.systemctl, '--user', 'enable', target.name], check=True)
    except (OSError, ValueError, TypeError, KeyError, subprocess.CalledProcessError) as error:
        print(str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
