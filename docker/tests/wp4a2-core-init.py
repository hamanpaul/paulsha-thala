#!/usr/bin/env python3
"""F-VOL4: restart the real test-support Core after its initialization aborts.

Usage: python3 docker/tests/wp4a2-core-init.py target/debug/thala-core
No Docker, UID changes, sockets, credentials, or real HOME state are used.
"""
import json
import os
from pathlib import Path
import resource
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time


def daemon_target(daemon):
    try:
        info = subprocess.run([daemon, '--build-info'], check=True, text=True, capture_output=True)
        target = json.loads(info.stdout)['schema_contract']['migration_target']
        if type(target) is not int or target < 5:
            raise ValueError('migration_target 必須是至少為 5 的整數')
        return target
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError) as error:
        print(f'無法取得 daemon 目標版本（{error}）；改檢查資料庫內部一致性')
        return None


def main():
    core = Path(sys.argv[1]).resolve(strict=True)
    info = subprocess.run([core, '--build-info'], check=True, text=True, capture_output=True)
    build = json.loads(info.stdout)
    assert build['build_flavor'] == 'test_support', info.stdout
    daemon = core.with_name('thala-daemon')
    target = daemon_target(daemon)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    for crash in (True, False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / 'state'
            state.mkdir()
            paths = {name: str(root / name) for name in (
                'runtime_root', 'worktree_root', 'isolation_root', 'job_home_root',
                'skill_mount_root', 'skills_root', 'skill_cache_root', 'credential_source_home',
                'monitor_endpoint')}
            paths.update(state_dir=str(state), state_db=str(state / 'state.db'))
            config = dict(paths=paths, repo_dir=str(root / 'repo'), harness_tables=[],
                          persona_uids={}, core_uid=[23004, 23004],
                          same_uid_execution_enabled=False, discovery_concurrency=1,
                          launch_quota_max_age_secs=1, job_timeout_secs={}, gate_timeout_secs=1,
                          straggler_grace_secs=1, kill_grace_secs=1, retention_secs=1,
                          tick_interval_ms=10, worktree_capacity=1,
                          job_git_identity=['Test', 'test@example.invalid'], powershell_bin='pwsh',
                          inherited_env={}, toolchain_executables={}, deployment='local')
            config_path = root / 'daemon.json'
            config_path.write_text(json.dumps(config))
            database = state / 'state.db'
            key = '00112233445566778899aabbccddeeff'
            command = [core, '--config', config_path, '--init', '--volume-set-key', key]
            environment = {'PATH': '/usr/bin:/bin', 'HOME': directory}
            if crash:
                result = subprocess.run(command, env={**environment, 'THALA_CRASH_POINT': 'core_init_before_commit'},
                                        text=True, capture_output=True, timeout=30)
                assert result.returncode == -signal.SIGABRT, (result.returncode, result.stderr)
            else:
                sqlite3.connect(database).close()
            with sqlite3.connect(database) as connection:
                assert connection.execute('PRAGMA user_version').fetchone()[0] == 0
            result = subprocess.run(command, env=environment, text=True, capture_output=True, timeout=30)
            assert result.returncode == 0, result.stderr
            with sqlite3.connect(database) as connection:
                expected = target if target is not None else connection.execute('SELECT MAX(version) FROM schema_compat').fetchone()[0]
                assert type(expected) is int and expected >= 5
                assert connection.execute('PRAGMA user_version').fetchone()[0] == expected
                assert connection.execute('SELECT volume_set_key FROM volume_identity').fetchall() == [(key,)]
                assert connection.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone()[0] == 1
                assert connection.execute('SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version').fetchall() == [(v, v, v) for v in range(5, expected + 1)]
            assert database.stat().st_uid == os.geteuid()
            print('PASS F-VOL4 real Core retry:', 'CoreInitBeforeCommit' if crash else 'existing version 0')
            # A successful exec alone does not prove that the real Core can stay up:
            # its configured repository and skills root must both exist.
            repository = root / 'repo'
            repository.mkdir()
            skills = Path(paths['skills_root'])
            skills.mkdir()
            subprocess.run(['/usr/bin/git', 'init', '-q', repository], check=True,
                           env={**environment, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': os.devnull})
            runtime = subprocess.Popen([core, '--config', config_path, '--isolation', 'same_uid_opt_in',
                                        '--runtime-instance', 'wp4a2-local-regression'],
                                       env=environment, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
            try:
                deadline = time.monotonic() + 10
                while not (state / 'core-tick.json').is_file():
                    if runtime.poll() is not None:
                        raise AssertionError(runtime.stderr.read())
                    assert time.monotonic() < deadline, 'Core never completed a tick'
                    time.sleep(0.02)
                identity = json.loads((state / 'core-runtime.json').read_text())
                assert identity['pid'] == runtime.pid
                assert runtime.poll() is None
                runtime.send_signal(signal.SIGTERM)
                assert runtime.wait(timeout=10) == 0
            finally:
                if runtime.poll() is None:
                    runtime.kill()
                    runtime.wait(timeout=10)
                runtime.stderr.close()
            print('PASS F-VOL3 real Core reaches first tick with configured skills root')


if __name__ == '__main__':
    main()
