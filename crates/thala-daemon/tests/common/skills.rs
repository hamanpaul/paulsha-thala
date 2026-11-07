use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
static TEST_PROCESS_JOB_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn create_skill(root: &Path, name: &str) -> io::Result<PathBuf> {
    create_skill_with_manifest(
        root,
        name,
        &format!("---\nname: {name}\ndescription: {name} fixture\n---\n"),
    )
}

pub fn create_skill_with_manifest(root: &Path, name: &str, manifest: &str) -> io::Result<PathBuf> {
    let directory = root.join(name);
    fs::create_dir_all(&directory)?;
    fs::write(directory.join("SKILL.md"), manifest)?;
    Ok(directory)
}

pub fn write_skill_file(
    skill: &Path,
    relative: &str,
    contents: &[u8],
    executable: bool,
) -> io::Result<PathBuf> {
    let path = skill.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            &path,
            fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
        )?;
    }
    #[cfg(windows)]
    let _ = executable;
    Ok(path)
}

pub fn create_directory_link(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        match std::os::windows::fs::symlink_dir(target, link) {
            Ok(()) => Ok(()),
            Err(symlink_error) => create_junction(target, link).map_err(|junction_error| {
                io::Error::new(
                    junction_error.kind(),
                    format!("symlink failed ({symlink_error}); junction failed ({junction_error})"),
                )
            }),
        }
    }
}

pub fn create_file_link(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, link)
    }
}

pub fn create_dangling_directory_link(root: &Path, name: &str) -> io::Result<PathBuf> {
    #[cfg(unix)]
    let missing = root.join(format!("missing-{name}"));
    let link = root.join(name);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&missing, &link)?;
    }
    #[cfg(windows)]
    {
        let target = root.join(format!("temporary-target-{name}"));
        fs::create_dir(&target)?;
        create_directory_link(&target, &link)?;
        fs::remove_dir_all(target)?;
    }
    Ok(link)
}

#[cfg(windows)]
fn create_junction(target: &Path, link: &Path) -> io::Result<()> {
    let system_root = std::env::var_os("SystemRoot").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "SystemRoot is unavailable to junction helper",
        )
    })?;
    let command = PathBuf::from(&system_root).join("System32/cmd.exe");
    let mut child = Command::new(command);
    child
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .env_clear()
        .env("SystemRoot", system_root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = run_bounded(child, Duration::from_secs(5))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "mklink /J failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

/// Upper bound on retries after the initial `ETXTBSY` attempt, 10 ms apart.
const TEXT_FILE_BUSY_RETRIES: u32 = 50;

/// Retries an operation only for `ETXTBSY`, for at most 51 total attempts.
pub fn retry_text_file_busy<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut retries = 0;
    loop {
        match operation() {
            Err(error) if is_text_file_busy(&error) && retries < TEXT_FILE_BUSY_RETRIES => {
                retries += 1;
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

/// Spawns `command`, retrying only `ETXTBSY`. A fork running on another thread of this process
/// can inherit the writable descriptor of a script that was just written, and the inherited copy
/// stays open until that child execs, so the script's own exec can fail briefly. Renaming the
/// script does not avoid this, because the inherited descriptor refers to the same inode.
fn spawn_retrying_text_file_busy(command: &mut Command) -> io::Result<Child> {
    retry_text_file_busy(|| command.spawn())
}

#[cfg(unix)]
fn is_text_file_busy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ETXTBSY)
}

#[cfg(not(unix))]
fn is_text_file_busy(_error: &io::Error) -> bool {
    false
}

pub fn run_bounded(mut command: Command, timeout: Duration) -> io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    let process_job = {
        let sequence = TEST_PROCESS_JOB_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("Local\\ThalaSkillTest-{}-{sequence}", std::process::id());
        thala_daemon::platform::windows_job::create_named_job_object(&name)?
    };
    #[cfg(unix)]
    let process_job = ();
    let mut child = spawn_retrying_text_file_busy(&mut command)?;
    let deadline = Instant::now() + timeout;
    let stop_deadline = deadline - timeout.min(Duration::from_millis(100));
    #[cfg(windows)]
    if let Err(error) =
        thala_daemon::platform::windows_job::assign_process_id(child.id(), &process_job)
    {
        let _ = child.kill();
        return Err(error);
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("test child stdout was not piped"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("test child stderr was not piped"))?;
    let (sender, receiver) = mpsc::channel();
    spawn_pipe_reader(stdout, true, sender.clone());
    spawn_pipe_reader(stderr, false, sender);

    loop {
        if let Some(status) = child.try_wait()? {
            terminate_test_process_tree(child.id(), &process_job)?;
            let mut output = Output {
                status,
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            let mut received = 0;
            while received < 2 {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    terminate_test_process_tree(child.id(), &process_job)?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "test child output exceeded its deadline",
                    ));
                }
                match receiver.recv_timeout(remaining) {
                    Ok((is_stdout, bytes)) => {
                        let bytes = bytes?;
                        if is_stdout {
                            output.stdout = bytes;
                        } else {
                            output.stderr = bytes;
                        }
                        received += 1;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let _ = terminate_test_process_tree(child.id(), &process_job);
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "test child output exceeded its deadline",
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "test child output reader stopped unexpectedly",
                        ));
                    }
                }
            }
            return Ok(output);
        }
        if Instant::now() >= stop_deadline {
            let _ = terminate_test_process_tree(child.id(), &process_job);
            let _ = child.kill();
            while Instant::now() < deadline {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "test child exceeded its deadline",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn spawn_pipe_reader<R>(
    mut pipe: R,
    is_stdout: bool,
    sender: mpsc::Sender<(bool, io::Result<Vec<u8>>)>,
) where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send((is_stdout, result));
    });
}

#[cfg(unix)]
fn terminate_test_process_tree(process_id: u32, _job: &()) -> io::Result<()> {
    match thala_daemon::platform::unix::kill_test_process_group(process_id) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn terminate_test_process_tree(
    _process_id: u32,
    job: &std::os::windows::io::OwnedHandle,
) -> io::Result<()> {
    if thala_daemon::platform::windows_job::active_processes(job)? == 0 {
        return Ok(());
    }
    match thala_daemon::platform::windows_job::terminate_job_object(job, 1) {
        Ok(()) => Ok(()),
        Err(error)
            if error
                .raw_os_error()
                .is_some_and(|code| matches!(code, 87 | 1168)) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[allow(clippy::permissions_set_readonly_false)]
pub fn make_writable(path: &Path) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    let mut permissions = metadata.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(if metadata.is_dir() { 0o755 } else { 0o644 });
    }
    #[cfg(windows)]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}

/// Restores owner write access under `path` so read-only skill trees can be removed.
/// Symlinks are left untouched and never followed.
pub fn make_tree_writable(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if !metadata.is_dir() {
        // Unix removes a file through its parent directory, so only Windows needs the attribute cleared.
        #[cfg(windows)]
        make_writable(path)?;
        return Ok(());
    }
    make_writable(path)?;
    for child in fs::read_dir(path)? {
        make_tree_writable(&child?.path())?;
    }
    Ok(())
}

/// Makes the tree under `root` writable when dropped. Declare it after the owning temporary
/// root so that it drops first.
pub struct WritableTreeGuard {
    root: PathBuf,
}

impl WritableTreeGuard {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }
}

impl Drop for WritableTreeGuard {
    fn drop(&mut self) {
        // Best effort: a failure leaves the same residue as having no guard, and must not mask the test result.
        let _ = make_tree_writable(&self.root);
    }
}

pub fn current_owner() -> Option<(u32, u32)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(std::env::current_exe().ok()?).ok()?;
        Some((metadata.uid(), metadata.gid()))
    }
    #[cfg(windows)]
    {
        None
    }
}
