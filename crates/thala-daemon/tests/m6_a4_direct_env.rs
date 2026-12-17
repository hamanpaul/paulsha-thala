#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    runtimes: PathBuf,
    systemctl: PathBuf,
    uid: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("daemon.json");
        let runtimes = dir.path().join("runtimes");
        let systemctl = dir.path().join("systemctl");
        let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned();
        let f = Self {
            dir,
            config,
            runtimes,
            systemctl,
            uid,
        };
        f.config_with(
            "local",
            true,
            true,
            &format!("{}/current/thala", f.runtimes.display()),
            &format!("/run/user/{}/thala-default/cred", f.uid),
            0o600,
        );
        f.unit("LoadState=not-found\nEnvironment=\n");
        f
    }
    fn config_with(
        &self,
        deployment: &str,
        same: bool,
        managed: bool,
        program: &str,
        cred: &str,
        mode: u32,
    ) {
        fs::write(&self.config, format!(r#"{{"deployment":"{deployment}","same_uid_execution_enabled":{same},"managed_release":{managed},"paths":{{"program_root":"{program}","credential_cache_dir":"{cred}"}}}}"#)).unwrap();
        fs::set_permissions(&self.config, fs::Permissions::from_mode(mode)).unwrap();
    }
    fn unit(&self, output: &str) {
        fs::write(
            &self.systemctl,
            format!("#!/bin/sh\nprintf '%s' '{output}'\n"),
        )
        .unwrap();
        fs::set_permissions(&self.systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn run(&self, sub: &str, extra: &[&str]) -> Output {
        Command::new("python3")
            .args([
                "-I",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../scripts/direct/ctl-env.py"
                ),
                sub,
                "--config",
            ])
            .arg(&self.config)
            .arg("--runtimes-dir")
            .arg(&self.runtimes)
            .arg("--systemctl")
            .arg(&self.systemctl)
            .args(extra)
            .output()
            .unwrap()
    }
    fn env(&self) -> PathBuf {
        self.dir.path().join("ctl.env")
    }
    fn expected(&self) -> String {
        format!("THALA_DEPLOYMENT=direct\nTHALA_HOST_ROOT={}\nTHALA_DIRECT_CONFIG={}\nTHALA_DIRECT_UNIT=thala-default.service\nTHALA_DIRECT_RUN_DIR=/run/user/{}/thala-default\nTHALA_DIRECT_RUNTIMES={}\n", self.dir.path().display(), self.config.display(), self.uid, self.runtimes.display())
    }
}

#[test]
fn write_check_and_help() {
    let f = Fixture::new();
    let out = f.run("write", &[]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("略過"));
    assert_eq!(fs::read_to_string(f.env()).unwrap(), f.expected());
    assert_eq!(
        fs::metadata(f.env()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let modified = fs::metadata(f.env()).unwrap().modified().unwrap();
    assert!(f.run("write", &[]).status.success());
    assert_eq!(fs::metadata(f.env()).unwrap().modified().unwrap(), modified);
    assert!(f.run("check", &[]).status.success());
    let help = Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .arg("--help")
        .env("THALA_HOST_ENV", f.env())
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("upgrade-runtime rollback-runtime"));
    fs::write(f.env(), "wrong\n").unwrap();
    assert!(!f.run("check", &[]).status.success());
}

#[test]
fn write_enforces_private_permissions() {
    let f = Fixture::new();
    let output = Command::new("sh")
        .args(["-c", "umask 777; exec python3 -I \"$@\"", "sh"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/direct/ctl-env.py"
        ))
        .args(["write", "--config"])
        .arg(&f.config)
        .arg("--runtimes-dir")
        .arg(&f.runtimes)
        .arg("--systemctl")
        .arg(&f.systemctl)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::metadata(f.env()).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    fs::set_permissions(f.env(), fs::Permissions::from_mode(0o644)).unwrap();
    let modified = fs::metadata(f.env()).unwrap().modified().unwrap();
    let output = f.run("write", &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("權限"));
    assert_eq!(fs::metadata(f.env()).unwrap().modified().unwrap(), modified);
    assert_eq!(
        fs::metadata(f.env()).unwrap().permissions().mode() & 0o7777,
        0o644
    );
}

#[test]
fn rejects_inconsistent_inputs() {
    let f = Fixture::new();
    let program = format!("{}/current/thala", f.runtimes.display());
    let cred = format!("/run/user/{}/thala-default/cred", f.uid);
    for (deployment, same, managed, p, c, mode) in [
        (
            "container",
            true,
            true,
            program.as_str(),
            cred.as_str(),
            0o600,
        ),
        ("local", false, true, program.as_str(), cred.as_str(), 0o600),
        ("local", true, false, program.as_str(), cred.as_str(), 0o600),
        ("local", true, true, "/wrong", cred.as_str(), 0o600),
        ("local", true, true, program.as_str(), "/wrong", 0o600),
        ("local", true, true, program.as_str(), cred.as_str(), 0o644),
    ] {
        f.config_with(deployment, same, managed, p, c, mode);
        assert!(!f.run("write", &[]).status.success());
        assert!(!Path::new(&f.env()).exists());
    }
    f.config_with("local", true, true, &program, &cred, 0o600);
    for value in ["Bad", "bad_name", "abcdefghijklmnopqrstuvwxyz1234567"] {
        assert!(!f.run("write", &["--instance", value]).status.success());
    }
    for value in ["relative", "/bad path", "/bad%path"] {
        assert!(!f.run("write", &["--runtimes-dir", value]).status.success());
    }
    for env in [
        format!(
            "THALA_CONFIG=/wrong THALA_RUN_DIR=/run/user/{}/thala-default",
            f.uid
        ),
        format!("THALA_CONFIG={} THALA_RUN_DIR=/wrong", f.config.display()),
    ] {
        f.unit(&format!("LoadState=loaded\nEnvironment={env}\n"));
        assert!(!f.run("write", &[]).status.success());
    }
    f.unit(&format!(
        "LoadState=loaded\nEnvironment=THALA_CONFIG={} THALA_RUN_DIR=/run/user/{}/thala-default\n",
        f.config.display(),
        f.uid
    ));
    assert!(f.run("write", &[]).status.success());
}

#[test]
fn root_is_rejected_without_root_privileges() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/direct/ctl-env.py"
    );
    let output = Command::new("python3")
        .args(["-I", "-c", "import runpy, sys; from unittest.mock import patch; sys.argv = [sys.argv[1], 'write', '--config', '/x', '--runtimes-dir', '/x'];\nwith patch('os.geteuid', return_value=0): runpy.run_path(sys.argv[0], run_name='__main__')", script])
        .output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("root"));
}
