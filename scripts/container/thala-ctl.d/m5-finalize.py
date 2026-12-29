"""Host finalization: isolated Git staging, private raw, ops and manifest readback."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


# The runtime's /tmp is a tmpfs: `docker cp` can neither write into it nor read from it
# ("Could not find the file"). Stream tar archives through `docker exec -i` instead. Archives go
# through a temporary file, never held in memory, and member names are set with `tarfile`'s
# arcname: building a `tar --transform` sed expression from a directory name breaks on legal
# names containing `,`, `&` or backslashes.
def push(container, source, dest_dir, name):
    """Copy host `source` (file or directory) into container `dest_dir/name`."""
    if not name or '/' in name or name in ('.', '..'):
        raise ValueError('invalid archive member name')
    with tempfile.TemporaryFile() as archive:
        with tarfile.open(fileobj=archive, mode='w') as tar:
            tar.add(str(source), arcname=name)
        archive.seek(0)
        run('docker', 'exec', '-i', container, 'tar', '-xf', '-', '-C', dest_dir, stdin=archive)


def pull(container, source, dest):
    """Copy container directory `source` to the new host path `dest`."""
    parent, name = source.rsplit('/', 1)
    with tempfile.TemporaryFile() as archive:
        run('docker', 'exec', container, 'tar', '-cf', '-', '-C', parent, '--', name, stdout=archive)
        archive.seek(0)
        dest.mkdir(parents=True)
        run('tar', '-xf', '-', '-C', str(dest), '--strip-components=1', stdin=archive)


def file_sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(64 * 1024), b''):
            digest.update(block)
    return digest.hexdigest()


def verify(root):
    manifest = json.loads((root / 'manifest.json').read_text())
    actual = {str(path.relative_to(root)): file_sha256(path)
              for path in root.rglob('*') if path.is_file() and not path.is_symlink()
              and path != root / 'manifest.json' and '.git' not in path.relative_to(root).parts}
    if manifest != actual:
        raise ValueError('manifest readback mismatch')


def main():
    source = Path(os.environ['THALA_M5_EVIDENCE_DIR']).resolve()
    target = Path(os.environ['THALA_M5_FINAL_OUT']).resolve()
    private = Path(str(source) + '.private-raw')
    container = os.environ['THALA_CONTAINER']
    ops = Path(os.environ['THALA_HOST_ROOT']) / 'audit/ops.jsonl'
    if target.exists() or (source / 'manifest.json').exists():
        raise ValueError('completed output exists')
    egress = Path(os.environ['THALA_HOST_ROOT']) / 'audit/egress'
    if (egress / '.chain-pending.json').exists():
        # A sealed-but-unresumed upgrade leaves the last session without a normal T4 stop.
        raise ValueError('capture chain pending')
    for link in egress.glob('*.chain.json'):
        if link.is_symlink() or not link.is_file():
            raise ValueError('chain record must be a regular file')
    with tempfile.TemporaryDirectory(prefix='m5-finalize-') as tmp:
        stage = Path(tmp) / 'evidence'
        repo = Path(run('git', '-C', str(source), 'rev-parse', '--show-toplevel', capture_output=True, text=True).stdout.strip())
        relative = source.relative_to(repo)
        branch = run('git', '-C', str(source), 'branch', '--show-current', capture_output=True, text=True).stdout.strip()
        run('git', 'clone', '--quiet', '--no-hardlinks', '--branch', branch, '--', str(repo), str(stage))
        stage_out = stage / relative
        # Preserve the committed owner history and import necessary untracked evidence.
        for item in source.iterdir():
            if item.name == '.git':
                continue
            if item.is_symlink():
                raise ValueError('symlink evidence')
            dest = stage_out / item.name
            if item.is_dir():
                shutil.copytree(item, dest, dirs_exist_ok=True, symlinks=True)
            else:
                shutil.copy2(item, dest)
        remote = run('docker', 'exec', container, 'mktemp', '-d', '/tmp/m5-finalize.XXXXXX',
                     capture_output=True, text=True).stdout.strip()
        if not remote.startswith('/tmp/m5-finalize.') or '/' in remote[len('/tmp/'):]:
            raise ValueError('invalid container scratch')
        remote_out = str(Path(remote) / 'evidence' / relative)
        try:
            push(container, stage, remote, 'evidence')
            push(container, private, str(Path(remote_out).parent), Path(remote_out).name + '.private-raw')
            push(container, ops, remote, 'ops.jsonl')
            push(container, Path(os.environ['THALA_HOST_ROOT']) / 'audit/egress', remote, 'host-egress')
            run('docker', 'exec', container, 'chown', '-R', 'thala-core:thala-core', remote)
            # report --finalize refuses without a Clean bypass verdict ((m) bypass=None); the audit
            # target is the frozen trial branch.
            trial = json.loads((source / 'freeze.json').read_text())['trial_branch']
            if not isinstance(trial, str) or not trial or any(c.isspace() for c in trial):
                raise ValueError('invalid trial branch')
            for mode in ('--evidence-draft', '--finalize'):
                # The CLI is the image's `thala` on PATH (same as thala-ctl exec); /releases/current
                # only carries the promoted thala-core.
                # Host capture (every session plus its chain records) is staged with the evidence,
                # never mounted permanently. Both modes read the same fixed evidence set.
                run('docker', 'exec', '--user', 'thala-core', '-e', 'THALA_CONFIG=/etc/thala/daemon.json', container, 'bash', '-c',
                    'cd "$1"; if [ "$2" = --finalize ]; then '
                    'thala report "$2" --out "$1" --signoffs "$1/signoffs.json" --ops-stdin --host-egress "$4" --bypass-audit --target-ref "$5" < "$3"; else '
                    'thala report "$2" --out "$1" --signoffs "$1/signoffs.json" --ops-stdin --host-egress "$4" < "$3"; fi',
                    'm5-finalize', remote_out, mode, remote + '/ops.jsonl', remote + '/host-egress', trial)
            result = Path(tmp) / 'result'
            pull(container, remote_out, result)
            if (result / '.git').is_dir():
                shutil.rmtree(result / '.git')
            verify(result)
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix='.m5-finalize-', dir=target.parent) as publish:
                complete = Path(publish) / 'complete'
                shutil.copytree(result, complete)
                if target.exists():
                    raise ValueError('completed output exists')
                os.rename(complete, target)
        except BaseException:
            attempts = private / 'attempts'
            attempts.mkdir(mode=0o700, parents=True, exist_ok=True)
            failed = Path(tempfile.mkdtemp(prefix='finalize-', dir=attempts))
            (failed / 'result.json').write_text('{"completed":false}\n')
            try:
                pull(container, remote_out, failed / 'evidence')
            except (OSError, subprocess.CalledProcessError):
                pass
            raise
        finally:
            run('docker', 'exec', container, 'rm', '-rf', '--', remote)
    print('OK finalize manifest verified')


if __name__ == '__main__':
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f'FAILED finalize: {type(error).__name__}', file=sys.stderr)
        sys.exit(4)
