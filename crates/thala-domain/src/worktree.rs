#[cfg(test)]
mod m2_type_tests {
    use super::*;
    use crate::authorization::{AgentModel, ApiFallback, Authorization, IndependenceRequirement};
    use crate::candidate::{
        candidate_ref_recyclable, candidate_ref_required, AcceptanceRecord, Candidate,
        CandidateChecks, CandidateIdentity, CandidateOrigin, CandidateRefRecord,
        CandidateRefRetainReason, ContentManifest, Lineage, Surface,
    };
    use crate::closure::Closure;
    use crate::decision::DecisionKind;
    use crate::digest::Digest;
    use crate::evidence::{
        evidence_admissible, evidence_surfaces_complete, Evidence, EvidenceProducer,
        EvidenceSubject, EvidenceVerdict, Provenance,
    };
    use crate::gate::{bootstrap_gate_pins, gate_self_modification, ship_required_gate_ids, Gate};
    use crate::ids::{
        AcceptanceCriterionId, BranchName, BuildId, CandidateId, ChildName, ClaimId, CommitId,
        DecisionId, DomainError, EvidenceId, GateId, GateRevision, JobId, OperationId, PlanId,
        ReservationId, Seq, ShipCandidateId, SpecId, SpecVersionRef, StageId, TreeId, WorkDiffId,
        WorktreeId,
    };
    use crate::job::{
        accept_job_result, input_manifest_covers_stage, BindingMismatch, InputManifest, Job,
        JobOutcome, JobRef, JobResult, JobResultBinding, JobState, ResultAcceptance,
        RuntimeEnvelope, Shell,
    };
    use crate::persona::Persona;
    use crate::plan::{
        resolve_required_skills, validate_plan_against_gates, validate_plan_review, GatePin, Plan,
        PlanTask, PlanValidationError, PlanningRisk, Stage, StageInput, StageOutput,
    };
    use crate::projection::independent_review_count;
    use crate::ship_candidate::MergeStrategy;
    use crate::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
    use crate::spec::{AcceptanceCriterion, JevTypedFields, Spec, VerificationKind};
    use crate::workflow::Workflow;
    use std::collections::{BTreeMap, BTreeSet};

    fn model(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.to_owned(),
            model: model.to_owned(),
        }
    }

    fn valid_checks() -> CandidateChecks {
        CandidateChecks {
            commit_exists: true,
            lineage_ok: true,
            within_allowed_scope: true,
            branch_rules_ok: true,
            terminal_collected: true,
        }
    }

    fn job_ref() -> JobRef {
        JobRef {
            job: JobId("job".into()),
            attempt: 1,
        }
    }

    fn manifest(expected_build: Option<BuildId>) -> InputManifest {
        InputManifest {
            skill_list_digest: Digest([1; 32]),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build,
        }
    }

    fn job(persona: Persona, expected_build: Option<BuildId>) -> Job {
        let envelope = RuntimeEnvelope {
            runtime_instance_id: "instance".into(),
            pid: 7,
            process_start_time: 8,
            process_group_id: 9,
            nonce: "nonce".into(),
        };
        Job {
            r#ref: job_ref(),
            claim: ClaimId("claim".into()),
            stage: StageId("build".into()),
            persona,
            agent_model: model("codex", "model-a"),
            shell: Shell::Bash,
            stage_contract_digest: Digest([2; 32]),
            input: manifest(expected_build),
            reservation: ReservationId("reservation".into()),
            generation: 1,
            state: JobState::Launched(envelope.clone()),
            last_runtime_envelope: Some(envelope),
            current: true,
        }
    }

    fn result(job: &Job, actual_build: Option<BuildId>, terminal_exit: Option<i32>) -> JobResult {
        JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "instance".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::Value::Null,
            },
            used_skills: Vec::new(),
            result_seq: Seq(2),
            terminal_exit,
        }
    }

    fn gate(id: &str, revision: u32, surfaces: &[Surface]) -> Gate {
        Gate {
            id: GateId(id.into()),
            revision: GateRevision(revision),
            how_to_execute: "run gate".into(),
            required_environment: "".into(),
            evidence_surfaces: surfaces.iter().copied().collect(),
            ship_required: false,
            implementation_paths: BTreeSet::new(),
        }
    }

    fn evidence(
        subject: EvidenceSubject,
        producer: EvidenceProducer,
        verdict: EvidenceVerdict,
        required_surfaces: BTreeMap<Surface, Digest>,
        persona: Persona,
        model_name: &str,
    ) -> Evidence {
        Evidence {
            id: EvidenceId("evidence".into()),
            claim: ClaimId("claim".into()),
            subject,
            producer,
            criteria: BTreeSet::new(),
            required_surfaces,
            verdict,
            origin: job_ref(),
            provenance: Provenance {
                agent_model: model("codex", model_name),
                persona,
                workflow_kind: crate::workflow::WorkflowKind::SatisfyUntilDone,
                candidate_origin: None,
            },
            freshness: None,
            accepted: false,
        }
    }

    fn skills(entries: Vec<SkillListEntry>) -> SkillListSnapshot {
        SkillListSnapshot {
            entries,
            scanned_seq: Seq(1),
        }
    }

    fn skill(name: &str, digest: Digest, validation: SkillValidation) -> SkillListEntry {
        SkillListEntry {
            name: name.into(),
            description: "skill".into(),
            digest,
            validation,
        }
    }

    fn spec(criteria: Vec<AcceptanceCriterion>) -> Spec {
        Spec {
            id: SpecId("spec".into()),
            version: 1,
            goal: "goal".into(),
            scope: "scope".into(),
            non_goals: Vec::new(),
            constraints: Vec::new(),
            acceptance_criteria: criteria,
            derived_from: None,
            jev_fields: JevTypedFields {
                task_class: None,
                sizing_inputs: None,
                uncertainty: None,
                candidate_context: None,
                agent_model_context: Vec::new(),
            },
        }
    }

    fn criterion(id: &str, gate: &str) -> AcceptanceCriterion {
        AcceptanceCriterion {
            id: AcceptanceCriterionId(id.into()),
            statement: "criterion".into(),
            verification: VerificationKind::MachineGate {
                gate: GateId(gate.into()),
            },
            gherkin: Vec::new(),
        }
    }

    fn workflow() -> Workflow {
        crate::workflow::test_satisfy_until_done()
    }

    fn plan(workflow: &Workflow, pins: Vec<GatePin>, stages: Vec<Stage>) -> Plan {
        Plan {
            id: PlanId("plan".into()),
            claim: ClaimId("claim".into()),
            revision: 1,
            spec_version: 1,
            workflow: workflow.identity(),
            stages,
            gate_pins: pins,
            acceptance_mapping: BTreeMap::new(),
            merge_strategy: MergeStrategy::MergeCommit,
            required_closing_operations: BTreeSet::new(),
            tasks: Vec::<PlanTask>::new(),
            planning_risk: PlanningRisk {
                sizing_not_green: false,
                planner_uncertainty: false,
                privileged_git_operation: false,
                modifies_gate_infrastructure: false,
                crosses_repo_or_domain: false,
            },
            skill_list_digest: Digest([3; 32]),
        }
    }

    fn workflow_stages() -> Vec<Stage> {
        vec![
            Stage {
                id: StageId("build".into()),
                persona: Persona::Builder,
                inputs: vec![StageInput::Spec],
                outputs: vec![StageOutput::Candidate],
                required_skill_digests: BTreeSet::new(),
                required_skill_names: BTreeSet::new(),
            },
            Stage {
                id: StageId("review".into()),
                persona: Persona::Reviewer,
                inputs: vec![StageInput::CurrentCandidate],
                outputs: vec![StageOutput::Review],
                required_skill_digests: BTreeSet::new(),
                required_skill_names: BTreeSet::new(),
            },
        ]
    }

    fn pin(gate: &Gate) -> GatePin {
        GatePin {
            gate: gate.id.clone(),
            revision: gate.revision,
        }
    }

    fn authorization(require_plan_review_on_risk: bool) -> Authorization {
        Authorization {
            version: 1,
            allowed_agent_models: Vec::new(),
            retry_limit: 1,
            adversarial_review_limit: 8,
            allowed_git_operations: BTreeSet::new(),
            api_fallback: ApiFallback::Forbidden,
            auto_adopt_judgment: BTreeMap::new(),
            independence: IndependenceRequirement::None,
            max_concurrent_jobs_global: 1,
            max_concurrent_jobs_per_subscription: 1,
            cancel_running_on_tighten: false,
            require_plan_review_on_risk,
            blocked_ask_after_secs: None,
        }
    }

    fn worktree_record() -> WorktreeRecord {
        WorktreeRecord {
            intent: WorktreeIntent {
                id: WorktreeId("job@1".into()),
                job: job_ref(),
                claim: ClaimId("claim".into()),
                path: "/tmp/claim/job/1".into(),
                branch: None,
                temp_ref: None,
            },
            events: Vec::new(),
        }
    }

    fn candidate(accepted: bool) -> Candidate {
        Candidate::new(
            ClaimId("claim".into()),
            CandidateIdentity::Git {
                tree: TreeId::from("tree"),
                base: CommitId::from("base"),
                work_diff: WorkDiffId::from("diff"),
            },
            1,
            Lineage {
                parent: None,
                origin: CandidateOrigin::Imported,
            },
            if accepted {
                Some(AcceptanceRecord::new(Some(job_ref()), None, Seq(1), valid_checks()).unwrap())
            } else {
                None
            },
        )
    }

    fn candidate_ref(candidate: &Candidate) -> CandidateRefRecord {
        CandidateRefRecord {
            claim: candidate.claim.clone(),
            candidate: candidate.id.clone(),
            ref_name: format!("refs/thala/candidates/{}/{}", candidate.claim, candidate.id),
            created_by: OperationId("create-ref".into()),
            recycled_by: None,
            retain_until_unix: Some(100),
        }
    }

    fn closed_facts() -> crate::facts::ClaimFacts {
        let mut facts = crate::facts::tests::test_claim_facts();
        facts.claim.closure = Some(Closure::Reject {
            reason: crate::ids::NonEmptyString::new("closed").unwrap(),
            decided_by: DecisionId("decision".into()),
        });
        facts
    }

    #[test]
    fn m2_build_id_uses_candidate_and_integration_tree_contracts() {
        let tree = TreeId::from("tree");
        assert_eq!(
            BuildId::of_integration_tree(&tree),
            BuildId(Digest::of(&("git-tree", &tree)))
        );
        let git = CandidateIdentity::Git {
            tree: tree.clone(),
            base: CommitId::from("base"),
            work_diff: WorkDiffId::from("diff"),
        };
        assert_eq!(
            BuildId::of_candidate(&git),
            BuildId(Digest::of(&("git-tree", &tree)))
        );
        let blob = CandidateIdentity::Blob {
            content_hash: Digest([4; 32]),
            artifact_type: "binary".into(),
        };
        assert_eq!(
            BuildId::of_candidate(&blob),
            BuildId(Digest::of(&("blob", Digest([4; 32]), "binary")))
        );
    }

    #[test]
    fn m2_gate_validate_rejects_all_four_invalid_definitions() {
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.how_to_execute.clear();
        assert!(value.validate().is_err());
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.evidence_surfaces.clear();
        assert!(value.validate().is_err());
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.ship_required = true;
        assert!(value.validate().is_err());
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.implementation_paths.insert("src/../gate.sh".into());
        assert!(value.validate().is_err());
    }

    #[test]
    fn m2_gate_self_modification_matches_files_and_directory_prefixes() {
        let mut value = gate("unit", 1, &[Surface::Spec]);
        value.implementation_paths = BTreeSet::from(["scripts/gate.sh".into(), "ci/".into()]);
        let untouched = BTreeSet::from(["src/lib.rs".into()]);
        assert_eq!(gate_self_modification(&value, Some(&untouched)), Ok(()));
        let exact = BTreeSet::from(["scripts/gate.sh".into()]);
        assert_eq!(
            gate_self_modification(&value, Some(&exact)),
            Err("scripts/gate.sh".into())
        );
        let directory = BTreeSet::from(["ci/check.sh".into()]);
        assert_eq!(
            gate_self_modification(&value, Some(&directory)),
            Err("ci/".into())
        );
        let file_prefix_only = BTreeSet::from(["scripts/gate.sh/child".into()]);
        assert_eq!(
            gate_self_modification(&value, Some(&file_prefix_only)),
            Ok(())
        );
        assert_eq!(
            gate_self_modification(&value, None),
            Err("<unknown>".into())
        );
        value.implementation_paths.clear();
        assert_eq!(gate_self_modification(&value, None), Ok(()));
    }

    #[test]
    fn m2_ship_required_gate_ids_use_only_the_latest_revision() {
        let mut first = gate("conventions", 1, &[Surface::Spec]);
        first.ship_required = true;
        let mut latest_off = gate("conventions", 2, &[Surface::Spec]);
        latest_off.ship_required = false;
        assert!(ship_required_gate_ids(&[first.clone()]).contains(&first.id));
        assert!(!ship_required_gate_ids(&[first.clone(), latest_off]).contains(&first.id));
        let mut latest_on = gate("conventions", 2, &[Surface::Spec]);
        latest_on.ship_required = true;
        assert!(ship_required_gate_ids(&[first, latest_on.clone()]).contains(&latest_on.id));
    }

    #[test]
    fn s8_m2_bootstrap_gate_pins_is_deterministic() {
        let mut old = gate("unit", 1, &[Surface::Spec]);
        let latest = gate("unit", 2, &[Surface::Spec]);
        let criteria = vec![criterion("AC-unit", "unit")];
        let result =
            bootstrap_gate_pins(&[old.clone(), latest.clone()], &spec(criteria.clone())).unwrap();
        assert_eq!(result, vec![pin(&latest)]);
        assert!(matches!(
            bootstrap_gate_pins(&[], &spec(criteria)),
            Err(errors) if errors.iter().any(|error| matches!(error, PlanValidationError::GatePinUnresolved(_)))
        ));
        old.ship_required = true;
        assert!(matches!(
            bootstrap_gate_pins(&[old], &spec(Vec::new())),
            Err(errors) if errors.contains(&PlanValidationError::ShipGateWithoutCriterion(GateId("unit".into())))
        ));
        assert_eq!(
            serde_json::to_value(
                bootstrap_gate_pins(
                    std::slice::from_ref(&latest),
                    &spec(vec![criterion("AC-unit", "unit")])
                )
                .unwrap()
            )
            .unwrap(),
            serde_json::to_value(vec![pin(&latest)]).unwrap()
        );
    }

    #[test]
    fn m2_validate_plan_against_gates_reports_each_additive_error() {
        let wf = workflow();
        let unit = gate("unit", 1, &[Surface::Spec]);
        let unit_identity = unit.identity();
        let skills = skills(Vec::new());
        let empty_spec = spec(Vec::new());

        let unresolved = plan(
            &wf,
            vec![GatePin {
                gate: GateId("missing".into()),
                revision: GateRevision(1),
            }],
            workflow_stages(),
        );
        assert!(validate_plan_against_gates(
            &unresolved,
            None,
            &[],
            &BTreeMap::new(),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .iter()
        .any(|error| matches!(error, PlanValidationError::GatePinUnresolved(_))));

        let pinned = plan(&wf, vec![pin(&unit)], workflow_stages());
        assert!(validate_plan_against_gates(
            &pinned,
            None,
            std::slice::from_ref(&unit),
            &BTreeMap::new(),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::GateSourceUnknown(pin(&unit))));
        let sources = BTreeMap::from([(unit_identity, CommitId::from("candidate-only"))]);
        assert!(validate_plan_against_gates(
            &pinned,
            None,
            std::slice::from_ref(&unit),
            &sources,
            &|_| false,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::GateSourceNotOnTarget(pin(&unit))));

        let mut ship_gate = gate("ship", 1, &[Surface::Spec]);
        ship_gate.ship_required = true;
        ship_gate.implementation_paths.insert("ci/".into());
        assert!(validate_plan_against_gates(
            &plan(&wf, Vec::new(), workflow_stages()),
            None,
            &[ship_gate.clone()],
            &BTreeMap::new(),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::ShipGateNotPinned(
            ship_gate.id.clone()
        )));
        assert!(validate_plan_against_gates(
            &plan(&wf, vec![pin(&ship_gate)], workflow_stages()),
            None,
            &[ship_gate.clone()],
            &BTreeMap::from([(ship_gate.identity(), CommitId::from("base"))]),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::ShipGateWithoutCriterion(
            ship_gate.id.clone()
        )));

        let mut current = plan(
            &wf,
            vec![GatePin {
                gate: unit.id.clone(),
                revision: GateRevision(1),
            }],
            workflow_stages(),
        );
        let mut previous = current.clone();
        previous.gate_pins = vec![GatePin {
            gate: unit.id.clone(),
            revision: GateRevision(2),
        }];
        assert!(validate_plan_against_gates(
            &current,
            Some(&previous),
            std::slice::from_ref(&unit),
            &BTreeMap::from([(unit.identity(), CommitId::from("base"))]),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::GatePinDowngradeUnflagged(pin(&unit))));

        current.stages[0]
            .required_skill_names
            .insert("missing-skill".into());
        assert!(validate_plan_against_gates(
            &current,
            None,
            std::slice::from_ref(&unit),
            &BTreeMap::from([(unit.identity(), CommitId::from("base"))]),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::RequiredSkillUnresolved {
            stage: StageId("build".into()),
            name: "missing-skill".into()
        }));

        assert!(validate_plan_against_gates(
            &plan(&wf, Vec::new(), vec![]),
            None,
            &[],
            &BTreeMap::new(),
            &|_| true,
            &skills,
            &empty_spec,
            &wf
        )
        .unwrap_err()
        .iter()
        .any(|error| matches!(error, PlanValidationError::ProducerWithoutStage(_))));

        let mut ship_old = gate("ship", 2, &[Surface::Spec]);
        ship_old.ship_required = true;
        ship_old.implementation_paths.insert("ci/".into());
        let old_pin = GatePin {
            gate: ship_old.id.clone(),
            revision: GateRevision(1),
        };
        let old_revision_gate = gate("ship", 1, &[Surface::Spec]);
        let mut downgrade = plan(&wf, vec![old_pin.clone()], workflow_stages());
        let ship_spec = spec(vec![criterion("AC-ship", "ship")]);
        assert!(validate_plan_against_gates(
            &downgrade,
            None,
            &[old_revision_gate, ship_old.clone()],
            &BTreeMap::from([
                (old_pin.identity(), CommitId::from("base")),
                (ship_old.identity(), CommitId::from("base")),
            ]),
            &|_| true,
            &skills,
            &ship_spec,
            &wf
        )
        .unwrap_err()
        .contains(&PlanValidationError::GatePinDowngradeUnflagged(old_pin)));
        downgrade.planning_risk.modifies_gate_infrastructure = true;
    }

    #[test]
    fn m2_validate_plan_review_requires_accepted_plan_review_only_when_flagged() {
        let wf = workflow();
        let mut value = plan(&wf, Vec::new(), workflow_stages());
        assert!(validate_plan_review(&value, &authorization(true), None).is_ok());
        value.planning_risk.planner_uncertainty = true;
        assert_eq!(
            validate_plan_review(&value, &authorization(false), None),
            Ok(())
        );
        assert_eq!(
            validate_plan_review(&value, &authorization(true), None),
            Err(PlanValidationError::PlanReviewMissing)
        );
        let wrong_subject = evidence(
            EvidenceSubject::Spec(SpecVersionRef {
                spec_id: SpecId("spec".into()),
                version: 1,
            }),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        let mut wrong_subject = wrong_subject;
        wrong_subject.accepted = true;
        assert_eq!(
            validate_plan_review(&value, &authorization(true), Some(&wrong_subject)),
            Err(PlanValidationError::PlanReviewMissing)
        );
    }

    #[test]
    fn m2_required_skills_resolve_only_valid_named_entries() {
        let digest = Digest([9; 32]);
        let valid = skills(vec![skill("required", digest, SkillValidation::Valid)]);
        assert_eq!(
            resolve_required_skills(&BTreeSet::from(["required".into()]), &valid),
            Ok(BTreeSet::from([digest]))
        );
        assert!(
            matches!(resolve_required_skills(&BTreeSet::from(["missing".into()]), &valid), Err(DomainError::RequiredSkillUnresolved { name }) if name == "missing")
        );
        let invalid = skills(vec![skill(
            "required",
            digest,
            SkillValidation::Invalid {
                reason: "bad".into(),
            },
        )]);
        assert!(
            matches!(resolve_required_skills(&BTreeSet::from(["required".into()]), &invalid), Err(DomainError::RequiredSkillUnresolved { name }) if name == "required")
        );
    }

    #[test]
    fn m2_input_manifest_covers_stage_required_skill_digests_and_names() {
        let digest = Digest([5; 32]);
        let list = skills(vec![skill("named", digest, SkillValidation::Valid)]);
        let mut stage = workflow_stages().remove(0);
        stage.required_skill_names.insert("named".into());
        let covered = InputManifest {
            required_skill_digests: BTreeSet::from([digest]),
            ..manifest(None)
        };
        assert_eq!(input_manifest_covers_stage(&covered, &stage, &list), Ok(()));
        let missing = InputManifest {
            required_skill_digests: BTreeSet::new(),
            ..manifest(None)
        };
        assert!(matches!(
            input_manifest_covers_stage(&missing, &stage, &list),
            Err(DomainError::RequiredSkillMissing { .. })
        ));
    }

    #[test]
    fn m2_evidence_candidate_pair_sorts_and_rejects_degenerate_pairs() {
        let pair =
            EvidenceSubject::candidate_pair(CandidateId("z".into()), CandidateId("a".into()))
                .unwrap();
        assert_eq!(
            pair,
            EvidenceSubject::CandidatePair {
                left: CandidateId("a".into()),
                right: CandidateId("z".into())
            }
        );
        assert_eq!(
            EvidenceSubject::candidate_pair(CandidateId("same".into()), CandidateId("same".into())),
            Err(DomainError::CandidatePairDegenerate)
        );
    }

    #[test]
    fn m2_evidence_wire_rejects_unsorted_pair_and_preferred_shape_mismatch() {
        let unsorted = serde_json::json!({"candidate_pair":{"left":"z","right":"a"}});
        assert!(serde_json::from_value::<EvidenceSubject>(unsorted).is_err());
        let subject =
            EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into()))
                .unwrap();
        let value = evidence(
            subject,
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Preferred {
                winner: CandidateId("a".into()),
            },
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        assert!(serde_json::from_value::<Evidence>(serde_json::to_value(value).unwrap()).is_ok());
        let non_pair = evidence(
            EvidenceSubject::Candidate(CandidateId("c".into())),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Preferred {
                winner: CandidateId("c".into()),
            },
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        assert!(
            serde_json::from_value::<Evidence>(serde_json::to_value(non_pair).unwrap()).is_err()
        );
        let mut wrong_winner = evidence(
            EvidenceSubject::candidate_pair(CandidateId("a".into()), CandidateId("b".into()))
                .unwrap(),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Preferred {
                winner: CandidateId("other".into()),
            },
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        assert!(Evidence::new(wrong_winner.clone(), Persona::Reviewer).is_err());
        wrong_winner.verdict = EvidenceVerdict::Preferred {
            winner: CandidateId("a".into()),
        };
        assert!(Evidence::new(wrong_winner, Persona::Reviewer).is_ok());
        let plan_subject = EvidenceSubject::Plan {
            plan: PlanId("plan".into()),
            revision: 2,
        };
        assert_eq!(
            serde_json::from_value::<EvidenceSubject>(serde_json::to_value(&plan_subject).unwrap())
                .unwrap(),
            plan_subject,
        );
    }

    #[test]
    fn m2_evidence_admissible_requires_non_builder_completed_origin() {
        let gate = gate("unit", 1, &[Surface::Spec]);
        let ev = evidence(
            EvidenceSubject::Candidate(CandidateId("candidate".into())),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        let origin = job(Persona::Reviewer, None);
        let completed = result(&origin, None, Some(0));
        assert_eq!(
            evidence_admissible(
                &ev,
                &origin,
                &[(completed.clone(), ResultAcceptance::Applied)],
                std::slice::from_ref(&gate)
            ),
            Ok(())
        );
        assert_eq!(
            evidence_admissible(
                &ev,
                &origin,
                &[(completed.clone(), ResultAcceptance::HistoryOnly(vec![]))],
                std::slice::from_ref(&gate)
            ),
            Err(DomainError::EvidenceOriginNotCompleted)
        );
        let mut failed = completed.clone();
        failed.outcome = JobOutcome::Failed(crate::job::FailureClass::OutputInvalid);
        assert_eq!(
            evidence_admissible(
                &ev,
                &origin,
                &[(failed, ResultAcceptance::Applied)],
                std::slice::from_ref(&gate)
            ),
            Err(DomainError::EvidenceOriginNotCompleted)
        );
        let builder = job(Persona::Builder, None);
        assert_eq!(
            evidence_admissible(
                &ev,
                &builder,
                &[(result(&builder, None, Some(0)), ResultAcceptance::Applied)],
                &[gate]
            ),
            Err(DomainError::EvidenceBuilderOrigin)
        );
    }

    #[test]
    fn m2_gate_pass_evidence_requires_zero_terminal_exit_and_known_gate() {
        let mut unit_gate = gate("unit", 1, &[Surface::Spec]);
        let identity = unit_gate.identity();
        let ev = evidence(
            EvidenceSubject::Candidate(CandidateId("candidate".into())),
            EvidenceProducer::Gate { identity },
            EvidenceVerdict::Pass,
            BTreeMap::from([(Surface::Spec, Digest([8; 32]))]),
            Persona::Reviewer,
            "gate",
        );
        let empty_surfaces = evidence(
            EvidenceSubject::Candidate(CandidateId("candidate".into())),
            EvidenceProducer::Gate { identity },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            "gate",
        );
        assert_eq!(
            evidence_surfaces_complete(&empty_surfaces, &unit_gate),
            Err(DomainError::EvidenceSurfacesIncomplete(Surface::Spec))
        );
        let origin = job(Persona::Reviewer, None);
        assert_eq!(
            evidence_admissible(
                &ev,
                &origin,
                &[(result(&origin, None, None), ResultAcceptance::Applied)],
                &[unit_gate.clone()]
            ),
            Err(DomainError::EvidenceOriginNotCompleted)
        );
        assert_eq!(
            evidence_admissible(
                &ev,
                &origin,
                &[(result(&origin, None, Some(2)), ResultAcceptance::Applied)],
                &[unit_gate.clone()]
            ),
            Err(DomainError::EvidenceOriginNotCompleted)
        );
        let mut unknown = unit_gate.clone();
        unknown.revision = GateRevision(2);
        assert!(matches!(
            evidence_admissible(
                &ev,
                &origin,
                &[(result(&origin, None, Some(0)), ResultAcceptance::Applied)],
                &[unknown]
            ),
            Err(DomainError::EvidenceGateUnknown(_))
        ));
        unit_gate.evidence_surfaces.insert(Surface::Base);
        assert_eq!(
            evidence_surfaces_complete(&ev, &unit_gate),
            Err(DomainError::EvidenceSurfacesIncomplete(Surface::Base))
        );
        assert_eq!(
            evidence_surfaces_complete(&ev, &gate("unit", 1, &[Surface::Spec])),
            Ok(())
        );
    }

    #[test]
    fn m2_accept_job_result_compares_build_identity_four_ways() {
        let expected = BuildId(Digest([6; 32]));
        let expected_job = job(Persona::Builder, Some(expected));
        assert_eq!(
            accept_job_result(&expected_job, &result(&expected_job, Some(expected), None)),
            ResultAcceptance::Applied
        );
        assert_eq!(
            accept_job_result(
                &expected_job,
                &result(&expected_job, Some(BuildId(Digest([7; 32]))), None)
            ),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
        );
        assert_eq!(
            accept_job_result(&expected_job, &result(&expected_job, None, None)),
            ResultAcceptance::HistoryOnly(vec![BindingMismatch::BuildId])
        );
        let no_expected = job(Persona::Planner, None);
        assert_eq!(
            accept_job_result(&no_expected, &result(&no_expected, None, None)),
            ResultAcceptance::Applied
        );
    }

    #[test]
    fn s8_stage_contract_digest_unchanged_for_m1_stages() {
        let stage = Stage {
            id: StageId("build".into()),
            persona: Persona::Builder,
            inputs: vec![StageInput::Spec],
            outputs: vec![StageOutput::Candidate],
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };
        let old_stage = serde_json::json!({
            "id":"build", "persona":"builder", "inputs":["spec"],
            "outputs":["candidate"], "required_skill_digests":[]
        });
        assert_eq!(stage.contract_digest(), Digest::of(&old_stage));
    }

    #[test]
    fn v4_input_manifest_digest_unchanged_when_expected_build_none() {
        let input = manifest(None);
        let old_input = serde_json::json!({
            "skill_list_digest":Digest([1;32]), "required_skill_digests":[],
            "seed_inputs":{}, "candidate_input":null,
            "ship_candidate_input":null, "memory_bundle":null
        });
        assert_eq!(input.digest(), Digest::of(&old_input));
        assert!(!serde_json::to_value(&input)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("expected_build"));
    }

    #[test]
    fn m2_acceptance_source_is_exactly_one_and_m1_json_still_loads() {
        let checks = valid_checks();
        let by_job = AcceptanceRecord::new(Some(job_ref()), None, Seq(4), checks.clone()).unwrap();
        assert_eq!(by_job.by_job, Some(job_ref()));
        let by_operation = AcceptanceRecord::new(
            None,
            Some(OperationId("operation".into())),
            Seq(4),
            checks.clone(),
        )
        .unwrap();
        assert!(by_operation.by_job.is_none());
        assert!(AcceptanceRecord::new(None, None, Seq(4), checks.clone()).is_err());
        assert!(AcceptanceRecord::new(
            Some(job_ref()),
            Some(OperationId("operation".into())),
            Seq(4),
            checks
        )
        .is_err());
        let old_json = serde_json::json!({"by_job":{"job":"job","attempt":1},"seq":4,"checks":{
            "commit_exists":true,"lineage_ok":true,"within_allowed_scope":true,"branch_rules_ok":true,"terminal_collected":true
        }});
        let decoded: AcceptanceRecord = serde_json::from_value(old_json.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), old_json);
    }

    #[test]
    fn m2_child_name_default_and_child_authorization_m1_json_load() {
        assert_eq!(ChildName::default(), ChildName(String::new()));
        let old_json = serde_json::json!({"child_claim_authorized":{"child":"child"}});
        assert_eq!(
            serde_json::from_value::<DecisionKind>(old_json).unwrap(),
            DecisionKind::ChildClaimAuthorized {
                child: ClaimId("child".into()),
                name: ChildName::default()
            }
        );
    }

    #[test]
    fn m2_content_manifest_validates_paths_and_hashes_canonically() {
        for invalid in ["", "/absolute", "a/../b", "a\\b", "e\u{301}.md"] {
            assert!(
                ContentManifest::new(
                    "binary".into(),
                    BTreeMap::from([(invalid.into(), Digest([1; 32]))])
                )
                .is_err(),
                "{invalid:?}"
            );
        }
        let first = ContentManifest::new(
            "binary".into(),
            BTreeMap::from([
                ("b.bin".into(), Digest([2; 32])),
                ("a.bin".into(), Digest([1; 32])),
            ]),
        )
        .unwrap();
        let second = ContentManifest::new(
            "binary".into(),
            BTreeMap::from([
                ("a.bin".into(), Digest([1; 32])),
                ("b.bin".into(), Digest([2; 32])),
            ]),
        )
        .unwrap();
        assert_eq!(first.content_hash(), second.content_hash());
        assert!(ContentManifest::new(
            "binary".into(),
            BTreeMap::from([("café.md".into(), Digest([3; 32]))])
        )
        .is_ok());
    }

    #[test]
    fn m2_worktree_apply_accepts_only_intended_created_deleted_chain() {
        let intended = worktree_record()
            .apply(Seq(1), WorktreeEvent::Intended)
            .unwrap();
        let created = intended.apply(Seq(2), WorktreeEvent::Created).unwrap();
        assert!(created.is_created());
        let failed = created
            .apply(
                Seq(3),
                WorktreeEvent::CleanupFailed {
                    reason: "busy".into(),
                },
            )
            .unwrap();
        let failed = failed
            .apply(
                Seq(4),
                WorktreeEvent::CleanupFailed {
                    reason: "busy".into(),
                },
            )
            .unwrap();
        let deleted = failed.apply(Seq(5), WorktreeEvent::Deleted).unwrap();
        assert!(deleted.is_deleted());
        assert!(!deleted.is_created());
        assert!(worktree_record()
            .apply(Seq(1), WorktreeEvent::Created)
            .is_err());
        assert!(intended.apply(Seq(3), WorktreeEvent::Intended).is_err());
        assert!(intended.apply(Seq(3), WorktreeEvent::Deleted).is_err());
        assert!(intended
            .apply(
                Seq(3),
                WorktreeEvent::CleanupFailed {
                    reason: "early".into()
                }
            )
            .is_err());
        assert!(deleted
            .apply(
                Seq(6),
                WorktreeEvent::CleanupFailed {
                    reason: "late".into()
                }
            )
            .is_err());
    }

    #[test]
    fn m2_worktree_cleanup_requires_created_record_and_all_four_conditions() {
        let created = worktree_record()
            .apply(Seq(1), WorktreeEvent::Intended)
            .unwrap()
            .apply(Seq(2), WorktreeEvent::Created)
            .unwrap();
        let all = WorktreeCondition {
            process_exited: true,
            terminal_collected: true,
            output_preserved: true,
            not_referenced: true,
        };
        assert_eq!(worktree_cleanup(&created, &all), WorktreeOutcome::Delete);
        for missing in 0..4 {
            let condition = WorktreeCondition {
                process_exited: missing != 0,
                terminal_collected: missing != 1,
                output_preserved: missing != 2,
                not_referenced: missing != 3,
            };
            assert!(
                matches!(worktree_cleanup(&created, &condition), WorktreeOutcome::Keep { reasons } if reasons.len() == 1)
            );
        }
        assert_eq!(
            worktree_cleanup(&worktree_record(), &all),
            WorktreeOutcome::Keep {
                reasons: vec![WorktreeReason::NotCreated]
            }
        );
        let deleted = created.apply(Seq(3), WorktreeEvent::Deleted).unwrap();
        assert_eq!(
            worktree_cleanup(&deleted, &all),
            WorktreeOutcome::Keep {
                reasons: vec![WorktreeReason::AlreadyDeleted]
            }
        );
        for mask in 0u8..16 {
            let condition = WorktreeCondition {
                process_exited: mask & 1 != 0,
                terminal_collected: mask & 2 != 0,
                output_preserved: mask & 4 != 0,
                not_referenced: mask & 8 != 0,
            };
            assert_eq!(
                worktree_cleanup(&created, &condition) == WorktreeOutcome::Delete,
                mask == 15
            );
        }
    }

    #[test]
    fn m2_classify_directory_distinguishes_unregistered_and_interrupted_intents() {
        assert_eq!(
            classify_directory("/tmp/unknown", true, &[]),
            Err(WorktreeOutcome::Keep {
                reasons: vec![WorktreeReason::NotRegistered]
            })
        );
        let intended = worktree_record()
            .apply(Seq(1), WorktreeEvent::Intended)
            .unwrap();
        assert_eq!(
            classify_directory(&intended.intent.path, true, std::slice::from_ref(&intended)),
            Ok(WorktreeEvent::Created)
        );
        let intended_path = intended.intent.path.clone();
        assert_eq!(
            classify_directory(&intended_path, false, &[intended]),
            Ok(WorktreeEvent::Deleted)
        );
    }

    #[test]
    fn m2_cleanup_zero_reports_remaining_worktrees_branches_and_temporary_refs() {
        assert!(cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::new(),
            temporary_refs: BTreeSet::new()
        })
        .is_ok());
        let created = worktree_record()
            .apply(Seq(1), WorktreeEvent::Intended)
            .unwrap()
            .apply(Seq(2), WorktreeEvent::Created)
            .unwrap();
        assert!(cleanup_zero(&WorktreeFacts {
            worktrees: vec![created],
            local_branches: BTreeSet::new(),
            temporary_refs: BTreeSet::new()
        })
        .is_err());
        assert!(cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::from([BranchName("branch".into())]),
            temporary_refs: BTreeSet::new()
        })
        .is_err());
        assert!(cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::new(),
            temporary_refs: BTreeSet::from(["refs/tmp".into()])
        })
        .is_err());
        assert!(cleanup_zero(&WorktreeFacts {
            worktrees: Vec::new(),
            local_branches: BTreeSet::from([BranchName("branch".into())]),
            temporary_refs: BTreeSet::from(["refs/tmp".into()])
        })
        .is_err());
    }

    #[test]
    fn m2_candidate_ref_required_tracks_acceptance_evidence_and_child_output() {
        let plain = candidate(false);
        assert!(!candidate_ref_required(&plain, &[], &[]));
        assert!(candidate_ref_required(&candidate(true), &[], &[]));
        let ev = evidence(
            EvidenceSubject::Candidate(plain.id.clone()),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        assert!(candidate_ref_required(&plain, &[ev], &[]));
        let child = crate::facts::ChildClaimFact {
            id: ClaimId("child".into()),
            name: ChildName("child".into()),
            closure: None,
            terminal_candidate: Some(plain.id.clone()),
        };
        assert!(candidate_ref_required(&plain, &[], &[child]));
    }

    #[test]
    fn m2_candidate_ref_recyclable_checks_claim_parent_retention_and_references() {
        let candidate = candidate(false);
        let record = candidate_ref(&candidate);
        let mut facts = closed_facts();
        assert_eq!(candidate_ref_recyclable(&record, &facts, None, 100), Ok(()));
        facts.claim.closure = None;
        assert_eq!(
            candidate_ref_recyclable(&record, &facts, None, 100),
            Err(CandidateRefRetainReason::ClaimOpen)
        );
        facts = closed_facts();
        let early = CandidateRefRecord {
            retain_until_unix: Some(101),
            ..record.clone()
        };
        assert_eq!(
            candidate_ref_recyclable(&early, &facts, None, 100),
            Err(CandidateRefRetainReason::RetentionNotExpired)
        );
        let mut referenced = evidence(
            EvidenceSubject::Candidate(candidate.id.clone()),
            EvidenceProducer::Reviewer { round: 1 },
            EvidenceVerdict::Pass,
            BTreeMap::new(),
            Persona::Reviewer,
            "reviewer",
        );
        referenced.id = EvidenceId("referring-evidence".into());
        facts.evidence.push(referenced);
        assert_eq!(
            candidate_ref_recyclable(&record, &facts, None, 100),
            Err(CandidateRefRetainReason::ReferencedByEvidence(EvidenceId(
                "referring-evidence".into()
            )))
        );
        facts.evidence.clear();
        facts.children.push(crate::facts::ChildClaimFact {
            id: ClaimId("child".into()),
            name: ChildName("child".into()),
            closure: None,
            terminal_candidate: Some(candidate.id.clone()),
        });
        assert_eq!(
            candidate_ref_recyclable(&record, &facts, None, 100),
            Err(CandidateRefRetainReason::ReferencedByChildClaim(ClaimId(
                "child".into()
            )))
        );
        facts.children.clear();
        facts.claim.parent = Some(ClaimId("parent".into()));
        assert_eq!(
            candidate_ref_recyclable(&record, &facts, Some(false), 100),
            Err(CandidateRefRetainReason::ParentClaimOpen(ClaimId(
                "parent".into()
            )))
        );
    }

    #[test]
    fn m2_worktree_intent_binds_builder_branch_read_only_and_ship_ref() {
        let builder = job_ref();
        let builder_stage = workflow_stages().remove(0);
        let intent = worktree_intent_for(
            &builder,
            &builder_stage,
            &ClaimId("claim".into()),
            None,
            "/tmp/root",
        );
        assert_eq!(
            intent.branch,
            Some(BranchName("thala/claim/build/1".into()))
        );
        assert_eq!(intent.id, WorktreeId("job@1".into()));
        let reviewer = workflow_stages().remove(1);
        assert_eq!(
            worktree_intent_for(
                &builder,
                &reviewer,
                &ClaimId("claim".into()),
                None,
                "/tmp/root"
            )
            .branch,
            None
        );
        let mut integration = reviewer;
        integration.inputs = vec![StageInput::ShipCandidate];
        let sc = ShipCandidateId("ship".into());
        assert_eq!(
            worktree_intent_for(
                &builder,
                &integration,
                &ClaimId("claim".into()),
                Some(&sc),
                "/tmp/root"
            )
            .temp_ref,
            Some("refs/thala/ship/claim/ship".into())
        );
    }

    #[test]
    fn m2_independent_review_count_deduplicates_by_the_selected_identity() {
        let make = |job_name: &str, harness: &str, model_name: &str| {
            let mut value = evidence(
                EvidenceSubject::Candidate(CandidateId("c".into())),
                EvidenceProducer::Reviewer { round: 1 },
                EvidenceVerdict::Pass,
                BTreeMap::new(),
                Persona::Reviewer,
                model_name,
            );
            value.origin = JobRef {
                job: JobId(job_name.into()),
                attempt: 1,
            };
            value.provenance.agent_model.harness = harness.into();
            value.accepted = true;
            value
        };
        let values = vec![
            make("j1", "a", "m1"),
            make("j2", "a", "m1"),
            make("j3", "b", "m1"),
            make("j4", "b", "m2"),
        ];
        assert_eq!(
            independent_review_count(&values, IndependenceRequirement::None),
            4
        );
        assert_eq!(
            independent_review_count(&values, IndependenceRequirement::DifferentAgentModel),
            3
        );
        assert_eq!(
            independent_review_count(&values, IndependenceRequirement::DifferentHarness),
            2
        );
        let mut ignored = values.clone();
        ignored[0].accepted = false;
        assert_eq!(
            independent_review_count(&ignored, IndependenceRequirement::None),
            3
        );
    }
}
use crate::ids::{BranchName, ClaimId, DomainError, Seq, ShipCandidateId, WorktreeId};
use crate::job::JobRef;
use crate::persona::Persona;
use crate::plan::{Stage, StageInput};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeIntent {
    pub id: WorktreeId,
    pub job: JobRef,
    pub claim: ClaimId,
    pub path: String,
    pub branch: Option<BranchName>,
    pub temp_ref: Option<String>,
}

pub fn worktree_intent_for(
    job: &JobRef,
    stage: &Stage,
    claim: &ClaimId,
    ship_candidate: Option<&ShipCandidateId>,
    root: &str,
) -> WorktreeIntent {
    let id = WorktreeId(format!("{}@{}", job.job, job.attempt));
    let path = format!(
        "{}/{}/{}/{}",
        root.trim_end_matches('/'),
        claim,
        job.job,
        job.attempt
    );
    let branch = (stage.persona == Persona::Builder)
        .then(|| BranchName(format!("thala/{}/{}/{}", claim, stage.id, job.attempt)));
    let temp_ref = stage
        .inputs
        .iter()
        .any(|input| matches!(input, StageInput::ShipCandidate))
        .then(|| ship_candidate.map(|candidate| format!("refs/thala/ship/{claim}/{candidate}")))
        .flatten();
    WorktreeIntent {
        id,
        job: job.clone(),
        claim: claim.clone(),
        path,
        branch,
        temp_ref,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeEvent {
    Intended,
    Created,
    Deleted,
    CleanupFailed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRecord {
    pub intent: WorktreeIntent,
    pub events: Vec<(Seq, WorktreeEvent)>,
}

impl WorktreeRecord {
    pub fn is_created(&self) -> bool {
        self.events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Created))
            && !self.is_deleted()
    }

    pub fn is_deleted(&self) -> bool {
        self.events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Deleted))
    }

    pub fn apply(&self, seq: Seq, event: WorktreeEvent) -> Result<WorktreeRecord, DomainError> {
        if self.events.last().is_some_and(|(last, _)| seq <= *last) {
            return Err(DomainError::WorktreeEventIllegal);
        }
        let has_intended = self
            .events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Intended));
        let has_created = self
            .events
            .iter()
            .any(|(_, event)| matches!(event, WorktreeEvent::Created));
        let has_deleted = self.is_deleted();
        let valid = match event {
            WorktreeEvent::Intended => self.events.is_empty(),
            WorktreeEvent::Created => has_intended && !has_created && !has_deleted,
            WorktreeEvent::Deleted => has_created && !has_deleted,
            WorktreeEvent::CleanupFailed { .. } => has_created && !has_deleted,
        };
        if !valid {
            return Err(DomainError::WorktreeEventIllegal);
        }
        let mut updated = self.clone();
        updated.events.push((seq, event));
        Ok(updated)
    }
}

pub fn worktree_apply(
    record: &WorktreeRecord,
    seq: Seq,
    event: WorktreeEvent,
) -> Result<WorktreeRecord, DomainError> {
    record.apply(seq, event)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCondition {
    pub process_exited: bool,
    pub terminal_collected: bool,
    pub output_preserved: bool,
    pub not_referenced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeReason {
    ProcessStillRunning,
    TerminalNotCollected,
    OutputNotPreserved,
    StillReferenced,
    NotCreated,
    AlreadyDeleted,
    NotRegistered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeOutcome {
    Delete,
    Keep { reasons: Vec<WorktreeReason> },
}

pub fn worktree_cleanup(record: &WorktreeRecord, cond: &WorktreeCondition) -> WorktreeOutcome {
    if record.is_deleted() {
        return WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::AlreadyDeleted],
        };
    }
    if !record.is_created() {
        return WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotCreated],
        };
    }
    let mut reasons = Vec::new();
    if !cond.process_exited {
        reasons.push(WorktreeReason::ProcessStillRunning);
    }
    if !cond.terminal_collected {
        reasons.push(WorktreeReason::TerminalNotCollected);
    }
    if !cond.output_preserved {
        reasons.push(WorktreeReason::OutputNotPreserved);
    }
    if !cond.not_referenced {
        reasons.push(WorktreeReason::StillReferenced);
    }
    if reasons.is_empty() {
        WorktreeOutcome::Delete
    } else {
        WorktreeOutcome::Keep { reasons }
    }
}

pub fn classify_directory(
    path: &str,
    exists: bool,
    records: &[WorktreeRecord],
) -> Result<WorktreeEvent, WorktreeOutcome> {
    let Some(record) = records.iter().find(|record| record.intent.path == path) else {
        return Err(WorktreeOutcome::Keep {
            reasons: vec![WorktreeReason::NotRegistered],
        });
    };
    let has_created = record
        .events
        .iter()
        .any(|(_, event)| matches!(event, WorktreeEvent::Created));
    if has_created || record.is_deleted() {
        return Err(WorktreeOutcome::Keep {
            reasons: vec![if record.is_deleted() {
                WorktreeReason::AlreadyDeleted
            } else {
                WorktreeReason::NotCreated
            }],
        });
    }
    if exists {
        Ok(WorktreeEvent::Created)
    } else {
        Ok(WorktreeEvent::Deleted)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeFacts {
    pub worktrees: Vec<WorktreeRecord>,
    pub local_branches: BTreeSet<BranchName>,
    pub temporary_refs: BTreeSet<String>,
}

pub fn cleanup_zero(facts: &WorktreeFacts) -> Result<(), Vec<String>> {
    let mut residuals: Vec<String> = facts
        .worktrees
        .iter()
        .filter(|record| record.is_created())
        .map(|record| format!("worktree:{}", record.intent.path))
        .collect();
    residuals.extend(
        facts
            .local_branches
            .iter()
            .map(|branch| format!("branch:{branch}")),
    );
    residuals.extend(
        facts
            .temporary_refs
            .iter()
            .map(|reference| format!("ref:{reference}")),
    );
    if residuals.is_empty() {
        Ok(())
    } else {
        Err(residuals)
    }
}
