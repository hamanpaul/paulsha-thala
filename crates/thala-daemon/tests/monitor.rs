#![cfg(feature = "test-support")]

mod common;

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::monitor::{
    insert_event, monitor_request, seed_large_replay, seed_runtime_status_inputs, wait_for_event,
    Fixture, RawMonitorClient,
};
use thala_domain::projection::{
    DoctorKind, MonitorCursor, MonitorError, MonitorQuery, MonitorReply,
};

#[test]
fn monitor_startup_probe_error_reports_os_code_and_message() {
    let error = std::io::Error::from_raw_os_error(232);
    let details = common::monitor::format_probe_error(&error);

    assert!(details.contains("232"));
    assert!(details.contains(&error.to_string()));
}

#[cfg(unix)]
mod linux_monitor {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use thala_domain::ids::Seq;
    use thala_domain::projection::{
        MonitorProtocolVersion, MonitorRequest, NotificationKind, NotificationRecord,
    };

    fn accept_retry_connection(listener: &UnixListener) -> UnixStream {
        listener
            .set_nonblocking(true)
            .expect("make retry fixture listener pollable");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .expect("bound retry fixture request reads");
                    return stream;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::yield_now();
                }
                Err(error) => panic!("accept monitor retry connection: {error}"),
            }
        }
    }

    fn receive_retry_request(stream: &mut UnixStream) -> MonitorRequest {
        let mut line = Vec::new();
        BufReader::new(stream)
            .read_until(b'\n', &mut line)
            .expect("read monitor retry request");
        serde_json::from_slice(&line).expect("decode monitor retry request")
    }

    fn send_retry_reply(stream: &mut UnixStream, reply: &MonitorReply) {
        serde_json::to_writer(&mut *stream, reply).expect("encode monitor retry reply");
        stream
            .write_all(b"\n")
            .expect("terminate monitor retry reply");
    }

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
                usage: None,
                trace: None,
                isolation_suspect: false,
                terminal_unix: Some(fixture.open_database().query_row(
                    "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![fixture.job.job.as_ref(), fixture.job.attempt],
                    |row| row.get(0),
                ).unwrap()),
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

    #[test]
    fn linux_monitor_request_retries_disconnect_before_reply() {
        let root = tempfile::tempdir().expect("create request retry endpoint root");
        let endpoint = root.path().join("monitor.sock");
        let listener = UnixListener::bind(&endpoint).expect("bind request retry endpoint");
        let (closed_tx, closed_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let first = accept_retry_connection(&listener);
            drop(first);
            closed_tx.send(()).expect("notify first disconnect");

            let mut second = accept_retry_connection(&listener);
            let request = receive_retry_request(&mut second);
            send_retry_reply(&mut second, &MonitorReply::Error(MonitorError::Malformed));
            request
        });

        let request_payload = MonitorRequest {
            protocol: MonitorProtocolVersion(3),
            query: MonitorQuery::Events {
                after: MonitorCursor(7),
                limit: 3,
            },
        };
        let endpoint = endpoint.to_string_lossy().into_owned();
        let client_request = request_payload.clone();
        let client = thread::spawn(move || {
            thala_daemon::monitor::client::request(&endpoint, &client_request)
        });
        closed_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("client reached first closed connection");
        assert_eq!(
            client
                .join()
                .expect("request client must not panic")
                .expect("retry receives a complete reply"),
            MonitorReply::Error(MonitorError::Malformed)
        );
        assert_eq!(
            server.join().expect("retry server must not panic"),
            request_payload
        );
    }

    #[test]
    fn linux_monitor_subscribe_reconnects_from_last_delivered_cursor() {
        let root = tempfile::tempdir().expect("create subscribe retry endpoint root");
        let endpoint = root.path().join("monitor.sock");
        let listener = UnixListener::bind(&endpoint).expect("bind subscribe retry endpoint");
        let server = thread::spawn(move || {
            let mut first = accept_retry_connection(&listener);
            let initial = receive_retry_request(&mut first);
            drop(first);

            let mut retry = accept_retry_connection(&listener);
            let retried = receive_retry_request(&mut retry);
            let event = NotificationRecord {
                cursor: MonitorCursor(41),
                event_id: "retry-event-41".to_owned(),
                claim: None,
                kind: NotificationKind::ClaimSubmitted,
                facts_seq: Seq(9),
                created_at_core: Some(1_800_000_000),
                job: None,
            };
            send_retry_reply(&mut retry, &MonitorReply::Event(event.clone()));
            drop(retry);

            let mut resumed = accept_retry_connection(&listener);
            let resumed_request = receive_retry_request(&mut resumed);
            let next_event = NotificationRecord {
                cursor: MonitorCursor(42),
                event_id: "retry-event-42".to_owned(),
                ..event
            };
            send_retry_reply(&mut resumed, &MonitorReply::Event(next_event));
            (initial, retried, resumed_request)
        });

        let endpoint = endpoint.to_string_lossy().into_owned();
        let mut received = Vec::new();
        thala_daemon::monitor::client::subscribe(&endpoint, MonitorCursor(40), |event| {
            received.push(event);
            received.len() < 2
        })
        .expect("subscription reconnects and delivers the next event");
        let (initial, retried, resumed) = server.join().expect("subscribe server must not panic");
        assert!(matches!(
            initial.query,
            MonitorQuery::Subscribe {
                after: MonitorCursor(40)
            }
        ));
        assert!(matches!(
            retried.query,
            MonitorQuery::Subscribe {
                after: MonitorCursor(40)
            }
        ));
        assert!(matches!(
            resumed.query,
            MonitorQuery::Subscribe {
                after: MonitorCursor(41)
            }
        ));
        assert_eq!(
            received
                .iter()
                .map(|event| event.cursor)
                .collect::<Vec<_>>(),
            [MonitorCursor(41), MonitorCursor(42)]
        );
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
                usage: None,
                trace: None,
                isolation_suspect: false,
                terminal_unix: Some(fixture.open_database().query_row(
                    "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![fixture.job.job.as_ref(), fixture.job.attempt],
                    |row| row.get(0),
                ).unwrap()),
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

    #[test]
    fn windows_monitor_large_events_reply_survives_pipe_backpressure() {
        use std::io::{BufRead, BufReader, Write};

        let fixture = Fixture::new();
        seed_large_replay(&fixture, 1_000, 512);
        let _server = fixture.start_server();
        let mut client = thala_daemon::platform::windows_pipe::open_client_pipe(
            &fixture.runtime.paths.monitor_endpoint,
        )
        .expect("open blocking monitor test client");
        let request = monitor_request(
            MonitorQuery::Events {
                after: fixture.baseline_cursor,
                limit: 1_000,
            },
            3,
        );
        serde_json::to_writer(&mut client, &request).expect("write large Events request");
        client
            .write_all(b"\n")
            .expect("terminate large Events request");

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let available =
                thala_daemon::platform::windows_pipe::monitor_pipe_available_bytes(&client)
                    .expect("peek delayed monitor reply without consuming it");
            if available >= 60 * 1024 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "monitor reply must fill the 64 KiB pipe before the client starts reading"
            );
            thread::yield_now();
        }

        let mut line = Vec::new();
        BufReader::new(client)
            .read_until(b'\n', &mut line)
            .expect("read full monitor reply after pipe backpressure");
        let reply: MonitorReply =
            serde_json::from_slice(&line).expect("decode full backpressured reply");
        assert!(matches!(
            reply,
            MonitorReply::Events { events, next }
                if events.len() == 1_000 && events.last().is_some_and(|event| event.cursor == next)
        ));
    }

    #[test]
    fn windows_monitor_shutdown_cancels_large_subscribe_replay() {
        let fixture = Fixture::new();
        seed_large_replay(&fixture, 1_000, 512);
        let mut server = fixture.start_server();
        let endpoint = fixture.runtime.paths.monitor_endpoint.clone();
        let cursor = fixture.baseline_cursor;
        let (event_tx, event_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let subscriber = thread::spawn(move || {
            thala_daemon::monitor::client::subscribe(&endpoint, cursor, |_event| {
                event_tx.send(()).expect("test observes first replay event");
                resume_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test releases slow replay consumer");
                false
            })
        });
        event_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("receive first event before shutdown");

        // Keep the callback blocked so the server's bounded pipe buffer fills before shutdown.
        thread::sleep(Duration::from_millis(1_500));

        let started = Instant::now();
        server
            .stop_with_timeout(Duration::from_secs(5))
            .expect("shutdown cancels the blocked pipe write before the five-second bound");
        assert!(started.elapsed() < Duration::from_secs(5));
        resume_tx.send(()).expect("release blocked client callback");
        assert!(subscriber
            .join()
            .expect("monitor subscriber must not panic")
            .is_ok());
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
            supported: thala_domain::projection::MonitorProtocolVersion(3),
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
fn s15_v1_request_is_rejected_by_protocol_v2_server() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let mismatch = thala_daemon::monitor::client::request(
        &fixture.runtime.paths.monitor_endpoint,
        &monitor_request(
            MonitorQuery::Status {
                claim: Some(fixture.claim.clone()),
            },
            1,
        ),
    )
    .expect("protocol mismatch is a reply");

    assert_eq!(
        mismatch,
        MonitorReply::Error(MonitorError::ProtocolMismatch {
            supported: thala_domain::projection::MonitorProtocolVersion(3),
        })
    );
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
            usage: None,
            trace: None,
            isolation_suspect: false,
            terminal_unix: None,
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
fn s15_3_doctor_reports_uid_separation_unavailable_in_observe_mode() {
    let fixture = Fixture::new();
    std::fs::write(
        std::path::Path::new(&fixture.runtime.paths.state_dir).join("daemon-ready.json"),
        serde_json::json!({"runtime_instance_id": "monitor-observe-instance"}).to_string(),
    )
    .expect("write observe-mode daemon-ready fixture");
    let _server = fixture.start_server();

    assert!(matches!(
        fixture.request(MonitorQuery::Doctor),
        MonitorReply::Doctor(view)
            if view.entries.iter().any(|entry|
                entry.kind == DoctorKind::UidSeparationUnavailable
                    && entry.claim.is_none()
                    && entry.job.is_none())
    ));
}

#[test]
fn s15_3_daemon_ready_read_round_trips_writer_wire_fields() {
    use thala_domain::job::JobIsolation;

    let fixture = Fixture::new();
    let ready = std::path::Path::new(&fixture.runtime.paths.state_dir).join("daemon-ready.json");
    std::fs::write(
        &ready,
        serde_json::json!({
            "runtime_instance_id": "monitor-roundtrip-instance",
            "daemon_pid": 1234,
            "daemon_start_unix": 1_800_000_000,
            "monitor_endpoint": fixture.runtime.paths.monitor_endpoint,
            "isolation": null
        })
        .to_string(),
    )
    .expect("write observe-mode daemon-ready fixture using the pinned writer field names");
    let _server = fixture.start_server();

    assert!(matches!(
        fixture.request(MonitorQuery::RuntimeStatus),
        MonitorReply::RuntimeStatus(status)
            if status.runtime_instance_id.as_deref() == Some("monitor-roundtrip-instance")
                && status.isolation.is_none()
    ));
    assert!(matches!(
        fixture.request(MonitorQuery::Doctor),
        MonitorReply::Doctor(view)
            if view.entries.iter().any(|entry|
                entry.kind == DoctorKind::UidSeparationUnavailable)
    ));

    std::fs::write(
        &ready,
        serde_json::json!({
            "runtime_instance_id": "monitor-separated-instance",
            "daemon_pid": 1234,
            "daemon_start_unix": 1_800_000_001,
            "monitor_endpoint": fixture.runtime.paths.monitor_endpoint,
            "isolation": "uid_separated"
        })
        .to_string(),
    )
    .expect("write UID-separated daemon-ready fixture");
    assert!(matches!(
        fixture.request(MonitorQuery::RuntimeStatus),
        MonitorReply::RuntimeStatus(status)
            if status.runtime_instance_id.as_deref() == Some("monitor-separated-instance")
                && status.isolation == Some(JobIsolation::UidSeparated)
    ));
}

#[test]
fn s15_4_doctor_requires_three_consecutive_slow_ticks() {
    let fixture = Fixture::new();
    let tick_path = std::path::Path::new(&fixture.runtime.paths.state_dir).join("core-tick.json");
    let _server = fixture.start_server();

    for (streak, expected) in [(2, false), (3, true), (0, false)] {
        let tick = serde_json::json!({
            "last_tick_ms": 6001,
            "slowest_claim_ms": 6000,
            "open_claims": 1,
            "live_jobs": 0,
            "live_worktrees": 0,
            "tick_unix": 1_800_000_000,
            "slow_tick_streak": streak
        });
        std::fs::write(&tick_path, tick.to_string()).expect("write tick streak fixture");
        assert!(
            matches!(
                fixture.request(MonitorQuery::Doctor),
                MonitorReply::Doctor(view)
                    if view.entries.iter().any(|entry| entry.kind == DoctorKind::TickSlow) == expected
            ),
            "slow_tick_streak={streak} must produce TickSlow={expected}"
        );
    }

    std::fs::write(
        &tick_path,
        r#"{"last_tick_ms":6001,"slowest_claim_ms":6000,"open_claims":1,"live_jobs":0,"live_worktrees":0,"tick_unix":1800000000}"#,
    )
    .expect("write legacy tick fixture without slow_tick_streak");
    assert!(matches!(
        fixture.request(MonitorQuery::Doctor),
        MonitorReply::Doctor(view)
            if !view.entries.iter().any(|entry| entry.kind == DoctorKind::TickSlow)
    ));
}

#[test]
fn s15_3_transport_limits_and_malformed_framing_are_isolated() {
    use std::io;

    // 閒置關線與慢訂閱者段落共用注入 250 ms 讀取閒置期限的 server；壞 JSON 與超長行段落各用獨立 server（見下）。
    let fixture = Fixture::new();
    seed_large_replay(&fixture, 1_000, 3_072);
    let reply_write_timeout = Duration::from_millis(350);
    let _server = fixture.start_server_with_limits(Duration::from_millis(250), reply_write_timeout);

    let mut idle = RawMonitorClient::connect(&fixture.runtime.paths.monitor_endpoint)
        .expect("connect idle raw client");
    idle.write_all(br#"{"protocol":2"#)
        .expect("send incomplete request without a newline");
    idle.wait_closed(Duration::from_secs(2))
        .expect("idle request connection closes at the injected read deadline");
    assert!(
        matches!(
            fixture.request(MonitorQuery::NextStep {
                claim: fixture.claim.clone()
            }),
            MonitorReply::NextStep(_)
        ),
        "an idle connection must not block another query"
    );

    // 壞 JSON 段落使用獨立 server，讀取閒置期限拉長到 2 秒：同一連線的接續請求在重負載下不應被閒置關線。
    let malformed_fixture = Fixture::new();
    let _malformed_server =
        malformed_fixture.start_server_with_limits(Duration::from_secs(2), reply_write_timeout);
    let mut malformed =
        RawMonitorClient::connect(&malformed_fixture.runtime.paths.monitor_endpoint)
            .expect("connect malformed framing client");
    for invalid_request in [b"not-json\n".as_slice(), b"null\n".as_slice()] {
        malformed
            .write_all(invalid_request)
            .expect("write complete malformed request line");
        assert!(matches!(
            serde_json::from_slice::<MonitorReply>(
                &malformed
                    .read_line(Duration::from_secs(2))
                    .expect("read malformed request reply")
            ),
            Ok(MonitorReply::Error(MonitorError::Malformed))
        ));
    }
    let valid = monitor_request(
        MonitorQuery::Events {
            after: malformed_fixture.baseline_cursor,
            limit: 0,
        },
        3,
    );
    let mut valid_line = serde_json::to_vec(&valid).expect("serialize next valid request");
    valid_line.push(b'\n');
    malformed
        .write_all(&valid_line)
        .expect("reuse connection after malformed JSON lines");
    assert!(matches!(
        serde_json::from_slice::<MonitorReply>(
            &malformed
                .read_line(Duration::from_secs(2))
                .expect("read valid request reply after malformed lines")
        ),
        Ok(MonitorReply::Events { .. })
    ));

    // 超長行段落使用獨立 server，讀取閒置期限拉長到 30 秒：關線只能來自超限判斷，不能來自閒置逾時。
    let oversized_fixture = Fixture::new();
    let _oversized_server =
        oversized_fixture.start_server_with_limits(Duration::from_secs(30), reply_write_timeout);
    let mut oversized =
        RawMonitorClient::connect(&oversized_fixture.runtime.paths.monitor_endpoint)
            .expect("connect oversized framing client");
    let mut oversized_line = vec![b'x'; 4 * 1024 * 1024 + 1];
    oversized_line.push(b'\n');
    let mut oversized_writer = oversized
        .try_clone()
        .expect("clone oversized request writer so response can be read concurrently");
    let oversized_sender = thread::spawn(move || oversized_writer.write_all(&oversized_line));
    assert!(matches!(
        serde_json::from_slice::<MonitorReply>(
            &oversized
                .read_line(Duration::from_secs(2))
                .expect("read oversized request error before close")
        ),
        Ok(MonitorReply::Error(MonitorError::Malformed))
    ));
    if let Err(error) = oversized_sender
        .join()
        .expect("oversized request sender must not panic")
    {
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ),
            "oversized request write only fails if server already closed it: {error}"
        );
    }
    // 超限回覆之後，同一連線再送合法請求：伺服端已關線，只能讀到 EOF（或對端重設），不得有第二個回覆。
    let mut next_line = serde_json::to_vec(&monitor_request(
        MonitorQuery::Events {
            after: oversized_fixture.baseline_cursor,
            limit: 0,
        },
        3,
    ))
    .expect("serialize request after oversized line");
    next_line.push(b'\n');
    if let Err(error) = oversized.write_all(&next_line) {
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ),
            "request after oversized line failed for an unexpected reason: {error}"
        );
    }
    match oversized.read_line(Duration::from_secs(2)) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
            ) => {}
        other => panic!(
            "oversized framing error must close the connection without answering the next request, got {:?}",
            other.map(|line| String::from_utf8_lossy(&line).into_owned())
        ),
    }

    let mut slow_subscriber = RawMonitorClient::connect(&fixture.runtime.paths.monitor_endpoint)
        .expect("connect slow replay subscriber");
    let mut subscribe = serde_json::to_vec(&monitor_request(
        MonitorQuery::Subscribe {
            after: fixture.baseline_cursor,
        },
        3,
    ))
    .expect("serialize Subscribe request");
    subscribe.push(b'\n');
    slow_subscriber
        .write_all(&subscribe)
        .expect("send Subscribe request without reading replay");
    assert!(
        matches!(
            fixture.request(MonitorQuery::NextStep {
                claim: fixture.claim.clone()
            }),
            MonitorReply::NextStep(_)
        ),
        "a blocked replay write must not prevent other connections from querying"
    );
    // 不得在寫入期限前消化緩衝：wait_closed 會讀取並丟棄伺服端已排入的 replay。若先讀取，
    // 阻塞中的寫入會持續推進，伺服端就永遠不會因寫入期限而關閉。因此先睡到明顯超過期限
    // （3 倍，約 1 秒），讓伺服端先因期限關閉，之後才排空緩衝並確認 EOF。
    thread::sleep(reply_write_timeout * 3);
    slow_subscriber
        .wait_closed(Duration::from_secs(3))
        .expect("Subscribe client that does not read is closed at the injected write deadline");
}

#[test]
fn s15_2_subscribe_replay_multiple_pages_is_not_throttled() {
    // 2001 筆回放會切成兩頁滿頁（各 1000 筆）加一頁不滿（1 筆）。注入 5 秒的輪詢間隔後：
    // 若每頁都睡，前兩頁後各睡 5 秒，訂閱端至少要等 10 秒才會收到第 2001 筆；
    // 沒有節流時只剩處理時間。總耗時須小於一個注入間隔（5 秒），兩者差距夠大，
    // 因此不依賴機器速度。間隔由 2 秒放寬為 5 秒：windows-latest 的 CI 曾在 2 秒上限下失敗，
    // 每頁都睡的錯誤實作仍至少 10 秒，鑑別力不變。
    const EVENT_COUNT: usize = 2_001;
    const INJECTED_POLL_INTERVAL: Duration = Duration::from_secs(5);
    let fixture = Fixture::new();
    seed_large_replay(&fixture, EVENT_COUNT as u32, 32);
    let _server = fixture.start_server_with_subscribe_poll_interval(INJECTED_POLL_INTERVAL);
    let started = Instant::now();
    let mut received = 0;
    thala_daemon::monitor::client::subscribe(
        &fixture.runtime.paths.monitor_endpoint,
        fixture.baseline_cursor,
        |_| {
            received += 1;
            received < EVENT_COUNT
        },
    )
    .expect("finish three-page subscription replay");
    assert_eq!(received, EVENT_COUNT);
    assert!(
        started.elapsed() < INJECTED_POLL_INTERVAL,
        "three replay pages must not each incur the injected 5 s empty-page poll"
    );
}

#[test]
fn s15_2_subscribe_poll_sleep_observes_stop_within_deadline() {
    // m3-wp7-r12-rulings (b): a subscriber idling in an injected 30 s poll sleep must not hold the
    // server past its shutdown deadline. The stop flag, not the poll interval, ends the wait.
    const INJECTED_POLL_INTERVAL: Duration = Duration::from_secs(30);
    const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);
    let fixture = Fixture::new();
    let mut server = fixture.start_server_with_subscribe_poll_interval(INJECTED_POLL_INTERVAL);
    insert_event(&fixture, "claim_submitted");
    let endpoint = fixture.runtime.paths.monitor_endpoint.clone();
    let baseline = fixture.baseline_cursor;
    let (delivered_tx, delivered) = mpsc::channel();
    // The subscriber is detached: once the server stops, its connection ends and it returns on its own.
    thread::spawn(move || {
        let _ = thala_daemon::monitor::client::subscribe(&endpoint, baseline, |_| {
            let _ = delivered_tx.send(());
            true
        });
    });
    // Receiving the event shows the subscription is established. The server then reads an empty page
    // and enters the 30 s poll sleep; the short settle lets it reach that sleep before the stop.
    wait_for_event(&delivered, Duration::from_secs(5));
    thread::sleep(Duration::from_millis(200));
    server
        .stop_with_timeout(SHUTDOWN_DEADLINE)
        .expect("server must stop within the shutdown deadline while a poll sleep is pending");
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
            &monitor_request(MonitorQuery::Status { claim: None }, 2),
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
    let stop = std::sync::Arc::new(AtomicBool::new(true));
    let result = thala_daemon::monitor::server::serve(
        &endpoint.to_string_lossy(),
        &fixture.runtime.paths.state_db,
        &fixture.runtime.paths.state_dir,
        &fixture.runtime.paths.runtime_root,
        None,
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
        None,
        std::sync::Arc::new(AtomicBool::new(true)),
    );
    assert!(matches!(
        result,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied
    ));
    assert!(!endpoint.exists());
}

/// bind、chown 與 chmod 三步之間 socket 會短暫存在：輪詢到 uid 與權限都達最終值，或 serve 已結束、逾時。
/// 回傳最後觀察到的 metadata；從未觀察到 socket 時為 None。
#[cfg(target_os = "linux")]
fn wait_for_core_owned_socket(
    endpoint: &std::path::Path,
    core_uid: u32,
    server: &thread::JoinHandle<std::io::Result<()>>,
) -> Option<std::fs::Metadata> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut observed = None;
    loop {
        if let Ok(metadata) = std::fs::symlink_metadata(endpoint) {
            let settled =
                metadata.uid() == core_uid && metadata.permissions().mode() & 0o777 == 0o600;
            observed = Some(metadata);
            if settled {
                break;
            }
        }
        if server.is_finished() || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    observed
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the test job UID created by CI"]
fn linux_monitor_root_mode_uses_core_uid_for_endpoint_directory_and_socket() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    use std::sync::atomic::{AtomicBool, Ordering};

    let fixture = Fixture::new_root_mode();
    let parent = fixture.runtime.root.path().join("monitor-core-owned");
    std::fs::create_dir(&parent).expect("create endpoint directory before assigning Core UID");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .expect("make endpoint directory private");
    chown(
        &parent,
        Some(common::TEST_CORE_UID),
        Some(common::TEST_CORE_GID),
    )
    .expect("assign endpoint directory to Core UID");

    let endpoint = parent.join("monitor.sock");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let server_stop = std::sync::Arc::clone(&stop);
    let state_db = fixture.runtime.paths.state_db.clone();
    let state_dir = fixture.runtime.paths.state_dir.clone();
    let runtime_root = fixture.runtime.paths.runtime_root.clone();
    let endpoint_for_thread = endpoint.to_string_lossy().into_owned();
    let server = thread::spawn(move || {
        thala_daemon::monitor::server::serve(
            &endpoint_for_thread,
            &state_db,
            &state_dir,
            &runtime_root,
            Some((common::TEST_CORE_UID, common::TEST_CORE_GID)),
            server_stop,
        )
    });
    let socket_metadata = wait_for_core_owned_socket(&endpoint, common::TEST_CORE_UID, &server);
    stop.store(true, Ordering::Release);
    let result = server.join().expect("monitor server thread must not panic");
    assert!(
        result.is_ok(),
        "Core-owned endpoint directory is accepted: {result:?}"
    );
    let socket_metadata = socket_metadata.expect("monitor socket was created");
    assert_eq!(socket_metadata.uid(), common::TEST_CORE_UID);
    assert_eq!(socket_metadata.permissions().mode() & 0o777, 0o600);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the test job UID created by CI"]
fn linux_monitor_root_mode_creates_missing_endpoint_directory_for_core_uid() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::sync::atomic::{AtomicBool, Ordering};

    // 父目錄存在、endpoint 目錄不存在：daemon 以 root 建立目錄，並交給 Core UID。
    let fixture = Fixture::new_root_mode();
    let endpoint_dir = fixture.runtime.root.path().join("monitor-created-for-core");
    assert!(!endpoint_dir.exists(), "endpoint directory starts absent");
    let endpoint = endpoint_dir.join("monitor.sock");

    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let server_stop = std::sync::Arc::clone(&stop);
    let state_db = fixture.runtime.paths.state_db.clone();
    let state_dir = fixture.runtime.paths.state_dir.clone();
    let runtime_root = fixture.runtime.paths.runtime_root.clone();
    let endpoint_for_thread = endpoint.to_string_lossy().into_owned();
    let server = thread::spawn(move || {
        thala_daemon::monitor::server::serve(
            &endpoint_for_thread,
            &state_db,
            &state_dir,
            &runtime_root,
            Some((common::TEST_CORE_UID, common::TEST_CORE_GID)),
            server_stop,
        )
    });
    let socket_metadata = wait_for_core_owned_socket(&endpoint, common::TEST_CORE_UID, &server);
    stop.store(true, Ordering::Release);
    let result = server.join().expect("monitor server thread must not panic");
    assert!(
        result.is_ok(),
        "missing endpoint directory is created for Core UID: {result:?}"
    );

    let directory =
        std::fs::symlink_metadata(&endpoint_dir).expect("read created endpoint directory");
    assert!(
        directory.is_dir(),
        "created endpoint directory is a real directory"
    );
    assert_eq!(directory.uid(), common::TEST_CORE_UID);
    assert_eq!(
        directory.permissions().mode() & 0o077,
        0,
        "created endpoint directory has no group or other permission bits"
    );
    let socket_metadata = socket_metadata.expect("monitor socket was created");
    assert_eq!(socket_metadata.uid(), common::TEST_CORE_UID);
    assert_eq!(socket_metadata.permissions().mode() & 0o777, 0o600);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the test job UID created by CI"]
fn linux_monitor_root_mode_refuses_endpoint_directory_not_owned_by_core_uid() {
    use std::os::unix::fs::{chown, PermissionsExt};
    use std::sync::atomic::AtomicBool;

    let fixture = Fixture::new_root_mode();
    let parent = fixture.runtime.root.path().join("monitor-wrong-owner");
    std::fs::create_dir(&parent).expect("create endpoint directory");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .expect("make endpoint directory private");
    chown(
        &parent,
        Some(common::TEST_JOB_UID),
        Some(common::TEST_JOB_GID),
    )
    .expect("assign endpoint directory to an owner other than Core UID");

    let endpoint = parent.join("monitor.sock");
    let result = thala_daemon::monitor::server::serve(
        &endpoint.to_string_lossy(),
        &fixture.runtime.paths.state_db,
        &fixture.runtime.paths.state_dir,
        &fixture.runtime.paths.runtime_root,
        Some((common::TEST_CORE_UID, common::TEST_CORE_GID)),
        std::sync::Arc::new(AtomicBool::new(true)),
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
        3,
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

#[cfg(target_os = "linux")]
#[test]
fn linux_monitor_shutdown_cancels_large_subscribe_replay() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;

    let fixture = Fixture::new();
    seed_large_replay(&fixture, 1_000, 3_072);
    let mut server = fixture.start_server();
    let mut reader = BufReader::new(
        UnixStream::connect(&fixture.runtime.paths.monitor_endpoint)
            .expect("connect slow replay consumer"),
    );
    let request = monitor_request(
        MonitorQuery::Subscribe {
            after: fixture.baseline_cursor,
        },
        3,
    );
    serde_json::to_writer(reader.get_mut(), &request).expect("write subscribe request");
    reader
        .get_mut()
        .write_all(b"\n")
        .expect("terminate subscribe request");
    let mut first_event = Vec::new();
    reader
        .read_until(b'\n', &mut first_event)
        .expect("receive the first replay event");
    assert!(matches!(
        serde_json::from_slice::<MonitorReply>(&first_event),
        Ok(MonitorReply::Event(_))
    ));

    // Stop reading so the bounded socket buffer fills and the server worker blocks on a write.
    thread::sleep(Duration::from_millis(1_500));

    let started = Instant::now();
    server
        .stop_with_timeout(Duration::from_secs(5))
        .expect("shutdown cancels the in-progress write before the five-second bound");
    assert!(started.elapsed() < Duration::from_secs(5));
    let mut remaining_replay = Vec::new();
    reader
        .read_to_end(&mut remaining_replay)
        .expect("shutdown closes the replay connection");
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

#[test]
fn m5_status_and_next_step_carry_blocked_reasons_and_waiting_conditions() {
    use thala_domain::next_step::{BlockedReason, WaitingCondition};

    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    let mut view = fixture.view.clone();
    view.rendered.blocked_reasons = Some(vec![BlockedReason::SpecContradiction("矛盾".into())]);
    view.rendered.waiting_conditions = Some(vec![WaitingCondition::AgentCapacity]);
    thala_store::write::persist_derived_view(&connection, &view).expect("persist derived view");

    assert_eq!(
        fixture.request(MonitorQuery::NextStep {
            claim: fixture.claim.clone()
        }),
        MonitorReply::NextStep(view.clone())
    );
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status {
        claim: Some(fixture.claim.clone()),
    }) else {
        panic!("status reply expected");
    };
    assert_eq!(status.claims[0].rendered, view.rendered);
    assert_eq!(
        status.claims[0].rendered.waiting_conditions,
        Some(vec![WaitingCondition::AgentCapacity])
    );
}

#[test]
fn m5_protocol_two_request_is_rejected_by_protocol_three_server() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let reply = thala_daemon::monitor::client::request(
        &fixture.runtime.paths.monitor_endpoint,
        &monitor_request(
            MonitorQuery::NextStep {
                claim: fixture.claim.clone(),
            },
            2,
        ),
    )
    .expect("protocol mismatch is a reply");
    assert_eq!(
        reply,
        MonitorReply::Error(MonitorError::ProtocolMismatch {
            supported: thala_domain::projection::MonitorProtocolVersion(3),
        })
    );
}

#[test]
fn n1_status_carries_claim_identity_equal_to_store_and_omits_absent_parent() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    let connection = fixture.open_database();
    let facts = thala_store::facts::load_claim_facts(&connection, &fixture.claim)
        .expect("load claim facts");
    let (repo, workflow, branch, issue, parent, root): (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
    ) = connection
        .query_row(
            "SELECT repo, workflow_identity, target_branch, issue_ref, parent_claim_id, root_claim_id
             FROM claims WHERE claim_id = ?1",
            [fixture.claim.as_ref()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("claim row");
    assert!(parent.is_none(), "fixture claim has no parent");

    let mut view = fixture.view.clone();
    view.repo = Some(facts.claim.repo.clone());
    view.workflow_identity = Some(facts.claim.workflow.clone());
    view.workflow_kind = Some(facts.workflow.kind);
    view.target_branch = Some(facts.claim.target_branch.clone());
    view.issue = facts.claim.issue.clone();
    view.parent = facts.claim.parent.clone();
    view.root = Some(facts.claim.root.clone());
    thala_store::write::persist_derived_view(&connection, &view).expect("persist derived view");

    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status {
        claim: Some(fixture.claim.clone()),
    }) else {
        panic!("status reply expected");
    };
    let claim = &status.claims[0];
    assert_eq!(
        claim.repo.as_ref().map(|value| value.0.as_str()),
        Some(repo.as_str())
    );
    assert_eq!(
        serde_json::to_value(&claim.workflow_identity).unwrap(),
        serde_json::json!(workflow)
    );
    assert_eq!(claim.workflow_kind, Some(facts.workflow.kind));
    assert_eq!(
        claim.target_branch.as_ref().map(|value| value.0.as_str()),
        Some(branch.as_str())
    );
    assert_eq!(claim.issue, issue);
    assert_eq!(claim.parent, None);
    assert_eq!(claim.root.as_ref().map(AsRef::as_ref), Some(root.as_str()));
    let json = serde_json::to_value(claim).unwrap();
    assert!(json.get("parent").is_none(), "沒有父 claim 時 parent 省略");
    assert!(json.get("repo").is_some());
}

#[test]
fn n1_child_claim_identity_flows_from_store_through_derived_view_to_status() {
    use thala_domain::next_step::{derive_next_step, Derivation};
    use thala_domain::ports::DeterministicFallback;

    let fixture = Fixture::new();
    let parent = fixture.claim.clone();
    // 子 claim：非空 issue、parent 為 fixture claim、root 不等於自身。
    let (child, _) = fixture.seed_claim_with("n1-child-claim", |facts| {
        facts.claim.issue = Some("owner/repo#62".to_owned());
        facts.claim.parent = Some(parent.clone());
        facts.claim.root = parent.clone();
    });
    assert_ne!(child, parent);

    let connection = fixture.open_database();
    let (issue, db_parent, db_root, repo, branch, workflow): (
        Option<String>,
        Option<String>,
        String,
        String,
        String,
        String,
    ) = connection
        .query_row(
            "SELECT issue_ref, parent_claim_id, root_claim_id, repo, target_branch, workflow_identity
             FROM claims WHERE claim_id = ?1",
            [child.as_ref()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("child claim row");
    assert_eq!(issue.as_deref(), Some("owner/repo#62"));
    assert_eq!(db_parent.as_deref(), Some(parent.as_ref()));
    assert_eq!(db_root, parent.as_ref());

    // 正式路徑：store 載入 facts → 推導 → derived_view_for → 持久化。
    let facts = thala_store::facts::load_claim_facts(&connection, &child).expect("load facts");
    let git =
        thala_git::cli::GitCli::open(&fixture.runtime.repo_dir).expect("open isolated repository");
    let Derivation::Continue(step) = derive_next_step(&facts, &git, &DeterministicFallback) else {
        panic!("child claim fixture must stay open");
    };
    let view = thala_domain::projection::derived_view_for(&step, &facts, &facts.workflow, 5);
    thala_store::write::persist_derived_view(&connection, &view).expect("persist derived view");

    let _server = fixture.start_server();
    let MonitorReply::Status(status) = fixture.request(MonitorQuery::Status {
        claim: Some(child.clone()),
    }) else {
        panic!("status reply expected");
    };
    let claim = &status.claims[0];
    assert_eq!(
        claim.repo.as_ref().map(|v| v.0.as_str()),
        Some(repo.as_str())
    );
    assert_eq!(
        serde_json::to_value(&claim.workflow_identity).unwrap(),
        serde_json::json!(workflow)
    );
    assert_eq!(claim.workflow_kind, Some(facts.workflow.kind));
    assert_eq!(
        claim.target_branch.as_ref().map(|v| v.0.as_str()),
        Some(branch.as_str())
    );
    assert_eq!(claim.issue, issue);
    assert_eq!(
        claim.parent.as_ref().map(AsRef::as_ref),
        Some(parent.as_ref())
    );
    assert_eq!(
        claim.root.as_ref().map(AsRef::as_ref),
        Some(db_root.as_str())
    );
    assert_ne!(claim.root.as_ref(), Some(&child));
}

#[test]
fn n1_protocol_three_request_reads_identity_fields_and_old_view_json_still_decodes() {
    let fixture = Fixture::new();
    let _server = fixture.start_server();
    // 舊 view JSON（沒有 N1 欄位）必須仍可反序列化，身分欄位為 None。
    let mut value = serde_json::to_value(&fixture.view).unwrap();
    for key in [
        "repo",
        "workflow_identity",
        "workflow_kind",
        "target_branch",
        "issue",
        "parent",
        "root",
    ] {
        value.as_object_mut().unwrap().remove(key);
    }
    let old: thala_domain::projection::DerivedViewRecord =
        serde_json::from_value(value).expect("舊 view JSON 可反序列化");
    assert!(old.repo.is_none() && old.root.is_none() && old.workflow_kind.is_none());

    let reply = thala_daemon::monitor::client::request(
        &fixture.runtime.paths.monitor_endpoint,
        &monitor_request(
            MonitorQuery::Status {
                claim: Some(fixture.claim.clone()),
            },
            3,
        ),
    )
    .expect("protocol 3 status reply");
    let MonitorReply::Status(status) = reply else {
        panic!("status reply expected");
    };
    assert_eq!(status.claims.len(), 1);
    assert_eq!(thala_daemon::release::MONITOR_WIRE, 3);
}
