use rusqlite::Connection;
use std::{thread, time::Duration};
use thala_domain::{ids::Seq, judgment_provider::*};
#[allow(unused_imports)]
use thala_store::facts;
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let c =
        Connection::open_with_flags(&args[1], rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let call = JudgmentProviderCallRecord {
        call_id: "a".into(),
        provider_id: "jev".into(),
        kind: JudgmentProviderKind::Jev,
        shadow: "a".into(),
        attempt: 1,
        outcome: if args[2] == "wait" {
            JudgmentCallOutcomeKind::TransportError
        } else {
            JudgmentCallOutcomeKind::Unavailable
        },
        http_status: None,
        started_unix_ms: 5000,
        finished_unix_ms: 5020,
        local_addr: Some("127.0.0.1:43210".into()),
        proxy_event: None,
        endpoint_host: JEV_ENDPOINT_HOST.into(),
        model: "m".into(),
        input_tokens: None,
        output_tokens: None,
        cost_micros: 0,
        cost_estimated: true,
        deferral: None,
        recorded_seq: Seq(0),
    };

    let start = std::time::Instant::now();
    let res = matching_proxy_event(&c, &call);
    eprintln!("{}", start.elapsed().as_nanos());
    println!("{:?}", res);
}
