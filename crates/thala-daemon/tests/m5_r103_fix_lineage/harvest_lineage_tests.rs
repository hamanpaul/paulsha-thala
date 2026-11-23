use super::*;
use thala_domain::candidate::CandidateOrigin;
use thala_domain::ids::{CommitId, JobId, Seq, TreeId};
use thala_domain::job::{InputManifest, JobRef};
use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn m5_r103_builder_candidate_lineage_uses_source_candidate_for_ship_repair() {
    let mut facts = ClaimFactsBuilder::development_m3()
        .accepted_candidate("wp10-r12-repair-source", "T0")
        .build();
    let source = facts.candidates[0].clone();
    let ship = ShipCandidate::new(
        facts.claim.id.clone(),
        source.id.clone(),
        TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: CommitId::from("T1"),
        },
        MergeStrategy::MergeCommit,
        TreeId::from("repair-result-tree"),
        None,
        Seq(100),
    );
    facts.ship_candidates.push(ship.clone());
    let job = thala_domain::job::Job {
        r#ref: JobRef {
            job: JobId::from("wp10-r12-repair-builder"),
            attempt: 1,
        },
        claim: facts.claim.id.clone(),
        stage: thala_domain::ids::StageId::from("build"),
        persona: thala_domain::persona::Persona::Builder,
        agent_model: thala_testkit::builders::builder_model(),
        shell: thala_domain::job::Shell::Bash,
        stage_contract_digest: facts
            .plan
            .as_ref()
            .expect("fixture plan")
            .stages
            .iter()
            .find(|stage| stage.id.as_ref() == "build")
            .expect("builder stage exists")
            .contract_digest(),
        input: InputManifest {
            skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: std::collections::BTreeSet::new(),
            seed_inputs: std::collections::BTreeMap::new(),
            candidate_input: Some(source.id.clone()),
            ship_candidate_input: Some(ship.id.clone()),
            memory_bundle: None,
            expected_build: None,
            child_inputs: std::collections::BTreeMap::new(),
        },
        reservation: thala_domain::ids::ReservationId::from("wp10-r12-repair-reservation"),
        generation: 1,
        state: thala_domain::job::JobState::Terminal { collected: true },
        last_runtime_envelope: Some(thala_domain::job::RuntimeEnvelope {
            runtime_instance_id: "wp10-r12-repair-runtime".into(),
            pid: 1234,
            process_start_time: 100,
            process_group_id: 1234,
            nonce: "wp10-r12-repair-nonce".into(),
        }),
        current: true,
    };

    let lineage =
        builder_candidate_lineage(&facts, job.input.ship_candidate_input.as_ref(), &job.r#ref)
            .expect("repair job input should keep the source candidate as lineage parent");

    assert_eq!(lineage.parent, Some(source.id.clone()));
    assert_eq!(
        lineage.origin,
        CandidateOrigin::JobOutput(job.r#ref.clone())
    );
}

#[test]
fn m5_r103_builder_candidate_lineage_keeps_root_for_independent_output() {
    let facts = ClaimFactsBuilder::development_m3()
        .accepted_candidate("wp10-r12-initial-source", "T0")
        .build();
    let job = JobRef {
        job: JobId::from("wp10-r12-initial-builder"),
        attempt: 1,
    };

    let lineage = builder_candidate_lineage(&facts, None, &job)
        .expect("independent builder output should stay root-level");

    assert_eq!(lineage.parent, None);
    assert_eq!(lineage.origin, CandidateOrigin::JobOutput(job.clone()));
}
