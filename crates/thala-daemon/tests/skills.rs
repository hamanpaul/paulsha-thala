#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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
use thala_domain::job::{JobRef, LaunchKind, LaunchRefusal};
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

#[test]
fn s9_4_cache_entry_content_matches_its_digest() {
    let runtime = runtime();
    let (root, cache_root) = roots(&runtime);
    let skill = create_skill(&root, "cache-race").unwrap();
    write_skill_file(&skill, "content.txt", b"before", false).unwrap();
    let facts = inspect_skill_directory(&skill, "cache-race");
    let first = cache_skill_directory(&skill, &facts, &cache_root).unwrap();
    assert!(matches!(first.validation, SkillValidation::Valid));
    fs::write(skill.join("content.txt"), b"after before scan cached").unwrap();
    let entry = cache_skill_directory(&skill, &facts, &cache_root).unwrap();
    assert!(matches!(entry.validation, SkillValidation::Valid));
    assert_eq!(
        fs::read(
            cache_root
                .join(entry.digest.to_string())
                .join("content.txt")
        )
        .unwrap(),
        b"after before scan cached"
    );
    assert_eq!(
        entry.digest,
        scan_skill_root(&root, &cache_root, Seq(2)).unwrap().entries[0].digest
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
        b"after before scan cached"
    );
    assert_eq!(
        fs::read(cache_root.join(digest.to_string()).join("content.txt")).unwrap(),
        b"after before scan cached"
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
