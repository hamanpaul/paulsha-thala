#![cfg(feature = "test-support")]

mod common;

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::monitor::{
    insert_event, monitor_request, seed_runtime_status_inputs, wait_for_event, Fixture,
};
use thala_domain::projection::{MonitorCursor, MonitorError, MonitorQuery, MonitorReply};

#[cfg(unix)]
mod linux_monitor {
    use super::*;

    #[test]
    fn s15_3_unix_socket_query_round_trip() {
        use thala_domain::projection::{InspectTarget, InspectView};

        let fixture = Fixture::new();
        let (expected_tick, expected_isolation) = seed_runtime_status_inputs(&fixture);
        let _server = fixture.start_server();

        assert!(matches!(
            fixture.request(MonitorQuery::Status {
                claim: Some(fixture.claim.clone())
            }),
            MonitorReply::Status(status)
                if status.claims.len() == 1
                && status.claims[0].claim == fixture.claim
                && !status.claims[0].view_stale
        ));
        assert_eq!(
            fixture.request(MonitorQuery::NextStep {
                claim: fixture.claim.clone()
            }),
            MonitorReply::NextStep(fixture.view.clone())
        );
        assert!(matches!(
            fixture.request(MonitorQuery::DecisionQueue),
            MonitorReply::DecisionQueue(questions) if questions.len() == 1
        ));
        assert_eq!(
            fixture.request(MonitorQuery::WorkflowProgress {
                claim: fixture.claim.clone()
            }),
            MonitorReply::WorkflowProgress(fixture.view.progress.clone())
        );
        assert!(matches!(
            fixture.request(MonitorQuery::Inspect {
                claim: fixture.claim.clone(),
                target: InspectTarget::Job(fixture.job.clone()),
            }),
            MonitorReply::Inspect(InspectView::Job { job, runtime: None, results })
                if job.r#ref == fixture.job && !results.is_empty()
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::Inspect {
                claim: fixture.claim.clone(),
                target: InspectTarget::Candidate(fixture.candidate.clone()),
            }),
            MonitorReply::Inspect(InspectView::Candidate(_))
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::Inspect {
                claim: fixture.claim.clone(),
                target: InspectTarget::Evidence(fixture.evidence.clone()),
            }),
            MonitorReply::Inspect(InspectView::Evidence(_))
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 10,
            }),
            MonitorReply::Events { .. }
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::RuntimeStatus),
            MonitorReply::RuntimeStatus(status)
                if status.tick.as_ref() == Some(&expected_tick)
                    && status.isolation == Some(expected_isolation)
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::Doctor),
            MonitorReply::Doctor(_)
        ));
    }
}

#[cfg(windows)]
mod windows_monitor {
    use super::*;

    #[test]
    fn s15_3_named_pipe_query_round_trip() {
        use thala_domain::projection::{InspectTarget, InspectView};

        let fixture = Fixture::new();
        let (expected_tick, expected_isolation) = seed_runtime_status_inputs(&fixture);
        let _server = fixture.start_server();
        assert!(matches!(
            fixture.request(MonitorQuery::Status { claim: None }),
            MonitorReply::Status(status) if status.claims.len() == 1
        ));
        assert_eq!(
            fixture.request(MonitorQuery::NextStep {
                claim: fixture.claim.clone()
            }),
            MonitorReply::NextStep(fixture.view.clone())
        );
        assert!(matches!(
            fixture.request(MonitorQuery::DecisionQueue),
            MonitorReply::DecisionQueue(questions) if questions.len() == 1
        ));
        assert_eq!(
            fixture.request(MonitorQuery::WorkflowProgress {
                claim: fixture.claim.clone()
            }),
            MonitorReply::WorkflowProgress(fixture.view.progress.clone())
        );
        for target in [
            InspectTarget::Job(fixture.job.clone()),
            InspectTarget::Candidate(fixture.candidate.clone()),
            InspectTarget::Evidence(fixture.evidence.clone()),
        ] {
            assert!(matches!(
                fixture.request(MonitorQuery::Inspect {
                    claim: fixture.claim.clone(),
                    target,
                }),
                MonitorReply::Inspect(
                    InspectView::Job { .. } | InspectView::Candidate(_) | InspectView::Evidence(_)
                )
            ));
        }
        assert!(matches!(
            fixture.request(MonitorQuery::Events {
                after: MonitorCursor(0),
                limit: 10,
            }),
            MonitorReply::Events { .. }
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::RuntimeStatus),
            MonitorReply::RuntimeStatus(status)
                if status.tick.as_ref() == Some(&expected_tick)
                    && status.isolation == Some(expected_isolation)
        ));
        assert!(matches!(
            fixture.request(MonitorQuery::Doctor),
            MonitorReply::Doctor(_)
        ));
    }
}

#[test]
fn s15_version_mismatch_rejected() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let mismatch = thala_daemon::monitor::client::request(
        &fixture.runtime.paths.monitor_endpoint,
        &monitor_request(
            MonitorQuery::Status {
                claim: Some(fixture.claim.clone()),
            },
            99,
        ),
    )
    .expect("protocol mismatch is a reply");
    assert_eq!(
        mismatch,
        MonitorReply::Error(MonitorError::ProtocolMismatch {
            supported: thala_domain::projection::MonitorProtocolVersion(1),
        })
    );
    assert!(matches!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::NextStep(_)
    ));
}

#[test]
fn s15_2_consumer_dedupes_by_event_id_after_reconnect() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    insert_event(&fixture, "claim_submitted");
    insert_event(&fixture, "next_step_changed");

    let first = fixture.request(MonitorQuery::Events {
        after: MonitorCursor(0),
        limit: 10,
    });
    let replay = fixture.request(MonitorQuery::Events {
        after: MonitorCursor(0),
        limit: 10,
    });
    let (MonitorReply::Events { events: first, .. }, MonitorReply::Events { events: replay, .. }) =
        (first, replay)
    else {
        panic!("events queries must return pages");
    };
    assert_eq!(first.len(), 2);
    assert_eq!(
        first
            .iter()
            .map(|event| &event.event_id)
            .collect::<Vec<_>>(),
        replay
            .iter()
            .map(|event| &event.event_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn s15_2_events_after_cursor_replay_then_live_no_gap() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    insert_event(&fixture, "claim_submitted");
    let initial = fixture.request(MonitorQuery::Events {
        after: MonitorCursor(0),
        limit: 10,
    });
    let MonitorReply::Events { next: cursor, .. } = initial else {
        panic!("initial events query must return a page");
    };

    for _ in 0..5 {
        insert_event(&fixture, "next_step_changed");
    }
    let (events_tx, events_rx) = mpsc::channel();
    let endpoint = fixture.runtime.paths.monitor_endpoint.clone();
    let subscriber = thread::spawn(move || {
        let mut received = 0;
        thala_daemon::monitor::client::subscribe(&endpoint, cursor, |event| {
            received += 1;
            events_tx
                .send(event)
                .expect("test event receiver remains available");
            received < 8
        })
    });

    let mut events = Vec::new();
    for _ in 0..5 {
        events.push(wait_for_event(&events_rx, Duration::from_secs(5)));
    }
    for _ in 0..3 {
        insert_event(&fixture, "next_step_changed");
    }
    for _ in 0..3 {
        events.push(wait_for_event(&events_rx, Duration::from_secs(5)));
    }
    assert!(subscriber
        .join()
        .expect("subscriber thread must not panic")
        .is_ok());
    assert_eq!(events.len(), 8);
    assert!(thala_domain::projection::events_page_is_gapless(
        cursor, &events
    ));
    assert!(events
        .windows(2)
        .all(|pair| pair[0].cursor < pair[1].cursor));
}

#[test]
fn s15_1_query_reads_persisted_view_only() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    connection
        .execute(
            "UPDATE sequence SET next = next + 1 WHERE name = 'facts'",
            [],
        )
        .expect("advance the persisted facts watermark while Core is stopped");

    let reply = fixture.request(MonitorQuery::Status {
        claim: Some(fixture.claim.clone()),
    });
    assert!(matches!(
        reply,
        MonitorReply::Status(status)
            if status.claims.len() == 1
                && status.claims[0].view_stale
                && status.claims[0].rendered == fixture.view.rendered
    ));
}

#[test]
fn v7_deleting_derived_views_rebuilt_next_tick() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    connection
        .execute(
            "DELETE FROM derived_views WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
        )
        .expect("delete cached derived view");
    assert_eq!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::Error(MonitorError::NotFound)
    );
    thala_store::write::persist_derived_view(&connection, &fixture.view)
        .expect("simulate the next Core tick rebuilding the projection");
    assert_eq!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::NextStep(fixture.view.clone())
    );
}

#[test]
fn c3_1307_monitor_status_and_subscribe_remain_responsive() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let (event_tx, event_rx) = mpsc::channel();
    let endpoint = fixture.runtime.paths.monitor_endpoint.clone();
    let subscriber = thread::spawn(move || {
        thala_daemon::monitor::client::subscribe(&endpoint, MonitorCursor(0), |event| {
            event_tx
                .send(event)
                .expect("monitor event receiver remains open");
            false
        })
    });
    insert_event(&fixture, "claim_submitted");
    let event = wait_for_event(&event_rx, Duration::from_secs(5));
    assert_eq!(
        event.kind,
        thala_domain::projection::NotificationKind::ClaimSubmitted
    );

    let started = Instant::now();
    let status = fixture.request(MonitorQuery::Status {
        claim: Some(fixture.claim.clone()),
    });
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(status, MonitorReply::Status(_)));
    assert!(subscriber
        .join()
        .expect("subscriber thread must not panic")
        .is_ok());
}
