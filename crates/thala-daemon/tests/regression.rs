#![cfg(feature = "test-support")]

mod common;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::job::RuntimeInstanceSource;

#[test]
fn s7_2_core_loop_always_passes_git() {
    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    thala_store::write::record_runtime_instance(
        &connection,
        RuntimeInstanceSource::Injected,
        "ri-wp10-git-required",
        1_800_000_000,
    )
    .expect("record Core runtime instance");
    let mut core = common::core_loop::spawn_core(&runtime, &config, "ri-wp10-git-required")
        .expect("spawn Core with a real GitCli adapter");
    core.wait_for_runtime_identity()
        .expect("Core opened Git and published its runtime identity");
    let tick_path = Path::new(&config.paths.state_dir).join("core-tick.json");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !tick_path.is_file() {
        assert!(
            Instant::now() < deadline,
            "Core did not publish a Git-backed tick"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(thala_store::facts::load_claim_facts(&connection, &job.claim).is_ok());
    core.request_stop().expect("stop Core");
    assert!(core.wait().expect("Core shutdown").success());
}

#[test]
fn core_and_cli_do_not_call_runtime_writer_entry_points() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let files = ["core_loop.rs", "harvest.rs", "cli.rs"];
    let writers = [
        "launch_job",
        "record_runtime_instance",
        "begin_launch",
        "clear_launch_pending",
        "record_process_tree_exit",
    ];
    for file in files {
        let path = source.join(file);
        let contents = fs::read_to_string(&path).expect("read governed source file");
        for writer in writers {
            assert!(
                !contents.contains(&format!("{writer}(")),
                "{} must not call runtime writer {writer}",
                path.display()
            );
        }
    }
}
