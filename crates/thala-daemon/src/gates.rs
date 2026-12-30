//! Durable dispatch gates and the external-effect gate (spec §5.7).

use std::io;

use rusqlite::Connection;
use thala_domain::release::{git_effects_allowed, launch_allowed, DispatchGateReason};
use thala_store::{facts, write};

/// 同步持有該 checkout 的排他鎖，Core 與 daemon 只嘗試取共享鎖。
/// 取不到就留待下一輪，不等待其他 repo，也不改動全域 Drain。
pub(crate) const SYNC_PENDING: &str = "thala-sync-target.pending";

pub(crate) fn supports_sync(config: &crate::config::DaemonConfig) -> bool {
    cfg!(target_os = "linux")
        && config.deployment == crate::config::DeploymentKind::Local
        && config.same_uid_execution_enabled
}

pub(crate) struct RepoAccess(Option<std::fs::File>);

impl RepoAccess {
    #[allow(clippy::incompatible_msrv)] // 使用與 Core 單例鎖相同的標準庫。
    pub(crate) fn try_acquire(repo: &std::path::Path, enabled: bool) -> Option<Self> {
        if !enabled {
            return Some(Self(None));
        }
        let git = repo.join(".git");
        let acquire = || -> io::Result<Option<Self>> {
            let dir = std::fs::File::open(&git)?;
            // 舊單 repo 可使用 linked worktree。同步入口只接受獨立的 .git 目錄。
            if !dir.metadata()?.is_dir() {
                return Ok(Some(Self(None)));
            }
            match dir.try_lock_shared() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
            // CLI 被中斷時系統會釋放鎖。驗證標記仍在就不可派工或合併。
            match std::fs::symlink_metadata(git.join(SYNC_PENDING)) {
                Ok(_) => Ok(None),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(Self(Some(dir)))),
                Err(error) => Err(error),
            }
        };
        acquire().unwrap_or_else(|error| {
            eprintln!("無法檢查 {} 的同步狀態：{error}", repo.display());
            None
        })
    }
}

impl Drop for RepoAccess {
    #[allow(clippy::incompatible_msrv)]
    fn drop(&mut self) {
        // 不讓並行 fork 暫時繼承的描述元延長共享鎖。
        if let Some(dir) = &self.0 {
            let _ = dir.unlock();
        }
    }
}

/// Startup step 9: read persisted gates. A down-origin drain is closed later by
/// `dispatch_open`, after the current runtime has reconciled and Core is running.
pub fn load(connection: &Connection) -> io::Result<()> {
    facts::load_open_dispatch_gates(connection)
        .map(|_| ())
        .map_err(store_io)
}

/// Core's dispatch precheck. The launch entry point repeats the authoritative check
/// in its write transaction, so a gate committed after this read still blocks launch.
pub fn dispatch_open(connection: &Connection) -> io::Result<bool> {
    reconcile_after_core_ready(connection)?;
    facts::load_open_dispatch_gates(connection)
        .map(|gates| launch_allowed(&gates))
        .map_err(store_io)
}

/// Reconcile restart drains against the latest persisted runtime identity.
pub(crate) fn reconcile_after_core_ready(connection: &Connection) -> io::Result<()> {
    write::close_stale_down_gate(connection)
        .map(|_| ())
        .map_err(store_io)
}

/// Guard all externally visible Git operations while a release switch is open.
pub fn git_effects_open(connection: &Connection) -> io::Result<bool> {
    facts::load_open_dispatch_gates(connection)
        .map(|gates| git_effects_allowed(&gates))
        .map_err(store_io)
}

/// Open or close one persisted gate by its domain name. Daemon-owned gates use the
/// stable `daemon` origin; the drain CLI supplies its own origin and detail directly.
pub fn set_gate(connection: &Connection, gate: &str, open: bool) -> io::Result<()> {
    let reason = match gate {
        "Drain" => DispatchGateReason::Drain,
        "DiskCritical" => DispatchGateReason::DiskCritical,
        "ReleaseSwitch" => DispatchGateReason::ReleaseSwitch,
        "IntakeClosed" => DispatchGateReason::IntakeClosed,
        "HostDiskLow" => DispatchGateReason::HostDiskLow,
        "DockerApiReachable" => DispatchGateReason::DockerApiReachable,
        _ => serde_json::from_str(&format!("\"{gate}\"")).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "unknown dispatch gate reason")
        })?,
    };
    if reason == DispatchGateReason::DockerApiReachable {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(store_io)?
            .as_secs();
        write::set_dispatch_gate_with_refresh(
            connection,
            reason,
            "daemon",
            "daemon gate update",
            open,
            thala_domain::release::RefreshKind::DockerApiProbe,
            now,
            None,
        )
        .map_err(store_io)?;
    } else {
        write::set_dispatch_gate(connection, reason, "daemon", "daemon gate update", open)
            .map_err(store_io)?;
    }
    Ok(())
}

fn store_io(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, Shell};
    use thala_domain::persona::Persona;
    use thala_store::connection::open_in_memory;
    use thala_store::write::{insert_job, set_dispatch_gate};
    use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

    fn seed_runtime_instance(
        connection: &Connection,
        runtime_instance_id: &str,
        source: &str,
        epoch: &str,
        created_unix: i64,
    ) {
        // `daemon_calls_only_runtime_writer_entry_points` statically restricts the runtime
        // instance writer to bin/thala-daemon.rs, so this unit fixture seeds SQL directly.
        let transaction = connection.unchecked_transaction().unwrap();
        let created_seq: i64 = transaction
            .query_row(
                "UPDATE sequence SET next = next + 1 WHERE name = 'facts' RETURNING next - 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        transaction
            .execute(
                "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![runtime_instance_id, source, epoch, created_unix, created_seq],
            )
            .unwrap();
        transaction.commit().unwrap();
    }

    #[test]
    fn s17c_10_down_gate_reopens_after_core_ready_with_only_existing_ready_job() {
        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let stage = facts
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "build")
            .unwrap();
        insert_job(
            &connection,
            &Job {
                r#ref: JobRef {
                    job: JobId::from("existing-ready-after-down"),
                    attempt: 1,
                },
                claim: facts.claim.id.clone(),
                stage: stage.id.clone(),
                persona: Persona::Builder,
                agent_model: builder_model(),
                shell: Shell::Bash,
                stage_contract_digest: stage.contract_digest(),
                input: InputManifest {
                    skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
                    required_skill_digests: BTreeSet::new(),
                    seed_inputs: BTreeMap::new(),
                    candidate_input: None,
                    ship_candidate_input: None,
                    memory_bundle: None,
                    expected_build: None,
                    child_inputs: BTreeMap::new(),
                },
                reservation: ReservationId::from("existing-ready-reservation"),
                generation: 1,
                state: JobState::Ready,
                last_runtime_envelope: None,
                current: true,
            },
        )
        .unwrap();
        seed_runtime_instance(
            &connection,
            "runtime-previous",
            "injected",
            "previous-runtime",
            1,
        );
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down;runtime_instance_id=runtime-previous",
            true,
        )
        .unwrap();
        seed_runtime_instance(
            &connection,
            "runtime-current",
            "boot_epoch",
            "current-runtime",
            2,
        );

        reconcile_after_core_ready(&connection).unwrap();

        let gates = facts::load_dispatch_gates(&connection).unwrap();
        assert!(gates
            .iter()
            .any(|gate| { gate.reason == DispatchGateReason::Drain && gate.closed_seq.is_some() }));
        assert_eq!(
            connection
                .query_row(
                    "SELECT state, is_current FROM jobs WHERE job_id = 'existing-ready-after-down' AND attempt = 1",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
                )
                .unwrap(),
            ("ready".into(), true)
        );
    }

    #[test]
    fn s17c_10_down_gate_stays_open_for_the_same_runtime_instance() {
        let connection = open_in_memory().unwrap();
        seed_runtime_instance(&connection, "runtime-same", "boot_epoch", "runtime-same", 1);
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down;runtime_instance_id=runtime-same",
            true,
        )
        .unwrap();

        reconcile_after_core_ready(&connection).unwrap();

        let gate_open: bool = connection
            .query_row(
                "SELECT closed_seq IS NULL FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(gate_open, "same runtime must not clear its own down gate");
    }

    #[test]
    fn s17c_10_down_gate_stays_open_until_runtime_identity_exists() {
        let connection = open_in_memory().unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down;runtime_instance_id=runtime-previous",
            true,
        )
        .unwrap();

        reconcile_after_core_ready(&connection).unwrap();

        let gate_open: bool = connection
            .query_row(
                "SELECT closed_seq IS NULL FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(gate_open, "missing runtime identity must fail closed");
    }

    #[test]
    fn s17c_10_down_gate_stays_open_while_old_runtime_job_is_unresolved() {
        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::development_m3().build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        seed_runtime_instance(
            &connection,
            "runtime-previous",
            "injected",
            "runtime-previous",
            1,
        );
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            "reason=down;runtime_instance_id=runtime-previous",
            true,
        )
        .unwrap();
        seed_runtime_instance(
            &connection,
            "runtime-current",
            "boot_epoch",
            "runtime-current",
            2,
        );
        connection
            .execute(
                "INSERT INTO jobs(
                   job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                   shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                   skill_list_digest, reservation_id, generation, state, is_current,
                   terminal_collected, runtime_instance_id, pid, process_start_time,
                   process_group_id, nonce, created_seq, launched_unix, launch_pending_seq,
                   expected_build_id
                 ) VALUES ('old-runtime-job', 1, ?1, 'build', 'builder', 'codex', 'model',
                   'bash', 'stage-digest', 'input-digest', '{\"expected_build\":null}',
                   'skill-digest', 'old-runtime-reservation', 1, 'launched', 1, 0,
                   'runtime-previous', 101, 202, 303, 'old-runtime-nonce', 100, 100, NULL, NULL)",
                [facts.claim.id.as_ref()],
            )
            .unwrap();

        reconcile_after_core_ready(&connection).unwrap();

        let gate_open: bool = connection
            .query_row(
                "SELECT closed_seq IS NULL FROM dispatch_gates
                 WHERE reason = 'drain' AND origin = 'down'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            gate_open,
            "unresolved work from the previous runtime holds the gate"
        );
    }

    #[test]
    fn s17c_10_docker_probe_gate_update_records_refresh_freshness() {
        let connection = open_in_memory().unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::ReleaseSwitch,
            "test",
            "promotion",
            true,
        )
        .unwrap();
        set_gate(&connection, "DockerApiReachable", true).unwrap();
        let freshness: (i64, Option<i64>, Option<String>) = connection
            .query_row(
                "SELECT last_started_unix, last_ok_unix, last_error
                 FROM refresh_freshness WHERE kind = 'docker_api_probe'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(freshness.0 > 0);
        assert_eq!(freshness.1, Some(freshness.0));
        assert_eq!(freshness.2, None);
        assert!(facts::load_dispatch_gates(&connection)
            .unwrap()
            .iter()
            .any(|gate| gate.reason == DispatchGateReason::DockerApiReachable));
    }
}
