#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(target_os = "linux")]
use std::sync::mpsc;
#[cfg(target_os = "linux")]
use std::thread;
#[cfg(target_os = "linux")]
use std::time::Instant;
use std::time::Duration;

use common::skills::{
    create_dangling_directory_link, create_directory_link, create_skill,
    create_skill_with_manifest, current_owner, make_writable, run_bounded, write_skill_file,
};
use common::{launch_record, TestRuntime};
use thala_daemon::skills::{
    cache_skill_directory, copy_credentials, inspect_skill_directory, materialize_skills,
    scan_skill_root, skills_after,
};
#[cfg(target_os = "linux")]
use thala_domain::digest::Digest;
use thala_domain::ids::Seq;
use thala_domain::job::{FailureClass, JobOutcome, JobRef, LaunchKind, LaunchRefusal};
use thala_domain::projection::DoctorKind;
use thala_domain::skill::{SkillInvalidReason, SkillValidation};
use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

fn runtime() -> TestRuntime {
    TestRuntime::new().expect("WP6 TestRuntime setup")
}

fn test_job_ref(runtime: &TestRuntime) -> JobRef {
    launch_record(
        runtime,
        LaunchKind::Harness,
        Vec::new(),
        BTreeMap::new(),
        None,
    )
    .job
}

fn roots(runtime: &TestRuntime) -> (PathBuf, PathBuf) {
    (
        PathBuf::from(&runtime.paths.skills_root),
        PathBuf::from(&runtime.paths.skill_cache_root),
    )
}

fn materialize(
    runtime: &TestRuntime,
    snapshot: &thala_domain::skill::SkillListSnapshot,
    directory: &str,
) -> thala_domain::skill::MaterializationReceipt {
    let (_, cache_root) = roots(runtime);
    let skill_mount = runtime.root.path().join("skill-mounts").join(directory);
    materialize_skills(
        &cache_root,
        Path::new(&runtime.paths.skills_root),
        &skill_mount,
        test_job_ref(runtime),
        snapshot,
    )
    .expect("materialize pinned skill snapshot")
}

#[test]
fn s9_6_1_status_skill_list_equals_directory() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "valid-a").unwrap();
    create_skill(&root, "valid-b").unwrap();
    create_skill(&root, "valid-c").unwrap();
    fs::create_dir(root.join("missing-skill-md")).unwrap();
    create_skill_with_manifest(
        &root,
        "missing-name",
        "---\ndescription: missing name\n---\n",
    )
    .unwrap();
    create_skill_with_manifest(
        &root,
        "name-mismatch",
        "---\nname: another-name\ndescription: mismatch\n---\n",
    )
    .unwrap();
    create_dangling_directory_link(&root, "dangling").unwrap();

    let snapshot = scan_skill_root(&root, &cache_root, Seq(10)).unwrap();
    assert_eq!(snapshot.entries.len(), 7);
    assert_eq!(snapshot.valid_digests().len(), 3);
    assert_eq!(
        snapshot
            .entries
            .iter()
            .filter(|entry| matches!(entry.validation, SkillValidation::Invalid { .. }))
            .count(),
        4
    );
    for (name, reason) in [
        ("missing-skill-md", "缺 SKILL.md"),
        ("missing-name", "缺名稱"),
        ("name-mismatch", "名稱與目錄不一致"),
        ("dangling", "symlink 目標不存在"),
    ] {
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert_eq!(
            entry.validation,
            SkillValidation::Invalid {
                reason: reason.into()
            }
        );
        assert!(!snapshot.valid_digests().contains(&entry.digest));
    }
    assert_eq!(
        snapshot.list_digest(),
        thala_domain::skill::SkillListSnapshot {
            entries: snapshot.entries.clone(),
            scanned_seq: Seq(999),
        }
        .list_digest()
    );
}

#[test]
fn s9_2_manifest_single_line_yaml_strings_follow_scalar_semantics() {
    let runtime = runtime();
    let (root, _) = roots(&runtime);
    let inline_comment = create_skill_with_manifest(
        &root,
        "alpha",
        "---\nname: alpha # manifest label\ndescription: A useful skill # trailing note\n---\n",
    )
    .unwrap();
    let quoted_hash = create_skill_with_manifest(
        &root,
        "quoted-hash",
        "---\nname: quoted-hash\ndescription: \"keeps # inside the value\" # trailing note\n---\n",
    )
    .unwrap();
    let comment_only = create_skill_with_manifest(
        &root,
        "comment-only",
        "---\nname: comment-only\ndescription: # not a description\n---\n",
    )
    .unwrap();
    let collection = create_skill_with_manifest(
        &root,
        "collection",
        "---\nname: collection\ndescription: [a, b]\n---\n",
    )
    .unwrap();

    let alpha = thala_daemon::skills::inspect_skill_directory(&inline_comment, "alpha");
    let quoted = thala_daemon::skills::inspect_skill_directory(&quoted_hash, "quoted-hash");
    let empty = thala_daemon::skills::inspect_skill_directory(&comment_only, "comment-only");
    let non_string = thala_daemon::skills::inspect_skill_directory(&collection, "collection");
    assert_eq!(
        thala_domain::skill::validate_skill_directory(&alpha).validation,
        SkillValidation::Valid
    );
    assert_eq!(alpha.frontmatter_name.as_deref(), Some("alpha"));
    assert_eq!(
        alpha.frontmatter_description.as_deref(),
        Some("A useful skill")
    );
    assert_eq!(quoted.frontmatter_description.as_deref(), Some("keeps # inside the value"));
    for facts in [empty, non_string] {
        assert!(matches!(
            thala_domain::skill::validate_skill_directory(&facts).validation,
            SkillValidation::Invalid { .. }
        ));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s9_4_test_process_output_reaping_kills_descendants_on_parent_exit() {
    let runtime = runtime();
    let child_pid_path = runtime.root.path().join("descendant.pid");
    let command_text = format!(
        "sleep 3 & echo $! > '{}'\nexit 0",
        child_pid_path.display()
    );
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(command_text)
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    let started = Instant::now();
    let output = run_bounded(command, Duration::from_millis(500)).unwrap();
    assert!(output.status.success());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "output reaping outlived the shared deadline: {:?}",
        started.elapsed()
    );
    let descendant_pid = fs::read_to_string(&child_pid_path).unwrap();
    assert!(
        common::poll_until(Duration::from_secs(1), || {
            !Path::new("/proc").join(descendant_pid.trim()).exists()
        }),
        "descendant {} remained after bounded output reaping",
        descendant_pid.trim()
    );
}

#[test]
fn s9_4_materialized_bytes_match_pinned_digest_and_survive_store_update() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "pinned").unwrap();
    write_skill_file(&skill, "prompts/review.md", b"review v1\n", false).unwrap();
    let pinned = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let pinned_digest = pinned.entries[0].digest;

    fs::write(skill.join("prompts/review.md"), b"review v2\n").unwrap();
    let receipt = materialize(&runtime, &pinned, "attempt-one");
    assert!(receipt.all_match);
    assert_eq!(receipt.skills, vec![("pinned".into(), pinned_digest)]);
    let mount = runtime.root.path().join("skill-mounts/attempt-one/pinned");
    assert_eq!(
        fs::read(mount.join("prompts/review.md")).unwrap(),
        b"review v1\n"
    );
    let after_source_update = scan_skill_root(&root, &cache_root, Seq(2)).unwrap();
    assert_ne!(after_source_update.entries[0].digest, pinned_digest);
    assert_eq!(
        fs::read(mount.join("prompts/review.md")).unwrap(),
        b"review v1\n"
    );
}

#[test]
fn s9_4_cache_missing_refuses_launch() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "missing-cache").unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let pinned_cache = cache_root.join(snapshot.entries[0].digest.to_string());
    make_writable(&pinned_cache).unwrap();
    fs::remove_dir_all(pinned_cache).unwrap();
    let skill_mount = runtime.root.path().join("skill-mounts/missing-cache");
    assert_eq!(
        materialize_skills(
            &cache_root,
            &root,
            &skill_mount,
            test_job_ref(&runtime),
            &snapshot,
        ),
        Err(LaunchRefusal::PinnedSnapshotMissing)
    );
    assert!(!skill_mount.exists());
}

#[test]
fn s9_6_rescan_without_change_writes_no_snapshot() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "stable").unwrap();
    let connection = thala_store::connection::open_in_memory().unwrap();
    // Five pre-dispatch scans plus one explicit refresh, all with unchanged content.
    for scanned in 1..=6 {
        let snapshot = scan_skill_root(&root, &cache_root, Seq(scanned)).unwrap();
        thala_store::write::insert_snapshot_if_changed(
            &connection,
            SnapshotKind::SkillList,
            SnapshotBody::SkillList(snapshot),
            100 + scanned,
        )
        .unwrap();
    }
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM snapshots WHERE kind='skill_list'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    let observed: i64 = connection
        .query_row(
            "SELECT observed_unix FROM scan_freshness WHERE kind='skill_list'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(observed, 106);
}

#[test]
fn s9_6_scan_root_is_injected_never_real_home() {
    const CHILD: &str = "THALA_WP9_SCAN_ROOT_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let root = PathBuf::from(std::env::var_os("THALA_WP9_SKILLS_ROOT").unwrap());
        let cache = PathBuf::from(std::env::var_os("THALA_WP9_CACHE_ROOT").unwrap());
        let poison = PathBuf::from(std::env::var_os("THALA_WP9_POISON_HOME").unwrap());
        let snapshot = scan_skill_root(&root, &cache, Seq(1)).unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].name, "injected-only");
        assert!(!snapshot.entries.iter().any(|entry| entry.name == "poison"));
        assert!(poison.join(".agents/skills/poison").exists());
        return;
    }

    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "injected-only").unwrap();
    let poison = runtime.root.path().join("poison-home");
    create_skill(&poison.join(".agents/skills"), "poison").unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("--exact")
        .arg("s9_6_scan_root_is_injected_never_real_home")
        .arg("--nocapture")
        .env_clear()
        .env(CHILD, "1")
        .env("HOME", &poison)
        .env("USERPROFILE", &poison)
        .env("THALA_WP9_SKILLS_ROOT", &root)
        .env("THALA_WP9_CACHE_ROOT", &cache_root)
        .env("THALA_WP9_POISON_HOME", &poison);
    let output = run_bounded(command, Duration::from_secs(10)).unwrap();
    assert!(
        output.status.success(),
        "isolated scanner child failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn s9_4_job_home_contains_only_listed_credentials() {
    let runtime = runtime();
    let source = runtime.root.path().join("credential-source");
    let first_home = runtime.root.path().join("job-home/attempt-one");
    let empty_home = runtime.root.path().join("job-home/attempt-two");
    let keychain_home = runtime.root.path().join("job-home/attempt-three");
    fs::create_dir_all(source.join(".codex")).unwrap();
    fs::create_dir_all(source.join(".claude")).unwrap();
    fs::write(source.join(".codex/auth.json"), b"listed credential").unwrap();
    fs::write(source.join(".claude/other.json"), b"not listed").unwrap();
    let job = test_job_ref(&runtime);
    let owner = current_owner();

    let copied = copy_credentials(
        &source,
        &first_home,
        &[".codex/auth.json".into()],
        job.clone(),
        owner,
    )
    .unwrap();
    assert!(copied.is_empty());
    assert_eq!(
        fs::read(first_home.join(".codex/auth.json")).unwrap(),
        b"listed credential"
    );
    assert!(!first_home.join(".claude/other.json").exists());
    let files = fs::read_dir(&first_home)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(files, vec![std::ffi::OsString::from(".codex")]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(first_home.join(".codex/auth.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    copy_credentials(&source, &empty_home, &[], job.clone(), owner).unwrap();
    assert_eq!(fs::read_dir(&empty_home).unwrap().count(), 0);
    let missing = copy_credentials(
        &source,
        &keychain_home,
        &[".claude/.credentials.json".into()],
        job.clone(),
        owner,
    )
    .unwrap();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].kind, DoctorKind::CredentialNotCopied);
    assert_eq!(missing[0].job, Some(job));
    assert_eq!(missing[0].detail, "憑證以指向取代複製");
    assert_eq!(fs::read_dir(&keychain_home).unwrap().count(), 0);
}

#[test]
fn s9_4_excluded_files_never_materialized() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "excluded").unwrap();
    write_skill_file(&skill, ".git/config", b"git metadata", false).unwrap();
    write_skill_file(&skill, "__pycache__/x.cpython-312.pyc", b"compiled", false).unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let digest = snapshot.entries[0].digest;
    let cache = cache_root.join(digest.to_string());
    assert!(!cache.join(".git/config").exists());
    assert!(!cache.join("__pycache__/x.cpython-312.pyc").exists());
    let receipt = materialize(&runtime, &snapshot, "excluded-attempt");
    let mounted = runtime
        .root
        .path()
        .join("skill-mounts/excluded-attempt/excluded");
    assert_eq!(receipt.skills, vec![("excluded".into(), digest)]);
    assert!(!mounted.join(".git/config").exists());
    assert!(!mounted.join("__pycache__/x.cpython-312.pyc").exists());

    make_writable(&mounted).unwrap();
    write_skill_file(
        &mounted,
        "__pycache__/new.pyc",
        b"created at runtime",
        false,
    )
    .unwrap();
    assert_ne!(
        skills_after(
            &runtime.root.path().join("skill-mounts/excluded-attempt"),
            &receipt.skills
        )
        .unwrap(),
        receipt.skills
    );
}

#[cfg(unix)]
#[test]
fn linux_s9_4_materialized_internal_symlink_is_not_equal_to_pinned_files() {
    let runtime = runtime();
    let (root, _) = roots(&runtime);
    let skill = create_skill(&root, "same-bytes").unwrap();
    write_skill_file(&skill, "a.txt", b"same bytes", false).unwrap();
    write_skill_file(&skill, "b.txt", b"same bytes", false).unwrap();
    let snapshot = scan_skill_root(&root, &roots(&runtime).1, Seq(1)).unwrap();
    let receipt = materialize(&runtime, &snapshot, "replace-with-link");
    let mount = runtime
        .root
        .path()
        .join("skill-mounts/replace-with-link/same-bytes");
    make_writable(&mount).unwrap();
    fs::remove_file(mount.join("a.txt")).unwrap();
    common::skills::create_file_link(&mount.join("b.txt"), &mount.join("a.txt")).unwrap();

    assert!(skills_after(
        &runtime.root.path().join("skill-mounts/replace-with-link"),
        &receipt.skills
    )
    .is_err());
}

#[cfg(unix)]
#[test]
fn linux_s9_4_cache_internal_symlink_is_quarantined_and_rebuilt() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "cache-link").unwrap();
    write_skill_file(&skill, "a.txt", b"same bytes", false).unwrap();
    write_skill_file(&skill, "b.txt", b"same bytes", false).unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let digest = snapshot.entries[0].digest;
    let cache = cache_root.join(digest.to_string());
    make_writable(&cache).unwrap();
    fs::remove_file(cache.join("a.txt")).unwrap();
    common::skills::create_file_link(&cache.join("b.txt"), &cache.join("a.txt")).unwrap();

    let receipt = materialize(&runtime, &snapshot, "repair-link-cache");
    assert!(receipt.all_match);
    assert_eq!(receipt.skills, vec![("cache-link".into(), digest)]);
    let mounted = runtime
        .root
        .path()
        .join("skill-mounts/repair-link-cache/cache-link");
    assert!(!fs::symlink_metadata(mounted.join("a.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(mounted.join("a.txt")).unwrap(), b"same bytes");
}

#[test]
fn s9_4_cache_entry_content_matches_its_digest() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "cache-race").unwrap();
    write_skill_file(&skill, "content.txt", b"before", false).unwrap();
    let facts = inspect_skill_directory(&skill, "cache-race");
    let sync = cache_root.join(".test-sync/cache-race");
    fs::create_dir_all(&sync).unwrap();
    let source = skill.clone();
    let cache = cache_root.clone();
    let facts_for_worker = facts.clone();
    let (sender, receiver) = mpsc::channel();
    let worker = thread::spawn(move || {
        let result = cache_skill_directory(&source, &facts_for_worker, &cache);
        sender.send(result).unwrap();
    });
    assert!(
        common::poll_until(Duration::from_secs(5), || sync.join("ready").exists()),
        "cache worker did not reach the post-scan synchronization point"
    );
    fs::write(skill.join("content.txt"), b"after scan before copy").unwrap();
    fs::write(sync.join("continue"), b"copy now").unwrap();
    let entry = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("cache worker must finish within its deadline")
        .unwrap();
    worker.join().unwrap();
    fs::remove_dir_all(cache_root.join(".test-sync")).unwrap();
    assert!(matches!(entry.validation, SkillValidation::Valid));
    let cache_facts = inspect_skill_directory(
        &cache_root.join(entry.digest.to_string()),
        "cache-race",
    );
    let actual_digest = thala_domain::skill::skill_content_digest(&cache_facts.files);
    assert_eq!(entry.digest, actual_digest);
    assert_eq!(
        cache_root.join(entry.digest.to_string()).file_name().unwrap(),
        std::ffi::OsString::from(actual_digest.to_string())
    );
    assert_eq!(
        fs::read(
            cache_root
                .join(entry.digest.to_string())
                .join("content.txt")
        )
        .unwrap(),
        b"after scan before copy"
    );

    let snapshot = scan_skill_root(&root, &cache_root, Seq(3)).unwrap();
    let digest = snapshot.entries[0].digest;
    let corrupt_file = cache_root.join(digest.to_string()).join("content.txt");
    make_writable(&corrupt_file).unwrap();
    fs::write(&corrupt_file, b"corrupt cached snapshot").unwrap();
    let receipt = materialize(&runtime, &snapshot, "cache-repair");
    assert!(receipt.all_match);
    assert_eq!(
        fs::read(
            runtime
                .root
                .path()
                .join("skill-mounts/cache-repair/cache-race/content.txt")
        )
        .unwrap(),
        b"after scan before copy"
    );
    assert_eq!(
        fs::read(cache_root.join(digest.to_string()).join("content.txt")).unwrap(),
        b"after scan before copy"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s9_4_wrapper_skill_file_mutation_is_input_mutation() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "wrapper-mutation").unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let mut launch = common::gate_launch(&runtime, "true");
    let skill_mount = runtime.root.path().join("skill-mounts/wrapper-skill-mutation");
    launch.skill_mount = skill_mount.to_string_lossy().into_owned();
    let receipt = materialize_skills(
        &cache_root,
        &root,
        &skill_mount,
        launch.job.clone(),
        &snapshot,
    )
    .unwrap();
    launch.materialized_skills = receipt.skills;
    let marker = skill_mount.join("wrapper-mutation/SKILL.md");
    launch.kind = thala_domain::job::LaunchKind::Gate {
        gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"mutate-skill")),
        command: format!(
            "chmod u+w '{}' && printf 'changed\\n' > '{}'",
            marker.display(),
            marker.display()
        ),
        required_environment: String::new(),
        runner: None,
    };
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("wrapper-skill-mutation");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_ne!(terminal.skills_after, launch.materialized_skills);
    assert_eq!(
        wrapper_outcome(&runtime_dir, &launch, &terminal),
        JobOutcome::Failed(FailureClass::InputMutation)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s9_4_wrapper_new_pyc_is_input_mutation() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "wrapper-pyc").unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let mut launch = common::gate_launch(&runtime, "true");
    let skill_mount = runtime.root.path().join("skill-mounts/wrapper-new-pyc");
    launch.skill_mount = skill_mount.to_string_lossy().into_owned();
    let receipt = materialize_skills(
        &cache_root,
        &root,
        &skill_mount,
        launch.job.clone(),
        &snapshot,
    )
    .unwrap();
    launch.materialized_skills = receipt.skills;
    let skill_dir = skill_mount.join("wrapper-pyc");
    let pyc = skill_dir.join("__pycache__/new.pyc");
    launch.kind = thala_domain::job::LaunchKind::Gate {
        gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"new-pyc")),
        command: format!(
            "chmod u+w '{}' && mkdir -p '{}' && printf 'compiled' > '{}'",
            skill_dir.display(),
            pyc.parent().unwrap().display(),
            pyc.display()
        ),
        required_environment: String::new(),
        runner: None,
    };
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("wrapper-new-pyc");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_ne!(terminal.skills_after, launch.materialized_skills);
    assert_eq!(
        wrapper_outcome(&runtime_dir, &launch, &terminal),
        JobOutcome::Failed(FailureClass::InputMutation)
    );
}

#[cfg(windows)]
#[test]
fn windows_s9_4_wrapper_unchanged_exe_matches_materialized_digest() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "wrapper-exe").unwrap();
    write_skill_file(&skill, "scripts/tool.exe", b"opaque executable fixture", false).unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let mut launch = common::gate_launch(&runtime, "Write-Output wrapper-skill-check");
    let skill_mount = runtime.root.path().join("skill-mounts/wrapper-unchanged-exe");
    launch.skill_mount = skill_mount.to_string_lossy().into_owned();
    let receipt = materialize_skills(
        &cache_root,
        &root,
        &skill_mount,
        launch.job.clone(),
        &snapshot,
    )
    .unwrap();
    launch.materialized_skills = receipt.skills;
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("wrapper-unchanged-exe");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.skills_after, launch.materialized_skills);
}

fn wrapper_outcome(
    runtime_dir: &Path,
    launch: &thala_domain::job::LaunchRecord,
    terminal: &thala_domain::job::TerminalRecord,
) -> JobOutcome {
    let runtime: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    thala_domain::agent::job_result_from_terminal(
        launch,
        &runtime,
        Some(terminal),
        None,
        &Default::default(),
        false,
        &[],
        &Default::default(),
        Seq(1),
    )
    .outcome
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn linux_s9_4_uid_separated_owner_change_is_input_mutation() {
    use std::os::unix::fs::MetadataExt;

    let runtime = TestRuntime::new_root_mode().unwrap();
    let (root, cache_root) = roots(&runtime);
    create_skill(&root, "owner-check").unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let skill_mount = runtime.root.path().join("skill-mounts/owner-check");
    let job = test_job_ref(&runtime);
    let receipt = materialize_skills(
        &cache_root,
        &root,
        &skill_mount,
        job,
        &snapshot,
    )
    .unwrap();
    let manifest = skill_mount.join("owner-check/SKILL.md");
    let before = fs::metadata(&manifest).unwrap();
    let bytes = fs::read(&manifest).unwrap();
    thala_daemon::platform::unix::set_owner(
        &manifest,
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    )
    .unwrap();
    let after = fs::metadata(&manifest).unwrap();
    assert_eq!(bytes, fs::read(&manifest).unwrap());
    assert_eq!(before.permissions(), after.permissions());
    assert_eq!(after.uid(), common::TEST_JOB_UID);
    assert_eq!(after.gid(), common::TEST_JOB_GID);

    // SameUidOptIn and Windows intentionally compare content/path/executable bits only.
    let mut same_uid = common::gate_launch(&runtime, "true");
    same_uid.skill_mount = skill_mount.to_string_lossy().into_owned();
    same_uid.materialized_skills = receipt.skills.clone();
    same_uid.isolation = thala_domain::job::JobIsolation::SameUidOptIn;
    let same_uid_dir = PathBuf::from(&runtime.paths.runtime_root).join("owner-check-same-uid");
    let same_uid_path = common::write_launch(&same_uid_dir, &same_uid).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let same_uid_terminal = common::run_wrapper(&same_uid_path, &config).unwrap();
    assert_eq!(same_uid_terminal.skills_after, same_uid.materialized_skills);

    let mut separated = same_uid;
    separated.isolation = thala_domain::job::JobIsolation::UidSeparated;
    separated.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    let separated_dir = PathBuf::from(&runtime.paths.runtime_root).join("owner-check-uid-separated");
    let separated_path = common::write_launch(&separated_dir, &separated).unwrap();
    let terminal = common::run_wrapper(&separated_path, &config).unwrap();
    assert_ne!(terminal.skills_after, separated.materialized_skills);
    assert_eq!(
        wrapper_outcome(&separated_dir, &separated, &terminal),
        JobOutcome::Failed(FailureClass::InputMutation)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_s9_4_materialized_script_keeps_executable_bit_and_runs() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "executable").unwrap();
    write_skill_file(
        &skill,
        "scripts/tool",
        b"#!/bin/sh\nprintf 'ran\\n'\n",
        true,
    )
    .unwrap();
    write_skill_file(&skill, "README.md", b"read me", false).unwrap();
    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let receipt = materialize(&runtime, &snapshot, "executable-attempt");
    let mount = runtime
        .root
        .path()
        .join("skill-mounts/executable-attempt/executable");
    let materialized_tool = mount.join("scripts/tool");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&materialized_tool)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
        assert_eq!(
            fs::metadata(mount.join("README.md"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o444
        );
    }
    let mut command = Command::new(materialized_tool);
    command.current_dir(mount.join("scripts")).env_clear();
    let output = run_bounded(command, Duration::from_secs(5)).unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ran\n");
    assert!(receipt.all_match);
    let mut without_execute_bit = inspect_skill_directory(&skill, "executable").files;
    for file in &mut without_execute_bit {
        if file.path == "scripts/tool" {
            file.executable = false;
        }
    }
    assert_ne!(
        snapshot_digest(&receipt.skills),
        thala_domain::skill::skill_content_digest(&without_execute_bit)
    );
}

#[cfg(target_os = "linux")]
fn snapshot_digest(skills: &[(String, Digest)]) -> Digest {
    skills[0].1
}

fn entry_symlink_contract(runtime: &TestRuntime) {
    let (root, cache_root) = roots(runtime);
    let outside = runtime.root.path().join("outside-skills");
    let a = create_skill(&outside, "a").unwrap();
    create_directory_link(&a, &root.join("a")).unwrap();

    let c = create_skill(&outside, "c").unwrap();
    let nested_target = c.join("nested-target");
    fs::create_dir_all(&nested_target).unwrap();
    write_skill_file(&nested_target, "inside.txt", b"inside", false).unwrap();
    create_directory_link(&nested_target, &c.join("nested-link")).unwrap();
    create_directory_link(&c, &root.join("c")).unwrap();

    let d = create_skill(&outside, "d").unwrap();
    let escape = runtime.root.path().join("outside-entry");
    fs::create_dir_all(&escape).unwrap();
    write_skill_file(&escape, "escaped.txt", b"outside", false).unwrap();
    create_directory_link(&escape, &d.join("escape")).unwrap();
    create_directory_link(&d, &root.join("d")).unwrap();

    let b = create_skill(&root, "b").unwrap();
    #[cfg(unix)]
    common::skills::create_file_link(&escape.join("escaped.txt"), &b.join("escape.txt")).unwrap();
    #[cfg(windows)]
    create_directory_link(&escape, &b.join("escape-dir")).unwrap();

    let snapshot = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    for name in ["a", "c"] {
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert_eq!(entry.validation, SkillValidation::Valid);
    }
    for name in ["b", "d"] {
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert_eq!(
            entry.validation,
            SkillValidation::Invalid {
                reason: "symlink 指向 skill 目錄外".into()
            }
        );
        if let SkillValidation::Invalid { reason } = &entry.validation {
            assert!(!reason.contains(&escape.display().to_string()));
        }
    }
    let receipt = materialize(runtime, &snapshot, "symlink-attempt");
    assert_eq!(
        receipt
            .skills
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "c"]
    );
    assert_eq!(
        fs::read(
            runtime
                .root
                .path()
                .join("skill-mounts/symlink-attempt/c/nested-link/inside.txt")
        )
        .unwrap(),
        b"inside"
    );
}

#[cfg(unix)]
#[test]
fn linux_s9_2_entry_symlink_outside_root_valid_nested_escape_invalid() {
    entry_symlink_contract(&runtime());
}

#[cfg(windows)]
#[test]
fn windows_s9_2_entry_symlink_outside_root_valid_nested_escape_invalid() {
    entry_symlink_contract(&runtime());
}

fn thin_skill_pin_contract(runtime: &TestRuntime) {
    let (root, cache_root) = roots(runtime);
    let plugin = runtime.root.path().join("plugin-source");
    let source = write_skill_file(
        &plugin,
        "prompts/review.md",
        b"review instructions v1",
        false,
    )
    .unwrap();
    let thin = create_skill(&root, "thin").unwrap();
    write_skill_file(
        &thin,
        "prompts/review.md",
        &fs::read(&source).unwrap(),
        false,
    )
    .unwrap();
    let pinned = scan_skill_root(&root, &cache_root, Seq(1)).unwrap();
    let old_digest = pinned.entries[0].digest;
    let old_receipt = materialize(runtime, &pinned, "thin-attempt-one");
    let old_prompt = runtime
        .root
        .path()
        .join("skill-mounts/thin-attempt-one/thin/prompts/review.md");
    assert_eq!(fs::read(&old_prompt).unwrap(), b"review instructions v1");

    fs::write(&source, b"review instructions v2").unwrap();
    fs::write(thin.join("prompts/review.md"), fs::read(&source).unwrap()).unwrap();
    let updated = scan_skill_root(&root, &cache_root, Seq(2)).unwrap();
    assert_ne!(updated.entries[0].digest, old_digest);
    assert_eq!(fs::read(&old_prompt).unwrap(), b"review instructions v1");
    assert_eq!(
        skills_after(
            Path::new(&runtime.root.path().join("skill-mounts/thin-attempt-one")),
            &old_receipt.skills
        )
        .unwrap(),
        old_receipt.skills
    );
    let new_receipt = materialize(runtime, &updated, "thin-attempt-two");
    assert_eq!(
        fs::read(
            runtime
                .root
                .path()
                .join("skill-mounts/thin-attempt-two/thin/prompts/review.md")
        )
        .unwrap(),
        b"review instructions v2"
    );
    assert_ne!(new_receipt.skills[0].1, old_receipt.skills[0].1);

    let escaped = create_skill(&root, "thin-escape").unwrap();
    create_directory_link(&plugin.join("prompts"), &escaped.join("prompts")).unwrap();
    let escaped_snapshot = scan_skill_root(&root, &cache_root, Seq(3)).unwrap();
    let invalid = escaped_snapshot
        .entries
        .iter()
        .find(|entry| entry.name == "thin-escape")
        .unwrap();
    assert_eq!(
        invalid.validation,
        SkillValidation::Invalid {
            reason: thala_domain::skill::skill_invalid_text(SkillInvalidReason::TargetOutsideRoot)
                .into()
        }
    );
}

#[cfg(unix)]
#[test]
fn linux_s9_7_thin_skill_vendored_content_pinned_across_source_update() {
    thin_skill_pin_contract(&runtime());
}

#[cfg(windows)]
#[test]
fn windows_s9_7_thin_skill_vendored_content_pinned_across_source_update() {
    thin_skill_pin_contract(&runtime());
}
