#![cfg(windows)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::server::{self, MonitorConnection};

pub(crate) fn connect(endpoint: &str) -> io::Result<PipeStream> {
    connect_until(endpoint, Instant::now() + Duration::from_secs(5))
}

pub(crate) fn connect_until(endpoint: &str, deadline: Instant) -> io::Result<PipeStream> {
    crate::platform::windows_pipe::open_monitor_client_pipe_until(endpoint, deadline)
        .map(PipeStream::client)
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    serve_with_pipe_ops(
        endpoint,
        state_db,
        state_dir,
        runtime_root,
        stop,
        crate::platform::windows_pipe::create_server_pipe_instance,
        crate::platform::windows_pipe::set_pipe_nonblocking,
    )
}

fn serve_with_pipe_ops(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
    mut create_pipe: impl FnMut(&str, bool) -> io::Result<std::os::windows::io::OwnedHandle>,
    mut set_nonblocking: impl FnMut(&std::os::windows::io::OwnedHandle) -> io::Result<()>,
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
            Err(error) => break Err(error),
        };
        first_instance = false;
        if let Err(error) = set_nonblocking(&pipe) {
            break Err(error);
        }
        match wait_for_pipe_connection(&pipe, &stop) {
            Ok(true) if stop.load(Ordering::Acquire) => break Ok(()),
            Ok(true) => {
                let connection = PipeStream::server(File::from(pipe));
                if let Some(worker) = server::spawn_connection(
                    connection,
                    state_db.to_owned(),
                    state_dir.to_owned(),
                    runtime_root.to_owned(),
                    Arc::clone(&stop),
                    Arc::clone(&active_connections),
                ) {
                    workers.push(worker);
                }
            }
            Ok(false) if stop.load(Ordering::Acquire) => break Ok(()),
            Ok(false) => continue,
            Err(error) => break Err(error),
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
    stop: &AtomicBool,
) -> io::Result<bool> {
    while !stop.load(Ordering::Acquire) {
        match crate::platform::windows_pipe::connect_named_pipe(pipe) {
            Ok(()) => return Ok(true),
            Err(error) if crate::platform::windows_pipe::is_pipe_listening(&error) => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) if crate::platform::windows_pipe::is_client_disconnected(&error) => {
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(false)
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
}

impl PipeStream {
    fn client(file: File) -> Self {
        Self {
            file,
            end: PipeEnd::Client,
        }
    }

    fn server(file: File) -> Self {
        Self {
            file,
            end: PipeEnd::Server,
        }
    }
}

impl Read for PipeStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let result = self.file.read(buffer);
        match self.end {
            PipeEnd::Client => normalize_monitor_client_read(result),
            PipeEnd::Server => normalize_pipe_io(&self.file, result),
        }
    }
}

impl Write for PipeStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let result = normalize_pipe_write(self.file.write(buffer), !buffer.is_empty());
        match self.end {
            PipeEnd::Client => normalize_monitor_client_write(result),
            PipeEnd::Server => normalize_pipe_io(&self.file, result),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.file.flush();
        match self.end {
            PipeEnd::Client => result.map_err(normalize_monitor_client_write_error),
            PipeEnd::Server => match result {
                Err(error) if is_pipe_no_data(&error) => {
                    Err(normalize_pipe_error(&self.file, error))
                }
                result => result,
            },
        }
    }
}

fn normalize_monitor_client_read(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) if is_pipe_no_data(&error) => Err(would_block()),
        Err(error) if is_pipe_peer_closed(&error) => Ok(0),
        result => result,
    }
}

fn normalize_monitor_client_write(result: io::Result<usize>) -> io::Result<usize> {
    result.map_err(normalize_monitor_client_write_error)
}

fn normalize_monitor_client_write_error(error: io::Error) -> io::Error {
    if is_pipe_no_data(&error) {
        would_block()
    } else if is_pipe_peer_closed(&error) {
        broken_pipe()
    } else {
        error
    }
}

fn normalize_pipe_io(file: &File, result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) => Err(normalize_pipe_error(file, error)),
        result => result,
    }
}

fn normalize_pipe_error(file: &File, error: io::Error) -> io::Error {
    if !is_pipe_no_data(&error) {
        return error;
    }
    match crate::platform::windows_pipe::named_pipe_client_connected(file) {
        Ok(true) => would_block(),
        Ok(false) => broken_pipe(),
        Err(status) if crate::platform::windows_pipe::is_client_disconnected(&status) => {
            broken_pipe()
        }
        Err(status) => status,
    }
}

fn normalize_pipe_write(result: io::Result<usize>, nonempty: bool) -> io::Result<usize> {
    match result {
        Ok(0) if nonempty => Err(would_block()),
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

fn would_block() -> io::Error {
    io::Error::from(io::ErrorKind::WouldBlock)
}

fn broken_pipe() -> io::Error {
    io::Error::from(io::ErrorKind::BrokenPipe)
}

impl MonitorConnection for PipeStream {
    fn peer_is_open(&mut self) -> io::Result<bool> {
        crate::platform::windows_pipe::named_pipe_client_connected(&self.file)
    }
}

#[cfg(test)]
mod tests {
    use super::wait_for_pipe_connection;
    use std::io;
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

    fn stop_after(stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            for _ in 0..200 {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
            stop.store(true, Ordering::Release);
        })
    }

    #[test]
    fn windows_monitor_listener_drops_preconnected_client_and_accepts_next() {
        let endpoint = endpoint();
        let first = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, true)
            .expect("create first monitor pipe instance");
        crate::platform::windows_pipe::set_pipe_nonblocking(&first)
            .expect("make first monitor pipe pollable");
        let early_client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("connect client before listener calls ConnectNamedPipe");
        drop(early_client);

        let first_stop = Arc::new(AtomicBool::new(false));
        let first_deadline = stop_after(Arc::clone(&first_stop));
        let early = wait_for_pipe_connection(&first, &first_stop);
        first_stop.store(true, Ordering::Release);
        first_deadline.join().expect("first timeout thread exits");
        assert!(
            matches!(early, Ok(false)),
            "early disconnect drops only this instance"
        );
        drop(first);

        let second = crate::platform::windows_pipe::create_server_pipe_instance(&endpoint, false)
            .expect("listener creates the next pipe instance");
        crate::platform::windows_pipe::set_pipe_nonblocking(&second)
            .expect("make second monitor pipe pollable");
        let client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("later monitor client still connects");
        let second_stop = Arc::new(AtomicBool::new(false));
        let second_deadline = stop_after(Arc::clone(&second_stop));
        let connected = wait_for_pipe_connection(&second, &second_stop);
        second_stop.store(true, Ordering::Release);
        second_deadline.join().expect("second timeout thread exits");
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
        crate::platform::windows_pipe::set_pipe_nonblocking(&first).expect("make pipe pollable");
        let first_client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("occupy only current pipe instance");

        let (second_tx, second_rx) = mpsc::channel();
        let creator_endpoint = endpoint.clone();
        let creator = thread::spawn(move || -> io::Result<()> {
            thread::sleep(Duration::from_millis(100));
            let second = crate::platform::windows_pipe::create_server_pipe_instance(
                &creator_endpoint,
                false,
            )?;
            crate::platform::windows_pipe::set_pipe_nonblocking(&second)?;
            second_tx
                .send(second)
                .map_err(|_| io::Error::other("pipe instance receiver closed"))
        });

        let started = std::time::Instant::now();
        let second_client = crate::platform::windows_pipe::open_monitor_client_pipe_until(
            &endpoint,
            std::time::Instant::now() + Duration::from_secs(5),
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
    fn windows_monitor_client_treats_no_data_as_retryable_and_disconnect_as_eof() {
        use windows_sys::Win32::Foundation::{
            ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
        };

        assert_eq!(
            super::normalize_monitor_client_read(Err(io::Error::from_raw_os_error(
                ERROR_NO_DATA as i32,
            )))
            .expect_err("an empty nonblocking client pipe must be retried")
            .kind(),
            io::ErrorKind::WouldBlock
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
            .expect_err("a full nonblocking client pipe must be retried")
            .kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn windows_monitor_nonempty_zero_byte_write_is_retryable() {
        assert_eq!(
            super::normalize_pipe_write(Ok(0), true)
                .expect_err("a full nonblocking pipe must be retried")
                .kind(),
            io::ErrorKind::WouldBlock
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
        crate::platform::windows_pipe::set_pipe_nonblocking(&server)
            .expect("make disconnect classification server pollable");
        let client = crate::platform::windows_pipe::open_monitor_client_pipe_until(
            &endpoint,
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .expect("open monitor client for disconnect classification");
        crate::platform::windows_pipe::connect_named_pipe(&server)
            .expect("complete monitor pipe connection");
        drop(server);

        assert_eq!(
            super::normalize_pipe_error(
                &client,
                io::Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_NO_DATA as i32),
            )
            .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    /// Connect the active client once the listener has created its first pipe instance.
    ///
    /// Until the listener thread runs `CreateNamedPipeW`, `CreateFileW` fails with
    /// `ERROR_FILE_NOT_FOUND`; only that error is retried, within a bounded deadline.
    fn connect_active_client(endpoint: &str) -> io::Result<std::fs::File> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match crate::platform::windows_pipe::open_client_pipe(endpoint) {
                Err(error)
                    if error.raw_os_error()
                        == Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32)
                        && std::time::Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                result => return result,
            }
        }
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
        let (release_tx, release_rx) = mpsc::channel();
        let failure_gate = Arc::new((Mutex::new(release_rx), failure_started_tx));

        type CreatePipe =
            Box<dyn FnMut(&str, bool) -> io::Result<std::os::windows::io::OwnedHandle> + Send>;
        type SetPipeMode =
            Box<dyn FnMut(&std::os::windows::io::OwnedHandle) -> io::Result<()> + Send>;
        let create_pipe: CreatePipe = if fail_on_create {
            let failure_gate = Arc::clone(&failure_gate);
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
                crate::platform::windows_pipe::create_server_pipe_instance(name, first)
            })
        } else {
            Box::new(|name, first| {
                crate::platform::windows_pipe::create_server_pipe_instance(name, first)
            })
        };
        let set_nonblocking: SetPipeMode = if fail_on_create {
            Box::new(crate::platform::windows_pipe::set_pipe_nonblocking)
        } else {
            let failure_gate = Arc::clone(&failure_gate);
            let mut nonblocking_calls = 0;
            Box::new(move |pipe| {
                if nonblocking_calls == 1 {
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
                    return Err(io::Error::other("injected pipe mode failure"));
                }
                nonblocking_calls += 1;
                crate::platform::windows_pipe::set_pipe_nonblocking(pipe)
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
                service_stop,
                create_pipe,
                set_nonblocking,
            );
            let _ = finished_tx.send(());
            result
        });

        let mut client = connect_active_client(&endpoint).expect("connect active monitor client");
        let request = thala_domain::projection::MonitorRequest {
            protocol: thala_domain::projection::MonitorProtocolVersion(1),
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
    fn windows_monitor_pipe_mode_failure_stops_and_reaps_workers() {
        windows_monitor_listener_pipe_failure_reaps_workers(false);
    }
}
