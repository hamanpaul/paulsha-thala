use std::{collections::BTreeSet, hint::black_box};
use thala_domain::{
    budget::Units,
    digest::Digest,
    facts::ClaimFacts,
    ids::{AcceptanceCriterionId, ChildName, ClaimId, DecisionId, Seq},
    persona::Persona,
    plan::{AcceptanceProducer, Plan, Stage, StageInput, StageOutput},
};
use thala_testkit::builders::ClaimFactsBuilder;
fn wp16_spawn_record(
    parent: &ClaimId,
    child: &ClaimId,
    name: &str,
) -> thala_domain::child_claim::ChildClaimSpawnRecord {
    thala_domain::child_claim::ChildClaimSpawnRecord {
        child: child.clone(),
        parent: parent.clone(),
        name: thala_domain::ids::ChildName::from(name),
        source: thala_domain::child_claim::ChildAuthorizationSourceKind::ParentAllowance,
        decision: DecisionId::from("wp16-child-authorized"),
        child_authorization_digest: Digest::of("wp16-child-authorization"),
        parent_authorization_version: 1,
        budget_units: Units(30),
        parent_reservation: thala_domain::ids::ReservationId::from(format!("hold:{child}")),
        intent_digest: Digest::of("wp16-child-intent"),
        recorded_unix: 1,
        recorded_seq: Seq(1),
    }
}
fn setup(f: &mut ClaimFacts, p: &mut Plan, n: usize, seed: usize, kind: usize) {
    let mut x = seed as u64 + 7919;
    let mut rand = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 26) as usize
    };
    let i = p
        .stages
        .iter()
        .position(|s| s.persona == Persona::Builder && s.outputs.contains(&StageOutput::Candidate))
        .unwrap();
    let stage = &mut p.stages[i];
    stage.inputs.clear();
    p.acceptance_mapping.clear();
    f.child_spawns.clear();
    let prefix = |j| format!("child-{j:05}");
    let mut id = |j| if kind == 0 { rand() % (n + 2) } else { j };
    let mut a = n;
    let mut b = n;
    let mut c = n;
    if kind == 0 {
        a = seed % (n + 1);
        b = (seed * 5 + 7) % (n + 4);
        c = seed * 3 % (n + 9)
    }
    if kind == 2 {
        b = n.min(1)
    }
    if kind == 3 {
        c = n.min(1)
    }
    if kind == 4 {
        a = n.min(1)
    }
    for j in 0..a {
        stage
            .inputs
            .push(StageInput::ChildOutput(ChildName::from(prefix(id(j)))));
    }
    for j in 0..b {
        p.acceptance_mapping.insert(
            AcceptanceCriterionId::from(format!("ac-{j:05}")),
            AcceptanceProducer::ChildClaim(ChildName::from(prefix(id(j)))),
        );
    }
    for j in (0..c).rev() {
        f.child_spawns.push(wp16_spawn_record(
            &f.claim.id,
            &ClaimId::from(format!("id-{j}")),
            &prefix(id(j)),
        ));
    }
}
fn main() {
    let mut f = ClaimFactsBuilder::development_m2()
        .accepted_candidate("tree", "T0")
        .build();
    let mut p = f.plan.take().unwrap();
    for i in 0..4096 {
        setup(&mut f, &mut p, i % 97, i, 0);
        assert_eq!(
            old::spawned_integrator_child_names(&f, &p),
            new::spawned_integrator_child_names(&f, &p),
            "i={i}"
        );
    }
    println!("4096");
    for (n, k, r) in [
        (1, 1, 5000),
        (4, 1, 1200),
        (32, 1, 301),
        (128, 1, 50),
        (1024, 1, 2),
        (4096, 1, 1),
        (4096, 2, 10),
        (4096, 3, 10),
        (4096, 4, 10),
    ] {
        setup(&mut f, &mut p, n, 0, k);
        let check = old::spawned_integrator_child_names(&f, &p);
        assert_eq!(check, new::spawned_integrator_child_names(&f, &p));
        if k == 1 {
            assert_eq!(check.unwrap().len(), n);
        }
        let mut samples = [vec![], vec![]];
        for i in 0..9 {
            for j in [i % 2, 1 - i % 2] {
                let start = cpu();
                if j == 0 {
                    for _ in 0..r {
                        black_box(old::spawned_integrator_child_names(
                            black_box(&f),
                            black_box(&p),
                        ));
                    }
                } else {
                    for _ in 0..r {
                        black_box(new::spawned_integrator_child_names(
                            black_box(&f),
                            black_box(&p),
                        ));
                    }
                }
                samples[j].push(u128::from(cpu() - start) / r);
            }
        }
        for v in &mut samples {
            v.sort_unstable()
        }
        println!("{n}-{k} {} {}", samples[0][4], samples[1][4]);
    }
}
