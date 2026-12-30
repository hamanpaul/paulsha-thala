use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension};
use thala_domain::closure::Closure;
use thala_domain::ids::{ClaimId, RepoId, Seq};
use thala_domain::job::{JobIsolation, JobRef, JobState, RuntimeRecord};
use thala_domain::projection::{
    ClaimStatusView, DerivedViewRecord, DoctorEntry, DoctorKind, InspectTarget, InspectView,
    MonitorCursor, MonitorError, MonitorProtocolVersion, MonitorQuery, MonitorReply,
    MonitorRequest, PauseKey, PauseRecord, RuntimeStatusView, StatusView, TickStatsView,
    WorkflowProgress,
};
use thala_store::facts;

const SUPPORTED_PROTOCOL: MonitorProtocolVersion = MonitorProtocolVersion(3);
pub(super) const MAX_JSON_LINE: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 32;
const REQUEST_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const REPLY_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const IO_POLL_INTERVAL: Duration = Duration::from_millis(10);
const SUBSCRIBE_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Longest single sleep while a subscription waits for events. The stop flag is observed between
/// slices, so a long injected poll interval cannot delay shutdown (m3-wp7-r12-rulings (b)).
const SUBSCRIBE_STOP_SLICE: Duration = Duration::from_millis(50);
const EVENT_PAGE_SIZE: u32 = 1000;

/// M4 維護旗標（§9.5 第 (0) 步、§13.6 第 32 列；與全域 stop 分離）。未設時行為與 M3 相同。
static MAINTENANCE: AtomicBool = AtomicBool::new(false);
static MAINTENANCE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

/// 設定或解除維護旗標。WP11 在回退還原開始時設起、還原程序結束後解除。
pub fn set_maintenance(active: bool) {
    MAINTENANCE.store(active, Ordering::Release);
}

/// 維護旗標是否設起；設起時新連線不開 DB、立即關閉。
pub fn maintenance_active() -> bool {
    MAINTENANCE.load(Ordering::Acquire)
}

/// 等待既有服務執行緒結束並釋放各自的資料庫連線（連線數歸零）。
pub fn wait_for_connections_drained(timeout: Duration) -> bool {
    let start = Instant::now();
    while MAINTENANCE_CONNECTIONS.load(Ordering::Acquire) != 0 {
        if start.elapsed() >= timeout {
            return false;
        }
        thread::sleep(IO_POLL_INTERVAL);
    }
    true
}

#[derive(Clone, Copy)]
pub(crate) struct ServeLimits {
    pub(crate) max_connections: usize,
    pub(crate) request_idle_timeout: Duration,
    pub(crate) reply_write_timeout: Duration,
    pub(crate) max_json_line: usize,
    pub(crate) subscribe_poll_interval: Duration,
}

const DEFAULT_SERVE_LIMITS: ServeLimits = ServeLimits {
    max_connections: MAX_CONNECTIONS,
    request_idle_timeout: REQUEST_IDLE_TIMEOUT,
    reply_write_timeout: REPLY_WRITE_TIMEOUT,
    max_json_line: MAX_JSON_LINE,
    subscribe_poll_interval: SUBSCRIBE_POLL_INTERVAL,
};

impl Default for ServeLimits {
    fn default() -> Self {
        DEFAULT_SERVE_LIMITS
    }
}

pub(crate) trait MonitorConnection: Read + Write + Send + 'static {
    fn peer_is_open(&mut self) -> io::Result<bool>;

    fn set_read_deadline(&mut self, _deadline: Instant) {}

    fn set_write_deadline(&mut self, _deadline: Instant) {}

    fn wait_readable(&self, timeout: Duration) {
        thread::sleep(timeout);
    }

    fn wait_writable(&self, timeout: Duration) {
        thread::sleep(timeout);
    }
}

/// Serve the configured local monitor endpoint until shutdown is requested.
pub fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    expected_owner: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_inner(
        endpoint,
        state_db,
        state_dir,
        runtime_root,
        expected_owner,
        stop,
        DEFAULT_SERVE_LIMITS,
    )
}

#[cfg(feature = "test-support")]
pub fn serve_with_limits(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    expected_owner: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
    limits: (usize, Duration, Duration, usize, Duration),
) -> io::Result<()> {
    serve_inner(
        endpoint,
        state_db,
        state_dir,
        runtime_root,
        expected_owner,
        stop,
        ServeLimits {
            max_connections: limits.0,
            request_idle_timeout: limits.1,
            reply_write_timeout: limits.2,
            max_json_line: limits.3,
            subscribe_poll_interval: limits.4,
        },
    )
}

fn serve_inner(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    expected_owner: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        crate::monitor::unix::serve(
            endpoint,
            state_db,
            state_dir,
            runtime_root,
            expected_owner,
            stop,
            limits,
        )
    }
    #[cfg(windows)]
    {
        crate::monitor::windows::serve(
            endpoint,
            state_db,
            state_dir,
            runtime_root,
            expected_owner,
            stop,
            limits,
        )
    }
}

pub(crate) fn spawn_connection<C: MonitorConnection>(
    connection: C,
    state_db: String,
    state_dir: String,
    runtime_root: String,
    stop: Arc<AtomicBool>,
    active_connections: Arc<AtomicUsize>,
    limits: ServeLimits,
) -> Option<thread::JoinHandle<()>> {
    if maintenance_active() {
        return None;
    }
    let mut active = active_connections.load(Ordering::Acquire);
    loop {
        if active >= limits.max_connections {
            return None;
        }
        match active_connections.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(current) => active = current,
        }
    }
    let worker_connections = Arc::clone(&active_connections);
    match thread::Builder::new()
        .name("thala-monitor-connection".to_owned())
        .spawn(move || {
            let _slot = ConnectionSlot(worker_connections);
            MAINTENANCE_CONNECTIONS.fetch_add(1, Ordering::AcqRel);
            struct MaintenanceSlot;
            impl Drop for MaintenanceSlot {
                fn drop(&mut self) {
                    MAINTENANCE_CONNECTIONS.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _maintenance_slot = MaintenanceSlot;
            let _ = serve_connection(
                connection,
                &state_db,
                &state_dir,
                &runtime_root,
                stop,
                limits,
            );
        }) {
        Ok(worker) => Some(worker),
        Err(_) => {
            active_connections.fetch_sub(1, Ordering::AcqRel);
            None
        }
    }
}

struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn serve_connection<C: MonitorConnection>(
    connection: C,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
) -> io::Result<()> {
    if maintenance_active() {
        return Ok(());
    }
    let _registration = crate::release::register_connection(Path::new(state_db))?;
    let database =
        thala_store::connection::open_read_only(Path::new(state_db)).map_err(store_io_error)?;
    let mut reader = BufReader::new(connection);
    loop {
        let line = match read_json_line(&mut reader, &stop, limits) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                let _ = write_reply(
                    reader.get_mut(),
                    &MonitorReply::Error(MonitorError::Malformed),
                    &stop,
                    limits,
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let parsed = serde_json::from_slice::<MonitorRequest>(&line);
        // 訂閱可能持續到連線關閉。解碼完成就釋放原始請求，避免每條連線保留整行。
        drop(line);
        let request = match parsed {
            Ok(request) => request,
            Err(_) => {
                if !write_reply(
                    reader.get_mut(),
                    &MonitorReply::Error(MonitorError::Malformed),
                    &stop,
                    limits,
                )? {
                    return Ok(());
                }
                continue;
            }
        };
        if stop.load(Ordering::Acquire) || maintenance_active() {
            return Ok(());
        }
        if request.protocol != SUPPORTED_PROTOCOL {
            if !write_reply(
                reader.get_mut(),
                &MonitorReply::Error(MonitorError::ProtocolMismatch {
                    supported: SUPPORTED_PROTOCOL,
                }),
                &stop,
                limits,
            )? {
                return Ok(());
            }
            continue;
        }
        if let MonitorQuery::Subscribe { after } = &request.query {
            return subscribe(&database, &mut reader, *after, &stop, limits);
        }
        let reply = query_with_limit(
            &database,
            &request.query,
            Path::new(state_dir),
            Path::new(runtime_root),
            || {},
            || {},
            limits.max_json_line,
        );
        drop(request);
        if !write_reply(reader.get_mut(), reply.as_ref(), &stop, limits)? {
            return Ok(());
        }
        if stop.load(Ordering::Acquire) || maintenance_active() {
            return Ok(());
        }
    }
}

fn read_json_line<C: MonitorConnection>(
    reader: &mut BufReader<C>,
    stop: &AtomicBool,
    limits: ServeLimits,
) -> io::Result<Option<Vec<u8>>> {
    read_json_line_with_hooks(
        reader,
        stop,
        limits.request_idle_timeout,
        limits.max_json_line,
        |reader, deadline| reader.get_mut().set_read_deadline(deadline),
        |reader, timeout| reader.get_ref().wait_readable(timeout),
    )
}

#[cfg(test)]
fn sleep_for_io<T>(_: &T, timeout: Duration) {
    thread::sleep(timeout);
}

#[cfg(test)]
fn read_json_line_with_timeout(
    reader: &mut impl BufRead,
    stop: &AtomicBool,
    idle_timeout: Duration,
) -> io::Result<Option<Vec<u8>>> {
    read_json_line_with_timeout_hook(reader, stop, idle_timeout, MAX_JSON_LINE, |_, _| {})
}

#[cfg(test)]
fn read_json_line_with_timeout_hook<R: BufRead>(
    reader: &mut R,
    stop: &AtomicBool,
    idle_timeout: Duration,
    max_json_line: usize,
    set_deadline: impl FnMut(&mut R, Instant),
) -> io::Result<Option<Vec<u8>>> {
    read_json_line_with_hooks(
        reader,
        stop,
        idle_timeout,
        max_json_line,
        set_deadline,
        sleep_for_io,
    )
}

fn read_json_line_with_hooks<R: BufRead>(
    reader: &mut R,
    stop: &AtomicBool,
    idle_timeout: Duration,
    max_json_line: usize,
    mut set_deadline: impl FnMut(&mut R, Instant),
    wait: impl Fn(&R, Duration),
) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut wire_len = 0usize;
    let mut spaces = 0;
    let mut last_activity = Instant::now();
    loop {
        set_deadline(reader, last_activity + idle_timeout);
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if stop.load(Ordering::Acquire) || maintenance_active() {
                    return Ok(None);
                }
                if last_activity.elapsed() >= idle_timeout {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "monitor request line idle deadline",
                    ));
                }
                wait(
                    reader,
                    IO_POLL_INTERVAL.min(idle_timeout.saturating_sub(last_activity.elapsed())),
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            return Ok((wire_len != 0).then_some(line));
        }
        let consumed = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        wire_len = wire_len.saturating_add(consumed);
        if wire_len > max_json_line {
            reader.consume(consumed);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "monitor JSON line exceeds 4 MiB",
            ));
        }
        let has_newline = available[consumed - 1] == b'\n';
        let chunk = &available[..consumed - usize::from(has_newline)];
        // 上限按原始位元組算。先記下尾端空格數，跨段後仍有內容才補回，
        // 因此字串內的空格保持原樣，行首與行尾的空格不用配置記憶體。
        let start = if line.is_empty() {
            chunk.iter().position(|&b| b != b' ').unwrap_or(chunk.len())
        } else {
            0
        };
        let body = &chunk[start..];
        if let Some(last) = body.iter().rposition(|&b| b != b' ') {
            line.resize(line.len() + spaces, b' ');
            line.extend_from_slice(&body[..=last]);
            spaces = body.len() - last - 1;
        } else {
            spaces += body.len();
        }
        reader.consume(consumed);
        last_activity = Instant::now();
        if has_newline {
            line.push(b'\n');
            return Ok(Some(line));
        }
    }
}

fn write_reply<'a, C: MonitorConnection>(
    writer: &mut C,
    reply: impl Into<Option<&'a MonitorReply>>,
    stop: &AtomicBool,
    limits: ServeLimits,
) -> io::Result<bool> {
    write_reply_until_with_stop_and_hook(
        writer,
        reply.into(),
        Instant::now() + limits.reply_write_timeout,
        Some(stop),
        limits.max_json_line,
        |writer, deadline| writer.set_write_deadline(deadline),
        MonitorConnection::wait_writable,
    )
}

#[cfg(test)]
fn write_reply_until(
    writer: &mut impl Write,
    reply: &MonitorReply,
    deadline: Instant,
) -> io::Result<bool> {
    write_reply_until_with_stop(writer, reply, deadline, None)
}

#[cfg(test)]
fn write_reply_until_with_stop(
    writer: &mut impl Write,
    reply: &MonitorReply,
    deadline: Instant,
    stop: Option<&AtomicBool>,
) -> io::Result<bool> {
    write_reply_until_with_stop_and_hook(
        writer,
        Some(reply),
        deadline,
        stop,
        MAX_JSON_LINE,
        |_, _| {},
        sleep_for_io,
    )
}

// None 表示光是重複的模型名稱就已經超過上限。兩種超限都要傳出相同錯誤並關閉連線。
fn reply_line<'a>(
    reply: impl Into<Option<&'a MonitorReply>>,
    max_json_line: usize,
) -> serde_json::Result<(Vec<u8>, bool)> {
    if let Some(reply) = reply.into() {
        let (size, mut line) = encode_json(reply, max_json_line)?;
        if size.saturating_add(1) <= max_json_line {
            line.push(b'\n');
            return Ok((line, false));
        }
    }
    // 沿用既有協定，即使上限小於錯誤訊息本身仍要傳出錯誤。
    let mut line = encode_json(&MonitorReply::Error(MonitorError::Malformed), usize::MAX)?.1;
    line.push(b'\n');
    Ok((line, true))
}

fn write_reply_until_with_stop_and_hook<W: Write>(
    writer: &mut W,
    reply: Option<&MonitorReply>,
    deadline: Instant,
    stop: Option<&AtomicBool>,
    max_json_line: usize,
    mut set_deadline: impl FnMut(&mut W, Instant),
    wait: impl Fn(&W, Duration),
) -> io::Result<bool> {
    if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) || maintenance_active() {
        return Ok(false);
    }
    let (line, too_large) = reply_line(reply, max_json_line).map_err(io::Error::other)?;
    if !write_all_until_deadline_with_hook(writer, &line, deadline, stop, &mut set_deadline, &wait)?
        || too_large
    {
        return Ok(false);
    }
    loop {
        if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) || maintenance_active() {
            return Ok(false);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "monitor reply flush deadline",
            ));
        }
        set_deadline(writer, deadline);
        match writer.flush() {
            Ok(()) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                wait(writer, IO_POLL_INTERVAL.min(remaining));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
fn write_all_with_timeout(
    writer: &mut impl Write,
    bytes: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    write_all_until_deadline(writer, bytes, Instant::now() + timeout, None).map(|_| ())
}

#[cfg(test)]
fn write_all_until_deadline(
    writer: &mut impl Write,
    bytes: &[u8],
    deadline: Instant,
    stop: Option<&AtomicBool>,
) -> io::Result<bool> {
    write_all_until_deadline_with_hook(writer, bytes, deadline, stop, |_, _| {}, sleep_for_io)
}

fn write_all_until_deadline_with_hook<W: Write>(
    writer: &mut W,
    mut bytes: &[u8],
    deadline: Instant,
    stop: Option<&AtomicBool>,
    mut set_deadline: impl FnMut(&mut W, Instant),
    wait: impl Fn(&W, Duration),
) -> io::Result<bool> {
    while !bytes.is_empty() {
        if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) || maintenance_active() {
            return Ok(false);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "monitor reply write deadline",
            ));
        }
        set_deadline(writer, deadline);
        match writer.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait(writer, IO_POLL_INTERVAL.min(remaining));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn subscribe<C: MonitorConnection>(
    connection: &Connection,
    reader: &mut BufReader<C>,
    mut cursor: MonitorCursor,
    stop: &AtomicBool,
    limits: ServeLimits,
) -> io::Result<()> {
    let registered = crate::retention::SubscriptionCursor::register(cursor);
    loop {
        if stop.load(Ordering::Acquire) || maintenance_active() {
            return Ok(());
        }
        let (events, _) = match events_after_snapshot(connection, cursor, EVENT_PAGE_SIZE) {
            Ok(page) => page,
            Err(error) => {
                let _ = write_reply(
                    reader.get_mut(),
                    &MonitorReply::Error(monitor_error(error)),
                    stop,
                    limits,
                )?;
                return Ok(());
            }
        };
        let page_is_empty = events.is_empty();
        for event in events {
            if stop.load(Ordering::Acquire) || maintenance_active() {
                return Ok(());
            }
            let event_cursor = event.cursor;
            if !write_reply(reader.get_mut(), &MonitorReply::Event(event), stop, limits)? {
                return Ok(());
            }
            cursor = event_cursor;
            registered.advance(cursor);
        }
        if !reader.get_mut().peer_is_open()? {
            return Ok(());
        }
        if page_is_empty {
            sleep_observing_stop(limits.subscribe_poll_interval, stop);
        }
    }
}

/// Sleeps for `duration` in slices of at most `SUBSCRIBE_STOP_SLICE`, returning early once `stop`
/// is set. The caller's loop checks `stop` again on return.
fn sleep_observing_stop(duration: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::Acquire) || maintenance_active() {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        thread::sleep(remaining.min(SUBSCRIBE_STOP_SLICE));
    }
}

fn events_after_snapshot(
    connection: &Connection,
    after: MonitorCursor,
    limit: u32,
) -> Result<
    (
        Vec<thala_domain::projection::NotificationRecord>,
        MonitorCursor,
    ),
    MonitorError,
> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(|_| MonitorError::Malformed)?;
    let page = bounded_events_after(&transaction, after, limit);
    transaction.commit().map_err(|_| MonitorError::Malformed)?;
    page
}

/// 逐段計算 JSON 大小，只保留能連同換行一起送出的內容。超過上限仍完成序列化，
/// 讓後續欄位的序列化錯誤照原順序回傳。上限為零時只計算長度。
fn encode_json(
    value: &impl serde::Serialize,
    limit: usize,
) -> serde_json::Result<(usize, Vec<u8>)> {
    struct Line {
        size: usize,
        limit: usize,
        bytes: Vec<u8>,
    }
    impl Write for Line {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.size = self.size.saturating_add(buf.len());
            if self.size < self.limit {
                self.bytes.extend_from_slice(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut line = Line {
        size: 0,
        limit,
        bytes: Vec::with_capacity(limit.min(128)),
    };
    serde_json::to_writer(&mut line, value)?;
    Ok((line.size, line.bytes))
}

pub(super) fn json_size(value: &impl serde::Serialize) -> serde_json::Result<usize> {
    Ok(encode_json(value, 0)?.0)
}

fn bounded_events_after(
    connection: &Connection,
    after: MonitorCursor,
    limit: u32,
) -> Result<
    (
        Vec<thala_domain::projection::NotificationRecord>,
        MonitorCursor,
    ),
    MonitorError,
> {
    // 同一份 snapshot 只查一次保留範圍，limit 為零也必須驗證。逐筆計算含換行的上限。
    let mut cursor_bytes = json_size(&after).map_err(|_| MonitorError::Malformed)?;
    let mut encoded_bytes = json_size(&MonitorReply::Events {
        events: Vec::new(),
        next: after,
    })
    .map_err(|_| MonitorError::Malformed)?;
    let mut first = true;
    facts::events_after_while(connection, after, limit.min(EVENT_PAGE_SIZE), |event| {
        let event_bytes = json_size(event).map_err(|_| MonitorError::Malformed)?;
        let next_cursor_bytes = json_size(&event.cursor).map_err(|_| MonitorError::Malformed)?;
        let candidate_bytes = encoded_bytes
            .saturating_add(event_bytes)
            .saturating_add(usize::from(!first))
            .saturating_sub(cursor_bytes)
            .saturating_add(next_cursor_bytes);
        if candidate_bytes.saturating_add(1) > MAX_JSON_LINE {
            if first {
                return Err(MonitorError::Malformed);
            }
            return Ok(false);
        }
        encoded_bytes = candidate_bytes;
        cursor_bytes = next_cursor_bytes;
        first = false;
        Ok(true)
    })
}

pub(crate) fn query(
    connection: &Connection,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
) -> MonitorReply {
    query_with_snapshot_hooks(connection, request, state_dir, runtime_root, || {}, || {})
}

#[cfg(test)]
fn query_with_after_watermark(
    connection: &Connection,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
    after_watermark: impl FnOnce(),
) -> MonitorReply {
    query_with_snapshot_hooks(
        connection,
        request,
        state_dir,
        runtime_root,
        after_watermark,
        || {},
    )
}

fn query_with_snapshot_hooks(
    connection: &Connection,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
    after_watermark: impl FnOnce(),
    after_snapshot: impl FnOnce(),
) -> MonitorReply {
    query_with_limit(
        connection,
        request,
        state_dir,
        runtime_root,
        after_watermark,
        after_snapshot,
        usize::MAX,
    )
    .expect("未限制回覆大小")
}

// 直接查詢不受傳輸行長限制。監控連線若一定超限，仍要先完成所有讀取與錯誤檢查。
fn query_with_limit(
    connection: &Connection,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
    after_watermark: impl FnOnce(),
    after_snapshot: impl FnOnce(),
    max_json_line: usize,
) -> Option<MonitorReply> {
    let transaction = match connection.unchecked_transaction() {
        Ok(transaction) => transaction,
        Err(_) => return Some(MonitorReply::Error(MonitorError::Malformed)),
    };
    let mut limit = ReplyLimit::new(max_json_line);
    let reply = read_query(&transaction, request, after_watermark, &mut limit);
    let reply = super::m4::forge::augment_status(reply, &transaction, state_dir);
    let reply = super::m4::api_budget::augment_status(reply, &transaction, state_dir);
    let reply = super::m4::gates::augment_status(reply, &transaction);
    let reply = super::m4::release::augment_status(reply, &transaction);
    if transaction.commit().is_err() {
        return Some(MonitorReply::Error(MonitorError::Malformed));
    }
    after_snapshot();
    let reply = augment_runtime_files(reply, request, state_dir, runtime_root);
    if limit.exceeded
        && matches!(
            reply,
            MonitorReply::Status(_) | MonitorReply::RuntimeStatus(_)
        )
    {
        None
    } else {
        Some(reply)
    }
}

fn bounded_recent_closures(
    connection: &Connection,
    before: Option<thala_domain::projection::ClosureCursorView>,
    limit: u32,
) -> Result<MonitorReply, MonitorError> {
    use thala_domain::projection::ClosureCursorView;
    let limit = limit.min(100);
    if limit == 0 {
        return Ok(MonitorReply::RecentClosures {
            closures: Vec::new(),
            next: None,
        });
    }
    let mut closures = Vec::new();
    let mut bytes = 0_usize;
    let mut has_more = false;
    // 能分頁時仍要驗證到 limit + 1 筆，確保不漏報損壞的資料。
    facts::visit_recent_closures(connection, before, limit + 1, |row| {
        if has_more || closures.len() == limit as usize {
            has_more = true;
            return Ok(());
        }
        let size = json_size(&row)?.saturating_add(usize::from(!closures.is_empty()));
        if bytes.saturating_add(size) >= MAX_JSON_LINE {
            // 首筆本身已超限，無法給出下一頁游標，後面的資料不會改變錯誤回覆。
            if closures.is_empty() {
                return Err(thala_store::connection::StoreError::InvalidData(
                    "首筆結案資料超過監控回覆上限".into(),
                ));
            }
            has_more = true;
        } else {
            bytes += size;
            closures.push(row);
        }
        Ok(())
    })
    .map_err(|_| MonitorError::Malformed)?;

    loop {
        let next = if has_more {
            let last = closures.last().ok_or(MonitorError::Malformed)?;
            Some(ClosureCursorView {
                closure_unix: last.closure_unix.unwrap_or(0),
                closure_seq: last.closure_seq,
            })
        } else {
            None
        };
        // 以空陣列計算外層格式。末頁省略 next，其他頁必須放得下游標和行尾換行。
        let overhead = json_size(&MonitorReply::RecentClosures {
            closures: Vec::new(),
            next,
        })
        .map_err(|_| MonitorError::Malformed)?;
        if bytes.saturating_add(overhead) < MAX_JSON_LINE {
            return Ok(MonitorReply::RecentClosures { closures, next });
        }
        let removed = closures.pop().ok_or(MonitorError::Malformed)?;
        bytes -= json_size(&removed).map_err(|_| MonitorError::Malformed)?
            + usize::from(!closures.is_empty());
        has_more = true;
    }
}

#[cfg(test)]
fn query_in_snapshot(connection: &Connection, request: &MonitorQuery) -> MonitorReply {
    read_query(connection, request, || {}, &mut ReplyLimit::new(usize::MAX))
}

fn read_query(
    connection: &Connection,
    request: &MonitorQuery,
    after_watermark: impl FnOnce(),
    limit: &mut ReplyLimit,
) -> MonitorReply {
    match request {
        MonitorQuery::Status { claim } | MonitorQuery::StatusWithPauses { claim } => {
            status_after_watermark(
                connection,
                claim.as_ref(),
                after_watermark,
                limit,
                matches!(request, MonitorQuery::StatusWithPauses { .. }),
            )
        }
        MonitorQuery::Inspect { claim, target } => inspect(connection, claim, target),
        MonitorQuery::NextStep { claim } | MonitorQuery::NextStepWithPauses { claim } => {
            let mut view = match load_progress_view(connection, claim) {
                Ok(view) => view,
                Err(error) => return view_error(claim, error),
            };
            if matches!(request, MonitorQuery::NextStepWithPauses { .. }) {
                let Ok(mut paused) = pause_status(connection, Some(claim)) else {
                    return MonitorReply::Error(MonitorError::Malformed);
                };
                if let Some((repo, pauses)) = paused.claims.remove(claim) {
                    let Ok(seq) = watermark(connection) else {
                        return MonitorReply::Error(MonitorError::Malformed);
                    };
                    if let Some(v) = view
                        .as_mut()
                        .filter(|_| pauses.iter().any(|p| p.applied_seq.is_some()))
                    {
                        v.rendered = Default::default();
                    }
                    let view_stale = match &view {
                        None => true,
                        Some(v) => !v.closed && v.facts_seq.0 < seq,
                    };
                    return MonitorReply::PausedNextStep {
                        claim: claim.clone(),
                        repo,
                        view,
                        view_stale,
                        pauses,
                    };
                }
            }
            view.map_or(
                MonitorReply::Error(MonitorError::NotFound),
                MonitorReply::NextStep,
            )
        }
        MonitorQuery::DecisionQueue => {
            let mut questions = Vec::new();
            let claims = match open_view_claims(connection) {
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
        MonitorQuery::WorkflowProgress { claim } => match load_progress_view(connection, claim) {
            Ok(Some(view)) => MonitorReply::WorkflowProgress(view.progress),
            Ok(None) => MonitorReply::Error(MonitorError::NotFound),
            Err(error) => view_error(claim, error),
        },
        MonitorQuery::Events { after, limit } => {
            match bounded_events_after(connection, *after, *limit) {
                Ok((events, next)) => MonitorReply::Events { events, next },
                Err(error) => MonitorReply::Error(monitor_error(error)),
            }
        }
        MonitorQuery::RecentClosures { limit, before } => {
            bounded_recent_closures(connection, *before, *limit).unwrap_or_else(MonitorReply::Error)
        }
        MonitorQuery::Tables => super::table_rows::tables(connection),
        MonitorQuery::TableRows {
            table,
            filter,
            before,
            limit,
        } => super::table_rows::table_rows(connection, table, filter, *before, *limit),
        MonitorQuery::Subscribe { .. } => MonitorReply::Error(MonitorError::Malformed),
        MonitorQuery::RuntimeStatus => match runtime_status_view(connection, limit) {
            Ok(view) => MonitorReply::RuntimeStatus(view),
            Err(_) => MonitorReply::Error(MonitorError::Malformed),
        },
        MonitorQuery::Doctor => doctor(connection),
    }
}

#[cfg(test)]
fn status(connection: &Connection, requested_claim: Option<&ClaimId>) -> MonitorReply {
    status_after_watermark(
        connection,
        requested_claim,
        || {},
        &mut ReplyLimit::new(usize::MAX),
        false,
    )
}

fn watermark(connection: &Connection) -> rusqlite::Result<u64> {
    connection.query_row(
        "SELECT next - 1 FROM sequence WHERE name = 'facts'",
        [],
        |row| row.get(0),
    )
}

#[derive(Default)]
struct PauseStatusRecord {
    claims: std::collections::BTreeMap<ClaimId, (RepoId, Vec<PauseRecord>)>,
    repos: Vec<PauseRecord>,
}

// 查詢本身已持有讀取交易。先按範圍讀一次在途項目，再分配給未結案的 claim。
fn pause_status(
    db: &Connection,
    claim: Option<&ClaimId>,
) -> Result<PauseStatusRecord, thala_store::connection::StoreError> {
    let scope = claim.cloned().map(PauseKey::Claim);
    let records = thala_store::write::pauses::active(db, scope.as_ref())?;
    let mut result = PauseStatusRecord::default();
    if records.is_empty() {
        return Ok(result);
    }
    let mut lookup = db.prepare_cached(
        "SELECT claim_id,repo FROM claims WHERE closure_kind IS NULL
        AND (claim_id=?1 OR repo=?2) AND (?3 IS NULL OR claim_id=?3)",
    )?;
    for record in records {
        let (id, repo) = match &record.scope {
            PauseKey::Claim(id) => (Some(id.as_ref()), None),
            PauseKey::Repo(repo) => (None, Some(repo.as_ref())),
        };
        let mut rows = lookup.query((id, repo, claim.map(ClaimId::as_ref)))?;
        while let Some(row) = rows.next()? {
            result
                .claims
                .entry(row.get::<_, String>(0)?.into())
                .or_insert((row.get::<_, String>(1)?.into(), vec![]))
                .1
                .push(record.clone());
        }
        if repo.is_some() && claim.is_none() {
            result.repos.push(record);
        }
    }
    Ok(result)
}

fn status_after_watermark(
    connection: &Connection,
    requested_claim: Option<&ClaimId>,
    after_watermark: impl FnOnce(),
    limit: &mut ReplyLimit,
    with_pauses: bool,
) -> MonitorReply {
    let Ok(current_seq) = watermark(connection) else {
        return MonitorReply::Error(MonitorError::Malformed);
    };
    after_watermark();
    let mut paused = if with_pauses {
        match pause_status(connection, requested_claim) {
            Ok(rows) => rows,
            Err(_) => return MonitorReply::Error(MonitorError::Malformed),
        }
    } else {
        Default::default()
    };
    let mut all;
    let claims = match requested_claim {
        Some(claim) => std::slice::from_ref(claim),
        None => {
            all = match status_view_claims(connection) {
                Ok(claims) => claims,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            if !paused.claims.is_empty() {
                all.extend(paused.claims.keys().cloned());
                all.sort_unstable();
                all.dedup();
            }
            &all
        }
    };
    // 每次只保留一份完整的 view。清單略過損壞的資料，指定 claim 則回報原錯誤。
    let mut claim_statuses = Vec::with_capacity(claims.len());
    for claim in claims {
        let pause = paused.claims.remove(claim);
        let view = match load_view(connection, claim) {
            Ok(Some(view)) => Some(view),
            Ok(None) if pause.is_some() => None,
            Ok(None) if requested_claim.is_none() => continue,
            Ok(None) => return MonitorReply::Error(MonitorError::NotFound),
            Err(error) if requested_claim.is_none() && is_corrupt_view(&error) => continue,
            Err(error) => return view_error(claim, error),
        };
        match claim_status(connection, claim, view, current_seq, pause) {
            Ok(status) => claim_statuses.push(status),
            Err(_) => return MonitorReply::Error(MonitorError::Malformed),
        }
    }
    // 清單已略過損壞的 view，只讀本次要回傳的 claim。各項解碼失敗仍回報 Malformed。
    if facts::load_status_answers(connection, &mut claim_statuses).is_err() {
        return MonitorReply::Error(MonitorError::Malformed);
    }
    let runtime = match runtime_status_view(connection, limit) {
        Ok(runtime) => runtime,
        Err(_) => return MonitorReply::Error(MonitorError::Malformed),
    };
    MonitorReply::Status(StatusView {
        claims: claim_statuses,
        repo_pauses: paused.repos,
        runtime,
        degraded: false,
    })
}

fn claim_closure(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<(Option<Closure>, Option<u64>), thala_store::connection::StoreError> {
    let (kind, payload, closure_unix): (Option<String>, Option<String>, Option<u64>) = connection
        .prepare_cached(
            "SELECT closure_kind, closure_json, closure_unix FROM claims WHERE claim_id = ?1",
        )?
        .query_row([claim.as_ref()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?
        .unwrap_or((None, None, None));
    let closure = match (kind.as_deref(), payload.as_deref()) {
        (None, None) => None,
        (Some("done"), Some(payload)) => Some(serde_json::from_str(payload)?),
        (Some("reject"), Some(payload)) => {
            let payload: serde_json::Value = serde_json::from_str(payload)?;
            Some(serde_json::from_value(
                serde_json::json!({"reject": payload}),
            )?)
        }
        _ => {
            return Err(thala_store::connection::StoreError::InvalidData(
                "結案資料不一致".into(),
            ))
        }
    };
    let closure_unix = closure.as_ref().and(closure_unix);
    Ok((closure, closure_unix))
}

fn claim_status(
    connection: &Connection,
    claim: &ClaimId,
    view: Option<DerivedViewRecord>,
    current_seq: u64,
    pause: Option<(RepoId, Vec<PauseRecord>)>,
) -> Result<ClaimStatusView, thala_store::connection::StoreError> {
    let mut running_jobs = Vec::new();
    let mut pending_launch = Vec::new();
    facts::visit_jobs(connection, claim, &mut |job| match job.state {
        JobState::Launched(_) => running_jobs.push(job.r#ref),
        JobState::Ready if job.current => pending_launch.push(job.r#ref),
        _ => {}
    })?;
    let launch_refusals = facts::load_launch_refusals(connection, claim)?;
    let lane = facts::load_claim_lane(connection, claim)?;
    let (closure, closure_unix) = claim_closure(connection, claim)?;
    // 取消與退回可直接在 store 結案，這份 snapshot 的結案紀錄優先於舊投影。
    let rejected = matches!(closure, Some(Closure::Reject { .. }));
    let meta = view.as_ref();
    let closed = rejected || meta.is_some_and(|v| v.closed);
    let facts_seq = meta.map_or(Seq(0), |v| v.facts_seq);
    let (repo, pauses) = pause.map_or_else(
        || (meta.and_then(|v| v.repo.clone()), vec![]),
        |(repo, p)| (Some(repo), p),
    );
    Ok(ClaimStatusView {
        claim: claim.clone(),
        closed,
        facts_seq,
        view_stale: !closed && facts_seq.0 < current_seq,
        derived_unix: meta.map_or(0, |v| v.derived_unix),
        running_jobs,
        pending_launch,
        launch_refusals,
        pending_answers: 0,
        recent_answer_outcomes: Vec::new(),
        fallback: None,
        cost: None,
        lane,
        repo,
        workflow_identity: meta.and_then(|v| v.workflow_identity.clone()),
        workflow_kind: meta.and_then(|v| v.workflow_kind),
        target_branch: meta.and_then(|v| v.target_branch.clone()),
        issue: meta.and_then(|v| v.issue.clone()),
        parent: meta.and_then(|v| v.parent.clone()),
        root: meta.and_then(|v| v.root.clone()),
        rendered: view
            .filter(|_| !rejected && !pauses.iter().any(|p| p.applied_seq.is_some()))
            .map(|v| v.rendered)
            .unwrap_or_default(),
        pauses,
        closure,
        closure_unix,
    })
}

fn inspect(connection: &Connection, claim: &ClaimId, target: &InspectTarget) -> MonitorReply {
    let reply = match target {
        InspectTarget::Job(job_ref) => {
            let job = match facts::load_job(connection, claim, job_ref) {
                Ok(Some(job)) => job,
                Ok(None) => return MonitorReply::Error(MonitorError::NotFound),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let mut results = Vec::new();
            if facts::visit_job_results(connection, claim, &mut |result| {
                if result.binding.job == *job_ref {
                    results.push(result);
                }
            })
            .is_err()
            {
                return MonitorReply::Error(MonitorError::Malformed);
            }
            let isolation_suspect = match facts::has_isolation_incident(connection, job_ref) {
                Ok(suspect) => suspect,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let sql =
                "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1 AND attempt = ?2";
            let terminal_unix = match connection
                .query_row(
                    sql,
                    rusqlite::params![job_ref.job.as_ref(), job_ref.attempt],
                    |row| row.get::<_, u64>(0),
                )
                .optional()
            {
                Ok(value) => value,
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            InspectView::Job {
                job,
                runtime: None,
                results,
                usage: None,
                trace: None,
                isolation_suspect,
                terminal_unix,
            }
        }
        InspectTarget::Candidate(candidate_id) => {
            let candidate = match facts::load_matching_candidates(connection, claim, &|id| {
                id == candidate_id
            }) {
                Ok(candidates) => candidates.into_iter().next(),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            };
            let Some(candidate) = candidate else {
                return MonitorReply::Error(MonitorError::NotFound);
            };
            match serde_json::to_value(candidate) {
                Ok(value) => InspectView::Candidate(value),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
        }
        InspectTarget::Evidence(evidence_id) => {
            let evidence = match facts::load_evidence_by_id(connection, claim, evidence_id) {
                Ok(Some(evidence)) => evidence,
                Ok(None) => return MonitorReply::Error(MonitorError::NotFound),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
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

struct ReplyLimit {
    max_json_line: usize,
    exceeded: bool,
}

impl ReplyLimit {
    fn new(max_json_line: usize) -> Self {
        Self {
            max_json_line,
            exceeded: false,
        }
    }
}

fn runtime_status_view(
    connection: &Connection,
    limit: &mut ReplyLimit,
) -> Result<RuntimeStatusView, thala_store::connection::StoreError> {
    let (mut view, exceeded) = facts::load_runtime_status_with_limit(
        connection,
        current_unix_seconds(),
        limit.max_json_line,
    )?;
    limit.exceeded = exceeded;
    super::m4::refresh::augment_runtime_status(&mut view, connection)?;
    super::m4::disk::augment_runtime_status(&mut view);
    Ok(view)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct DaemonReadyStatus {
    #[serde(default)]
    runtime_instance_id: Option<String>,
    #[serde(default)]
    monitor_wire: Option<u32>,
    #[serde(default)]
    daemon_pid: Option<u32>,
    #[serde(default)]
    daemon_start_unix: Option<u64>,
    #[serde(default)]
    monitor_endpoint: Option<String>,
    #[serde(default)]
    isolation: Option<JobIsolation>,
}

fn read_daemon_ready(state_dir: &Path) -> (Option<String>, Option<JobIsolation>) {
    let Ok(bytes) = crate::envelope_io::read_limited_nofollow(
        &state_dir.join("daemon-ready.json"),
        crate::envelope_io::MAX_ENVELOPE_BYTES,
    ) else {
        return (None, None);
    };
    let Ok(ready) = serde_json::from_slice::<DaemonReadyStatus>(&bytes) else {
        return (None, None);
    };
    let runtime_instance_id = ready.runtime_instance_id.filter(|id| !id.trim().is_empty());
    (runtime_instance_id, ready.isolation)
}

fn read_tick_stats(state_dir: &Path) -> Option<TickStatsView> {
    let bytes = crate::envelope_io::read_limited_nofollow(
        &state_dir.join("core-tick.json"),
        crate::envelope_io::MAX_ENVELOPE_BYTES,
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn augment_runtime_files(
    mut reply: MonitorReply,
    request: &MonitorQuery,
    state_dir: &Path,
    runtime_root: &Path,
) -> MonitorReply {
    match (&mut reply, request) {
        (
            MonitorReply::Status(status),
            MonitorQuery::Status { .. } | MonitorQuery::StatusWithPauses { .. },
        ) => {
            augment_runtime_status(&mut status.runtime, state_dir);
        }
        (MonitorReply::RuntimeStatus(status), MonitorQuery::RuntimeStatus) => {
            augment_runtime_status(status, state_dir);
        }
        (
            MonitorReply::Inspect(InspectView::Job { job, runtime, .. }),
            MonitorQuery::Inspect {
                target: InspectTarget::Job(job_ref),
                ..
            },
        ) if job.r#ref == *job_ref => {
            *runtime = load_job_runtime(runtime_root, job_ref);
        }
        (MonitorReply::Doctor(view), MonitorQuery::Doctor) => {
            if let Ok(bytes) = crate::envelope_io::read_limited_nofollow(
                &state_dir.join("daemon-doctor.json"),
                crate::envelope_io::MAX_ENVELOPE_BYTES,
            ) {
                if let Ok(entries) = serde_json::from_slice::<Vec<DoctorEntry>>(&bytes) {
                    view.entries.extend(entries);
                }
            }
            if read_tick_stats(state_dir).is_some_and(|tick| tick.slow_tick_streak >= 3) {
                view.entries.push(DoctorEntry {
                    kind: DoctorKind::TickSlow,
                    claim: None,
                    job: None,
                    detail: "連續 3 次 tick 超過 5 秒".to_owned(),
                });
            }
            let (runtime_instance_id, isolation) = read_daemon_ready(state_dir);
            if runtime_instance_id.is_some()
                && isolation.is_none()
                && !view
                    .entries
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::UidSeparationUnavailable)
            {
                view.entries.push(DoctorEntry {
                    kind: DoctorKind::UidSeparationUnavailable,
                    claim: None,
                    job: None,
                    detail: "daemon 以觀察模式執行，無 UID 分離".to_owned(),
                });
            }
        }
        _ => {}
    }
    reply
}

fn augment_runtime_status(view: &mut RuntimeStatusView, state_dir: &Path) {
    view.tick = read_tick_stats(state_dir);
    let (runtime_instance_id, isolation) = read_daemon_ready(state_dir);
    view.runtime_instance_id = runtime_instance_id;
    view.isolation = isolation;
}

fn doctor(connection: &Connection) -> MonitorReply {
    match facts::load_doctor_facts(connection) {
        Ok(mut view) => {
            match crate::harvest::job_output_doctor_entries(connection) {
                Ok(entries) => view.entries.extend(entries),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
            match facts::load_runtime_agent_observations(connection) {
                Ok((records, _)) => view
                    .entries
                    .extend(thala_domain::agent::login_required_doctor_entries(&records)),
                Err(_) => return MonitorReply::Error(MonitorError::Malformed),
            }
            super::m4::disk::augment_doctor(&mut view);
            MonitorReply::Doctor(view)
        }
        Err(_) => MonitorReply::Error(MonitorError::Malformed),
    }
}

const STATUS_CLOSED_LIMIT: i64 = 50;

fn status_view_claims(connection: &Connection) -> rusqlite::Result<Vec<ClaimId>> {
    // 缺少 claims 的 view 與 closure_seq 為 NULL 的 claim 都保留。
    select_view_claims(connection, "SELECT d.claim_id FROM derived_views d LEFT JOIN claims c ON c.claim_id = d.claim_id WHERE c.closure_seq IS NULL OR c.claim_id IN (SELECT claim_id FROM claims WHERE closure_seq IS NOT NULL ORDER BY closure_seq DESC LIMIT ?1) ORDER BY d.claim_id", [STATUS_CLOSED_LIMIT])
}

fn open_view_claims(connection: &Connection) -> rusqlite::Result<Vec<ClaimId>> {
    // 結案以 claims.closure_seq 為準；缺少 claims 的 view 照舊保留。
    select_view_claims(
        connection,
        "SELECT d.claim_id FROM derived_views d LEFT JOIN claims c ON c.claim_id = d.claim_id WHERE c.closure_seq IS NULL ORDER BY d.claim_id",
        [],
    )
}

fn select_view_claims<P: rusqlite::Params>(
    connection: &Connection,
    sql: &str,
    params: P,
) -> rusqlite::Result<Vec<ClaimId>> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map(params, |row| {
        let claim = match row.get_ref(0)? {
            rusqlite::types::ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok(),
            _ => None,
        };
        Ok(claim
            .filter(|claim| !claim.is_empty())
            .map(|claim| ClaimId::from(claim.to_owned())))
    })?;
    rows.filter_map(|row| match row {
        Ok(Some(claim)) => Some(Ok(claim)),
        Ok(None) => None,
        Err(error) => Some(Err(error)),
    })
    .collect()
}

fn load_view(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<DerivedViewRecord>, thala_store::connection::StoreError> {
    facts::load_derived_view(connection, claim)
}

fn load_progress_view(
    connection: &Connection,
    claim: &ClaimId,
) -> Result<Option<DerivedViewRecord>, thala_store::connection::StoreError> {
    let Some(mut view) = load_view(connection, claim)? else {
        return Ok(None);
    };
    // 舊版 Core 可能少算已合併的 gate。只依同一份 snapshot 的 Done 校正回覆，不改寫舊投影。
    if let WorkflowProgress::Criteria { satisfied, total } = &mut view.progress {
        if *satisfied < *total
            && matches!(claim_closure(connection, claim)?.0, Some(Closure::Done(_)))
        {
            *satisfied = *total;
        }
    }
    Ok(Some(view))
}

fn is_corrupt_view(error: &thala_store::connection::StoreError) -> bool {
    matches!(
        error,
        thala_store::connection::StoreError::Json(_)
            | thala_store::connection::StoreError::InvalidData(_)
            | thala_store::connection::StoreError::Sqlite(
                rusqlite::Error::InvalidColumnType(..)
                    | rusqlite::Error::FromSqlConversionFailure(..)
            )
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

#[cfg(test)]
mod tests {
    use super::{
        bounded_events_after, query, query_with_after_watermark, query_with_snapshot_hooks,
        read_json_line_with_timeout, read_json_line_with_timeout_hook, write_all_with_timeout,
        write_reply, write_reply_until, ServeLimits, DEFAULT_SERVE_LIMITS, MAX_JSON_LINE,
    };
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;
    use std::time::{Duration, Instant};

    use thala_domain::decision::{AnswerRecord, AnswerRequest, DecisionOrigin};
    use thala_domain::ids::{ClaimId, Seq, ShipCandidateId};
    use thala_domain::next_step::Question;
    use thala_domain::projection::{
        DerivedViewRecord, DoctorEntry, DoctorKind, MonitorCursor, MonitorQuery, MonitorReply,
        NextStepView, WorkflowProgress,
    };
    use thala_store::connection::{open_path, open_read_only, StoreConnectionReceipt};
    use thala_store::write::persist_derived_view;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    fn fixture() -> (
        tempfile::TempDir,
        StoreConnectionReceipt,
        ClaimId,
        DerivedViewRecord,
    ) {
        let root = tempfile::tempdir().expect("create monitor test state root");
        let database =
            open_path(&root.path().join("state.sqlite")).expect("create monitor test database");
        let facts = ClaimFactsBuilder::new("monitor-server-unit").build();
        let claim = facts.claim.id.clone();
        write_claim_facts_fixture(&database, &facts).expect("write monitor store fixture");
        let facts_seq = database
            .query_row(
                "SELECT next - 1 FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("read fixture facts sequence");
        let view = DerivedViewRecord {
            claim: claim.clone(),
            facts_seq: Seq(facts_seq as u64),
            rendered: NextStepView {
                selection_traces: Default::default(),
                actions: vec!["已保存的下一步".to_owned()],
                action_attempts: vec![None],
                blocked_reasons: None,
                waiting_conditions: None,
                projection_errors: None,
            },
            questions: Vec::new(),
            progress: WorkflowProgress::Criteria {
                satisfied: 0,
                total: 1,
            },
            closed: false,
            derived_unix: 1_800_000_000,
            repo: None,
            workflow_identity: None,
            workflow_kind: None,
            target_branch: None,
            issue: None,
            parent: None,
            root: None,
        };
        persist_derived_view(&database, &view).expect("persist monitor view fixture");
        (root, database, claim, view)
    }

    #[test]
    fn status_claim_selection_limits_closed_history() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE claims (claim_id TEXT, closure_seq INTEGER); CREATE TABLE derived_views (claim_id TEXT);").unwrap();
        for i in 0..63 {
            let id = format!("claim-{i:03}");
            db.execute(
                "INSERT INTO claims VALUES (?1, ?2)",
                rusqlite::params![id, if i < 3 { None } else { Some(i) }],
            )
            .unwrap();
            db.execute("INSERT INTO derived_views VALUES (?1)", [&id])
                .unwrap();
        }
        let expected: Vec<ClaimId> = (0..3)
            .chain(13..63)
            .map(|i| ClaimId::from(format!("claim-{i:03}")))
            .collect();
        assert_eq!(super::status_view_claims(&db).unwrap(), expected);
        db.execute("DELETE FROM claims WHERE claim_id = 'claim-003'", [])
            .unwrap();
        let expected: Vec<ClaimId> = (0..4)
            .chain(13..63)
            .map(|i| ClaimId::from(format!("claim-{i:03}")))
            .collect();
        assert_eq!(super::status_view_claims(&db).unwrap(), expected);
    }

    #[test]
    fn status_claim_selection_exactly_fifty_closed() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE claims (claim_id TEXT, closure_seq INTEGER); CREATE TABLE derived_views (claim_id TEXT);").unwrap();
        for i in 0..53 {
            let id = format!("claim-{i:03}");
            db.execute(
                "INSERT INTO claims VALUES (?1, ?2)",
                rusqlite::params![id, if i < 3 { None } else { Some(i) }],
            )
            .unwrap();
            db.execute("INSERT INTO derived_views VALUES (?1)", [&id])
                .unwrap();
        }
        let expected: Vec<ClaimId> = (0..53)
            .map(|i| ClaimId::from(format!("claim-{i:03}")))
            .collect();
        assert_eq!(super::status_view_claims(&db).unwrap(), expected);
    }

    #[test]
    fn status_returns_open_and_latest_closed_views() {
        let (_root, db, claim, template) = fixture();
        let mut expected = vec![claim.clone()];
        for i in 0..62 {
            let id = ClaimId::from(format!("claim-{i:03}"));
            db.execute("INSERT INTO claims (claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq) SELECT ?1, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, ?2, ?3, ?4 FROM claims WHERE claim_id = ?5", rusqlite::params![id.as_ref(), if i < 2 { None } else { Some("reject") }, if i < 2 { None } else { Some(r#"{"reason":"test","decided_by":"test"}"#) }, if i < 2 { None } else { Some(i) }, claim.as_ref()]).unwrap();
            let mut view = template.clone();
            view.claim = id.clone();
            view.closed = i >= 2;
            persist_derived_view(&db, &view).unwrap();
            if !(2..12).contains(&i) {
                expected.push(id);
            }
        }
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        let MonitorReply::Status(status) = super::status(&db, None) else {
            panic!("status 查詢失敗")
        };
        assert_eq!(status.claims.len(), 53);
        assert_eq!(status.claims.iter().filter(|item| item.closed).count(), 50);
        assert_eq!(
            status
                .claims
                .into_iter()
                .map(|item| item.claim)
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn status_validates_pending_answers_even_when_only_the_count_is_requested() {
        let (_root, db, claim, _) = fixture();
        let insert = |seq: i64, answer: &str| {
            db.execute(
                "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
                 VALUES (?1, ?2, ?3, ?4, 'main_agent_cli', ?5)",
                rusqlite::params![
                    format!("request-{seq}"),
                    claim.as_ref(),
                    serde_json::to_string(&Question::FinalApproval(ShipCandidateId::from("ship"))).unwrap(),
                    answer,
                    seq,
                ],
            ).unwrap();
        };
        let answer = serde_json::to_string(&AnswerRecord::Approve).unwrap();
        insert(1, &answer);
        insert(2, &answer);
        let MonitorReply::Status(status) = super::status(&db, Some(&claim)) else {
            panic!("status 查詢失敗");
        };
        assert_eq!(status.claims[0].pending_answers, 2);
        insert(3, "{");
        for target in [None, Some(&claim)] {
            assert_eq!(
                super::status(&db, target),
                MonitorReply::Error(super::MonitorError::Malformed)
            );
        }
    }

    #[test]
    fn status_keeps_answers_scoped_and_ordered_across_claims() {
        let (_root, db, claim, template) = fixture();
        let question =
            serde_json::to_string(&Question::FinalApproval(ShipCandidateId::from("ship"))).unwrap();
        let answer = serde_json::to_string(&AnswerRecord::Approve).unwrap();
        // 不在清單內的 view 即使有損壞的回答也不得污染其他 claim。
        db.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let tx = db.unchecked_transaction().unwrap();
        for i in 0..=513 {
            let mut view = template.clone();
            view.claim = ClaimId::from(format!("案'{i:03}"));
            tx.execute(
                "INSERT INTO derived_views VALUES (?1,?2,?3,'test',?4)",
                rusqlite::params![
                    view.claim.as_ref(),
                    view.facts_seq.0,
                    serde_json::to_string(&view).unwrap(),
                    view.derived_unix
                ],
            )
            .unwrap();
            let id = view.claim.as_ref();
            tx.execute(
                "INSERT INTO answer_requests VALUES (?1,?2,?3,?4,'main_agent_cli',1,NULL,NULL)",
                rusqlite::params![
                    format!("q{i}"),
                    id,
                    question,
                    if i == 513 { "{" } else { &answer }
                ],
            )
            .unwrap();
            if i % 3 == 0 {
                tx.execute(
                    "INSERT INTO answer_requests VALUES
                     (?1,?2,'{','{','main_agent_cli',3,'applied',1),
                     (?3,?2,'{','{','main_agent_cli',2,'unsupported',2),
                     (?4,?2,'{','{','main_agent_cli',3,'claim_closed',3)",
                    rusqlite::params![format!("a{i}"), id, format!("z{i}"), format!("c{i}")],
                )
                .unwrap();
            }
        }
        tx.execute(
            "UPDATE derived_views SET view_json='{' WHERE claim_id=?1",
            ["案'513"],
        )
        .unwrap();
        tx.commit().unwrap();
        let MonitorReply::Status(status) = super::status(&db, None) else {
            panic!("跨 claim 的 status 查詢失敗");
        };
        assert_eq!(status.claims.len(), 514);
        for item in &status.claims {
            if item.claim == claim {
                assert_eq!(item.pending_answers, 0);
                assert!(item.recent_answer_outcomes.is_empty());
                continue;
            }
            let index: usize = item
                .claim
                .as_ref()
                .strip_prefix("案'")
                .unwrap()
                .parse()
                .unwrap();
            assert_ne!(index, 513);
            assert_eq!(item.pending_answers, 1);
            if index % 3 == 0 {
                assert_eq!(
                    item.recent_answer_outcomes,
                    ["claim_closed", "applied", "unsupported"]
                );
            } else {
                assert!(item.recent_answer_outcomes.is_empty());
            }
        }
        db.execute(
            "INSERT INTO answer_requests VALUES
             ('bad',?1,?2,'{','main_agent_cli',4,NULL,NULL)",
            rusqlite::params!["案'512", question],
        )
        .unwrap();
        assert_eq!(
            super::status(&db, None),
            MonitorReply::Error(super::MonitorError::Malformed)
        );
        assert!(matches!(
            super::status(&db, Some(&claim)),
            MonitorReply::Status(_)
        ));
    }

    #[test]
    fn status_includes_view_without_claim_row() {
        let (_root, db, _claim, template) = fixture();
        db.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        let orphan = ClaimId::from("orphan-view");
        let mut view = template.clone();
        view.claim = orphan.clone();
        persist_derived_view(&db, &view).unwrap();
        let MonitorReply::Status(status) = super::status(&db, None) else {
            panic!("status 查詢失敗")
        };
        assert!(status.claims.iter().any(|item| item.claim == orphan));
    }

    #[test]
    fn decision_queue_lists_only_open_claims() {
        let (_root, db, claim, template) = fixture();
        db.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        let ask = |id: &str| {
            let mut view = template.clone();
            view.claim = ClaimId::from(id);
            view.questions = vec![Question::FinalApproval(ShipCandidateId::from("q"))];
            persist_derived_view(&db, &view).unwrap();
        };
        for (id, kind, seq) in [("done-c", "done", 1), ("reject-c", "reject", 2)] {
            db.execute(r#"INSERT INTO claims (claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq) SELECT ?1, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, ?2, '{"reason":"test","decided_by":"test"}', ?3 FROM claims WHERE claim_id = ?4"#, rusqlite::params![id, kind, seq, claim.as_ref()]).unwrap();
            ask(id);
        }
        ask(claim.as_ref());
        ask("orphan-view");
        let MonitorReply::DecisionQueue(items) =
            super::query_in_snapshot(&db, &MonitorQuery::DecisionQueue)
        else {
            panic!("decision queue 查詢失敗")
        };
        let ids: Vec<String> = items.into_iter().map(|(c, _)| c.0).collect();
        let mut expected = vec![claim.0.clone(), "orphan-view".to_string()];
        expected.sort();
        assert_eq!(ids, expected);
    }

    #[test]
    fn status_requested_older_closed_claim() {
        let (_root, db, claim, _) = fixture();
        db.execute("UPDATE claims SET closure_kind = 'reject', closure_json = json_object('reason', 'test', 'decided_by', 'test'), closure_seq = 1 WHERE claim_id = ?1", [claim.0.as_str()]).unwrap();
        for i in 0..50 {
            db.execute("INSERT INTO claims (claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq) SELECT ?1, root_claim_id, parent_claim_id, issue_ref, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, ?2 FROM claims WHERE claim_id = ?3", rusqlite::params![format!("new-{i:03}"), i + 2, claim.0.as_str()]).unwrap();
        }
        assert!(!super::status_view_claims(&db).unwrap().contains(&claim));
        assert!(
            matches!(super::status(&db, Some(&claim)), MonitorReply::Status(view) if view.claims.len() == 1)
        );
    }

    #[test]
    fn m7_baseline_doctor_identifies_the_claim_and_job_with_an_unmeasured_build() {
        use thala_domain::ids::{BuildId, JobId, TreeId};
        use thala_domain::job::{
            FailureClass, JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
        };
        let (root, db, claim, _) = fixture();
        let mut job = ClaimFactsBuilder::scenario_a().jobs.remove(0);
        job.claim = claim.clone();
        job.r#ref.job = JobId::from("m7-unmeasured");
        job.current = true;
        job.state = JobState::Terminal { collected: true };
        job.input.expected_build = Some(BuildId::of_integration_tree(&TreeId::from("tree")));
        job.last_runtime_envelope = Some(RuntimeEnvelope {
            runtime_instance_id: "fixture".into(),
            pid: 1,
            process_start_time: 2,
            process_group_id: 3,
            nonce: "fixture".into(),
        });
        thala_store::write::insert_job(&db, &job).unwrap();
        let result = JobResult {
            binding: JobResultBinding {
                job: job.r#ref.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: job.input.digest(),
                runtime_instance_id: "fixture".into(),
                resolved_agent_model: job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Failed(FailureClass::ExecutorConfig),
            used_skills: vec![],
            result_seq: Seq(12),
            terminal_exit: Some(0),
        };
        thala_store::write::accept_job_result(&db, &job, &result).unwrap();
        let MonitorReply::Doctor(view) =
            query(&db, &MonitorQuery::Doctor, root.path(), root.path())
        else {
            panic!("doctor 查詢失敗")
        };
        assert!(view
            .entries
            .iter()
            .any(|entry| entry.claim.as_ref() == Some(&claim)
                && entry.job.as_ref() == Some(&job.r#ref)
                && entry.detail.contains("baseline.json")
                && entry.detail.contains("BuildId")));

        // 同一 stage 的新 attempt 已量測成功，不能繼續顯示舊的受阻原因。
        job.r#ref.attempt += 1;
        job.last_runtime_envelope.as_mut().unwrap().nonce = "second".into();
        thala_store::write::insert_job(&db, &job).unwrap();
        let mut success = result;
        success.result_seq = Seq(13);
        success.binding.job = job.r#ref.clone();
        success.binding.actual_build = job.input.expected_build;
        success.outcome = JobOutcome::Completed {
            payload: serde_json::Value::Null,
        };
        thala_store::write::accept_job_result(&db, &job, &success).unwrap();
        let MonitorReply::Doctor(view) =
            query(&db, &MonitorQuery::Doctor, root.path(), root.path())
        else {
            panic!("doctor 查詢失敗")
        };
        assert!(!view
            .entries
            .iter()
            .any(|entry| entry.detail.contains("baseline.json")));
    }

    #[test]
    fn doctor_keeps_first_planner_result_and_job_order_for_ties() {
        use thala_domain::ids::JobId;
        use thala_domain::job::{
            FailureClass, JobOutcome, JobResult, JobResultBinding, JobState, RuntimeEnvelope,
        };
        use thala_domain::persona::Persona;
        use thala_store::write::{accept_job_result, insert_job};

        let (root, db, claim, _) = fixture();
        let mut job = ClaimFactsBuilder::scenario_a().jobs.remove(0);
        job.claim = claim;
        job.persona = Persona::Planner;
        job.current = true;
        job.state = JobState::Terminal { collected: true };
        // 結果順序與建立順序相反，同序號的最新結果要選最後建立的 job。
        for (name, seq) in [("b", 12), ("a", 11), ("z", 13), ("c", 13)] {
            job.r#ref.job = JobId::from(name);
            job.last_runtime_envelope = Some(RuntimeEnvelope {
                runtime_instance_id: name.into(),
                pid: 1,
                process_start_time: 2,
                process_group_id: 3,
                nonce: name.into(),
            });
            insert_job(&db, &job).unwrap();
            let outcome = if seq == 13 {
                db.execute(
                    "INSERT INTO planner_output_diagnostics VALUES (?1,?2,'/stage',?3)",
                    rusqlite::params![name, job.r#ref.attempt, seq],
                )
                .unwrap();
                JobOutcome::Failed(FailureClass::OutputInvalid)
            } else {
                JobOutcome::Completed {
                    payload: serde_json::Value::Null,
                }
            };
            let result = JobResult {
                binding: JobResultBinding {
                    job: job.r#ref.clone(),
                    stage_contract_digest: job.stage_contract_digest,
                    input_manifest_digest: job.input.digest(),
                    runtime_instance_id: name.into(),
                    resolved_agent_model: job.agent_model.clone(),
                    actual_build: job.input.expected_build,
                },
                outcome,
                used_skills: vec![],
                result_seq: Seq(seq),
                terminal_exit: Some(0),
            };
            accept_job_result(&db, &job, &result).unwrap();
        }
        let copy_result = |seq, payload: &str| {
            db.execute(
            "INSERT INTO job_results(job_id,attempt,result_seq,binding_json,outcome,payload_json,acceptance,actual_build_id)
             SELECT job_id,attempt,?1,binding_json,'completed',?2,'history_only',actual_build_id
             FROM job_results WHERE job_id='a' AND result_seq=11",
            rusqlite::params![seq,payload],
        ).unwrap()
        };
        assert_eq!(copy_result(14, "null"), 1);
        let doctor = || query(&db, &MonitorQuery::Doctor, root.path(), root.path());
        let MonitorReply::Doctor(view) = doctor() else {
            panic!("doctor 查詢失敗")
        };
        let jobs: Vec<_> = view
            .entries
            .iter()
            .filter(|entry| entry.kind == DoctorKind::JobUndetermined)
            .map(|entry| entry.job.as_ref().unwrap().job.as_ref())
            .collect();
        assert_eq!(jobs, ["b", "a", "c"]);
        // 命中後仍需驗證其餘結果。
        assert_eq!(copy_result(15, "{"), 1);
        assert_eq!(
            doctor(),
            MonitorReply::Error(super::MonitorError::Malformed)
        );
    }

    #[test]
    fn doctor_reports_only_real_job_login_failure() {
        use thala_domain::agent::{
            DiscoveryRecord, HarnessKind, LoginState, SkillSupport, UnavailableReasonKind,
        };
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        let (root, database, _, _) = fixture();
        let mut record = DiscoveryRecord {
            harness: HarnessKind::Codex,
            cli_present: true,
            version: Some("1".into()),
            available_models: vec![],
            login: LoginState::LoggedOut,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: Default::default(),
            observed_unix: 1,
            login_failure_valid_until_unix: None,
            unavailable_reason: Some(UnavailableReasonKind::LoginRequired),
        };
        for expected in [true, false] {
            thala_store::write::insert_snapshot_if_changed(
                &database,
                SnapshotKind::AgentCapability,
                SnapshotBody::AgentCapability {
                    available: vec![],
                    discovered: vec![record.clone()],
                },
                1,
            )
            .unwrap();
            let MonitorReply::Doctor(view) =
                super::query(&database, &MonitorQuery::Doctor, root.path(), root.path())
            else {
                panic!("doctor 查詢失敗")
            };
            assert_eq!(
                view.entries
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::AgentUnavailable
                        && entry.detail.contains("真實 job 認證失敗")),
                expected
            );
            record.unavailable_reason = None;
            record.login_failure_valid_until_unix = Some(3600);
        }
    }

    fn assert_progress(db: &rusqlite::Connection, claim: &ClaimId, expected: &WorkflowProgress) {
        let MonitorReply::NextStep(view) = super::query_in_snapshot(
            db,
            &MonitorQuery::NextStep {
                claim: claim.clone(),
            },
        ) else {
            panic!("無法讀取下一步");
        };
        assert_eq!(&view.progress, expected);
        assert_eq!(
            super::query_in_snapshot(
                db,
                &MonitorQuery::WorkflowProgress {
                    claim: claim.clone()
                }
            ),
            MonitorReply::WorkflowProgress(expected.clone())
        );
    }

    #[test]
    fn status_shows_cancelled_claim_without_the_old_next_step() {
        let (_root, db, claim, view) = fixture();
        let cancelled_at = 1_800_000_001;
        thala_store::write::cancel_claim(&db, &claim, "取消測試", cancelled_at, 0).unwrap();

        for requested in [None, Some(&claim)] {
            let MonitorReply::Status(status) = super::status(&db, requested) else {
                panic!("status 查詢失敗")
            };
            let [item] = status.claims.as_slice() else {
                panic!("應只列出這筆 claim")
            };
            assert_eq!(item.claim, claim);
            assert!(matches!(
                item.closure,
                Some(thala_domain::closure::Closure::Reject { .. })
            ));
            assert_eq!(item.closure_unix, Some(cancelled_at as u64));
            assert!(item.closed);
            assert!(!item.view_stale);
            assert!(item.rendered.actions.is_empty());
            assert!(item.rendered.action_attempts.is_empty());
            assert!(item.rendered.selection_traces.is_empty());
            assert!(item.rendered.blocked_reasons.is_none());
            assert!(item.rendered.waiting_conditions.is_none());
            assert!(item.rendered.projection_errors.is_none());
        }
        assert_progress(&db, &claim, &view.progress);
        // status 只讀取結案紀錄，不回寫既有投影。
        assert_eq!(super::load_view(&db, &claim).unwrap(), Some(view));
    }

    fn done_closure() -> thala_domain::closure::Closure {
        thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
            ship_candidate: ShipCandidateId::from("ship"),
            merge_operation: thala_domain::ids::OperationId::from("merge"),
            merge_commit: thala_domain::ids::CommitId::from("commit"),
            closing_operations: Vec::new(),
        })
    }

    #[test]
    fn progress_uses_done_from_the_same_snapshot_without_rewriting_old_views() {
        let (root, db, claim, mut view) = fixture();
        view.progress = WorkflowProgress::Criteria {
            satisfied: 1,
            total: 2,
        };
        persist_derived_view(&db, &view).unwrap();
        let reader = open_read_only(&root.path().join("state.sqlite")).unwrap();
        let snapshot = reader.unchecked_transaction().unwrap();
        assert_progress(&snapshot, &claim, &view.progress);
        thala_store::write::close_claim(&db, &claim, &done_closure(), 1_800_000_001, 0).unwrap();
        // 模擬舊版 Core 結案後留下的 1/2，原 snapshot 仍只看得到結案前的紀錄。
        view.closed = true;
        view.rendered = NextStepView::default();
        persist_derived_view(&db, &view).unwrap();
        assert_progress(&snapshot, &claim, &view.progress);
        snapshot.commit().unwrap();
        let complete = WorkflowProgress::Criteria {
            satisfied: 2,
            total: 2,
        };
        assert_progress(&reader, &claim, &complete);
        assert_eq!(
            thala_store::facts::load_derived_view(&reader, &claim).unwrap(),
            Some(view)
        );
    }

    #[test]
    fn status_preserves_done_closure_and_terminal_view() {
        let (_root, db, claim, mut view) = fixture();
        let done = done_closure();
        db.execute(
            "UPDATE claims SET closure_kind = 'done', closure_json = ?1,
             closure_seq = 1, closure_unix = 1800000001 WHERE claim_id = ?2",
            rusqlite::params![serde_json::to_string(&done).unwrap(), claim.as_ref()],
        )
        .unwrap();
        view.closed = true;
        view.rendered = NextStepView::default();
        persist_derived_view(&db, &view).unwrap();
        let MonitorReply::Status(status) = super::status(&db, Some(&claim)) else {
            panic!("status 查詢失敗")
        };
        let item = &status.claims[0];
        assert!(item.closed && !item.view_stale);
        assert_eq!(item.closure.as_ref(), Some(&done));
        assert_eq!(item.closure_unix, Some(1_800_000_001));
        assert_eq!(item.rendered, view.rendered);
        assert_eq!(item.facts_seq, view.facts_seq);
        assert_eq!(item.derived_unix, view.derived_unix);
    }

    #[test]
    fn closed_view_remains_fresh_after_global_sequence_advances() {
        let (root, database, claim, mut view) = fixture();
        // 只推進全域序號，避免同時改變這筆 claim 的結案狀態。
        database
            .execute(
                "UPDATE sequence SET next = next + 1 WHERE name = 'facts'",
                [],
            )
            .unwrap();
        let request = MonitorQuery::Status { claim: Some(claim) };
        let query_status = || super::query(&database, &request, root.path(), root.path());
        assert!(
            matches!(query_status(), MonitorReply::Status(status) if status.claims[0].view_stale)
        );
        view.closed = true;
        persist_derived_view(&database, &view).unwrap();
        assert!(
            matches!(query_status(), MonitorReply::Status(status) if !status.claims[0].view_stale)
        );
    }

    #[test]
    fn s15_3_default_transport_limits_are_fixed_by_the_spec() {
        assert_eq!(DEFAULT_SERVE_LIMITS.max_connections, 32);
        assert_eq!(
            DEFAULT_SERVE_LIMITS.request_idle_timeout,
            Duration::from_secs(30)
        );
        assert_eq!(
            DEFAULT_SERVE_LIMITS.reply_write_timeout,
            Duration::from_secs(10)
        );
        assert_eq!(DEFAULT_SERVE_LIMITS.max_json_line, 4 * 1024 * 1024);
        assert_eq!(MAX_JSON_LINE, 4 * 1024 * 1024);
        assert_eq!(
            DEFAULT_SERVE_LIMITS.subscribe_poll_interval,
            Duration::from_millis(200)
        );
    }

    #[test]
    fn s11_7_doctor_appends_current_daemon_snapshot_and_ignores_bad_snapshot() {
        let (root, database, claim, _) = fixture();
        let request = MonitorQuery::Doctor;
        let state_dir = root.path();
        let runtime_root = root.path().join("runtime");
        let detected = DoctorEntry {
            kind: DoctorKind::WorktreeAddFailed,
            claim: Some(claim),
            job: None,
            detail: "gitlink baseline unavailable".to_owned(),
        };
        fs::write(
            state_dir.join("daemon-doctor.json"),
            serde_json::to_vec(std::slice::from_ref(&detected)).unwrap(),
        )
        .unwrap();

        let reply = super::query(&database, &request, state_dir, &runtime_root);
        let MonitorReply::Doctor(view) = reply else {
            panic!("Doctor query must stay available");
        };
        assert!(view.entries.contains(&detected));

        fs::write(state_dir.join("daemon-doctor.json"), b"[]").unwrap();
        let reply = super::query(&database, &request, state_dir, &runtime_root);
        let MonitorReply::Doctor(view) = reply else {
            panic!("Doctor query must stay available after the condition clears");
        };
        assert!(!view.entries.contains(&detected));

        fs::write(state_dir.join("daemon-doctor.json"), b"not json").unwrap();
        fs::write(
            state_dir.join("daemon-ready.json"),
            serde_json::json!({
                "runtime_instance_id": "ri-doctor-test",
                "daemon_pid": 1,
                "daemon_start_unix": 2,
                "monitor_endpoint": "monitor.sock",
                "isolation": null
            })
            .to_string(),
        )
        .unwrap();
        let reply = super::query(&database, &request, state_dir, &runtime_root);
        let MonitorReply::Doctor(view) = reply else {
            panic!("malformed daemon-doctor.json must not break Doctor");
        };
        assert!(view
            .entries
            .iter()
            .any(|entry| entry.kind == DoctorKind::UidSeparationUnavailable));
    }

    #[test]
    fn pause_queries_share_the_watermark_and_leave_legacy_replies_unchanged() {
        use thala_domain::projection::PauseKey;
        use thala_store::write::pauses;
        let (root, db, claim, view) = fixture();
        let reader = open_read_only(&root.path().join("state.sqlite")).unwrap();
        let request = MonitorQuery::StatusWithPauses {
            claim: Some(claim.clone()),
        };
        let before =
            query_with_after_watermark(&reader, &request, root.path(), root.path(), || {
                pauses::pause(&db, &PauseKey::Claim(claim.clone()), "cli", "先等一下").unwrap();
            });
        let MonitorReply::Status(before) = before else {
            panic!()
        };
        assert!(!before.claims[0].view_stale && before.claims[0].pauses.is_empty());
        let read = |request| query(&reader, &request, root.path(), root.path());
        let MonitorReply::Status(queued) = read(request.clone()) else {
            panic!()
        };
        assert_eq!(
            queued.claims[0].pauses[0].state,
            thala_domain::projection::PauseStateKind::Queued
        );
        assert_eq!(queued.claims[0].rendered.actions, view.rendered.actions);
        pauses::apply_queued(&db).unwrap();
        let MonitorReply::Status(after) = read(request) else {
            panic!()
        };
        assert!(after.claims[0].view_stale);
        assert_eq!(
            after.claims[0].pauses[0].reason.as_deref(),
            Some("先等一下")
        );
        assert!(after.claims[0].rendered.actions.is_empty());
        let legacy = read(MonitorQuery::Status {
            claim: Some(claim.clone()),
        });
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("\"pauses\""));
        assert_eq!(
            read(MonitorQuery::NextStep {
                claim: claim.clone()
            }),
            MonitorReply::NextStep(view.clone())
        );
        let MonitorReply::PausedNextStep {
            view: Some(new),
            pauses,
            view_stale,
            ..
        } = read(MonitorQuery::NextStepWithPauses { claim })
        else {
            panic!()
        };
        assert!(view_stale && new.rendered.actions.is_empty());
        assert_eq!(new.progress, view.progress);
        assert_eq!(new.questions, view.questions);
        assert_eq!(pauses, after.claims[0].pauses);
    }

    #[test]
    fn s15_1_status_fields_share_one_sqlite_read_snapshot() {
        let (root, _setup, claim, view) = fixture();
        let database_path = root.path().join("state.sqlite");
        let reader = open_read_only(&database_path).expect("open monitor read-only connection");
        let writer = open_path(&database_path).expect("open concurrent answer writer");
        let request = MonitorQuery::Status {
            claim: Some(claim.clone()),
        };
        let reply = query_with_after_watermark(
            &reader,
            &request,
            Path::new("/missing-monitor-state"),
            Path::new("/missing-monitor-runtime"),
            || {
                thala_store::write::request_answer(
                    &writer,
                    &AnswerRequest {
                        claim: claim.clone(),
                        question: Question::FinalApproval(ShipCandidateId::from("unit-ship")),
                        answer: AnswerRecord::Approve,
                        origin: DecisionOrigin::MainAgentCli,
                    },
                )
                .expect("commit answer request while monitor holds its read snapshot");
            },
        );
        assert!(matches!(
            reply,
            MonitorReply::Status(status)
                if status.claims.len() == 1
                    && status.claims[0].facts_seq == view.facts_seq
                    && !status.claims[0].view_stale
                    && status.claims[0].pending_answers == 0
        ));
        assert!(matches!(
            query(
                &reader,
                &request,
                Path::new("/missing-monitor-state"),
                Path::new("/missing-monitor-runtime"),
            ),
            MonitorReply::Status(status)
                if !status.claims[0].view_stale
                    && status.claims[0].pending_answers == 1
        ));
    }

    #[test]
    fn s15_1_status_watermark_and_concurrent_cancel_share_one_read_snapshot() {
        let (root, _setup, claim, view) = fixture();
        let database_path = root.path().join("state.sqlite");
        let reader = open_read_only(&database_path).expect("open monitor read-only connection");
        let writer = open_path(&database_path).expect("open concurrent cancel writer");
        let request = MonitorQuery::Status {
            claim: Some(claim.clone()),
        };
        let reply = query_with_after_watermark(
            &reader,
            &request,
            Path::new("/missing-monitor-state"),
            Path::new("/missing-monitor-runtime"),
            || {
                thala_store::write::cancel_claim(
                    &writer,
                    &claim,
                    "monitor snapshot cancellation fixture",
                    1_800_000_001,
                    0,
                )
                .expect("commit cancel while monitor holds its read snapshot");
            },
        );
        assert!(matches!(
            reply,
            MonitorReply::Status(status)
                if status.claims.len() == 1
                    && status.claims[0].facts_seq == view.facts_seq
                    && !status.claims[0].view_stale
                    && !status.claims[0].closed
        ));
        assert!(matches!(
            query(
                &reader,
                &request,
                Path::new("/missing-monitor-state"),
                Path::new("/missing-monitor-runtime"),
            ),
            MonitorReply::Status(status)
                if status.claims.len() == 1
                    && !status.claims[0].view_stale
                    && status.claims[0].closed
        ));
    }

    #[test]
    fn s15_1_runtime_files_are_read_after_database_snapshot() {
        let (root, _setup, _claim, _view) = fixture();
        let database_path = root.path().join("state.sqlite");
        let reader = open_read_only(&database_path).expect("open monitor read-only connection");
        let tick = thala_domain::projection::TickStatsView {
            last_tick_ms: 12,
            slowest_claim_ms: 9,
            open_claims: 1,
            live_jobs: 2,
            live_worktrees: 3,
            tick_unix: 1_800_000_000,
            slow_tick_streak: 0,
        };
        fs::write(
            root.path().join("core-tick.json"),
            serde_json::to_vec(&tick).expect("serialize tick fixture"),
        )
        .expect("write tick fixture");
        let reply = query_with_snapshot_hooks(
            &reader,
            &MonitorQuery::RuntimeStatus,
            root.path(),
            Path::new("/missing-monitor-runtime"),
            || {},
            || {
                assert!(
                    reader.is_autocommit(),
                    "runtime files must be read after commit"
                )
            },
        );
        assert!(matches!(reply, MonitorReply::RuntimeStatus(status) if status.tick == Some(tick)));
    }

    #[test]
    fn repeated_discoveries_respect_the_wire_limit_and_later_errors() {
        use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
        use thala_domain::projection::MonitorError;
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
        let root = tempfile::tempdir().unwrap();
        let db = thala_store::connection::open_in_memory().unwrap();
        let models = (0..32).map(|n| format!("模型-{n}\\\"")).collect::<Vec<_>>();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: None,
            available_models: models.clone(),
            login: LoginState::Unknown,
            quota_readable: false,
            skill_support: SkillSupport::Unknown,
            signals: Default::default(),
            observed_unix: super::current_unix_seconds(),
            login_failure_valid_until_unix: None,
        };
        let snapshot = Snapshot::new(
            SnapshotKind::AgentCapability,
            Seq(1),
            SnapshotBody::AgentCapability {
                available: vec![],
                discovered: vec![discovery],
            },
        )
        .unwrap();
        thala_store::write::insert_snapshot(&db, &snapshot).unwrap();
        let read = |request: &MonitorQuery, limit| {
            super::query_with_limit(&db, request, root.path(), root.path(), || {}, || {}, limit)
        };
        for request in [
            MonitorQuery::RuntimeStatus,
            MonitorQuery::Status { claim: None },
        ] {
            let full = query(&db, &request, root.path(), root.path());
            let view = match &full {
                MonitorReply::RuntimeStatus(view) => view,
                MonitorReply::Status(status) => &status.runtime,
                _ => panic!("缺少狀態回覆"),
            };
            assert_eq!(view.agents.len(), models.len());
            assert!(view.agents.iter().all(|agent| agent
                .discovery
                .as_ref()
                .unwrap()
                .available_models
                == models));
            let len = serde_json::to_vec(&full).unwrap().len() + 1;
            for limit in [0, 1024, len - 1, len, len + 1] {
                let reply = read(&request, limit);
                assert_eq!(reply.is_none(), limit <= 1024);
                assert_eq!(
                    super::reply_line(reply.as_ref(), limit).unwrap(),
                    super::reply_line(&full, limit).unwrap()
                );
            }
        }
        // 超限時後續 gate 讀取仍須執行。一般錯誤能在回覆後繼續讀取同一條連線。
        db.execute_batch("DROP TABLE dispatch_gates").unwrap();
        let reply = read(&MonitorQuery::RuntimeStatus, 1024).unwrap();
        assert!(matches!(
            reply,
            MonitorReply::Error(MonitorError::Malformed)
        ));
        assert!(!super::reply_line(&reply, 1024).unwrap().1);
    }

    #[test]
    fn reply_limit_includes_newline_and_never_sends_a_partial_reply() {
        let reply = MonitorReply::Events {
            events: Vec::new(),
            next: MonitorCursor(42),
        };
        let mut expected = serde_json::to_vec(&reply).unwrap();
        expected.push(b'\n');
        let mut error = serde_json::to_vec(&MonitorReply::Error(
            thala_domain::projection::MonitorError::Malformed,
        ))
        .unwrap();
        error.push(b'\n');
        for limit in [0, expected.len() - 1, expected.len(), expected.len() + 1] {
            let (sent, too_large) = super::reply_line(&reply, limit).unwrap();
            assert_eq!(too_large, limit < expected.len());
            assert_eq!(&sent, if too_large { &error } else { &expected });
        }
        let text = "\0".repeat(4096);
        let (size, bytes) = super::encode_json(&text, 32).unwrap();
        assert_eq!(size, 2 + 6 * text.len());
        assert!(bytes.len() < 32);
    }

    #[test]
    fn encoded_size_includes_escaped_characters_and_utf8() {
        let text = "\0\t\n\\\"中文🙂".repeat(500);
        assert_eq!(
            super::json_size(&text).unwrap(),
            serde_json::to_vec(&text).unwrap().len()
        );
    }

    #[test]
    fn s15_2_event_page_bounds_rows_and_json_bytes() {
        let (_root, database, claim, view) = fixture();
        let baseline: i64 = database
            .query_row(
                "SELECT coalesce(max(notification_seq), 0) FROM notifications",
                [],
                |row| row.get(0),
            )
            .expect("read outbox baseline cursor");
        database
            .execute_batch("BEGIN IMMEDIATE")
            .expect("begin outbox event fixture transaction");
        for index in 0..1_005_u32 {
            database
                .execute(
                    "INSERT INTO notifications(event_id, claim_id, kind, cursor_seq, created_at_core)
                     VALUES (?1, ?2, 'next_step_changed', ?3, 1800000000)",
                    rusqlite::params![
                        format!("unit-event-{index}"),
                        claim.as_ref(),
                        view.facts_seq.0 as i64
                    ],
                )
                .expect("insert bounded event fixture");
        }
        database
            .execute_batch("COMMIT")
            .expect("commit outbox event fixture");
        let (events, next) = bounded_events_after(&database, MonitorCursor(baseline), u32::MAX)
            .expect("read bounded event page");
        assert_eq!(events.len(), 1_000);
        assert_eq!(next, events.last().expect("page has events").cursor);

        database
            .execute(
                "UPDATE notifications SET event_id = printf('%04500d', notification_seq)
                 WHERE notification_seq > ?1",
                [baseline],
            )
            .expect("grow event fixture to exceed response byte cap");
        let (events, next) = bounded_events_after(&database, MonitorCursor(baseline), u32::MAX)
            .expect("truncate event page at response byte cap");
        let encoded = serde_json::to_vec(&MonitorReply::Events {
            events: events.clone(),
            next,
        })
        .expect("serialize bounded event reply");
        assert!(encoded.len() < MAX_JSON_LINE);
        assert!(events.len() < 1_000);
        assert_eq!(next, events.last().expect("bounded page has events").cursor);
        let (remaining, _) = bounded_events_after(&database, next, 1000)
            .expect("read from the last delivered cursor");
        assert!(!remaining.is_empty());
        assert_eq!(remaining[0].cursor.0, next.0 + 1);
    }

    struct WouldBlockWriter;

    impl io::Write for WouldBlockWriter {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct StopProbeWriter {
        entered_write: mpsc::Sender<()>,
        reported: bool,
    }

    impl io::Read for StopProbeWriter {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl io::Write for StopProbeWriter {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            if !self.reported {
                self.reported = true;
                self.entered_write
                    .send(())
                    .map_err(|_| io::Error::other("test receiver closed"))?;
            }
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl super::super::server::MonitorConnection for StopProbeWriter {
        fn peer_is_open(&mut self) -> io::Result<bool> {
            Ok(true)
        }
    }

    struct WouldBlockReader;

    impl io::Read for WouldBlockReader {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }
    }

    impl io::BufRead for WouldBlockReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }

        fn consume(&mut self, _amount: usize) {}
    }

    struct FlushWouldBlockWriter;

    impl io::Write for FlushWouldBlockWriter {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }
    }

    #[test]
    fn blocked_monitor_io_keeps_the_poll_limit_and_observes_stop() {
        let stop = AtomicBool::new(false);
        let request_stop = |timeout| {
            assert!(timeout <= super::IO_POLL_INTERVAL);
            assert!(!stop.swap(true, Ordering::AcqRel));
        };
        let received = super::read_json_line_with_hooks(
            &mut WouldBlockReader,
            &stop,
            Duration::from_secs(30),
            MAX_JSON_LINE,
            |_, _| {},
            |_, timeout| request_stop(timeout),
        )
        .unwrap();
        assert!(received.is_none());
        assert!(stop.swap(false, Ordering::AcqRel));

        let sent = super::write_all_until_deadline_with_hook(
            &mut WouldBlockWriter,
            b"reply",
            Instant::now() + Duration::from_secs(10),
            Some(&stop),
            |_, _| {},
            |_, timeout| request_stop(timeout),
        )
        .unwrap();
        assert!(!sent);
        assert!(stop.load(Ordering::Acquire));
    }

    #[test]
    fn s15_3_idle_request_reader_times_out_and_returns() {
        let mut reader = WouldBlockReader;
        let stop = std::sync::atomic::AtomicBool::new(false);
        let started = Instant::now();
        let result = read_json_line_with_timeout(&mut reader, &stop, Duration::from_millis(25));
        assert!(matches!(
            result,
            Err(error) if error.kind() == io::ErrorKind::TimedOut
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// 內容 `content_len` 個位元組加結尾換行。
    fn json_line_of(content_len: usize) -> Vec<u8> {
        let mut line = vec![b'x'; content_len];
        line.push(b'\n');
        line
    }

    #[test]
    fn request_spaces_across_reads_preserve_strings_framing_and_errors() {
        let stop = AtomicBool::new(false);
        let request = br#"{"protocol":3,"query":{  "query":"status","claim":"a        b   "}}"#;
        let mut wire = b"      ".to_vec();
        wire.extend_from_slice(request);
        wire.extend_from_slice(b"       \n");
        let limit = wire.len();
        wire.extend_from_slice(b"  {}   \n     ");
        for capacity in 1..=limit + 2 {
            let mut reader = io::BufReader::with_capacity(capacity, wire.as_slice());
            let mut next = || {
                read_json_line_with_timeout_hook(
                    &mut reader,
                    &stop,
                    Duration::from_secs(1),
                    limit,
                    |_, _| {},
                )
                .unwrap()
            };
            let first = next().unwrap();
            assert_eq!(first.strip_suffix(b"\n").unwrap(), request);
            assert_eq!(next().unwrap(), b"{}\n");
            let blank = next().expect("空白行不能當作 EOF");
            assert!(serde_json::from_slice::<super::MonitorRequest>(&blank).is_err());
            assert!(next().is_none());

            let mut reader = io::BufReader::with_capacity(capacity, wire.as_slice());
            let err = read_json_line_with_timeout_hook(
                &mut reader,
                &stop,
                Duration::from_secs(1),
                limit - 1,
                |_, _| {},
            )
            .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn subscription_at_wire_limit_does_not_retain_padding() {
        let stop = AtomicBool::new(false);
        let mut request = br#"{"protocol":3,"query":{"query":"subscribe","after":0}}"#.to_vec();
        request.resize(MAX_JSON_LINE - 1, b' ');
        request.push(b'\n');
        let mut reader = io::BufReader::new(request.as_slice());
        let line = read_json_line_with_timeout(&mut reader, &stop, Duration::from_secs(1))
            .unwrap()
            .unwrap();
        assert!(line.capacity() < 1024);
        let parsed = serde_json::from_slice::<super::MonitorRequest>(&line).unwrap();
        assert!(matches!(parsed.query, MonitorQuery::Subscribe { .. }));
        request.push(b'\n');
        request[MAX_JSON_LINE - 1] = b' ';
        let err =
            read_json_line_with_timeout(&mut request.as_slice(), &stop, Duration::from_secs(1))
                .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn s15_3_json_line_limit_accepts_a_line_exactly_at_the_limit() {
        // 上限包含結尾換行（與寫出端 `len + 1 > max` 一致）：上限 17 時，16 個位元組加換行剛好 17。
        let stop = AtomicBool::new(false);
        let line = json_line_of(16);
        let mut reader: &[u8] = &line;
        let read = read_json_line_with_timeout_hook(
            &mut reader,
            &stop,
            Duration::from_secs(1),
            17,
            |_, _| {},
        )
        .expect("a line exactly at the limit is read")
        .expect("a complete line is returned");
        assert_eq!(read.len(), 17);
    }

    #[test]
    fn s15_3_json_line_limit_rejects_content_past_the_limit() {
        // 上限 17：17 個位元組加換行是 18，超過上限；18 個位元組加換行更超過。
        let stop = AtomicBool::new(false);
        for content_len in [17, 18] {
            let line = json_line_of(content_len);
            let mut reader: &[u8] = &line;
            let error = read_json_line_with_timeout_hook(
                &mut reader,
                &stop,
                Duration::from_secs(1),
                17,
                |_, _| {},
            )
            .expect_err("a line past the limit is rejected");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn s15_3_blocked_reply_writer_times_out_and_returns() {
        let mut writer = WouldBlockWriter;
        let started = Instant::now();
        let result = write_all_with_timeout(&mut writer, b"reply", Duration::from_millis(25));
        assert!(matches!(
            result,
            Err(error) if error.kind() == io::ErrorKind::TimedOut
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn s15_3_reply_writer_cancels_blocked_write_when_shutdown_is_requested() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let writer = StopProbeWriter {
            entered_write: entered_tx,
            reported: false,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let writer_stop = Arc::clone(&stop);
        let limits = ServeLimits {
            max_connections: 32,
            request_idle_timeout: Duration::from_secs(30),
            // 與正式寫入期限相同：若停止訊號沒有取消寫入，等待會超過下方 5 秒的上限。
            reply_write_timeout: Duration::from_secs(10),
            max_json_line: MAX_JSON_LINE,
            subscribe_poll_interval: Duration::from_millis(200),
        };
        let worker = thread::spawn(move || {
            let mut writer = writer;
            write_reply(
                &mut writer,
                &MonitorReply::Error(thala_domain::projection::MonitorError::Malformed),
                &writer_stop,
                limits,
            )
        });
        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("worker reaches the blocked reply write before shutdown");

        let started = Instant::now();
        stop.store(true, Ordering::Release);
        assert!(matches!(
            worker.join().expect("reply worker must not panic"),
            Ok(false)
        ));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn s15_3_reply_flush_uses_the_same_write_deadline() {
        let mut writer = FlushWouldBlockWriter;
        let started = Instant::now();
        let result = write_reply_until(
            &mut writer,
            &MonitorReply::Error(thala_domain::projection::MonitorError::Malformed),
            started + Duration::from_millis(25),
        );
        assert!(matches!(
            result,
            Err(error) if error.kind() == io::ErrorKind::TimedOut
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

// ISO-3：inspect 的 job 檢視以全部事故歷史（不論是否已裁決）推導 isolation_suspect；
// 未裁決事故另經 ClaimFacts 驅動 claim 受阻，兩者不混用。只用暫存 DB 與 store 既有寫入 API。
#[cfg(test)]
mod iso5_inspect_tests {
    use super::query;
    use std::path::Path;

    use thala_domain::ids::ClaimId;
    use thala_domain::job::JobRef;
    use thala_domain::projection::{InspectTarget, InspectView, MonitorQuery, MonitorReply};
    use thala_store::connection::open_in_memory;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    fn inspect(
        connection: &rusqlite::Connection,
        root: &Path,
        claim: &ClaimId,
        job: &JobRef,
    ) -> (bool, serde_json::Value) {
        let reply = query(
            connection,
            &MonitorQuery::Inspect {
                claim: claim.clone(),
                target: InspectTarget::Job(job.clone()),
            },
            root,
            &root.join("runtime"),
        );
        let MonitorReply::Inspect(view) = reply else {
            panic!("inspect job must answer: {reply:?}");
        };
        let InspectView::Job {
            isolation_suspect, ..
        } = &view
        else {
            panic!("job target must yield the job view: {view:?}");
        };
        (*isolation_suspect, serde_json::to_value(&view).unwrap())
    }

    #[test]
    fn inspect_checks_later_incidents_after_a_match() {
        let db = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new("inspect-incident-order")
            .accepted_candidate("tree", "base")
            .build();
        let saved = write_claim_facts_fixture(&db, &facts).unwrap();
        let job = &saved.jobs[0].r#ref;
        let claim = &saved.claim.id;
        let check = || super::inspect(&db, claim, &InspectTarget::Job(job.clone()));
        thala_store::write::record_isolation_incident(
            &db,
            job,
            claim,
            "before_agent",
            "leak",
            "test",
            10,
        )
        .unwrap();
        assert!(matches!(
            check(),
            MonitorReply::Inspect(InspectView::Job {
                isolation_suspect: true,
                ..
            })
        ));
        // 第二筆時間損壞。即使第一筆已確定有事故，也不可回傳部分結果。
        db.execute_batch(
            "INSERT INTO isolation_incidents
             SELECT 'late',job_id,attempt,claim_id,'agent_exited',kind,reason,-1,detected_seq+1
             FROM isolation_incidents;",
        )
        .unwrap();
        assert_eq!(check(), MonitorReply::Error(super::MonitorError::Malformed));
    }

    #[test]
    fn m5_iso5_suspect_inspect_keeps_mark_after_resolution_while_block_lifts() {
        let root = tempfile::tempdir().expect("create inspect test state root");
        let database = open_in_memory().expect("create test database");
        let facts = ClaimFactsBuilder::new("claim-iso5-inspect")
            .accepted_candidate("tree-iso5-inspect", "T0")
            .build();
        let persisted = write_claim_facts_fixture(&database, &facts).expect("write store fixture");
        let claim = persisted.claim.id.clone();
        let suspect = persisted
            .jobs
            .iter()
            .find(|job| job.stage.as_ref() == "build")
            .map(|job| job.r#ref.clone())
            .expect("fixture persists the build job");
        let bystander = persisted
            .jobs
            .iter()
            .map(|job| job.r#ref.clone())
            .find(|job| job != &suspect)
            .expect("fixture persists evidence origin jobs");

        let (marked, value) = inspect(&database, root.path(), &claim, &suspect);
        assert!(!marked);
        assert!(
            value["job"].get("isolation_suspect").is_none(),
            "a clean attempt keeps the pre-ISO-3 wire shape: {value}"
        );

        let incident = thala_store::write::record_isolation_incident(
            &database,
            &suspect,
            &claim,
            "before_agent",
            "leak",
            "peer readable",
            20,
        )
        .expect("record isolation incident");
        let (marked, value) = inspect(&database, root.path(), &claim, &suspect);
        assert!(marked, "an incident marks its attempt suspect");
        assert_eq!(value["job"]["isolation_suspect"], true);
        assert!(!inspect(&database, root.path(), &claim, &bystander).0);
        assert_eq!(
            thala_store::facts::load_claim_facts(&database, &claim)
                .unwrap()
                .unresolved_isolation_incidents
                .len(),
            1
        );

        thala_store::write::resolve_isolation_incident(
            &database,
            &incident,
            "retry",
            "owner retry",
            30,
            0,
        )
        .expect("owner resolves the incident");
        assert!(thala_store::facts::load_claim_facts(&database, &claim)
            .unwrap()
            .unresolved_isolation_incidents
            .is_empty());
        assert!(
            inspect(&database, root.path(), &claim, &suspect).0,
            "resolution lifts the claim block but the attempt stays suspect"
        );
        assert!(!inspect(&database, root.path(), &claim, &bystander).0);
    }
}
