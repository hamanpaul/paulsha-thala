#!/usr/bin/python3
"""F-INT14 test-only GitHub CLI replacement; logs callers and serves one issue fixture."""

import json
import os
from pathlib import Path
import re
import sys
import time


def record_call(argv):
    # GhCli deliberately clears the child environment; the container run sets
    # the same locations explicitly, and these fixed bind-mount paths are its
    # fail-closed fallback. Offline tests exercise the environment contract.
    log_path = os.environ.get('M5_FAKE_GH_LOG') or '/tmp/m5-fake-gh-log.jsonl'
    if not log_path:
        return False
    row = {'uid': os.getuid(), 'argv': argv, 'ts': time.time()}
    payload = (json.dumps(row, sort_keys=True, separators=(',', ':')) + '\n').encode()
    try:
        descriptor = os.open(log_path, os.O_WRONLY | os.O_APPEND)
        try:
            return os.write(descriptor, payload) == len(payload)
        finally:
            os.close(descriptor)
    except OSError:
        return False


def issue_endpoint(argv):
    if not argv or argv[0] != 'api':
        return None
    endpoint = None
    include = False
    index = 1
    while index < len(argv):
        item = argv[index]
        if item == '--include':
            include = True
            index += 1
        elif item in ('-H', '--header'):
            if index + 1 >= len(argv):
                return None
            index += 2
        elif item in ('-X', '--method'):
            if index + 1 >= len(argv) or argv[index + 1].upper() != 'GET':
                return None
            index += 2
        elif item.startswith('-') or endpoint is not None:
            return None
        else:
            endpoint = item
            index += 1
    match = re.fullmatch(r'repos/([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)/issues/([1-9][0-9]*)',
                         endpoint or '')
    if not include or not match or '..' in match.group(1):
        return None
    return match.group(1), match.group(2)


def main(argv):
    if not record_call(argv):
        print('fake gh logging unavailable', file=sys.stderr)
        return 70
    parsed = issue_endpoint(argv)
    fixture_path = os.environ.get('M5_FAKE_GH_FIXTURE') or '/tmp/m5-fake-gh-fixture.json'
    if parsed is None or not fixture_path:
        print('fake gh only serves configured issue GETs', file=sys.stderr)
        return 70
    try:
        value = json.loads(Path(fixture_path).read_text(encoding='utf-8'))
    except (OSError, json.JSONDecodeError):
        print('fake gh fixture unavailable', file=sys.stderr)
        return 70
    expected_repository_url = 'https://api.github.com/repos/' + parsed[0]
    if (not isinstance(value, dict) or value.get('number') != int(parsed[1])
            or value.get('repository_url') != expected_repository_url):
        print('fake gh fixture does not match issue request', file=sys.stderr)
        return 70
    sys.stdout.write('HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n'
                     'ETag: "m5-fake-issue"\r\n\r\n')
    sys.stdout.write(json.dumps(value, ensure_ascii=False, separators=(',', ':')))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
