use std::collections::{BTreeMap, BTreeSet};
use std::hint::black_box;
use std::time::Instant;
use thala_domain::digest::Digest;
use thala_domain::ids::{DomainError, Seq, StageId};
use thala_domain::job::{
    input_manifest_covers_stage, stage_required_skill_digests_with_adopted, InputManifest,
};
use thala_domain::persona::Persona;
use thala_domain::plan::{Stage, StageInput, StageOutput};
use thala_domain::skill::{SkillListEntry, SkillListSnapshot, SkillValidation};
fn run(
    s: &Stage,
    l: &SkillListSnapshot,
    a: Option<&SkillListSnapshot>,
    with_digest: bool,
) -> Result<Digest, DomainError> {
    let pins = stage_required_skill_digests_with_adopted(s, l, a)?;
    let manifest = InputManifest {
        skill_list_digest: if with_digest {
            l.list_digest()
        } else {
            Digest([0; 32])
        },
        required_skill_digests: pins,
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    let m = InputManifest::new(manifest, l)?;
    if with_digest && a.is_none() {
        input_manifest_covers_stage(&m, s, l)?;
    }
    Ok(m.digest())
}
fn fixture(n: usize, q: usize, seed: usize) -> (Stage, SkillListSnapshot, SkillListSnapshot) {
    let mut v = vec![];
    for i in 0..n {
        let name = format!("k{i:07}");
        let digest = Digest::of(&i);
        v.push(SkillListEntry {
            name,
            description: "short skill description".to_owned(),
            digest,
            validation: SkillValidation::Valid,
        });
    }
    let mut names = BTreeSet::new();
    let mut pins = BTreeSet::new();
    for (i, e) in v.iter().rev().take(q).enumerate() {
        names.insert(e.name.clone());
        if i % 3 == 0 {
            pins.insert(e.digest);
        }
    }
    if seed % 2 == 1 {
        v.reverse();
    }
    if n > 0 && seed % 3 == 1 {
        v.rotate_left(seed % n);
    }
    let adopted = SkillListSnapshot {
        entries: v.clone(),
        scanned_seq: Seq(1),
        source: None,
    };
    if seed > 1 && n > 0 {
        let i = (seed * 71) % n;
        let j = (seed * 47 + 3) % n;
        let mut duplicate = v[i].clone();
        duplicate.validation = SkillValidation::Invalid {
            reason: format!("invalid-{i}"),
        };
        match (seed / 2) % 10 {
            0 => v.push(duplicate),
            1 => v.insert(0, duplicate),
            2 => v[i].digest = v[j].digest,
            3 => v[i].name = v[j].name.clone(),
            4 => {
                v[i].validation = duplicate.validation;
                v[i].digest = v[j].digest;
            }
            5 => {
                v.remove(i);
            }
            6 => {
                v[i].digest = Digest::of(&(n + i));
            }
            7 => {
                pins.insert(Digest::of(&(n + j)));
            }
            8 => {
                names.insert("missing".to_owned());
            }
            _ => {
                names.clear();
                pins.insert(Digest::of(&(n + j)));
            }
        }
    }
    let latest = SkillListSnapshot {
        entries: v,
        scanned_seq: Seq(2),
        source: None,
    };
    let s = Stage {
        id: StageId::from("planning"),
        persona: Persona::Planner,
        inputs: vec![StageInput::Spec],
        outputs: vec![StageOutput::Plan],
        required_skill_digests: pins,
        required_skill_names: names,
    };
    (s, latest, adopted)
}
fn main() {
    let args = std::env::args()
        .skip(1)
        .map(|s| s.parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    if args.is_empty() {
        for n in [0, 1, 8, 9, 32, 33, 65, 128, 256] {
            for q in [0, 1, 8, 9, 16, n / 2, n] {
                for seed in 0..40 {
                    let (s, l, a) = fixture(n, q, seed);
                    for adopted in [None, Some(&a)] {
                        println!(
                            "{n} {q} {seed} {} {:?}",
                            adopted.is_some(),
                            run(&s, &l, adopted, true)
                        );
                    }
                }
            }
        }
        return;
    }
    let [n, q, seed, iters, use_list, with_digest]: [usize; 6] = args.try_into().unwrap();
    let (s, l, a) = fixture(n, q, seed);
    let start = Instant::now();
    let mut r = Digest([0; 32]);
    for _ in 0..iters {
        r = black_box(
            run(
                black_box(&s),
                black_box(&l),
                (use_list != 0).then_some(&a),
                with_digest != 0,
            )
            .unwrap(),
        );
    }
    println!("{} {r}", start.elapsed().as_nanos() / iters as u128);
}
