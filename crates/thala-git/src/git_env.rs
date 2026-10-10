use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::Command;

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
    let mut command = Command::new(git_bin);
    command
        .current_dir(current_dir)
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
    Ok((command, global_config))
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
}
