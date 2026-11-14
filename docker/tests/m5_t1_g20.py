#!/usr/bin/env python3
"""R34/G18: disposable offline image acceptance, without runtime volumes or credentials."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import tarfile
import uuid

VENDOR = Path('/opt/thala/cargo-vendor')
CONFIG = '''[source.crates-io]
replace-with = "thala-vendored"

[source.thala-vendored]
directory = "/opt/thala/cargo-vendor"

[net]
offline = true
'''


def run_record(argv, out, name, env=None, cwd=None, success=True):
    result = subprocess.run(argv, env=env, cwd=cwd, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, check=False)
    (out / f'{name}.log').write_bytes(result.stdout)
    (out / f'{name}.json').write_text(json.dumps(dict(argv=argv, rc=result.returncode)) + '\n')
    print(f'{name}: rc={result.returncode}', flush=True)
    assert (result.returncode == 0) == success, result.stdout[-6000:].decode(errors='replace')
    return result


def inside(full):
    import tomllib
    home = Path('/tmp/m5-t1-g20-job')
    assert not home.exists(), 'job HOME must start empty'
    home.mkdir(mode=0o700)
    out = home / 'evidence'
    out.mkdir()
    report = dict(uid=os.getuid(), gid=os.getgid(), full=full)
    try:
        assert os.getuid() in (24100, 24300)
        assert VENDOR.is_dir()
        for path in [VENDOR.parent, VENDOR, *VENDOR.rglob('*')]:
            info = path.stat()
            assert info.st_uid == 0 and info.st_gid == 0, str(path)
            assert not info.st_mode & 0o222, str(path)
            assert not os.access(path, os.W_OK), str(path)
            assert stat.S_IMODE(info.st_mode) == (0o555 if path.is_dir() else 0o444), str(path)
        run_record(['sha256sum', '--check', 'cargo-vendor.digest'], out, 'digest', cwd='/opt/thala')
        run_record(['sha256sum', '--check', 'cargo-vendor-files.sha256'], out, 'files', cwd='/opt/thala')
        shutil.copy('/opt/thala/cargo-vendor.digest', out)
        shutil.copy('/opt/thala/cargo-vendor-lock.sha256', out)
        if not full:
            report['passed'] = True
            return
        source = home / 'repo'
        source.mkdir()
        with tarfile.open('/tmp/m5-t1-g20-source.tar') as archive:
            archive.extractall(source, filter='data')
        lock_bytes = (source / 'Cargo.lock').read_bytes()
        expected = Path('/opt/thala/cargo-vendor-lock.sha256').read_text().split()[0]
        assert hashlib.sha256(lock_bytes).hexdigest() == expected
        packages = tomllib.loads(lock_bytes.decode())['package']
        registry = [p for p in packages if p.get('source', '').startswith('registry+')]
        for package in registry:
            path = VENDOR / f"{package['name']}-{package['version']}"
            checksum = json.loads((path / '.cargo-checksum.json').read_text())['package']
            assert checksum == package['checksum'], str(path)
        report['registry_packages'] = len(registry)
        assert any(p['name'].startswith('windows') for p in registry), 'all-target coverage'
        cargo_home = home / '.cargo'
        cargo_home.mkdir(mode=0o700)
        assert not list(cargo_home.iterdir())
        (cargo_home / 'config.toml').write_text(CONFIG)
        shutil.copy(cargo_home / 'config.toml', out)
        env = dict(PATH=os.environ['PATH'], RUSTUP_HOME='/opt/rust/rustup', HOME=str(home),
                   CARGO_HOME=str(cargo_home), CARGO_BUILD_JOBS='4',
                   CARGO_PROFILE_DEV_DEBUG='0', CARGO_PROFILE_TEST_DEBUG='0', LANG='C.UTF-8')
        run_record(['cargo', 'metadata', '--offline', '--locked', '--format-version', '1'],
                   out, 'metadata', env, source)
        gate = json.loads((source / '.thala/gates/unit.json').read_text())
        command = shlex.split(gate['how_to_execute'])
        assert command == ['cargo', 'test', '--workspace', '--locked', '--lib', '--bins', '--tests']
        run_record(command + ['--no-run'], out, 'unit-no-run', env, source)
        run_record(['cargo', 'test', '--locked', '-p', 'thala-domain'], out, 'domain-full', env, source)
        # A real additional registry dependency, absent from the RC's vendor/lock.
        assert not any(p['name'] == 'hex-literal' for p in packages)
        manifest = source / 'crates/thala-domain/Cargo.toml'
        text = manifest.read_text()
        assert '[dependencies]\n' in text
        manifest.write_text(text.replace('[dependencies]\n', '[dependencies]\nhex-literal = "=0.4.1"\n', 1))
        lock = lock_bytes.decode()
        pattern = r'(\[\[package\]\]\nname = "thala-domain"\n.*?dependencies = \[\n)'
        lock, count = re.subn(pattern, r'\1 "hex-literal",\n', lock, count=1, flags=re.S)
        assert count == 1
        lock += '\n[[package]]\nname = "hex-literal"\nversion = "0.4.1"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n'
        (source / 'Cargo.lock').write_text(lock)
        shutil.copy(source / 'Cargo.lock', out / 'negative-Cargo.lock')
        trace = out / 'negative-network.trace'
        result = run_record(['/tmp/m5-t1-g20-strace', '-f', '-qq', '-e', 'trace=network',
                             '-o', str(trace), 'cargo', 'metadata', '--locked', '--format-version', '1'],
                            out, 'unvendored', env, source, success=False)
        assert result.returncode == 101
        assert b'hex-literal' in result.stdout and b'no matching package' in result.stdout
        network = trace.read_text()
        attempts = [line for line in network.splitlines()
                    if re.search(r'\b(connect|sendto|sendmsg|sendmmsg)\(', line)
                    or re.search(r'\bsocket\(AF_INET6?\b', line)]
        assert not attempts, attempts
        report.update(passed=True, unvendored_rc=101, external_network_attempts=0)
    finally:
        (out / 'summary.json').write_text(json.dumps(report, indent=2) + '\n')


def host(image, out, trace_tool, full):
    assert re.fullmatch(r'thala-ci-(prod|release|test):t1-g20', image), image
    out.mkdir(parents=True, exist_ok=False)
    root = Path(__file__).resolve().parents[2]
    info = subprocess.check_output(['docker', 'image', 'inspect', '--format',
                                   '{{json .Id}} {{json .Config.Labels}}', image])
    (out / 'image.txt').write_bytes(info)
    archive_path = out / 'source.tar'
    if full:
        files = subprocess.check_output(['git', 'ls-files', '-z'], cwd=root).decode().split('\0')
        with tarfile.open(archive_path, 'w') as archive:
            for name in files:
                if name:
                    archive.add(root / name, arcname=name, recursive=False)
    for uid in ([24100, 24300] if full else [24300]):
        name = f't1-g20-{uid}-{uuid.uuid4().hex[:8]}'
        result_dir = out / str(uid)
        created = False
        try:
            command = ['docker', 'create', '--name', name, '--network', 'none', '--cap-drop', 'ALL',
                       '--security-opt', 'no-new-privileges', '--user', f'{uid}:{uid}',
                       '--entrypoint', 'python3', image, '/tmp/m5-t1-g20.py', '--inside']
            if full:
                command += ['--full']
            subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
            created = True
            subprocess.run(['docker', 'cp', str(Path(__file__).resolve()), name + ':/tmp/m5-t1-g20.py'], check=True)
            if full:
                subprocess.run(['docker', 'cp', str(archive_path), name + ':/tmp/m5-t1-g20-source.tar'], check=True)
                subprocess.run(['docker', 'cp', str(trace_tool), name + ':/tmp/m5-t1-g20-strace'], check=True)
            state = subprocess.check_output(['docker', 'inspect', '--format',
                                            '{{.HostConfig.NetworkMode}} {{.Config.User}}', name])
            assert state.decode().strip() == f'none {uid}:{uid}'
            (out / f'{uid}-isolation.txt').write_bytes(state)
            run_record(['docker', 'start', '--attach', name], out, f'{uid}-container')
            code = subprocess.check_output(['docker', 'inspect', '--format', '{{.State.ExitCode}}', name]).decode().strip()
            assert code == '0', f'container rc={code}'
        finally:
            if created:
                subprocess.run(['docker', 'cp', name + ':/tmp/m5-t1-g20-job/evidence', str(result_dir)], check=False)
                subprocess.run(['docker', 'rm', '-f', name], check=True, stdout=subprocess.DEVNULL)
        summary = json.loads((result_dir / 'summary.json').read_text())
        assert summary['passed'], summary
    if archive_path.exists():
        archive_path.unlink()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--inside', action='store_true')
    parser.add_argument('--full', action='store_true')
    parser.add_argument('--image')
    parser.add_argument('--out', type=Path)
    parser.add_argument('--strace', type=Path)
    args = parser.parse_args()
    if args.inside:
        inside(args.full)
    else:
        assert args.image and args.out
        if args.full:
            assert args.strace and args.strace.is_file()
        host(args.image, args.out, args.strace, args.full)
