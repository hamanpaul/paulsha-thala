use super::cortex::PostInstallExpectationRecord;
use super::post_install::judge_post_install;
use super::test_exec::write_executable_without_write_fd;
use crate::cli_m4::post_install_facts::*;

fn expected() -> PostInstallExpectationRecord {
    PostInstallExpectationRecord {
        target_branch: "synthetic-target".into(),
        integration_gate_revision: 11,
        gate_timeout_secs: 4321,
        agent_parallelism: 5,
    }
}

fn facts() -> PostInstallFactsRecord {
    PostInstallFactsRecord {
        integration_gate: IntegrationGateRecord {
            target_branch: "synthetic-target".into(),
            commit: "c0ffee".into(),
            id: "integration".into(),
            revision: 11,
            ship_required: true,
        },
        gate_timeout_secs: 4321,
        agent_parallelism: AgentParallelismRecord {
            cargo_build_jobs: 5,
            rust_test_threads: 5,
        },
        object_store: ObjectStoreRecord {
            rule: "owner_write_only".into(),
            checked: 3,
            violation_count: 0,
            violations: vec![],
        },
    }
}

#[test]
fn all_match_passes() {
    assert!(judge_post_install(&expected(), &facts()).is_empty());
}

#[test]
fn each_mismatch_is_listed_alone() {
    type Mutate = fn(&mut PostInstallFactsRecord);
    let cases: [(&str, Mutate, &str); 8] = [
        (
            "target_branch",
            |f| f.integration_gate.target_branch = "other".into(),
            "預期 synthetic-target，實測 other",
        ),
        (
            "id",
            |f| f.integration_gate.id = "unit".into(),
            "預期 integration，實測 unit",
        ),
        (
            "revision",
            |f| f.integration_gate.revision = 12,
            "預期 11，實測 12",
        ),
        (
            "ship_required",
            |f| f.integration_gate.ship_required = false,
            "預期 true，實測 false",
        ),
        (
            "gate_timeout_secs",
            |f| f.gate_timeout_secs = 99,
            "預期 4321，實測 99",
        ),
        (
            "cargo_build_jobs",
            |f| f.agent_parallelism.cargo_build_jobs = 2,
            "預期 5，實測 2",
        ),
        (
            "rust_test_threads",
            |f| f.agent_parallelism.rust_test_threads = 3,
            "預期 5，實測 3",
        ),
        (
            "violation_count",
            |f| {
                f.object_store.violation_count = 1;
                f.object_store.violations = vec![ObjectViolationRecord {
                    path: "obj/aa".into(),
                    reason: "mode".into(),
                }];
            },
            "預期 0，實測 1",
        ),
    ];
    for (name, mutate, text) in cases {
        let mut f = facts();
        mutate(&mut f);
        let out = judge_post_install(&expected(), &f);
        assert_eq!(out.len(), 1, "{name}: {out:?}");
        assert!(
            out[0].contains(name) && out[0].contains(text),
            "{name}: {out:?}"
        );
    }
}

#[test]
fn violations_list_paths_and_reasons_and_multiple_mismatches_all_listed() {
    let mut f = facts();
    f.gate_timeout_secs = 1;
    f.integration_gate.revision = 1;
    f.object_store.violation_count = 9;
    f.object_store.violations = (0..9)
        .map(|i| ObjectViolationRecord {
            path: format!("obj/{i}"),
            reason: "mode".into(),
        })
        .collect();
    let out = judge_post_install(&expected(), &f);
    assert_eq!(out.len(), 3, "{out:?}");
    let last = out.last().unwrap();
    assert!(
        last.contains("obj/0（mode）") && last.contains("obj/4（mode）") && !last.contains("obj/5")
    );
}

fn draft_json(post_install: Option<serde_json::Value>) -> serde_json::Value {
    let mut config = serde_json::json!({
        "retire": {"docker":"/synthetic/docker", "git":"/synthetic/git", "backup_dir":"backup", "container":"old", "volumes":["old"], "exec_user":"core", "daemon_config":"config", "thala_cli":"thala", "core_bin":"core", "repo_dir":"repo", "preserve_dir":"/synthetic/preserve", "stop_timeout_secs":1, "consumer_links":[]},
        "readback_samples":1, "instance":"test", "systemctl":"/synthetic/systemctl", "copy_roots":[],
        "adapter": {"home":"/synthetic-home", "disable_inventory":{"schema_version":1,"entries":[],"protected_paths":[],"content_checks":[],"legacy_command_fragments":[],"migrated_since_unix":0,"cortex_command_marker":"cortex"}, "probes":{}, "authority_roots":[], "absent_roots":[], "inventory":{"schema_version":1,"entries":[]}, "identities":{}, "git":{"schema_version":1,"refs":[],"worktrees":[],"clones":[]}, "restart_period_secs":1}
    });
    if let Some(value) = post_install {
        config["post_install"] = value;
    }
    config
}

fn load(
    value: &serde_json::Value,
) -> Result<super::cortex::CortexInstallConfigRecord, serde_json::Error> {
    serde_json::from_value(value.clone())
}

#[test]
fn config_loads_without_post_install_and_omits_it_when_serialized() {
    let config = load(&draft_json(None)).unwrap();
    assert!(config.post_install.is_none());
    assert!(serde_json::to_value(&config)
        .unwrap()
        .get("post_install")
        .is_none());
}

#[test]
fn config_loads_post_install_fields_and_rejects_unknown() {
    let post = serde_json::json!({
        "target_branch": "synthetic-target", "integration_gate_revision": 3,
        "gate_timeout_secs": 600, "agent_parallelism": 4
    });
    let config = load(&draft_json(Some(post.clone()))).unwrap();
    assert_eq!(config.post_install, Some(expected_from(&post)));
    let mut extra = post;
    extra["extra"] = serde_json::json!(1);
    assert!(load(&draft_json(Some(extra))).is_err());
}

fn expected_from(value: &serde_json::Value) -> PostInstallExpectationRecord {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
fn validate_lists_every_error_together() {
    let bad = PostInstallExpectationRecord {
        target_branch: "  ".into(),
        integration_gate_revision: 0,
        gate_timeout_secs: 0,
        agent_parallelism: 0,
    };
    assert_eq!(bad.validate().unwrap_err().len(), 4);
    let dash = PostInstallExpectationRecord {
        target_branch: "-x".into(),
        ..expected()
    };
    let errors = dash.validate().unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("-"));
    assert!(expected().validate().is_ok());
}

#[test]
fn freeze_keeps_post_install_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let post = serde_json::json!({
        "target_branch": "synthetic-target", "integration_gate_revision": 3,
        "gate_timeout_secs": 600, "agent_parallelism": 4
    });
    let draft = dir.path().join("draft.json");
    let out = dir.path().join("out.json");
    std::fs::write(
        &draft,
        serde_json::to_vec(&draft_json(Some(post.clone()))).unwrap(),
    )
    .unwrap();
    super::cortex_freeze::freeze(&draft, &out, Some(std::ffi::OsStr::new("/usr/bin:/bin")))
        .unwrap();
    let frozen: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(frozen["post_install"], post);
}

mod port {
    use super::*;
    use crate::installer::direct_target::DirectTarget;
    use crate::installer::InstallTargetPort;

    struct Bare;
    impl InstallTargetPort for Bare {
        fn install(
            &self,
            _: &super::super::InstallProgressRecord,
        ) -> Result<thala_domain::release::VolumeSetKey, super::super::InstallerError> {
            unreachable!()
        }
        fn seed_repo(&self) -> Result<(), super::super::InstallerError> {
            unreachable!()
        }
        fn initialize_clean_state(&self) -> Result<(), super::super::InstallerError> {
            unreachable!()
        }
        fn doctor_clean(&self) -> Result<bool, super::super::InstallerError> {
            unreachable!()
        }
        fn health(&self) -> Result<bool, super::super::InstallerError> {
            unreachable!()
        }
        fn submit_smoke(
            &self,
            _: &super::super::InstallProgressRecord,
        ) -> Result<(), super::super::InstallerError> {
            unreachable!()
        }
        fn smoke_done(
            &self,
            _: &super::super::InstallProgressRecord,
        ) -> Result<bool, super::super::InstallerError> {
            unreachable!()
        }
        fn enable_intake(&self) -> Result<(), super::super::InstallerError> {
            unreachable!()
        }
    }

    #[test]
    fn default_methods_report_unsupported() {
        for message in [
            Bare.post_install_facts("b").unwrap_err().to_string(),
            Bare.runtime_instance_id().unwrap_err().to_string(),
            Bare.restart().unwrap_err().to_string(),
        ] {
            assert!(message.contains("不支援安裝後驗證"), "{message}");
        }
    }

    fn target(root: &std::path::Path, script: &str) -> DirectTarget {
        let mut env = crate::installer::direct_target_tests::fixture(root);
        let ctl = root.join("fake-ctl");
        write_executable_without_write_fd(&ctl, script);
        env.insert("THALA_CTL".into(), ctl.display().to_string());
        DirectTarget::from_environment(root, &env).unwrap()
    }

    const FACTS: &str = r#"{"integration_gate":{"target_branch":"b","commit":"c","id":"integration","revision":2,"ship_required":true},"gate_timeout_secs":9,"agent_parallelism":{"cargo_build_jobs":1,"rust_test_threads":1},"object_store":{"rule":"owner_write_only","checked":1,"violation_count":0,"violations":[]}}"#;

    #[test]
    fn facts_use_expected_arguments_and_skip_prefix_text() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args.log");
        let script = format!(
            "#!/bin/sh\necho \"$*\" > {}\necho 'notice line'\necho '{FACTS}'\n",
            log.display()
        );
        let facts = target(dir.path(), &script)
            .post_install_facts("my-branch")
            .unwrap();
        assert_eq!(facts.integration_gate.revision, 2);
        let args = std::fs::read_to_string(&log).unwrap();
        assert!(
            args.contains("exec admin post-install-facts --target-branch my-branch"),
            "{args}"
        );
    }

    #[test]
    fn facts_fail_on_command_failure_and_bad_json() {
        let a = tempfile::tempdir().unwrap();
        assert!(target(a.path(), "#!/bin/sh\nexit 3\n")
            .post_install_facts("b")
            .is_err());
        let b = tempfile::tempdir().unwrap();
        assert!(target(b.path(), "#!/bin/sh\necho '{\"x\":1}'\n")
            .post_install_facts("b")
            .is_err());
    }

    #[test]
    fn runtime_instance_id_parses_and_rejects_missing_or_empty() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args.log");
        let script = format!("#!/bin/sh\necho \"$*\" > {}\necho 'prefix'\necho '{{\"runtime_instance_id\":\"inst-1\"}}'\n", log.display());
        assert_eq!(
            target(dir.path(), &script).runtime_instance_id().unwrap(),
            "inst-1"
        );
        assert!(std::fs::read_to_string(&log)
            .unwrap()
            .contains("exec status --runtime"));
        for body in [
            "echo '{}'",
            "echo '{\"runtime_instance_id\":\"\"}'",
            "exit 1",
        ] {
            let d = tempfile::tempdir().unwrap();
            assert!(
                target(d.path(), &format!("#!/bin/sh\n{body}\n"))
                    .runtime_instance_id()
                    .is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn restart_runs_restart_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("args.log");
        let script = format!("#!/bin/sh\necho \"$*\" > {}\n", log.display());
        target(dir.path(), &script).restart().unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "restart");
        let d = tempfile::tempdir().unwrap();
        assert!(target(d.path(), "#!/bin/sh\nexit 1\n").restart().is_err());
    }
}
