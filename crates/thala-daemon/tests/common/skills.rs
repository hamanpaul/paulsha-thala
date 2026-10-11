use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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

pub fn run_bounded(mut command: Command, timeout: Duration) -> io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output();
        }
        if Instant::now() >= deadline {
            child.kill()?;
            let _ = child.wait_with_output();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "test child exceeded its deadline",
            ));
        }
        thread::sleep(Duration::from_millis(10));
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
