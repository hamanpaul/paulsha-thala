use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use tempfile::{NamedTempFile, TempDir};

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
    let hooks_path = hooks_path()?;
    let repository = current_dir.canonicalize()?;
    let mut args = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect::<Vec<_>>();
    add_diff_safety_args(&mut args);

    let mut command = Command::new(git_bin);
    command
        .current_dir(current_dir)
        .arg("-c")
        .arg(format!("core.hooksPath={}", hooks_path.display()))
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-c")
        .arg(format!("safe.directory={}", repository.display()))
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
    command.env("GIT_ATTR_NOSYSTEM", "1");
    Ok((command, global_config))
}

static HOOKS_PATH: OnceLock<Result<TempDir, String>> = OnceLock::new();

fn hooks_path() -> io::Result<&'static Path> {
    match HOOKS_PATH.get_or_init(|| {
        let directory = tempfile::Builder::new()
            .prefix("thala-git-empty-hooks-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let mut permissions = directory
            .path()
            .metadata()
            .map_err(|error| error.to_string())?
            .permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(0o555);
        }
        #[cfg(windows)]
        permissions.set_readonly(true);
        std::fs::set_permissions(directory.path(), permissions)
            .map_err(|error| error.to_string())?;
        Ok(directory)
    }) {
        Ok(directory) => Ok(directory.path()),
        Err(message) => Err(io::Error::other(message.clone())),
    }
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
        let (command, _global_config) = super::isolated_git_command(
            Path::new("git"),
            temp.path(),
            ["-c", "core.quotePath=false", "diff", "--stat"],
            &[("GIT_ATTR_NOSYSTEM", "0".into())],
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
                temp.path().canonicalize().unwrap().display()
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(hooks_path).unwrap().permissions().mode() & 0o777,
                0o555
            );
        }
    }
}
