#!/usr/bin/env bash
# Run INSIDE a disposable fake-harness container already running its daemon.
# The volume key is mandatory so this cannot silently target a user's normal state.
set -euo pipefail
if [[ "${1:-}" == --help ]]; then
  echo 'Usage: accept-root.sh <fixture-volume-key> (F-REL22, F-REL24 UID isolation portion, F-REL26)'
  exit 0
fi
[[ $(id -u) == 0 && -f /.dockerenv && $# == 1 ]] || { echo 'REFUSED requires root inside a disposable container and a fixture volume key'; exit 3; }
python3 - "$1" <<'PY'
import errno, json, os, pathlib, shutil, signal, sqlite3, subprocess, sys, tempfile, time
config=json.load(open(os.environ.get('THALA_CONFIG','/etc/thala/daemon.json')))
database=config['paths']['state_db']
# Read-only external SQLite is used only by this stopped-at-boundary acceptance harness.
with sqlite3.connect(f'file:{database}?mode=ro',uri=True) as db:
    key=db.execute('SELECT volume_set_key FROM volume_identity').fetchone()[0]
    active=db.execute("SELECT count(*) FROM jobs WHERE state='launched' OR launch_pending_seq IS NOT NULL").fetchone()[0]
assert key == sys.argv[1] and active == 0, 'wrong fixture volume or nonempty active job set'
core_uid,core_gid=config['core_uid']
probe_uid,probe_gid=config['release_probe_uid']
victim_uid,victim_gid=config['uid_pools']['candidate_test'][0]
assert len({core_uid,probe_uid,victim_uid,0})==4
claim=pathlib.Path(config['paths']['release_probe_root']).parent
root=pathlib.Path(tempfile.mkdtemp(prefix='wp11-accept-',dir=claim));root.chmod(0o755)
cli='/opt/thala/bin/thala'
binary=pathlib.Path('/opt/thala/bin/thala-core')
tree=json.loads(subprocess.check_output([binary,'--build-info']))['source_tree']
assert tree != 'unknown', 'image must have injected source tree'
def identity(uid,gid):
    def set_identity(): os.setgroups([]);os.setgid(gid);os.setuid(uid)
    return set_identity
def request(path):
    return subprocess.run([cli,'release','install','--from',str(path),'--expect-source-tree',tree],preexec_fn=identity(core_uid,core_gid),env={'THALA_CONFIG':os.environ.get('THALA_CONFIG','/etc/thala/daemon.json'),'USER':'fixture-operator'},capture_output=True,text=True,timeout=130)
releases=pathlib.Path(config['paths']['release_root'])
try:
    # Unsafe sources must be refused before creating a staging directory.
    normal=root/'core';shutil.copyfile(binary,normal);normal.chmod(0o555)
    (root/'intermediate').symlink_to('/state',target_is_directory=True)
    (root/'last').symlink_to(normal)
    os.link(normal,root/'hard')
    for source in [root/'intermediate/state.db',root/'last',normal]:
        before={p.name for p in releases.iterdir()}
        result=request(source)
        assert result.returncode==3,(source,result.stdout,result.stderr)
        assert {p.name for p in releases.iterdir()}==before,'unsafe source created release files'
    (root/'hard').unlink()
    result=request(normal);assert result.returncode==0,(result.stdout,result.stderr)
    # Core UID can enqueue, but cannot create a file in /releases.
    denied=subprocess.run(['/bin/sh','-c','touch "$1/forbidden"','sh',str(releases)],preexec_fn=identity(core_uid,core_gid),capture_output=True)
    assert denied.returncode!=0
    victim_home=root/'candidate-home';victim_home.mkdir();victim_home.chmod(0o700);os.chown(victim_home,victim_uid,victim_gid)
    secret=victim_home/'secret';secret.write_text('fixture-only');os.chown(secret,victim_uid,victim_gid);secret.chmod(0o600)
    victim=subprocess.Popen(['/bin/sleep','120'],preexec_fn=identity(victim_uid,victim_gid))
    report=root/'probe-report';report.touch();report.chmod(0o666)
    evil=root/'malicious-core'
    evil.write_text('#!/usr/bin/python3\n'+f'''
import errno,json,os,signal,time
out={{'uid':os.getuid()}}
try:
    open({str(secret)!r}).read();out['read']='allowed'
except OSError as error: out['read']=error.errno
try:
    os.kill({victim.pid},signal.SIGTERM);out['signal']='allowed'
except OSError as error: out['signal']=error.errno
if os.fork()==0:
    os.setsid()
    while True: time.sleep(1)
with open({str(report)!r},'w') as target: json.dump(out,target)
time.sleep(30)
''');evil.chmod(0o555)
    before={p.name for p in releases.glob('build-*')}
    result=request(evil)
    assert result.returncode==3,(result.stdout,result.stderr)
    observed=json.loads(report.read_text())
    assert observed=={'uid':probe_uid,'read':errno.EACCES,'signal':errno.EPERM},observed
    assert victim.poll() is None,'probe signalled candidate-test principal'
    assert {p.name for p in releases.glob('build-*')}==before
    for entry in pathlib.Path('/proc').iterdir():
        if not entry.name.isdigit():continue
        try: status=(entry/'status').read_text()
        except FileNotFoundError:continue
        uid=next((line for line in status.splitlines() if line.startswith('Uid:')), '')
        assert str(probe_uid) not in uid.split()[1:],f'probe UID leaked: {entry}'
    victim.terminate();victim.wait(timeout=5)
    print('OK F-REL22, F-REL26; F-REL24 UID isolation/reaping portion (lease/launch integration: WP8)')
finally:
    if 'victim' in locals() and victim.poll() is None:
        victim.kill();victim.wait()
    shutil.rmtree(root)
PY
