//! 使用正式 monitor 服務與真的 Unix socket。測試僅建立獨立的合成資料。
use std::collections::BTreeSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use thala_daemon::monitor::server::serve;
use thala_domain::{
    agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport},
    ids::Seq,
    snapshot::{Snapshot, SnapshotBody, SnapshotKind},
};

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap();
    let root = args.next().unwrap();
    let path = format!("{root}/db");
    if cmd == "server" {
        let stop = Arc::new(AtomicBool::new(false));
        let end = stop.clone();
        std::thread::spawn(move || {
            std::io::stdin().read_line(&mut String::new()).unwrap();
            end.store(true, Ordering::Release);
        });
        return serve(&format!("{root}/s"), &path, &root, &root, None, stop).unwrap();
    }
    if cmd == "events" {
        use thala_domain::projection::{
            MonitorCursor, MonitorProtocolVersion, MonitorQuery, MonitorRequest,
        };
        let request = MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 10,
            },
        };
        let endpoint = format!("{root}/s");
        for _ in 0..120 {
            let reply = thala_daemon::monitor::client::request(&endpoint, &request).unwrap();
            println!("{}", serde_json::to_string(&reply).unwrap());
        }
        return;
    }
    let db = thala_store::connection::open_in_memory().unwrap();
    if cmd == "agents" {
        let count: usize = args.next().unwrap().parse().unwrap();
        let width: usize = args.next().unwrap().parse().unwrap();
        let mode = args.next().unwrap();
        let version = args.next().unwrap().parse().unwrap();
        let text = if mode == "esc" { "\u{1}\"\t猫" } else { "x" }.repeat(width);
        let record = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("v".repeat(version)),
            available_models: (0..count)
                .map(|i| {
                    let index = if mode == "dupe" { i / 2 } else { i };
                    format!("m{index:05}{text}")
                })
                .collect(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: BTreeSet::new(),
            observed_unix: 120,
            login_failure_valid_until_unix: None,
        };
        let snap = Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(1),
            SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![record],
            },
        )
        .unwrap();
        thala_store::write::insert_snapshot(&db, &snap).unwrap();
    } else {
        assert_eq!(cmd, "empty");
    }
    db.execute("VACUUM INTO ?1", [path]).unwrap();
}
