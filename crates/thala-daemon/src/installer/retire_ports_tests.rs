use super::retire_ports::RetireConfigRecord;

#[test]
fn config_rejects_unknown_fields() {
    assert!(serde_json::from_str::<RetireConfigRecord>("{\"unexpected\":true}").is_err());
}

use super::retire_exec::RetireHostPort;
use super::retire_ports::{ConsumerLinkRecord, DockerRetireHostPort};
use std::os::unix::fs::{symlink, PermissionsExt};

fn port(dir: &std::path::Path, script: &str) -> DockerRetireHostPort {
    let docker = dir.join("docker");
    std::fs::write(&docker, script).unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o700)).unwrap();
    DockerRetireHostPort {
        config: RetireConfigRecord {
            docker,
            container: "old".into(),
            volumes: vec![],
            exec_user: "core".into(),
            daemon_config: "/config".into(),
            thala_cli: "/cli".into(),
            core_bin: "/core".into(),
            repo_dir: "/repo".into(),
            preserve_dir: dir.into(),
            stop_timeout_secs: 12,
            consumer_links: vec![],
        },
    }
}

#[test]
fn missing_container_and_volume_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(
        dir.path(),
        "#!/bin/sh\nprintf 'No such container' >&2\nexit 1\n",
    );
    assert_eq!(p.container_running().unwrap(), Some(false));
    assert_eq!(p.restart_policy().unwrap().as_deref(), Some("no"));
    p.remove_container().unwrap();
    p.remove_volume("vol").unwrap();
}

#[test]
fn consumer_switch_is_idempotent_and_stops_on_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(dir.path(), "#!/bin/sh\nexit 99\n");
    p.switch_consumers().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    symlink("old", &first).unwrap();
    symlink("old", &second).unwrap();
    p.config.consumer_links.push(ConsumerLinkRecord {
        path: first.clone(),
        from: "old".into(),
        to: "new".into(),
    });
    p.switch_consumers().unwrap();
    p.switch_consumers().unwrap();
    assert_eq!(
        std::fs::read_link(&first).unwrap(),
        std::path::Path::new("new")
    );
    p.config.consumer_links[0].to = "other".into();
    p.config.consumer_links.push(ConsumerLinkRecord {
        path: second.clone(),
        from: "old".into(),
        to: "new".into(),
    });
    assert!(p.switch_consumers().is_err());
    assert_eq!(
        std::fs::read_link(second).unwrap(),
        std::path::Path::new("old")
    );
}

#[test]
fn docker_argv_and_inventory_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args");
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\nif [ \"$1\" = exec ] && [ \"$8\" = admin ]; then printf '%s' '{{\"intake_closed\":true,\"intake_gate\":null,\"release_switch_open\":false,\"open_claims\":[\"a\"],\"active_attempts\":[],\"unreconciled_git_operations\":[],\"merge_queue_entries\":[],\"closed_claims\":[],\"candidate_refs\":[],\"ship_refs\":[],\"git_refs\":[],\"min_retain_until_unix\":42}}'; fi\n", log.display());
    let mut p = port(dir.path(), &script);
    p.close_intake().unwrap();
    assert_eq!(p.facts().unwrap().open_claims, Some(1));
    assert_eq!(p.min_retain_until_unix().unwrap(), 42);
    assert!(p.expected_refs().unwrap().is_empty());
    assert!(p.closed_claims().unwrap().is_empty());
    assert!(p.expected_evidence().unwrap().is_empty());
    p.set_restart_no().unwrap();
    p.stop_container().unwrap();
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args
        .starts_with("exec\n--user\ncore\n-e\nTHALA_CONFIG=/config\nold\n/cli\nintake\nclose\n"));
    assert!(args.contains("update\n--restart=no\nold\n"));
    assert!(args.ends_with("stop\n--time\n12\nold\n"));
}

#[test]
fn docker_errors_and_unrecognized_output_are_not_success() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(dir.path(), "#!/bin/sh\nprintf 'unknown'\n");
    assert_eq!(p.container_running().unwrap(), None);
    assert_eq!(p.restart_policy().unwrap().as_deref(), Some("unknown"));
    assert!(p.facts().is_err());
    let mut p = port(
        dir.path(),
        "#!/bin/sh\nprintf 'permission denied' >&2\nexit 1\n",
    );
    assert!(p
        .remove_container()
        .unwrap_err()
        .contains("permission denied"));
    assert!(p
        .remove_volume("v")
        .unwrap_err()
        .contains("permission denied"));
    assert!(p.preserve(0).unwrap_err().contains("d1retire-b2c"));
}
