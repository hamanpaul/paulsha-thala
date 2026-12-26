#![cfg(all(feature = "test-support", target_os = "linux"))]
mod common;
use common::worktree::{checkout, expected_build, intent, job, seeded_connection};
use common::{
    daemon_config, TestRuntime, TEST_CORE_GID, TEST_CORE_UID, TEST_JOB_GID, TEST_JOB_UID,
};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn command(uid: u32, gid: u32, args: &[&str]) -> bool {
    Command::new("/usr/bin/setpriv")
        .args([
            "--clear-groups",
            "--reuid",
            &uid.to_string(),
            "--regid",
            &gid.to_string(),
            "--",
        ])
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn seed_builder_lease(connection: &rusqlite::Connection, job: &thala_domain::job::Job, uid: u32) {
    connection
        .execute(
            "INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
             VALUES('fixpkg','builder',?1,?1,?2,?3,10)",
            rusqlite::params![uid, job.r#ref.job.as_ref(), job.r#ref.attempt],
        )
        .unwrap();
}

#[test]
#[ignore = "requires root, explicitly executed in the disposable permission container"]
fn m5_fixpkg_e_umask077_commit_keeps_head_index_refs_core_readable_and_other_uid_denied() {
    assert!(thala_daemon::platform::unix::is_root());
    let runtime = TestRuntime::new_root_mode().unwrap();
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join("1");
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let mut config = daemon_config(&runtime).unwrap();
    config
        .persona_uids
        .insert(job.persona, (TEST_JOB_UID, TEST_JOB_GID));
    config.core_uid = Some((TEST_CORE_UID, TEST_CORE_GID));
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::platform::unix::set_owner(&runtime_dir, 0, TEST_CORE_GID).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let mut diagnostics = vec![];
    let mut doctor = vec![];
    let mut preparation_config = config.clone();
    preparation_config.persona_uids.insert(job.persona, (0, 0));
    thala_daemon::worktree::ensure_worktree_created(
        &preparation_config,
        &connection,
        &job,
        &intent,
        &checkout(&runtime),
        thala_domain::job::JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();
    assert!(
        diagnostics.is_empty() && doctor.is_empty(),
        "{diagnostics:?} {doctor:?}"
    );
    let pointer = fs::read_to_string(target.join(".git")).unwrap();
    let admin = Path::new(pointer.trim().strip_prefix("gitdir: ").unwrap());
    // Exercise the real container lease preparation, including its private object directory.
    seed_builder_lease(&connection, &job, TEST_JOB_UID);
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let credentials = || {
        fs::read_to_string("/proc/thread-self/status")
            .unwrap()
            .lines()
            .filter(|line| {
                ["Uid:", "Gid:", "Groups:", "CapEff:"]
                    .iter()
                    .any(|prefix| line.starts_with(prefix))
            })
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let credentials_before = credentials();
    thala_daemon::uid_lease::lease_apply(&connection, &config, &job.r#ref).unwrap();
    assert_eq!(
        credentials(),
        credentials_before,
        "parent credentials changed"
    );
    let objects =
        Path::new(&config.paths.attempt_objects_root).join(format!("{}@1", job.r#ref.job));
    // Production drops CAP_FSETID. A root-only test with Docker's default capabilities
    // would miss chmod silently clearing setgid on directories owned by Core's group.
    for directory in [admin.to_path_buf(), objects.clone(), objects.join("pack")] {
        assert_eq!(
            directory.metadata().unwrap().permissions().mode() & 0o7777,
            0o2750,
            "setgid must survive the production capability set: {}",
            directory.display()
        );
    }
    for byte in 0..=255 {
        assert_eq!(
            objects
                .join(format!("{byte:02x}"))
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o2750
        );
    }
    assert_eq!(
        target.metadata().unwrap().permissions().mode() & 0o7777,
        0o750
    );
    let private_output = target.join("private-output");
    assert!(command(
        TEST_JOB_UID,
        TEST_JOB_GID,
        &[
            "python3",
            "-I",
            "-c",
            "import os,sys;os.mkdir(sys.argv[1],0o700)",
            private_output.to_str().unwrap(),
        ]
    ));
    assert_eq!(
        private_output.metadata().unwrap().permissions().mode() & 0o7777,
        0o700
    );
    fn readable_seed(path: &Path) {
        let metadata = path.symlink_metadata().unwrap();
        assert!(!metadata.file_type().is_symlink());
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if metadata.is_dir() { 0o755 } else { 0o444 }),
        )
        .unwrap();
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                readable_seed(&entry.unwrap().path());
            }
        }
    }
    // Shared seed objects are read-only to jobs, as in the deployment.
    readable_seed(&runtime.repo_dir.join(".git/objects"));
    let committed = Command::new("/usr/bin/setpriv").args(["--clear-groups", "--reuid", &TEST_JOB_UID.to_string(), "--regid", &TEST_JOB_UID.to_string(), "--", "/bin/sh", "-c", "umask 077; printf changed >> README.md; git -c safe.directory='*' add README.md; git -c safe.directory='*' -c user.name=fixture -c user.email=fixture@example.invalid commit -m umask077"])
        .current_dir(&target).env_clear().env("PATH", "/usr/bin:/bin").env("GIT_OBJECT_DIRECTORY", &objects).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", runtime.repo_dir.join(".git/objects")).output().unwrap();
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );
    let parsed = Command::new("/usr/bin/setpriv")
        .args([
            "--clear-groups",
            "--reuid",
            &TEST_CORE_UID.to_string(),
            "--regid",
            &TEST_CORE_GID.to_string(),
            "--",
            "git",
            "-c",
            "safe.directory=*",
            "cat-file",
            "-e",
            "HEAD^{commit}",
        ])
        .current_dir(&target)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_OBJECT_DIRECTORY", &objects)
        .env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            runtime.repo_dir.join(".git/objects"),
        )
        .output()
        .unwrap();
    assert!(
        parsed.status.success(),
        "Core cannot parse the committed object: {}",
        String::from_utf8_lossy(&parsed.stderr)
    );
    for p in [admin.join("HEAD"), admin.join("index")] {
        let metadata = p.metadata().unwrap();
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o640,
            "{}",
            p.display()
        );
        assert_eq!(metadata.gid(), TEST_CORE_GID);
        assert!(command(
            TEST_CORE_UID,
            TEST_CORE_GID,
            &["cat", p.to_str().unwrap()]
        ));
        assert!(!command(
            TEST_JOB_UID + 100,
            TEST_JOB_GID + 100,
            &["cat", p.to_str().unwrap()]
        ));
    }
    // The job may create only its private refs; group-read stays restricted to Core.
    let reference = admin.join("refs/worktree/check");
    let output = Command::new("/usr/bin/setpriv")
        .args([
            "--clear-groups",
            "--reuid",
            &TEST_JOB_UID.to_string(),
            "--regid",
            &TEST_JOB_UID.to_string(),
            "--",
            "/bin/sh",
            "-c",
            "umask 077; git -c safe.directory='*' update-ref refs/worktree/check HEAD",
        ])
        .current_dir(&target)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_OBJECT_DIRECTORY", &objects)
        .env(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            runtime.repo_dir.join(".git/objects"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        reference.metadata().unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(reference.metadata().unwrap().gid(), TEST_CORE_GID);
    assert!(command(
        TEST_CORE_UID,
        TEST_CORE_GID,
        &["cat", reference.to_str().unwrap()]
    ));
    assert!(!command(
        TEST_JOB_UID + 100,
        TEST_JOB_GID + 100,
        &["cat", reference.to_str().unwrap()]
    ));
    // Even at lease preparation, an object namespace link cannot grant access outside the job.
    let unused = (0..=255)
        .map(|byte| objects.join(format!("{byte:02x}")))
        .find(|path| fs::read_dir(path).unwrap().next().is_none())
        .unwrap();
    let outside = runtime.root.path().join("object-victim");
    fs::create_dir(&outside).unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_dir(&unused).unwrap();
    std::os::unix::fs::symlink(&outside, &unused).unwrap();
    assert!(thala_daemon::uid_lease::lease_apply(&connection, &config, &job.r#ref).is_err());
    assert_eq!(outside.metadata().unwrap().uid(), 0);
    assert_eq!(
        outside.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
#[ignore = "requires root, explicitly executed in the disposable permission container"]
fn m5_fixpkg_e_rejects_symlink_pointer_and_external_gitdir() {
    assert!(thala_daemon::platform::unix::is_root());
    for symlink in [true, false] {
        let runtime = TestRuntime::new_root_mode().unwrap();
        let job = job(None);
        let target = PathBuf::from(&runtime.paths.worktree_root)
            .join("claim-worktree")
            .join(job.r#ref.job.as_ref())
            .join("1");
        let intent = intent(&job, &target);
        let connection = seeded_connection(&job);
        let config = daemon_config(&runtime).unwrap();
        let mut diagnostics = vec![];
        let mut doctor = vec![];
        thala_daemon::worktree::ensure_worktree_created(
            &config,
            &connection,
            &job,
            &intent,
            &checkout(&runtime),
            thala_domain::job::JobIsolation::UidSeparated,
            &mut diagnostics,
            &mut doctor,
        )
        .unwrap();
        assert!(
            diagnostics.is_empty() && doctor.is_empty(),
            "{diagnostics:?} {doctor:?}"
        );
        let original = fs::read_to_string(target.join(".git")).unwrap();
        let outside = runtime.root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel");
        fs::write(&sentinel, b"do not change").unwrap();
        let before = sentinel.metadata().unwrap();
        fs::remove_file(target.join(".git")).unwrap();
        if symlink {
            let pointer = outside.join("pointer");
            fs::write(&pointer, &original).unwrap();
            std::os::unix::fs::symlink(pointer, target.join(".git")).unwrap();
        } else {
            fs::write(
                target.join(".git"),
                format!("gitdir: {}\n", outside.display()),
            )
            .unwrap();
        }
        let result = thala_daemon::worktree::ensure_worktree_created(
            &config,
            &connection,
            &job,
            &intent,
            &checkout(&runtime),
            thala_domain::job::JobIsolation::UidSeparated,
            &mut diagnostics,
            &mut doctor,
        );
        assert!(
            result.is_err() || !diagnostics.is_empty() || !doctor.is_empty(),
            "unsafe pointer accepted: symlink={symlink}"
        );
        let after = sentinel.metadata().unwrap();
        assert_eq!(
            (after.uid(), after.gid(), after.permissions().mode()),
            (before.uid(), before.gid(), before.permissions().mode())
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"do not change");
    }
}

#[test]
#[ignore = "requires root, explicitly executed in the disposable permission container"]
fn m5_fixpkg_e_core_created_ship_objects_are_readable_by_gate_uid() {
    assert!(thala_daemon::platform::unix::is_root());
    let runtime = TestRuntime::new_root_mode().unwrap();
    fn seed_shared(path: &Path) {
        let metadata = path.symlink_metadata().unwrap();
        assert!(!metadata.file_type().is_symlink());
        thala_daemon::platform::unix::set_owner(path, TEST_CORE_UID, TEST_CORE_GID).unwrap();
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if metadata.is_dir() { 0o755 } else { 0o444 }),
        )
        .unwrap();
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                seed_shared(&entry.unwrap().path());
            }
        }
    }
    seed_shared(&runtime.repo_dir.join(".git/objects"));
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    git.run_with_timeout(
        ["config", "--local", "core.sharedRepository", "0640"],
        std::time::Duration::from_secs(10),
    )
    .unwrap();
    let common_config = runtime.repo_dir.join(".git/config");
    thala_daemon::platform::unix::set_owner(&common_config, TEST_CORE_UID, TEST_CORE_GID).unwrap();
    fs::set_permissions(&common_config, fs::Permissions::from_mode(0o644)).unwrap();
    // Core writes a fresh ship commit after candidate gates; inherited private shared
    // mode must not leave that approved shared object unreadable to a later gate UID.
    let created = Command::new("/usr/bin/setpriv").args([
        "--clear-groups", "--reuid", &TEST_CORE_UID.to_string(),
        "--regid", &TEST_CORE_GID.to_string(), "--", "/bin/sh", "-c",
        "umask 077; exec git -c safe.directory='*' -C \"$1\" commit-tree 'HEAD^{tree}' -p HEAD -m 'fixture Core ship object'",
        "sh", runtime.repo_dir.to_str().unwrap(),
    ]).env_clear().env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("HOME", &runtime.paths.credential_source_home).output().unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let commit = String::from_utf8(created.stdout).unwrap().trim().to_owned();
    let object = runtime
        .repo_dir
        .join(".git/objects")
        .join(&commit[..2])
        .join(&commit[2..]);
    assert_eq!(
        object.metadata().unwrap().permissions().mode() & 0o777,
        0o440,
        "fixture must reproduce the Core-created private shared object"
    );
    let gate_uid = TEST_JOB_UID + 500;
    let job = job(Some(expected_build()));
    let target = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(job.r#ref.job.as_ref())
        .join("1");
    let intent = intent(&job, &target);
    let connection = seeded_connection(&job);
    let mut config = daemon_config(&runtime).unwrap();
    config
        .persona_uids
        .insert(job.persona, (gate_uid, gate_uid));
    config.core_uid = Some((TEST_CORE_UID, TEST_CORE_GID));
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let runtime_dir = Path::new(&runtime.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::platform::unix::set_owner(&runtime_dir, 0, TEST_CORE_GID).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o750)).unwrap();
    let mut diagnostics = vec![];
    let mut doctor = vec![];
    let mut preparation_config = config.clone();
    preparation_config.persona_uids.insert(job.persona, (0, 0));
    thala_daemon::worktree::ensure_worktree_created(
        &preparation_config,
        &connection,
        &job,
        &intent,
        &thala_domain::ids::CommitId::from(commit.clone()),
        thala_domain::job::JobIsolation::UidSeparated,
        &mut diagnostics,
        &mut doctor,
    )
    .unwrap();
    assert!(
        diagnostics.is_empty() && doctor.is_empty(),
        "{diagnostics:?} {doctor:?}"
    );
    // root 準備 worktree 後，與正式 launch 相同，必須先將它交付租約 UID。
    seed_builder_lease(&connection, &job, gate_uid);
    thala_daemon::uid_lease::lease_apply(&connection, &config, &job.r#ref).unwrap();
    let shown = Command::new("/usr/bin/setpriv")
        .args([
            "--clear-groups",
            "--reuid",
            &gate_uid.to_string(),
            "--regid",
            &gate_uid.to_string(),
            "--",
            "git",
            "-c",
            "safe.directory=*",
            "-C",
            target.to_str().unwrap(),
            "show",
            "HEAD:README.md",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("HOME", &runtime.paths.credential_source_home)
        .output()
        .unwrap();
    assert!(
        shown.status.success(),
        "gate UID cannot read shared ship HEAD: {}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert_eq!(
        object.metadata().unwrap().permissions().mode() & 0o7777,
        0o444
    );
    assert_eq!(
        object
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o755
    );
    assert!(!command(
        gate_uid,
        gate_uid,
        &["test", "-w", object.to_str().unwrap()]
    ));
}
