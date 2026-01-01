#![cfg(unix)]
#[path = "support/direct_ctl.rs"]
#[allow(dead_code)]
mod direct_ctl;
use direct_ctl::Fixture;

#[test]
fn fresh_without_runtime_or_image_is_refused() {
    let f = Fixture::new();
    let output = f.run(&["up", "--fresh"]);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("THALA_IMAGE"));
}

use direct_ctl::executable;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Output;

fn boot_fixture() -> Fixture {
    let f = Fixture::new();
    let p = f.tmp.path();
    fs::create_dir(p.join("C")).unwrap();
    fs::write(p.join("C/daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}/S/state","credential_source_dir":"{0}/S/credential-source","state_db":"{0}/S/state/state.db","runtime_root":"{0}/S/claim/runtime","release_root":"{0}/S/releases"}},"repo_dir":"{0}/S/git/repo","docker_api_reachable_ack":true}}"#, p.display())).unwrap();
    fs::set_permissions(p.join("C/daemon.json"), fs::Permissions::from_mode(0o600)).unwrap();
    executable(
        &p.join("fakebin/findmnt"),
        "#!/bin/sh\nfor arg do path=$arg; done\ntest -e \"$path\" || exit 1\necho /\n",
    );
    executable(
        &p.join("fakebin/docker"),
        "#!/bin/sh\necho sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    );
    executable(&p.join("fakebin/systemctl"), &format!("#!/bin/sh\necho systemctl \"$*\" >> '{0}/events'\ncase \"$2\" in cat) test -f '{0}/installed';; is-active) exit 1;; start) echo '{{\"key\":\"actual\",\"state\":\"ready\"}}' > '{0}/S/state/volume-set.json';; show) echo 'Environment=THALA_CONFIG={0}/C/daemon.json';; esac\n", p.display()));
    executable(
        &p.join("program/bin/thala"),
        &format!(
            "#!/bin/sh\necho thala \"$*\" >> '{0}/events'\nexit 0\n",
            p.display()
        ),
    );
    fs::write(p.join("export.py"), format!(r#"import json, os, pathlib, sys
p = pathlib.Path({0:?})
a = sys.argv[1:]
with (p/'events').open('a') as f: print('export-script', *a, file=f)
if (p/'fail-export').exists(): sys.exit(1)
r = p/'runtimes'; r.mkdir(exist_ok=True)
b = 'img-' + 'a'*16
if a[0] == 'export':
 d = r/b; d.mkdir(exist_ok=True); (d/'export.json').write_text(json.dumps({{'Id':'sha256:'+'a'*64}})); print(d)
else: (r/'current').symlink_to(b)
"#, p.to_str().unwrap())).unwrap();
    fs::write(
        p.join("unit.py"),
        format!(
            r#"import pathlib, sys
p = pathlib.Path({0:?})
with (p/'events').open('a') as f: print('unit-script', *sys.argv[1:], file=f)
assert (p/'S/state/backups').is_dir() and (p/'S/credential-source').is_dir()
if (p/'fail-unit').exists(): sys.exit(1)
(p/'installed').touch()
"#,
            p.to_str().unwrap()
        ),
    )
    .unwrap();
    f
}
fn boot_run(f: &Fixture, args: &[&str], image: bool) -> Output {
    let p = f.tmp.path();
    let mut c = f.command(args);
    c.env("THALA_HOST_ROOT", p.join("C")).env("THALA_DIRECT_CONFIG", p.join("C/daemon.json")).env("THALA_DIRECT_EXPORT_SCRIPT", p.join("export.py")).env("THALA_DIRECT_UNIT_SCRIPT", p.join("unit.py")).env("THALA_PREFLIGHT_PROBE", "euid=1000\nlinger=yes\ncontrollers=memory,pids\nrun_fs=tmpfs\nrun_owner=yes\nrun_mode=0700\ntools=ok\nstate_fs=ext4\ndocker_api=unreachable").env("THALA_TEST_FREE_BYTES", "999999999999").env("THALA_HEALTH_TIMEOUT_SECS", "1");
    if image {
        c.env("THALA_IMAGE", "image");
    }
    c.output().unwrap()
}
fn events(f: &Fixture) -> String {
    fs::read_to_string(f.tmp.path().join("events")).unwrap_or_default()
}
fn output(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn fresh_bootstrap_sequence_and_idempotence() {
    let f = boot_fixture();
    let o = boot_run(&f, &["up", "--fresh"], true);
    assert!(o.status.success(), "{}", output(&o));
    assert!(output(&o).contains("OK unit=thala-test.service volume_set=actual state=ready"));
    let e = events(&f);
    let positions: Vec<_> = [
        "export-script export",
        "export-script switch-current",
        "unit-script install",
        "systemctl --user start",
        "thala health",
    ]
    .iter()
    .map(|s| e.find(s).unwrap())
    .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{e}");
    assert!(e.contains("--enable"));
    for d in [
        "S/state",
        "S/state/backups",
        "S/credential-source",
        "S/claim/runtime",
        "S/releases",
        "S/git/repo",
    ] {
        assert_eq!(
            fs::metadata(f.tmp.path().join(d))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    fs::remove_file(f.tmp.path().join("S/state/volume-set.json")).unwrap();
    let o = boot_run(&f, &["up", "--fresh"], true);
    assert!(o.status.success(), "{}", output(&o));
    let e = events(&f);
    assert_eq!(e.matches("export-script export").count(), 1);
    assert_eq!(e.matches("unit-script install").count(), 1);
}

#[test]
fn failures_can_be_retried_without_repeating_completed_steps() {
    for fail in ["fail-export", "fail-unit"] {
        let f = boot_fixture();
        fs::write(f.tmp.path().join(fail), "").unwrap();
        let o = boot_run(&f, &["up", "--fresh"], true);
        assert!(!o.status.success(), "{}", output(&o));
        assert!(output(&o).contains("FAILED"));
        assert!(!events(&f).contains("systemctl --user start"));
        fs::remove_file(f.tmp.path().join(fail)).unwrap();
        let o = boot_run(&f, &["up", "--fresh"], true);
        assert!(o.status.success(), "{}", output(&o));
        assert_eq!(
            events(&f).matches("export-script export").count(),
            if fail == "fail-export" { 2 } else { 1 }
        );
    }
}

#[test]
fn mismatch_and_resume_do_not_install() {
    let f = boot_fixture();
    fs::create_dir_all(f.tmp.path().join("runtimes/img-bbbbbbbbbbbbbbbb")).unwrap();
    std::os::unix::fs::symlink(
        "img-bbbbbbbbbbbbbbbb",
        f.tmp.path().join("runtimes/current"),
    )
    .unwrap();
    let o = boot_run(&f, &["up", "--fresh"], true);
    assert_eq!(o.status.code(), Some(3), "{}", output(&o));
    assert!(!events(&f).contains("start"));
    assert!(!events(&f).contains("export-script"));
    let f = boot_fixture();
    let o = boot_run(&f, &["up", "--resume-fresh"], true);
    assert_eq!(o.status.code(), Some(3), "{}", output(&o));
    assert!(!events(&f).contains("export-script"));
    assert!(!events(&f).contains("unit-script"));
    assert!(!events(&f).contains("start"));
}

#[test]
fn existing_runtime_refuses_insecure_state_before_install() {
    for foreign_owner in [false, true] {
        let f = boot_fixture();
        let p = f.tmp.path();
        fs::create_dir_all(p.join("runtimes/img-aaaaaaaaaaaaaaaa")).unwrap();
        std::os::unix::fs::symlink("img-aaaaaaaaaaaaaaaa", p.join("runtimes/current")).unwrap();
        fs::create_dir_all(p.join("S/state")).unwrap();
        fs::set_permissions(
            p.join("S/state"),
            fs::Permissions::from_mode(if foreign_owner { 0o700 } else { 0o755 }),
        )
        .unwrap();
        if foreign_owner {
            // 模擬 stat 回傳不同擁有者，不需 root 或讀取真實使用者目錄。
            executable(
                &p.join("fakebin/python3"),
                r##"#!/bin/sh
if [ "$1" = -I ] && [ "$2" = - ]; then
  shift 2
  exec /usr/bin/python3 -I -c 'import os, sys
original = os.stat
def foreign(path, *args, **kwargs):
    result = original(path, *args, **kwargs)
    if os.fspath(path) == os.environ["TEST_FOREIGN_DIR"]:
        values = list(result); values[4] = os.geteuid() + 1
        return os.stat_result(values)
    return result
os.stat = foreign
exec(compile(sys.stdin.read(), "<stdin>", "exec"))' "$@"
fi
exec /usr/bin/python3 "$@"
"##,
            );
        }
        let mut c = f.command(&["up", "--fresh"]);
        c.env("THALA_HOST_ROOT", p.join("C"))
            .env("THALA_DIRECT_CONFIG", p.join("C/daemon.json"))
            .env("THALA_DIRECT_EXPORT_SCRIPT", p.join("export.py"))
            .env("THALA_DIRECT_UNIT_SCRIPT", p.join("unit.py"))
            .env("TEST_FOREIGN_DIR", p.join("S/state"));
        let o = c.output().unwrap();
        assert_eq!(o.status.code(), Some(3), "{}", output(&o));
        assert!(
            output(&o).contains("目錄擁有者或權限不符"),
            "{}",
            output(&o)
        );
        assert!(output(&o).contains("REFUSED"), "{}", output(&o));
        assert!(!events(&f).contains("unit-script"));
        assert!(!events(&f).contains("systemctl --user start"));
    }
}

#[test]
fn fresh_bootstrap_creates_private_intermediate_directories() {
    for existing_root in [false, true] {
        let f = boot_fixture();
        let root = f.tmp.path();
        if existing_root {
            fs::create_dir(root.join("S")).unwrap();
            fs::set_permissions(root.join("S"), fs::Permissions::from_mode(0o750)).unwrap();
        }
        executable(
            &root.join("fakebin/python3"),
            "#!/bin/sh\numask 022\nexec /usr/bin/python3 \"$@\"\n",
        );
        let o = boot_run(&f, &["up", "--fresh"], true);
        assert!(o.status.success(), "{}", output(&o));
        for (path, expected) in [
            ("S", if existing_root { 0o750 } else { 0o700 }),
            ("S/git", 0o700),
            ("S/claim", 0o700),
            ("S/state", 0o700),
            ("S/state/backups", 0o700),
            ("S/credential-source", 0o700),
            ("S/git/repo", 0o700),
            ("S/claim/runtime", 0o700),
            ("S/releases", 0o700),
        ] {
            let mode = fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, expected, "{path}");
        }
    }
}
