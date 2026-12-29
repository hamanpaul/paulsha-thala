use std::time::Instant;
use thala_domain::capability::ShadowResultRecord;
use thala_domain::digest::Digest;
use thala_domain::ids::{ClaimId, Seq};
use thala_domain::judgment::JudgmentReply;
use thala_domain::judgment_provider::JudgmentCallOutcomeKind as Outcome;
use thala_store::write;
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
#[derive(Default)]
struct Trace {
    start: Option<Instant>,
    elapsed: u128,
    n: usize,
}

// SQLite 完成 BEGIN 後開始計時，完成同一筆 COMMIT 後才停止。
thread_local! {static CLOCK: std::cell::RefCell<Trace>=Default::default();}
fn profile(sql: &str, _: std::time::Duration) {
    CLOCK.with_borrow_mut(|clock| {
        if sql.starts_with("BEGIN IMMEDIATE") {
            clock.start = Some(Instant::now());
        }
        if sql.starts_with("COMMIT") {
            if let Some(start) = clock.start.take() {
                clock.elapsed += start.elapsed().as_nanos();
                clock.n += 1;
            }
        }
    });
}
fn transaction() -> u128 {
    CLOCK.with_borrow_mut(|t| std::mem::take(&mut t.elapsed))
}
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let n = args
        .first()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(64);
    let width = args
        .get(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(96);
    let dense = args.get(2).map(|x| x == "dense").unwrap_or(false);
    let mut conn = thala_store::connection::open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::development_m3().build();
    write_claim_facts_fixture(&conn, &facts).unwrap();

    conn.profile(Some(profile));
    let mut timer = [0u128; 4];
    let mut seen = 0usize;
    for j in 0..n {
        let value = if dense {
            serde_json::json!((0..(width / 16))
                .map(|i| format!("{j:05}-項目-{i}"))
                .collect::<Vec<_>>())
        } else {
            serde_json::json!("x".repeat(width))
        };
        let mut input = shadow_input(&facts.claim.id, j, value.clone());
        input.recorded_seq = Seq(u64::MAX);
        input.id = "ignored old id".to_string();
        let t = Instant::now();
        let saved = write::record_shadow_input(&conn, &input).unwrap().unwrap();
        timer[0] += t.elapsed().as_nanos();
        timer[1] += transaction();
        input.recorded_seq = saved.recorded_seq;
        input.id = saved.id.clone();
        assert_eq!(saved, input);
        let mut call = if j % 4 == 3 {
            provider_call(&saved.id, 0, Outcome::Expired)
        } else {
            let mut call = provider_call(&saved.id, 1, Outcome::Answer);
            call.http_status = Some(200);
            let event = write::record_judgment_proxy_event(
                &conn,
                &thala_domain::judgment_provider::JudgmentProxyEventRecord {
                    event_id: String::new(),
                    peer_addr: format!("127.0.0.1:{}", 40000 + j),
                    peer_uid: Some(23013),
                    target: Some("api.typesafe.ai:443".into()),
                    refusal: None,
                    upstream_local_addr: Some("192.0.2.2:5000".into()),
                    upstream_remote_addr: Some("203.0.113.4:443".into()),
                    opened_unix_ms: 1000,
                    closed_unix_ms: 1200,
                    bytes_up: 1,
                    bytes_down: 1,
                    recorded_seq: Seq(0),
                },
            )
            .unwrap();
            call.local_addr = Some(event.peer_addr);
            call.proxy_event = Some(event.event_id);
            let _ = transaction();
            call
        };
        call.recorded_seq = Seq(u64::MAX);
        call.call_id = "ignore".into();
        let mut result = ShadowResultRecord {
            shadow: saved.id.clone(),
            provider_id: "jev".into(),
            final_call: "old".into(),
            requested: qualification(),
            reply: if j % 4 == 3 {
                JudgmentReply::Unavailable
            } else {
                JudgmentReply::Answer {
                    value,
                    qualification: qualification(),
                }
            },
            agrees: Some(false),
            evaluated_unix: 200,
            recorded_seq: Seq(u64::MAX),
        };
        let t = Instant::now();
        let (c, r) = write::record_judgment_shadow_result(&conn, &call, &result).unwrap();
        timer[2] += t.elapsed().as_nanos();
        timer[3] += transaction();
        assert_eq!(c.call_id, r.final_call);
        call.call_id = c.call_id.clone();
        call.recorded_seq = c.recorded_seq;
        result.recorded_seq = r.recorded_seq;
        result.final_call = r.final_call.clone();
        result.agrees = r.agrees;
        assert_eq!(r, result);
        assert_eq!(c, call);
        seen += r.final_call.len() + saved.id.len() + r.recorded_seq.0 as usize;
        if args.is_empty() {
            println!("{} {:?} {:?}", saved.id, c, r);
        }
    }

    conn.profile(None);
    CLOCK.with_borrow(|t| assert_eq!(t.n, 3 * n - n / 4));
    if !args.is_empty() {
        println!("{seen}");
        eprintln!("{} {} {} {}", timer[0], timer[1], timer[2], timer[3]);
    }
}
