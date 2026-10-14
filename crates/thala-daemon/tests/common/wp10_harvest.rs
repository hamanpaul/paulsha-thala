use super::harvest::CoreHarvestFixture;

/// Record the daemon's mechanical exit evidence for a synthetic wrapper fixture before Core reads
/// its terminal. These fixtures point their process-group identity at the test runner itself, so a
/// parseable terminal alone cannot satisfy the production harvest gate.
pub fn confirm_synthetic_exit(fixture: &CoreHarvestFixture) {
    let runtime_dir = std::path::Path::new(&fixture.config.paths.runtime_root).join(format!(
        "job-{}@{}",
        fixture.job.r#ref.job, fixture.job.r#ref.attempt
    ));
    let runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json"))
            .expect("synthetic launched job has a runtime record");
    thala_store::write::record_process_tree_exit(
        &fixture.connection,
        &fixture.job.r#ref,
        &runtime.envelope.runtime_instance_id,
        "tree_exited",
    )
    .expect("record synthetic wrapper exit before Core harvest");
}
