use std::{path::Path, time::Instant};
use thala_domain::{agent::*, ids::Seq, resource::SubscriptionAvailability, snapshot::*};
use thala_store::{connection::*, facts::*};
use thala_testkit::builders::*;
fn main() {
    let a = std::env::args().collect::<Vec<_>>();
    let path = Path::new(&a[2]);
    let n: u64 = a[3].parse().unwrap();
    match &*a[1] {
        "git" => {
            let git = thala_git::cli::GitCli::open(path).unwrap();
            for _ in 0..n {
                let t = Instant::now();
                let val = git.tracked_file_baseline(path).unwrap();
                eprintln!("baseline {:?}", t.elapsed());
                println!("{val:?}");
            }
        }
        "init" => {
            let conn = open_path(path).unwrap();
            let facts = ClaimFactsBuilder::development_m3().build();
            write_claim_facts_fixture(&conn, &facts).unwrap();
            let model = builder_model();
            for i in 0..n {
                let obs = 1_698_000_000 + i * 60;
                let (kind, body) = if i % 5 == 0 {
                    (
                        SnapshotKind::AgentCapability,
                        SnapshotBody::AgentCapability {
                            available: vec![model.clone()],
                            discovered: vec![DiscoveryRecord {
                                harness: HarnessKind::Codex,
                                unavailable_reason: None,
                                cli_present: true,
                                version: Some("1".into()),
                                available_models: vec![model.model.clone()],
                                login: LoginState::LoggedIn,
                                quota_readable: true,
                                skill_support: SkillSupport::Unknown,
                                signals: Default::default(),
                                observed_unix: obs,
                                login_failure_valid_until_unix: None,
                            }],
                        },
                    )
                } else {
                    (
                        SnapshotKind::Quota,
                        SnapshotBody::Quota(SubscriptionAvailability {
                            subscription: "codex".into(),
                            agent_model: model.clone(),
                            weekly_remaining_pct: Some((i % 100) as u8),
                            five_hour_exhausted: false,
                            rate_limited_retry_after_secs: None,
                            credential_ok: true,
                            cli_present: true,
                            weekly_reset_unix: None,
                            five_hour_reset_unix: None,
                            observed_unix: Some(obs),
                            valid_until_unix: Some(obs + 500),
                            weekly_observed_unix: Some(obs),
                            five_hour_observed_unix: None,
                        }),
                    )
                };
                thala_store::write::insert_snapshot(
                    &conn,
                    &Snapshot::new(kind, Seq(1000 + i), body).unwrap(),
                )
                .unwrap();
            }
        }
        "open" => {
            let t = Instant::now();
            for _ in 0..n {
                let _c = open_in_memory().unwrap();
            }
            eprintln!("open {:?}", t.elapsed());
        }
        "tick" => {
            let conn = open_read_only(path).unwrap();
            let claims = load_open_claims(&conn).unwrap();
            assert_eq!(claims.len(), 1);
            for i in 0..n {
                let t = Instant::now();
                let f = load_claim_facts_with_runtime(
                    &conn,
                    &claims[0].id,
                    "bench-runtime",
                    1_700_000_000 + i,
                )
                .unwrap();
                let dt = t.elapsed();
                let t = Instant::now();
                let v = load_runtime_agent_observations(&conn).unwrap();
                eprintln!("tick {:?} observations {:?}", dt, t.elapsed());
                println!("{f:?} {v:?}");
            }
        }
        _ => unreachable!(),
    }
}
