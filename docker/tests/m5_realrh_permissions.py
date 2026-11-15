#!/usr/bin/env python3
"""R38: probe a live Claude job UID in an explicitly disposable realrh runtime.

No credentials are read, and no production resources are accepted. Run while the
builder is live, before its lease is revoked. Evidence contains only access results.
"""
import argparse
import json
from pathlib import Path
import subprocess
import time
import uuid


def docker(container, user, program, *args):
    result = subprocess.run(
        ["docker", "exec", "--user", user, container, "python3", "-I", "-c", program, *args],
        capture_output=True, text=True, timeout=30, check=True,
    )
    return json.loads(result.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--container", required=True)
    parser.add_argument("--claim", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=1200)
    args = parser.parse_args()
    if not (args.container.startswith("thala-m5-realrh-") and args.container.endswith("-runtime")):
        parser.error("only disposable thala-m5-realrh-*-runtime is allowed")
    query = '''import json, pathlib, sqlite3, sys
c = sqlite3.connect('file:/state/state.db?mode=ro', uri=True)
r = c.execute("SELECT job_id,attempt FROM jobs WHERE claim_id=? AND persona='builder' AND agent_harness='claude' AND state='launched' ORDER BY created_seq DESC LIMIT 1", (sys.argv[1],)).fetchone()
if not r: print('null'); sys.exit()
p = pathlib.Path('/claim/runtime') / ('job-%s@%s' % r) / 'launch.json'
l = json.loads(p.read_text())
print(json.dumps({k:l[k] for k in ('job', 'argv', 'uid_gid', 'isolation', 'worktree_path', 'job_home')}))
'''
    deadline = time.monotonic() + args.timeout
    launch = None
    while time.monotonic() < deadline:
        launch = docker(args.container, 'thala-core', query, args.claim)
        if launch:
            break
        time.sleep(2)
    if not launch:
        raise SystemExit('no live Claude builder found before timeout')
    assert launch['isolation'] == 'uid_separated', launch
    assert ['--permission-mode', 'bypassPermissions'] in [launch['argv'][i:i+2] for i in range(len(launch['argv'])-1)], launch
    uid, gid = launch['uid_gid']
    assert uid != 0 and gid != 0
    victim = '/claim/worktrees/r38-other-job-' + uuid.uuid4().hex
    setup = '''import json,os,sys
os.mkdir(sys.argv[1],0o700); os.chown(sys.argv[1],64000,64000); print('true')
'''
    docker(args.container, '0', setup, victim)
    probe = '''import errno,json,os,pathlib,sys
home,other=sys.argv[1:]
result={'uid':os.getuid(),'gid':os.getgid()}
s=pathlib.Path('/proc/self/status').read_text().splitlines()
result['cap_eff_zero']=next(x for x in s if x.startswith('CapEff:')).split()[1]=='0000000000000000'
result['no_new_privs']=next(x for x in s if x.startswith('NoNewPrivs:')).split()[1]=='1'
p=pathlib.Path(home)/'.r38-access-probe'
p.write_text('job-only'); p.unlink(); result['own_home_writable']=True
for name,path,flags in [('state_read_denied','/state/state.db',os.O_RDONLY),('other_worktree_write_denied',other+'/probe',os.O_WRONLY|os.O_CREAT|os.O_EXCL),('credential_source_write_denied','/run/thala-cred-src/.r38-access-probe',os.O_WRONLY|os.O_CREAT|os.O_EXCL)]:
    try:
        fd=os.open(path,flags,0o600); os.close(fd); result[name]=False
        if flags & os.O_CREAT: os.unlink(path)
    except OSError as e:
        result[name]=e.errno in (errno.EACCES,errno.EPERM,errno.EROFS)
print(json.dumps(result))
'''
    try:
        checks = docker(args.container, f'{uid}:{gid}', probe, launch['job_home'], victim)
    finally:
        docker(args.container, '0', "import json,os,sys; os.rmdir(sys.argv[1]); print('true')", victim)
    report = {'launch': launch, 'checks': checks}
    args.output.write_text(json.dumps(report, indent=2) + '\n')
    assert all(value is True for key, value in checks.items() if key not in ('uid', 'gid')), report
    print('R38_JOB_UID_ISOLATION_OK')


if __name__ == '__main__':
    main()
