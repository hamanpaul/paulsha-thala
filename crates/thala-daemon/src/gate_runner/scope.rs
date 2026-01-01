//! R39: derive CargoTest package selection from immutable candidate/base facts.
use super::*;
use std::collections::BTreeSet;

pub(super) fn changed_crates(environment: &str) -> bool {
    environment
        .lines()
        .any(|line| line.trim() == "scope=changed-crates")
}

pub(super) fn resolve(
    launch: &LaunchRecord,
    config: &DaemonConfig,
    required_env: &[(String, String)],
    runtime_dir: &Path,
    stderr_log: &mut File,
) -> io::Result<serde_json::Value> {
    let base = launch
        .env
        .get("CARGO_GATE_BASE_COMMIT")
        .ok_or_else(|| invalid_input("changed-crates is missing its candidate base"))?;
    let candidate = launch
        .launch_commit
        .as_ref()
        .ok_or_else(|| invalid_input("changed-crates is missing its candidate commit"))?;
    for commit in [base.as_str(), candidate.as_ref()] {
        if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid_input(
                "changed-crates requires full Git object identities",
            ));
        }
    }
    let worktree = Path::new(
        launch
            .worktree_path
            .as_deref()
            .ok_or_else(|| invalid_input("changed-crates requires a worktree"))?,
    );
    let mut diff = Command::new(
        config
            .toolchain_executables
            .get("git")
            .map(String::as_str)
            .unwrap_or("git"),
    );
    diff.args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--name-only",
        "-z",
        base,
        candidate.as_ref(),
        "--",
    ])
    .current_dir(worktree);
    configure_command(&mut diff, launch, config, required_env)?;
    let (exit, timeout, bytes, _) = run_capture(
        diff,
        launch,
        config.straggler_grace_secs,
        runtime_dir,
        stderr_log,
    )?;
    if timeout || exit != Some(0) {
        return Err(invalid_data(
            "changed-crates could not read candidate/base diff",
        ));
    }
    let paths = bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            std::str::from_utf8(path)
                .map(str::to_owned)
                .map_err(invalid_data)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let cargo = config
        .toolchain_executables
        .get("cargo")
        .ok_or_else(|| invalid_input("changed-crates requires cargo"))?;
    let mut metadata = Command::new(cargo);
    metadata
        .args([
            "metadata",
            "--format-version=1",
            "--no-deps",
            "--offline",
            "--locked",
        ])
        .current_dir(worktree);
    configure_command(&mut metadata, launch, config, required_env)?;
    container_cargo_environment(&mut metadata, config.deployment, false);
    let (exit, timeout, bytes, _) = run_capture(
        metadata,
        launch,
        config.straggler_grace_secs,
        runtime_dir,
        stderr_log,
    )?;
    if timeout || exit != Some(0) {
        return Err(invalid_data(
            "changed-crates could not read Cargo workspace metadata",
        ));
    }
    let metadata: serde_json::Value = serde_json::from_slice(&bytes).map_err(invalid_data)?;
    let root = worktree.canonicalize()?;
    let metadata_root = metadata["workspace_root"]
        .as_str()
        .ok_or_else(|| invalid_data("missing workspace root"))?;
    if Path::new(metadata_root).canonicalize()? != root {
        return Err(invalid_data(
            "Cargo workspace root differs from the candidate worktree",
        ));
    }
    let members = metadata["workspace_members"]
        .as_array()
        .ok_or_else(|| invalid_data("missing workspace members"))?;
    let mut packages = Vec::new();
    for package in metadata["packages"]
        .as_array()
        .ok_or_else(|| invalid_data("missing workspace packages"))?
    {
        if !members.contains(&package["id"]) {
            continue;
        }
        let name = package["name"]
            .as_str()
            .ok_or_else(|| invalid_data("missing package name"))?;
        let manifest = package["manifest_path"]
            .as_str()
            .ok_or_else(|| invalid_data("missing package manifest"))?;
        let directory = Path::new(manifest)
            .canonicalize()?
            .parent()
            .ok_or_else(|| invalid_data("missing package directory"))?
            .to_path_buf();
        let relative = directory.strip_prefix(&root).map_err(invalid_data)?;
        packages.push((
            name.to_owned(),
            relative.to_string_lossy().replace('\\', "/"),
        ));
    }
    if packages.is_empty() {
        return Err(invalid_data("Cargo workspace contains no packages"));
    }
    let (selected, reason) = select(&paths, &packages);
    Ok(serde_json::json!({
        "requested": "changed-crates", "selection": if reason.is_some() {"workspace"} else {"packages"},
        "packages": selected, "fallback_reason": reason, "base": base, "candidate": candidate,
        "changed_paths": paths,
    }))
}

// Unknown paths (including removed workspace packages), docs-only and empty
// diffs run the whole workspace. Integration separately checks every dependent.
fn select(
    paths: &[String],
    packages: &[(String, String)],
) -> (BTreeSet<String>, Option<&'static str>) {
    let all = || packages.iter().map(|(name, _)| name.clone()).collect();
    if paths.iter().any(|path| {
        matches!(path.as_str(), "Cargo.toml" | "Cargo.lock")
            || path.starts_with(".cargo/")
            || path.starts_with("rust-toolchain")
            || path.starts_with(".thala/gates/")
    }) {
        return (all(), Some("workspace-configuration-changed"));
    }
    let mut selected = BTreeSet::new();
    for path in paths {
        let owner = packages
            .iter()
            .filter(|(_, directory)| {
                directory.is_empty()
                    || path
                        .strip_prefix(directory)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
            .max_by_key(|(_, directory)| directory.len());
        match owner {
            Some((name, _)) => {
                selected.insert(name.clone());
            }
            None => return (all(), Some("path-outside-workspace-packages")),
        }
    }
    if selected.is_empty() {
        (all(), Some("no-package-changes"))
    } else {
        (selected, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m5_realrh_r39_changed_crates_selection_is_conservative() {
        let packages = vec![
            ("domain".into(), "crates/domain".into()),
            ("daemon".into(), "crates/daemon".into()),
        ];
        let (selected, reason) = select(&["crates/domain/src/digest.rs".into()], &packages);
        assert_eq!(selected, BTreeSet::from(["domain".into()]));
        assert_eq!(reason, None);
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            ".cargo/config.toml",
            "rust-toolchain.toml",
            ".thala/gates/unit.json",
            "docs/spec.md",
            "crates/deleted/src/lib.rs",
            "crates/domain-lookalike/src/lib.rs",
        ] {
            let (selected, reason) = select(&[path.into()], &packages);
            assert_eq!(selected.len(), 2, "{path}");
            assert!(reason.is_some(), "{path}");
        }
        assert_eq!(select(&[], &packages).0.len(), 2);
        assert_eq!(
            select(
                &[
                    "crates/domain/src/old.rs".into(),
                    "crates/daemon/src/new.rs".into()
                ],
                &packages
            )
            .0
            .len(),
            2
        );
    }

    #[test]
    fn m5_realrh_r39_scope_command_and_environment_validation() {
        let env = "runner=cargo-test\nscope=changed-crates";
        assert!(
            validate_cargo_test_definition("cargo test --locked --lib --bins --tests", env).is_ok()
        );
        for command in [
            "cargo test --workspace --tests",
            "cargo test -p domain --tests",
            "cargo test --package=domain --tests",
            "cargo test --exclude=domain --tests",
        ] {
            assert!(
                validate_cargo_test_definition(command, env).is_err(),
                "{command}"
            );
        }
        assert!(validate_cargo_test_definition(
            "cargo test --tests",
            "runner=cargo-test\nscope=typo"
        )
        .is_err());
        assert!(validate_cargo_test_definition(
            "cargo test --tests",
            "runner=cargo-test\nCARGO_GATE_BASE_COMMIT=forged"
        )
        .is_err());
    }

    #[test]
    fn m5_realrh_r39_scope_base_cannot_be_overridden_case_insensitively() {
        for key in [
            "CARGO_GATE_BASE_COMMIT",
            "cargo_gate_base_commit",
            "THALA_GATE_BASE_COMMIT",
        ] {
            assert!(validate_cargo_test_definition(
                "cargo test --tests",
                &format!("runner=cargo-test\n{key}=forged")
            )
            .is_err());
        }
    }

    #[test]
    fn m5_realrh_r39_git_fixtures_leak_then_isolate_object_namespaces() {
        for deployment in [
            crate::config::DeploymentKind::Container,
            crate::config::DeploymentKind::Local,
        ] {
            let root = tempfile::tempdir().unwrap();
            let core = root.path().join("core");
            let a = root.path().join("a");
            let b = root.path().join("b");
            let objects = root.path().join("attempt-objects");
            for path in [&core, &a, &b, &objects] {
                fs::create_dir(path).unwrap();
            }
            let git = |repo: &Path, args: &[&str], inherited: bool, test: bool| {
                let mut command = Command::new("git");
                command
                    .arg("-C")
                    .arg(repo)
                    .args(args)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", root.path().join("empty-config"))
                    .env("GIT_AUTHOR_NAME", "Fixture")
                    .env("GIT_COMMITTER_NAME", "Fixture")
                    .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                    .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                    .env_remove("GIT_OBJECT_DIRECTORY")
                    .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
                if inherited {
                    command.env("GIT_OBJECT_DIRECTORY", &objects).env(
                        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                        core.join(".git/objects"),
                    );
                }
                container_cargo_environment(&mut command, deployment, test);
                command.output().unwrap()
            };
            assert!(git(&core, &["init", "-q"], false, false).status.success());
            assert!(git(
                &core,
                &["commit", "--allow-empty", "-qm", "core baseline"],
                false,
                false
            )
            .status
            .success());
            let baseline =
                String::from_utf8(git(&core, &["rev-parse", "HEAD"], false, false).stdout).unwrap();
            for repo in [&a, &b] {
                assert!(git(repo, &["init", "-q"], true, false).status.success());
            }
            assert!(git(
                &a,
                &["commit", "--allow-empty", "-qm", "first fixture"],
                true,
                false
            )
            .status
            .success());
            let leaked =
                String::from_utf8(git(&a, &["rev-parse", "HEAD"], true, false).stdout).unwrap();
            for commit in [baseline.trim(), leaked.trim()] {
                assert!(
                    git(&b, &["cat-file", "-e", commit], true, false)
                        .status
                        .success(),
                    "build context leaks {commit}"
                );
                assert!(
                    !git(&b, &["cat-file", "-e", commit], true, true)
                        .status
                        .success(),
                    "test context must isolate {commit}"
                );
            }
            let clean_a = root.path().join("clean-a");
            let clean_b = root.path().join("clean-b");
            for repo in [&clean_a, &clean_b] {
                fs::create_dir(repo).unwrap();
                assert!(git(repo, &["init", "-q"], true, true).status.success());
            }
            assert!(git(
                &clean_a,
                &["commit", "--allow-empty", "-qm", "isolated fixture"],
                true,
                true
            )
            .status
            .success());
            let isolated =
                String::from_utf8(git(&clean_a, &["rev-parse", "HEAD"], true, true).stdout)
                    .unwrap();
            assert!(
                !git(&clean_b, &["cat-file", "-e", isolated.trim()], true, true)
                    .status
                    .success()
            );
        }
    }

    #[test]
    fn m5_realrh_r39_container_build_and_test_environment_only() {
        use crate::config::DeploymentKind;
        for (deployment, test) in [
            (DeploymentKind::Container, false),
            (DeploymentKind::Container, true),
            (DeploymentKind::Local, true),
            (DeploymentKind::Local, false),
        ] {
            let mut command = Command::new("cargo");
            command
                .env("GIT_OBJECT_DIRECTORY", "attempt")
                .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", "core")
                .env("CARGO_INCREMENTAL", "1")
                .env("CARGO_PROFILE_DEV_DEBUG", "2")
                .env("CARGO_PROFILE_TEST_DEBUG", "2");
            container_cargo_environment(&mut command, deployment, test);
            let env: std::collections::BTreeMap<_, _> = command.get_envs().collect();
            let container = deployment == DeploymentKind::Container;
            for key in [
                "CARGO_INCREMENTAL",
                "CARGO_PROFILE_DEV_DEBUG",
                "CARGO_PROFILE_TEST_DEBUG",
            ] {
                assert_eq!(
                    env[std::ffi::OsStr::new(key)],
                    Some(std::ffi::OsStr::new(if container {
                        "0"
                    } else if key == "CARGO_INCREMENTAL" {
                        "1"
                    } else {
                        "2"
                    }))
                );
            }
            for key in ["GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
                assert_eq!(env[std::ffi::OsStr::new(key)].is_none(), test);
            }
        }
    }
}
