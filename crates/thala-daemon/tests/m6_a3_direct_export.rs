//! 以合成映像驗證直接部署匯出與切換。
#![cfg(unix)]

use std::process::Command;

#[test]
fn direct_export_contract() {
    let temp = tempfile::tempdir().unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/direct/export-runtime.py");
    let output = Command::new("python3")
        .arg("-I")
        .arg("-c")
        .arg(r###"import hashlib, json, os, pathlib, subprocess, sys
script, base = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
image = base / 'image'; runtimes = base / 'runtimes'; log = base / 'log'
image_id = 'sha256:' + 'a' * 64
build = 'img-' + 'a' * 16
info = {'build_flavor':'release','source_tree':'abc','daemon_protocol':1,'monitor_wire':1,'schema_contract':{'range':{'readable_min':1,'readable_max':1,'writable_min':1,'writable_max':1},'migration_target':1}}
labels = {'thala.flavor':'prod','org.opencontainers.image.revision':'abc','thala.daemon-protocol':'1','thala.monitor-wire':'1','thala.schema-range':'1..=1'}
for d in ['opt/thala/bin','opt/thala/builtin-release','opt/thala/cargo-vendor','opt/harness/bin','opt/harness/node_modules/.bin','opt/node','opt/rust','usr/bin']:
    (image/d).mkdir(parents=True)
def write(p, s, mode=0o644):
    p.write_text(s); p.chmod(mode)
def fixtures():
    write(image/'inspect.json',json.dumps([{'Id':image_id,'Config':{'Labels':labels}}]))
    write(image/'opt/thala/bin/thala-daemon', '#!/bin/sh\nprintf \'%s\\n\' ' + "'" + json.dumps(info) + "'\n", 0o755)
    write(image/'opt/thala/builtin-release/manifest.json',json.dumps({'daemon_protocol':1,'monitor_wire':1,'schema_version':1}))
fixtures()
for p in ['opt/thala/bin/thala-init','opt/thala/bin/thala-core','usr/bin/tini']:
    write(image/p,'binary',0o755)
write(image/'opt/thala/harness-versions.json','{}')
write(image/'opt/thala/cargo-vendor/a','vendor')
h = hashlib.sha256(b'vendor').hexdigest()
files = f'{h}  cargo-vendor/a\n'
write(image/'opt/thala/cargo-vendor-files.sha256',files)
write(image/'opt/thala/cargo-vendor.digest',hashlib.sha256(files.encode()).hexdigest()+'  cargo-vendor-files.sha256\n')
os.symlink('../node_modules/.bin/codex',image/'opt/harness/bin/codex')
docker = base/'docker'
write(docker, '''#!/usr/bin/env python3
import json, os, pathlib, sys, tarfile
base=pathlib.Path(os.environ['FIXTURE']); args=sys.argv[1:]
with (base/'log').open('a') as f: f.write(' '.join(args)+'\\n')
if args[:2]==['image','inspect']: print((base/'image/inspect.json').read_text())
elif args[0]=='create': print('container-1')
elif args[0]=='rm': pass
elif args[0]=='cp':
 src=base/'image'/args[1].split(':',1)[1].lstrip('/')
 if (base/'fail-cp').exists(): print('synthetic cp failure',file=sys.stderr); sys.exit(1)
 assert args[2]=='-'
 with tarfile.open(fileobj=sys.stdout.buffer,mode='w|') as archive: archive.add(src,arcname=src.name)
else: sys.exit(1)
''',0o755)
env=dict(os.environ, FIXTURE=str(base))
def run(*args):
    return subprocess.run([sys.executable,'-I',str(script),*map(str,args)],capture_output=True,text=True,env=env)
def export(): return run('export','--image','example','--runtimes-dir',runtimes,'--docker',docker)
def assert_fail(r):
    assert r.returncode != 0, r.stdout
    assert not (runtimes/build).exists()
    assert not list(runtimes.glob('.staging-*'))
for field, bad in [('flavor','ci-test'),('build','debug'),('revision','wrong'),('digest','bad')]:
    if field == 'flavor': labels['thala.flavor']=bad
    if field == 'build': info['build_flavor']=bad
    if field == 'revision': info['source_tree']=bad
    fixtures()
    if field == 'digest': write(image/'opt/thala/cargo-vendor.digest','0'*64+'  cargo-vendor-files.sha256\n')
    log.write_text('')
    assert_fail(export())
    calls = log.read_text().splitlines()
    if field != 'flavor':
        assert len([x for x in calls if x.startswith('create ')]) == 1
        assert calls.count('rm container-1') == 1
    labels['thala.flavor']='prod'; info['build_flavor']='release'; info['source_tree']='abc'
    write(image/'opt/thala/cargo-vendor.digest',hashlib.sha256(files.encode()).hexdigest()+'  cargo-vendor-files.sha256\n')
fixtures(); log.write_text('')
(base/'fail-cp').touch()
r=export(); assert_fail(r); assert 'synthetic cp failure' in r.stderr
(base/'fail-cp').unlink(); log.write_text('')
for top in [image/'opt/thala', image/'opt/harness']:
    for root, dirs, files_ in os.walk(top, topdown=False):
        for name in files_:
            p=pathlib.Path(root)/name
            if not p.is_symlink(): p.chmod(0o555 if p.stat().st_mode & 0o111 else 0o444)
        pathlib.Path(root).chmod(0o555)
r=export(); assert r.returncode==0, r.stderr
out=runtimes/build
assert r.stdout.strip()==str(out)
for p in ['thala','harness','node','rust','bin/tini','export.json']: assert (out/p).exists()
if os.geteuid() != 0:
    for root, dirs, files_ in os.walk(out,followlinks=False):
        for p in [pathlib.Path(root),*(pathlib.Path(root)/n for n in dirs+files_)]:
            if not p.is_symlink(): assert p.stat().st_mode & 0o222 == 0, p
else:
    print('root 略過唯讀權限斷言', file=sys.stderr)
assert (out/'thala/cargo-vendor/a').read_text()=='vendor'
assert (out/'thala/bin/thala-daemon').stat().st_mode & 0o111
assert os.readlink(out/'harness/bin/codex')=='../node_modules/.bin/codex'
lines=log.read_text().splitlines(); assert len([x for x in lines if x.startswith('create ')])==1 and lines.count('rm container-1')==1
mtime=(out/'export.json').stat().st_mtime_ns
assert export().returncode==0 and (out/'export.json').stat().st_mtime_ns==mtime
r=run('switch-current','--runtimes-dir',runtimes,build); assert r.returncode==0 and r.stdout.strip()=='none'
assert os.readlink(runtimes/'current')==build
other='img-'+'b'*16; (runtimes/other).mkdir()
r=run('switch-current','--runtimes-dir',runtimes,other); assert r.returncode!=0 and os.readlink(runtimes/'current')==build
r=run('switch-current','--runtimes-dir',runtimes,build); assert r.returncode==0 and r.stdout.strip()==build
(image/'inspect.json').write_text(json.dumps([{'Id':'sha256:'+'b'*64,'Config':{'Labels':labels}}]))
assert export().returncode!=0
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

#[test]
fn termination_cleans_export() {
    let temp = tempfile::tempdir().unwrap();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/direct/export-runtime.py");
    let output = Command::new("python3").arg("-I").arg("-c").arg(r#"
import json, os, pathlib, signal, subprocess, sys, time
script, base = map(pathlib.Path, sys.argv[1:])
docker = base/'docker'
docker.write_text('''#!/usr/bin/env python3
import json, pathlib, sys, time
base = pathlib.Path(__file__).parent
args = sys.argv[1:]
if args[:2] == ['image','inspect']:
 print(json.dumps([{'Id':'sha256:'+'a'*64,'Config':{'Labels':{'thala.flavor':'prod','org.opencontainers.image.revision':'abc'}}}]))
elif args[0] == 'create': print('container-1')
elif args[0] == 'rm': (base/'removed').touch()
elif args[0] == 'cp':
 (base/'started').touch()
 time.sleep(60)
''')
docker.chmod(0o755)
p = subprocess.Popen([sys.executable, '-I', str(script), 'export', '--image', 'x', '--runtimes-dir', str(base/'runtimes'), '--docker', str(docker)], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
try:
 for _ in range(200):
  if (base/'started').exists(): break
  if p.poll() is not None: raise AssertionError(p.communicate())
  time.sleep(.05)
 else: raise AssertionError('cp 未啟動')
 p.send_signal(signal.SIGTERM)
 out, err = p.communicate(timeout=10)
 assert p.returncode != 0, (out, err)
 assert (base/'removed').exists(), err
 assert not list((base/'runtimes').iterdir()), err
finally:
 if p.poll() is None: p.kill(); p.communicate()
"#).arg(script).arg(temp.path()).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
