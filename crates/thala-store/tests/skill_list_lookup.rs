use std::collections::{BTreeMap, BTreeSet};

use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, ClaimId, JobId, ReservationId, StageId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, RuntimeEnvelope, Shell};
use thala_domain::persona::Persona;
use thala_store::connection::open_in_memory;
use thala_store::write::insert_job;

#[test]
fn insert_job_rejects_missing_skill_list_snapshot() {
    let connection = open_in_memory().unwrap();
    let job = Job {
        r#ref: JobRef {
            job: JobId::from("job"),
            attempt: 1,
        },
        claim: ClaimId::from("missing-claim"),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "luna".into(),
        },
        shell: Shell::Bash,
        stage_contract_digest: Digest([1; 32]),
        input: InputManifest {
            skill_list_digest: Digest([2; 32]),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None::<CandidateId>,
            ship_candidate_input: None,
            memory_bundle: None,
        },
        reservation: ReservationId::from("reservation"),
        generation: 0,
        state: JobState::Launched(RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 1,
            process_start_time: 2,
            process_group_id: 3,
            nonce: "nonce".into(),
        }),
        last_runtime_envelope: Some(RuntimeEnvelope {
            runtime_instance_id: "runtime".into(),
            pid: 1,
            process_start_time: 2,
            process_group_id: 3,
            nonce: "nonce".into(),
        }),
        current: true,
    };

    assert!(insert_job(&connection, &job).is_err());
    let count: i64 = connection
        .query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}
