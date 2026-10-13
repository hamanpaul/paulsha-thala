#![cfg(feature = "test-support")]
// m3-wp7-r10-rulings：wrapper 程序的環境＝DaemonConfig.inherited_env 疊上 launch.env（launch.env 的鍵優先）。
// 舊實作只用 launch.env；Windows 上 launch.env 已剔除 PATH、SystemRoot、TEMP 等機器環境，wrapper 內以名稱
// 呼叫的 git 因而找不到程式，daemon 啟動的 job 一律無法執行。

mod common;

use std::collections::BTreeMap;

#[cfg(unix)]
#[test]
fn wrapper_process_environment_overlays_launch_env_on_inherited_env() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().expect("test runtime");
    let mut launch = common::gate_launch(&runtime, "true");
    launch.env = BTreeMap::from([
        ("LAUNCH_ONLY".to_owned(), "from-launch".to_owned()),
        ("SHARED_KEY".to_owned(), "from-launch".to_owned()),
    ]);
    let runtime_dir = runtime.root.path().join("job-wrapper-environment");
    let launch_path = common::write_launch(&runtime_dir, &launch).expect("write launch.json");
    let inherited = BTreeMap::from([
        ("INHERITED_ONLY".to_owned(), "from-daemon".to_owned()),
        ("SHARED_KEY".to_owned(), "from-daemon".to_owned()),
    ]);

    // Stand-in for the wrapper executable. The daemon passes `job-wrapper --launch <launch.json>`, so
    // $3 is the launch path, and the stand-in records its own environment beside launch.json.
    let recorder = runtime.root.path().join("record-wrapper-environment.sh");
    std::fs::write(&recorder, "#!/bin/sh\n/usr/bin/env > \"$3.env\"\n").expect("write recorder");
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o755))
        .expect("make recorder executable");

    let mut child = thala_daemon::platform::unix::spawn_wrapper_with_executable(
        &recorder,
        &launch_path.to_string_lossy(),
        "unused-daemon-config.json",
        &launch,
        &inherited,
    )
    .expect("spawn wrapper stand-in");
    assert!(
        child.wait().expect("wait for wrapper stand-in").success(),
        "the recorder must exit successfully"
    );

    let recorded = std::fs::read_to_string(format!("{}.env", launch_path.display()))
        .expect("wrapper environment was recorded");
    let environment: BTreeMap<String, String> = recorded
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    assert_eq!(
        environment.get("INHERITED_ONLY").map(String::as_str),
        Some("from-daemon"),
        "wrapper environment keeps daemon-inherited keys: {recorded}"
    );
    assert_eq!(
        environment.get("LAUNCH_ONLY").map(String::as_str),
        Some("from-launch"),
        "wrapper environment carries launch.env: {recorded}"
    );
    assert_eq!(
        environment.get("SHARED_KEY").map(String::as_str),
        Some("from-launch"),
        "launch.env wins over the inherited value: {recorded}"
    );
}

#[cfg(windows)]
#[test]
fn wrapper_process_environment_replaces_inherited_names_case_insensitively() {
    let inherited = BTreeMap::from([
        ("Path".to_owned(), "daemon-path".to_owned()),
        ("SystemRoot".to_owned(), r"C:\Windows".to_owned()),
    ]);
    let launch_env = BTreeMap::from([("PATH".to_owned(), "launch-path".to_owned())]);

    let merged = thala_daemon::launch::wrapper_process_environment(&inherited, &launch_env);

    let path_spellings: Vec<_> = merged
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .collect();
    assert_eq!(
        path_spellings.len(),
        1,
        "one spelling of PATH survives the merge: {merged:?}"
    );
    assert_eq!(path_spellings[0].1, "launch-path");
    assert_eq!(
        merged.get("SystemRoot").map(String::as_str),
        Some(r"C:\Windows")
    );
}

// Atomic replacement of a file a reader holds open (daemon-doctor.json vs. the monitor's Doctor read).
#[cfg(windows)]
#[test]
fn windows_atomic_replace_waits_for_a_short_lived_reader() {
    use std::time::Duration;

    let runtime = common::TestRuntime::new().expect("test runtime");
    let target = runtime.root.path().join("replace-target.json");
    let temporary = runtime.root.path().join("replace-target.json.tmp");
    std::fs::write(&target, b"old").expect("write target");
    std::fs::write(&temporary, b"new").expect("write temporary");

    let (opened_sender, opened_receiver) = std::sync::mpsc::channel();
    let reader_target = target.clone();
    let reader = std::thread::spawn(move || {
        // Opened like std::fs::read: no FILE_SHARE_DELETE, so the replacement is refused until close.
        let file = std::fs::File::open(&reader_target).expect("open target for reading");
        opened_sender
            .send(())
            .expect("signal that the reader holds the target");
        std::thread::sleep(Duration::from_millis(100));
        drop(file);
    });
    opened_receiver.recv().expect("reader holds the target");

    thala_daemon::platform::windows::replace_file_atomic(&temporary, &target)
        .expect("replacement waits for the reader to close the target");
    reader.join().expect("reader thread");
    assert_eq!(
        std::fs::read(&target).expect("read replaced target"),
        b"new"
    );
}
