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
    if docker.exists() {
        super::test_exec::rewrite_executable_without_write_fd(&docker, script);
    } else {
        super::test_exec::write_executable_without_write_fd(&docker, script);
    }
    DockerRetireHostPort {
        environment: std::collections::BTreeMap::new(),
        inventory_cache: None,
        bundle_cache: None,
        config: RetireConfigRecord {
            docker,
            git: "/usr/bin/git".into(),
            backup_dir: "/state/backups".into(),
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
    assert!(p.preserve(0).unwrap_err().contains("permission denied"));
}

#[test]
fn scenario_inventory_and_all_docker_arguments() {
    use super::retire::*;
    let dir = tempfile::tempdir().unwrap();
    let scenario = dir.path().join("scenario");
    let log = dir.path().join("log");
    let inventory = serde_json::json!({
        "intake_closed":true,"intake_gate":null,"release_switch_open":false,
        "open_claims":["a","b"],
        "active_attempts":[{"job_id":"j","attempt":1,"claim_id":"a","state":"ready"}],
        "unreconciled_git_operations":[{"operation_id":"o","kind":"k","claim_id":"a"}],
        "merge_queue_entries":[{"repo":"r","target_branch":"main","claim_id":"a","ready_seq":1}],
        "closed_claims":[{"claim_id":"c","closure_kind":"done","ship_ref":"refs/s","merge_commit":null,"evidence_count":1}],
        "candidate_refs":[{"ref_name":"refs/z","claim_id":"c","candidate_id":"x","retain_until_unix":42,"live":true},{"ref_name":"refs/dead","claim_id":"c","candidate_id":"y","retain_until_unix":null,"live":false}],
        "ship_refs":[{"ref_name":"refs/s","claim_id":"c","ship_candidate_id":"s","live":true}],
        "git_refs":[{"ref_name":"refs/z","oid":"zid"},{"ref_name":"refs/s","oid":"sid"}],"min_retain_until_unix":42
    });
    std::fs::write(&scenario, inventory.to_string()).unwrap();
    let script = format!("#!/bin/sh\nprintf '%s\\n' '---' \"$@\" >> '{}'\n/usr/bin/env | /usr/bin/cut -d= -f1 | /usr/bin/sort >> '{}'\nif [ \"$1\" = exec ] && [ \"$8\" = admin ]; then /bin/cat '{}'; elif [ \"$1\" = inspect ]; then if [ \"$5\" = '{{{{.State.Running}}}}' ]; then printf false; else printf no; fi; elif [ \"$1\" = volume ] && [ \"$2\" = ls ]; then printf 'v1\\nv2\\n'; fi\n", log.display(), dir.path().join("env").display(), scenario.display());
    let mut p = port(dir.path(), &script);
    p.close_intake().unwrap();
    assert_eq!(
        p.facts().unwrap(),
        RetireFactsRecord {
            intake_closed: Some(true),
            open_claims: Some(2),
            active_attempts: Some(1),
            unreconciled_git_operations: Some(1),
            merge_queue_entries: Some(1)
        }
    );
    assert_eq!(
        p.expected_refs().unwrap(),
        vec![
            PreservedRefRecord {
                ref_name: "refs/s".into(),
                oid: "sid".into()
            },
            PreservedRefRecord {
                ref_name: "refs/z".into(),
                oid: "zid".into()
            }
        ]
    );
    assert_eq!(
        p.closed_claims().unwrap(),
        vec![ReadbackCandidateRecord {
            claim_id: "c".into(),
            ship_ref: Some("refs/s".into())
        }]
    );
    assert_eq!(p.min_retain_until_unix().unwrap(), 42);
    assert!(p.expected_evidence().unwrap().is_empty());
    p.set_restart_no().unwrap();
    p.stop_container().unwrap();
    assert_eq!(p.container_running().unwrap(), Some(false));
    assert_eq!(p.restart_policy().unwrap().as_deref(), Some("no"));
    p.remove_container().unwrap();
    assert_eq!(p.existing_volumes().unwrap(), vec!["v1", "v2"]);
    p.remove_volume("v1").unwrap();
    let inv =
        "---\nexec\n--user\ncore\n-e\nTHALA_CONFIG=/config\nold\n/cli\nadmin\nretire-inventory\n";
    let expected = format!("---\nexec\n--user\ncore\n-e\nTHALA_CONFIG=/config\nold\n/cli\nintake\nclose\n{}---\nupdate\n--restart=no\nold\n---\nstop\n--time\n12\nold\n---\ninspect\n--type\ncontainer\n--format\n{{{{.State.Running}}}}\nold\n---\ninspect\n--type\ncontainer\n--format\n{{{{.HostConfig.RestartPolicy.Name}}}}\nold\n---\nrm\nold\n---\nvolume\nls\n--format\n{{{{.Name}}}}\n---\nvolume\nrm\nv1\n", inv.repeat(4));
    assert_eq!(std::fs::read_to_string(&log).unwrap(), expected);
    let env = std::fs::read_to_string(dir.path().join("env")).unwrap();
    for name in env.lines() {
        assert!(
            [
                "PATH",
                "HOME",
                "DOCKER_HOST",
                "DOCKER_CONTEXT",
                "DOCKER_CONFIG",
                "PWD"
            ]
            .contains(&name),
            "unexpected env: {name}"
        );
    }
    let mut missing = inventory.clone();
    missing["git_refs"] = serde_json::json!([]);
    std::fs::write(&scenario, missing.to_string()).unwrap();
    assert!(p.expected_refs().unwrap_err().contains("缺少 git ref"));
    let mut without_minimum = inventory.clone();
    without_minimum["min_retain_until_unix"] = serde_json::Value::Null;
    std::fs::write(&scenario, without_minimum.to_string()).unwrap();
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    };
    let before = now();
    let minimum = p.min_retain_until_unix().unwrap();
    assert!((before..=now()).contains(&minimum));
    std::fs::write(&scenario, "invalid").unwrap();
    assert!(p.facts().unwrap_err().contains("inventory 格式錯誤"));
}

#[test]
fn consumer_errors_stop_before_next_link_and_readback_is_unavailable() {
    use super::retire::*;
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(dir.path(), "#!/bin/sh\nexit 99\n");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    symlink("old", &second).unwrap();
    p.config.consumer_links = vec![
        ConsumerLinkRecord {
            path: first.clone(),
            from: "old".into(),
            to: "new".into(),
        },
        ConsumerLinkRecord {
            path: second.clone(),
            from: "old".into(),
            to: "new".into(),
        },
    ];
    assert!(p.switch_consumers().is_err());
    assert_eq!(
        std::fs::read_link(&second).unwrap(),
        std::path::Path::new("old")
    );
    std::fs::write(&first, "regular").unwrap();
    assert!(p.switch_consumers().is_err());
    assert_eq!(
        std::fs::read_link(&second).unwrap(),
        std::path::Path::new("old")
    );
    let f = PreservedFileRecord {
        path: "x".into(),
        sha256: "a".repeat(64),
        bytes: 1,
    };
    let manifest = PreservationManifestRecord {
        db_backup: f.clone(),
        git_bundle: f.clone(),
        container_config: f,
        bundle_refs: vec![],
        evidence_files: vec![],
        retain_until_unix: 0,
    };
    let candidate = ReadbackCandidateRecord {
        claim_id: "c".into(),
        ship_ref: None,
    };
    assert!(p.preserve(0).is_err());
    assert!(p.readback(&candidate, &manifest).is_err());
    let mut p = port(dir.path(), "#!/bin/sh\nexit 0\n");
    assert_eq!(p.restart_policy().unwrap(), None);
}

#[test]
fn irreversible_removes_only_fixed_existing_volumes_and_resumes_missing_container() {
    use super::retire::*;
    use super::retire_exec::*;
    for missing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log");
        let scenario = dir.path().join("missing");
        if missing {
            std::fs::write(&scenario, "yes").unwrap();
        }
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ -f '{}' ] && {{ [ \"$1\" = inspect ] || [ \"$1\" = rm ]; }}; then printf 'No such container' >&2; exit 1; fi\nif [ \"$1\" = inspect ]; then if [ \"$5\" = '{{{{.State.Running}}}}' ]; then printf false; else printf no; fi; elif [ \"$1\" = volume ] && [ \"$2\" = ls ]; then printf 'fixed\\nextra\\n'; fi\n", log.display(), scenario.display());
        let mut p = port(dir.path(), &script);
        let mut j = RetireMemoryJournalRecord::default();
        let file = |path| serde_json::json!({"path":path,"sha256":"a".repeat(64),"bytes":1});
        let saved = serde_json::json!({"manifest":{"db_backup":file("db"),"git_bundle":file("bundle"),"container_config":file("config"),"bundle_refs":[],"evidence_files":[],"retain_until_unix":10},"expected_refs":[],"expected_evidence":[],"min_retain_until_unix":10,"closed_claims":[],"samples":[]});
        for step in [
            "close_writes",
            "confirm_zeros",
            "preserve",
            "readback",
            "disable_restart",
            "stop_container",
            "confirm_stopped",
            "switch_consumers",
        ] {
            j.record_intent(step).unwrap();
            let value = match step {
                "preserve" => saved.clone(),
                "readback" => serde_json::json!({"samples":[],"results":[]}),
                _ => serde_json::Value::Null,
            };
            j.record_result(step, value).unwrap();
        }
        if missing {
            j.record_intent("remove_container").unwrap();
        }
        let fixed = vec!["fixed".to_string(), "absent".to_string()];
        assert_eq!(
            retire_irreversible(
                &mut p,
                &mut j,
                &retire_plan("old", &fixed).unwrap(),
                &fixed,
                true
            )
            .unwrap(),
            vec!["fixed"]
        );
        assert_eq!(std::fs::read_to_string(log).unwrap(), "inspect --type container --format {{.State.Running}} old\ninspect --type container --format {{.HostConfig.RestartPolicy.Name}} old\nrm old\nvolume ls --format {{.Name}}\nvolume rm fixed\n");
    }
}

#[test]
fn docker_environment_is_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("environment");
    let script = format!("#!/usr/bin/python3\nimport os\nwith open({:?}, 'w') as f:\n for k in sorted(os.environ):\n  f.write(k + '=' + os.environ[k] + '\\n')\n", output.to_str().unwrap());
    let mut p = port(dir.path(), &script);
    p.environment = [
        ("PATH", "/synthetic/bin"),
        ("HOME", "/synthetic/home"),
        ("DOCKER_HOST", "synthetic-host"),
        ("DOCKER_CONTEXT", "synthetic-context"),
        ("DOCKER_CONFIG", "/synthetic/config"),
        ("UNRELATED_SECRET", "synthetic-value"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect();
    p.close_intake().unwrap();
    assert_eq!(std::fs::read_to_string(output).unwrap(), "DOCKER_CONFIG=/synthetic/config\nDOCKER_CONTEXT=synthetic-context\nDOCKER_HOST=synthetic-host\nHOME=/synthetic/home\nLC_CTYPE=C.UTF-8\nPATH=/synthetic/bin\n");
}

#[test]
fn inspect_selects_container_type() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("inspect-args");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nprintf false\n",
        log.display()
    );
    let mut p = port(dir.path(), &script);
    p.container_running().unwrap();
    p.restart_policy().unwrap();
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args
        .lines()
        .all(|line| line.starts_with("inspect --type container ")));
}

#[test]
fn config_accepts_backup_and_git_paths() {
    let dir = tempfile::tempdir().unwrap();
    let p = port(dir.path(), "#!/bin/sh\nexit 0\n");
    let mut value = serde_json::to_value(&p.config).unwrap();
    value["backup_dir"] = serde_json::json!("/state/backups");
    value["git"] = serde_json::json!("/usr/bin/git");
    let config: RetireConfigRecord = serde_json::from_value(value).unwrap();
    assert_eq!(
        serde_json::to_value(config).unwrap()["backup_dir"],
        "/state/backups"
    );
}

#[cfg(all(test, unix))]
#[test]
fn preserve_creates_distinct_private_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ]);
    let bundle = dir.path().join("fixture.bundle");
    git(&["bundle", "create", bundle.to_str().unwrap(), "--all"]);
    let db = dir.path().join("fixture.sqlite");
    drop(thala_store::connection::open_path(&db).unwrap());
    let log = dir.path().join("args");
    let script = format!("#!/bin/sh\nprintf '%s\\n' '---' >> '{}'\nprintf '%s\\n' \"$@\" >> '{}'\ncase \"$1\" in\n exec) if [ \"$3\" = core ] && [ \"$4\" = -e ]; then exit 0; else /bin/cat '{}'; fi;;\n cp) /bin/cp '{}' \"$3\";;\n inspect) printf '[]';;\n *) exit 1;;\nesac\n", log.display(), log.display(), bundle.display(), db.display());
    let mut p = port(dir.path(), &script);
    let first = p.preserve(42).unwrap();
    let before = std::fs::read(&first.db_backup.path).unwrap();
    let second = p.preserve(42).unwrap();
    assert_eq!(before, std::fs::read(&first.db_backup.path).unwrap());
    assert_ne!(first.db_backup.path, second.db_backup.path);
    let snapshot = std::path::Path::new(&first.db_backup.path)
        .parent()
        .unwrap();
    assert_eq!(
        std::fs::metadata(snapshot).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for name in [
        "state.sqlite",
        "repo.bundle",
        "container.json",
        "manifest.json",
    ] {
        assert_eq!(
            std::fs::metadata(snapshot.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    assert_eq!(first.retain_until_unix, 42);
    use sha2::{Digest, Sha256};
    for file in [&first.db_backup, &first.git_bundle, &first.container_config] {
        let data = std::fs::read(&file.path).unwrap();
        assert_eq!(file.bytes, data.len() as u64);
        assert_eq!(file.sha256, format!("{:x}", Sha256::digest(&data)));
    }
    let recorded: super::retire::PreservationManifestRecord =
        serde_json::from_slice(&std::fs::read(snapshot.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(recorded, first);
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&repo)
        .args(["bundle", "list-heads", bundle.to_str().unwrap()])
        .output()
        .unwrap();
    let mut refs: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, name)| name.starts_with("refs/"))
        .map(|(oid, name)| super::retire::PreservedRefRecord {
            ref_name: name.into(),
            oid: oid.into(),
        })
        .collect();
    refs.sort_by(|a, b| a.ref_name.cmp(&b.ref_name));
    assert_eq!(first.bundle_refs, refs);
    assert!(super::retire::judge_preservation(&first, &refs, &[], 42).passed);
    let name = snapshot.file_name().unwrap().to_str().unwrap();
    let backup = format!("/state/backups/{name}.sqlite");
    let args = std::fs::read_to_string(log).unwrap();
    assert!(args.contains(&format!("---\nexec\n--user\ncore\n-e\nTHALA_CONFIG=/config\nold\n/core\n--backup-to\n{backup}\n---\ncp\nold:{backup}\n{}\n", first.db_backup.path)));
    assert!(args.contains("---\nexec\n--user\ncore\nold\ngit\n-C\n/repo\nbundle\ncreate\n-\n--all\n---\ninspect\n--type\ncontainer\nold\n"));
    let script = format!("#!/bin/sh\nif [ \"$1\" = exec ]; then printf '%064d' 0; elif [ \"$1\" = cp ]; then /bin/cp '{}' \"$3\"; else exit 1; fi\n", db.display());
    super::test_exec::rewrite_executable_without_write_fd(&p.config.docker, &script);
    assert!(p.preserve(42).unwrap_err().contains("sha256"));
}

#[cfg(all(test, unix))]
#[test]
fn readback_verifies_saved_claim() {
    use super::retire::*;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state.sqlite");
    let conn = thala_store::connection::open_path(&db).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq,closure_kind,closure_json,closure_seq) VALUES ('c','c','repo','main','s',1,'w',1,1,'reject','{\"reason\":\"test\"}',2);").unwrap();
    conn.execute_batch("INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,created_seq) VALUES ('e','c','candidate','x','gate','g','j',1,'{}','{}','pass','{}',3);").unwrap();
    drop(conn);
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
        vec!["update-ref", "refs/thala/candidates/c/one", "HEAD"],
        vec!["update-ref", "refs/thala/ship/c/one", "HEAD"],
        vec!["bundle", "create", "../repo.bundle", "--all"],
    ] {
        assert!(std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let output = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(&repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let oid = String::from_utf8(output.stdout).unwrap().trim().to_string();
    let inventory = serde_json::json!({"intake_closed":true,"intake_gate":null,"release_switch_open":false,"open_claims":[],"active_attempts":[],"unreconciled_git_operations":[],"merge_queue_entries":[],"closed_claims":[{"claim_id":"c","closure_kind":"reject","ship_ref":"refs/thala/ship/c/one","merge_commit":oid,"evidence_count":1}],"candidate_refs":[],"ship_refs":[],"git_refs":[],"min_retain_until_unix":null}).to_string();
    let mut p = port(
        dir.path(),
        &format!("#!/bin/sh\nprintf '%s' '{}'\n", inventory),
    );
    let record = |path: &std::path::Path| {
        use sha2::{Digest, Sha256};
        let data = std::fs::read(path).unwrap();
        PreservedFileRecord {
            path: path.to_str().unwrap().into(),
            sha256: format!("{:x}", Sha256::digest(&data)),
            bytes: data.len() as u64,
        }
    };
    let manifest = PreservationManifestRecord {
        db_backup: record(&db),
        git_bundle: record(&dir.path().join("repo.bundle")),
        container_config: record(&db),
        bundle_refs: ["refs/thala/candidates/c/one", "refs/thala/ship/c/one"]
            .into_iter()
            .map(|name| PreservedRefRecord {
                ref_name: name.into(),
                oid: oid.clone(),
            })
            .collect(),
        evidence_files: vec![],
        retain_until_unix: 0,
    };
    let sample = ReadbackCandidateRecord {
        claim_id: "c".into(),
        ship_ref: Some("refs/thala/ship/c/one".into()),
    };
    let result = p.readback(&sample, &manifest).unwrap();
    assert!(result.evidence_ok && result.candidate_ok);
    p.inventory_cache.as_mut().unwrap().closed_claims[0].evidence_count = 2;
    assert!(!p.readback(&sample, &manifest).unwrap().evidence_ok);
    let mut missing_ship = sample.clone();
    missing_ship.ship_ref = Some("refs/thala/ship/c/missing".into());
    assert!(!p.readback(&missing_ship, &manifest).unwrap().candidate_ok);
    let mut missing_object = manifest.clone();
    missing_object.bundle_refs.push(PreservedRefRecord {
        ref_name: "refs/thala/candidates/c/missing".into(),
        oid: "0".repeat(40),
    });
    assert!(!p.readback(&sample, &missing_object).unwrap().candidate_ok);
    std::fs::write(&db, b"changed").unwrap();
    assert!(p.readback(&sample, &manifest).is_err());
    std::fs::write(dir.path().join("repo.bundle"), b"changed").unwrap();
    let mut invalid_bundle = manifest.clone();
    invalid_bundle.db_backup = record(&db);
    assert!(p.readback(&sample, &invalid_bundle).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn docker_saved_stdout_is_directed_to_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let p = port(
        dir.path(),
        "#!/bin/sh\n[ -f /proc/self/fd/1 ] || exit 7\nprintf '\\000\\377data'\n",
    );
    let path = dir.path().join("output");
    assert!(p.docker_to_file("test", &[], &path).unwrap().is_some());
    assert_eq!(std::fs::read(path).unwrap(), b"\0\xffdata");
}

#[cfg(all(test, unix))]
#[test]
fn docker_retirement_resumes_same_preservation_after_second_readback_failure() {
    use super::retire::retire_plan;
    use super::retire_exec::{
        retire_before_irreversible, RetireJournalPort, RetireMemoryJournalRecord,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("fixture.sqlite");
    let conn = thala_store::connection::open_path(&db).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq,closure_kind,closure_json,closure_seq) VALUES ('a','a','repo','main','s',1,'w',1,1,'reject','{\"reason\":\"test\"}',2),('b','b','repo','main','s',1,'w',1,3,'reject','{\"reason\":\"test\"}',4);").unwrap();
    drop(conn);
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "fixture",
    ]);
    let oid = git(&["rev-parse", "HEAD"]);
    git(&["update-ref", "refs/thala/candidates/a/one", "HEAD"]);
    git(&["update-ref", "refs/thala/candidates/b/one", "HEAD"]);
    let bundle = dir.path().join("fixture.bundle");
    git(&["bundle", "create", bundle.to_str().unwrap(), "--all"]);
    let inventory = serde_json::json!({"intake_closed":true,"intake_gate":null,"release_switch_open":false,"open_claims":[],"active_attempts":[],"unreconciled_git_operations":[],"merge_queue_entries":[],"closed_claims":[{"claim_id":"a","closure_kind":"reject","ship_ref":null,"merge_commit":null,"evidence_count":0},{"claim_id":"b","closure_kind":"reject","ship_ref":null,"merge_commit":null,"evidence_count":0}],"candidate_refs":[],"ship_refs":[],"git_refs":[],"min_retain_until_unix":42}).to_string();
    let inventory_file = dir.path().join("inventory");
    std::fs::write(&inventory_file, inventory).unwrap();
    let log = dir.path().join("log");
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n exec) if [ \"$8\" = admin ]; then /bin/cat '{}'; elif [ \"$8\" = --backup-to ] || [ \"$8\" = intake ]; then :; else /bin/cat '{}'; fi;;\n cp) /bin/cp '{}' \"$3\";;\n inspect) if [ \"$4\" = --format ]; then printf false; else printf '[]'; fi;;\n *) :;;\nesac\n", log.display(), inventory_file.display(), bundle.display(), db.display());
    let mut p = port(dir.path(), &script);
    let wrapper = dir.path().join("git");
    let counter = dir.path().join("counter");
    let script = format!("#!/bin/sh\nif [ \"$3\" = cat-file ]; then if [ -f '{}' ] && [ ! -f '{}.failed' ]; then /usr/bin/touch '{}.failed'; exit 1; fi; /usr/bin/touch '{}'; fi\nexec /usr/bin/git \"$@\"\n", counter.display(), counter.display(), counter.display(), counter.display());
    super::test_exec::write_executable_without_write_fd(&wrapper, &script);
    p.config.git = wrapper;
    let mut journal = RetireMemoryJournalRecord::default();
    let plan = retire_plan("old", &[]).unwrap();
    assert!(retire_before_irreversible(&mut p, &mut journal, &plan, "seed", 2).is_err());
    let saved = journal.result("preserve").unwrap().unwrap();
    assert_eq!(saved["samples"].as_array().unwrap().len(), 2);
    let before = std::fs::read_to_string(&log).unwrap();
    assert!(!before.lines().any(|s| s.starts_with("stop ")));
    retire_before_irreversible(&mut p, &mut journal, &plan, "different", 2).unwrap();
    assert_eq!(journal.result("preserve").unwrap().unwrap(), saved);
    assert_eq!(
        journal.result("readback").unwrap().unwrap()["samples"],
        saved["samples"]
    );
    for step in [
        "close_writes",
        "confirm_zeros",
        "preserve",
        "readback",
        "disable_restart",
        "stop_container",
        "confirm_stopped",
        "switch_consumers",
    ] {
        assert!(journal.completed(step).unwrap());
    }
    let after = std::fs::read_to_string(&log).unwrap();
    for needle in ["--backup-to", "cp old:", "bundle create"] {
        assert_eq!(before.matches(needle).count(), 1);
        assert_eq!(after.matches(needle).count(), 1);
    }
    assert_eq!(oid.len(), 40);
}

#[test]
fn restore_commands_and_consumer_links() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("args");
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n", log.display());
    let mut p = port(dir.path(), &script);
    for policy in [
        "no",
        "always",
        "unless-stopped",
        "on-failure",
        "on-failure:3",
    ] {
        p.restore_restart_policy(policy).unwrap();
    }
    let before = std::fs::read_to_string(&log).unwrap();
    for policy in ["", "on-failure:0", "on-failure:-1", "always ", "no;true"] {
        assert!(p.restore_restart_policy(policy).is_err());
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap(), before);
    p.start_container().unwrap();
    p.reopen_intake().unwrap();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        concat!(
            "update\n--restart=no\nold\n",
            "update\n--restart=always\nold\n",
            "update\n--restart=unless-stopped\nold\n",
            "update\n--restart=on-failure\nold\n",
            "update\n--restart=on-failure:3\nold\n",
            "start\nold\n",
            "exec\n--user\ncore\n-e\nTHALA_CONFIG=/config\nold\n/cli\nintake\nopen\n"
        )
    );
    let link = dir.path().join("link");
    symlink("new", &link).unwrap();
    p.config.consumer_links.push(ConsumerLinkRecord {
        path: link.clone(),
        from: "old".into(),
        to: "new".into(),
    });
    p.restore_consumers().unwrap();
    p.restore_consumers().unwrap();
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        std::path::Path::new("old")
    );
    std::fs::remove_file(&link).unwrap();
    symlink("other", &link).unwrap();
    assert!(p.restore_consumers().is_err());
}

#[test]
fn restore_docker_commands_reject_missing_container() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(
        dir.path(),
        "#!/bin/sh\nprintf 'No such container' >&2\nexit 1\n",
    );
    assert!(p.restore_restart_policy("always").is_err());
    assert!(p.start_container().is_err());
    assert!(p.reopen_intake().is_err());
}

#[test]
fn restore_consumers_rejects_missing_container_without_changing_links() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("link");
    symlink("new", &link).unwrap();
    let mut p = port(
        dir.path(),
        "#!/bin/sh\nprintf 'No such container' >&2\nexit 1\n",
    );
    p.config.consumer_links.push(ConsumerLinkRecord {
        path: link.clone(),
        from: "old".into(),
        to: "new".into(),
    });
    assert!(p.restore_consumers().is_err());
    assert_eq!(
        std::fs::read_link(link).unwrap(),
        std::path::Path::new("new")
    );
}

#[test]
fn restart_policy_keeps_retry_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = port(
        dir.path(),
        "#!/bin/sh\ncase \"$5\" in *MaximumRetryCount*) printf 7;; *) printf on-failure;; esac\n",
    );
    assert_eq!(p.restart_policy().unwrap().as_deref(), Some("on-failure:7"));
}
