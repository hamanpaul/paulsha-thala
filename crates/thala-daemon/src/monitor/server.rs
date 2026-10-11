use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rusqlite::Connection;
use thala_domain::ids::ClaimId;
use thala_domain::job::{JobRef, JobState, RuntimeRecord};
use thala_domain::projection::{
    ClaimStatusView, DoctorEntry, DoctorKind, InspectTarget, InspectView, MonitorCursor,
    MonitorError, MonitorProtocolVersion, MonitorQuery, MonitorReply, MonitorRequest,
    RuntimeStatusView, StatusView, TickStatsView,
};
use thala_store::facts;

const SUPPORTED_PROTOCOL: MonitorProtocolVersion = MonitorProtocolVersion(1);
const MAX_JSON_LINE: usize = 4 * 1024 * 1024;
const SUBSCRIBE_POLL_INTERVAL: Duration = Duration::from_millis(200);
const EVENT_PAGE_SIZE: u32 = 1024;

pub(crate) trait MonitorConnection: Read + Write + Send + 'static {
    fn peer_is_open(&mut self) -> io::Result<bool>;
}

/// Serve the configured local monitor endpoint until shutdown is requested.
pub fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        crate::monitor::unix::serve(endpoint, state_db, state_dir, runtime_root, stop)
    }
    #[cfg(windows)]
    {
        crate::monitor::windows::serve(endpoint, state_db, state_dir, runtime_root, stop)
    }
}

pub(crate) fn spawn_connection<C: MonitorConnection>(
    connection: C,
    state_db: String,
    state_dir: String,
    runtime_root: String,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let _ = serve_connection(connection, &state_db, &state_dir, &runtime_root, stop);
    });
}

fn serve_connection<C: MonitorConnection>(
    connection: C,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let database =
        thala_store::connection::open_read_only(Path::new(state_db)).map_err(store_io_error)?;
    let mut reader = BufReader::new(connection);
    loop {
        let line = match read_json_line(&mut reader) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                write_reply(
                    reader.get_mut(),
                    &MonitorReply::Error(MonitorError::Malformed),
                )?;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let request = match serde_json::from_slice::<MonitorRequest>(&line) {
            Ok(request) => request,
            Err(_) => {
                write_reply(
                    reader.get_mut(),
                    &MonitorReply::Error(MonitorError::Malformed),
                )?;
                continue;
            }
        };
        if request.protocol != SUPPORTED_PROTOCOL {
            write_reply(
                reader.get_mut(),
                &MonitorReply::Error(MonitorError::ProtocolMismatch {
                    supported: SUPPORTED_PROTOCOL,
                }),
            )?;
            continue;
        }
        if let MonitorQuery::Subscribe { after } = &request.query {
            return subscribe(&database, &mut reader, *after, &stop);
        }
        let reply = query(
            &database,
            &request.query,
            Path::new(state_dir),
            Path::new(runtime_root),
        );
        write_reply(reader.get_mut(), &reply)?;
    }
}

fn read_json_line(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(consumed) > MAX_JSON_LINE {
            reader.consume(consumed);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "monitor JSON line exceeds 4 MiB",
            ));
        }
        let has_newline = available[consumed - 1] == b'\n';
        line.extend_from_slice(&available[..consumed]);
        reader.consume(consumed);
        if has_newline {
            return Ok(Some(line));
        }
    }
}

fn write_reply(writer: &mut impl Write, reply: &MonitorReply) -> io::Result<()> {
    let mut line = serde_json::to_vec(reply).map_err(io::Error::other)?;
    if line.len().saturating_add(1) > MAX_JSON_LINE {
        line = serde_json::to_vec(&MonitorReply::Error(MonitorError::Malformed))
            .map_err(io::Error::other)?;
    }
    writer.write_all(&line)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn subscribe<C: MonitorConnection>(
    connection: &Connection,
    reader: &mut BufReader<C>,
    mut cursor: MonitorCursor,
    stop: &AtomicBool,
) -> io::Result<()> {
    loop {
        let (events, next) = match facts::events_after(connection, cursor, EVENT_PAGE_SIZE) {
            Ok(page) => page,
            Err(error) => {
                write_reply(reader.get_mut(), &MonitorReply::Error(monitor_error(error)))?;
                return Ok(());
            }
        };
        for event in events {
            write_reply(reader.get_mut(), &MonitorReply::Event(event.clone()))?;
            cursor = event.cursor;
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if !reader.get_mut().peer_is_open()? {
            return Ok(());
        }
        if next == cursor {
            thread::sleep(SUBSCRIBE_POLL_INTERVAL);
        }
    }
}

fn query(
    connection: &Connection,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
) -> MonitorReply {
    match request {
        MonitorQuery::Status { claim } => {
            status(connection, claim.as_ref(), state_dir, runtime_root)
        }
        MonitorQuery::Inspect { claim, target } => inspect(connection, claim, target, runtime_root),
        MonitorQuery::NextStep { claim } => match load_view(connection, claim) {
            Ok(Some(view)) => MonitorReply::NextStep(view),
            Ok(None) => MonitorReply::Error(MonitorError::NotFound),
            Err(error) => view_error(claim, error),
        },
        MonitorQuery::DecisionQueue => {
            let mut questions = Vec::new();
            let claims = match view_claims(connection) {
                Ok(claims) => claims,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            for claim in claims {
                match load_view(connection, &claim) {
                    Ok(Some(view)) => questions.extend(
                        view.questions
                            .into_iter()
                            .map(|question| (claim.clone(), question)),
                    ),
                    Ok(None) => {}
                    Err(error) if is_corrupt_view(&error) => {}
                    Err(_) => return MonitorReply::Error(MonitorError::Malformed),
                }
            }
            MonitorReply::DecisionQueue(questions)
        }
        MonitorQuery::WorkflowProgress { claim } => match load_view(connection, claim) {
            Ok(Some(view)) => MonitorReply::WorkflowProgress(view.progress),
            Ok(None) => MonitorReply::Error(MonitorError::NotFound),
            Err(error) => view_error(claim, error),
        },
        MonitorQuery::Events { after, limit } => {
            match facts::events_after(connection, *after, *limit) {
                Ok((events, next)) => MonitorReply::Events { events, next },
                Err(error) => MonitorReply::Error(monitor_error(error)),
            }
        }
        MonitorQuery::Subscribe { .. } => MonitorReply::Error(MonitorError::Malformed),
        MonitorQuery::RuntimeStatus => runtime_status(connection, state_dir, runtime_root),
        MonitorQuery::Doctor => doctor(connection, state_dir),
    }
}

fn status(
    connection: &Connection,
    requested_claim: Option<&ClaimId>,
    state_dir: &Path,
    runtime_root: &Path,
) -> MonitorReply {
    let current_seq = match connection.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(value) if value >= 0 => value as u64,
        _ => return MonitorReply::Error(MonitorError::Malformed),
    };
    let claims = if let Some(claim) = requested_claim {
        match load_view(connection, claim) {
            Ok(Some(view)) => vec![view],
            Ok(None) => return MonitorReply::Error(MonitorError::NotFound),
            Err(error) => return view_error(claim, error),
        }
    } else {
        let claims = match view_claims(connection) {
            Ok(claims) => claims,
            Err(_) => return MonitorReply::Error(MonitorError::Malformed),
        };
        let mut views = Vec::with_capacity(claims.len());
        for claim in claims {
            match load_view(connection, &claim) {
                Ok(Some(view)) => views.push(view),
                Ok(None) => {}
                Err(error) if is_corrupt_view(&error) => {}
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
        }
        views
    };
    let mut claim_statuses = Vec::with_capacity(claims.len());
    for view in claims {
        match claim_status(connection, view, current_seq) {
            Ok(status) => claim_statuses.push(status),
            Err(_) => return MonitorReply::Error(MonitorError::Malformed),
        }
    }
    let runtime = match runtime_status_view(connection, state_dir, runtime_root) {
        Ok(runtime) => runtime,
        Err(_) => return MonitorReply::Error(MonitorError::Malformed),
    };
    MonitorReply::Status(StatusView {
        claims: claim_statuses,
        runtime,
        degraded: false,
    })
}

fn claim_status(
    connection: &Connection,
    view: thala_domain::projection::DerivedViewRecord,
    current_seq: u64,
) -> Result<ClaimStatusView, thala_store::connection::StoreError> {
    let jobs = facts::load_jobs(connection, &view.claim)?;
    let running_jobs = jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Launched(_)))
        .map(|job| job.r#ref.clone())
        .collect();
    let pending_launch = jobs
        .iter()
        .filter(|job| matches!(job.state, JobState::Ready) && job.current)
        .map(|job| job.r#ref.clone())
        .collect();
    let launch_refusals = facts::load_launch_refusals(connection, &view.claim)?;
    let pending_answers =
        u32::try_from(facts::load_pending_answer_requests(connection, &view.claim)?.len())
            .map_err(|_| {
                thala_store::connection::StoreError::InvalidData("回答要求數量超出範圍".into())
            })?;
    let mut outcomes = connection.prepare(
        "SELECT outcome FROM answer_requests WHERE claim_id = ?1 AND outcome IS NOT NULL
         ORDER BY requested_seq DESC, request_id DESC",
    )?;
    let recent_answer_outcomes = outcomes
        .query_map([view.claim.as_ref()], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ClaimStatusView {
        claim: view.claim,
        closed: view.closed,
        rendered: view.rendered,
        facts_seq: view.facts_seq,
        view_stale: view.facts_seq.0 < current_seq,
        derived_unix: view.derived_unix,
        running_jobs,
        pending_launch,
        launch_refusals,
        pending_answers,
        recent_answer_outcomes,
    })
}

fn inspect(
    connection: &Connection,
    claim: &ClaimId,
    target: &InspectTarget,
    runtime_root: &Path,
) -> MonitorReply {
    let reply = match target {
        InspectTarget::Job(job_ref) => {
            let jobs = match facts::load_jobs(connection, claim) {
                Ok(jobs) => jobs,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let Some(job) = jobs.into_iter().find(|job| job.r#ref == *job_ref) else {
                return MonitorReply::Error(MonitorError::NotFound);
            };
            let runtime = load_job_runtime(runtime_root, job_ref);
            let results = match facts::load_job_results(connection, claim) {
                Ok(results) => results
                    .into_iter()
                    .filter(|result| result.binding.job == *job_ref)
                    .collect(),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            InspectView::Job {
                job,
                runtime,
                results,
            }
        }
        InspectTarget::Candidate(candidate_id) => {
            let candidates = match facts::load_candidates(connection, claim) {
                Ok(candidates) => candidates,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let Some(candidate) = candidates
                .into_iter()
                .find(|candidate| candidate.id == *candidate_id)
            else {
                return MonitorReply::Error(MonitorError::NotFound);
            };
            match serde_json::to_value(candidate) {
                Ok(value) => InspectView::Candidate(value),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
        }
        InspectTarget::Evidence(evidence_id) => {
            let evidence = match facts::load_evidence(connection, claim) {
                Ok(evidence) => evidence,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let Some(evidence) = evidence
                .into_iter()
                .find(|evidence| evidence.id == *evidence_id)
            else {
                return MonitorReply::Error(MonitorError::NotFound);
            };
            match serde_json::to_value(evidence) {
                Ok(value) => InspectView::Evidence(value),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
        }
    };
    MonitorReply::Inspect(reply)
}

fn load_job_runtime(runtime_root: &Path, job: &JobRef) -> Option<RuntimeRecord> {
    let path = runtime_root
        .join(format!("job-{}@{}", job.job, job.attempt))
        .join("runtime.json");
    let runtime: RuntimeRecord = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (runtime.job == *job).then_some(runtime)
}

fn runtime_status(connection: &Connection, state_dir: &Path, runtime_root: &Path) -> MonitorReply {
    match runtime_status_view(connection, state_dir, runtime_root) {
        Ok(view) => MonitorReply::RuntimeStatus(view),
        Err(_) => MonitorReply::Error(MonitorError::Malformed),
    }
}

fn runtime_status_view(
    connection: &Connection,
    state_dir: &Path,
    runtime_root: &Path,
) -> Result<RuntimeStatusView, thala_store::connection::StoreError> {
    let mut view = facts::load_runtime_status(connection, current_unix_seconds())?;
    view.tick = read_tick_stats(state_dir);
    view.isolation = latest_runtime_isolation(runtime_root, view.runtime_instance_id.as_deref());
    Ok(view)
}

fn read_tick_stats(state_dir: &Path) -> Option<TickStatsView> {
    let bytes = fs::read(state_dir.join("core-tick.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn latest_runtime_isolation(
    runtime_root: &Path,
    instance: Option<&str>,
) -> Option<thala_domain::job::JobIsolation> {
    let mut latest: Option<RuntimeRecord> = None;
    for entry in fs::read_dir(runtime_root).ok()?.flatten() {
        if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path().join("runtime.json")) else {
            continue;
        };
        let Ok(runtime) = serde_json::from_slice::<RuntimeRecord>(&bytes) else {
            continue;
        };
        if instance.is_some_and(|instance| runtime.envelope.runtime_instance_id != instance) {
            continue;
        }
        let is_newer = match latest.as_ref() {
            None => true,
            Some(previous) => runtime.launched_unix > previous.launched_unix,
        };
        if is_newer {
            latest = Some(runtime);
        }
    }
    latest.map(|runtime| runtime.isolation)
}

fn doctor(connection: &Connection, state_dir: &Path) -> MonitorReply {
    let mut view = match facts::load_doctor_facts(connection) {
        Ok(view) => view,
        Err(_) => return MonitorReply::Error(MonitorError::Malformed),
    };
    if read_tick_stats(state_dir).is_some_and(|tick| tick.last_tick_ms > 5_000) {
        view.entries.push(DoctorEntry {
            kind: DoctorKind::TickSlow,
            claim: None,
            job: None,
            detail: "最近一次 tick 超過 5 秒".to_owned(),
        });
    }
    MonitorReply::Doctor(view)
}

fn view_claims(connection: &Connection) -> rusqlite::Result<Vec<ClaimId>> {
    let mut statement =
        connection.prepare("SELECT claim_id FROM derived_views ORDER BY claim_id")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|row| row.map(ClaimId::from)).collect()
}

fn load_view(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<thala_domain::projection::DerivedViewRecord>, thala_store::connection::StoreError>
{
    facts::load_derived_view(connection, claim)
}

fn is_corrupt_view(error: &thala_store::connection::StoreError) -> bool {
    matches!(
        error,
        thala_store::connection::StoreError::Json(_)
            | thala_store::connection::StoreError::InvalidData(_)
    )
}

fn view_error(claim: &ClaimId, error: thala_store::connection::StoreError) -> MonitorReply {
    if is_corrupt_view(&error) {
        MonitorReply::Error(MonitorError::ViewUnavailable {
            claim: claim.clone(),
            reason: error.to_string(),
        })
    } else {
        MonitorReply::Error(MonitorError::Malformed)
    }
}

fn monitor_error(error: thala_domain::projection::MonitorError) -> MonitorError {
    error
}

fn store_io_error(error: thala_store::connection::StoreError) -> io::Error {
    io::Error::other(error)
}

fn current_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
