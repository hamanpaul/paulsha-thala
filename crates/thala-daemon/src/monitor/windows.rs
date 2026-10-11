#![cfg(windows)]

use std::fs::File;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::server::{self, MonitorConnection};

pub(crate) fn connect(endpoint: &str) -> io::Result<File> {
    crate::platform::windows_pipe::open_client_pipe(endpoint)
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut first_instance = true;
    while !stop.load(Ordering::SeqCst) {
        let pipe =
            crate::platform::windows_pipe::create_server_pipe_instance(endpoint, first_instance)?;
        first_instance = false;
        match crate::platform::windows_pipe::connect_named_pipe(&pipe) {
            Ok(()) if stop.load(Ordering::SeqCst) => break,
            Ok(()) => server::spawn_connection(
                File::from(pipe),
                state_db.to_owned(),
                state_dir.to_owned(),
                runtime_root.to_owned(),
                Arc::clone(&stop),
            ),
            Err(_error) if stop.load(Ordering::SeqCst) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

impl MonitorConnection for File {
    fn peer_is_open(&mut self) -> io::Result<bool> {
        crate::platform::windows_pipe::named_pipe_client_connected(self)
    }
}
