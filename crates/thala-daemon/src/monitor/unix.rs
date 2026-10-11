#![cfg(unix)]

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::server::{self, MonitorConnection};

pub(crate) fn connect(endpoint: &str) -> io::Result<UnixStream> {
    UnixStream::connect(endpoint)
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let endpoint_path = Path::new(endpoint);
    if let Some(parent) = endpoint_path.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::symlink_metadata(endpoint_path) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(endpoint_path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "monitor endpoint exists and is not a Unix socket",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(endpoint_path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "bind monitor Unix socket {}: {error}",
                endpoint_path.display()
            ),
        )
    })?;
    listener.set_nonblocking(true).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("set monitor Unix socket nonblocking: {error}"),
        )
    })?;
    let result = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                server::spawn_connection(
                    stream,
                    state_db.to_owned(),
                    state_dir.to_owned(),
                    runtime_root.to_owned(),
                    Arc::clone(&stop),
                );
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => break Err(error),
        }
    };
    drop(listener);
    let _ = fs::remove_file(endpoint_path);
    result
}

impl MonitorConnection for UnixStream {
    fn peer_is_open(&mut self) -> io::Result<bool> {
        self.set_read_timeout(Some(Duration::from_millis(20)))?;
        let mut byte = [0_u8; 1];
        match self.read(&mut byte) {
            Ok(0) => Ok(false),
            Ok(_) => Ok(true),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }
}
