//! M5 root 專用唯讀檢查（§9.1、F-AUD11）。

use crate::cli::CliError;
use crate::config::DaemonConfig;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum Command {
    /// 以當下有效租約 UID 檢查 daemon 產生的隔離路徑。
    UidProbe,
    #[command(about = "GC 讀回（尚未實作）", hide = true)]
    GcReadback(super::StubArgs),
}

impl Command {
    pub(super) fn run(&self, config: &DaemonConfig) -> Result<String, CliError> {
        match self {
            Self::UidProbe => {
                #[cfg(unix)]
                return uid_probe(config, crate::platform::unix::is_root());
                #[cfg(not(unix))]
                {
                    let _ = config;
                    Err(CliError::Rejected("uid-probe 需要容器內 root"))
                }
            }
            Self::GcReadback(_) => Err(CliError::Input(super::NOT_IMPLEMENTED)),
        }
    }
}

#[cfg(unix)]
fn uid_probe(config: &DaemonConfig, is_root: bool) -> Result<String, CliError> {
    if !is_root {
        return Err(CliError::Rejected("uid-probe 需要容器內 root"));
    }
    let connection = thala_store::connection::open_checked(
        std::path::Path::new(&config.paths.state_db),
        &crate::cli::current_schema_range(),
        false,
    )
    .map_err(|_| CliError::Store)?;
    probe_leases(&connection, config, crate::isolation_run::run_probe)
}

#[cfg(unix)]
fn probe_leases(
    connection: &rusqlite::Connection,
    config: &DaemonConfig,
    mut probe: impl FnMut(
        &crate::isolation_run::ProbeSpec,
    )
        -> Result<crate::probe_wire::ProbeOutput, crate::isolation_run::ProbeError>,
) -> Result<String, CliError> {
    use crate::isolation_run::{peer_targets, ProbeSpec};
    use crate::probe_wire::{PeerSpec, PeerSurface, ProbeInput};
    use std::path::Path;

    let leases =
        thala_store::facts::load_uid_leases(connection, false).map_err(|_| CliError::Store)?;
    if leases.is_empty() {
        return Err(CliError::Rejected("uid-probe 沒有有效租約可供檢查"));
    }
    let mut rows = Vec::new();
    let mut clean = true;
    for lease in leases {
        let mut peers =
            peer_targets(connection, config, &lease.job).map_err(|error| CliError::IoAt {
                stage: "uid-probe 路徑清單",
                detail: error.to_string(),
            })?;
        // M4 的 isolation 是共用隔離區（並非每租約目錄）；只採設定路徑，不另造磁碟佈局。
        let isolation = Path::new(&config.paths.isolation_root);
        peers.push(PeerSpec {
            path: isolation.to_string_lossy().into_owned(),
            exists_in_root_view: std::fs::symlink_metadata(isolation).is_ok(),
            surface: PeerSurface::Input,
        });
        peers.retain(|peer| peer.exists_in_root_view);
        let spec = ProbeSpec::for_lease(
            lease.uid,
            lease.gid,
            ProbeInput {
                peers,
                self_dirs: Vec::new(),
            },
        );
        let result = probe(&spec).map_err(|error| {
            eprintln!("uid-probe {}@{}：{error}", lease.job.job, lease.job.attempt);
            CliError::Rejected("uid-probe 結果不可採信")
        })?;
        clean &= result.attempts == result.denied
            && result.leaked.is_empty()
            && result.residue_found == 0;
        rows.push(
            serde_json::json!({
                "job": lease.job,
                "uid": lease.uid,
                "attempts": result.attempts,
                "denied": result.denied,
                "leaked": result.leaked,
                "residue_found": result.residue_found,
            })
            .to_string(),
        );
    }
    let output = rows.join("\n");
    if !clean {
        // CliError 的訊息必須是靜態字串；逐租約的固定 schema 先輸出，再回拒絕（3）。
        println!("{output}");
        return Err(CliError::Rejected("uid-probe 發現隔離異常"));
    }
    Ok(output)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::cli::CliError;
    use crate::config::{runtime_paths_from, DaemonConfig};
    use crate::isolation_run::{run_probe, ProbeError};
    use serde_json::{json, Value};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    fn config(root: &Path) -> DaemonConfig {
        let mut paths = runtime_paths_from(root, root);
        paths.attempt_objects_root = root.join("objects").display().to_string();
        serde_json::from_value(json!({
            "paths": paths, "repo_dir": root.join("repo"), "harness_tables": [],
            "persona_uids": {}, "core_uid": null, "same_uid_execution_enabled": false,
            "discovery_concurrency": 1, "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {}, "gate_timeout_secs": 60, "straggler_grace_secs": 0,
            "kill_grace_secs": 1, "retention_secs": 60, "tick_interval_ms": 10,
            "worktree_capacity": 4, "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh", "inherited_env": {}, "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap()
    }

    fn seed() -> rusqlite::Connection {
        let connection = thala_store::connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-1', 1, '{}', 'd-spec', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('wf-1', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id,
                                spec_version, workflow_identity, authorization_version, created_seq)
               VALUES ('claim-1', 'claim-1', 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 2);",
            )
            .unwrap();
        for (job, attempt, uid, released) in [
            ("job-a", 2, 39991, false),
            ("job-b", 1, 39992, false),
            ("job-c", 1, 39993, true),
        ] {
            connection
                .execute(
                    "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                     agent_model, shell, stage_contract_digest, input_manifest_digest,
                     input_manifest_json, skill_list_digest, reservation_id, generation, state,
                     is_current, terminal_collected, created_seq)
                 VALUES (?1, ?2, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                     'd-stage', 'd-manifest', '{}', 'd-skills', ?1, 0, 'launched', 1, 0, 3)",
                    rusqlite::params![job, attempt],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                     processes_cleared_seq, released_seq)
                 VALUES (?1, 'builder', ?2, ?2, ?1, ?3, 4, ?4, ?5)",
                    rusqlite::params![
                        job,
                        uid,
                        attempt,
                        released.then_some(8),
                        released.then_some(9)
                    ],
                )
                .unwrap();
        }
        connection
    }

    // F-AUD11：不能漏 active 租約、包含自己／已釋放租約或接收任意路徑。
    // 注入的只有執行方式；清單仍由真 store＋正式 helper 建立，並經 run_probe 的 stdin pipe。
    #[test]
    fn m5_aud11_uid_probe_uses_only_active_lease_paths_and_fixed_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let connection = seed();
        for path in [&config.paths.state_dir, &config.paths.isolation_root] {
            fs::create_dir_all(path).unwrap();
        }
        for (job, attempt) in [("job-a", 2), ("job-b", 1)] {
            let key = format!("{job}@{attempt}");
            for root in [
                &config.paths.job_home_root,
                &config.paths.skill_mount_root,
                &config.paths.attempt_objects_root,
            ] {
                fs::create_dir_all(Path::new(root).join(&key)).unwrap();
            }
            fs::create_dir_all(
                Path::new(&config.paths.worktree_root)
                    .join("claim-1")
                    .join(job)
                    .join(attempt.to_string()),
            )
            .unwrap();
        }
        let capture = tmp.path().join("stdin.json");
        let fake = tmp.path().join("probe");
        fs::write(&fake, format!(
            "#!/bin/sh\ncat >'{}'\nprintf '%s\\n' '{{\"attempts\":18,\"denied\":18,\"leaked\":[],\"residue_found\":0}}'\n",
            capture.display()
        )).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let mut seen = Vec::new();
        let output = probe_leases(&connection, &config, |spec| {
            assert!(spec.drop_privileges, "正式參數必須降權，僅測試注入覆寫");
            assert_eq!(spec.gid, spec.uid);
            let (key, own) = if spec.uid == 39991 {
                ("job-b@1", "job-a@2")
            } else {
                ("job-a@2", "job-b@1")
            };
            let mut injected = spec.clone();
            injected.binary = fake.clone();
            injected.drop_privileges = false;
            let result = run_probe(&injected);
            let input: Value = serde_json::from_slice(&fs::read(&capture).unwrap()).unwrap();
            let peers = input["peers"].as_array().unwrap();
            for path in [
                Path::new(&config.paths.job_home_root).join(key),
                Path::new(&config.paths.isolation_root).to_path_buf(),
                Path::new(&config.paths.attempt_objects_root).join(key),
                Path::new(&config.paths.worktree_root).join(if spec.uid == 39991 {
                    "claim-1/job-b/1"
                } else {
                    "claim-1/job-a/2"
                }),
            ] {
                assert!(
                    peers.iter().any(|p| p["path"] == path.to_str().unwrap()),
                    "缺 {path:?}：{peers:?}"
                );
            }
            for peer in peers {
                let path = peer["path"].as_str().unwrap();
                assert!(
                    path.starts_with(tmp.path().to_str().unwrap()),
                    "非 daemon 路徑：{path}"
                );
                assert!(!path.contains(own) && !path.contains("job-c") && path != "/etc/shadow");
            }
            seen.push(spec.uid);
            result
        })
        .unwrap();
        assert_eq!(seen, [39991, 39992]);
        let rows: Vec<Value> = output
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            rows,
            [
                json!({"job": {"job":"job-a", "attempt":2}, "uid":39991, "attempts":18, "denied":18, "leaked":[], "residue_found":0}),
                json!({"job": {"job":"job-b", "attempt":1}, "uid":39992, "attempts":18, "denied":18, "leaked":[], "residue_found":0}),
            ]
        );
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM isolation_probes", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0,
            "唯讀命令不得新增證據"
        );
    }

    #[test]
    fn m5_aud11_uid_probe_leak_incomplete_denial_residue_and_probe_failure_refuse() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let connection = seed();
        for wire in [
            br#"{"attempts":1,"denied":0,"leaked":["/peer"],"residue_found":0}"#.as_slice(),
            br#"{"attempts":1,"denied":0,"leaked":[],"residue_found":0}"#,
            br#"{"attempts":1,"denied":1,"leaked":[],"residue_found":1}"#,
        ] {
            assert!(matches!(
                probe_leases(&connection, &config, |_| {
                    Ok(crate::probe_wire::parse_output(wire).unwrap())
                }),
                Err(CliError::Rejected(_))
            ));
        }
        assert!(matches!(
            probe_leases(&connection, &config, |_| Err(ProbeError::Timeout)),
            Err(CliError::Rejected(_))
        ));
    }

    // F-AUD11：沒有可驗證的有效租約時不得把空輸出當成通過。
    #[test]
    fn m5_aud11_uid_probe_without_active_leases_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let empty = thala_store::connection::open_in_memory().unwrap();
        assert!(matches!(
            probe_leases(&empty, &config, |_| panic!("無租約不執行探針")),
            Err(CliError::Rejected(_))
        ));
    }

    // F-ISO7／F-AUD11：尚未建立的 peer worktree 等路徑不應進入嘗試分母；
    // 存在的 HOME、state 與 isolation 仍須送探針。只注入執行，不需 root。
    #[test]
    fn m5_iso7_uid_probe_filters_paths_missing_from_root_view() {
        for (with_isolation, attempts) in [(false, 2), (true, 3)] {
            let tmp = tempfile::tempdir().unwrap();
            let config = config(tmp.path());
            let connection = seed();
            fs::create_dir_all(&config.paths.state_dir).unwrap();
            for key in ["job-a@2", "job-b@1"] {
                fs::create_dir_all(Path::new(&config.paths.job_home_root).join(key)).unwrap();
            }
            if with_isolation {
                fs::create_dir_all(&config.paths.isolation_root).unwrap();
            }
            let mut seen = Vec::new();
            let output = probe_leases(&connection, &config, |spec| {
                let peer = if spec.uid == 39991 { "job-b@1" } else { "job-a@2" };
                let mut expected = vec![
                    Path::new(&config.paths.job_home_root).join(peer),
                    Path::new(&config.paths.state_dir).to_path_buf(),
                ];
                if with_isolation {
                    expected.push(Path::new(&config.paths.isolation_root).to_path_buf());
                }
                assert!(spec.input.peers.iter().all(|peer| peer.exists_in_root_view));
                let actual: Vec<_> = spec.input.peers.iter().map(|peer| Path::new(&peer.path)).collect();
                assert_eq!(actual, expected, "只能探測 root 視角存在的路徑");
                seen.push(spec.uid);
                Ok(crate::probe_wire::parse_output(
                    json!({"attempts": attempts, "denied": attempts, "leaked": [], "residue_found": 0})
                        .to_string().as_bytes(),
                ).unwrap())
            }).expect("不存在的 peer 路徑不得造成誤拒絕");
            assert_eq!(seen, [39991, 39992]);
            let rows: Vec<Value> = output
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(rows.len(), 2);
            for row in rows {
                assert_eq!(row["attempts"], attempts);
                assert_eq!(row["denied"], attempts);
            }
        }
    }

    #[test]
    fn m5_aud11_uid_probe_requires_root_before_opening_store_and_gc_stays_stub() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        assert!(matches!(
            uid_probe(&config, false),
            Err(CliError::Rejected(_))
        ));
        assert!(!Path::new(&config.paths.state_dir).exists());
        assert!(matches!(uid_probe(&config, true), Err(CliError::Store)));
        assert!(matches!(
            Command::GcReadback(super::super::StubArgs { rest: Vec::new() }).run(&config),
            Err(CliError::Input(super::super::NOT_IMPLEMENTED))
        ));
    }
}
