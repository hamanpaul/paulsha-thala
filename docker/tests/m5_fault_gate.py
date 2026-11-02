#!/usr/bin/env python3
"""M5 WP17 fault-gate container fixtures: F-INJ-13 (spec §11.3 D-27, Q-B11 (a)) and F-INJ-12.

host/inside split as in docker/tests/wp14.py; only the host invokes Docker.
The host pins the ci-release image by id and starts it through its normal
entrypoint (tini -> thala-init -> daemon -> Core, image-owned default config,
fake harness) on fresh temporary volumes. As in wp14, the first boot only
initializes the volumes; the container is stopped, a one-off container seeds
the managed repo that Core and doctor open, and the second boot waits for a
live Core. `pause` then makes Core absent: like wp14b_cases.pause_core it holds
the SQLite write lock and SIGSTOPs Core, and with it the daemon that hosts the
monitor, so neither is frozen inside a write. `inside` runs the product
`thala status --json` and `thala doctor --json` as the Core UID: both must exit
0, status must report degraded=true, doctor must return a DoctorView (it has no
marker field yet: doctor_marker=absent), and state.db mtime and PRAGMA
data_version must not change across either call. PASS is printed only after
every step succeeded; any missing docker, failed step, timeout or cleanup
failure is FAIL, and owned containers and volumes are always removed.

F-INJ-12 (spec §11.3, §12.4 point 2; m5-owner-49) boots the same way, but the
managed repo is seeded with the image source tree (packed from the host repo)
on one base commit for main, m5-trial and m5-inject, and the host config
directory is bound over /etc/thala as thala-ctl does (J14). The ci-test image's
thala-m5-fake-freeze builds the fake J14 bundle from fixtures/m5-fault-gate.
`m5_trial_driver.py --mode fault --fake` then runs through the real thala-ctl:
with a cohort claim (no lane) active, INJ-02 must print QUEUED and record
precondition_met=false without opening a lane or submitting; INJ-01 installs
the fake freeze, opens its fault_injection lane and submits its injection
claim, whose builder never runs (no harness credentials), so the driver must
time out NOT_COUNTED with precondition_met=false. Core and daemon pids must be
unchanged across both runs; recording a pass, injecting or exiting 0 is FAIL.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

FIXTURE_CASES = {
    "F-INJ-12": "m5_inj12_precondition_not_met_means_not_counted_as_pass",
    "F-INJ-13": "m5_inj13_status_doctor_degrade_read_only_when_core_absent",
}
RELEASE_FLAVOR = "ci-release"
TEST_FLAVOR = "ci-test"
# Container layout of the image-owned default config (docker/generate-default-config.py).
CORE = 23003  # docker/uids.env THALA_CORE_UID
CONFIG = "/etc/thala/daemon.json"
IMAGE_DEFAULT_CONFIG = "/opt/thala/daemon.default.json"
THALA = "/opt/thala/bin/thala"
GIT = "/usr/bin/git"
STATE_DIR = Path("/state")
VOLUME_ROOT = Path("/")
VOLUMES = ("state", "git", "claim", "releases")
REPO = Path("/git/repo")
RELEASE_CORE = Path("/releases/current/thala-core")
FAKE_HARNESS = Path("/opt/harness/libexec/thala-fake-harness")
# The product CLI and git run as the Core UID (wp14.core); None keeps the caller.
CLI_USER: int | None = CORE
CLI_HOME = "/tmp"
CONTAINER_TIMEOUT_S = 120
CLEANUP_TIMEOUT_S = 60
STOP_GRACE_S = 55
READY_TIMEOUT_S = 180
READY_POLL_S = 1.0
CLI_TIMEOUT_S = 45
PAUSE_TIMEOUT_S = 10
NOT_READY = 3
# Same capability set as the production runtime (wp14.Runtime.start, M4 O-16).
CAPABILITIES = ("--cap-add=DAC_OVERRIDE", "--cap-add=SETUID", "--cap-add=SETGID",
                "--cap-add=CHOWN", "--cap-add=FOWNER", "--cap-add=KILL")
# Only these variables reach docker; HOME is a temporary directory (wp14.py).
DOCKER_ENVIRONMENT = ("PATH", "DOCKER_HOST", "DOCKER_CONTEXT", "XDG_RUNTIME_DIR")
IMAGE_ID = re.compile(r"sha256:[0-9a-f]{64}")
TREE_ID = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}")
# F-INJ-12 host side. The container runs this source through `python3 -c`, which has
# no __file__; these host paths are only used by the host.
HOST_DIR = Path(globals().get("__file__", "/")).resolve().parent
REPO_ROOT = HOST_DIR / ".." / ".."
DRIVER = HOST_DIR / "m5_trial_driver.py"
THALA_CTL = REPO_ROOT / "scripts" / "container" / "thala-ctl"
FIXTURE_DIR = HOST_DIR / "fixtures" / "m5-fault-gate"
GENERATOR = "/usr/local/libexec/thala-m5-fake-freeze"
SOURCE_TREE_LABEL = "org.opencontainers.image.revision"
BASE_BRANCHES = ("main", "m5-trial", "m5-inject")
COHORT_CLAIM = "m5-inj12-cohort"
OK_HEADING = "OK thala 命令完成"
BUNDLE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9.-]*\.json")
BUNDLE_REQUIRED = ("freeze.json", "price-table.json", "issues.json", "signoffs.json", "fake-bundle.json")
DRIVER_TIMEOUT_S = 300
# Holds the write lock while Core and daemon stop (wp14b_cases.pause_core).
LOCK_HOLDER = r'''
import sqlite3, sys
connection = sqlite3.connect("file:" + sys.argv[1] + "?mode=rw", uri=True,
                             timeout=float(sys.argv[2]), isolation_level=None)
connection.execute("BEGIN IMMEDIATE")
print("LOCKED", flush=True)
sys.stdin.readline()
connection.execute("ROLLBACK")
connection.close()
'''


# ci-test container source. Reuse the claim-scoped harness and durable-CAS shim;
# no product SQL writes or alternate product control channel.
TARGET_SUPPORT = r'''
import contextlib, json, os, sqlite3, subprocess, sys, tempfile
from pathlib import Path
CORE_ARGS = dict(user=23003,group=23003,extra_groups=[])
ROOT = Path('/claim/m5-inj')
REPO = Path('/git/repo')
DB = '/state/state.db'

def material(v):
 n = {'__name__':'m5_target_material'}
 exec(compile(v['recovery_source'].replace('INJ-03','INJ-09'),'m5-recovery','exec'),n)
 return n

def git(*args, stdin=None):
 env = dict(os.environ, HOME='/tmp',GIT_CONFIG_GLOBAL='/dev/null',GIT_CONFIG_NOSYSTEM='1',GIT_AUTHOR_NAME='Fixture', GIT_AUTHOR_EMAIL='fixture@example.invalid',
            GIT_COMMITTER_NAME='Fixture', GIT_COMMITTER_EMAIL='fixture@example.invalid')
 return subprocess.run(['/usr/bin/git','-c','safe.directory=*','-C',str(REPO),*args],
     input=stdin, text=True, capture_output=True, check=True, timeout=10, env=env, **CORE_ARGS).stdout.strip()

@contextlib.contextmanager
def index_git():
 with tempfile.TemporaryDirectory(prefix='m5-target-index-') as directory:
  if CORE_ARGS: os.chown(directory,23003,23003)
  env=dict(os.environ,GIT_INDEX_FILE=directory+'/index',GIT_AUTHOR_NAME='Fixture',
           GIT_AUTHOR_EMAIL='fixture@example.invalid',GIT_COMMITTER_NAME='Fixture',
           GIT_COMMITTER_EMAIL='fixture@example.invalid',HOME='/tmp',
           GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL='/dev/null')
  def indexed(*args,stdin=None):
   return subprocess.run(['/usr/bin/git','-c','safe.directory=*','-C',str(REPO),*args],
       input=stdin,text=True,capture_output=True,check=True,timeout=10,env=env,**CORE_ARGS).stdout.strip()
  yield indexed


def prepare(v):
 n = material(v)
 # Hold just the first pending merge CAS until the host has moved the target.
 n['GIT_SHIM'] = n['GIT_SHIM'].replace('while True:',
     "while not (Path(value['directory']) / 'release').is_file():")
 n['GIT_SHIM'] = n['GIT_SHIM'].replace(
     "assert previous['operation'] == row[0][0] and previous['instance'] != instance, 'CAS repeated before restart'",
     "assert (Path(value['directory']) / 'release').is_file(), 'CAS repeated before target movement'")
 n['prepare'](v)
 gates = REPO / '.thala/gates'
 unit = json.loads((gates/'unit.json').read_text())
 unit['evidence_surfaces'].append('base')  # force Resync and a new unit job
 unit.update(how_to_execute='m5_gate.py',required_environment='runner=worktree-exec\npackage=m5_inj_candidate')
 (gates/'unit.json').write_text(json.dumps(unit))
 integration = dict(unit, id='integration', ship_required=True,
                    evidence_surfaces=['integration_tree','base','spec'],
                    implementation_paths=['m5_gate.py'])
 (gates/'integration.json').write_text(json.dumps(integration))
 os.chown(gates/'integration.json',23003,23003)
 return {}

def seed(v):
 # Freeze is already installed. Write objects only; the host moves inject with
 # advance-target, keeping the frozen trial tip and image source tree intact.
 old=git('rev-parse','refs/heads/m5-inject')
 with index_git() as indexed:
  indexed('read-tree',old)
  files={'.thala/gates/'+name:(REPO/'.thala/gates'/name).read_text()
         for name in ('unit.json','integration.json')}
  files['m5_gate.py']='import m5_inj_candidate\nassert m5_inj_candidate.EXPECTED == \"M5 injection candidate\"\n'
  for path,content in files.items():
   blob=indexed('hash-object','-w','--stdin',stdin=content)
   indexed('update-index','--add','--cacheinfo','100644',blob,path)
  tree=indexed('write-tree')
  commit=indexed('commit-tree',tree,'-p',old,stdin='M5 injection gate material\n')
 return dict(old=old,commit=commit)


def install(v):
 n=material(v)
 # Reuse the scoped merge control, with INJ-09's own directory and claim.
 return n['install'](v)

def directory(v):
 return ROOT/'INJ-09'/v['claim']

def readback(v):
 # Read only this claim in one SQLite snapshot; no unrelated fixture proof.
 with sqlite3.connect('file:'+DB+'?mode=ro',uri=True) as db:
  db.row_factory=sqlite3.Row
  db.execute('BEGIN')
  data={}
  for key,table in [('jobs','jobs'),('results','job_results'),('evidence','evidence'),
                   ('git_operations','git_operations'),('ships','ship_candidates'),
                   ('candidates','candidates'),('approvals','decisions')]:
   if key=='results':
    sql='SELECT r.* FROM job_results r JOIN jobs j ON j.job_id=r.job_id AND j.attempt=r.attempt WHERE j.claim_id=?'
   else: sql='SELECT * FROM '+table+' WHERE claim_id=? ORDER BY '+('requested_seq' if key=='git_operations' else 'created_seq')
   data[key]=[dict(r) for r in db.execute(sql,(v['claim'],))]
  data['approvals']=[r for r in data['approvals'] if r['kind'] in ('final_approval','derived_approval')]
  data['intents']=[dict(r) for r in db.execute('SELECT i.* FROM merge_intents i JOIN git_operations g ON g.operation_id=i.operation_id WHERE g.claim_id=? ORDER BY i.created_seq',(v['claim'],))]
  row=db.execute('SELECT view_json FROM derived_views WHERE claim_id=?',(v['claim'],)).fetchone()
  data['questions']=json.loads(row[0])['questions'] if row else []
  row=db.execute('SELECT closure_kind FROM claims WHERE claim_id=?',(v['claim'],)).fetchone()
  data['closure']=row[0] if row else None
 for key,branch in [('target','m5-inject'),('trial','m5-trial'),('main','main')]:
  data[key]=git('rev-parse','refs/heads/'+branch)
 marker=directory(v)/'merge/cas-ready.json'
 data['cas']=json.loads(marker.read_text()) if marker.is_file() else None
 data['parents']=git('show','-s','--format=%P',data['target']).split()
 data['target_marker']=git('show',data['target']+':m5_target_moved.txt') if git('ls-tree',data['target'],'m5_target_moved.txt') else None
 return data

def commits(v):
 old=git('rev-parse','refs/heads/m5-inject')
 tree=git('rev-parse',old+'^{tree}')
 # A disjoint real change makes loss of the advanced target observable in the
 # final merge tree as well as its first parent; index uses a temporary directory.
 with index_git() as indexed:
  indexed('read-tree',tree)
  blob=indexed('hash-object','-w','--stdin',stdin='M5 target movement\n')
  indexed('update-index','--add','--cacheinfo','100644',blob,'m5_target_moved.txt')
  tree=indexed('write-tree')
  commit=indexed('commit-tree',tree,'-p',old,stdin='M5 injection target\n')
  # A second immutable commit is for the stale-read race only, never pushed.
  race=indexed('commit-tree',tree,'-p',old,stdin='M5 concurrent target\n')
 return dict(old=old,commit=commit,race=race)


def release(v):
 (directory(v)/'merge/release').touch()
 return {}

def restore(v):
 return material(v)['restore'](v)

if __name__=='__main__':
 v=json.load(sys.stdin)
 print(json.dumps(globals()[sys.argv[1]](v)))
'''

C7_CASES = {
    'F-C7R2': 'c7_b_container_advance_target_after_approval_rebinds',
    'F-C7R3': 'c7_b_advance_target_refuses_stale_old_value',
    'F-C7R7': 'c7_advance_target_refuses_trial_branch',
}

# Host fake Docker forwards everything to the actual Docker executable. Only a
# successful read of this disposable container's inject tip triggers the race.
TARGET_RACE_DOCKER = '''#!@PYTHON@
import json, os, subprocess, sys
from pathlib import Path
a=sys.argv[1:]
r=subprocess.run([@DOCKER@,*a],stdin=None,capture_output=True)
if a[:4]==['exec','--user','thala-core',@CONTAINER@] and a[4:6]==['sh','-lc'] and a[6:]==['git -C /git/repo rev-parse refs/heads/m5-inject'] and r.returncode==0:
 marker=Path(@MARKER@)
 if not marker.exists():
  old=r.stdout.decode().strip()
  assert old==@OLD@, 'race old tip changed'
  subprocess.run([@DOCKER@,'exec','--user','thala-core',@CONTAINER@,
                  '/usr/bin/git','-C','/git/repo','update-ref','refs/heads/m5-inject',@RACE@,old],check=True)
  marker.write_text(json.dumps(dict(old=old,new=@RACE@)))
sys.stdout.buffer.write(r.stdout);sys.stderr.buffer.write(r.stderr)
sys.exit(r.returncode)
'''


def _target_call(container, operation, value):
    result = subprocess.run(['docker','exec','-i','--user','0',container,'python3','-I','-c',
                             TARGET_SUPPORT,operation],input=json.dumps(value).encode(),
                            capture_output=True,check=False,timeout=30)
    if result.returncode:
        raise _Failure(f'target {operation} 失敗：{result.stderr.decode(errors="replace")[-1000:]}')
    data=json.loads(result.stdout)
    if not isinstance(data,dict):
        raise _Failure('target 讀回無法判讀')
    return data


def target_fixture(release, test, case):
    """C7-B shares the exact INJ-09 claim flow; refusal cases stop before submit."""
    directory=str(HOST_DIR)
    sys.path.insert(0,directory)
    try:
        import m5_trial_driver as driver
        return driver.container_fixture(release,test,case)
    finally:
        sys.path.remove(directory)


def target_advance(ctl, container, host_root, commit, *, branch='m5-inject', race=None):
    """Run the real thala-ctl, requiring one newly appended C7 ops record."""
    audit=Path(host_root)/'audit/ops.jsonl'
    previous=audit.read_bytes() if audit.exists() else b''
    env=dict(os.environ)
    marker=None
    with tempfile.TemporaryDirectory(prefix='m5-target-race-') as temp:
        if race:
            docker=shutil.which('docker')
            if not docker:
                raise _Failure('找不到 docker')
            marker=Path(temp)/'race.json'
            wrapper=Path(temp)/'docker'
            source=TARGET_RACE_DOCKER.replace('@PYTHON@',sys.executable)
            for key,value in dict(DOCKER=docker,CONTAINER=container,MARKER=str(marker),
                                  OLD=race['old'],RACE=race['race']).items():
                source=source.replace('@'+key+'@',repr(value))
            wrapper.write_text(source);wrapper.chmod(0o700)
            env['PATH']=temp+os.pathsep+env.get('PATH',os.defpath)
        result=subprocess.run([ctl,'advance-target','--repo','/git/repo','--branch',branch,
                               '--commit',commit],env=env,stdin=subprocess.DEVNULL,
                              capture_output=True,text=True,check=False,timeout=60)
        if marker is not None and not marker.is_file():
            raise _Failure('stale-read race 未執行')
    content=audit.read_bytes()
    if not content.startswith(previous):
        raise _Failure('ops 舊紀錄改變')
    rows=[json.loads(line) for line in content[len(previous):].splitlines()]
    if len(rows)!=1 or rows[0].get('command')!='advance-target' \
            or rows[0].get('flag_names')!=['--repo','--branch','--commit'] \
            or rows[0].get('declared_purpose')!='c7_injection':
        raise _Failure('advance-target 缺本次 c7_injection ops 紀錄')
    return result

class _Failure(Exception):
    pass


def _ensure_case(case: str) -> str:
    if case not in FIXTURE_CASES:
        raise ValueError(f"unsupported case: {case}")
    return case


def _success(case: str, mode: str) -> str:
    return f"OK {case} {mode}"


def _not_implemented(case: str, mode: str) -> int:
    print(f"FAILED {case} not_implemented mode={mode}", flush=True)
    return 4


# --- container side (runs as root through docker exec / docker run) ---

def _as_core() -> dict:
    if CLI_USER is None:
        return {}
    return {"user": CLI_USER, "group": CLI_USER, "extra_groups": []}


def _config() -> str:
    # F-INJ-12 binds the host config directory over /etc/thala (J14); like thala-init
    # and thala-ctl, fall back to the image default when it holds no daemon.json.
    return CONFIG if os.path.isfile(CONFIG) else IMAGE_DEFAULT_CONFIG


def _core_env() -> dict:
    return {"PATH": "/opt/thala/bin:/usr/bin:/bin", "HOME": CLI_HOME, "LANG": "C.UTF-8",
            "THALA_CONFIG": _config(), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}


def _core_run(*args: str, stdin: bytes | None = None) -> subprocess.CompletedProcess:
    if stdin is None:
        return subprocess.run(args, env=_core_env(), cwd="/", text=True, capture_output=True,
                              stdin=subprocess.DEVNULL, timeout=CLI_TIMEOUT_S, check=False, **_as_core())
    result = subprocess.run(args, env=_core_env(), cwd="/", capture_output=True, input=stdin,
                            timeout=CLI_TIMEOUT_S, check=False, **_as_core())
    return subprocess.CompletedProcess(args, result.returncode, result.stdout.decode(errors="replace"),
                                       result.stderr.decode(errors="replace"))


def _thala(*args: str) -> subprocess.CompletedProcess:
    return _core_run(THALA, "--config", _config(), *args)


def _read_json(path: Path) -> dict:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise _Failure(f"{path.name} 無法讀取") from None
    if not isinstance(value, dict):
        raise _Failure(f"{path.name} 內容無法判讀")
    return value


def _process_state(name: str, pid: object) -> str:
    """/proc State letter of a live `name` process (argv[0] as Command::new spawns it)."""
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 1:
        raise _Failure(f"{name} pid 無法判讀")
    try:
        argv0 = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0]
        status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
    except OSError:
        raise _Failure(f"{name}（pid {pid}）不在") from None
    if os.path.basename(os.fsdecode(argv0)) != name:
        raise _Failure(f"pid {pid} 不是 {name}")
    state = re.search(r"^State:\s+(\S)", status, re.MULTILINE)
    if state is None or state[1] in ("Z", "X"):
        raise _Failure(f"{name}（pid {pid}）已結束")
    return state[1]


def _runtime_pids() -> dict:
    # Core first: pause stops Core before the daemon that hosts the monitor.
    return {"thala-core": _read_json(STATE_DIR / "core-runtime.json").get("pid"),
            "thala-daemon": _read_json(STATE_DIR / "daemon-ready.json").get("daemon_pid")}


def _live_runtime() -> dict:
    pids = _runtime_pids()
    for name, pid in pids.items():
        if _process_state(name, pid) == "T":
            raise _Failure(f"{name}（pid {pid}）已暫停")
    return pids


def _stopped_runtime() -> dict:
    pids = _runtime_pids()
    for name, pid in pids.items():
        if _process_state(name, pid) != "T":
            raise _Failure(f"{name}（pid {pid}）未暫停，Core 仍在")
    return pids


def _daemon_ready() -> None:
    ready = STATE_DIR / "daemon-ready.json"
    if not ready.is_file() or ready.stat().st_size == 0:
        raise _Failure("daemon-ready.json 尚未寫入")
    if not RELEASE_CORE.is_file() or not os.access(RELEASE_CORE, os.X_OK):
        raise _Failure("builtin release 尚未就位")
    health = _thala("health", "--quiet")
    if health.returncode:
        raise _Failure(f"thala health 退出碼 {health.returncode}")


def _probe(case: str, mode: str, check) -> int:
    case = _ensure_case(case)
    try:
        check()
    except (_Failure, OSError, subprocess.SubprocessError) as reason:
        print(f"WAIT {case} {mode} {reason}", flush=True)
        return NOT_READY
    print(_success(case, mode), flush=True)
    return 0


def init_ready(case: str = "F-INJ-13") -> int:
    """First boot: fresh volume initialization finished and the daemon is healthy."""
    return _probe(case, "init-ready", _daemon_ready)


def core_ready(case: str = "F-INJ-13") -> int:
    """Second boot: healthy daemon plus a live Core that has ticked since it started."""
    def check():
        _daemon_ready()
        _live_runtime()
        runtime = (STATE_DIR / "core-runtime.json").stat().st_mtime_ns
        tick = STATE_DIR / "core-tick.json"
        if not tick.is_file() or tick.stat().st_mtime_ns < runtime:
            raise _Failure("Core 尚未完成 tick")
    return _probe(case, "core-ready", check)


def _run_mode(case: str, mode: str, body) -> int:
    case = _ensure_case(case)
    try:
        details = body()
    except _Failure as failure:
        print(f"FAILED {case} {mode}: {failure}", flush=True)
        return 1
    except (OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"FAILED {case} {mode}: {type(error).__name__}: {error}", flush=True)
        return 1
    if details:
        print(f"{case} {details}", flush=True)
    print(_success(case, mode), flush=True)
    return 0


def _chown(path: Path) -> None:
    if CLI_USER is not None:
        os.chown(path, CLI_USER, CLI_USER)


def prepare(case: str = "F-INJ-13", tree: str | None = None) -> int:
    """One-off container after the first boot: seed the managed repo (wp14.inside_prepare).

    F-INJ-12 passes the image source tree: its objects arrive as a git pack on stdin and
    become one base commit for main, m5-trial and m5-inject (freeze install check (i)).
    """
    def body():
        if (case == "F-INJ-12") != (tree is not None):
            raise _Failure("--tree 只用於且必須用於 F-INJ-12")
        if tree is not None and not TREE_ID.fullmatch(tree):
            raise _Failure("source tree id 無法判讀")
        markers = [_read_json(VOLUME_ROOT / name / "volume-set.json") for name in VOLUMES]
        if not all(marker.get("format_version") == 1 and marker.get("state") == "complete"
                   for marker in markers) or len({marker.get("key") for marker in markers}) != 1:
            raise _Failure("volume 初始化未完成")
        if not RELEASE_CORE.is_file():
            raise _Failure("builtin release 尚未就位")
        if os.path.lexists(REPO):
            raise _Failure("受管 repo 已存在，volume 不是全新的")
        pack = sys.stdin.buffer.read() if tree is not None else None
        if pack is not None and not pack.startswith(b"PACK"):
            raise _Failure("stdin 不是 source tree 的 git pack")
        REPO.mkdir(mode=0o755)
        _chown(REPO)

        def git(*args, stdin=None):
            result = _core_run(GIT, "-C", str(REPO), *args, stdin=stdin)
            if result.returncode:
                raise _Failure(f"git {args[0]} 失敗：{result.stderr.strip()[-200:]}")
            return result.stdout.strip()

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Thala fixture")
        git("config", "user.email", "fixture@example.invalid")
        details = None
        if tree is None:
            (REPO / "input.txt").write_text("M5 F-INJ-13 fixture\n", encoding="utf-8")
            _chown(REPO / "input.txt")
            git("add", "input.txt")
            git("commit", "-q", "-m", "F-INJ-13 fixture input")
        else:
            git("index-pack", "--stdin", stdin=pack)
            if _core_run(GIT, "-C", str(REPO), "cat-file", "-t", tree).stdout.strip() != "tree":
                raise _Failure("pack 沒有 image 的 source tree")
            base = git("commit-tree", tree, "-m", "M5 F-INJ-12 fake base")
            for branch in BASE_BRANCHES:
                git("update-ref", f"refs/heads/{branch}", base)
            git("reset", "-q", "--hard", "refs/heads/main")
            details = f"base={base} tree={tree}"
        for name in ("worktrees", "logs"):
            path = REPO / ".git" / name
            path.mkdir(exist_ok=True)
            _chown(path)
        return details
    return _run_mode(case, "prepare", body)


def runtime_pids(case: str = "F-INJ-12") -> int:
    """Identity of the live Core and daemon; F-INJ-12 compares it across each driver run."""
    def body():
        pids = _live_runtime()
        return "runtime " + " ".join(f"{name}={pid}" for name, pid in pids.items())
    return _run_mode(case, "runtime-pids", body)


def _wait_stopped(pids: dict) -> None:
    deadline = time.monotonic() + PAUSE_TIMEOUT_S
    while any(_process_state(name, pid) != "T" for name, pid in pids.items()):
        if time.monotonic() >= deadline:
            raise _Failure("Core 或 daemon 未進入暫停狀態")
        time.sleep(0.01)


def pause(case: str = "F-INJ-13") -> int:
    """Make Core absent: SIGSTOP Core and its daemon while holding the write lock."""
    def body():
        pids = _live_runtime()
        holder = subprocess.Popen(
            [sys.executable, "-I", "-c", LOCK_HOLDER, str(STATE_DIR / "state.db"), str(PAUSE_TIMEOUT_S)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"}, cwd="/", **_as_core())
        try:
            if holder.stdout.readline() != "LOCKED\n":
                raise _Failure("無法取得 state.db 寫入鎖")
            stopped = []
            try:
                for pid in pids.values():
                    os.kill(pid, signal.SIGSTOP)
                    stopped.append(pid)
                _wait_stopped(pids)
            except BaseException:
                for pid in stopped:
                    with contextlib.suppress(OSError):
                        os.kill(pid, signal.SIGCONT)
                raise
        finally:
            try:
                holder.communicate("\n", timeout=PAUSE_TIMEOUT_S)
            except subprocess.TimeoutExpired:
                holder.kill()
                holder.communicate()
        if holder.returncode:
            raise _Failure("state.db 寫入鎖釋放失敗")
        return " ".join(f"paused {name}={pid}" for name, pid in pids.items())
    return _run_mode(case, "pause", body)


def _json_object(result: subprocess.CompletedProcess, command: str) -> dict:
    if result.returncode:
        raise _Failure(f"{command} 退出碼 {result.returncode}：{result.stderr.strip()[-200:]}")
    try:
        value = json.loads(result.stdout)
    except ValueError:
        raise _Failure(f"{command} 輸出不是 JSON") from None
    if not isinstance(value, dict):
        raise _Failure(f"{command} 輸出不是 JSON 物件")
    return value


def inside(case: str = "F-INJ-13") -> int:
    """With Core absent, status/doctor must degrade to a direct read and write nothing."""
    def body():
        if not FAKE_HARNESS.is_file():
            raise _Failure("image 沒有 fake harness")
        pids = _stopped_runtime()
        state_db = STATE_DIR / "state.db"
        with contextlib.closing(sqlite3.connect(f"file:{state_db}?mode=ro", uri=True, timeout=5,
                                                isolation_level=None)) as observer:
            def unchanged(before, command):
                version = observer.execute("PRAGMA data_version").fetchone()[0]
                if version != before[0]:
                    raise _Failure(f"{command} 期間 state.db 有寫入（data_version 改變）")
                if state_db.stat().st_mtime_ns != before[1]:
                    raise _Failure(f"{command} 期間 state.db 的 mtime 改變")

            before = (observer.execute("PRAGMA data_version").fetchone()[0], state_db.stat().st_mtime_ns)
            status = _json_object(_thala("status", "--json"), "thala status --json")
            if status.get("degraded") is not True:
                raise _Failure("thala status --json 未標示 degraded=true")
            unchanged(before, "thala status")
            doctor = _json_object(_thala("doctor", "--json"), "thala doctor --json")
            if not isinstance(doctor.get("entries"), list):
                raise _Failure("thala doctor --json 未回傳 DoctorView")
            # DoctorView has no degradation marker field yet; when one appears it must be set.
            if "degraded" in doctor and doctor["degraded"] is not True:
                raise _Failure("thala doctor --json 的 degraded 標示不是 true")
            marker = "present" if "degraded" in doctor else "absent"
            unchanged(before, "thala doctor")
        if _stopped_runtime() != pids:
            raise _Failure("量測期間 Core 或 daemon 身分改變")
        return f"status_degraded=true doctor_marker={marker} state_db=unchanged"
    return _run_mode(case, "inside", body)


# --- host side ---

def _interrupt(*_):
    raise KeyboardInterrupt()


def _docker(docker: str, env: dict, *args: str, timeout: float | None = None,
            stdin: bytes | None = None):
    result = subprocess.run([docker, *args], env=env, input=stdin,
                            timeout=CONTAINER_TIMEOUT_S if timeout is None else timeout,
                            capture_output=True, check=False,
                            **({} if stdin is not None else {"stdin": subprocess.DEVNULL}))
    return subprocess.CompletedProcess(result.args, result.returncode,
                                       result.stdout.decode(errors="replace"),
                                       result.stderr.decode(errors="replace"))


def _pin_image(docker: str, env: dict, image: str, flavor: str, role: str) -> tuple[str, dict]:
    # Same pin as m5.sh: the image must carry the expected flavor; every run then
    # uses the inspected image id, never the mutable tag.
    result = _docker(docker, env, "image", "inspect", image)
    if result.returncode:
        print(result.stderr, end="", file=sys.stderr, flush=True)
        raise _Failure(f"{role} image 檢查失敗（退出碼 {result.returncode}）")
    try:
        record = json.loads(result.stdout)[0]
        image_id = record["Id"]
        labels = (record.get("Config") or {}).get("Labels") or {}
        actual = labels.get("thala.flavor")
    except (ValueError, LookupError, TypeError, AttributeError):
        raise _Failure(f"{role} image 檢查輸出無法判讀") from None
    if not isinstance(image_id, str) or not IMAGE_ID.fullmatch(image_id):
        raise _Failure(f"{role} image id 無法判讀")
    if actual != flavor:
        raise _Failure(f"{role} image 的 thala.flavor 不是 {flavor}")
    return image_id, labels


def _pin_release(docker: str, env: dict, release: str) -> tuple[str, str]:
    image_id, _ = _pin_image(docker, env, release, RELEASE_FLAVOR, "release")
    return image_id, RELEASE_FLAVOR


def _source_tree(release_labels: dict, test_labels: dict) -> str:
    """The Git tree both images were built from (docker/build.sh labels it)."""
    tree = release_labels.get(SOURCE_TREE_LABEL)
    if not isinstance(tree, str) or not TREE_ID.fullmatch(tree):
        raise _Failure("release image 沒有可用的 source tree label")
    if test_labels.get(SOURCE_TREE_LABEL) != tree:
        raise _Failure("ci-test 與 ci-release 的 source tree 不同")
    return tree


def _source_pack(tree: str, home: Path) -> bytes:
    """A git pack of the source tree's objects from the host checkout (read-only)."""
    env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(home), "LANG": "C.UTF-8",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def git(*args, stdin=None):
        return subprocess.run(["git", "-C", str(REPO_ROOT), *args], env=env, input=stdin,
                              capture_output=True, timeout=CONTAINER_TIMEOUT_S, check=False,
                              **({} if stdin is not None else {"stdin": subprocess.DEVNULL}))

    kind = git("cat-file", "-t", tree)
    if kind.returncode or kind.stdout.strip() != b"tree":
        raise _Failure("host repo 沒有 image 的 source tree")
    objects = git("rev-list", "--objects", tree)
    pack = git("pack-objects", "--stdout", "-q", stdin=objects.stdout) if not objects.returncode else objects
    if pack.returncode or not pack.stdout.startswith(b"PACK"):
        raise _Failure("無法打包 image 的 source tree")
    return pack.stdout


def _fixture(name: str):
    try:
        return json.loads((FIXTURE_DIR / name).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise _Failure(f"fixture {name} 無法讀取") from None


def _json_body(body: str):
    """First JSON value after thala-ctl's verdict line (its inner output is indented)."""
    decoder = json.JSONDecoder()
    for match in re.finditer(r"^[ \t]*[\[{]", body, re.MULTILINE):
        try:
            return decoder.raw_decode(body, match.end() - 1)[0]
        except ValueError:
            continue
    return None


def _not_counted(record: dict, kind: str) -> bool:
    return (record.get("scenario") == kind and record.get("precondition_met") is False
            and record.get("injected_unix") == 0 and record.get("converged_unix") is None
            and record.get("exit_gate") != "pass")


class _Run:
    """Owned containers and volumes of one host run; cleanup removes all of them."""

    def __init__(self, docker: str, env: dict, case: str):
        self.docker, self.env, self.case = docker, env, case
        self.name = f"thala-m5-{case.lower()}-{uuid.uuid4().hex[:12]}"
        self.source = Path(__file__).read_text(encoding="utf-8")
        self.containers: list[str] = []
        self.volumes: list[str] = []
        self.mounts: list[str] = []
        self.binds: list[str] = []

    def dock(self, *args: str, stdin: bytes | None = None) -> subprocess.CompletedProcess:
        return _docker(self.docker, self.env, *args, stdin=stdin)

    @staticmethod
    def check(result: subprocess.CompletedProcess, step: str) -> None:
        if result.returncode:
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")

    def expect(self, result: subprocess.CompletedProcess, mode: str, step: str) -> None:
        print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
        if result.returncode:
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")
        if result.stdout.splitlines().count(_success(self.case, mode)) != 1:
            raise _Failure(f"{step}未回報成功")

    def exec(self, mode: str) -> subprocess.CompletedProcess:
        return self.dock("exec", "--user", "0", self.name, "python3", "-I", "-c", self.source,
                         mode, "--case", self.case)

    def boot(self, image_id: str) -> None:
        # Production entrypoint and default config; only the volumes are temporary.
        self.containers.append(self.name)
        self.check(self.dock("run", "-d", "--name", self.name, "--network", "none", "--read-only",
                             "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                             "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                             "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777", *self.mounts,
                             *self.binds, "--env", "THALA_CONFIG=" + CONFIG, image_id),
                   "以 image 入口啟動容器")

    def wait(self, mode: str) -> None:
        deadline = time.monotonic() + READY_TIMEOUT_S
        while True:
            result = self.exec(mode)
            if result.returncode != NOT_READY:
                self.expect(result, mode, f"{mode} 探測")
                return
            if time.monotonic() >= deadline:
                print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
                raise _Failure(f"{mode} 逾時（{READY_TIMEOUT_S} 秒）")
            time.sleep(READY_POLL_S)

    def initialize(self, image_id: str) -> None:
        for kind in VOLUMES:
            volume = f"{self.name}-{kind}"
            self.volumes.append(volume)
            self.check(self.dock("volume", "create", volume), "建立暫存 volume")
            self.mounts += ["--mount", f"type=volume,src={volume},dst=/{kind}"]
        # First boot on empty volumes: the product performs fresh initialization.
        self.boot(image_id)
        self.wait("init-ready")
        self.check(self.dock("stop", "-t", str(STOP_GRACE_S), self.name), "停止初始化容器")
        self.check(self.dock("rm", self.name), "移除初始化容器")

    def drive(self, image_id: str) -> str:
        self.initialize(image_id)
        prepare_name = self.name + "-prepare"
        self.containers.append(prepare_name)
        self.expect(self.dock("run", "--rm", "--name", prepare_name, "--network", "none", "--read-only",
                              "--user", "0", "--cap-drop=ALL", *CAPABILITIES,
                              "--security-opt=no-new-privileges",
                              "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777", *self.mounts,
                              "--entrypoint", "python3", image_id, "-I", "-c", self.source,
                              "prepare", "--case", self.case),
                    "prepare", "準備受管 repo")
        self.boot(image_id)
        self.wait("core-ready")
        self.expect(self.exec("pause"), "pause", "暫停 Core")
        result = self.exec("inside")
        self.expect(result, "inside", "容器內 inside")
        markers = re.findall(r"\bdoctor_marker=(\S+)", result.stdout)
        if len(markers) != 1 or markers[0] not in ("absent", "present"):
            raise _Failure("容器內 inside 未回報 doctor_marker")
        return markers[0]

    def diagnostics(self) -> None:
        if self.name not in self.containers:
            return
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            result = _docker(self.docker, self.env, "logs", "--tail", "120", self.name,
                             timeout=CLEANUP_TIMEOUT_S)
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)

    def cleanup(self) -> list[str]:
        errors = []
        for name in dict.fromkeys(self.containers):
            try:
                result = _docker(self.docker, self.env, "rm", "-f", name, timeout=CLEANUP_TIMEOUT_S)
            except (OSError, subprocess.SubprocessError):
                errors.append("容器清理失敗")
                continue
            if result.returncode and "No such container" not in result.stderr:
                print(result.stderr, end="", file=sys.stderr, flush=True)
                errors.append("容器清理失敗")
        for volume in self.volumes:
            try:
                result = _docker(self.docker, self.env, "volume", "rm", volume, timeout=CLEANUP_TIMEOUT_S)
            except (OSError, subprocess.SubprocessError):
                errors.append("volume 清理失敗")
                continue
            if result.returncode and "no such volume" not in result.stderr.lower():
                print(result.stderr, end="", file=sys.stderr, flush=True)
                errors.append("volume 清理失敗")
        return errors


class _Inj12Run(_Run):
    """F-INJ-12: the trial driver runs through the real thala-ctl against this container."""

    def __init__(self, docker: str, env: dict, case: str, work: Path):
        super().__init__(docker, env, case)
        self.host_root = work / "host"
        self.config_dir = self.host_root / "config"
        self.evidence = work / "evidence"
        self.config_dir.mkdir(parents=True)
        self.config_dir.chmod(0o755)  # read by the container's Core UID through the bind
        (self.host_root / "audit").mkdir(mode=0o700)
        # thala-ctl's J14 layout: $THALA_HOST_ROOT/config is /etc/thala, read-only.
        self.binds = ["--mount", f"type=bind,src={self.config_dir},dst=/etc/thala,readonly"]
        self.ctl_env = dict(env, THALA_CONTAINER=self.name, THALA_HOST_ROOT=str(self.host_root))

    def drive(self, release_id: str, test_id: str, tree: str, pack: bytes) -> str:
        self.initialize(release_id)
        prepare_name = self.name + "-prepare"
        self.containers.append(prepare_name)
        self.expect(self.dock("run", "--rm", "-i", "--name", prepare_name, "--network", "none",
                              "--read-only", "--user", "0", "--cap-drop=ALL", *CAPABILITIES,
                              "--security-opt=no-new-privileges",
                              "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777", *self.mounts,
                              "--entrypoint", "python3", release_id, "-I", "-c", self.source,
                              "prepare", "--case", self.case, "--tree", tree, stdin=pack),
                    "prepare", "準備受管 repo")
        self.write_bundle(self.generate(test_id))
        self.boot(release_id)
        self.wait("core-ready")
        self.queued_while_cohort_active()
        lane = self.not_counted_without_builder()
        return f"queued=INJ-02 not_counted=INJ-01 lane={lane}"

    def generate(self, test_id: str) -> dict:
        """ci-test's thala-m5-fake-freeze builds the fake J14 bundle from the fixture templates."""
        templates = {"freeze": _fixture("freeze-template.json"),
                     "price_table": _fixture("price-table.json"),
                     "signoffs": _fixture("signoffs.json")}
        name = self.name + "-freeze"
        self.containers.append(name)
        result = self.dock("run", "--rm", "-i", "--name", name, "--network", "none", "--read-only",
                           "--user", f"{CORE}:{CORE}", "--cap-drop=ALL",
                           "--security-opt=no-new-privileges",
                           "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777",
                           "--mount", f"type=volume,src={self.name}-git,dst=/git,readonly",
                           "--env", "HOME=/tmp", "--env", "GIT_CONFIG_NOSYSTEM=1",
                           "--env", "GIT_CONFIG_GLOBAL=/dev/null", "--entrypoint", GENERATOR, test_id,
                           "--repo-dir", str(REPO), "--config", IMAGE_DEFAULT_CONFIG,
                           "--preflight-stamp", time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()),
                           stdin=json.dumps(templates).encode())
        self.check(result, "產生測試凍結包")
        try:
            bundle = json.loads(result.stdout)
        except ValueError:
            raise _Failure("測試凍結包不是 JSON") from None
        if not isinstance(bundle, dict) or not all(BUNDLE_NAME.fullmatch(name) for name in bundle) \
                or not all(name in bundle for name in BUNDLE_REQUIRED):
            raise _Failure("測試凍結包的檔案清單不符")
        return bundle

    def write_bundle(self, bundle: dict) -> None:
        target = self.config_dir / "m5-exit"
        target.mkdir()
        target.chmod(0o755)
        for name, value in bundle.items():
            path = target / name
            path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
            path.chmod(0o644)

    def ctl(self, *args: str) -> subprocess.CompletedProcess:
        return subprocess.run([str(THALA_CTL), *args], env=self.ctl_env, text=True, capture_output=True,
                              stdin=subprocess.DEVNULL, timeout=CONTAINER_TIMEOUT_S, check=False)

    def status(self) -> dict:
        result = self.ctl("exec", "status", "--json")
        heading, _, body = result.stdout.partition("\n")
        status = _json_body(body) if result.returncode == 0 and heading == OK_HEADING else None
        if not isinstance(status, dict) or not isinstance(status.get("claims"), list):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("thala-ctl exec status 讀回失敗")
        return status

    def claim_view(self, claim: str):
        views = [view for view in self.status()["claims"]
                 if isinstance(view, dict) and view.get("claim") == claim]
        return views[0] if len(views) == 1 else None

    def pids(self) -> dict:
        result = self.exec("runtime-pids")
        self.expect(result, "runtime-pids", "讀取 Core／daemon pid")
        found = re.findall(rf"^{re.escape(self.case)} runtime thala-core=(\d+) thala-daemon=(\d+)$",
                           result.stdout, re.MULTILINE)
        if len(found) != 1:
            raise _Failure("runtime-pids 輸出無法判讀")
        return {"thala-core": int(found[0][0]), "thala-daemon": int(found[0][1])}

    def driver(self, scenario: str, run_id: str) -> tuple[int, str, list]:
        try:
            result = subprocess.run([sys.executable, "-I", str(DRIVER), "--mode", "fault", "--fake",
                                     "--scenario", scenario, "--out", str(self.evidence),
                                     "--run-id", run_id, "--thala-ctl", str(THALA_CTL)],
                                    env=self.ctl_env, text=True, capture_output=True,
                                    stdin=subprocess.DEVNULL, timeout=DRIVER_TIMEOUT_S, check=False)
        except subprocess.TimeoutExpired:
            raise _Failure(f"driver {scenario} 逾時（{DRIVER_TIMEOUT_S} 秒）") from None
        output = result.stdout + result.stderr
        print(output, end="", file=sys.stderr, flush=True)
        path = self.evidence / "faults" / f"{run_id}.jsonl"
        try:
            records = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()] \
                if path.exists() else []
        except (OSError, ValueError):
            raise _Failure(f"driver {scenario} 的 JSONL 無法判讀") from None
        return result.returncode, output, records

    def same_runtime(self, before: dict, scenario: str) -> None:
        if self.pids() != before:
            raise _Failure(f"{scenario} 期間 Core 或 daemon 的 pid 改變（被注入）")

    def queued_while_cohort_active(self) -> None:
        """INJ-02 affects the whole container: with a cohort claim active it only queues."""
        directory = self.config_dir / "m5-inject"
        directory.mkdir()
        directory.chmod(0o755)
        path = directory / f"{COHORT_CLAIM}.json"
        path.write_text(json.dumps(_fixture("cohort-claim.json"), ensure_ascii=False, indent=2) + "\n",
                        encoding="utf-8")
        path.chmod(0o644)
        result = self.ctl("exec", "submit", "--file", f"/etc/thala/m5-inject/{COHORT_CLAIM}.json")
        if result.returncode or not result.stdout.startswith(OK_HEADING + "\n"):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("cohort claim 提交失敗")
        deadline = time.monotonic() + READY_TIMEOUT_S
        while True:
            view = self.claim_view(COHORT_CLAIM)
            if isinstance(view, dict) and view.get("closed") is False and view.get("lane") is None:
                break
            if time.monotonic() >= deadline:
                raise _Failure("cohort claim 未以 active（無 lane）出現在 status")
            time.sleep(READY_POLL_S)
        before = self.pids()
        rc, output, records = self.driver("INJ-02", "inj12-queued")
        self.same_runtime(before, "INJ-02")
        if rc != 3 or "QUEUED INJ-02" not in output \
                or any(token in output for token in ("NOT_COUNTED", "PASS", "OK INJ-02")):
            raise _Failure(f"cohort active 時 INJ-02 未排隊（退出碼 {rc}）")
        if len(records) != 1 or not _not_counted(records[0], "daemon_kill") \
                or records[0].get("claim") != "" or records[0].get("lane_id") != "":
            raise _Failure("INJ-02 排隊的 JSONL 不是 precondition_met=false 的未注入紀錄")
        if any(isinstance(view, dict) and str(view.get("claim", "")).startswith("inject-inj-02-")
               for view in self.status()["claims"]):
            raise _Failure("INJ-02 排隊時仍提交了注入 claim")

    def not_counted_without_builder(self) -> str:
        """INJ-01's builder never runs here: the driver times out, injects nothing, counts nothing."""
        before = self.pids()
        rc, output, records = self.driver("INJ-01", "inj12-not-counted")
        self.same_runtime(before, "INJ-01")
        if rc != 3 or "NOT_COUNTED INJ-01" not in output \
                or any(token in output for token in ("QUEUED", "PASS", "OK INJ-01")):
            raise _Failure(f"builder 未 running 時 INJ-01 未以 NOT_COUNTED 結束（退出碼 {rc}）")
        claim = "inject-inj-01-inj12-not-counted"
        if len(records) != 1 or not _not_counted(records[0], "core_kill") \
                or records[0].get("claim") != claim \
                or not re.fullmatch(r"lane-[0-9]+", str(records[0].get("lane_id"))):
            raise _Failure("INJ-01 的 JSONL 不是 precondition_met=false 的未注入紀錄")
        lane = records[0]["lane_id"]
        view = self.claim_view(claim)
        if not isinstance(view, dict) or view.get("lane") != lane or view.get("closed") is not False:
            raise _Failure("注入 claim 未掛在它的 fault_injection lane 上")
        return lane


def host(release: str, test: str, case: str = "F-INJ-13") -> int:
    """Host-side driver: PASS only after every container step of the case succeeded."""
    case = _ensure_case(case)
    if not release or not test:
        raise ValueError("host fixture requires both release and test image identifiers")
    label = f"{case} {FIXTURE_CASES[case]}"
    docker = shutil.which("docker")
    if docker is None:
        print(f"FAIL {label}: 找不到 docker", flush=True)
        return 1
    work = Path(tempfile.mkdtemp(prefix="thala-m5-"))
    env = {key: value for key, value in os.environ.items() if key in DOCKER_ENVIRONMENT}
    env.update(HOME=str(work), LANG="C.UTF-8", PYTHONDONTWRITEBYTECODE="1")
    run = _Inj12Run(docker, env, case, work) if case == "F-INJ-12" else _Run(docker, env, case)
    failures = []
    # KeyboardInterrupt (and SIGTERM) still remove the owned resources (wp14.py).
    previous = signal.signal(signal.SIGTERM, _interrupt)
    try:
        if case == "F-INJ-12":
            release_id, release_labels = _pin_image(docker, env, release, RELEASE_FLAVOR, "release")
            test_id, test_labels = _pin_image(docker, env, test, TEST_FLAVOR, "test")
            tree = _source_tree(release_labels, test_labels)
            summary = run.drive(release_id, test_id, tree, _source_pack(tree, work))
            detail = f"image_id={release_id} test_id={test_id} {summary}"
        else:
            image_id, flavor = _pin_release(docker, env, release)
            marker = run.drive(image_id)
            detail = f"image_id={image_id} flavor={flavor} test={test} doctor_marker={marker}"
    except _Failure as failure:
        failures.append(str(failure))
    except subprocess.TimeoutExpired as error:
        failures.append(f"docker 命令逾時（{error.timeout} 秒）")
    except (OSError, subprocess.SubprocessError):
        failures.append("無法執行 docker 或讀取 fixture")
    finally:
        try:
            if failures:
                run.diagnostics()
            failures.extend(run.cleanup())
        finally:
            signal.signal(signal.SIGTERM, previous)
            shutil.rmtree(work, ignore_errors=True)
    if failures:
        print(f"FAIL {label}: {'；'.join(failures)}", flush=True)
        return 1
    print(f"PASS {label} {detail}", flush=True)
    return 0


CONTAINER_MODES = {"init-ready": init_ready, "prepare": prepare, "core-ready": core_ready,
                   "pause": pause, "inside": inside, "runtime-pids": runtime_pids}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
    )
    subparsers = parser.add_subparsers(dest="mode")

    host_parser = subparsers.add_parser("host", help="host-side case driver")
    host_parser.add_argument("release")
    host_parser.add_argument("test")
    host_parser.add_argument("--case", default="F-INJ-13")

    for mode in CONTAINER_MODES:
        container_parser = subparsers.add_parser(mode, help="container-side step (root in the container)")
        container_parser.add_argument("--case", default="F-INJ-13")
        if mode == "prepare":
            container_parser.add_argument("--tree", help="F-INJ-12: image source tree (git pack on stdin)")

    status_parser = subparsers.add_parser("status", help="degraded status check (not implemented)")
    status_parser.add_argument("--json", action="store_true")
    status_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    doctor_parser = subparsers.add_parser("doctor", help="degraded doctor check (not implemented)")
    doctor_parser.add_argument("--json", action="store_true")
    doctor_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    args = parser.parse_args(argv)
    if args.mode == "host":
        return host(args.release, args.test, args.case)
    if args.mode == "prepare":
        return prepare(args.case, args.tree)
    if args.mode in CONTAINER_MODES:
        return CONTAINER_MODES[args.mode](args.case)
    if args.mode in ("status", "doctor"):
        return _not_implemented("F-INJ-13", args.mode)

    parser.print_help(file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ValueError as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(2)
    except OSError as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(4)
