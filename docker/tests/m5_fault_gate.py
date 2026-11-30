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

F-GC2 and F-GC4 (spec §11.5) boot ci-test the same way, with one ordinary claim
(no lane, target m5-trial) whose builder stays launched. After that job is
running, `thala drain` opens the drain gate without waiting. gc-readback must
then exit 3 while an unreachable loose object remains: F-GC2 through
`m5_gc_readback.py`, F-GC4 through `thala m5 gc-readback` as root. The claim is
cancelled, one unregistered `thala/` branch is left, and the same refusal is
required for that exit-gate failure. Running git gc is FAIL. This is not the
post-drain readback (F-GC3).
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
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
    # These entries also label the shared core-ready probe used by sibling
    # host fixtures. Their setup remains owned by m5_trial_driver; accepting
    # the IDs here only lets the probe preserve the caller's case label.
    "F-INJ-01": "m5_inj01_core_kill_mid_builder_keeps_generation_and_budget",
    "F-INJ-02": "m5_inj02_daemon_sigkill_during_review_keeps_instance",
    "F-INJ-03": "m5_inj03_container_restart_after_merge_intent_reuses_intent",
    "F-INJ-05": "m5_inj05_provider_config_corruption_isolated_to_provider",
    "F-INJ-06": "m5_inj06_selection_mismatch_rejected_history_only",
    "F-INJ-07": "m5_inj07_candidate_state_access_denied_eacces",
    "F-INJ-08": "m5_inj08_build_id_mismatch_history_only_no_1302",
    "F-INJ-09": "m5_inj09_target_moves_after_approval_resync_rebind",
    "F-INJ-10": "m5_inj10_c9_concurrent_claim_during_fence_m5_rc",
    "F-INJ-11": "m5_inj11_each_scenario_converges_exit_gate_witness_ops",
    "F-CZ1": "s17f_6_exit_gate_reports_four_numbers_and_exit_code",
    "F-CZ2": "s17f_6_exit_gate_refuses_with_active_jobs",
    "F-CZ3": "s17f_6_temporary_ref_classification_matches_plan",
    "F-CZ4": "s17f_6_candidate_ref_unaccounted_fails",
    "F-AUD11": "m5_aud11_exec_root_m5_items_fixed_argv_no_free_params",
    "F-INJ-12": "m5_inj12_precondition_not_met_means_not_counted_as_pass",
    "F-INJ-13": "m5_inj13_status_doctor_degrade_read_only_when_core_absent",
    "F-INJ-04": "m5_inj04_hot_upgrade_with_three_active_claims_no_job_lost",
    "F-CZ6": "m5_cz6_exit_gate_after_release_switch_waits_for_git_effects_gate",
    "F-C7R2": "c7r2_target_advance",
    "F-C7R3": "c7r3_target_refusal",
    "F-C7R7": "c7r7_target_race_refusal",
    "F-AUD6": "m5_aud6_declared_purpose_exec_root_not_counted",
    "F-GC2": "s17f_7_gc_readback_refused_with_active_jobs",
    "F-GC4": "s17f_7_gc_readback_prechecks_inside_subcommand_exit3",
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
GC_WAIT_S = 240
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
GC_CASES = frozenset({"F-GC2", "F-GC4"})
TREE_CASES = frozenset({"F-INJ-12", "F-AUD6", "F-AUD11", "F-CZ1", "F-CZ2", "F-CZ3", "F-CZ4", *GC_CASES})
GC_CLAIM = "m5-gc-cohort"
GC_SCRIPT = HOST_DIR / "m5_gc_readback.py"
GC_DIR = Path("/claim/m5-gc")
GC_SKILLS = Path("/skills")
GC_CREDENTIALS = Path("/run/thala-cred-src")
GC_RELEASE = "/claim/m5-gc/hold-builder"
GC_BRANCH = "thala/gc-unregistered"
GC_CANCEL_REASON = "結束 claim，讓 exit-gate 只看未登記分支"
FAKE_CREDENTIAL_UID = 65530
# The shim runs as the job uid. @CONTROL@ is the scenario file inside GC_DIR.
GC_SHIM = r'''#!/usr/bin/python3
import json, os, re, subprocess, sys
from pathlib import Path
args = sys.argv[1:]
original = "/opt/harness/bin/claude"
env = dict(os.environ)
env.pop("THALA_FAKE_SCENARIO", None)
if not args or args[0] != "-p":
    os.execve(original, [original, *args], env)
prompt = sys.stdin.read()
value = json.loads(Path("@CONTROL@").read_text(encoding="utf-8"))
goal = re.search(r"^# Goal\n([^\n]+)$", prompt, re.M)
stage = re.search(r"^# Stage\npersona: (planner|builder|reviewer)\nstage: ([^\n]+)", prompt, re.M)
job = os.environ.get("THALA_JOB", "")
if (not goal or goal.group(1) != value["claim"] or not stage
        or not re.fullmatch(r"[A-Za-z0-9._-]+@[0-9]+", job)):
    result = subprocess.run([original, *args], input=prompt, text=True, env=env)
    raise SystemExit(result.returncode)
model = args[args.index("--model") + 1] if "--model" in args else ""
scenario = {"paid_call": False, "model": model, "claude_assistant_identity": True,
            "skill_usage_reported": True, "used_skills": [], "payload": {}}
persona = stage.group(1)
if persona == "planner":
    scenario["payload"] = value["plan"]
elif persona == "builder":
    scenario["wait_for_release_file"] = value["release"]
    scenario["wait_timeout_ms"] = 600000
else:
    scenario["payload"] = {"findings": []}
path = Path(os.environ["HOME"]) / "m5-gc-scenario.json"
path.write_text(json.dumps(scenario), encoding="utf-8")
path.chmod(0o600)
env["THALA_FAKE_SCENARIO"] = str(path)
result = subprocess.run([original, *args], input=prompt, text=True, env=env)
payload = Path(os.environ["HOME"]) / "payload.json"
if payload.is_file():
    body = json.loads(payload.read_text(encoding="utf-8"))
    if isinstance(body, dict):
        body.pop("observed_agent_model", None)
        payload.write_text(json.dumps(body), encoding="utf-8")
raise SystemExit(result.returncode)
'''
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
  # The frozen target still has RC gates; replace that set in this private index.
  indexed('rm','-q','-f','--cached','--ignore-unmatch','--',':(glob).thala/gates/*.json')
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


def _ops_lists_op_id(output: str, op_id: str) -> bool:
    """Return whether an unclassified-action row names this op_id."""
    return any(line.strip().split(None, 1)[0].split('\t', 1)[0] == op_id
               for line in output.splitlines() if line.strip())


def aud6_gc_not_counted(record, unclassified_output, classify_rc, classify_output):
    """Validate the observed gc-readback ops classification without claiming execution state."""
    if not isinstance(record, dict):
        return False
    op_id = record.get('op_id')
    if not isinstance(op_id, str) or not op_id:
        return False
    if record.get('command') != 'exec-root m5 gc-readback' \
            or record.get('declared_purpose') != 'gc_readback':
        return False
    if not isinstance(unclassified_output, str) or _ops_lists_op_id(unclassified_output, op_id):
        return False
    if type(classify_rc) is not int or classify_rc != 3 or not isinstance(classify_output, str):
        return False
    return ('已分類、不是變更動作，或依映射自動不計入' in classify_output
            and '此動作不需人工歸類（REFUSED）' in classify_output
            and 'idle 營運動作' not in classify_output)


def aud6_foreign_refused(before, after, command_rc, command_output, *, payload_executed=False):
    """Validate one recorded whitelist refusal and require offline payload evidence when available."""
    if payload_executed is not False or not isinstance(before, list) or not isinstance(after, list):
        return False
    if len(after) != len(before) + 1 or after[:len(before)] != before:
        return False
    added = after[-1]
    if (not isinstance(added, dict) or added.get('command') != 'exec-root admin'
            or added.get('declared_purpose') is not None):
        return False
    if type(command_rc) is not int or command_rc != 3 or not isinstance(command_output, str):
        return False
    return 'REFUSED 不在 exec-root 白名單' in command_output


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


def _process_started_ns(pid: int) -> tuple[int, int]:
    """Return this live process's /proc start ticks and estimated wall-clock start."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="ascii")
        fields = stat[stat.rfind(")") + 1:].split()
        start_ticks = int(fields[19])
        uptime_ns = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
        clock_ticks = int(os.sysconf("SC_CLK_TCK"))
        if start_ticks < 0 or uptime_ns < 0 or clock_ticks <= 0:
            raise ValueError("invalid process clock")
        started_ns = time.time_ns() - uptime_ns + start_ticks * 1_000_000_000 // clock_ticks
    except (IndexError, OSError, ValueError, OverflowError):
        raise _Failure("Core 的 process start time 無法判讀") from None
    return start_ticks, started_ns


def _core_has_ticked(pid: int) -> bool:
    identity = _read_json(STATE_DIR / "core-runtime.json")
    recorded_start = identity.get("process_start_time")
    if type(recorded_start) is not int or recorded_start <= 0:
        raise _Failure("core-runtime.json 缺少有效 process_start_time")
    actual_start, started_ns = _process_started_ns(pid)
    if actual_start != recorded_start:
        raise _Failure("core-runtime.json 不屬於目前 Core process")
    tick_path = STATE_DIR / "core-tick.json"
    tick = _read_json(tick_path)
    tick_unix = tick.get("tick_unix")
    if type(tick_unix) is not int or tick_unix <= 0:
        raise _Failure("core-tick.json 缺少有效 tick_unix")
    if tick_path.stat().st_mtime_ns <= started_ns:
        raise _Failure("Core 尚未完成本次 process 的 tick")
    return True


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
        pids = _live_runtime()
        _core_has_ticked(pids["thala-core"])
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
        if (case in TREE_CASES) != (tree is not None):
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
            message = "M5 F-INJ-12 fake base" if case == "F-INJ-12" else f"M5 {case} fake base"
            base = git("commit-tree", tree, "-m", message)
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


def _own_uid(path: Path, uid: int, gid: int | None = None, *, link: bool = False) -> None:
    """chown only as root. Offline tests (no CLI user, not root) leave the caller owner."""
    if os.geteuid() != 0:
        if CLI_USER is None:
            return
        raise _Failure("容器步驟必須以 root 執行")
    if gid is None:
        gid = uid
    if link:
        os.lchown(path, uid, gid)
    else:
        os.chown(path, uid, gid)


def gc_jobs(case: str = "F-GC2") -> int:
    """Count this claim's launched builder jobs that have not collected a terminal result."""
    def body():
        database = STATE_DIR / "state.db"
        with contextlib.closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=5,
                                                isolation_level=None)) as connection:
            (count,) = connection.execute(
                "SELECT count(*) FROM jobs WHERE claim_id=? AND persona='builder' "
                "AND state='launched' AND terminal_collected=0",
                (GC_CLAIM,),
            ).fetchone()
        return f"builders={count}"
    return _run_mode(case, "gc-jobs", body)


def gc_target_snapshot(case: str = "F-GC2") -> int:
    """Read the exact managed target-tip snapshot needed by gc-readback's claim doctor."""
    def body():
        database = STATE_DIR / "state.db"
        with contextlib.closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=5,
                                                isolation_level=None)) as connection:
            row = connection.execute(
                "SELECT i.reason FROM snapshots s LEFT JOIN isolated_snapshots i "
                "ON i.snapshot_id=s.snapshot_id WHERE s.kind='git_target_tip' "
                "AND json_extract(s.body_json, '$.git_target_tip.repo')=? "
                "AND json_extract(s.body_json, '$.git_target_tip.branch')=? "
                "ORDER BY s.observed_seq DESC LIMIT 1",
                ("repo", "m5-trial"),
            ).fetchone()
        available = row is not None and row[0] is None
        isolated = row is not None and row[0] is not None
        return f"target_snapshot={str(available).lower()} isolated={str(isolated).lower()}"
    return _run_mode(case, "gc-target-snapshot", body)


def gc_closed(case: str = "F-GC2") -> int:
    """Read the claim's durable closure directly when its status projection is stale."""
    def body():
        database = STATE_DIR / "state.db"
        with contextlib.closing(sqlite3.connect(f"file:{database}?mode=ro", uri=True, timeout=5,
                                                isolation_level=None)) as connection:
            row = connection.execute("SELECT closure_kind FROM claims WHERE claim_id=?",
                                     (GC_CLAIM,)).fetchone()
        if row is None:
            raise _Failure("claim closure 讀回失敗")
        return f"closed={str(row[0] is not None).lower()}"
    return _run_mode(case, "gc-closed", body)


def gc_release(case: str = "F-GC2") -> int:
    """Release the held fake builder after the active-job refusal was observed."""
    def body():
        release = Path(GC_RELEASE)
        release.parent.mkdir(parents=True, exist_ok=True)
        release.touch(mode=0o644, exist_ok=True)
        release.chmod(0o644)
        _own_uid(release, CORE)
        return "builder released"
    return _run_mode(case, "gc-release", body)


def gc_object(case: str = "F-GC2", oid: str | None = None) -> int:
    """Plant an unreachable loose object, or fail if a planted object was pruned."""
    def body():
        if oid is not None:
            if not TREE_ID.fullmatch(oid):
                raise _Failure("object id 無法判讀")
            probed = _core_run(GIT, "-c", "safe.directory=*", "-C", str(REPO), "cat-file", "-e", oid)
            if probed.returncode:
                raise _Failure("不可達 object 已被 gc")
            return None
        planted = _core_run(
            GIT, "-c", "safe.directory=*", "-C", str(REPO), "hash-object", "-w", "--stdin",
            stdin=f"unreachable loose object {time.time_ns()}\n".encode())
        if planted.returncode:
            raise _Failure(f"寫入不可達 object 失敗：{planted.stderr.strip()[-200:]}")
        written = planted.stdout.strip()
        if not TREE_ID.fullmatch(written):
            raise _Failure("不可達 object 無法判讀")
        return written
    return _run_mode(case, "gc-object", body)


def gc_branch(case: str = "F-GC2") -> int:
    """Leave one unregistered thala/ branch. It is not recorded as a worktree."""
    def body():
        updated = _core_run(GIT, "-c", "safe.directory=*", "-C", str(REPO), "update-ref",
                            f"refs/heads/{GC_BRANCH}", "refs/heads/m5-trial")
        if updated.returncode:
            raise _Failure(f"留下未登記分支失敗：{updated.stderr.strip()[-200:]}")
        return GC_BRANCH
    return _run_mode(case, "gc-branch", body)


def gc_material(case: str = "F-GC2") -> int:
    """Writable one-off: shim, skills, fake credential, and the unit gate commit."""
    def body():
        try:
            value = json.loads(sys.stdin.read())
        except ValueError:
            raise _Failure("gc-material 輸入不是 JSON") from None
        if not isinstance(value, dict):
            raise _Failure("gc-material 輸入不是 JSON 物件")
        missing = [key for key in ("claim", "plan", "gate") if key not in value]
        if missing:
            raise _Failure(f"gc-material 缺 {missing[0]}")
        claim, plan, gate = value["claim"], value["plan"], value["gate"]
        GC_DIR.mkdir(parents=True, exist_ok=True)
        GC_DIR.chmod(0o755)
        _own_uid(GC_DIR, CORE)
        shim = GC_DIR / "claude"
        shim.write_text(GC_SHIM.replace("@CONTROL@", str(GC_DIR / "scenario.json")), encoding="utf-8")
        shim.chmod(0o755)
        _own_uid(shim, CORE)
        scenario = GC_DIR / "scenario.json"
        scenario.write_text(json.dumps({"claim": claim, "plan": plan, "release": GC_RELEASE},
                                       ensure_ascii=False),
                            encoding="utf-8")
        scenario.chmod(0o644)
        _own_uid(scenario, CORE)
        GC_SKILLS.mkdir(parents=True, exist_ok=True)
        generation = GC_SKILLS / "gen-smoke"
        generation.mkdir(exist_ok=True)
        (generation / ".complete").touch()
        current = GC_SKILLS / "current"
        if not os.path.lexists(current):
            current.symlink_to("gen-smoke")
        skill_stat = GC_SKILLS.stat()
        for path in (generation, generation / ".complete", current):
            _own_uid(path, skill_stat.st_uid, skill_stat.st_gid, link=True)
        GC_CREDENTIALS.mkdir(parents=True, exist_ok=True)
        GC_CREDENTIALS.chmod(0o700)
        source = GC_CREDENTIALS / "claude"
        source.mkdir(mode=0o700, exist_ok=True)
        source.chmod(0o700)
        credential = source / ".credentials.json"
        credential.write_text('{"fixture":"m5-gc-fake-only"}\n', encoding="utf-8")
        credential.chmod(0o600)
        listed = set()
        for line in Path("/etc/passwd").read_text(encoding="utf-8").splitlines():
            fields = line.split(":")
            if len(fields) > 2 and fields[2].isdigit():
                listed.add(int(fields[2]))
        if FAKE_CREDENTIAL_UID in listed:
            raise _Failure("假憑證 uid 已存在於 passwd")
        _own_uid(credential, FAKE_CREDENTIAL_UID)

        def git(*args: str) -> str:
            result = _core_run(GIT, "-c", "safe.directory=*", "-C", str(REPO), *args)
            if result.returncode:
                raise _Failure(f"git {args[0]} 失敗：{result.stderr.strip()[-200:]}")
            return result.stdout.strip()

        # R35: commit removal before declaring this fixture's unit gate.
        if git("ls-files", "--", ":(glob).thala/gates/*.json"):
            git("rm", "-q", "--", ":(glob).thala/gates/*.json")
            git("commit", "-q", "-m", "M5 remove inherited RC gates")
        gates = REPO / ".thala" / "gates"
        gates.mkdir(parents=True, exist_ok=True)
        unit = gates / "unit.json"
        unit.write_text(json.dumps(gate, ensure_ascii=False) + "\n", encoding="utf-8")
        for path in (REPO / ".thala", gates, unit):
            _own_uid(path, CORE)

        if git("status", "--porcelain"):
            git("add", ".thala/gates/unit.json")
            git("commit", "-q", "-m", f"M5 {case} unit gate")
        head = git("rev-parse", "HEAD")
        for branch in BASE_BRANCHES:
            git("update-ref", f"refs/heads/{branch}", head)
        return f"claim={claim}"
    return _run_mode(case, "gc-material", body)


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


def align_capability_tiers(config: dict) -> None:
    """R105-F10：J14 要求 daemon 的 capability_tiers 等於凍結名單的 tier 表（與正式 regen 同源）。

    image 預設設定的 tier 表涵蓋一般派工的所有模型；測試容器只保留 fixture 量測名單內的列，
    revision 與 tier 值沿用 image 預設，不另造資料。"""
    roles = _fixture("freeze-template.json")["measurement_input"]
    union = {(m["harness"], m["model"]) for key in ("planners", "builders", "reviewers")
             for m in roles[key]}
    tiers = config.get("capability_tiers")
    if not isinstance(tiers, dict) or "entries" not in tiers:
        return  # 單元測試的替身設定沒有 tier 表；真實 image 預設設定一律帶完整 tier 表。
    entries = [e for e in tiers["entries"]
               if (e["agent_model"]["harness"], e["agent_model"]["model"]) in union]
    if {(e["agent_model"]["harness"], e["agent_model"]["model"]) for e in entries} != union:
        raise _Failure("image 預設 tier 表缺少 fixture 量測名單的模型")
    config["capability_tiers"] = {"revision": tiers["revision"], "entries": entries}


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


def exit_gate(case: str = "F-CZ1") -> int:
    """F-CZ1/3/4: exercise the product doctor against refs in its managed repo."""
    def git(*args: str) -> str:
        result = _core_run(GIT, "-C", str(REPO), *args)
        if result.returncode:
            raise _Failure(f"git {args[0]} 失敗：{result.stderr.strip()[-200:]}")
        return result.stdout.strip()

    def doctor():
        return _thala("doctor", "--exit-gate")

    def counts(output: str) -> dict[str, int]:
        document = _json_body(output)
        view = document.get("view") if isinstance(document, dict) else None
        if not isinstance(view, dict):
            raise _Failure("doctor --exit-gate 輸出不是 JSON view")
        parsed = {}
        for name in ("orphan_worktrees", "residual_local_branches", "residual_temporary_refs",
                     "candidate_refs_retained", "candidate_refs_unaccounted", "active_jobs"):
            if type(view.get(name)) is not int:
                raise _Failure(f"doctor --exit-gate 缺少整數 {name}")
            parsed[name] = view[name]
        return parsed

    def verdict(output: str):
        document = _json_body(output)
        return document.get("verdict") if isinstance(document, dict) else None

    def body():
        if case == "F-CZ1":
            clean = doctor()
            if clean.returncode != 0 or verdict(clean.stdout) != "pass" \
                    or any(counts(clean.stdout).values()):
                raise _Failure("乾淨 repo 未回報零計數與退出碼 0")
            tip = git("rev-parse", "HEAD")
            git("update-ref", "refs/heads/thala/exit-gate-fixture", tip)
            dirty = doctor()
            values = counts(dirty.stdout)
            if dirty.returncode != 3 or not isinstance(verdict(dirty.stdout), dict) \
                    or "fail" not in verdict(dirty.stdout) \
                    or values["residual_local_branches"] != 1:
                raise _Failure("殘留 branch 未以退出碼 3 和原因拒絕")
            return "clean_exit=0 residual_branch_exit=3 residual_local_branches=1"
        tip = git("rev-parse", "HEAD")
        if case == "F-CZ3":
            for reference in ("refs/thala/audit/fixture", "refs/thala/ship/missing/fixture",
                              "refs/thala/unknown/fixture",
                              "refs/thala/candidates/missing/fixture"):
                git("update-ref", reference, tip)
            result = doctor()
            values = counts(result.stdout)
            if (result.returncode != 3 or values["residual_temporary_refs"] != 3
                    or values["candidate_refs_retained"] != 0
                    or values["candidate_refs_unaccounted"] != 1):
                raise _Failure("temporary ref 分類計數與 §11.4 不符")
            return "residual_temporary_refs=3 candidate_refs_unaccounted=1"
        if case == "F-CZ4":
            git("update-ref", "refs/thala/candidates/missing/fixture", tip)
            result = doctor()
            values = counts(result.stdout)
            if result.returncode != 3 or values["candidate_refs_unaccounted"] != 1:
                raise _Failure("無主 candidate ref 未使出關失敗")
            return "candidate_refs_unaccounted=1 exit=3"
        raise _Failure("exit-gate fixture case 不支援")
    return _run_mode(case, "exit-gate", body)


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
        self.boot_env: tuple[str, ...] = ()

    def dock(self, *args: str, stdin: bytes | None = None) -> subprocess.CompletedProcess:
        return _docker(self.docker, self.env, *args, stdin=stdin)

    @staticmethod
    def check(result: subprocess.CompletedProcess, step: str) -> None:
        if result.returncode:
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")

    def expect(self, result: subprocess.CompletedProcess, mode: str, step: str,
               *, case: str | None = None) -> None:
        print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
        if result.returncode:
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")
        if result.stdout.splitlines().count(_success(case or self.case, mode)) != 1:
            raise _Failure(f"{step}未回報成功")

    def exec(self, mode: str, *args: str, case: str | None = None) -> subprocess.CompletedProcess:
        return self.dock("exec", "--user", "0", self.name, "python3", "-I", "-c", self.source,
                         mode, "--case", case or self.case, *args)

    def boot(self, image_id: str) -> None:
        # Production entrypoint and default config; only the volumes are temporary.
        self.containers.append(self.name)
        self.check(self.dock("run", "-d", "--name", self.name, "--network", "none", "--read-only",
                             "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                             "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                             "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777", *self.mounts,
                             *self.binds, *self.boot_env, "--env", "THALA_CONFIG=" + CONFIG, image_id),
                   "以 image 入口啟動容器")

    def wait(self, mode: str, *, case: str | None = None) -> None:
        deadline = time.monotonic() + READY_TIMEOUT_S
        while True:
            result = self.exec(mode, case=case)
            if result.returncode != NOT_READY:
                self.expect(result, mode, f"{mode} 探測", case=case)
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

    def write_default_daemon(self, image_id: str) -> None:
        """R105-F10：沿用 image 預設設定，只讓 capability_tiers 與 fixture 量測名單同源（J14 精確比對）。

        原本沒有 daemon.json 時 thala-init／thala-ctl 回退 image 預設；寫入的內容除 tier 表外完全相同。"""
        name = self.name + "-default-config"
        self.containers.append(name)
        result = self.dock("run", "--rm", "--name", name, "--network", "none", "--cap-drop=ALL",
                           "--entrypoint", "cat", image_id, IMAGE_DEFAULT_CONFIG)
        self.check(result, "讀取 image 預設設定")
        try:
            config = json.loads(result.stdout)
        except ValueError:
            return  # 單元測試的 docker 替身不回設定內容：沿用原本「無 daemon.json 回退 image 預設」。
        try:
            align_capability_tiers(config)
        except (KeyError, TypeError):
            raise _Failure("image 預設設定無法改寫") from None
        path = self.config_dir / "daemon.json"
        path.write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        path.chmod(0o644)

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
        self.write_default_daemon(release_id)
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
        # R105-F10：產生器讀的設定要和測試容器 daemon 實際載入的同一份（tier 表同源）。
        if (self.config_dir / "daemon.json").is_file():
            config_mount = ["--mount", f"type=bind,src={self.config_dir},dst=/etc/thala,readonly"]
            config_path = CONFIG
        else:
            config_mount, config_path = [], IMAGE_DEFAULT_CONFIG
        result = self.dock("run", "--rm", "-i", "--name", name, "--network", "none", "--read-only",
                           "--user", f"{CORE}:{CORE}", "--cap-drop=ALL",
                           "--security-opt=no-new-privileges",
                           "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777",
                           "--mount", f"type=volume,src={self.name}-git,dst=/git,readonly",
                           *config_mount,
                           "--env", "HOME=/tmp", "--env", "GIT_CONFIG_NOSYSTEM=1",
                           "--env", "GIT_CONFIG_GLOBAL=/dev/null", "--entrypoint", GENERATOR, test_id,
                           "--repo-dir", str(REPO), "--config", config_path,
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
        # 只有 F-INJ-12 的 cohort 提交用到；單元測試的替身凍結包可能沒有這兩項。
        freeze = bundle.get("freeze.json") if isinstance(bundle.get("freeze.json"), dict) else {}
        issues = bundle.get("issues.json") if isinstance(bundle.get("issues.json"), list) else []
        self.bundle_freeze_digest = freeze.get("freeze_digest")
        self.bundle_first_issue = (issues[0].get("issue") or {}).get("issue") if issues else None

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

    def open_intake_for_fixture(self) -> None:
        result = self.ctl("exec", "intake", "open")
        if result.returncode or not result.stdout.startswith(OK_HEADING + "\n"):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("intake 開啟失敗")

        def read_gates() -> list[dict]:
            runtime = self.status().get("runtime")
            gates = runtime.get("gates") if isinstance(runtime, dict) else None
            if not isinstance(gates, list) or any(not isinstance(gate, dict) for gate in gates):
                raise _Failure("intake／drain 閘門讀回失敗")
            return gates

        gates = read_gates()
        if any(gate.get("reason") == "drain" and gate.get("closed_seq") is None for gate in gates):
            result = self.ctl("exec", "drain", "--reopen", "--reason", "operator")
            if result.returncode or not result.stdout.startswith(OK_HEADING + "\n"):
                print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
                raise _Failure("drain 閘門依正式流程重開失敗")
            gates = read_gates()
        if any(gate.get("reason") in ("intake_closed", "drain") and gate.get("closed_seq") is None
               for gate in gates):
            raise _Failure("intake／drain 閘門讀回仍為關閉")

    def queued_while_cohort_active(self) -> None:
        """INJ-02 affects the whole container: with a cohort claim active it only queues."""
        self.open_intake_for_fixture()
        directory = self.config_dir / "m5-inject"
        directory.mkdir()
        directory.chmod(0o755)
        # R105-F10：凍結安裝會拒絕最新授權未綁定新凍結的 open claim。先以正式命令安裝本次測試
        # 凍結，再提交綁定它的 cohort claim；driver 看到相同 digest 的 active 凍結就不再安裝。
        result = self.ctl("exec", "trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json")
        if result.returncode or not result.stdout.startswith(OK_HEADING + "\n"):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("測試凍結安裝失敗")
        claim = _fixture("cohort-claim.json")
        if not self.bundle_freeze_digest or not self.bundle_first_issue:
            raise _Failure("測試凍結包缺少 freeze_digest 或登記 issue")
        claim["authorization"]["measurement_freeze"] = self.bundle_freeze_digest
        # 凍結生效後，cohort 提交要依登記順序對應第一個登記 issue（validate_submit_m5）。
        claim["issue"] = self.bundle_first_issue
        path = directory / f"{COHORT_CLAIM}.json"
        path.write_text(json.dumps(claim, ensure_ascii=False, indent=2) + "\n",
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


class _GcRun(_Inj12Run):
    """F-GC2 / F-GC4: one ordinary claim, then gc-readback must refuse before any gc."""

    def __init__(self, docker: str, env: dict, case: str, work: Path):
        super().__init__(docker, env, case, work)
        self.inputs: list[tuple[str, str]] = []

    def poll(self, label: str, ready) -> None:
        deadline = time.monotonic() + GC_WAIT_S
        while True:
            if ready():
                return
            if time.monotonic() >= deadline:
                raise _Failure(f"{label} 逾時（{GC_WAIT_S} 秒）")
            time.sleep(READY_POLL_S)

    def ok_json(self, result: subprocess.CompletedProcess, step: str) -> dict:
        heading, _, body = result.stdout.partition("\n")
        document = _json_body(body) if result.returncode == 0 and heading == OK_HEADING else None
        if not isinstance(document, dict):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure(f"{step} 讀回失敗")
        return document

    def write_daemon(self, image_id: str) -> None:
        name = self.name + "-config"
        self.containers.append(name)
        result = self.dock("run", "--rm", "--name", name, "--network", "none", "--cap-drop=ALL",
                           "--entrypoint", "cat", image_id, IMAGE_DEFAULT_CONFIG)
        self.check(result, "讀取 image 預設設定")
        try:
            config = json.loads(result.stdout)
            config["harness_executables"]["claude"] = str(GC_DIR / "claude")
            config["repo_id"] = "repo"
            config["tick_interval_ms"] = 100
            config["discovery_interval_secs"] = 1
            config["skill_scan_interval_secs"] = 1
            config["credential_poll_secs"] = 1
            align_capability_tiers(config)
        except (ValueError, KeyError, TypeError):
            raise _Failure("image 預設設定無法改寫") from None
        path = self.config_dir / "daemon.json"
        path.write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        path.chmod(0o644)

    def add_inputs(self) -> None:
        # Extra volumes stay out of self.mounts so prepare and the first boot keep
        # the four product volumes. The second boot attaches them read-only.
        for kind, dest in (("skills", str(GC_SKILLS)), ("creds", str(GC_CREDENTIALS))):
            volume = f"{self.name}-{kind}"
            self.volumes.append(volume)
            self.check(self.dock("volume", "create", volume), "建立暫存 volume")
            self.inputs.append((volume, dest))

    def attach_inputs(self) -> None:
        for volume, dest in self.inputs:
            self.binds += ["--mount", f"type=volume,src={volume},dst={dest},readonly"]

    def seed_repo(self, image_id: str, tree: str, pack: bytes) -> None:
        prepare_name = self.name + "-prepare"
        self.containers.append(prepare_name)
        self.expect(self.dock("run", "--rm", "-i", "--name", prepare_name, "--network", "none",
                              "--read-only", "--user", "0", "--cap-drop=ALL", *CAPABILITIES,
                              "--security-opt=no-new-privileges",
                              "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777", *self.mounts,
                              "--entrypoint", "python3", image_id, "-I", "-c", self.source,
                              "prepare", "--case", self.case, "--tree", tree, stdin=pack),
                    "prepare", "準備受管 repo")

    def materialize(self, image_id: str) -> None:
        name = self.name + "-material"
        self.containers.append(name)
        mounts: list[str] = []
        for volume, dest in self.inputs:
            mounts += ["--mount", f"type=volume,src={volume},dst={dest}"]
        payload = json.dumps({"claim": GC_CLAIM, "plan": self.plan(), "gate": self.gate()},
                             ensure_ascii=False).encode()
        self.expect(self.dock("run", "--rm", "-i", "--name", name, "--network", "none", "--read-only",
                              "--user", "0", "--cap-drop=ALL", *CAPABILITIES,
                              "--security-opt=no-new-privileges",
                              "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777", *self.mounts, *mounts,
                              "--entrypoint", "python3", image_id, "-I", "-c", self.source,
                              "gc-material", "--case", self.case, stdin=payload),
                    "gc-material", "準備 claim 材料")

    def plan(self) -> dict:
        try:
            plan = json.loads((HOST_DIR / "fixtures" / "wp9-plan.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            raise _Failure("fixture wp9-plan.json 無法讀取") from None
        try:
            plan.update(claim=GC_CLAIM, id="plan-" + GC_CLAIM, required_closing_operations=[])
            plan["gate_pins"] = [pin for pin in plan["gate_pins"] if pin.get("gate") == "unit"]
            plan["acceptance_mapping"].pop("AC-3", None)
            plan["stages"] = [stage for stage in plan["stages"] if stage.get("id") != "integration-gate"]
        except (KeyError, TypeError, AttributeError):
            raise _Failure("fixture wp9-plan.json 無法改寫") from None
        return plan

    def gate(self) -> dict:
        try:
            return json.loads((HOST_DIR / "fixtures" / "wp9-gate-unit.json").read_text(encoding="utf-8"))
        except (OSError, ValueError):
            raise _Failure("fixture wp9-gate-unit.json 無法讀取") from None

    def read_claim(self) -> None:
        claim = json.loads(json.dumps(_fixture("cohort-claim.json")))
        try:
            claim["claim"] = GC_CLAIM
            # gc-readback requires the active claim to have the managed target
            # branch snapshot that Core synchronizes from its live repo.
            claim["repo"] = "repo"
            claim["target_branch"] = "m5-trial"
            claim["spec"]["id"] = "spec-" + GC_CLAIM
            claim["spec"]["goal"] = GC_CLAIM
            claim["budget"]["id"] = "budget-" + GC_CLAIM
            claim["budget"]["owner"] = {"claim": GC_CLAIM}
        except (KeyError, TypeError):
            raise _Failure("cohort claim fixture 無法改寫") from None
        directory = self.config_dir / "m5-gc"
        directory.mkdir()
        directory.chmod(0o755)
        path = directory / f"{GC_CLAIM}.json"
        path.write_text(json.dumps(claim, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        path.chmod(0o644)

    def submit_cohort(self) -> None:
        self.open_intake_for_fixture()
        self.read_claim()
        result = self.ctl("exec", "submit", "--file", f"/etc/thala/m5-gc/{GC_CLAIM}.json")
        if self.ok_json(result, "cohort claim 提交").get("claim") != GC_CLAIM:
            raise _Failure("cohort claim 提交失敗")

        def ready() -> bool:
            view = self.claim_view(GC_CLAIM)
            return isinstance(view, dict) and view.get("closed") is False and view.get("lane") is None

        self.poll("cohort claim 未以 active（無 lane）出現", ready)

    def builders(self) -> int:
        result = self.exec("gc-jobs")
        self.expect(result, "gc-jobs", "計算 builder job")
        found = re.findall(rf"^{re.escape(self.case)} builders=(\d+)$", result.stdout, re.MULTILINE)
        if len(found) != 1:
            raise _Failure("builder job 計數無法判讀")
        return int(found[0])

    def drain_status(self) -> dict:
        status = self.ok_json(self.ctl("exec", "drain", "status", "--json"), "drain status")
        if type(status.get("active_jobs")) is not int or type(status.get("pending_git_operations")) is not int:
            raise _Failure("drain status 計數無法判讀")
        return status

    def open_drain(self) -> None:
        # No --wait: the builder stays launched. --timeout is only valid with --wait.
        result = self.ctl("exec", "drain")
        if result.returncode or not result.stdout.startswith(OK_HEADING + "\n"):
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("thala drain 未開啟排空閘門")

    def wait_running(self) -> None:
        def ready() -> bool:
            return self.builders() == 1 and self.drain_status()["active_jobs"] == 1
        self.poll("builder job 未進入 running", ready)

    def wait_target_snapshot(self) -> None:
        def ready() -> bool:
            result = self.exec("gc-target-snapshot")
            return result.returncode == 0 and result.stdout.startswith(
                f"{self.case} target_snapshot=true isolated=false\n")
        self.poll("managed repo target-tip snapshot 未同步", ready)

    def confirm_target_snapshot(self) -> None:
        result = self.exec("gc-target-snapshot")
        self.expect(result, "gc-target-snapshot", "確認 gc-readback 的 target-tip snapshot")
        if not result.stdout.startswith(f"{self.case} target_snapshot=true isolated=false\n"):
            raise _Failure("drain 後 managed repo target-tip snapshot 不可用")

    def confirm_blocked(self) -> None:
        if self.builders() != 1:
            raise _Failure("drain 後 builder job 不在")
        status = self.drain_status()
        if status["active_jobs"] != 1 or status["pending_git_operations"] != 0:
            raise _Failure("drain 後 active job 狀態不符")
        gates = status.get("gates")
        if not isinstance(gates, list) or not any(
                isinstance(gate, dict) and gate.get("reason") == "drain"
                and "closed_seq" in gate and gate.get("closed_seq") is None for gate in gates):
            raise _Failure("drain 閘門未開")

    def plant(self) -> str:
        result = self.exec("gc-object")
        self.expect(result, "gc-object", "寫入不可達 object")
        found = re.findall(rf"^{re.escape(self.case)} ([0-9a-f]{{40}}|[0-9a-f]{{64}})$",
                           result.stdout, re.MULTILINE)
        if len(found) != 1:
            raise _Failure("不可達 object 無法判讀")
        return found[0]

    def retained(self, oid: str) -> None:
        self.expect(self.exec("gc-object", "--oid", oid), "gc-object", "確認不可達 object 仍在")

    def refuse(self, reason: str) -> None:
        """gc-readback must refuse for `reason`, not for a host snapshot or script gap."""
        if self.case == "F-GC2":
            try:
                result = subprocess.run(
                    [sys.executable, "-I", str(GC_SCRIPT), "--out", str(self.host_root / "gc-out"),
                     "--thala-ctl", str(THALA_CTL)],
                    env=self.ctl_env, text=True, capture_output=True, stdin=subprocess.DEVNULL,
                    timeout=CONTAINER_TIMEOUT_S, check=False)
            except subprocess.TimeoutExpired:
                raise _Failure("gc-readback 逾時") from None
        else:
            result = self.dock("exec", "--user", "0", self.name, "thala", "m5", "gc-readback")
        output = result.stdout + result.stderr
        print(output, end="", file=sys.stderr, flush=True)
        if "缺受管 repo 快照入口" in output:
            raise _Failure("gc-readback 停在缺受管 repo 快照入口，不是前置拒絕")
        if result.returncode != 3:
            raise _Failure(f"gc-readback 未以退出碼 3 拒絕（退出碼 {result.returncode}）")
        if self.case == "F-GC2" and "REFUSED" not in result.stderr:
            raise _Failure("gc-readback 腳本未輸出 REFUSED")
        if not refusal_has_reason(output, reason):
            raise _Failure(f"gc-readback 的拒絕原因不是 {reason}")

    def cancel_claim(self) -> None:
        result = self.ctl("exec", "cancel", GC_CLAIM, "--reason", GC_CANCEL_REASON)
        if self.ok_json(result, "cancel").get("claim") != GC_CLAIM:
            raise _Failure("cancel 未結案")

    def wait_idle(self) -> None:
        def ready() -> bool:
            status = self.drain_status()
            if status["active_jobs"] != 0 or status["pending_git_operations"] != 0:
                return False
            view = self.claim_view(GC_CLAIM)
            if not isinstance(view, dict) or view.get("running_jobs") != []:
                return False
            if view.get("closed") is True:
                return True
            result = self.exec("gc-closed")
            return (result.returncode == 0
                    and re.search(rf"^{re.escape(self.case)} closed=true$", result.stdout, re.MULTILINE)
                    is not None)
        self.poll("claim 未結束", ready)

    def confirm_exit_gate(self) -> None:
        result = self.ctl("exec", "doctor", "--exit-gate")
        document = _json_body(result.stdout)
        view = document.get("view") if isinstance(document, dict) else None
        verdict = document.get("verdict") if isinstance(document, dict) else None
        residual = view.get("residual_local_branches") if isinstance(view, dict) else None
        if result.returncode != 3 or not isinstance(verdict, dict) or "fail" not in verdict \
                or type(residual) is not int or residual < 1:
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure("exit-gate 不是帶未登記分支的 Fail")

    def drive_exit_gate(self, image_id: str, tree: str, pack: bytes) -> str:
        """F-CZ2: the real exit gate must refuse while a builder job is active."""
        self.write_daemon(image_id)
        self.add_inputs()
        self.initialize(image_id)
        self.seed_repo(image_id, tree, pack)
        self.materialize(image_id)
        self.attach_inputs()
        self.boot_env = ("--env", "THALA_CLAUDE_BIN=" + str(GC_DIR / "claude"))
        self.boot(image_id)
        self.wait("core-ready")
        self.submit_cohort()
        self.wait_running()
        result = self.ctl("exec", "doctor", "--exit-gate")
        output = result.stdout + result.stderr
        document = _json_body(result.stdout)
        view = document.get("view") if isinstance(document, dict) else None
        active = view.get("active_jobs") if isinstance(view, dict) else None
        if result.returncode != 3 or "REFUSED" not in output \
                or not isinstance(document, dict) \
                or document.get("verdict") != "refused_active_jobs" or active != 1:
            print(output, end="", file=sys.stderr, flush=True)
            raise _Failure("active job 未使 doctor --exit-gate 以 RefusedActiveJobs／退出碼 3 結束")
        return "active_jobs=1 exit=3"

    def drive(self, image_id: str, tree: str, pack: bytes) -> str:
        self.write_daemon(image_id)
        self.add_inputs()
        self.initialize(image_id)
        self.seed_repo(image_id, tree, pack)
        # The fake-freeze generator verifies that the seeded base refs still
        # point at the image source tree. Materializing the unit gate commits
        # onto those refs, so generate the bundle before adding that test-only
        # commit.
        self.write_bundle(self.generate(image_id))
        self.materialize(image_id)
        self.attach_inputs()
        self.boot_env = ("--env", "THALA_CLAUDE_BIN=" + str(GC_DIR / "claude"))
        self.boot(image_id)
        self.wait("core-ready")
        self.submit_cohort()
        self.wait_running()
        self.wait_target_snapshot()
        self.open_drain()
        self.confirm_blocked()
        self.confirm_target_snapshot()
        oid = self.plant()
        self.refuse("active_jobs")
        self.retained(oid)
        self.cancel_claim()
        self.expect(self.exec("gc-release"), "gc-release", "釋放測試 builder")
        self.wait_idle()
        self.expect(self.exec("gc-branch"), "gc-branch", "留下未登記分支")
        self.confirm_exit_gate()
        oid = self.plant()
        self.refuse("exit_gate_not_pass")
        self.retained(oid)
        exit_kind = "script_exit=3" if self.case == "F-GC2" else "subcommand_exit=3"
        return f"active_job=1 exit_gate=fail object=retained {exit_kind}"


class _ExitGateRun(_GcRun):
    """F-CZ1/3/4: seed the managed repo, then run the product exit-gate fixture."""

    def drive(self, image_id: str, tree: str, pack: bytes) -> str:
        self.initialize(image_id)
        self.seed_repo(image_id, tree, pack)
        self.boot(image_id)
        self.wait("core-ready")
        result = self.exec("exit-gate")
        self.expect(result, "exit-gate", "doctor --exit-gate assertions")
        return result.stdout.splitlines()[0]


class _Aud11Run(_GcRun):
    """F-AUD11: exact exec-root argv is enforced before any container execution."""

    def drive(self, image_id: str, tree: str, pack: bytes) -> str:
        self.initialize(image_id)
        self.seed_repo(image_id, tree, pack)
        self.boot(image_id)
        self.wait("core-ready")
        denied = (("exec-root", "m5", "uid-probe", "/etc/shadow"),
                  ("exec-root", "m5", "gc-readback", "--x"))
        for argv in denied:
            result = self.ctl(*argv)
            if (result.returncode != 3 or "REFUSED 不在 exec-root 白名單" not in result.stdout + result.stderr):
                raise _Failure(f"exec-root {' '.join(argv[1:])} 未拒絕自由參數")
        allowed = self.ctl("exec-root", "m5", "gc-readback")
        output = allowed.stdout + allowed.stderr
        if (allowed.returncode != 3 or "REFUSED" not in output
                or "不在 exec-root 白名單" in output
                or not refusal_has_reason(output, "drain_gate_inactive")):
            print(output, end="", file=sys.stderr, flush=True)
            raise _Failure("固定 gc-readback argv 未由容器內前置檢查以 drain_gate_inactive 拒絕")
        audit = self.host_root / "audit" / "ops.jsonl"
        try:
            rows = [json.loads(line) for line in audit.read_text(encoding="utf-8").splitlines()]
        except (OSError, ValueError):
            raise _Failure("exec-root ops 紀錄無法讀取") from None
        commands = [row.get("command") for row in rows]
        expected = ["exec-root m5 uid-probe", "exec-root m5 gc-readback",
                    "exec-root m5 gc-readback"]
        if commands[-3:] != expected:
            raise _Failure("ops 紀錄未保留 uid-probe 與 gc-readback 的白名單判定")
        return "extra_args_refused=true fixed_argv_checked=true"


class _Aud6Run(_GcRun):
    """F-AUD6: prove real thala-ctl ops classification after an active-job refusal."""

    @staticmethod
    def read_ops(path: Path) -> tuple[bytes, list[dict]]:
        try:
            prefix = path.read_bytes() if path.exists() else b""
            if prefix and not prefix.endswith(b"\n"):
                raise _Failure("ops.jsonl 前綴缺少換行")
            rows = [json.loads(line) for line in prefix.splitlines()]
        except (OSError, ValueError):
            raise _Failure("無法讀取原始 ops.jsonl") from None
        if any(not isinstance(row, dict) for row in rows):
            raise _Failure("ops.jsonl 含非物件列")
        return prefix, rows

    def audited_readback(self) -> dict:
        audit = self.host_root / "audit" / "ops.jsonl"
        prefix, before = self.read_ops(audit)
        result = self.ctl("exec-root", "m5", "gc-readback")
        output = result.stdout + result.stderr
        if (result.returncode != 3 or "REFUSED" not in output
                or not refusal_has_reason(output, "active_jobs")):
            print(output, end="", file=sys.stderr, flush=True)
            raise _Failure(f"gc-readback 未因 active job 拒絕（退出碼 {result.returncode}）")
        try:
            content = audit.read_bytes()
            if not content.startswith(prefix):
                raise _Failure("gc-readback 改寫舊 ops 前綴")
            added = [json.loads(line) for line in content[len(prefix):].splitlines()]
        except (OSError, ValueError):
            raise _Failure("gc-readback ops 追加紀錄無法讀取") from None
        if len(added) != 1:
            raise _Failure("gc-readback 未恰好追加一筆 ops 紀錄")
        record = added[0]
        if (record.get("command") != "exec-root m5 gc-readback"
                or record.get("declared_purpose") != "gc_readback"
                or not isinstance(record.get("op_id"), str) or not record["op_id"]):
            raise _Failure("gc-readback ops 紀錄 command、purpose 或 op_id 不符")

        unclassified = self.ctl("exec", "intervene", "unclassified")
        classify = self.ctl("exec", "intervene", "unclassified", "--classify",
                            record["op_id"], "--reason", "F-AUD6 purpose mapping")
        if not aud6_gc_not_counted(record, unclassified.stdout + unclassified.stderr,
                                   classify.returncode, classify.stdout + classify.stderr):
            raise _Failure("gc-readback 未由 purpose 映射自動 NotCounted")

        before_nope, rows_before_nope = self.read_ops(audit)
        refusal = self.ctl("exec-root", "admin", "nope")
        refusal_output = refusal.stdout + refusal.stderr
        after_nope, rows_after_nope = self.read_ops(audit)
        if not after_nope.startswith(before_nope) or not aud6_foreign_refused(
                rows_before_nope, rows_after_nope, refusal.returncode, refusal_output):
            print(refusal_output, end="", file=sys.stderr, flush=True)
            raise _Failure("白名單外 exec-root 未拒絕並追加 admin 記錄")
        return record

    def drive(self, image_id: str, tree: str, pack: bytes) -> str:
        self.write_daemon(image_id)
        self.add_inputs()
        self.initialize(image_id)
        self.seed_repo(image_id, tree, pack)
        self.materialize(image_id)
        self.attach_inputs()
        self.boot_env = ("--env", "THALA_CLAUDE_BIN=" + str(GC_DIR / "claude"))
        self.boot(image_id)
        self.wait("core-ready")
        self.submit_cohort()
        self.wait_running()
        self.open_drain()
        self.confirm_blocked()
        record = self.audited_readback()
        return f"active_job=1 op_id={record['op_id']} purpose=gc_readback not_counted=true gc=not_run"


def refusal_has_reason(output: str, reason: str) -> bool:
    """True only for a container-side refusal naming `reason`.

    The reason is the token the product subcommand prints (`active_jobs` ...). The host
    snapshot step prints `REFUSED 受管 repo ...` with no such token, so a missing volume
    or failed snapshot can never satisfy this check.
    """
    if "受管 repo" in output:
        return False
    return any(line.strip() == reason for line in output.splitlines()) \
        or f"（{reason}）" in output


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
    if case == "F-AUD6":
        run = _Aud6Run(docker, env, case, work)
    elif case == "F-AUD11":
        run = _Aud11Run(docker, env, case, work)
    elif case in GC_CASES or case == "F-CZ2":
        run = _GcRun(docker, env, case, work)
    elif case in {"F-CZ1", "F-CZ3", "F-CZ4"}:
        run = _ExitGateRun(docker, env, case, work)
    elif case == "F-INJ-12":
        run = _Inj12Run(docker, env, case, work)
    else:
        run = _Run(docker, env, case)
    failures = []
    # KeyboardInterrupt (and SIGTERM) still remove the owned resources (wp14.py).
    previous = signal.signal(signal.SIGTERM, _interrupt)
    try:
        if case in GC_CASES or case in {"F-INJ-12", "F-AUD6", "F-AUD11", "F-CZ1", "F-CZ2", "F-CZ3", "F-CZ4"}:
            release_id, release_labels = _pin_image(docker, env, release, RELEASE_FLAVOR, "release")
            test_id, test_labels = _pin_image(docker, env, test, TEST_FLAVOR, "test")
            tree = _source_tree(release_labels, test_labels)
            pack = _source_pack(tree, work)
            if case in GC_CASES or case in {"F-AUD6", "F-AUD11", "F-CZ1", "F-CZ3", "F-CZ4"}:
                summary = run.drive(test_id, tree, pack)
            elif case == "F-CZ2":
                summary = run.drive_exit_gate(test_id, tree, pack)
            else:
                summary = run.drive(release_id, test_id, tree, pack)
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


def aud6_fixture(release: str, test: str, case: str) -> int:
    """F-AUD6 host fixture entry point; no other case is accepted."""
    if case != "F-AUD6":
        raise ValueError("aud6_fixture 只支援 F-AUD6")
    return host(release, test, case)


CONTAINER_MODES = {"init-ready": init_ready, "prepare": prepare, "core-ready": core_ready,
                   "pause": pause, "inside": inside, "runtime-pids": runtime_pids,
                   "gc-material": gc_material, "gc-jobs": gc_jobs,
                   "gc-target-snapshot": gc_target_snapshot, "gc-closed": gc_closed,
                   "gc-release": gc_release,
                   "gc-object": gc_object,
                   "gc-branch": gc_branch, "exit-gate": exit_gate}

# F-RC4 / --rc-subset. The frozen list comes from `thala trial freeze status`.
# `--build` is the formal entry: its images must be that build, and its result goes to
# <out>/rc-subset/<build>.json, read by the report with exactly the keys build and passed.
# `--case F-RC4` is the test mode: only there a scenario file stands in for the entries,
# and its output stays under <out>/rc-subset-test/, which the report never reads.
# A missing container entry fails that item. Rollback is printed, never executed.
RC_CASE = "F-RC4"
RC_FIXTURE = "x1_hot_upgrade_build_reruns_rc_subset"
RC_ROLLBACK = "thala-ctl exec release rollback"
# wp14.py host runs the whole WP14 matrix, it has no single-case entry; the egress entry
# compiles its acceptance tests first.
RC_ENTRY_TIMEOUT_S = 14400
RC_REFUSED_EXIT = 3
RC_TEST_DIR = "rc-subset-test"
RC_PROD_IMAGE_ENV = "THALA_M5_PROD_IMAGE"
RC_SMOKE_FIXTURE = "m5_wp18_probe_sampler_smoke"
RC_FIXTURE_ID = re.compile(r"F-[A-Z0-9-]+|" + RC_SMOKE_FIXTURE)
RC_FREEZE_STATUS = """
if [ -f /etc/thala/daemon.json ]; then
  THALA_CONFIG=/etc/thala/daemon.json
else
  THALA_CONFIG=/opt/thala/daemon.default.json
fi
export THALA_CONFIG
exec thala trial freeze status
"""


def rc_entry_command(fixture: str, release: str, test: str,
                     prod: str = "") -> tuple[list[str] | None, str | None]:
    """Argv and basename of the container entry. Both are None when none exists."""
    if fixture == "F-CT6":
        return [sys.executable, "-I", str(HOST_DIR / "wp14.py"), "host", release, test], "wp14.py"
    if fixture == "F-EGR8":
        script = HOST_DIR / "m5-isolation-egress.sh"
        return ["bash", str(script), prod, release, test], script.name
    if fixture == "F-SEC2":
        script = HOST_DIR / "m5_sec2.py"
        container = os.environ.get("THALA_CONTAINER") or "thala-runtime"
        exit_dir = Path(os.environ.get("THALA_M5_EXIT_DIR", ""))
        out_dir = exit_dir / "rc-subset-details" / "sec2"
        t0_args = []
        if container.startswith("thala-m5-t0-"):
            # R17: only an explicit, complete mapping for this sibling run may
            # reach F-SEC2. Missing inputs must never select canonical mounts.
            match = re.fullmatch(r"thala-m5-t0-([A-Za-z0-9]+(?:-[A-Za-z0-9]+)*)-runtime", container)
            if match is None:
                return None, None
            run_id = match.group(1)
            try:
                mapping = json.loads(os.environ["THALA_M5_T0_VOLUME_MAP"])
                host = Path(os.environ["THALA_M5_T0_HOST_ROOT"])
            except (KeyError, ValueError, TypeError):
                return None, None
            expected = {"thala-" + kind: f"thala-m5-t0-{run_id}-{kind}"
                        for kind in ("state", "git", "claim", "releases")}
            if (mapping != expected or not host.is_absolute() or host.name != "host"
                    or host.parent.name != f"thala-m5-t0-{run_id}"):
                return None, None
            for canonical, scoped in expected.items():
                t0_args.extend(("--volume-map", canonical + "=" + scoped))
            t0_args.extend(("--host-root", str(host)))
        return [sys.executable, "-I", str(script), "--release", release,
                "--container", container, "--out", str(out_dir), *t0_args], script.name
    if fixture == RC_SMOKE_FIXTURE:
        script = HOST_DIR / "m5_probe_sampler_smoke.py"
        container = os.environ.get("THALA_CONTAINER") or "thala-runtime"
        exit_dir = Path(os.environ.get("THALA_M5_EXIT_DIR", ""))
        out_file = exit_dir / "rc-subset-details" / "probe-sampler-smoke.json"
        return [sys.executable, "-I", str(script), "--release", release,
                "--container", container, "--out", str(out_file)], script.name
    return None, None


def _rc_recorded_command(fixture: str, release: str, test: str, prod: str) -> list[str] | None:
    if fixture == "F-CT6":
        return ["python3", "-I", "wp14.py", "host", release, test]
    if fixture == "F-EGR8":
        return ["bash", "m5-isolation-egress.sh", prod, release, test]
    if fixture == "F-SEC2":
        argv, _ = rc_entry_command(fixture, release, test, prod)
        if not argv:
            return None
        recorded = ["python3", "-I", "m5_sec2.py", *argv[3:]]
        root = os.environ.get("THALA_M5_EXIT_DIR", "")
        return [str(Path(arg).relative_to(root)) if root and arg.startswith(root + os.sep) else arg for arg in recorded]
    if fixture == RC_SMOKE_FIXTURE:
        container = os.environ.get("THALA_CONTAINER") or "thala-runtime"
        exit_dir = Path(os.environ.get("THALA_M5_EXIT_DIR", ""))
        out_file = exit_dir / "rc-subset-details" / "probe-sampler-smoke.json"
        return ["python3", "-I", "m5_probe_sampler_smoke.py", "--release", release,
                "--container", container, "--out", "rc-subset-details/probe-sampler-smoke.json"]
    return None


def _rc_refused(reason: str) -> int:
    print(f"REFUSED {reason}", file=sys.stderr, flush=True)
    return RC_REFUSED_EXIT


def _rc_build_name(build: str) -> str:
    if (not build or build in {".", ".."} or build.startswith(".") or ".." in build
            or any(char in build for char in "/\\\n\r\t\x00 ")):
        raise ValueError("build id 不可作為 rc-subset 檔名")
    return build


def _rc_fixtures(text: str) -> list[str] | None:
    """The frozen list: exactly one rc_subset_fixtures field, last, of valid ids. None otherwise."""
    tokens = text.split()
    prefix = "rc_subset_fixtures="
    found = [index for index, token in enumerate(tokens) if token.startswith(prefix)]
    if found != [len(tokens) - 1]:
        return None
    fixtures = [item for item in tokens[-1][len(prefix):].split(",") if item]
    return fixtures if all(RC_FIXTURE_ID.fullmatch(item) for item in fixtures) else None


def _rc_scenario(raw: str) -> dict:
    try:
        data = json.loads(Path(raw).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError, UnicodeError):
        return {"_error": "rc scenario unreadable"}
    if not isinstance(data, dict) or not isinstance(data.get("freeze_status", ""), str) \
            or not isinstance(data.get("entry_rc", {}), dict):
        return {"_error": "rc scenario unreadable"}
    data.setdefault("entry_rc", {})
    return data


def _rc_promote(release_id: str, scenario: dict) -> dict[str, str]:
    promote = scenario.get("promote") if "_error" not in scenario else None
    if isinstance(promote, dict) and isinstance(promote.get("build"), str) and promote["build"]:
        previous = promote.get("previous_build")
        image = promote.get("image_id")
        return {
            "build": promote["build"],
            "previous_build": previous if isinstance(previous, str) else "",
            "image_id": image if isinstance(image, str) and image else release_id,
        }
    digest = hashlib.sha256(("m5-rc-subset-fake\n" + release_id).encode()).hexdigest()
    return {"build": digest, "previous_build": "0" * 64, "image_id": release_id}


def _rc_pin_images(release: str, test: str, release_id: str, test_id: str, build: str) -> str:
    """The rerun targets are this build: same inspected images, source tree mirrors BuildId.

    Returns the pinned prod image id, empty when none was given.
    """
    env = dict(os.environ)
    actual_release, release_labels = _pin_image("docker", env, release, RELEASE_FLAVOR, "release")
    actual_test, test_labels = _pin_image("docker", env, test, TEST_FLAVOR, "test")
    if (actual_release, actual_test) != (release_id, test_id):
        raise _Failure("image tag 在檢查後已移動")
    tree = _source_tree(release_labels, test_labels)
    payload = json.dumps(["git-tree", tree], separators=(",", ":")).encode()
    image_build = hashlib.sha256(payload).hexdigest()
    if image_build != build:
        raise _Failure(f"image 是 build {image_build}，不是 promote 的 {build}")
    prod = os.environ.get(RC_PROD_IMAGE_ENV, "")
    if not prod:
        return ""
    prod_id, prod_labels = _pin_image("docker", env, prod, "prod", "prod")
    if prod_labels.get(SOURCE_TREE_LABEL) != tree:
        raise _Failure("prod image 與 ci image 的 source tree 不同")
    return prod_id


def _rc_read_freeze(scenario: dict | None) -> tuple[str | None, str | None]:
    """Return freeze-status text, or an error. A scenario may still read the real container."""
    if scenario is not None:
        if scenario.get("_error"):
            return None, str(scenario["_error"])
        if "freeze_status" in scenario:
            return scenario["freeze_status"], None
        return None, "REFUSED: scenario lacks freeze_status; test mode never touches a real container"
    container = os.environ.get("THALA_CONTAINER") or "thala-runtime"
    try:
        completed = subprocess.run(
            ["docker", "exec", "--user", "thala-core", container, "sh", "-c", RC_FREEZE_STATUS],
            capture_output=True, text=True, check=False, timeout=CLI_TIMEOUT_S,
            stdin=subprocess.DEVNULL,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None, "trial freeze status failed"
    if completed.returncode != 0:
        return None, "trial freeze status failed"
    return completed.stdout, None


def _rc_one(fixture: str, build: str, release: str, test: str, prod: str, scenario: dict | None) -> dict:
    argv, entry = rc_entry_command(fixture, release, test, prod)
    row: dict = {"fixture": fixture, "result": "FAIL", "build": build, "entry": entry}
    if argv is None:
        row["entry"] = None
        row["reason"] = "entry_missing"
        return row
    command = _rc_recorded_command(fixture, release, test, prod)
    if command is not None:
        row["command"] = command
    if scenario is not None:
        entry_rc = scenario["entry_rc"]
        if fixture not in entry_rc:
            row["reason"] = "entry_rc_missing"
            return row
        try:
            code = int(entry_rc[fixture])
        except (TypeError, ValueError):
            row["reason"] = "entry_rc_invalid"
            return row
        if code == 0:
            row["result"] = "PASS"
        else:
            row["reason"] = "exit"
        return row
    if fixture == "F-EGR8" and not prod:
        row["reason"] = "prod_image_missing"
        return row
    try:
        completed = subprocess.run(
            argv, capture_output=True, text=True, check=False,
            timeout=RC_ENTRY_TIMEOUT_S, stdin=subprocess.DEVNULL,
        )
    except subprocess.TimeoutExpired:
        row["reason"] = "timeout"
        return row
    except OSError:
        row["reason"] = "exec"
        return row
    if completed.returncode == 0:
        row["result"] = "PASS"
    else:
        row["reason"] = "exit"
    return row


def _rc_write(root: Path, details: dict) -> None:
    # Keep failed attempts outside the publish set before replacing the latest summary.
    if not details["passed"]:
        private = Path(str(root) + ".private-runs") / "rc-subset"
        private.mkdir(mode=0o700, parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(mode="w", prefix=details["build"] + "-", suffix=".json", dir=private, delete=False, encoding="utf-8") as archive:
            json.dump(details, archive, indent=2)
            archive.write("\n")
    # Details first: a result the report reads always has them next to it.
    name = f"{details['build']}.json"
    directory = root / "rc-subset-details"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / name).write_text(json.dumps(details, indent=2) + "\n", encoding="utf-8")
    directory = root / "rc-subset"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / name).write_text(
        json.dumps({"build": details["build"], "passed": details["passed"]}) + "\n", encoding="utf-8")


def rc_subset(release: str, test: str, release_id: str, test_id: str, build: str, case: str) -> int:
    """Rerun frozen rc_subset_fixtures on one build. Exit 4 prints rollback and does not run it."""
    case_mode = case == RC_CASE and not build
    build_mode = bool(build) and not case
    if not case_mode and not build_mode:
        print("rc-subset 需要 --build，或只要 --case F-RC4", file=sys.stderr)
        return 2
    if not release or not test or not release_id or not test_id:
        print("rc-subset 需要 release 與 test image", file=sys.stderr)
        return 2
    exit_dir = os.environ.get("THALA_M5_EXIT_DIR")
    if not exit_dir:
        return _rc_refused("THALA_M5_EXIT_DIR 未設定，rc-subset 不知道 evidence 目錄")
    scenario_path = os.environ.get("THALA_M5_RC_SCENARIO")
    if build_mode and scenario_path:
        return _rc_refused("--build 是正式入口，不接受 THALA_M5_RC_SCENARIO")
    if case_mode and not scenario_path:
        return _rc_refused("--case F-RC4 只跑測試情境，需要 THALA_M5_RC_SCENARIO")
    scenario: dict | None = None
    prod = ""
    if case_mode:
        scenario = _rc_scenario(scenario_path)
        chosen = _rc_promote(release_id, scenario)
        build = chosen["build"]
        previous = chosen["previous_build"]
        image_id = chosen["image_id"]
    else:
        previous = ""
        image_id = release_id
    try:
        build = _rc_build_name(build)
    except ValueError as error:
        print(f"FAILED {error}", file=sys.stderr)
        return 2
    if build_mode:
        try:
            prod = _rc_pin_images(release, test, release_id, test_id, build)
        except _Failure as error:
            return _rc_refused(str(error))
        except (OSError, subprocess.SubprocessError):
            return _rc_refused("無法檢查 image")
    root = Path(exit_dir)
    label = "rc-subset"
    if case_mode:
        print(f"TEST_SCENARIO 情境檔取代入口，結果只寫 {RC_TEST_DIR}/，報表不讀", flush=True)
        root = root / RC_TEST_DIR
        label = f"{RC_TEST_DIR}/rc-subset"
    try:
        root.mkdir(parents=True, exist_ok=True)
    except OSError:
        return _rc_refused("THALA_M5_EXIT_DIR 無法建立")
    text, error = _rc_read_freeze(scenario)
    fixtures: list[str] | None = None
    if error is None and text is not None:
        fixtures = _rc_fixtures(text)
        if fixtures is None:
            error = "rc_subset_fixtures missing"
        elif not fixtures:
            error = "rc_subset_fixtures empty"
    results: list[dict] = []
    if error is None and fixtures:
        for fixture in fixtures:
            results.append(_rc_one(fixture, build, release, test, prod, scenario))
    passed = bool(results) and all(row["result"] == "PASS" for row in results)
    _rc_write(root, {
        "build": build,
        "image_id": image_id,
        "passed": passed,
        "test_scenario": case_mode,
        "results": results,
    })
    if passed and case_mode:
        print(f"PASS {RC_CASE} {RC_FIXTURE}", flush=True)
    for row in results:
        print(f"{row['result']} {row['fixture']}", flush=True)
    print("rc_subset_passed=" + ("true" if passed else "false"), flush=True)
    print(f"wrote {label}/{build}.json", flush=True)
    if passed:
        return 0
    failed = [row["fixture"] for row in results if row["result"] != "PASS"]
    parts: list[str] = []
    if error:
        parts.append(error)
    if failed:
        parts.append("fixture=" + ",".join(failed))
    parts.append("build=" + build)
    if previous:
        parts.append("previous_build=" + previous)
    print(RC_ROLLBACK, flush=True)
    print("reason: " + " ".join(parts), flush=True)
    return 4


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
        if mode == "gc-object":
            container_parser.add_argument("--oid", default=None, help="object that must still exist")

    status_parser = subparsers.add_parser("status", help="degraded status check (not implemented)")
    status_parser.add_argument("--json", action="store_true")
    status_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    doctor_parser = subparsers.add_parser("doctor", help="degraded doctor check (not implemented)")
    doctor_parser.add_argument("--json", action="store_true")
    doctor_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    rc_parser = subparsers.add_parser("rc-subset", help="rerun frozen rc_subset_fixtures on one build")
    rc_parser.add_argument("--release", required=True)
    rc_parser.add_argument("--test", required=True)
    rc_parser.add_argument("--release-id", required=True)
    rc_parser.add_argument("--test-id", required=True)
    rc_parser.add_argument("--build", default="")
    rc_parser.add_argument("--case", default="")

    args = parser.parse_args(argv)
    if args.mode == "rc-subset":
        return rc_subset(args.release, args.test, args.release_id, args.test_id, args.build, args.case)
    if args.mode == "host":
        if args.case == "F-AUD6":
            return aud6_fixture(args.release, args.test, args.case)
        return host(args.release, args.test, args.case)
    if args.mode == "prepare":
        return prepare(args.case, args.tree)
    if args.mode == "gc-object":
        return gc_object(args.case, args.oid)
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
