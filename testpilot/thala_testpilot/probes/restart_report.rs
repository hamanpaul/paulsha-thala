use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;
use thala_domain::authorization::AgentModel;
use thala_domain::digest::Digest;
use thala_domain::ids::{ClaimId, JobId, ReservationId, StageId};
use thala_domain::job::{InputManifest, Job, JobRef, JobState, RuntimeEnvelope, Shell};
use thala_domain::persona::Persona;
fn next(seed: &mut u64, bound: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % bound
}
fn random_cases() {
    let mut seed = 0xc9d337b2adad1517;

    for _ in 0..32_768 {
        let mut jobs = Vec::new();
        let mut exits = BTreeMap::new();
        let mut rs = Vec::new();
        let lim = 1 + next(&mut seed, 15);
        for _ in 0..next(&mut seed, 31) {
            rs.push((
                next(&mut seed, lim).to_string(),
                next(&mut seed, lim).to_string(),
            ));
        }
        for _ in 0..next(&mut seed, 65) {
            let before = next(&mut seed, lim + 1).to_string();
            let after = next(&mut seed, lim + 1).to_string();
            let name = format!("j{}", next(&mut seed, 8));
            let attempt = match next(&mut seed, 11) {
                0 => u32::MAX,
                1 => u32::MAX - 1,
                n => (n % 4) as u32,
            };
            let state = match next(&mut seed, 8) {
                0 => JobState::Ready,
                1 => JobState::Terminal { collected: true },
                2 => JobState::Terminal { collected: false },
                3 | 4 => JobState::Launched(envelope(&before, &name)),
                _ => JobState::Launched(envelope(&after, &name)),
            };
            let mut j = job(
                &name,
                attempt,
                state,
                if next(&mut seed, 5) == 0 {
                    None
                } else {
                    Some(&before)
                },
            );
            j.claim = ClaimId::from(format!("c{}", next(&mut seed, 4)));
            j.stage = StageId::from(format!("s{}", next(&mut seed, 3)));
            j.current = next(&mut seed, 2) == 0;
            if next(&mut seed, 2) == 1 {
                exits.insert(j.r#ref.clone(), "tree_exited".to_string());
            }
            jobs.push(j);
        }

        println!("{}", lost(jobs, &exits, &rs));
    }
}
fn lost(jobs: Vec<Job>, exits: &BTreeMap<JobRef, String>, rs: &[(String, String)]) -> u32 {
    let mut data = Collected::default();
    for j in jobs {
        push(&mut data, j);
    }
    count(&data, exits, rs)
}
fn database(args: &[String], n: usize) {
    let path = std::path::Path::new(&args[3]);
    if args[1] == "seed" {
        assert!(!path.exists());
        let conn = thala_store::connection::open_in_memory().unwrap();
        seed(
            &conn,
            n,
            args[4].parse().unwrap(),
            Some(args[5].parse().unwrap()),
        );
        conn.execute("VACUUM INTO ?1", [&args[3]]).unwrap();
        return;
    }
    let start = Instant::now();
    let c = thala_store::connection::open_read_only(path).unwrap();
    let mut data = Collected::default();
    let mut exits = BTreeMap::new();
    let mut stmt = c
        .prepare("SELECT claim_id FROM claims ORDER BY claim_id")
        .unwrap();
    let claims = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for name in claims {
        let id = ClaimId::from(name);
        load(&c, &id, &mut data);
        exits.extend(thala_store::facts::load_process_tree_exits(&c, &id).unwrap());
    }
    let rs = (0..=n)
        .map(|i| (format!("{i}-runtime"), format!("{}-runtime", i + 1)))
        .collect::<Vec<_>>();
    let result = count(&data, &exits, &rs);
    eprintln!("{}", start.elapsed().as_nanos());
    println!("{result}");
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.len() <= 1 {
        return random_cases();
    }
    let key = &args[1];
    let n: usize = args[2].parse().unwrap();
    if key == "db" || key == "seed" {
        return database(&args, n);
    }
    let mut rs = Vec::new();
    let mut data = Collected::default();
    let start = Instant::now();
    let mut exits = BTreeMap::new();
    if key != "restarts" {
        rs.push(("a".to_string(), "b".to_string()))
    }
    for i in 0..n {
        let name = format!("j{i:08}");
        let mut j = if key == "restarts" {
            let from = format!("r{i:08}");
            let to = format!("r{:08}", i + 1);
            rs.push((from.clone(), to));
            launched(&name, 1, &from)
        } else {
            launched(&name, 1, "a")
        };
        if key == "exits" || key == "retry" {
            exits.insert(j.r#ref.clone(), "tree_exited".to_string());
            if key == "exits" {
                j.stage = StageId::from(format!("s{i:08}"))
            } else {
                j.r#ref.attempt = i as u32;
                exits.insert(j.r#ref.clone(), "tree_exited".to_string());
            }
        }
        push(&mut data, j);
    }

    let result = count(&data, &exits, &rs);
    eprintln!("{}", start.elapsed().as_nanos());
    println!("{result}");
}
