use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[test]
fn s17c_1_thala_init_build_info_exits_without_starting_supervisor() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_thala-init"))
        .arg("--build-info")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start thala-init --build-info");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child.try_wait().expect("poll thala-init").is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("thala-init --build-info entered the supervisor loop");
        }
        thread::sleep(Duration::from_millis(10));
    }

    let output = child.wait_with_output().expect("collect build-info output");
    let stdout = String::from_utf8(output.stdout).expect("build-info output is UTF-8");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.starts_with('{') && stdout.trim_end().ends_with('}'),
        "{stdout}"
    );
    assert!(stdout.contains("\"build_flavor\":\"release\""), "{stdout}");
    assert!(stdout.contains("\"source_tree\":"), "{stdout}");
}
