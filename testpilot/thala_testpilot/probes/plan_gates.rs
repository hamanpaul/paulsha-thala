use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use std::time::Instant;
use thala_domain::{
    candidate::Surface,
    digest::Digest,
    gate::{bootstrap_gate_pins, Gate},
    ids::*,
    persona::Persona,
    plan::*,
    ship_candidate::MergeStrategy,
    skill::{SkillListEntry, SkillListSnapshot, SkillValidation},
    spec::*,
    workflow::*,
};

fn test_satisfy_until_done() -> Workflow {
    Workflow {
        kind: WorkflowKind::SatisfyUntilDone,
        version: 1,
        producers: vec![
            ProducerRole {
                name: "build".to_owned(),
                persona: Persona::Builder,
                input: ProducerInput::Spec,
                output: ProducerOutput::Candidate,
            },
            ProducerRole {
                name: "review".to_owned(),
                persona: Persona::Reviewer,
                input: ProducerInput::CandidateOf("build".to_owned()),
                output: ProducerOutput::Review,
            },
        ],
        children: Vec::new(),
        fan_in: FanIn::AllOf {
            of: BTreeSet::from([FanInSet::Producers]),
        },
        params: KindParams::SatisfyUntilDone {},
        bindings: vec![ArtifactEvidenceBinding {
            from: BindingSource::Producer("build".to_owned()),
            satisfies: vec![AcceptanceCriterionId("AC-1".to_owned())],
        }],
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

fn skills(entries: Vec<SkillListEntry>) -> SkillListSnapshot {
    SkillListSnapshot {
        entries,
        scanned_seq: Seq(1),
        source: None,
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

fn main() {
    let wf = test_satisfy_until_done();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        let mut seed = 22318140933u64;
        let mut rnd = |limit: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 32) as usize % limit
        };

        for i in 0..4096 {
            let gs = (0..rnd(18))
                .map(|_| {
                    let mut g = gate(&format!("id{}", rnd(6)), rnd(4) as u32, &[Surface::Spec]);
                    g.ship_required = rnd(4) == 0;
                    g
                })
                .collect::<Vec<_>>();
            let mut sources = BTreeMap::new();
            for g in &gs {
                if rnd(4) != 0 {
                    sources.insert(g.identity(), CommitId::from(format!("ref{}", rnd(4))));
                }
            }
            let old_plan = plan(
                &wf,
                (0..rnd(13))
                    .map(|_| {
                        pin(&gate(
                            &format!("id{}", rnd(8)),
                            rnd(4) as u32,
                            &[Surface::Spec],
                        ))
                    })
                    .collect(),
                workflow_stages(),
            );
            let previous = (rnd(4) != 0).then_some(&old_plan);
            let pins = (0..rnd(18))
                .map(|_| {
                    if !gs.is_empty() && rnd(2) == 0 {
                        pin(&gs[rnd(gs.len())])
                    } else {
                        pin(&gate(
                            &format!("id{}", rnd(8)),
                            rnd(4) as u32,
                            &[Surface::Spec],
                        ))
                    }
                })
                .collect();
            let list = skills(
                (0..rnd(10))
                    .map(|_| {
                        skill(
                            &format!("s{}", rnd(4)),
                            Digest([rnd(4) as u8; 32]),
                            if rnd(5) == 0 {
                                SkillValidation::Invalid {
                                    reason: "missing".into(),
                                }
                            } else {
                                SkillValidation::Valid
                            },
                        )
                    })
                    .collect(),
            );
            let mut cur = plan(&wf, pins, workflow_stages());
            cur.planning_risk.modifies_gate_infrastructure = rnd(3) == 0;
            if rnd(2) == 0 {
                cur.skill_list_digest = list.list_digest();
            }
            cur.stages.truncate(rnd(4));
            for stage in &mut cur.stages {
                stage.required_skill_names = (0..rnd(5)).map(|_| format!("s{}", rnd(6))).collect();
                stage.required_skill_digests =
                    (0..rnd(3)).map(|_| Digest([rnd(5) as u8; 32])).collect();
            }
            let sp = spec(
                (0..rnd(10))
                    .map(|n| criterion(&format!("AC{n}"), &format!("id{}", rnd(7))))
                    .collect(),
            );
            let boot = bootstrap_gate_pins(&gs, &sp);
            let seen = std::cell::RefCell::new(Vec::new());
            let on_target = |s: &CommitId| {
                let mut v = seen.borrow_mut();
                v.push(s.clone());
                s.as_ref() != "ref3" && v.len() % 4 != 1
            };

            let out = validate_plan_against_gates(
                &cur, previous, &gs, &sources, &on_target, &list, &sp, &wf,
            );
            println!("{i} {boot:?} {out:?} {:?}", seen.into_inner());
        }
        return;
    }
    let kind = &args[0];
    let n = args[1].parse::<usize>().unwrap();
    let iters = args[2].parse::<usize>().unwrap();
    let gates = (0..if kind == "skill" { 2 } else { n })
        .map(|i| {
            let mut g = gate(&format!("id{i:05}"), 3, &[Surface::Spec]);
            g.ship_required = true;
            g
        })
        .collect::<Vec<_>>();
    let sources = gates
        .iter()
        .map(|g| (g.identity(), CommitId::from("main")))
        .collect::<BTreeMap<_, _>>();
    let sp = spec(
        gates
            .iter()
            .map(|g| criterion(g.id.as_ref(), g.id.as_ref()))
            .collect(),
    );
    let list = skills(
        (0..if kind == "skill" { n } else { 2 })
            .map(|n| {
                skill(
                    &format!("s{n}"),
                    Digest([n as u8; 32]),
                    SkillValidation::Valid,
                )
            })
            .collect(),
    );
    let mut p = plan(
        &wf,
        gates.iter().rev().map(pin).collect(),
        workflow_stages(),
    );
    if kind == "skill" {
        while p.stages.len() < n {
            p.stages.push(p.stages[0].clone());
        }
        for (i, s) in p.stages.iter_mut().enumerate() {
            s.required_skill_names.insert(format!("s{}", i % n));
            s.required_skill_digests.insert(Digest([(i % n) as u8; 32]));
        }
    }
    p.skill_list_digest = list.list_digest();
    let now = Instant::now();
    for _ in 0..iters {
        if kind == "boot" {
            assert_eq!(
                black_box(bootstrap_gate_pins(black_box(&gates), &sp))
                    .unwrap()
                    .len(),
                n
            );
        } else {
            black_box(validate_plan_against_gates(
                black_box(&p),
                Some(&p),
                &gates,
                &sources,
                &|_| true,
                &list,
                &sp,
                &wf,
            ))
            .unwrap();
        }
    }
    println!("{iters} {}", now.elapsed().as_nanos());
}
