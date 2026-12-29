use super::handoff::{read_marker, verify_evidence};
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn evidence_and_marker_contract() {
    let dir = tempfile::tempdir().unwrap();
    let digest = format!("{:x}", Sha256::digest(b"evidence"));
    fs::write(dir.path().join("evidence"), b"evidence").unwrap();
    let entries: Vec<_> = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"]
        .iter().map(|condition| serde_json::json!({"condition":condition,"evidence_path":"evidence","sha256":digest,"registrant":"agent","recorded_at":"2026-01-01T00:00:00Z","artifact_sha256":"artifact"})).collect();
    let bytes =
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap();
    fs::write(dir.path().join("handoff-evidence.json"), &bytes).unwrap();
    assert_eq!(
        verify_evidence(dir.path(), "artifact")
            .unwrap()
            .evidence_manifest_sha256,
        format!("{:x}", Sha256::digest(&bytes))
    );
    assert!(verify_evidence(dir.path(), "wrong")
        .unwrap_err()
        .iter()
        .any(|e| e.condition == "X13"));
    assert!(read_marker(dir.path()).unwrap().is_none());
    fs::write(dir.path().join("handoff-marker.json"), b"broken").unwrap();
    assert!(read_marker(dir.path()).is_err());
}

#[cfg(unix)]
#[test]
fn evidence_reports_all_invalid_entries() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("ok"), b"ok").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("file"), b"ok").unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let digest = format!("{:x}", Sha256::digest(b"ok"));
    let entries = [
        ("X2", "missing", digest.as_str(), None::<&str>),
        ("X4", "/absolute", digest.as_str(), None),
        ("X5", "ok/../ok", digest.as_str(), None),
        ("X6", "link/file", digest.as_str(), None),
        ("X7", "ok", "wrong", None),
        ("X12", "ok", digest.as_str(), None),
        ("X13", "ok", digest.as_str(), None),
    ].into_iter().map(|(condition, path, hash, artifact)| serde_json::json!({"condition":condition,"evidence_path":path,"sha256":hash,"registrant":"agent","recorded_at":"time","artifact_sha256":artifact})).collect::<Vec<_>>();
    fs::write(
        dir.path().join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap(),
    )
    .unwrap();
    let errors = verify_evidence(dir.path(), "expected").unwrap_err();
    for condition in ["MVP", "X2", "X4", "X5", "X6", "X7", "X13"] {
        assert!(
            errors
                .iter()
                .any(|error| error.condition == condition && !error.reason.is_empty()),
            "{condition}: {errors:?}"
        );
    }
    assert!(!errors.iter().any(|error| error.condition == "X12"));
}

#[test]
fn marker_validates_schema_and_digest_presence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("handoff-marker.json");
    let mut marker = serde_json::json!({"schema_version":1,"written_at":"2026-01-01T00:00:00Z","installer_run_label":"run","db_identity":"db","thala_version":"1","image_digest":null,"binary_digest":"a".repeat(64),"evidence_manifest_sha256":"b".repeat(64)});
    fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(read_marker(dir.path()).unwrap().is_some());
    for (field, value) in [
        ("written_at", "invalid"),
        ("written_at", "2026-02-30T00:00:00Z"),
        ("binary_digest", ""),
        ("binary_digest", "garbage"),
        ("image_digest", "garbage"),
        ("evidence_manifest_sha256", "digest"),
    ] {
        let mut invalid = marker.clone();
        invalid[field] = value.into();
        fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(read_marker(dir.path()).is_err(), "{field}: {value}");
    }
    marker["binary_digest"] = serde_json::Value::Null;
    fs::write(&path, serde_json::to_vec(&marker).unwrap()).unwrap();
    assert!(read_marker(dir.path()).is_err());
    marker["unexpected"] = true.into();
    assert!(serde_json::from_value::<super::handoff::HandoffMarkerRecord>(marker).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn handoff_cli_read_only() {
    if let Ok(root) = fs::read_to_string("handoff-test-root") {
        let root = std::path::PathBuf::from(root);
        let state = root.join(".local/state/thala-installer/test");
        let args = vec![
            "thala-installer".into(),
            "handoff".into(),
            "--config".into(),
            root.join("config.json").into_os_string(),
        ];
        let environment = [(
            "THALA_INSTALLER_STATE".into(),
            state.to_string_lossy().into_owned(),
        )]
        .into_iter()
        .collect();
        std::process::exit(i32::from(super::host::run_cli(args, environment, root)));
    }
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join(".local/state/thala-installer/test");
    fs::create_dir_all(&state).unwrap();
    let config = serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]}, "readback_samples":1,
        "instance":"test", "systemctl":"/synthetic/systemctl", "copy_roots":[],
        "adapter":{"home":dir.path(), "disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[],"migrated_since_unix":0,"cortex_command_marker":"cortex"},"probes":{},"authority_roots":[],"absent_roots":[],"inventory":{"schema_version":1},"identities":{},"git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]},"restart_period_secs":1}
    });
    fs::write(
        dir.path().join("config.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.path().join("handoff-test-root"),
        dir.path().to_str().unwrap(),
    )
    .unwrap();
    let marker_path = state.join("handoff-marker.json");
    let marker = serde_json::json!({"schema_version":1,"written_at":"2026-01-01T00:00:00Z","installer_run_label":"run","db_identity":"db","thala_version":"1","image_digest":null,"binary_digest":"a".repeat(64),"evidence_manifest_sha256":"b".repeat(64)});
    let mut invalid_time = marker.clone();
    invalid_time["written_at"] = "invalid".into();
    let mut invalid_digest = marker.clone();
    invalid_digest["binary_digest"] = "".into();
    for (content, expected) in [
        (None, 0),
        (Some(serde_json::to_vec(&marker).unwrap()), 0),
        (Some(b"broken".to_vec()), 1),
        (Some(serde_json::to_vec(&invalid_time).unwrap()), 1),
        (Some(serde_json::to_vec(&invalid_digest).unwrap()), 1),
    ] {
        if let Some(content) = content {
            fs::write(&marker_path, content).unwrap();
        }
        let before = fs::read_dir(&state)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (e.file_name(), fs::read(e.path()).unwrap())
            })
            .collect::<Vec<_>>();
        let output = std::process::Command::new(fs::read_link("/proc/self/exe").unwrap())
            .args([
                "--exact",
                "installer::handoff_tests::handoff_cli_read_only",
                "--nocapture",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        if expected == 0 {
            let json = stdout.lines().find(|line| line.starts_with('{')).unwrap();
            let result: serde_json::Value = serde_json::from_str(json).unwrap();
            assert_eq!(result["present"], marker_path.exists());
            if marker_path.exists() {
                assert_eq!(result["marker"], marker);
            } else {
                assert!(result["marker"].is_null());
            }
        } else {
            assert!(!output.stderr.is_empty());
        }
        let after = fs::read_dir(&state)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (e.file_name(), fs::read(e.path()).unwrap())
            })
            .collect::<Vec<_>>();
        assert_eq!(before, after);
    }
    fs::remove_file(&marker_path).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(&marker_path)
        .status()
        .unwrap()
        .success());
    let output = std::process::Command::new("timeout")
        .arg("3")
        .arg(fs::read_link("/proc/self/exe").unwrap())
        .args([
            "--exact",
            "installer::handoff_tests::handoff_cli_read_only",
            "--nocapture",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!output.stderr.is_empty());
    assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    #[cfg(unix)]
    {
        fs::remove_file(&marker_path).unwrap();
        std::os::unix::fs::symlink("missing-marker", &marker_path).unwrap();
        let before = fs::read_link(&marker_path).unwrap();
        let output = std::process::Command::new(fs::read_link("/proc/self/exe").unwrap())
            .args([
                "--exact",
                "installer::handoff_tests::handoff_cli_read_only",
                "--nocapture",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(!output.stderr.is_empty());
        assert_eq!(fs::read_link(&marker_path).unwrap(), before);
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn evidence_rejects_symlinked_state_and_ancestor() {
    let root = tempfile::tempdir().unwrap();
    let actual = root.path().join("actual");
    fs::create_dir_all(actual.join("state")).unwrap();
    let state = actual.join("state");
    fs::write(state.join("evidence"), b"evidence").unwrap();
    let digest = format!("{:x}", Sha256::digest(b"evidence"));
    let entries: Vec<_> = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"]
        .iter().map(|condition| serde_json::json!({"condition":condition,"evidence_path":"evidence","sha256":digest,"registrant":"agent","recorded_at":"time","artifact_sha256":"artifact"})).collect();
    fs::write(
        state.join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap(),
    )
    .unwrap();
    let state_link = root.path().join("state-link");
    let ancestor_link = root.path().join("ancestor-link");
    std::os::unix::fs::symlink(&state, &state_link).unwrap();
    std::os::unix::fs::symlink(&actual, &ancestor_link).unwrap();
    for path in [state_link, ancestor_link.join("state")] {
        let errors = verify_evidence(&path, "artifact").unwrap_err();
        assert!(errors
            .iter()
            .any(|error| error.condition == "manifest" && !error.reason.is_empty()));
    }
}

#[test]
fn every_x13_entry_requires_matching_artifact() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("evidence"), b"evidence").unwrap();
    let digest = format!("{:x}", Sha256::digest(b"evidence"));
    let mut entries: Vec<_> = ["MVP", "X2", "X4", "X5", "X6", "X7", "X12", "X13"]
        .iter()
        .map(|condition| serde_json::json!({"condition":condition,"evidence_path":"evidence","sha256":digest,"registrant":"agent","recorded_at":"2026-01-01T00:00:00Z","artifact_sha256":"expected"}))
        .collect();
    entries.push(serde_json::json!({"condition":"X13","evidence_path":"evidence","sha256":digest,"registrant":"agent","recorded_at":"2026-01-01T00:00:00Z","artifact_sha256":"wrong"}));
    fs::write(
        dir.path().join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap(),
    )
    .unwrap();
    assert!(verify_evidence(dir.path(), "expected")
        .unwrap_err()
        .iter()
        .any(|error| error.condition == "X13"));
}

#[cfg(unix)]
#[test]
fn evidence_rejects_fifo_and_collects_other_errors() {
    let dir = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(dir.path().join("fifo"))
        .status()
        .unwrap()
        .success());
    let entries = ["X2", "X4"].map(|condition| serde_json::json!({"condition":condition,"evidence_path":if condition == "X2" { "fifo" } else { "missing" },"sha256":"invalid","registrant":"agent","recorded_at":"time"}));
    fs::write(
        dir.path().join("handoff-evidence.json"),
        serde_json::to_vec(&serde_json::json!({"schema_version":1,"entries":entries})).unwrap(),
    )
    .unwrap();
    let errors = verify_evidence(dir.path(), "artifact").unwrap_err();
    for condition in ["X2", "X4", "MVP"] {
        assert!(errors
            .iter()
            .any(|error| error.condition == condition && !error.reason.is_empty()));
    }
    fs::remove_file(dir.path().join("handoff-evidence.json")).unwrap();
    assert!(std::process::Command::new("mkfifo")
        .arg(dir.path().join("handoff-evidence.json"))
        .status()
        .unwrap()
        .success());
    assert!(verify_evidence(dir.path(), "artifact")
        .unwrap_err()
        .iter()
        .any(|error| error.condition == "manifest"));
}

#[test]
fn evidence_rejects_unknown_record_and_entry_fields() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("handoff-evidence.json");
    let entry = serde_json::json!({"condition":"MVP","evidence_path":"evidence","sha256":"digest","registrant":"agent","recorded_at":"time"});
    for record in [
        serde_json::json!({"schema_version":1,"entries":[entry.clone()],"unexpected":true}),
        serde_json::json!({"schema_version":1,"entries":[{"condition":"MVP","evidence_path":"evidence","sha256":"digest","registrant":"agent","recorded_at":"time","unexpected":true}]}),
    ] {
        fs::write(&manifest, serde_json::to_vec(&record).unwrap()).unwrap();
        let errors = verify_evidence(dir.path(), "artifact").unwrap_err();
        assert!(errors.iter().any(|error| error.condition == "manifest"));
    }
}

#[test]
fn handoff_digest_and_count_cover_complete_binary_files() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("handoff-marker.json");
    let marker = || super::handoff::marker_file_sha256(state.path());
    assert_eq!(marker().unwrap(), None);
    for len in [0, 1, 8_191, 8_192, 8_193, 131_075] {
        let bytes = (0..len).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        fs::write(&path, &bytes).unwrap();
        let expected = format!("{:x}", Sha256::digest(&bytes));
        assert_eq!(marker().unwrap().as_ref(), Some(&expected));
        assert_eq!(
            super::host::file_sha256(fs::File::open(&path).unwrap()).unwrap(),
            (expected, bytes.len() as u64)
        );
    }
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(marker().unwrap_err(), "不是一般檔案");
    fs::remove_dir(&path).unwrap();
    std::os::unix::fs::symlink("missing", path).unwrap();
    assert_eq!(marker().unwrap_err(), "marker 不可為 symlink");
}
