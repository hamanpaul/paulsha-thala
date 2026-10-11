#![cfg(unix)]

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::server::{self, MonitorConnection};

pub(crate) fn connect(endpoint: &str) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(endpoint)?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

pub(crate) fn serve(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let endpoint_path = Path::new(endpoint);
    let parent = endpoint_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "monitor Unix socket must have a parent directory",
        )
    })?;
    prepare_endpoint_directory(parent)?;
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
    fs::set_permissions(endpoint_path, fs::Permissions::from_mode(0o600)).map_err(|error| {
        let _ = fs::remove_file(endpoint_path);
        io::Error::new(
            error.kind(),
            format!("set monitor Unix socket mode 0600: {error}"),
        )
    })?;
    listener.set_nonblocking(true).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("set monitor Unix socket nonblocking: {error}"),
        )
    })?;
    let active_connections = Arc::new(AtomicUsize::new(0));
    let mut workers = Vec::new();
    let result = loop {
        reap_finished_workers(&mut workers);
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Err(error) = stream.set_nonblocking(true) {
                    break Err(error);
                }
                if let Some(worker) = server::spawn_connection(
                    stream,
                    state_db.to_owned(),
                    state_dir.to_owned(),
                    runtime_root.to_owned(),
                    Arc::clone(&stop),
                    Arc::clone(&active_connections),
                ) {
                    workers.push(worker);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => break Err(error),
        }
    };
    stop.store(true, Ordering::Release);
    drop(listener);
    let _ = fs::remove_file(endpoint_path);
    for worker in workers {
        let _ = worker.join();
    }
    result
}

fn prepare_endpoint_directory(parent: &Path) -> io::Result<()> {
    match fs::symlink_metadata(parent) {
        Ok(metadata) => validate_endpoint_directory(parent, &metadata)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(parent)?;
            let metadata = fs::symlink_metadata(parent)?;
            validate_endpoint_directory(parent, &metadata)?;
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

fn validate_endpoint_directory(parent: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "monitor endpoint parent must be a real directory",
        ));
    }
    if metadata.uid() != crate::platform::unix::current_uid_gid().0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "monitor endpoint directory owner does not match daemon user",
        ));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "monitor endpoint directory permissions are broader than 0700",
        ));
    }
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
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
