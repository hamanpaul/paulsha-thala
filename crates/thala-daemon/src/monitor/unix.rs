#![cfg(unix)]

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{lchown, DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::server::{self, MonitorConnection, ServeLimits};

#[cfg(target_os = "linux")]
use rustix::event::PollFlags;

// 只在非阻塞作業暫時無法繼續時等候，保留原本的輪詢上限。
// poll 不判定斷線或逾時，喚醒後仍由原本的迴圈檢查。
#[cfg(target_os = "linux")]
fn wait_io(fd: &impl std::os::fd::AsFd, flags: PollFlags, timeout: Duration) {
    use rustix::event::{poll, PollFd, Timespec};
    let duration = Timespec::try_from(timeout).expect("monitor 輪詢間隔不超過 10 ms");
    if poll(&mut [PollFd::new(fd, flags)], Some(&duration)).is_err() {
        thread::sleep(timeout);
    }
}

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
    core_uid: Option<(u32, u32)>,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
) -> io::Result<()> {
    let endpoint_path = Path::new(endpoint);
    let parent = endpoint_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "monitor Unix socket must have a parent directory",
        )
    })?;
    let (daemon_uid, _) = crate::platform::unix::current_uid_gid();
    let expected_uid = expected_endpoint_uid(daemon_uid, core_uid);
    prepare_endpoint_directory(parent, daemon_uid, expected_uid, core_uid)?;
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
    if daemon_uid == 0 {
        if let Some((uid, gid)) = core_uid {
            if let Err(error) = lchown(endpoint_path, Some(uid), Some(gid)) {
                let _ = fs::remove_file(endpoint_path);
                return Err(io::Error::new(
                    error.kind(),
                    format!("set monitor Unix socket owner to Core UID: {error}"),
                ));
            }
        }
    }
    fs::set_permissions(endpoint_path, fs::Permissions::from_mode(0o600)).map_err(|error| {
        let _ = fs::remove_file(endpoint_path);
        io::Error::new(
            error.kind(),
            format!("set monitor Unix socket mode 0600: {error}"),
        )
    })?;
    serve_listener(
        listener,
        endpoint_path,
        state_db,
        state_dir,
        runtime_root,
        stop,
        limits,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn serve_consumer(
    endpoint: &str,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    core_uid: Option<(u32, u32)>,
    consumer_gid: u32,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let endpoint_path = Path::new(endpoint);
    let parent = endpoint_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "consumer endpoint requires a parent directory",
        )
    })?;
    let (daemon_uid, _) = crate::platform::unix::current_uid_gid();
    let expected_uid = expected_endpoint_uid(daemon_uid, core_uid);
    prepare_consumer_directory(parent, Path::new(state_dir), expected_uid, consumer_gid)?;
    match fs::symlink_metadata(endpoint_path) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(endpoint_path)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "consumer endpoint exists and is not a Unix socket",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(endpoint_path)?;
    if let Err(error) = lchown(
        endpoint_path,
        if daemon_uid == 0 {
            Some(expected_uid)
        } else {
            None
        },
        Some(consumer_gid),
    ) {
        let _ = fs::remove_file(endpoint_path);
        return Err(io::Error::new(
            error.kind(),
            format!("set consumer socket group to consumer gid: {error}"),
        ));
    }
    if let Err(error) = fs::set_permissions(endpoint_path, fs::Permissions::from_mode(0o660)) {
        let _ = fs::remove_file(endpoint_path);
        return Err(error);
    }
    serve_listener(
        listener,
        endpoint_path,
        state_db,
        state_dir,
        runtime_root,
        stop,
        ServeLimits::default(),
    )
}

fn prepare_consumer_directory(
    parent: &Path,
    state_dir: &Path,
    expected_uid: u32,
    gid: u32,
) -> io::Result<()> {
    let state = fs::canonicalize(state_dir)?;
    // 尚不存在的父目錄先解析最近的既有祖先，避免在 state_dir 中建立目錄。
    let mut ancestor = parent;
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "consumer endpoint has no existing ancestor",
            )
        })?;
    }
    if fs::canonicalize(ancestor)?.starts_with(&state) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "consumer endpoint directory resolves inside state_dir",
        ));
    }
    match fs::symlink_metadata(parent) {
        Ok(metadata) => validate_consumer_directory(&metadata, expected_uid, gid),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut missing = Vec::new();
            let mut directory = parent;
            while directory != ancestor {
                missing.push(directory);
                directory = directory.parent().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "consumer endpoint has no existing ancestor",
                    )
                })?;
            }
            for directory in missing.into_iter().rev() {
                fs::DirBuilder::new().mode(0o750).create(directory)?;
                lchown(
                    directory,
                    if crate::platform::unix::current_uid_gid().0 == 0 {
                        Some(expected_uid)
                    } else {
                        None
                    },
                    Some(gid),
                )
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("set consumer directory group to consumer gid: {error}"),
                    )
                })?;
                fs::set_permissions(directory, fs::Permissions::from_mode(0o750))?;
                validate_consumer_directory(&fs::symlink_metadata(directory)?, expected_uid, gid)?;
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn validate_consumer_directory(metadata: &fs::Metadata, uid: u32, gid: u32) -> io::Result<()> {
    if !metadata.file_type().is_dir()
        || metadata.uid() != uid
        || metadata.gid() != gid
        || metadata.mode() & 0o7027 != 0
    {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "consumer endpoint directory must be a real directory owned by the expected uid and consumer gid with permissions no broader than 0750"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn serve_listener(
    listener: UnixListener,
    endpoint_path: &Path,
    state_db: &str,
    state_dir: &str,
    runtime_root: &str,
    stop: Arc<AtomicBool>,
    limits: ServeLimits,
) -> io::Result<()> {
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
                    limits,
                ) {
                    workers.push(worker);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                #[cfg(target_os = "linux")]
                wait_io(&listener, PollFlags::IN, Duration::from_millis(10));
                #[cfg(not(target_os = "linux"))]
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

fn expected_endpoint_uid(daemon_uid: u32, core_uid: Option<(u32, u32)>) -> u32 {
    if daemon_uid == 0 {
        core_uid.map_or(daemon_uid, |(uid, _)| uid)
    } else {
        daemon_uid
    }
}

fn prepare_endpoint_directory(
    parent: &Path,
    daemon_uid: u32,
    expected_uid: u32,
    core_uid: Option<(u32, u32)>,
) -> io::Result<()> {
    match fs::symlink_metadata(parent) {
        Ok(metadata) => validate_endpoint_directory(parent, &metadata, expected_uid)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true).mode(0o700).create(parent)?;
            if daemon_uid == 0 {
                if let Some((uid, gid)) = core_uid {
                    lchown(parent, Some(uid), Some(gid))?;
                }
            }
            let metadata = fs::symlink_metadata(parent)?;
            validate_endpoint_directory(parent, &metadata, expected_uid)?;
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

fn validate_endpoint_directory(
    parent: &Path,
    metadata: &fs::Metadata,
    expected_uid: u32,
) -> io::Result<()> {
    if !metadata.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "monitor endpoint parent must be a real directory",
        ));
    }
    if metadata.uid() != expected_uid {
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
    #[cfg(target_os = "linux")]
    fn wait_readable(&self, timeout: Duration) {
        wait_io(self, PollFlags::IN, timeout);
    }

    #[cfg(target_os = "linux")]
    fn wait_writable(&self, timeout: Duration) {
        wait_io(self, PollFlags::OUT, timeout);
    }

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

#[cfg(test)]
mod tests {
    use super::expected_endpoint_uid;

    #[test]
    fn s15_3_expected_endpoint_owner_selects_core_uid_only_for_root() {
        assert_eq!(expected_endpoint_uid(0, Some((23_001, 23_004))), 23_001);
        assert_eq!(expected_endpoint_uid(0, None), 0);
        assert_eq!(expected_endpoint_uid(1_002, Some((23_001, 23_004))), 1_002);
    }
}

#[cfg(test)]
mod consumer_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn consumer_directory_rejects_unsafe_existing_paths() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        let directory = temp.path().join("consumer");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o751)).unwrap();
        let (uid, gid) = crate::platform::unix::current_uid_gid();
        assert!(prepare_consumer_directory(&directory, &state, uid, gid).is_err());
        assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o751);
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(prepare_consumer_directory(&directory, &state, uid, gid.wrapping_add(1)).is_err());
        let link = temp.path().join("link");
        symlink(&directory, &link).unwrap();
        assert!(prepare_consumer_directory(&link, &state, uid, gid).is_err());
        let state_link = temp.path().join("state-link");
        symlink(&state, &state_link).unwrap();
        assert!(prepare_consumer_directory(&state_link.join("child"), &state, uid, gid).is_err());
    }

    #[test]
    #[ignore = "需要 root 才能設定不同的群組"]
    fn consumer_creates_all_missing_directories_with_consumer_group() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        let (uid, daemon_gid) = crate::platform::unix::current_uid_gid();
        assert_eq!(uid, 0, "此測試需要 root");
        let gid = daemon_gid.wrapping_add(1);
        let ancestor = temp.path().join("missing");
        let parent = ancestor.join("consumer");
        prepare_consumer_directory(&parent, &state, uid, gid).unwrap();
        for directory in [&ancestor, &parent] {
            let metadata = fs::metadata(directory).unwrap();
            assert_eq!(
                (metadata.uid(), metadata.gid(), metadata.mode() & 0o777),
                (uid, gid, 0o750)
            );
        }
    }

    #[test]
    fn consumer_and_main_sockets_have_independent_permissions_and_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        fs::create_dir(&state).unwrap();
        let consumer = temp.path().join("consumer/socket");
        let main = temp.path().join("main/socket");
        let state_db = temp.path().join("state.db").to_string_lossy().into_owned();
        let runtime_root = temp.path().join("runtime").to_string_lossy().into_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let (_, gid) = crate::platform::unix::current_uid_gid();
        let mut workers = Vec::new();
        for (endpoint, is_consumer) in [(consumer.clone(), true), (main.clone(), false)] {
            let stop = Arc::clone(&stop);
            let state = state.to_string_lossy().into_owned();
            let state_db = state_db.clone();
            let runtime_root = runtime_root.clone();
            workers.push(thread::spawn(move || {
                let endpoint = endpoint.to_string_lossy();
                if is_consumer {
                    serve_consumer(&endpoint, &state_db, &state, &runtime_root, None, gid, stop)
                } else {
                    serve(
                        &endpoint,
                        &state_db,
                        &state,
                        &runtime_root,
                        None,
                        stop,
                        ServeLimits::default(),
                    )
                }
            }));
        }
        let (uid, _) = crate::platform::unix::current_uid_gid();
        let mut ready = false;
        for _ in 0..200 {
            let matches = |path: &Path, mode| {
                fs::metadata(path).is_ok_and(|metadata| {
                    metadata.uid() == uid
                        && metadata.gid() == gid
                        && metadata.mode() & 0o777 == mode
                })
            };
            if matches(&consumer, 0o660) && matches(&main, 0o600) {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(ready, "monitor sockets 未在期限內準備完成");
        assert_eq!(
            fs::metadata(consumer.parent().unwrap()).unwrap().mode() & 0o777,
            0o750
        );
        assert_eq!(fs::metadata(consumer.parent().unwrap()).unwrap().gid(), gid);
        assert_eq!(fs::metadata(&consumer).unwrap().mode() & 0o777, 0o660);
        assert_eq!(
            fs::metadata(main.parent().unwrap()).unwrap().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::metadata(&main).unwrap().mode() & 0o777, 0o600);
        UnixStream::connect(&consumer).unwrap();
        thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Release);
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        assert!(!consumer.exists());
        assert!(!Path::new("unused").exists());
        assert!(!Path::new("unused.maint").exists());
    }
}
