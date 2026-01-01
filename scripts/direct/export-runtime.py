#!/usr/bin/env python3
# 將正式映像匯出至 runtimes/<build-id>，current 指向選用的版本。
# owner 2026-12-16 Q30～Q32：直接部署採非 root 同 UID、user systemd；
# 主機與映像皆為 Ubuntu 24.04，runtime 須攜帶相容的 tini。
# export 在主機 Docker 建立一個不啟動的暫時容器，並在結束時刪除。
import argparse
import datetime
import hashlib
import json
import os
import re
import signal
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

ID = re.compile(r'sha256:([0-9a-f]{64})\Z')
BUILD = re.compile(r'img-[0-9a-f]{16}\Z')


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b''):
            h.update(chunk)
    return h.hexdigest()


def build_id(value):
    match = ID.fullmatch(value) if isinstance(value, str) else None
    if not match:
        raise ValueError('image Id 格式不符')
    return 'img-' + match.group(1)[:16]


def complete(path, expected=None):
    try:
        data = json.loads((path / 'export.json').read_text())
        image_id = data['Id']
        if build_id(image_id) != path.name or (expected is not None and image_id != expected):
            raise ValueError('export.json Id 與目錄或映像不符')
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise ValueError(f'匯出不完整：{path}: {exc}') from exc
    return data


def command(args):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True).stdout


def clean(path):
    if not path.exists():
        return
    for root, dirs, files in os.walk(path, topdown=True, followlinks=False):
        os.chmod(root, 0o700)
        for name in dirs + files:
            p = Path(root) / name
            if not p.is_symlink():
                os.chmod(p, 0o700 if p.is_dir() else 0o600)
    shutil.rmtree(path)


def readonly(root):
    for base, dirs, files in os.walk(root, topdown=False, followlinks=False):
        for name in files:
            p = Path(base) / name
            if not p.is_symlink():
                mode = p.stat().st_mode
                if not stat.S_ISREG(mode):
                    raise ValueError(f'不支援的檔案類型：{p}')
                p.chmod(0o555 if mode & 0o111 else 0o444)
        for name in dirs:
            p = Path(base) / name
            if not p.is_symlink():
                p.chmod(0o555)
        Path(base).chmod(0o555)


def export(args):
    root = Path(args.runtimes_dir).absolute()
    root.mkdir(parents=True, exist_ok=True)
    inspected = json.loads(command([args.docker, 'image', 'inspect', args.image]))
    image = inspected[0]
    image_id = image['Id']
    name = build_id(image_id)
    labels = image['Config']['Labels']
    if not isinstance(labels, dict) or labels.get('thala.flavor') != 'prod':
        raise ValueError('thala.flavor 必須為 prod')
    revision = labels.get('org.opencontainers.image.revision')
    if not isinstance(revision, str) or not revision or revision.lower() in ('unknown', 'unset'):
        raise ValueError('source identity 不明')
    final = root / name
    if final.exists() or final.is_symlink():
        complete(final, image_id)
        print(final)
        return
    staging = root / f'.staging-{name}-{os.getpid()}'
    staging.mkdir()
    container = None
    try:
        try:
            container = command([args.docker, 'create', image_id]).strip()
            if not container:
                raise ValueError('docker create 未回傳容器 ID')
            for source, dest in [('/opt/thala', 'thala'), ('/opt/harness', 'harness'), ('/opt/node', 'node'), ('/opt/rust', 'rust'), ('/usr/bin/tini', 'bin/tini')]:
                target = staging / dest
                target.parent.mkdir(parents=True, exist_ok=True)
                with tempfile.TemporaryFile() as errors:
                    copy = subprocess.Popen(
                        [args.docker, 'cp', f'{container}:{source}', '-'],
                        stdout=subprocess.PIPE, stderr=errors)
                    try:
                        unpack = subprocess.run(
                            ['tar', '-x', '--delay-directory-restore', '--no-same-owner',
                             '-C', str(target.parent)],
                            stdin=copy.stdout, stderr=subprocess.PIPE)
                        copy.stdout.close()
                        copy.wait()
                    finally:
                        copy.stdout.close()
                        if copy.poll() is None:
                            copy.terminate()
                        copy.wait()
                    errors.seek(0)
                    copy_error = errors.read().decode(errors='replace')
                    if copy.returncode or unpack.returncode:
                        raise ValueError(f'docker cp／tar 失敗：{copy_error} {unpack.stderr.decode(errors="replace")}')
        finally:
            if container:
                command([args.docker, 'rm', container])
        thala = staging / 'thala'
        for item in ['bin/tini', 'thala/bin/thala-init', 'thala/bin/thala-daemon', 'thala/bin/thala-core', 'thala/harness-versions.json', 'thala/builtin-release/manifest.json']:
            if not (staging / item).is_file():
                raise ValueError(f'必要檔案不存在：{item}')
        info = json.loads(command([str(thala / 'bin/thala-daemon'), '--build-info']))
        if info.get('build_flavor') != 'release' or info.get('source_tree') != revision:
            raise ValueError('build_flavor 或 source_tree 與正式映像不符')
        manifest = json.loads((thala / 'builtin-release/manifest.json').read_text())
        contract = Path(__file__).resolve().parents[1] / 'container/thala-ctl.d/image-contract.py'
        command([sys.executable, '-I', str(contract), 'verify', json.dumps(labels), json.dumps(info), json.dumps(manifest)])
        expected = (thala / 'cargo-vendor.digest').read_text().split()[0]
        if not re.fullmatch(r'[0-9a-f]{64}', expected) or digest(thala / 'cargo-vendor-files.sha256') != expected:
            raise ValueError('cargo-vendor.digest 不符')
        # 同時檢查清單內每個 vendor 檔案，避免只驗證清單本身。
        for line in (thala / 'cargo-vendor-files.sha256').read_text().splitlines():
            match = re.fullmatch(r'([0-9a-f]{64}) [ *](.+)', line)
            if not match:
                raise ValueError('cargo-vendor-files.sha256 格式不符')
            relative = Path(match.group(2))
            if relative.is_absolute() or '..' in relative.parts or relative.parts[0] != 'cargo-vendor':
                raise ValueError('cargo-vendor 路徑不符')
            if digest(thala / relative) != match.group(1):
                raise ValueError(f'cargo-vendor 檔案 digest 不符：{relative}')
        hashes = {'bin/tini': digest(staging / 'bin/tini')}
        for p in sorted((thala / 'bin').iterdir()):
            if p.is_file() and p.stat().st_mode & 0o111:
                hashes['thala/bin/' + p.name] = digest(p)
        record = {'image_ref': args.image, 'Id': image_id, 'flavor': labels['thala.flavor'], 'revision': revision, 'build_info': info, 'sha256': hashes, 'exported_at': datetime.datetime.now(datetime.timezone.utc).isoformat()}
        readonly(staging)
        staging.chmod(0o755)
        (staging / 'export.json').write_text(json.dumps(record, ensure_ascii=False, indent=2) + '\n')
        (staging / 'export.json').chmod(0o444)
        staging.chmod(0o555)
        os.rename(staging, final)
    finally:
        clean(staging)
    print(final)


def switch(args):
    root = Path(args.runtimes_dir).absolute()
    if not BUILD.fullmatch(args.build_id):
        raise ValueError('build-id 格式不符')
    complete(root / args.build_id)
    current = root / 'current'
    previous = os.readlink(current) if current.is_symlink() else 'none'
    if current.exists() and not current.is_symlink():
        raise ValueError('current 不是 symlink')
    fd, temp = tempfile.mkstemp(prefix='.current-', dir=root)
    os.close(fd)
    os.unlink(temp)
    try:
        os.symlink(args.build_id, temp)
        os.replace(temp, current)
    finally:
        if os.path.lexists(temp):
            os.unlink(temp)
    print(previous)


def interrupted(signum, _frame):
    signal.signal(signum, signal.SIG_IGN)
    raise InterruptedError(f'收到終止訊號 {signum}')


def main():
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest='action', required=True)
    exp = sub.add_parser('export')
    exp.add_argument('--image', required=True)
    exp.add_argument('--runtimes-dir', required=True)
    exp.add_argument('--docker', default='docker')
    sw = sub.add_parser('switch-current')
    sw.add_argument('--runtimes-dir', required=True)
    sw.add_argument('build_id')
    args = parser.parse_args()
    try:
        export(args) if args.action == 'export' else switch(args)
    except (OSError, ValueError, KeyError, IndexError, TypeError, subprocess.CalledProcessError) as exc:
        detail = exc.stderr if isinstance(exc, subprocess.CalledProcessError) else str(exc)
        print(f'匯出或切換失敗：{detail}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
