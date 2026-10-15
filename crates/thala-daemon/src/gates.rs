//! Durable dispatch gates and the external-effect gate (spec §5.7).

use std::io;

use rusqlite::Connection;
use thala_domain::release::{git_effects_allowed, launch_allowed, DispatchGateReason};
use thala_store::{facts, write};

/// Startup step 9: read persisted gates. A down-origin drain is closed later by
/// `dispatch_open`, after the current runtime has reconciled and Core is running.
pub fn load(connection: &Connection) -> io::Result<()> {
    facts::load_dispatch_gates(connection)
        .map(|_| ())
        .map_err(store_io)
}

/// Core's dispatch precheck. `begin_launch` repeats the authoritative check in its
/// write transaction, so a gate committed after this read still blocks the launch.
pub fn dispatch_open(connection: &Connection) -> io::Result<bool> {
    reconcile_after_core_ready(connection)?;
    facts::load_dispatch_gates(connection)
        .map(|gates| launch_allowed(&gates))
        .map_err(store_io)
}

/// Reconcile restart drains once Core has recorded its current runtime identity.
pub(crate) fn reconcile_after_core_ready(connection: &Connection) -> io::Result<()> {
    write::close_stale_down_gate(connection)
        .map(|_| ())
        .map_err(store_io)
}

/// Guard all externally visible Git operations while a release switch is open.
pub fn git_effects_open(connection: &Connection) -> io::Result<bool> {
    facts::load_dispatch_gates(connection)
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
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, RuntimeInstanceSource, Shell};
    use thala_domain::persona::Persona;
    use thala_store::connection::open_in_memory;
    use thala_store::write::{insert_job, record_runtime_instance, set_dispatch_gate};
    use thala_testkit::builders::{builder_model, write_claim_facts_fixture, ClaimFactsBuilder};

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
                },
                reservation: ReservationId::from("existing-ready-reservation"),
                generation: 1,
                state: JobState::Ready,
                last_runtime_envelope: None,
                current: true,
            },
        )
        .unwrap();
        let previous = record_runtime_instance(
            &connection,
            RuntimeInstanceSource::Injected,
            "previous-runtime",
            1,
        )
        .unwrap();
        set_dispatch_gate(
            &connection,
            DispatchGateReason::Drain,
            "down",
            &format!(
                "reason=down;runtime_instance_id={}",
                previous.runtime_instance_id
            ),
            true,
        )
        .unwrap();
        record_runtime_instance(
            &connection,
            RuntimeInstanceSource::BootEpoch,
            "current-runtime",
            2,
        )
        .unwrap();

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
