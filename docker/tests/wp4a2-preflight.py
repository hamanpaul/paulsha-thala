#!/usr/bin/env python3
"""Exercise rejected container startup with a real daemon, without Docker or root.

Usage: python3 docker/tests/wp4a2-preflight.py target/debug/thala-daemon
All paths, including HOME and credentials, are temporary. No sockets are opened.
"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def main():
    daemon = Path(sys.argv[1]).resolve(strict=True)
    for state_case in ('stale_doctor', 'no_doctor', 'missing', 'symlink', 'unsafe_mode'):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / 'state'
            outside = root / 'outside'
            if state_case == 'symlink':
                outside.mkdir(mode=0o700)
                (outside / 'sentinel').write_text('preserve')
                state.symlink_to(outside, target_is_directory=True)
            elif state_case != 'missing':
                state.mkdir(mode=0o700)
                if state_case == 'unsafe_mode':
                    state.chmod(0o755)
            doctor = state / 'daemon-doctor.json'
            if state_case == 'stale_doctor':
                doctor.write_text('[{"detail":"stale diagnosis"}]')
            paths = {name: str(root / name) for name in (
                'runtime_root', 'worktree_root', 'isolation_root', 'skill_mount_root',
                'skills_root', 'skill_cache_root', 'credential_source_home', 'monitor_endpoint',
                'release_root', 'credential_source_dir')}
            # This deterministic preflight refusal occurs before any privileged checks.
            paths.update(state_dir=str(state), state_db=str(state / 'state.db'),
                         job_home_root=str(root / '.claude' / 'jobs'))
            config = dict(paths=paths, repo_dir=str(root / 'repo'), harness_tables=[],
                          persona_uids={}, core_uid=None, same_uid_execution_enabled=False,
                          discovery_concurrency=1, launch_quota_max_age_secs=1,
                          job_timeout_secs={}, gate_timeout_secs=1, straggler_grace_secs=1,
                          kill_grace_secs=1, retention_secs=1, tick_interval_ms=10,
                          worktree_capacity=1, job_git_identity=['Test', 'test@example.invalid'],
                          powershell_bin='pwsh', inherited_env={}, toolchain_executables={},
                          deployment='container')
            config_path = root / 'daemon.json'
            config_path.write_text(json.dumps(config))
            result = subprocess.run([daemon, '--config', config_path], text=True, capture_output=True,
                                    env={'PATH': '/usr/bin:/bin', 'HOME': directory}, timeout=10)
            assert result.returncode != 0, result.stdout
            reason = 'container job_home_root contains forbidden .claude path component'
            assert reason in result.stderr, result.stderr
            if state_case in ('stale_doctor', 'no_doctor'):
                assert doctor.is_file(), 'preflight refusal did not write daemon-doctor.json'
                entries = json.loads(doctor.read_text())
                assert any(reason in entry['detail'] for entry in entries), entries
                assert all('stale diagnosis' not in entry['detail'] for entry in entries), entries
                assert not (state / 'state.db').exists()
                assert not (state / 'volume-set.json').exists()
            else:
                assert not doctor.exists(), 'preflight wrote through an unsafe or absent state directory'
                if state_case == 'missing':
                    assert not state.exists()
                if state_case == 'symlink':
                    assert (outside / 'sentinel').read_text() == 'preserve'
            print('PASS preflight doctor:', state_case)


if __name__ == '__main__':
    main()
