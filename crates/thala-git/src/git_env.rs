use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use tempfile::NamedTempFile;

pub(crate) const GIT_ENV_VARS_TO_REMOVE: [&str; 15] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_REPLACE_REF_BASE",
    "GIT_SEQUENCE_EDITOR",
    "GIT_EDITOR",
];

pub(crate) fn remove_inherited_git_state(command: &mut Command) {
    for key in GIT_ENV_VARS_TO_REMOVE {
        command.env_remove(key);
    }
}

pub(crate) fn isolated_git_command<I, S>(
    git_bin: impl AsRef<OsStr>,
    current_dir: &Path,
    args: I,
    extra_env: &[(&str, OsString)],
) -> io::Result<(Command, NamedTempFile)>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let global_config = tempfile::Builder::new()
        .prefix("thala-git-empty-global-")
        .tempfile()?;
    let isolation = isolation_dirs()?;
    let repository = current_dir.canonicalize()?;
    let repository = git_path(&repository);
    let mut args = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect::<Vec<_>>();
    add_diff_safety_args(&mut args);

    let mut command = Command::new(git_bin);
    command
        .current_dir(PathBuf::from(&repository))
        .arg("-c")
        .arg(format!("core.hooksPath={}", git_path(&isolation.hooks)))
        .arg("-c")
        .arg("core.fsmonitor=false")
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .arg("-c")
        .arg(format!("safe.directory={repository}"))
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global_config.path())
        .env("HOME", current_dir)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    remove_inherited_git_state(&mut command);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.env("XDG_CONFIG_HOME", &isolation.xdg);
    command.env("GIT_ATTR_NOSYSTEM", "1");
    Ok((command, global_config))
}

struct IsolationDirs {
    hooks: PathBuf,
    xdg: PathBuf,
}

static ISOLATION_DIRS: OnceLock<Result<IsolationDirs, String>> = OnceLock::new();

fn isolation_dirs() -> io::Result<&'static IsolationDirs> {
    match ISOLATION_DIRS.get_or_init(create_isolation_dirs) {
        Ok(directories) => Ok(directories),
        Err(message) => Err(io::Error::other(message.clone())),
    }
}

fn create_isolation_dirs() -> Result<IsolationDirs, String> {
    let owner = isolation_owner()?;
    let root = std::env::temp_dir().join(format!("thala-git-isolation-{owner}"));
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    validate_directory(&root, 0o700, false, &owner)?;

    let hooks = root.join("hooks");
    std::fs::create_dir_all(&hooks).map_err(|error| error.to_string())?;
    validate_directory(&hooks, 0o555, true, &owner)?;

    let xdg = root.join("xdg");
    std::fs::create_dir_all(&xdg).map_err(|error| error.to_string())?;
    validate_directory(&xdg, 0o700, true, &owner)?;

    Ok(IsolationDirs { hooks, xdg })
}

fn validate_directory(
    path: &Path,
    mode: u32,
    require_empty: bool,
    owner: &str,
) -> Result<(), String> {
    #[cfg(not(unix))]
    let _ = owner;
    let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!("{} is not a plain directory", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != owner.parse::<u32>().unwrap_or(u32::MAX) {
            return Err(format!(
                "{} is not owned by the current user",
                path.display()
            ));
        }
        if metadata.permissions().mode() & 0o777 != mode {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .map_err(|error| error.to_string())?;
        }
        let checked = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
        if checked.permissions().mode() & 0o777 != mode {
            return Err(format!("{} has unexpected permissions", path.display()));
        }
    }
    #[cfg(windows)]
    {
        let mut permissions = metadata.permissions();
        permissions.set_readonly(mode == 0o555);
        std::fs::set_permissions(path, permissions).map_err(|error| error.to_string())?;
        let checked = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
        if checked.permissions().readonly() != (mode == 0o555) {
            return Err(format!("{} has unexpected read-only state", path.display()));
        }
    }
    if require_empty
        && std::fs::read_dir(path)
            .map_err(|error| error.to_string())?
            .next()
            .is_some()
    {
        return Err(format!("{} is not empty", path.display()));
    }
    Ok(())
}

fn isolation_owner() -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let probe = tempfile::Builder::new()
            .prefix("thala-git-owner-")
            .tempfile_in(std::env::temp_dir())
            .map_err(|error| error.to_string())?;
        return probe
            .as_file()
            .metadata()
            .map(|metadata| metadata.uid().to_string())
            .map_err(|error| error.to_string());
    }
    #[cfg(windows)]
    {
        return Ok(std::env::var("USERNAME").unwrap_or_else(|_| "unknown".to_owned()));
    }
    #[allow(unreachable_code)]
    Ok("unknown".to_owned())
}

pub(crate) fn git_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    #[cfg(windows)]
    let value = {
        if let Some(unc) = value.strip_prefix("\\\\?\\UNC\\") {
            format!("//{}", unc.replace('\\', "/"))
        } else {
            value
                .strip_prefix("\\\\?\\")
                .unwrap_or(&value)
                .replace('\\', "/")
        }
    };
    #[cfg(not(windows))]
    let value = value.into_owned();
    value
}

fn add_diff_safety_args(args: &mut Vec<OsString>) {
    let mut index = 0;
    let mut command_index = None;
    while index < args.len() {
        let value = args[index].to_string_lossy();
        if matches!(
            value.as_ref(),
            "-c" | "-C" | "--config-env" | "--git-dir" | "--work-tree"
        ) {
            index = (index + 2).min(args.len());
            continue;
        }
        if value.starts_with("-c") && value.len() > 2 {
            index += 1;
            continue;
        }
        if value.starts_with('-') {
            index += 1;
            continue;
        }
        command_index = Some(index);
        break;
    }
    let Some(command_index) = command_index else {
        return;
    };
    if !matches!(
        args[command_index].to_string_lossy().as_ref(),
        "diff" | "diff-tree"
    ) {
        return;
    }
    for flag in ["--no-ext-diff", "--no-textconv"] {
        if !args.iter().any(|arg| arg == flag) {
            args.insert(command_index + 1, OsString::from(flag));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    #[cfg(unix)]
    fn owner_id(path: &Path) -> String {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).unwrap().uid().to_string()
    }

    #[test]
    fn isolated_git_command_removes_every_inherited_git_routing_variable() {
        let temp = tempfile::tempdir().expect("create isolated test directory");
        let (command, _global_config) = super::isolated_git_command(
            Path::new("git"),
            temp.path(),
            std::iter::empty::<&OsStr>(),
            &[],
        )
        .expect("construct isolated git command");
        let configured_env = command.get_envs().collect::<Vec<_>>();

        for name in super::GIT_ENV_VARS_TO_REMOVE {
            let value = configured_env
                .iter()
                .find(|(key, _)| *key == OsStr::new(name))
                .map(|(_, value)| *value);
            assert_eq!(
                value,
                Some(None),
                "{name} must be explicitly removed from the child command"
            );
        }
    }

    #[test]
    fn git_commands_carry_hooks_path_and_safe_directory() {
        let temp = tempfile::tempdir().expect("create isolated test directory");
        let user_xdg = temp.path().join("user-xdg");
        std::fs::create_dir(&user_xdg).unwrap();
        let (command, _global_config) = super::isolated_git_command(
            Path::new("git"),
            temp.path(),
            ["-c", "core.quotePath=false", "diff", "--stat"],
            &[
                ("GIT_ATTR_NOSYSTEM", "0".into()),
                ("XDG_CONFIG_HOME", user_xdg.clone().into_os_string()),
            ],
        )
        .expect("construct isolated git command");
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let configs = args
            .windows(2)
            .filter_map(|pair| (pair[0] == "-c").then_some(pair[1].as_str()))
            .collect::<Vec<_>>();
        let hooks_path = configs
            .iter()
            .find_map(|value| value.strip_prefix("core.hooksPath="))
            .expect("hooks path config");
        let hooks_path = Path::new(hooks_path);
        assert!(hooks_path.is_dir());
        assert_eq!(std::fs::read_dir(hooks_path).unwrap().count(), 0);
        assert!(configs.contains(&"core.fsmonitor=false"));
        assert!(configs.contains(
            &format!(
                "safe.directory={}",
                super::git_path(&temp.path().canonicalize().unwrap())
            )
            .as_str()
        ));
        assert!(args.contains(&"--no-ext-diff".to_owned()));
        assert!(args.contains(&"--no-textconv".to_owned()));
        assert_eq!(
            command
                .get_envs()
                .find(|(key, _)| *key == OsStr::new("GIT_ATTR_NOSYSTEM"))
                .unwrap()
                .1,
            Some(OsStr::new("1"))
        );
        let isolated_xdg = command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new("XDG_CONFIG_HOME"))
            .unwrap()
            .1
            .unwrap();
        assert_ne!(isolated_xdg, user_xdg.as_os_str());
        assert!(Path::new(isolated_xdg).is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(hooks_path).unwrap().permissions().mode() & 0o777,
                0o555
            );
        }
    }

    #[test]
    fn isolation_validation_rejects_nonempty_directory() {
        let temp = tempfile::tempdir().expect("create validation root");
        let directory = temp.path().join("hooks");
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("hook"), b"unexpected").unwrap();
        #[cfg(unix)]
        let owner = owner_id(&directory);
        #[cfg(not(unix))]
        let owner = "unused".to_owned();

        assert!(super::validate_directory(&directory, 0o700, true, &owner).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn isolation_validation_rejects_wrong_owner() {
        let temp = tempfile::tempdir().expect("create validation root");
        let directory = temp.path().join("hooks");
        std::fs::create_dir(&directory).unwrap();
        let actual = owner_id(&directory).parse::<u32>().unwrap();
        let other = if actual == u32::MAX {
            actual - 1
        } else {
            actual + 1
        };

        assert!(super::validate_directory(&directory, 0o700, true, &other.to_string()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn isolation_validation_repairs_wrong_mode() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create validation root");
        let directory = temp.path().join("hooks");
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o777)).unwrap();
        let owner = owner_id(&directory);

        super::validate_directory(&directory, 0o555, true, &owner).unwrap();

        assert_eq!(
            std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }

    #[cfg(unix)]
    #[test]
    fn isolation_validation_rejects_symlink_directory() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("create validation root");
        let target = temp.path().join("target");
        let link = temp.path().join("hooks");
        std::fs::create_dir(&target).unwrap();
        symlink(&target, &link).unwrap();
        let owner = owner_id(&target);

        assert!(super::validate_directory(&link, 0o555, true, &owner).is_err());
    }
}
