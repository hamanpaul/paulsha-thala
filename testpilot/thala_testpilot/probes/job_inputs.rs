use rusqlite::Connection;
use sha2::{Digest, Sha256};
use std::{hint::black_box, time::Instant};
use thala_domain::ids::ClaimId;
use thala_store::facts::load_jobs;

fn data(n: usize) -> Connection {
    let c = thala_store::connection::open_in_memory().unwrap();
    seed(&c, n, 1, Some(n));
    // 在暫存表注入異常資料，原始 schema 與觸發器維持不變。
    c.execute_batch(
        "CREATE TEMP TABLE jobs AS SELECT * FROM main.jobs;
        CREATE INDEX temp.jobs_claim_stage ON jobs(claim_id,stage_id,attempt);",
    )
    .unwrap();
    c
}

fn check_inputs() {
    let c = data(6);
    let id = ClaimId::from("c1");
    let input: String = c
        .query_row("SELECT input_manifest_json FROM jobs LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let fields = [
        "job_id",
        "attempt",
        "stage_id",
        "persona",
        "agent_harness",
        "agent_model",
        "shell",
        "stage_contract_digest",
        "input_manifest_json",
        "reservation_id",
        "generation",
        "state",
        "is_current",
        "terminal_collected",
        "runtime_instance_id",
        "pid",
        "process_start_time",
        "process_group_id",
        "nonce",
    ];
    for case in 0..2048 {
        let k = case / 8;
        let mut value = if k % 2 == 0 {
            input.clone()
        } else {
            input.replace("e3", "a8")
        };
        let width = [0, 512, 1023, 1024, 1025, 2048, 4096, 0][k % 8];
        if width > value.len() {
            value.push_str(&" ".repeat(width - value.len()));
        }
        match case % 8 {
            1 => value.push('x'),
            2 => value = value.replace("seed_inputs", "unknown"),
            3 => value = value.replace("null", r#""invalid""#),
            4 => value = value.replace("e3", "fg"),
            5 => {
                value.pop();
            }
            6 => value = format!(r#"{{"child_inputs":{{"項目":"example"}},{}"#, &value[1..]),
            _ => {}
        }
        c.execute_batch("SAVEPOINT input").unwrap();
        c.execute(
            "UPDATE jobs SET input_manifest_json=?1 WHERE created_seq BETWEEN 2 AND 5",
            [&value],
        )
        .unwrap();
        let field = fields[k % fields.len()];
        let expr = [
            "NULL",
            "x'ff'",
            "-1",
            "'\\u0061'",
            "1.6",
            "CAST(x'ff' AS TEXT)",
            "'invalid'",
            field,
        ][(k / fields.len()) % 8];
        let at = if case % 2 == 0 { 4 } else { 2 };
        c.execute(
            &format!("UPDATE jobs SET {field}={expr} WHERE created_seq={at}"),
            [],
        )
        .unwrap();
        match load_jobs(&c, &id) {
            Ok(jobs) => println!("{:x}", Sha256::digest(serde_json::to_vec(&jobs).unwrap())),
            Err(err) => println!("{err:?}"),
        }
        c.execute_batch("ROLLBACK TO input; RELEASE input").unwrap();
    }
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return check_inputs();
    }
    let n = args[1].parse().unwrap();
    let reps = args[2].parse::<usize>().unwrap();
    let c = data(n);
    let change=match args[0].as_str(){
        "same"=>"input_manifest_json",
        "unique"=>"json_set(input_manifest_json,'$.candidate_input',job_id)",
        "groups"=>"json_set(input_manifest_json,'$.candidate_input',printf('candidate-%d',created_seq/8))",
        "nested"=>"json_set(input_manifest_json,'$.seed_inputs',json_object('x',stage_contract_digest,'y',stage_contract_digest),'$.child_inputs',json_object('child','id'))",
        "wide"=>"input_manifest_json||printf('%*s',4096,'')",
        _=>panic!()
    };
    c.execute(&format!("UPDATE jobs SET input_manifest_json={change}"), [])
        .unwrap();
    let id = ClaimId::from("c1");
    let mut total = 0;
    let mut used = 0;
    for i in 0..reps {
        let now = Instant::now();
        let tick = cpu();
        let jobs = load_jobs(black_box(&c), black_box(&id)).unwrap();
        used += cpu() - tick;
        total += now.elapsed().as_nanos();
        assert_eq!(jobs.len(), n);
        if i == 0 {
            let mut hash = Sha256::new();
            for row in &jobs {
                hash.update(serde_json::to_vec(row).unwrap());
            }
            println!("{:x}", hash.finalize());
        }
    }
    eprintln!("{total} {used}");
}
