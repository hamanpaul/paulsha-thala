#![cfg(windows)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::server::{self, MonitorConnection, ServeLimits};

const WATCHDOG_POLL_INTERVAL: Duration = Duration::from_millis(5);
const CANCEL_NONE: u8 = 0;
const CANCEL_DEADLINE: u8 = 1;
const CANCEL_SHUTDOWN: u8 = 2;
const MAX_DIAGNOSTIC_LINES: usize = 4096;

static NEXT_CONNECTION_ID: AtomicUsize = AtomicUsize::new(1);
static PIPE_DIAGNOSTICS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

pub(crate) fn connect(endpoint: &str) -> io::Result<PipeStream> {
    connect_until(endpoint, Instant::now() + Duration::from_secs(5))
}

pub(crate) fn connect_until(endpoint: &str, deadline: Instant) -> io::Result<PipeStream> {
    crate::platform::windows_pipe::open_monitor_client_pipe_until(endpoint, deadline)
        .map(|file| PipeStream::client(file, deadline))
}

pub(crate) fn clear_client_deadline(stream: &mut PipeStream) {
    stream.client_deadline = None;
}

/// Return recent server-side Named Pipe diagnostics for a failing integration test.
pub fn diagnostics_snapshot() -> String {
    PIPE_DIAGNOSTICS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .map(|lines| lines.join("\n"))
        .unwrap_or_else(|_| "<monitor pipe diagnostics lock poisoned>".to_owned())
}

fn record_diagnostic(connection: Option<usize>, message: impl AsRef<str>) {
    let prefix = connection.map_or_else(
        || "[monitor named-pipe listener]".to_owned(),
        |id| format!("[monitor named-pipe connection={id}]"),
    );
    let line = format!("{prefix} {}", message.as_ref());
    if let Ok(mut lines) = PIPE_DIAGNOSTICS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
    {
        if lines.len() == MAX_DIAGNOSTIC_LINES {
            lines.remove(0);
        }
        lines.push(line);
    }
}

fn format_error_code(code: Option<i32>) -> String {
    code.map_or_else(|| "none".to_owned(), |code| code.to_string())
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    _core_uid: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
) -> io::Result<()> {
    serve_with_pipe_ops(
        endpoint,
        state_db,
        state_dir,
        runtime_root,
        _core_uid,
        stop,
        limits,
        crate::platform::windows_pipe::create_server_pipe_instance,
        crate::platform::windows_pipe::connect_named_pipe,
    )
}

#[allow(clippy::too_many_arguments)]
fn serve_with_pipe_ops(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    _core_uid: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
    mut create_pipe: impl FnMut(&str, bool) -> io::Result<std::os::windows::io::OwnedHandle>,
    mut connect_pipe: impl FnMut(&std::os::windows::io::OwnedHandle) -> io::Result<()>,
) -> io::Result<()> {
    let mut first_instance = true;
    let active_connections = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        reap_finished_workers(&mut workers);
        let pipe = match create_pipe(endpoint, first_instance) {
            Ok(pipe) => pipe,
            Err(error) => {
                record_diagnostic(
                    None,
                    format!(
                        "create_pipe error_code={} error={error}",
                        format_error_code(error.raw_os_error())
                    ),
                );
                break Err(error);
            }
        };
        first_instance = false;
        match wait_for_pipe_connection(&pipe, &stop, |pipe| connect_pipe(pipe)) {
            Ok(true) if stop.load(Ordering::Acquire) => break Ok(()),
            Ok(true) => {
                let connection_id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
                record_diagnostic(Some(connection_id), "accept");
                let connection =
                    PipeStream::server(File::from(pipe), Arc::clone(&stop), connection_id);
                if let Some(worker) = server::spawn_connection(
                    connection,
                    state_db.to_owned(),
                    state_dir.to_owned(),
                    runtime_root.to_owned(),
                    Arc::clone(&stop),
                    Arc::clone(&active_connections),
                    limits,
                ) {
                    workers.push(worker);
                }
            }
            Ok(false) if stop.load(Ordering::Acquire) => break Ok(()),
            Ok(false) => continue,
            Err(error) => {
                record_diagnostic(
                    None,
                    format!(
                        "accept error_code={} error={error}",
                        format_error_code(error.raw_os_error())
                    ),
                );
                break Err(error);
            }
        }
    };
    stop.store(true, Ordering::Release);
    for worker in workers {
        let _ = worker.join();
    }
    result
}

fn wait_for_pipe_connection(
    pipe: &std::os::windows::io::OwnedHandle,
    stop: &Arc<AtomicBool>,
    connect: impl FnOnce(&std::os::windows::io::OwnedHandle) -> io::Result<()>,
) -> io::Result<bool> {
    if stop.load(Ordering::Acquire) {
        return Ok(false);
    }
    match run_sync_io_with_watchdog(None, Some(Arc::clone(stop)), None, "accept", || {
        connect(pipe)
    }) {
        Ok(()) => Ok(true),
        Err(_) if stop.load(Ordering::Acquire) => Ok(false),
        Err(error) if crate::platform::windows_pipe::is_client_disconnected(&error) => {
            record_diagnostic(
                None,
                format!(
                    "discarded_pipe_instance reason=client_disconnected error_code={}",
                    format_error_code(error.raw_os_error())
                ),
            );
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn reap_finished_workers(workers: &mut Vec<thread::JoinHandle<()>>) {
    let mut index = 0;
    while index < workers.len() {
        if workers[index].is_finished() {
            let worker = workers.swap_remove(index);
            let _ = worker.join();
        } else {
            index += 1;
        }
    }
}

#[derive(Clone, Copy)]
enum PipeEnd {
    Client,
    Server,
}

pub(crate) struct PipeStream {
    file: File,
    end: PipeEnd,
    stop: Option<Arc<AtomicBool>>,
    connection_id: Option<usize>,
    client_deadline: Option<Instant>,
    read_deadline: Option<Instant>,
    write_deadline: Option<Instant>,
}

impl PipeStream {
    fn client(file: File, deadline: Instant) -> Self {
        Self {
            file,
            end: PipeEnd::Client,
            stop: None,
            connection_id: None,
            client_deadline: Some(deadline),
            read_deadline: None,
            write_deadline: None,
        }
    }

    fn server(file: File, stop: Arc<AtomicBool>, connection_id: usize) -> Self {
        Self {
            file,
            end: PipeEnd::Server,
            stop: Some(stop),
            connection_id: Some(connection_id),
            client_deadline: None,
            read_deadline: None,
            write_deadline: None,
        }
    }
}

impl Read for PipeStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let (deadline, stop) = match self.end {
            PipeEnd::Client => (self.client_deadline, None),
            PipeEnd::Server => (self.read_deadline, self.stop.clone()),
        };
        let connection_id = self.connection_id;
        let result = run_sync_io_with_watchdog(deadline, stop, connection_id, "read", || {
            self.file.read(buffer)
        });
        if let Ok(bytes) = &result {
            if matches!(self.end, PipeEnd::Server) {
                record_diagnostic(self.connection_id, format!("read bytes={bytes}"));
            }
        }
        match self.end {
            PipeEnd::Client => normalize_monitor_client_read(result),
            PipeEnd::Server => normalize_pipe_io(result),
        }
    }
}

impl Write for PipeStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let (deadline, stop) = match self.end {
            PipeEnd::Client => (self.client_deadline, None),
            PipeEnd::Server => (self.write_deadline, self.stop.clone()),
        };
        let connection_id = self.connection_id;
        let result = normalize_pipe_write(
            run_sync_io_with_watchdog(deadline, stop, connection_id, "write", || {
                self.file.write(buffer)
            }),
            !buffer.is_empty(),
        );
        if let Ok(bytes) = &result {
            if matches!(self.end, PipeEnd::Server) {
                record_diagnostic(self.connection_id, format!("write bytes={bytes}"));
            }
        }
        match self.end {
            PipeEnd::Client => normalize_monitor_client_write(result),
            PipeEnd::Server => normalize_pipe_io(result),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let (deadline, stop) = match self.end {
            PipeEnd::Client => (self.client_deadline, None),
            PipeEnd::Server => (self.write_deadline, self.stop.clone()),
        };
        let connection_id = self.connection_id;
        let result =
            run_sync_io_with_watchdog(deadline, stop, connection_id, "flush", || self.file.flush());
        match self.end {
            PipeEnd::Client => result.map_err(normalize_monitor_client_write_error),
            PipeEnd::Server => result.map_err(normalize_pipe_error),
        }
    }
}

fn normalize_monitor_client_read(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) if is_pipe_no_data(&error) => Err(broken_pipe()),
        Err(error) if is_pipe_peer_closed(&error) => Ok(0),
        result => result,
    }
}

fn normalize_monitor_client_write(result: io::Result<usize>) -> io::Result<usize> {
    result.map_err(normalize_monitor_client_write_error)
}

fn normalize_monitor_client_write_error(error: io::Error) -> io::Error {
    if is_pipe_no_data(&error) || is_pipe_peer_closed(&error) {
        broken_pipe()
    } else {
        error
    }
}

fn normalize_pipe_io(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) => Err(normalize_pipe_error(error)),
        result => result,
    }
}

fn normalize_pipe_error(error: io::Error) -> io::Error {
    if !is_pipe_no_data(&error) {
        return error;
    }
    broken_pipe()
}

fn normalize_pipe_write(result: io::Result<usize>, nonempty: bool) -> io::Result<usize> {
    match result {
        Ok(0) if nonempty => Err(io::Error::from(io::ErrorKind::WriteZero)),
        result => result,
    }
}

fn is_pipe_no_data(error: &io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_NO_DATA as i32)
}

fn is_pipe_peer_closed(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        code == windows_sys::Win32::Foundation::ERROR_BROKEN_PIPE as i32
            || code == windows_sys::Win32::Foundation::ERROR_PIPE_NOT_CONNECTED as i32
    })
}

fn broken_pipe() -> io::Error {
    io::Error::from(io::ErrorKind::BrokenPipe)
}

fn run_sync_io_with_watchdog<T>(
    deadline: Option<Instant>,
    stop: Option<Arc<AtomicBool>>,
    connection_id: Option<usize>,
    operation_name: &'static str,
    operation: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    if stop
        .as_ref()
        .is_some_and(|stop| stop.load(Ordering::Acquire))
    {
        record_diagnostic(
            connection_id,
            format!("cancel operation={operation_name} reason=shutdown error_code=none"),
        );
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "monitor pipe shutdown",
        ));
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        record_diagnostic(
            connection_id,
            format!("cancel operation={operation_name} reason=deadline error_code=None"),
        );
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "monitor pipe I/O deadline",
        ));
    }
    if deadline.is_none() && stop.is_none() {
        return operation();
    }

    let thread_handle = crate::platform::windows_pipe::duplicate_current_thread_for_cancellation()?;
    let cancellation = Arc::new(AtomicU8::new(CANCEL_NONE));
    let watcher_cancellation = Arc::clone(&cancellation);
    let watcher_stop = stop.clone();
    let (finished_tx, finished_rx) = mpsc::channel();
    let watcher = thread::Builder::new()
        .name("thala-monitor-pipe-watchdog".to_owned())
        .spawn(move || loop {
            let reason = if watcher_stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Acquire))
            {
                Some((CANCEL_SHUTDOWN, "shutdown"))
            } else if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                Some((CANCEL_DEADLINE, "deadline"))
            } else {
                None
            };
            if let Some((reason, label)) = reason {
                watcher_cancellation.store(reason, Ordering::Release);
                record_diagnostic(
                    connection_id,
                    format!("cancel operation={operation_name} reason={label}"),
                );
                let mut cancel_error_reported = false;
                loop {
                    match crate::platform::windows_pipe::cancel_synchronous_io(&thread_handle) {
                        Ok(true) => return,
                        Ok(false) => match finished_rx.recv_timeout(WATCHDOG_POLL_INTERVAL) {
                            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        },
                        Err(error) => {
                            if !cancel_error_reported {
                                record_diagnostic(
                                    connection_id,
                                    format!(
                                        "cancel_api_error operation={operation_name} error_code={} error={error}",
                                        format_error_code(error.raw_os_error())
                                    ),
                                );
                                cancel_error_reported = true;
                            }
                            match finished_rx.recv_timeout(WATCHDOG_POLL_INTERVAL) {
                                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                            }
                        }
                    }
                }
            }
            let wait = deadline
                .map(|deadline| {
                    WATCHDOG_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now()))
                })
                .unwrap_or(WATCHDOG_POLL_INTERVAL);
            match finished_rx.recv_timeout(wait) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        })?;

    let result = operation();
    let _ = finished_tx.send(());
    let _ = watcher.join();

    let reason = cancellation.load(Ordering::Acquire);
    if reason != CANCEL_NONE {
        record_diagnostic(
            connection_id,
            format!(
                "cancel_complete operation={operation_name} reason={} error_code={}",
                if reason == CANCEL_DEADLINE {
                    "deadline"
                } else {
                    "shutdown"
                },
                format_error_code(result.as_ref().err().and_then(io::Error::raw_os_error))
            ),
        );
        return Err(cancellation_error(reason, operation_name));
    }
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        record_diagnostic(
            connection_id,
            format!("cancel operation={operation_name} reason=deadline error_code=None"),
        );
        return Err(cancellation_error(CANCEL_DEADLINE, operation_name));
    }
    match result {
        Err(error) if crate::platform::windows_pipe::is_synchronous_io_cancelled(&error) => {
            let reason = if stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Acquire))
            {
                CANCEL_SHUTDOWN
            } else if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                CANCEL_DEADLINE
            } else {
                CANCEL_SHUTDOWN
            };
            record_diagnostic(
                connection_id,
                format!(
                    "cancel operation={operation_name} reason={} error_code={}",
                    if reason == CANCEL_DEADLINE {
                        "deadline"
                    } else {
                        "shutdown"
                    },
                    format_error_code(error.raw_os_error())
                ),
            );
            Err(cancellation_error(reason, operation_name))
        }
        Err(error) => {
            record_diagnostic(
                connection_id,
                format!(
                    "io_error operation={operation_name} error_code={} error={error}",
                    format_error_code(error.raw_os_error())
                ),
            );
            Err(error)
        }
        Ok(value) => Ok(value),
    }
}

fn cancellation_error(reason: u8, operation_name: &str) -> io::Error {
    if reason == CANCEL_DEADLINE {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("monitor pipe {operation_name} deadline"),
        )
    } else {
        io::Error::new(
            io::ErrorKind::Interrupted,
            format!("monitor pipe {operation_name} cancelled by shutdown"),
        )
    }
}

impl MonitorConnection for PipeStream {
    fn peer_is_open(&mut self) -> io::Result<bool> {
        crate::platform::windows_pipe::named_pipe_client_connected(&self.file)
    }

    fn set_read_deadline(&mut self, deadline: Instant) {
        self.read_deadline = Some(deadline);
    }

    fn set_write_deadline(&mut self, deadline: Instant) {
        self.write_deadline = Some(deadline);
    }
}

#[cfg(test)]
mod tests {
    use super::super::server::ServeLimits;
    use super::{wait_for_pipe_connection, MonitorConnection};
    use std::io::{self, Read};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn endpoint() -> String {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        format!(
            r"\\.\pipe\thala-monitor-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn windows_monitor_listener_drops_preconnected_client_and_accepts_next() {
        let endpoint = endpoint();
        let first = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create first monitor pipe instance");
        let early_client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("connect client before listener calls ConnectNamedPipe");
        drop(early_client);

        let first_stop = Arc::new(AtomicBool::new(false));
        let early = wait_for_pipe_connection(&first, &first_stop, |pipe| {
            crate::platform::windows_pipe::connect_named_pipe(pipe)
        });
        assert!(
            matches!(early, Ok(false)),
            "early disconnect drops only this instance"
        );
        assert!(super::diagnostics_snapshot()
            .contains("discarded_pipe_instance reason=client_disconnected error_code=232"));
        drop(first);

        let second = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, false)
            .expect("listener creates the next pipe instance");
        let client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("later monitor client still connects");
        let second_stop = Arc::new(AtomicBool::new(false));
        let connected = wait_for_pipe_connection(&second, &second_stop, |pipe| {
            crate::platform::windows_pipe::connect_named_pipe(pipe)
        });
        assert!(
            matches!(connected, Ok(true)),
            "next instance accepts a client"
        );
        drop(client);
    }

    #[test]
    fn windows_monitor_client_retries_pipe_busy_within_five_seconds() {
        let endpoint = endpoint();
        let first = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create pipe instance");
        let first_client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("occupy only current pipe instance");

        let (busy_tx, busy_rx) = mpsc::channel();
        let (second_tx, second_rx) = mpsc::channel();
        let creator_endpoint = endpoint.clone();
        let creator = thread::spawn(move || -> io::Result<()> {
            busy_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("client reached the PIPE_BUSY retry path");
            let second = crate::platform::windows_pipe::create_server_pipe_instance(
                &creator_endpoint,
                false,
            )?;
            second_tx
                .send(second)
                .map_err(|_| io::Error::other("pipe instance receiver closed"))
        });

        let started = std::time::Instant::now();
        let second_client =
            crate::platform::windows_pipe::open_monitor_client_pipe_until_with_busy_hook(
                &endpoint,
                std::time::Instant::now() + Duration::from_secs(5),
                || busy_tx.send(()).expect("notify creator after PIPE_BUSY"),
            )
            .expect("busy monitor client retries after another instance becomes available");
        let second = second_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("second server instance is ready");
        creator
            .join()
            .expect("pipe instance creator must not panic")
            .expect("create second pipe instance");
        assert!(started.elapsed() < Duration::from_secs(5));
        drop((first, first_client, second, second_client));
    }

    #[test]
    fn windows_monitor_open_client_pipe_remains_blocking() {
        use windows_sys::Win32::System::Pipes::PIPE_NOWAIT;

        let endpoint = endpoint();
        let server = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create blocking-mode assertion pipe");
        let client = crate::platform::windows_pipe::open_monitor_client_pipe_until(
            &endpoint,
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .expect("open monitor client pipe");

        let modes = [
            (
                "server",
                crate::platform::windows_pipe::named_pipe_mode(&server)
                    .expect("query server Named Pipe mode"),
            ),
            (
                "client",
                crate::platform::windows_pipe::named_pipe_mode(&client)
                    .expect("query client Named Pipe mode"),
            ),
        ];
        for (side, mode) in modes {
            assert_eq!(
                mode & PIPE_NOWAIT,
                0,
                "monitor {side} handles must keep blocking I/O mode"
            );
        }
        drop((client, server));
    }

    #[test]
    fn windows_monitor_blocking_read_is_cancelled_at_its_deadline() {
        const CANCEL_MARKER: &str = "cancel_complete operation=read reason=deadline error_code=995";
        // A loaded runner can stall this thread longer than a short window between arming the
        // deadline and entering the read. Such an attempt returns at the entry check without ever
        // reaching CancelSynchronousIo, so it is repeated with a fresh deadline. The window is the
        // only tolerance; the expectations (TimedOut, bounded latency, a cancel reported with
        // ERROR_OPERATION_ABORTED) are unchanged.
        const DEADLINE_WINDOW: Duration = Duration::from_millis(250);
        const ATTEMPTS: usize = 4;

        let endpoint = endpoint();
        let server = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create deadline-cancellation pipe");
        let client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("connect deadline-cancellation client");
        crate::platform::windows_pipe::connect_named_pipe(&server)
            .expect("accept deadline-cancellation client");
        let stop = Arc::new(AtomicBool::new(false));
        let mut stream = super::PipeStream::server(std::fs::File::from(server), stop, 9001);

        let mut cancelled = false;
        for _ in 0..ATTEMPTS {
            let deadline = std::time::Instant::now() + DEADLINE_WINDOW;
            stream.set_read_deadline(deadline);
            if std::time::Instant::now() >= deadline {
                continue;
            }
            let markers_before = super::diagnostics_snapshot().matches(CANCEL_MARKER).count();

            let started = std::time::Instant::now();
            let error = stream
                .read(&mut [0_u8; 1])
                .expect_err("an idle blocking read must be cancelled at its deadline");
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert!(started.elapsed() < Duration::from_secs(2));
            if super::diagnostics_snapshot().matches(CANCEL_MARKER).count() > markers_before {
                cancelled = true;
                break;
            }
        }
        assert!(
            cancelled,
            "diagnostics must report ERROR_OPERATION_ABORTED after cancellation \
             (no attempt reached CancelSynchronousIo in {ATTEMPTS} tries)"
        );
        drop(client);
    }

    #[test]
    fn windows_monitor_client_maps_pipe_disconnects_to_eof_or_broken_pipe() {
        use windows_sys::Win32::Foundation::{
            ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
        };

        assert_eq!(
            super::normalize_monitor_client_read(Err(io::Error::from_raw_os_error(
                ERROR_NO_DATA as i32,
            )))
            .expect_err("ERROR_NO_DATA closes a blocking monitor pipe")
            .kind(),
            io::ErrorKind::BrokenPipe
        );
        for code in [ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED] {
            assert_eq!(
                super::normalize_monitor_client_read(Err(io::Error::from_raw_os_error(
                    code as i32,
                )))
                .expect("a disconnected client pipe is EOF"),
                0
            );
        }
        assert_eq!(
            super::normalize_monitor_client_write(Err(io::Error::from_raw_os_error(
                ERROR_NO_DATA as i32,
            )))
            .expect_err("ERROR_NO_DATA closes a blocking monitor pipe")
            .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn windows_monitor_nonempty_zero_byte_write_is_write_zero() {
        assert_eq!(
            super::normalize_pipe_write(Ok(0), true)
                .expect_err("zero-byte blocking write is a write-zero error")
                .kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(
            super::normalize_pipe_write(Ok(0), false)
                .expect("empty writes preserve the standard zero-byte result"),
            0
        );
    }

    #[test]
    fn windows_monitor_closed_no_data_is_a_disconnect() {
        let endpoint = endpoint();
        let server = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create disconnect classification pipe");
        let _client = crate::platform::windows_pipe::open_monitor_client_pipe_until(
            &endpoint,
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .expect("open monitor client for disconnect classification");
        crate::platform::windows_pipe::connect_named_pipe(&server)
            .expect("complete monitor pipe connection");
        drop(server);

        assert_eq!(
            super::normalize_pipe_error(io::Error::from_raw_os_error(
                windows_sys::Win32::Foundation::ERROR_NO_DATA as i32,
            ))
            .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    fn windows_monitor_listener_pipe_failure_reaps_workers(fail_on_create: bool) {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::sync::{mpsc, Mutex};

        let root = tempfile::tempdir().expect("create listener failure state root");
        let database = root.path().join("state.sqlite");
        thala_store::connection::open_path(&database).expect("create monitor state database");
        let state_dir = root.path().join("state");
        let runtime_root = root.path().join("runtime");
        std::fs::create_dir_all(&state_dir).expect("create monitor state directory");
        std::fs::create_dir_all(&runtime_root).expect("create monitor runtime directory");
        let endpoint = endpoint();
        let stop = Arc::new(AtomicBool::new(false));
        let (failure_started_tx, failure_started_rx) = mpsc::channel();
        let (first_pipe_tx, first_pipe_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let failure_gate = Arc::new((Mutex::new(release_rx), failure_started_tx));

        type CreatePipe =
            Box<dyn FnMut(&str, bool) -> io::Result<std::os::windows::io::OwnedHandle> + Send>;
        type ConnectPipe =
            Box<dyn FnMut(&std::os::windows::io::OwnedHandle) -> io::Result<()> + Send>;
        let create_pipe: CreatePipe = if fail_on_create {
            let failure_gate = Arc::clone(&failure_gate);
            let first_pipe_tx = first_pipe_tx.clone();
            let mut create_calls = 0;
            Box::new(move |name, first| {
                if create_calls == 1 {
                    failure_gate
                        .1
                        .send(())
                        .map_err(|_| io::Error::other("test receiver closed"))?;
                    failure_gate
                        .0
                        .lock()
                        .map_err(|_| io::Error::other("test release gate poisoned"))?
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "test release timeout")
                        })?;
                    return Err(io::Error::other("injected next-pipe creation failure"));
                }
                create_calls += 1;
                let pipe = crate::platform::windows_pipe::create_server_pipe_instance(name, first)?;
                if create_calls == 1 {
                    first_pipe_tx
                        .send(())
                        .map_err(|_| io::Error::other("first pipe receiver closed"))?;
                }
                Ok(pipe)
            })
        } else {
            Box::new(move |name, first| {
                let pipe = crate::platform::windows_pipe::create_server_pipe_instance(name, first)?;
                if first {
                    first_pipe_tx
                        .send(())
                        .map_err(|_| io::Error::other("first pipe receiver closed"))?;
                }
                Ok(pipe)
            })
        };
        let connect_pipe: ConnectPipe = if fail_on_create {
            Box::new(crate::platform::windows_pipe::connect_named_pipe)
        } else {
            let failure_gate = Arc::clone(&failure_gate);
            let mut connect_calls = 0;
            Box::new(move |pipe| {
                if connect_calls == 1 {
                    failure_gate
                        .1
                        .send(())
                        .map_err(|_| io::Error::other("test receiver closed"))?;
                    failure_gate
                        .0
                        .lock()
                        .map_err(|_| io::Error::other("test release gate poisoned"))?
                        .recv_timeout(Duration::from_secs(5))
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::TimedOut, "test release timeout")
                        })?;
                    return Err(io::Error::other("injected accept failure"));
                }
                connect_calls += 1;
                crate::platform::windows_pipe::connect_named_pipe(pipe)
            })
        };

        let (finished_tx, finished_rx) = mpsc::channel();
        let service_endpoint = endpoint.clone();
        let service_database = database.to_string_lossy().into_owned();
        let service_state_dir = state_dir.to_string_lossy().into_owned();
        let service_runtime_root = runtime_root.to_string_lossy().into_owned();
        let service_stop = Arc::clone(&stop);
        let service = thread::spawn(move || {
            let result = super::serve_with_pipe_ops(
                &service_endpoint,
                &service_database,
                &service_state_dir,
                &service_runtime_root,
                None,
                service_stop,
                ServeLimits::default(),
                create_pipe,
                connect_pipe,
            );
            let _ = finished_tx.send(());
            result
        });

        first_pipe_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("listener created the first pipe instance");
        let mut client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("connect active monitor client");
        let request = thala_domain::projection::MonitorRequest {
            protocol: thala_domain::projection::MonitorProtocolVersion(3),
            query: thala_domain::projection::MonitorQuery::Events {
                after: thala_domain::projection::MonitorCursor(0),
                limit: 0,
            },
        };
        serde_json::to_writer(&mut client, &request).expect("write active monitor request");
        client
            .write_all(b"\n")
            .expect("terminate active monitor request");
        {
            let mut reader = BufReader::new(&mut client);
            let mut line = Vec::new();
            reader
                .read_until(b'\n', &mut line)
                .expect("receive active monitor reply");
            assert!(matches!(
                serde_json::from_slice::<thala_domain::projection::MonitorReply>(&line),
                Ok(thala_domain::projection::MonitorReply::Events { .. })
            ));
        }

        failure_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("listener reached the injected next-pipe failure");
        release_tx.send(()).expect("release injected failure");
        finished_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("listener returns after reaping its active worker");
        assert!(matches!(
            service
                .join()
                .expect("monitor listener must not panic"),
            Err(error) if error.kind() == io::ErrorKind::Other
        ));
        let mut byte = [0_u8; 1];
        let closed = match client.read(&mut byte) {
            Ok(0) => true,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => true,
            _ => false,
        };
        assert!(
            closed,
            "the listener failure must close the active connection"
        );
    }

    #[test]
    fn windows_monitor_pipe_creation_failure_stops_and_reaps_workers() {
        windows_monitor_listener_pipe_failure_reaps_workers(true);
    }

    #[test]
    fn windows_monitor_accept_failure_stops_and_reaps_workers() {
        windows_monitor_listener_pipe_failure_reaps_workers(false);
    }
}
