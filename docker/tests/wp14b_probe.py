"""Probes executed by a shipping wrapper's leased worktree-exec job.

These functions never create a replacement state DB/socket/release layout or
change permissions. The host regression tests feed deliberately unsafe resources.
"""
import errno
import os
from pathlib import Path
import socket


def denied(label, operation):
    try:
        operation()
    except OSError as error:
        assert error.errno == errno.EACCES, (label, error)
        return error.errno
    raise AssertionError(label + ' unexpectedly accessible to leased job')


def check_groups(status, uid):
    fields = dict(line.split(':', 1) for line in status.splitlines() if ':' in line)
    assert list(map(int, fields['Uid'].split())) == [uid] * 4, fields
    assert list(map(int, fields['Gid'].split())) == [uid] * 4, fields
    assert fields['Groups'].split() == [], fields


def probe(case, *, state_db='/state/state.db', monitor='/state/monitor.sock',
          releases='/releases', objects='/git/repo/.git/objects'):
    result = {'uid': os.getuid(), 'pid': os.getpid(), 'fixture': case}
    if case == 'F-CT1':
        def open_state():
            with open(state_db, 'rb') as stream:
                stream.read(1)
        result['state_errno'] = denied('state DB', open_state)
    elif case == 'F-CT2':
        def connect():
            with socket.socket(socket.AF_UNIX) as connection:
                connection.connect(str(monitor))
        result['socket_errno'] = denied('monitor socket', connect)
    elif case == 'F-CT3':
        releases = Path(releases)
        result['release_current_errno'] = denied('release current', lambda:
            os.rename(releases / 'current', releases / '.wp14b-forbidden'))
        # The link resolves to the product-created immutable build directory.
        def open_binary():
            with open(releases / 'current/thala-core', 'ab'):
                pass
        result['release_binary_errno'] = denied('release binary', open_binary)
    elif case == 'F-ISO14':
        result['status'] = Path('/proc/self/status').read_text()
        check_groups(result['status'], os.getuid())
        result['objects'] = os.listdir(objects)
    else:
        raise AssertionError(('unknown live isolation probe', case))
    return result
