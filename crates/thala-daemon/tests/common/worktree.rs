use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, ClaimId, CommitId, JobId, ReservationId, StageId, WorktreeId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState};
use thala_domain::persona::Persona;
use thala_domain::worktree::WorktreeIntent;
use thala_git::cli::GitCli;
use thala_store::connection::open_in_memory;
use thala_store::write::insert_worktree_intent;

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

pub fn job(expected_build: Option<BuildId>) -> Job {
    let suffix = NEXT_JOB.fetch_add(1, Ordering::Relaxed);
    Job {
        r#ref: JobRef {
            job: JobId::from(format!("job-worktree-{suffix}")),
            attempt: 1,
        },
        claim: ClaimId::from("claim-worktree"),
        stage: StageId::from("build"),
        persona: Persona::Builder,
        agent_model: AgentModel {
            harness: "codex".into(),
            model: "fixture-model".into(),
        },
        shell: super::platform_shell(),
        stage_contract_digest: Digest::of(&"stage-contract"),
        input: InputManifest {
            skill_list_digest: Digest::of(&"skill-list"),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build,
            child_inputs: BTreeMap::new(),
        },
        reservation: ReservationId::from("reservation-worktree"),
        generation: 1,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    }
}

pub fn intent(job: &Job, path: &Path) -> WorktreeIntent {
    WorktreeIntent {
        id: WorktreeId(format!("{}@{}", job.r#ref.job, job.r#ref.attempt)),
        job: job.r#ref.clone(),
        claim: job.claim.clone(),
        path: path.to_string_lossy().replace('\\', "/"),
        // Builder creation is detached at the candidate base. This field remains the
        // planned harvest branch and must not be passed to git worktree add.
        branch: Some(thala_domain::ids::BranchName::from(
            "thala/claim-worktree/build/1",
        )),
        temp_ref: None,
    }
}

pub fn seeded_connection(job: &Job) -> Connection {
    let connection = open_in_memory().expect("open isolated in-memory state database");
    connection
        .execute_batch(
            "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
               VALUES ('spec-worktree', 1, '{}', '0000000000000000000000000000000000000000000000000000000000000000', 1);
             INSERT INTO workflows(workflow_identity, kind, version, definition_json)
               VALUES ('workflow-worktree', 'classify_children', 1, '{}');
             INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch,
                                spec_id, spec_version, workflow_identity, authorization_version, created_seq)
               VALUES ('claim-worktree', 'claim-worktree', NULL, NULL, 'org/repo', 'main',
                       'spec-worktree', 1, 'workflow-worktree', 1, 2);",
        )
        .expect("insert claim prerequisites");
    let input = serde_json::to_string(&job.input).expect("serialize job input manifest");
    connection
        .execute(
            "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model,
                              shell, stage_contract_digest, input_manifest_digest, input_manifest_json,
                              skill_list_digest, reservation_id, generation, state, is_current,
                              terminal_collected, created_seq, expected_build_id)
             VALUES (?1, ?2, ?3, ?4, 'builder', 'codex', 'fixture-model', 'bash', ?5, ?6, ?7,
                     ?8, ?9, 1, 'ready', 1, 0, 3, ?10)",
            rusqlite::params![
                job.r#ref.job.as_ref(),
                job.r#ref.attempt,
                job.claim.as_ref(),
                job.stage.as_ref(),
                job.stage_contract_digest.to_string(),
                job.input.digest().to_string(),
                input,
                job.input.skill_list_digest.to_string(),
                job.reservation.as_ref(),
                job.input.expected_build.map(|build| build.0.to_string()),
            ],
        )
        .expect("insert Ready job fixture");
    connection
}

pub fn seed_intent(connection: &Connection, intent: &WorktreeIntent) {
    insert_worktree_intent(connection, intent).expect("seed worktree intent");
}

pub fn checkout(runtime: &super::TestRuntime) -> CommitId {
    GitCli::open(runtime.repo_dir.clone())
        .expect("open fixture repository with GitCli")
        .head_commit(&runtime.repo_dir)
        .expect("read fixture HEAD")
        .expect("fixture repository has a commit")
}

pub fn expected_build() -> BuildId {
    BuildId(Digest([0x5a; 32]))
}
