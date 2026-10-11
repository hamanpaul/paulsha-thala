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
        assert_eq!(
            fixture.request(MonitorQuery::Inspect {
                claim: fixture.claim.clone(),
                target: InspectTarget::Job(fixture.job.clone()),
            }),
            MonitorReply::Inspect(InspectView::Job {
                job: fixture.job_record.clone(),
                runtime: Some(fixture.job_runtime.clone()),
                results: vec![fixture.job_result.clone()],
            })
        );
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
                    && status.runtime_instance_id.as_deref() == Some("monitor-ready-instance")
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
        assert_eq!(
            fixture.request(MonitorQuery::Inspect {
                claim: fixture.claim.clone(),
                target: InspectTarget::Job(fixture.job.clone()),
            }),
            MonitorReply::Inspect(InspectView::Job {
                job: fixture.job_record.clone(),
                runtime: Some(fixture.job_runtime.clone()),
                results: vec![fixture.job_result.clone()],
            })
        );
        for target in [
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
                    && status.runtime_instance_id.as_deref() == Some("monitor-ready-instance")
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
fn s15_3_inspect_allows_a_job_without_result_or_runtime() {
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::{JobRef, JobState};
    use thala_domain::projection::{InspectTarget, InspectView};

    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    let mut job = thala_store::facts::load_jobs(&connection, &fixture.claim)
        .expect("load inspect fixture job")
        .into_iter()
        .find(|job| job.r#ref == fixture.job)
        .expect("inspect fixture job exists");
    job.r#ref = JobRef {
        job: JobId::from("monitor-no-result-job"),
        attempt: 1,
    };
    job.reservation = ReservationId::from("monitor-no-result-reservation");
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    job.current = false;
    thala_store::write::insert_job(&connection, &job).expect("insert legal job without result");

    assert_eq!(
        fixture.request(MonitorQuery::Inspect {
            claim: fixture.claim.clone(),
            target: InspectTarget::Job(job.r#ref.clone()),
        }),
        MonitorReply::Inspect(InspectView::Job {
            job,
            runtime: None,
            results: Vec::new(),
        })
    );
}

#[test]
fn s15_3_runtime_status_ignores_missing_or_invalid_daemon_ready() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let ready = std::path::Path::new(&fixture.runtime.paths.state_dir).join("daemon-ready.json");

    std::fs::write(&ready, b"{not json").expect("corrupt daemon-ready fixture");
    assert!(matches!(
        fixture.request(MonitorQuery::RuntimeStatus),
        MonitorReply::RuntimeStatus(status)
            if status.runtime_instance_id.is_none() && status.isolation.is_none()
    ));

    std::fs::write(
        &ready,
        serde_json::json!({"runtime_instance_id": "monitor-observe-instance"}).to_string(),
    )
    .expect("write observation-mode daemon-ready fixture");
    assert!(matches!(
        fixture.request(MonitorQuery::RuntimeStatus),
        MonitorReply::RuntimeStatus(status)
            if status.runtime_instance_id.as_deref() == Some("monitor-observe-instance")
                && status.isolation.is_none()
    ));
}

#[test]
fn s15_2_events_page_caps_rows_and_serialized_bytes_without_skipping() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("begin bounded outbox fixture transaction");
    for index in 0..1_005_u32 {
        connection
            .execute(
                "INSERT INTO notifications(event_id, claim_id, kind, cursor_seq, created_at_core)
                 VALUES (?1, ?2, 'next_step_changed', ?3, 1800000000)",
                rusqlite::params![
                    format!("monitor-page-{index}"),
                    fixture.claim.as_ref(),
                    fixture.view.facts_seq.0 as i64
                ],
            )
            .expect("seed bounded monitor event");
    }
    connection
        .execute_batch("COMMIT")
        .expect("commit bounded outbox fixture transaction");

    let capped = fixture.request(MonitorQuery::Events {
        after: fixture.baseline_cursor,
        limit: u32::MAX,
    });
    let MonitorReply::Events {
        events: capped_events,
        next: capped_next,
    } = capped
    else {
        panic!("Events must return a page");
    };
    assert_eq!(capped_events.len(), 1_000);
    assert_eq!(capped_next, capped_events.last().unwrap().cursor);

    connection
        .execute(
            "UPDATE notifications SET event_id = printf('%04500d', notification_seq)
             WHERE notification_seq > ?1",
            [fixture.baseline_cursor.0],
        )
        .expect("inflate outbox event ids to exercise the response byte cap");
    let bounded = fixture.request(MonitorQuery::Events {
        after: fixture.baseline_cursor,
        limit: u32::MAX,
    });
    let MonitorReply::Events {
        events: bounded_events,
        next: bounded_next,
    } = bounded
    else {
        panic!("Events must return a bounded page");
    };
    let encoded = serde_json::to_vec(&MonitorReply::Events {
        events: bounded_events.clone(),
        next: bounded_next,
    })
    .expect("serialize bounded events page");
    assert!(encoded.len() < 4 * 1024 * 1024);
    assert!(bounded_events.len() < 1_000);
    assert_eq!(bounded_next, bounded_events.last().unwrap().cursor);
    let continued = fixture.request(MonitorQuery::Events {
        after: bounded_next,
        limit: u32::MAX,
    });
    assert!(matches!(
        continued,
        MonitorReply::Events { events, .. }
            if !events.is_empty() && events[0].cursor.0 == bounded_next.0 + 1
    ));
}

#[cfg(unix)]
#[test]
fn linux_monitor_client_times_out_after_a_partial_reply() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let root = tempfile::tempdir().expect("create local client timeout fixture");
    let endpoint = root.path().join("partial-reply.sock");
    let listener = UnixListener::bind(&endpoint).expect("bind partial reply fixture");
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept bounded client request");
        let mut request = Vec::new();
        BufReader::new(&mut stream)
            .read_until(b'\n', &mut request)
            .expect("read client request");
        stream
            .write_all(b"{\"reply\":")
            .expect("write partial reply");
        release_rx
            .recv_timeout(Duration::from_secs(7))
            .expect("test releases partial-reply server");
    });
    let endpoint = endpoint.to_string_lossy().into_owned();
    let (result_tx, result_rx) = mpsc::channel();
    let client = thread::spawn(move || {
        let result = thala_daemon::monitor::client::request(
            &endpoint,
            &monitor_request(MonitorQuery::Status { claim: None }, 1),
        );
        result_tx
            .send(result)
            .expect("timeout result receiver remains open");
    });
    let started = Instant::now();
    let result = result_rx.recv_timeout(Duration::from_secs(6));
    release_tx.send(()).expect("release partial-reply server");
    client.join().expect("client request thread must not panic");
    server
        .join()
        .expect("partial-reply server thread must not panic");
    assert!(started.elapsed() < Duration::from_secs(6));
    assert!(matches!(
        result,
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::TimedOut
    ));
}

#[cfg(unix)]
#[test]
fn linux_monitor_endpoint_and_socket_permissions_are_private() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let fixture = Fixture::new();
    let endpoint = fixture
        .runtime
        .root
        .path()
        .join("monitor-private/monitor.sock");
    let _server = fixture.start_server_at(endpoint.to_string_lossy().into_owned());
    let parent_mode = std::fs::metadata(endpoint.parent().unwrap())
        .expect("read endpoint directory metadata")
        .permissions()
        .mode()
        & 0o777;
    let socket_metadata = std::fs::metadata(&endpoint).expect("read socket metadata");
    assert_eq!(parent_mode, 0o700);
    assert_eq!(socket_metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        std::fs::metadata(endpoint.parent().unwrap())
            .expect("read endpoint owner")
            .uid(),
        crate::common::monitor::runtime_db(&fixture.runtime)
            .metadata()
            .expect("read state database owner")
            .uid()
    );
}

#[cfg(unix)]
#[test]
fn linux_monitor_refuses_an_existing_broad_endpoint_directory() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    let fixture = Fixture::new();
    let parent = fixture.runtime.root.path().join("monitor-public");
    std::fs::create_dir(&parent).expect("create broad endpoint directory");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755))
        .expect("make endpoint directory group-readable");
    let endpoint = parent.join("monitor.sock");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let result = thala_daemon::monitor::server::serve(
        &endpoint.to_string_lossy(),
        &fixture.runtime.paths.state_db,
        &fixture.runtime.paths.state_dir,
        &fixture.runtime.paths.runtime_root,
        stop,
    );
    assert!(matches!(result, Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(!endpoint.exists());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root to create an endpoint directory owned by another user"]
fn linux_monitor_refuses_a_foreign_endpoint_directory_owner() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    use std::sync::atomic::AtomicBool;

    let fixture = Fixture::new();
    let parent = fixture.runtime.root.path().join("monitor-foreign-owner");
    std::fs::create_dir(&parent).expect("create private endpoint directory");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .expect("make endpoint directory private before changing owner");
    let owner = std::fs::metadata(&parent)
        .expect("read endpoint directory owner")
        .uid();
    let foreign_owner = if owner == 65_534 { 65_533 } else { 65_534 };
    chown(&parent, Some(foreign_owner), Some(foreign_owner))
        .expect("change endpoint directory to a different owner");

    let endpoint = parent.join("monitor.sock");
    let result = thala_daemon::monitor::server::serve(
        &endpoint.to_string_lossy(),
        &fixture.runtime.paths.state_db,
        &fixture.runtime.paths.state_dir,
        &fixture.runtime.paths.runtime_root,
        std::sync::Arc::new(AtomicBool::new(false)),
    );
    assert!(matches!(
        result,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied
    ));
    assert!(!endpoint.exists());
}

#[cfg(unix)]
#[test]
fn linux_monitor_connection_limit_drops_excess_clients_and_recovers_slots() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    const MAX_CONNECTIONS: usize = 32;
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let request = monitor_request(
        MonitorQuery::Events {
            after: fixture.baseline_cursor,
            limit: 0,
        },
        1,
    );
    let mut held = Vec::new();
    let fill_deadline = Instant::now() + Duration::from_secs(5);
    while held.len() < MAX_CONNECTIONS && Instant::now() < fill_deadline {
        let Ok(mut stream) = UnixStream::connect(&fixture.runtime.paths.monitor_endpoint) else {
            continue;
        };
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .expect("set bounded pool probe read");
        serde_json::to_writer(&mut stream, &request).expect("write pool probe request");
        stream.write_all(b"\n").expect("finish pool probe request");
        let mut reply = String::new();
        let read = BufReader::new(&mut stream).read_line(&mut reply);
        if read.is_ok_and(|bytes| bytes > 0) {
            held.push(stream);
        }
    }
    assert_eq!(
        held.len(),
        MAX_CONNECTIONS,
        "all connection slots must be usable"
    );

    let mut excess = UnixStream::connect(&fixture.runtime.paths.monitor_endpoint)
        .expect("connect excess client before server closes it");
    excess
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("bound excess connection read");
    // The server drops an over-limit client without reading its request. The close can race the
    // request write, and an unread request turns the close into a reset, so the client may observe
    // a reset or broken pipe instead of EOF. All of those mean "closed without a reply"; any reply
    // bytes still fail the test.
    let closed_without_reply = |error: &std::io::Error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
        )
    };
    let mut payload = serde_json::to_vec(&request).expect("serialize excess request");
    payload.push(b'\n');
    if let Err(error) = excess.write_all(&payload) {
        assert!(
            closed_without_reply(&error),
            "excess request write failed unexpectedly: {error}"
        );
    }
    let mut reply = String::new();
    match BufReader::new(&mut excess).read_line(&mut reply) {
        Ok(0) => {}
        Err(error) if closed_without_reply(&error) => {}
        Ok(_) => panic!("excess connection must not reply, got {reply:?}"),
        Err(error) => panic!("excess connection read failed unexpectedly: {error}"),
    }

    drop(held);
    let recovery_deadline = Instant::now() + Duration::from_secs(5);
    let recovered = loop {
        if thala_daemon::monitor::client::request(&fixture.runtime.paths.monitor_endpoint, &request)
            .is_ok()
        {
            break true;
        }
        if Instant::now() >= recovery_deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(recovered, "released connection slots allow later queries");
}

#[test]
fn s15_2_consumer_dedupes_by_event_id_after_reconnect() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    insert_event(&fixture, "claim_submitted");
    insert_event(&fixture, "next_step_changed");

    let first = fixture.request(MonitorQuery::Events {
        after: fixture.baseline_cursor,
        limit: 10,
    });
    let replay = fixture.request(MonitorQuery::Events {
        after: fixture.baseline_cursor,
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
        after: fixture.baseline_cursor,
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
        thala_daemon::monitor::client::subscribe(&endpoint, fixture.baseline_cursor, |event| {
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
