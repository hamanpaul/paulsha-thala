#![cfg(all(feature = "test-support", target_os = "linux"))]
use std::{
    fs::File,
    io,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use thala_domain::job::LaunchRecord;

mod capture_tests {
    use super::*;
    use thala_daemon::gate_runner::capture_with_adopted_reaping_for_test;
    use thala_domain::digest::Digest;

    #[test]
    fn m5_realrh_r40_capture_reaps_orphans_and_preserves_status() {
        for mode in ["zombie", "zero", "nonzero", "signal", "timeout"] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "capture_tests::m5_realrh_r40_capture_child",
                    "--nocapture",
                ])
                .env("M5_R40_CAPTURE_MODE", mode);
            thala_daemon::platform::unix::install_session_leader(&mut command);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{mode}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn m5_realrh_r40_capture_child() {
        let Ok(mode) = std::env::var("M5_R40_CAPTURE_MODE") else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let digest = Digest::of(&"r40");
        let launch: LaunchRecord = serde_json::from_value(serde_json::json!({
            "format_version":1,"job":{"job":"r40","attempt":1},"claim":"r40","stage":"unit",
            "persona":"builder","kind":"harness","agent_model":{"harness":"local","model":"fixture"},
            "shell":"bash","shell_program":"bash","stage_contract_digest":digest,
            "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
            "skill_mount":"/skills","runtime_instance_id":"r40","nonce":"r40",
            "isolation":"same_uid_opt_in","worktree_path":null,"job_home":root.path(),
            "argv":[],"env":{},"uid_gid":null,"timeout_secs":if mode=="timeout" {1} else {10},"launch_commit":null,
            "worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
        })).unwrap();
        thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch.nonce);
        let mut command = Command::new("/bin/sh");
        let (expected, timeout) = match mode.as_str() {
            "zombie" => {
                command = Command::new("python3");
                command.args([
                    "-I",
                    "-c",
                    r#"
import os,pathlib,subprocess,time
r,w=os.pipe()
pid=os.fork()
if pid==0:
 os.close(r)
 child=os.fork()
 if child==0:
  os.close(w); time.sleep(.1); os._exit(0)
 os.write(w,str(child).encode()); os._exit(0)
os.close(w)
child=int(os.read(r,100)); os.close(r); os.waitpid(pid,0)
path=pathlib.Path('/proc')/str(child)
deadline=time.monotonic()+3
while path.exists() and time.monotonic()<deadline:time.sleep(.01)
assert not path.exists(), 'adopted zombie still exists while main is alive'
print('adopted-zombie-reaped-before-main-exit')
"#,
                ]);
                (Some(0), false)
            }
            "zero" => {
                command.args(["-c", "exit 0"]);
                (Some(0), false)
            }
            "nonzero" => {
                command.args(["-c", "exit 17"]);
                (Some(17), false)
            }
            "signal" => {
                command.args(["-c", "kill -TERM $$"]);
                (None, false)
            }
            "timeout" => {
                command.args(["-c", "exec sleep 30"]);
                (None, true)
            }
            _ => unreachable!(),
        };
        let mut stderr = File::create(root.path().join("stderr.log")).unwrap();
        let (exit, timed_out, output, _) =
            capture_with_adopted_reaping_for_test(command, &launch, root.path(), &mut stderr)
                .unwrap();
        assert_eq!(
            (exit, timed_out),
            (expected, timeout),
            "{}",
            String::from_utf8_lossy(&output)
        );
        if mode == "zombie" {
            assert!(
                String::from_utf8_lossy(&output).contains("adopted-zombie-reaped-before-main-exit")
            );
        }
    }
}

mod auth_tests {
    use super::*;
    use thala_daemon::platform::unix::{
        authorize_test_wrapper_reaper, install_session_leader,
        reap_capture_adopted_children_for_test,
    };

    #[test]
    fn m5_realrh_r40_reaping_authentication_and_main_status() {
        for mode in ["valid", "nonce", "nonwrapper", "parent"] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "auth_tests::m5_realrh_r40_reaper_child",
                    "--nocapture",
                ])
                .env("M5_R40_REAPER_MODE", mode);
            install_session_leader(&mut command);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{mode}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn m5_realrh_r40_reaper_child() {
        let Ok(mode) = std::env::var("M5_R40_REAPER_MODE") else {
            return;
        };
        let nonce = "m5-r40-exact-nonce";
        if mode != "nonwrapper" {
            authorize_test_wrapper_reaper(nonce);
        }
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 23"])
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(format!("/proc/{}/stat", child.id()))
            .unwrap()
            .rsplit_once(") ")
            .unwrap()
            .1
            .starts_with("Z ")
        {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        let result = reap_capture_adopted_children_for_test(
            if mode == "nonce" {
                "wrong-nonce"
            } else {
                nonce
            },
            if mode == "parent" { 1 } else { child.id() },
        );
        if mode == "valid" {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        // Even an already-zombie main child belongs exclusively to Child::wait.
        assert_eq!(child.wait().unwrap().code(), Some(23));
    }
}
