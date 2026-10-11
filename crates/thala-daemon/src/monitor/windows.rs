#![cfg(windows)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::server::{self, MonitorConnection};

pub(crate) fn connect(endpoint: &str) -> io::Result<PipeStream> {
    crate::platform::windows_pipe::open_client_pipe(endpoint).map(PipeStream)
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut first_instance = true;
    let active_connections = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    while !stop.load(Ordering::Acquire) {
        reap_finished_workers(&mut workers);
        let pipe =
            crate::platform::windows_pipe::create_server_pipe_instance(endpoint, first_instance)?;
        first_instance = false;
        crate::platform::windows_pipe::set_pipe_nonblocking(&pipe)?;
        match wait_for_pipe_connection(&pipe, &stop) {
            Ok(true) if stop.load(Ordering::Acquire) => break,
            Ok(true) => {
                let connection = PipeStream(File::from(pipe));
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
            Ok(false) if stop.load(Ordering::Acquire) => break,
            Ok(false) => continue,
            Err(error) => {
                stop.store(true, Ordering::Release);
                for worker in workers {
                    let _ = worker.join();
                }
                return Err(error);
            }
        }
    }
    stop.store(true, Ordering::Release);
    for worker in workers {
        let _ = worker.join();
    }
    Ok(())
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

pub(crate) struct PipeStream(File);

impl Read for PipeStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        normalize_pipe_io(self.0.read(buffer))
    }
}

impl Write for PipeStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        normalize_pipe_io(self.0.write(buffer))
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.flush() {
            Err(error) if is_pipe_no_data(&error) => Err(would_block()),
            result => result,
        }
    }
}

fn normalize_pipe_io(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) if is_pipe_no_data(&error) => Err(would_block()),
        result => result,
    }
}

fn is_pipe_no_data(error: &io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_NO_DATA as i32)
}

fn would_block() -> io::Error {
    io::Error::from(io::ErrorKind::WouldBlock)
}

impl MonitorConnection for PipeStream {
    fn peer_is_open(&mut self) -> io::Result<bool> {
        crate::platform::windows_pipe::named_pipe_client_connected(&self.0)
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
        let second_client = crate::platform::windows_pipe::open_client_pipe(&endpoint)
            .expect("busy client retries after another instance becomes available");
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
}
