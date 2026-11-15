#!/usr/bin/env python3
"""R39 gate UID acceptance in an explicitly disposable realrh runtime only."""
import argparse
import json
from pathlib import Path
import subprocess
import time


def docker(container, user, code, *args):
    result = subprocess.run(
        ["docker", "exec", "--user", user, container, "python3", "-I", "-c", code, *args],
        capture_output=True, text=True, check=True, timeout=30,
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
    query = '''import json,pathlib,sqlite3,sys
c=sqlite3.connect('file:/state/state.db?mode=ro',uri=True)
r=c.execute("SELECT job_id,attempt FROM jobs WHERE claim_id=? AND agent_harness='local' AND state='launched' ORDER BY created_seq DESC LIMIT 1",(sys.argv[1],)).fetchone()
if not r: print('null');sys.exit()
p=pathlib.Path('/claim/runtime')/('job-%s@%s'%r)/'launch.json'
l=json.loads(p.read_text());print(json.dumps({k:l[k] for k in ('job','uid_gid','isolation','worktree_path','job_home','kind')}))
'''
    deadline = time.monotonic() + args.timeout
    launch = None
    while time.monotonic() < deadline:
        launch = docker(args.container, "thala-core", query, args.claim)
        if launch:
            break
        time.sleep(2)
    if not launch:
        raise SystemExit("no live CargoTest gate found")
    assert launch["isolation"] == "uid_separated"
    uid, gid = launch["uid_gid"]
    assert uid != 0 and gid != 0
    probe = '''import errno,json,os,pathlib,sys,uuid
result={'uid':os.getuid(),'gid':os.getgid()}
s=pathlib.Path('/proc/self/status').read_text().splitlines()
result['cap_eff_zero']=next(x for x in s if x.startswith('CapEff:')).split()[1]=='0000000000000000'
result['no_new_privs']=next(x for x in s if x.startswith('NoNewPrivs:')).split()[1]=='1'
p=pathlib.Path(sys.argv[1])/('.r39-own-'+uuid.uuid4().hex)
p.write_text('job-only');p.unlink();result['own_home_writable']=True
for name,path,flags in [('state_read_denied','/state/state.db',os.O_RDONLY),('core_objects_write_denied','/git/repo/.git/objects/.r39-'+uuid.uuid4().hex,os.O_WRONLY|os.O_CREAT|os.O_EXCL)]:
 try:
  fd=os.open(path,flags,0o600);os.close(fd);result[name]=False
  if flags & os.O_CREAT:os.unlink(path)
 except OSError as e: result[name]=e.errno in (errno.EACCES,errno.EPERM,errno.EROFS)
print(json.dumps(result))
'''
    checks = docker(args.container, f"{uid}:{gid}", probe, launch["job_home"])
    report = {"launch": launch, "checks": checks}
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    assert all(value is True for key, value in checks.items() if key not in ("uid", "gid")), report
    print("R39_GATE_UID_ISOLATION_OK")


if __name__ == "__main__":
    main()
