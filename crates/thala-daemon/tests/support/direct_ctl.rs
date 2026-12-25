use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

pub fn ctl(deployment: &str, args: &[&str]) -> Output {
    let tmp = tempfile::tempdir().unwrap();
    Command::new("bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", tmp.path())
        .env("USER", "test")
        .env("THALA_DEPLOYMENT", deployment)
        .output()
        .unwrap()
}

pub fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

pub struct Fixture {
    pub tmp: tempfile::TempDir,
}

impl Fixture {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("program/bin")).unwrap();
        fs::create_dir_all(root.join("fakebin")).unwrap();
        fs::write(root.join("daemon.json"), format!(r#"{{"paths":{{"program_root":"{0}/program","state_dir":"{0}","runtime_root":"{0}","release_root":"{0}"}},"repo_dir":"{0}","docker_api_reachable_ack":true}}"#, root.display())).unwrap();
        executable(&root.join("program/bin/thala"), &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{0}/calls'\ncase \"$*\" in 'ops receipt --capabilities') echo ops-receipt/v1;; 'drain status --json') echo '{{\"gates\":[{{\"reason\":\"host_disk_low\",\"closed_seq\":null}}]}}';; esac\nexit 0\n", root.display()));
        executable(
            &root.join("fakebin/docker"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}/docker'\nexit 100\n",
                root.display()
            ),
        );
        executable(&root.join("fakebin/systemctl"), &format!("#!/bin/sh\ncase \"$*\" in *show*) echo 'Environment=THALA_CONFIG={0}/daemon.json';; esac\nexit 0\n", root.display()));
        executable(
            &root.join("fakebin/findmnt"),
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}/mounts'\necho /\n",
                root.display()
            ),
        );
        Self { tmp }
    }
    pub fn command(&self, args: &[&str]) -> Command {
        let root = self.tmp.path();
        let mut c = Command::new("bash");
        c.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/container/thala-ctl"
        ))
        .args(args)
        .env_clear()
        .env("PATH", format!("{}/fakebin:/usr/bin:/bin", root.display()))
        .env("HOME", root)
        .env("USER", "test")
        .env("THALA_DEPLOYMENT", "direct")
        .env("THALA_HOST_ROOT", root)
        .env("THALA_DIRECT_CONFIG", root.join("daemon.json"))
        .env("THALA_DIRECT_RUN_DIR", root.join("run"))
        .env("THALA_DIRECT_RUNTIMES", root.join("runtimes"))
        .env("THALA_DIRECT_UNIT", "thala-test.service")
        .env("THALA_TEST_FREE_BYTES", "999999999999");
        c
    }
    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    pub fn calls(&self) -> String {
        fs::read_to_string(self.tmp.path().join("calls")).unwrap_or_default()
    }
}
