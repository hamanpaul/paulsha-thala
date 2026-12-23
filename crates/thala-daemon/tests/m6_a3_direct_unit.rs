//! 以合成主機驗證直接部署 unit；root 環境跳過實際行程測試。
#![cfg(unix)]

use std::process::Command;

#[test]
fn direct_unit_contract() {
    let temp = tempfile::tempdir().unwrap();
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/direct/user-unit.py");
    let output = Command::new("python3")
        .args(["-I", "-c"])
        .arg(r###"import importlib.util, json, os, pathlib, pwd, subprocess, sys
script, base = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
spec=importlib.util.spec_from_file_location('unit',script); module=importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
try: module.check_uid(0); raise AssertionError('root accepted')
except ValueError: pass
uid=os.geteuid()
if uid == 0:
 print('root：跳過非 root 行程測試'); sys.exit(0)
user=pwd.getpwuid(uid).pw_name
host=base/'host'; run=host/'run/user'/str(uid); run.mkdir(parents=True); run.chmod(0o700)
linger=host/'var/lib/systemd/linger'/user; linger.parent.mkdir(parents=True); linger.touch()
cgroup=host/'sys/fs/cgroup/user.slice'/f'user-{uid}.slice'/f'user@{uid}.service/cgroup.controllers'; cgroup.parent.mkdir(parents=True); cgroup.write_text('cpu memory pids')
mount=host/'proc/self/mountinfo'; mount.parent.mkdir(parents=True); mount.write_text(f'1 0 0:1 / /run/user/{uid} rw - tmpfs tmpfs rw\n')
p=base/'runtimes'; runtime=p/'build'; (runtime/'bin').mkdir(parents=True); (runtime/'thala/bin').mkdir(parents=True); (p/'current').symlink_to('build'); (runtime/'export.json').write_text('{}')
for path in [runtime/'bin/tini',runtime/'thala/bin/thala-init',runtime/'thala/bin/thala-daemon']:
 path.write_text('#!/bin/sh\n'); path.chmod(0o755)
config=base/'daemon.json'; data=dict(deployment='local',same_uid_execution_enabled=True,core_uid=None,persona_uids={},managed_release=True,paths=dict(program_root=str(p)+'/current/thala',credential_cache_dir=f'/run/user/{uid}/thala-demo/cred'))
def save(): config.write_text(json.dumps(data)); config.chmod(0o600)
save(); units=base/'units'; units.mkdir(); log=base/'log'; systemctl=base/'systemctl'; systemctl.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "'+str(log)+'"\n'); systemctl.chmod(0o755)
def call(command='render', extra=(), instance='demo', runtimes=p, cfg=config):
 return subprocess.run([sys.executable,'-I',str(script),command,'--instance',instance,'--runtimes-dir',str(runtimes),'--config',str(cfg),'--unit-dir',str(units),'--host-root',str(host),'--systemctl',str(systemctl),*extra],capture_output=True,text=True)
def ok(r): assert r.returncode==0, r.stderr; return r.stdout
def bad(r): assert r.returncode!=0, r.stdout
render=ok(call())
prefix=str(p)+'/current'
expected=f"""[Unit]
Description=Thala demo (direct, same UID)

[Service]
Type=simple
ExecStart={prefix}/bin/tini -s -- {prefix}/thala/bin/thala-init
Environment=THALA_CONFIG={config}
Environment=THALA_RUN_DIR=%t/thala-demo
Environment=THALA_DAEMON_BIN={prefix}/thala/bin/thala-daemon
Environment=PATH={prefix}/harness/bin:{prefix}/node/bin:{prefix}/rust/cargo/bin:{prefix}/thala/bin:/usr/local/bin:/usr/bin:/bin
Environment=LANG=C.UTF-8
RuntimeDirectory=thala-demo
RuntimeDirectoryMode=0700
RuntimeDirectoryPreserve=no
KillMode=control-group
Restart=on-failure
RestartSec=5
TimeoutStopSec=90
MemoryMax=36G
MemorySwapMax=0
TasksMax=4096
NoNewPrivileges=yes
UMask=0022
StandardOutput=journal
StandardError=journal
LogRateLimitIntervalSec=0
LogRateLimitBurst=0

[Install]
WantedBy=default.target
"""
assert render==expected
assert ok(call(extra=['--memory-max','2T','--tasks-max','infinity']))==expected.replace('MemoryMax=36G','MemoryMax=2T').replace('TasksMax=4096','TasksMax=infinity')
for args in [['--memory-max','0'],['--memory-max','1 GB'],['--tasks-max','1G'],['--tasks-max','0'],['--memory-max','9'*100+'T'],['--memory-max','18446744073709551615'],['--tasks-max','9'*100],['--tasks-max','18446744073709551615']]:
 bad(call('install',extra=args)); assert not list(units.iterdir()) and not log.exists()
for name in ['Demo','bad_name','a'*33]: bad(call(instance=name))
for path in ['/bad path','/bad%path']: bad(call(runtimes=path)); bad(call(cfg=path))
for key,value in [('deployment','container'),('core_uid',123),('same_uid_execution_enabled',False),('managed_release',False),('persona_uids',{'x':1})]:
 old=data[key]; data[key]=value; save(); bad(call('install')); data[key]=old
for key in ['program_root','credential_cache_dir']:
 old=data['paths'][key]; data['paths'][key]='/wrong'; save(); bad(call('install')); data['paths'][key]=old
save(); config.chmod(0o644); bad(call('install')); config.chmod(0o600)
for file in [runtime/'export.json',runtime/'bin/tini',linger]:
 old=file.rename(file.with_name(file.name+'.bak')); bad(call('install')); old.rename(file)
cgroup.write_text('memory'); bad(call('install')); cgroup.write_text('memory pids')
mount.write_text(f'1 0 0:1 / /run/user/{uid} rw - ext4 dev rw\n'); bad(call('install')); mount.write_text(f'1 0 0:1 / /run/user/{uid} rw - tmpfs tmpfs rw\n')
run.chmod(0o755); bad(call('install')); run.chmod(0o700)
assert not list(units.iterdir()) and not log.exists()
ok(call('install', ['--enable'])); target=units/'thala-demo.service'; assert target.read_text()==render and target.stat().st_mode & 0o777==0o644
mtime=target.stat().st_mtime_ns; ok(call('install')); assert target.stat().st_mtime_ns==mtime
bad(call('install',['--memory-max','2G'])); assert target.read_text()==render
ok(call('install',['--memory-max','2G','--replace'])); assert 'MemoryMax=2G' in target.read_text()
assert log.read_text().splitlines()==['--user daemon-reload','--user enable thala-demo.service','--user daemon-reload','--user daemon-reload']
"###)
        .arg(script)
        .arg(temp.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
