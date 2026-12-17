#![cfg(unix)]

use std::path::Path;
use thala_daemon::config::DeploymentKind;
use thala_daemon::storage_fault::fault_path_for;

#[test]
fn local_and_container_fault_paths() {
    for value in [None, Some(""), Some("relative"), Some("/run/example")] {
        assert_eq!(
            fault_path_for(DeploymentKind::Container, value.map(AsRef::as_ref)),
            Some(Path::new("/run/thala/storage-fault.json").to_path_buf())
        );
    }
    assert_eq!(
        fault_path_for(DeploymentKind::Local, Some("/run/example".as_ref())),
        Some(Path::new("/run/example/storage-fault.json").to_path_buf())
    );
    for value in [None, Some(""), Some("relative")] {
        assert_eq!(
            fault_path_for(DeploymentKind::Local, value.map(AsRef::as_ref)),
            None
        );
    }
}
