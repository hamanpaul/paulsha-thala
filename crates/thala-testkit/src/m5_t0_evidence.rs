//! R5 simulated external observations bound to existing product job attempts.
//!
//! This module never creates jobs, results, gates, merges, or Clean verdicts. The caller must
//! retain the source-marked material and run the product evidence-draft and finalizer afterward.

use std::path::Path;

use serde_json::{json, Value};
use thala_domain::intervention::JobCheckpointKind;
use thala_domain::job::JobRef;
use thala_domain::release::SchemaRangeRecord;
use thala_domain::trial::{
    isolation_verdict, EgressHostEventRecord, EgressSampleRecord, IsolationProbeRecord,
    IsolationVerdict,
};
use thala_store::{facts, write};

pub const SOURCE: &str = "t0-simulated-external-evidence-not-t1-t2";

/// Generate observations from an already settled run. A missing job/UID/window is an error,
/// never an invitation to synthesize product state. Output contains no verdict or summary.
pub fn material(db: &Path) -> Result<Value, String> {
    let connection = thala_store::connection::open_read_only(db).map_err(store_error)?;
    let tx = connection
        .unchecked_transaction()
        .map_err(|_| "T0 read snapshot failed")?;
    let (freeze, installed) = facts::load_active_measurement_freeze(&tx)
        .map_err(store_error)?
        .ok_or("T0 evidence requires an installed freeze")?;
    let mut statement = tx
        .prepare(
            "SELECT j.job_id, j.attempt, j.agent_harness, j.agent_model, j.launched_unix,
                r.terminal_unix, j.terminal_collected, u.uid
         FROM jobs j JOIN claims c USING(claim_id) JOIN claim_clock cc USING(claim_id)
         LEFT JOIN job_result_clock r USING(job_id, attempt)
         LEFT JOIN uid_leases u USING(job_id, attempt)
         WHERE c.repo = ?1 AND cc.submitted_unix >= ?2 AND j.launched_unix IS NOT NULL
         ORDER BY j.job_id, j.attempt",
        )
        .map_err(|_| "T0 job read failed")?;
    let jobs = statement.query_map((&freeze.target_repo, installed), |row| {
        Ok(json!({
            "job": {"job": row.get::<_, String>(0)?, "attempt": row.get::<_, u32>(1)?},
            "agent_model": {"harness": row.get::<_, String>(2)?, "model": row.get::<_, String>(3)?},
            "launched_unix": row.get::<_, u64>(4)?,
            "terminal_unix": row.get::<_, Option<u64>>(5)?,
            "terminal_collected": row.get::<_, bool>(6)?,
            "uid": row.get::<_, Option<u32>>(7)?,
        }))
    }).map_err(|_| "T0 job query failed")?
        .collect::<Result<Vec<_>, _>>().map_err(|_| "T0 job row invalid")?;
    let resolutions = facts::load_egress_resolutions(&tx, None).map_err(store_error)?;
    let probes = facts::load_isolation_probes(&tx).map_err(store_error)?;
    let mut generated = observations(
        &jobs,
        &serde_json::to_value(&resolutions).map_err(|_| "T0 resolutions invalid")?,
        installed,
    )?;
    // Never hide a previously recorded isolation failure behind newer simulated observations.
    if probes.iter().any(|probe| {
        !probe.leaked.is_empty() || probe.residue_found != 0 || probe.denied != probe.attempts
    }) {
        return Err("T0 refuses to replace an existing isolation failure".into());
    }
    for row in &jobs {
        let job: JobRef =
            serde_json::from_value(row["job"].clone()).map_err(|_| "T0 job reference invalid")?;
        let before = probes
            .iter()
            .rev()
            .find(|p| p.job == job && p.checkpoint == JobCheckpointKind::BeforeAgent);
        let after = probes
            .iter()
            .rev()
            .find(|p| p.job == job && p.checkpoint == JobCheckpointKind::AgentExited);
        if before.is_some()
            && after.is_some()
            && isolation_verdict(before, after, &job) != IsolationVerdict::Clean
        {
            return Err("T0 refuses to replace divergent isolation probes".into());
        }
        if probes
            .iter()
            .filter(|p| p.job == job)
            .any(|p| Some(u64::from(p.uid)) != row["uid"].as_u64())
        {
            return Err("T0 existing probe UID differs from the lease".into());
        }
    }
    generated["freeze"] = json!(freeze.freeze_digest);
    generated["jobs"] = json!(jobs);
    generated["shadow_audit"] = json!(facts::load_shadow_audit(&tx).map_err(store_error)?);
    Ok(generated)
}

fn observations(jobs: &[Value], resolutions: &Value, installed: u64) -> Result<Value, String> {
    if jobs.is_empty() {
        return Err("T0 evidence requires real launched jobs".into());
    }
    let resolutions = resolutions.as_array().ok_or("T0 resolutions invalid")?;
    let mut seen = std::collections::BTreeSet::new();
    let mut probes = Vec::new();
    let mut samples = Vec::new();
    let mut events = Vec::new();
    for (index, row) in jobs.iter().enumerate() {
        let job: JobRef =
            serde_json::from_value(row["job"].clone()).map_err(|_| "T0 job invalid")?;
        if !seen.insert(job.clone()) {
            return Err("T0 job has ambiguous UID leases".into());
        }
        let start = row["launched_unix"]
            .as_u64()
            .ok_or("T0 job launch missing")?;
        let end = row["terminal_unix"]
            .as_u64()
            .ok_or("T0 job is not terminal")?;
        if start < installed || end < start || row["terminal_collected"] != true {
            return Err("T0 job window is invalid or not collected".into());
        }
        let at = start.checked_mul(1000).ok_or("T0 job window overflow")?;
        let uid = row["uid"]
            .as_u64()
            .and_then(|uid| u32::try_from(uid).ok())
            .filter(|uid| *uid != 0)
            .ok_or("T0 job requires its real nonzero UID lease")?;
        let resolution = resolutions
            .iter()
            .find(|r| r["job"] == row["job"])
            .ok_or("T0 job requires its launch allowlist resolution")?;
        if row["agent_model"]["harness"] == "local" {
            if resolution["hosts"] != json!([]) || resolution["ips"] != json!([]) {
                return Err("T0 local gate allowlist must be empty".into());
            }
            continue;
        }
        if resolution["harness"] != row["agent_model"]["harness"] {
            return Err("T0 resolution harness mismatch".into());
        }
        let host = resolution["hosts"]
            .as_array()
            .and_then(|hosts| hosts.first())
            .and_then(Value::as_str)
            .ok_or("T0 harness allowlist has no host")?;
        let port = 40000usize
            .checked_add(index)
            .filter(|port| *port <= 65535)
            .ok_or("T0 sample port space exhausted")?;
        let local = format!("192.0.2.2:{port}");
        let remote = "192.0.2.1:443".to_owned();
        for checkpoint in [
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
        ] {
            probes.push(IsolationProbeRecord {
                job: job.clone(),
                checkpoint,
                uid,
                attempts: 1,
                denied: 1,
                leaked: Vec::new(),
                residue_found: 0,
            });
        }
        samples.push(EgressSampleRecord {
            job: Some(job),
            proto: "tcp".into(),
            socket_state: "ESTABLISHED".into(),
            observed_unix_ms: at,
            remote_addr: remote.clone(),
            uid: Some(uid),
            local_addr: Some(local.clone()),
        });
        events.push(EgressHostEventRecord {
            observed_unix_ms: at,
            container_addr: local,
            remote_addr: remote,
            proto: "tcp".into(),
            sni: Some(host.to_owned()),
            dns_qname: None,
            session: SOURCE.into(),
        });
    }
    Ok(
        json!({"source": SOURCE, "isolation_probes": probes, "egress_samples": samples,
              "host_events": events}),
    )
}

/// Persist only exactly the source-marked material freshly derived from the existing jobs.
/// All validation precedes writes; store APIs preserve witness/mutation attestations.
pub fn seed(db: &Path, input: &Value) -> Result<Value, String> {
    if input.get("source").and_then(Value::as_str) != Some(SOURCE) {
        return Err("T0 evidence requires the simulated external source marker".into());
    }
    if input != &material(db)? {
        return Err("T0 evidence differs from current job/attempt/UID/window facts".into());
    }
    let probes: Vec<IsolationProbeRecord> =
        serde_json::from_value(input["isolation_probes"].clone())
            .map_err(|_| "T0 probes invalid")?;
    let samples: Vec<EgressSampleRecord> = serde_json::from_value(input["egress_samples"].clone())
        .map_err(|_| "T0 samples invalid")?;
    let range = SchemaRangeRecord {
        readable_min: 6,
        readable_max: 6,
        writable_min: 6,
        writable_max: 6,
        migrates_to: None,
    };
    let connection =
        thala_store::connection::open_checked(db, &range, true).map_err(store_error)?;
    let existing = facts::load_isolation_probes(&connection).map_err(store_error)?;
    for probe in missing_probes(&existing, &probes) {
        // The store's immutable primary key is (job, attempt, checkpoint). A normal
        // product probe may have a different attempts count from our external sample;
        // keep that validated row instead of trying to INSERT the same key again.
        write::record_isolation_probe(&connection, probe).map_err(store_error)?;
    }
    let existing = facts::load_egress_samples(&connection).map_err(store_error)?;
    let new_samples: Vec<_> = samples
        .into_iter()
        .filter(|sample| !existing.contains(sample))
        .collect();
    write::record_egress_samples(&connection, &new_samples).map_err(store_error)?;
    Ok(
        json!({"source": SOURCE, "seeded_samples": new_samples.len(),
        "witness_findings": facts::mutation_audit_findings(&connection).map_err(store_error)?}),
    )
}

fn same_isolation_probe_key(left: &IsolationProbeRecord, right: &IsolationProbeRecord) -> bool {
    left.job == right.job && left.checkpoint == right.checkpoint
}

fn missing_probes<'a>(
    existing: &[IsolationProbeRecord],
    generated: &'a [IsolationProbeRecord],
) -> Vec<&'a IsolationProbeRecord> {
    generated
        .iter()
        .filter(|probe| {
            !existing
                .iter()
                .any(|row| same_isolation_probe_key(row, probe))
        })
        .collect()
}

fn store_error(_: thala_store::connection::StoreError) -> String {
    "T0 evidence store API failed".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> (Vec<Value>, Value) {
        let job = json!({"job": "product-job", "attempt": 2});
        (
            vec![
                json!({"job": job, "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},
            "launched_unix": 101, "terminal_unix": 102, "terminal_collected": true, "uid": 23101}),
            ],
            json!([{"job": job, "harness": "claude", "hosts": ["api.anthropic.com"], "ips": []}]),
        )
    }

    #[test]
    fn t0_external_observations_keep_real_attempt_uid_and_window_without_verdicts() {
        let (jobs, resolutions) = inputs();
        let raw = observations(&jobs, &resolutions, 100).unwrap();
        assert_eq!(raw["source"], SOURCE);
        assert_eq!(raw["isolation_probes"][0]["job"], jobs[0]["job"]);
        assert_eq!(raw["isolation_probes"][0]["uid"], 23101);
        assert_eq!(raw["egress_samples"][0]["observed_unix_ms"], 101000);
        assert_eq!(raw["host_events"][0]["session"], SOURCE);
        assert!(!raw.to_string().contains("verdict"));
        assert_eq!(raw, observations(&jobs, &resolutions, 100).unwrap());
    }

    #[test]
    fn t0_external_observations_refuse_missing_or_ambiguous_product_facts() {
        let (jobs, resolutions) = inputs();
        for (field, value) in [
            ("uid", Value::Null),
            ("uid", json!(0)),
            ("terminal_unix", Value::Null),
            ("terminal_unix", json!(99)),
            ("terminal_collected", json!(false)),
            ("launched_unix", json!(99)),
        ] {
            let mut changed = jobs.clone();
            changed[0][field] = value;
            assert!(
                observations(&changed, &resolutions, 100).is_err(),
                "{field}"
            );
        }
        assert!(observations(&[], &resolutions, 100).is_err());
        assert!(observations(&[jobs[0].clone(), jobs[0].clone()], &resolutions, 100).is_err());
        assert!(observations(&jobs, &json!([]), 100).is_err());
        assert!(seed(Path::new("missing.db"), &json!({"verdict": "clean"})).is_err());
    }

    #[test]
    fn t0_seed_reuses_existing_probe_by_primary_key_and_is_repeatable() {
        let (jobs, resolutions) = inputs();
        let generated: Vec<IsolationProbeRecord> = serde_json::from_value(
            observations(&jobs, &resolutions, 100).unwrap()["isolation_probes"].clone(),
        )
        .unwrap();
        let mut existing = generated[0].clone();
        existing.attempts = 3;
        existing.denied = 3;

        let to_insert = missing_probes(&[existing.clone()], &generated);
        assert_eq!(
            to_insert.len(),
            1,
            "only the missing checkpoint is inserted"
        );
        assert!(same_isolation_probe_key(to_insert[0], &generated[1]));
        assert_eq!(existing.attempts, 3, "the product probe remains untouched");

        let after_first_seed = vec![existing, generated[1].clone()];
        assert!(missing_probes(&after_first_seed, &generated).is_empty());
    }
}
