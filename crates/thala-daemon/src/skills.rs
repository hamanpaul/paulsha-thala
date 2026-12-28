use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "test-support")]
use std::time::{Duration, Instant};

use thala_domain::digest::Digest;
use thala_domain::ids::Seq;
use thala_domain::job::{JobRef, LaunchRefusal};
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::skill::{
    skill_content_digest, validate_skill_directory, MaterializationReceipt, SkillDirectoryFacts,
    SkillFileFacts, SkillListEntry, SkillListSnapshot, SkillSourceRecord, SkillValidation,
};
use unicode_normalization::UnicodeNormalization;

static TEMPORARY_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct SkillCollection {
    facts: SkillDirectoryFacts,
    sources: BTreeMap<String, PathBuf>,
}

#[derive(Default)]
struct WalkState {
    files: Vec<SkillFileFacts>,
    sources: BTreeMap<String, PathBuf>,
    symlink_dangling: bool,
    symlink_outside_root: bool,
    unreadable: bool,
    directory_stack: Vec<PathBuf>,
}

fn sorted_children(directory: &Path) -> io::Result<Vec<OsString>> {
    let mut names = fs::read_dir(directory)?
        .map(|entry| entry.map(|child| child.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}

/// Inspect one skills-root entry, following only symlinks that remain inside the resolved entry.
pub fn inspect_skill_directory(entry_path: &Path, dir_name: &str) -> SkillDirectoryFacts {
    collect_skill_directory(entry_path, dir_name).facts
}

/// Scan direct children, retain invalid entries, and ensure every valid digest has a cache entry.
pub fn scan_skill_root(
    skills_root: &Path,
    skill_cache_root: &Path,
    scanned_seq: Seq,
) -> io::Result<SkillListSnapshot> {
    let root = fs::canonicalize(skills_root)?;
    let (scan_root, source) = generation_scan_root(&root)?;
    fs::create_dir_all(skill_cache_root)?;
    let children = sorted_children(&scan_root)?;

    let mut entries = Vec::with_capacity(children.len());
    for child in children {
        if child == ".complete" {
            continue;
        }
        let Some(name) = child.to_str() else {
            let mut facts = empty_facts(child.to_string_lossy().into_owned());
            facts.unreadable = true;
            entries.push(validate_skill_directory(&facts));
            continue;
        };
        let path = scan_root.join(&child);
        let facts = inspect_skill_directory(&path, name);
        let entry = cache_skill_directory(&path, &facts, skill_cache_root)?;
        entries.push(entry);
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(SkillListSnapshot {
        entries,
        scanned_seq,
        source,
    })
}

/// Whether the current skill generation is complete enough to adopt. Plain local roots have no
/// generation link and remain valid; a `current` link must satisfy the same marker checks as the
/// scanner before Core is allowed to replace its last completed snapshot.
pub fn skill_generation_complete(skills_root: &Path) -> bool {
    fs::canonicalize(skills_root)
        .and_then(|root| generation_scan_root(&root).map(|_| ()))
        .is_ok()
}

/// Resolve a completed generation when the stable skill root has a `current` link. A plain root
/// remains supported for local deployments and existing M3 fixtures.
fn generation_scan_root(root: &Path) -> io::Result<(PathBuf, Option<SkillSourceRecord>)> {
    let current = root.join("current");
    let target = match fs::read_link(&current) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((root.to_path_buf(), None))
        }
        Err(error) => return Err(error),
    };
    if target.is_absolute()
        || target.components().count() != 1
        || !target
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(invalid_data(
            "skill current link must name one relative generation",
        ));
    }
    let generation = target
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.starts_with("gen-") && name.len() > "gen-".len())
        .ok_or_else(|| invalid_data("skill current link must name a gen-* directory"))?
        .to_owned();
    let generation_root = fs::canonicalize(root.join(&target))?;
    if generation_root.parent() != Some(root) {
        return Err(invalid_data(
            "skill current generation escaped the stable root",
        ));
    }
    let complete = generation_root.join(".complete");
    let metadata = fs::symlink_metadata(&complete).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            invalid_data("skill generation has no complete marker")
        } else {
            error
        }
    })?;
    if !metadata.file_type().is_file() {
        return Err(invalid_data(
            "skill generation complete marker is not a regular file",
        ));
    }
    let (marker, _) = open_file_nofollow(&complete)?;
    Ok((
        generation_root,
        Some(SkillSourceRecord {
            generation,
            complete_marker: Some(crate::envelope_io::json_byte_array_digest(marker)?),
        }),
    ))
}

/// Populate a content-addressed cache from the scanned file list and hash the copied bytes again.
pub fn cache_skill_directory(
    entry_path: &Path,
    facts: &SkillDirectoryFacts,
    skill_cache_root: &Path,
) -> io::Result<SkillListEntry> {
    let initially_valid = validate_skill_directory(facts);
    if !matches!(initially_valid.validation, SkillValidation::Valid) {
        return Ok(initially_valid);
    }

    let fresh = collect_skill_directory(entry_path, &facts.dir_name);
    let current_entry = validate_skill_directory(&fresh.facts);
    if !matches!(current_entry.validation, SkillValidation::Valid) {
        return Ok(current_entry);
    }
    #[cfg(feature = "test-support")]
    wait_for_cache_test_sync(skill_cache_root, &fresh.facts.dir_name)?;
    fs::create_dir_all(skill_cache_root)?;

    let wanted_digest = current_entry.digest;
    let wanted_path = skill_cache_root.join(wanted_digest.to_string());
    if verify_cache_entry(&wanted_path, wanted_digest).unwrap_or(false) {
        return Ok(current_entry);
    }
    if path_exists(&wanted_path) {
        quarantine_path(&wanted_path, skill_cache_root)?;
    }

    let canonical_entry = fs::canonicalize(entry_path)?;
    let temporary = create_unique_directory(skill_cache_root, ".tmp")?;
    let copy_result = (|| {
        for file in &fresh.facts.files {
            validate_relative_file_path(&file.path)?;
            let source = fresh.sources.get(&file.path).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "scanned skill file disappeared")
            })?;
            let source = fs::canonicalize(source)?;
            if !canonical_path_within(&canonical_entry, &source)? {
                return Err(invalid_data("skill symlink target escaped its entry"));
            }
            let (mut input, metadata) = open_file_nofollow(&source)?;
            let executable = executable(&metadata);
            let target = join_relative(&temporary, &file.path)?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            io::copy(&mut input, &mut output)?;
            output.flush()?;
            set_file_mode(&target, executable)?;
        }
        Ok(())
    })();
    if let Err(error) = copy_result {
        let _ = fs::remove_dir_all(&temporary);
        if error.kind() == io::ErrorKind::NotFound {
            let mut unreadable = fresh.facts;
            unreadable.unreadable = true;
            return Ok(validate_skill_directory(&unreadable));
        }
        return Err(error);
    }

    let cached_facts =
        inspect_directory_without_symlinks(&temporary, &fresh.facts.dir_name, false)?;
    if cached_facts
        .files
        .iter()
        .any(|file| excluded_skill_path(&file.path))
    {
        let _ = remove_readonly_tree(&temporary);
        return Err(invalid_data(
            "temporary skill snapshot contains an excluded file",
        ));
    }
    let cached_entry = validate_skill_directory(&cached_facts);
    if !matches!(cached_entry.validation, SkillValidation::Valid) {
        let _ = remove_readonly_tree(&temporary);
        return Ok(cached_entry);
    }
    let digest = skill_content_digest(&cached_facts.files);
    let final_path = skill_cache_root.join(digest.to_string());
    if path_exists(&final_path) {
        if verify_cache_entry(&final_path, digest).unwrap_or(false) {
            fs::remove_dir_all(&temporary)?;
        } else {
            quarantine_path(&final_path, skill_cache_root)?;
            make_tree_readonly(&temporary)?;
            fs::rename(&temporary, &final_path)?;
        }
    } else {
        make_tree_readonly(&temporary)?;
        match fs::rename(&temporary, &final_path) {
            Ok(()) => {}
            Err(error) if path_exists(&final_path) => {
                let _ = remove_readonly_tree(&temporary);
                if !verify_cache_entry(&final_path, digest).unwrap_or(false) {
                    return Err(error);
                }
            }
            Err(error) => {
                let _ = remove_readonly_tree(&temporary);
                return Err(error);
            }
        }
    }

    let mut entry = validate_skill_directory(&cached_facts);
    entry.digest = digest;
    Ok(entry)
}

/// Copy all valid entries in the pinned list from cache into a per-job skill mount.
pub fn materialize_skills(
    skill_cache_root: &Path,
    skills_root: &Path,
    skill_mount: &Path,
    job: JobRef,
    snapshot: &SkillListSnapshot,
) -> Result<MaterializationReceipt, LaunchRefusal> {
    materialize_skills_with_root_access(
        skill_cache_root,
        skills_root,
        skill_mount,
        job,
        snapshot,
        false,
    )
}

/// Container launches keep the attempt root private until the active UID lease grants its group.
pub(crate) fn materialize_skills_private(
    skill_cache_root: &Path,
    skills_root: &Path,
    skill_mount: &Path,
    job: JobRef,
    snapshot: &SkillListSnapshot,
) -> Result<MaterializationReceipt, LaunchRefusal> {
    materialize_skills_with_root_access(
        skill_cache_root,
        skills_root,
        skill_mount,
        job,
        snapshot,
        true,
    )
}

fn materialize_skills_with_root_access(
    skill_cache_root: &Path,
    skills_root: &Path,
    skill_mount: &Path,
    job: JobRef,
    snapshot: &SkillListSnapshot,
    private_root: bool,
) -> Result<MaterializationReceipt, LaunchRefusal> {
    let existed = path_exists(skill_mount);
    let result = materialize_skills_inner(
        skill_cache_root,
        skills_root,
        skill_mount,
        &job,
        snapshot,
        private_root,
    );
    if result.is_err() && !existed {
        let _ = remove_readonly_tree(skill_mount);
    }
    result.map_err(|_| LaunchRefusal::PinnedSnapshotMissing)
}

fn materialize_skills_inner(
    skill_cache_root: &Path,
    skills_root: &Path,
    skill_mount: &Path,
    job: &JobRef,
    snapshot: &SkillListSnapshot,
    private_root: bool,
) -> io::Result<MaterializationReceipt> {
    if path_exists(skill_mount) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "per-job skill mount already exists",
        ));
    }
    // Container launch starts private atomically; no peer UID can read the tree during copying.
    if private_root {
        if let Some(parent) = skill_mount.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700).create(skill_mount)?;
            set_private_directory_mode(skill_mount)?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(skill_mount)?;
    } else {
        // The new mount root's uid/gid records the identity that materializes its files.
        fs::create_dir_all(skill_mount)?;
    }

    let mut skills = Vec::new();
    let mut names = BTreeSet::new();
    for entry in &snapshot.entries {
        if !matches!(entry.validation, SkillValidation::Valid) {
            continue;
        }
        if !names.insert(entry.name.as_str()) || !valid_entry_name(&entry.name) {
            return Err(invalid_data("pinned skill name is invalid or duplicated"));
        }
        let cache_entry = skill_cache_root.join(entry.digest.to_string());
        if !path_exists(&cache_entry) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "pinned skill cache entry is missing",
            ));
        }
        if !verify_cache_entry(&cache_entry, entry.digest).unwrap_or(false) {
            quarantine_path(&cache_entry, skill_cache_root)?;
            let source = skills_root.join(&entry.name);
            let facts = inspect_skill_directory(&source, &entry.name);
            let rebuilt = cache_skill_directory(&source, &facts, skill_cache_root)?;
            if !matches!(rebuilt.validation, SkillValidation::Valid)
                || rebuilt.digest != entry.digest
            {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "pinned skill cache could not be restored",
                ));
            }
        }
        let cache_facts = inspect_cached_directory(&cache_entry, &entry.name)?;
        if !matches!(
            validate_skill_directory(&cache_facts).validation,
            SkillValidation::Valid
        ) || digest_all_files(&cache_facts.files) != entry.digest
        {
            return Err(invalid_data(
                "pinned skill cache content does not match its digest",
            ));
        }
        let destination = skill_mount.join(&entry.name);
        copy_cached_skill(&cache_entry, &destination, &cache_facts.files)?;
        let mounted_facts = inspect_materialized_directory(&destination, &entry.name)?;
        if digest_all_files(&mounted_facts.files) != entry.digest {
            return Err(invalid_data(
                "materialized skill content does not match its pin",
            ));
        }
        skills.push((entry.name.clone(), entry.digest));
    }
    skills.sort_by(|left, right| left.0.cmp(&right.0));
    if !private_root {
        make_tree_readonly(skill_mount)?;
    }
    Ok(MaterializationReceipt {
        job: job.clone(),
        skills,
        all_match: true,
    })
}

/// Copy only configured credential files; absent files are surfaced as CredentialNotCopied.
pub fn copy_credentials(
    credential_source_home: &Path,
    job_home: &Path,
    credential_files: &[String],
    job: JobRef,
    owner: Option<(u32, u32)>,
) -> io::Result<Vec<DoctorEntry>> {
    match fs::symlink_metadata(job_home) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(invalid_data("job HOME is not a real directory"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::create_dir_all(job_home)?;
    let canonical_job_home = fs::canonicalize(job_home)?;
    set_private_directory_mode(job_home)?;
    set_owner(job_home, owner)?;
    let source_root = match fs::canonicalize(credential_source_home) {
        Ok(root) => Some(root),
        Err(error) if error.kind() == io::ErrorKind::NotFound && credential_files.is_empty() => {
            None
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut diagnostics = Vec::new();
    let mut seen = BTreeSet::new();
    for credential in credential_files {
        validate_relative_file_path(credential)?;
        if !seen.insert(credential.as_str()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "credential file is listed more than once",
            ));
        }
        let source = source_root
            .as_ref()
            .map(|root| join_relative(root, credential))
            .transpose()?;
        let Some(source) = source else {
            diagnostics.push(credential_not_copied(job.clone()));
            continue;
        };
        let canonical_source = match fs::canonicalize(&source) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                diagnostics.push(credential_not_copied(job.clone()));
                continue;
            }
            Err(error) => return Err(error),
        };
        let source_root = source_root.as_ref().expect("canonical source exists");
        if !canonical_path_within(source_root, &canonical_source)? {
            return Err(invalid_data("credential symlink escaped its source home"));
        }
        let destination = join_relative(job_home, credential)?;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
            if !canonical_path_within(&canonical_job_home, parent)? {
                return Err(invalid_data("credential destination escaped job HOME"));
            }
            set_private_directory_mode(parent)?;
            set_owner(parent, owner)?;
        }
        let (bytes, _) = read_file_nofollow(&canonical_source)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)?;
        file.write_all(&bytes)?;
        file.flush()?;
        set_credential_mode(&destination)?;
        set_owner(&destination, owner)?;
    }
    Ok(diagnostics)
}

/// Recompute the full post-run tree, including files excluded during initial scanning.
pub fn skills_after(
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
) -> io::Result<Vec<(String, Digest)>> {
    // SameUidOptIn and Windows intentionally use content/path/executable checks only.
    skills_after_inner(skill_mount, materialized_skills, None)
}

/// Recompute a UID-separated Linux mount and require each file to remain root-owned.
pub fn skills_after_uid_separated(
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
) -> io::Result<Vec<(String, Digest)>> {
    #[cfg(target_os = "linux")]
    let expected_owner = Some(0);
    #[cfg(not(target_os = "linux"))]
    let expected_owner = None;
    skills_after_inner(skill_mount, materialized_skills, expected_owner)
}

fn skills_after_inner(
    skill_mount: &Path,
    materialized_skills: &[(String, Digest)],
    expected_owner: Option<u32>,
) -> io::Result<Vec<(String, Digest)>> {
    if path_exists(skill_mount) {
        let metadata = fs::symlink_metadata(skill_mount)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(invalid_data("materialized skill root is not a directory"));
        }
    }
    let mut result = Vec::with_capacity(materialized_skills.len());
    for (name, _) in materialized_skills {
        if !valid_entry_name(name) {
            return Err(invalid_data("materialized skill name is invalid"));
        }
        let directory = skill_mount.join(name);
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                result.push((name.clone(), digest_all_files(&[])));
            }
            Err(error) => return Err(error),
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(invalid_data("materialized skill is not a directory"));
            }
            Ok(_) => result.push((
                name.clone(),
                digest_all_files(&collect_materialized_files_with_owner(
                    &directory,
                    false,
                    expected_owner,
                )?),
            )),
        }
    }
    result.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(result)
}

#[cfg(feature = "test-support")]
fn wait_for_cache_test_sync(skill_cache_root: &Path, dir_name: &str) -> io::Result<()> {
    if !valid_entry_name(dir_name) {
        return Ok(());
    }
    let sync = skill_cache_root.join(".test-sync").join(dir_name);
    if !sync.is_dir() {
        return Ok(());
    }
    fs::write(sync.join("ready"), b"scanned")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sync.join("continue").exists() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "skill cache test synchronization exceeded its deadline",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn collect_skill_directory(entry_path: &Path, dir_name: &str) -> SkillCollection {
    let mut facts = empty_facts(dir_name.to_owned());
    let entry_metadata = match fs::symlink_metadata(entry_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            facts.symlink_dangling = fs::symlink_metadata(entry_path)
                .is_ok_and(|metadata| metadata.file_type().is_symlink());
            facts.unreadable = !facts.symlink_dangling;
            return SkillCollection {
                facts,
                sources: BTreeMap::new(),
            };
        }
        Err(_) => {
            facts.unreadable = true;
            return SkillCollection {
                facts,
                sources: BTreeMap::new(),
            };
        }
    };
    let canonical_entry = match fs::canonicalize(entry_path) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            facts.symlink_dangling = entry_metadata.file_type().is_symlink();
            facts.unreadable = !facts.symlink_dangling;
            return SkillCollection {
                facts,
                sources: BTreeMap::new(),
            };
        }
        Err(_) => {
            facts.unreadable = true;
            return SkillCollection {
                facts,
                sources: BTreeMap::new(),
            };
        }
    };
    if !canonical_entry.is_dir() {
        facts.unreadable = true;
        return SkillCollection {
            facts,
            sources: BTreeMap::new(),
        };
    }

    let mut state = WalkState::default();
    collect_entry_path(&canonical_entry, &canonical_entry, "", true, &mut state);
    state
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    facts.has_skill_md = state.files.iter().any(|file| file.path == "SKILL.md");
    if facts.has_skill_md && !state.symlink_outside_root && !state.symlink_dangling {
        let manifest = state.sources.get("SKILL.md");
        match manifest.map(|path| read_file_nofollow(path)) {
            Some(Ok((bytes, _))) => match frontmatter(&bytes) {
                Ok((name, description)) => {
                    facts.frontmatter_name = name;
                    facts.frontmatter_description = description;
                }
                Err(()) => state.unreadable = true,
            },
            Some(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                facts.has_skill_md = false;
            }
            Some(Err(_)) | None => state.unreadable = true,
        }
    }
    facts.symlink_dangling = state.symlink_dangling;
    facts.symlink_outside_root = state.symlink_outside_root;
    facts.unreadable = state.unreadable;
    facts.files = state.files;
    SkillCollection {
        facts,
        sources: state.sources,
    }
}

fn collect_entry_path(
    entry_root: &Path,
    path: &Path,
    relative: &str,
    apply_exclusions: bool,
    state: &mut WalkState,
) {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => {
            state.unreadable = true;
            return;
        }
    };
    if metadata.file_type().is_symlink() {
        let target = match fs::canonicalize(path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                state.symlink_dangling = true;
                return;
            }
            Err(_) => {
                state.unreadable = true;
                return;
            }
        };
        match canonical_path_within(entry_root, &target) {
            Ok(true) => collect_entry_path(entry_root, &target, relative, apply_exclusions, state),
            Ok(false) => state.symlink_outside_root = true,
            Err(_) => state.unreadable = true,
        }
        return;
    }
    if metadata.is_dir() {
        let canonical = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(_) => {
                state.unreadable = true;
                return;
            }
        };
        match canonical_path_within(entry_root, &canonical) {
            Ok(true) => {}
            Ok(false) => {
                state.symlink_outside_root = true;
                return;
            }
            Err(_) => {
                state.unreadable = true;
                return;
            }
        }
        if !state
            .directory_stack
            .iter()
            .any(|directory| same_path(directory, &canonical))
        {
            state.directory_stack.push(canonical.clone());
        } else {
            state.unreadable = true;
            return;
        }
        let children = match sorted_children(&canonical) {
            Ok(children) => children,
            Err(_) => {
                state.unreadable = true;
                state.directory_stack.pop();
                return;
            }
        };
        let mut normalized_children = BTreeSet::new();
        for child in children {
            let Some(name) = child.to_str() else {
                state.unreadable = true;
                continue;
            };
            let normalized_name = normalize_path_component(name);
            if normalized_name
                .chars()
                .any(|character| matches!(character, '/' | '\\' | '\0'))
            {
                state.unreadable = true;
                continue;
            }
            if !normalized_children.insert(normalized_name.clone()) {
                state.unreadable = true;
                continue;
            }
            let next_relative = if relative.is_empty() {
                normalized_name
            } else {
                format!("{relative}/{normalized_name}")
            };
            if apply_exclusions && excluded_skill_path(&next_relative) {
                continue;
            }
            collect_entry_path(
                entry_root,
                &canonical.join(child),
                &next_relative,
                apply_exclusions,
                state,
            );
        }
        state.directory_stack.pop();
        return;
    }
    if metadata.is_file() {
        if apply_exclusions && excluded_skill_path(relative) {
            return;
        }
        let canonical = match fs::canonicalize(path) {
            Ok(path) => path,
            Err(_) => {
                state.unreadable = true;
                return;
            }
        };
        match canonical_path_within(entry_root, &canonical) {
            Ok(true) => {}
            Ok(false) => {
                state.symlink_outside_root = true;
                return;
            }
            Err(_) => {
                state.unreadable = true;
                return;
            }
        }
        let (digest, metadata) = match digest_file_nofollow(&canonical) {
            Ok(content) => content,
            Err(_) => {
                state.unreadable = true;
                return;
            }
        };
        if state.sources.contains_key(relative) {
            state.unreadable = true;
            return;
        }
        state.files.push(SkillFileFacts {
            path: relative.to_owned(),
            digest,
            executable: executable(&metadata),
        });
        state.sources.insert(relative.to_owned(), canonical);
        return;
    }
    if !relative.is_empty() {
        state.unreadable = true;
    }
}

fn inspect_cached_directory(directory: &Path, dir_name: &str) -> io::Result<SkillDirectoryFacts> {
    inspect_directory_without_symlinks(directory, dir_name, true)
}

fn inspect_materialized_directory(
    directory: &Path,
    dir_name: &str,
) -> io::Result<SkillDirectoryFacts> {
    inspect_directory_without_symlinks(directory, dir_name, false)
}

fn inspect_directory_without_symlinks(
    directory: &Path,
    dir_name: &str,
    apply_exclusions: bool,
) -> io::Result<SkillDirectoryFacts> {
    let metadata = fs::symlink_metadata(directory)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(invalid_data("skill snapshot root is not a directory"));
    }
    let canonical_root = fs::canonicalize(directory)?;
    let files = collect_materialized_files(&canonical_root, apply_exclusions)?;
    let has_skill_md = files.iter().any(|file| file.path == "SKILL.md");
    let (frontmatter_name, frontmatter_description) = if has_skill_md {
        frontmatter(&read_file_nofollow(&canonical_root.join("SKILL.md"))?.0)
            .map_err(|()| invalid_data("skill manifest is malformed"))?
    } else {
        (None, None)
    };
    Ok(SkillDirectoryFacts {
        dir_name: dir_name.to_owned(),
        symlink_dangling: false,
        symlink_outside_root: false,
        has_skill_md,
        frontmatter_name,
        frontmatter_description,
        files,
        unreadable: false,
    })
}

fn collect_materialized_files(
    directory: &Path,
    apply_exclusions: bool,
) -> io::Result<Vec<SkillFileFacts>> {
    collect_materialized_files_with_owner(directory, apply_exclusions, None)
}

fn collect_materialized_files_with_owner(
    directory: &Path,
    apply_exclusions: bool,
    expected_owner: Option<u32>,
) -> io::Result<Vec<SkillFileFacts>> {
    let metadata = fs::symlink_metadata(directory)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(invalid_data("skill snapshot root is not a directory"));
    }
    let canonical_root = fs::canonicalize(directory)?;
    let mut files = Vec::new();
    collect_materialized_path(
        &canonical_root,
        &canonical_root,
        "",
        apply_exclusions,
        expected_owner,
        &mut files,
    )?;
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn collect_materialized_path(
    root: &Path,
    path: &Path,
    relative: &str,
    apply_exclusions: bool,
    expected_owner: Option<u32>,
    files: &mut Vec<SkillFileFacts>,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(invalid_data("materialized skill contains a symlink"));
    }
    if metadata.is_dir() {
        let mut normalized_children = BTreeSet::new();
        for child in sorted_children(path)? {
            let Some(name) = child.to_str() else {
                return Err(invalid_data("materialized skill has a non-text path"));
            };
            let normalized_name = normalize_path_component(name);
            if normalized_name
                .chars()
                .any(|character| matches!(character, '/' | '\\' | '\0'))
                || !normalized_children.insert(normalized_name.clone())
            {
                return Err(invalid_data("materialized skill has an invalid path"));
            }
            let next_relative = if relative.is_empty() {
                normalized_name
            } else {
                format!("{relative}/{normalized_name}")
            };
            if apply_exclusions && excluded_skill_path(&next_relative) {
                continue;
            }
            collect_materialized_path(
                root,
                &path.join(child),
                &next_relative,
                apply_exclusions,
                expected_owner,
                files,
            )?;
        }
        return Ok(());
    }
    if !metadata.is_file() {
        return Err(invalid_data("materialized skill contains a non-file entry"));
    }
    if apply_exclusions && excluded_skill_path(relative) {
        return Ok(());
    }
    let normalized = normalize_path_component(relative);
    validate_relative_file_path(&normalized)?;
    let canonical = fs::canonicalize(path)?;
    if !canonical_path_within(root, &canonical)? {
        return Err(invalid_data(
            "materialized skill file escaped its directory",
        ));
    }
    let (digest, opened_metadata) = digest_file_nofollow(path)?;
    #[cfg(target_os = "linux")]
    if let Some(expected_uid) = expected_owner {
        use std::os::unix::fs::MetadataExt;
        if opened_metadata.uid() != expected_uid {
            return Err(invalid_data("materialized skill file owner changed"));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = expected_owner;
    files.push(SkillFileFacts {
        path: normalized,
        digest,
        executable: executable(&opened_metadata),
    });
    Ok(())
}

fn verify_cache_entry(path: &Path, expected: Digest) -> io::Result<bool> {
    if !path_exists(path) {
        return Ok(false);
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(false);
    }
    let facts = match inspect_directory_without_symlinks(path, "cache-entry", false) {
        Ok(facts) => facts,
        Err(_) => return Ok(false),
    };
    Ok(digest_all_files(&facts.files) == expected)
}

fn copy_cached_skill(
    cache_entry: &Path,
    destination: &Path,
    files: &[SkillFileFacts],
) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for file in files {
        validate_relative_file_path(&file.path)?;
        let source = join_relative(cache_entry, &file.path)?;
        let (bytes, _) = read_file_nofollow(&source)?;
        let target = join_relative(destination, &file.path)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        output.write_all(&bytes)?;
        output.flush()?;
        set_file_mode(&target, file.executable)?;
    }
    make_tree_readonly(destination)?;
    Ok(())
}

fn make_tree_readonly(directory: &Path) -> io::Result<()> {
    for name in sorted_children(directory)? {
        let child = directory.join(name);
        let metadata = fs::symlink_metadata(&child)?;
        if metadata.file_type().is_symlink() {
            return Err(invalid_data("skill snapshot contains a symlink"));
        }
        if metadata.is_dir() {
            make_tree_readonly(&child)?;
        }
    }
    set_directory_mode(directory)
}

pub(crate) fn remove_readonly_tree(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        // A read-only directory blocks removal of its entries, so restore owner write access first.
        set_private_directory_mode(path)?;
        for child in fs::read_dir(path)? {
            remove_readonly_tree(&child?.path())?;
        }
        fs::remove_dir(path)
    } else {
        #[cfg(windows)]
        if !metadata.file_type().is_symlink() {
            set_credential_mode(path)?;
        }
        fs::remove_file(path)
    }
}

pub(crate) fn remove_skill_mount(path: &Path) -> io::Result<()> {
    remove_readonly_tree(path)
}

fn create_unique_directory(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..32 {
        let sequence = TEMPORARY_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{prefix}-{}-{sequence}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique skill snapshot directory",
    ))
}

fn quarantine_path(path: &Path, parent: &Path) -> io::Result<()> {
    if !path_exists(path) {
        return Ok(());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("cache-entry");
    let quarantine = create_unique_directory(parent, &format!(".quarantine-{name}"))?;
    fs::remove_dir(&quarantine)?;
    fs::rename(path, quarantine)
}

fn credential_not_copied(job: JobRef) -> DoctorEntry {
    DoctorEntry {
        kind: DoctorKind::CredentialNotCopied,
        claim: None,
        job: Some(job),
        detail: "憑證以指向取代複製".into(),
    }
}

fn empty_facts(dir_name: String) -> SkillDirectoryFacts {
    SkillDirectoryFacts {
        dir_name,
        symlink_dangling: false,
        symlink_outside_root: false,
        has_skill_md: false,
        frontmatter_name: None,
        frontmatter_description: None,
        files: Vec::new(),
        unreadable: false,
    }
}

// Parse only the bounded frontmatter section. The first exact delimiter ends it;
// Markdown after that line is never interpreted as YAML.
fn frontmatter(bytes: &[u8]) -> Result<(Option<String>, Option<String>), ()> {
    let text = std::str::from_utf8(bytes).map_err(|_| ())?;
    let lines = text.lines().collect::<Vec<_>>();
    if lines.first().copied() != Some("---") {
        return Ok((None, None));
    }
    let Some(end) = lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| (*line == "---").then_some(index))
    else {
        return Ok((None, None));
    };
    let mut name = None;
    let mut description = None;
    let mut keys = BTreeSet::new();
    let mut index = 1;
    while index < end {
        let line = lines[index];
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            index += 1;
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            return Err(());
        }
        let (key, value) = parse_yaml_mapping_entry(line)?;
        if !keys.insert(key.to_owned()) {
            return Err(());
        }
        let (parsed, next) = match key {
            "name" | "description" => parse_yaml_manifest_value(&lines, index, value, end)?,
            // Other top-level values are neither parsed nor validated (m3-wp9-r5-rulings (a)).
            _ => (None, skip_unparsed_yaml_value(&lines, index, end)),
        };
        match key {
            "name" => {
                name = parsed;
            }
            "description" => {
                description = parsed;
            }
            _ => {}
        }
        if next <= index {
            return Err(());
        }
        index = next;
    }
    Ok((name, description))
}

// Skip an ignored top-level value: its own line plus any following continuation lines.
// A `- item` line at column 0 is still this key's value (`key:` followed by `- item`).
fn skip_unparsed_yaml_value(lines: &[&str], key_index: usize, end: usize) -> usize {
    let mut next = key_index + 1;
    while next < end && is_ignored_yaml_continuation(lines[next]) {
        next += 1;
    }
    next
}

fn is_ignored_yaml_continuation(line: &str) -> bool {
    line.trim().is_empty()
        || line.starts_with(char::is_whitespace)
        || line.starts_with('#')
        || line
            .strip_prefix('-')
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

fn parse_yaml_mapping_entry(line: &str) -> Result<(&str, &str), ()> {
    let (key, value) = line.split_once(':').ok_or(())?;
    let key = key.trim_end();
    if key.trim().is_empty() || (!value.is_empty() && !value.starts_with([' ', '\t'])) {
        return Err(());
    }
    Ok((key.trim(), value))
}

fn parse_yaml_manifest_value(
    lines: &[&str],
    key_index: usize,
    raw: &str,
    end: usize,
) -> Result<(Option<String>, usize), ()> {
    let value = raw.trim_start();
    if value.starts_with(['>', '|']) {
        let (style, chomping) = parse_yaml_block_header(value).ok_or(())?;
        let (parsed, next) = parse_yaml_block_scalar(lines, key_index + 1, end, style, chomping)?;
        return Ok((nonempty_yaml_string(parsed), next));
    }
    Ok((parse_yaml_string(raw), key_index + 1))
}

fn parse_yaml_block_header(value: &str) -> Option<(char, char)> {
    let mut chars = value.chars();
    let style = chars.next()?;
    if !matches!(style, '>' | '|') {
        return None;
    }
    let rest = chars.as_str();
    let (chomping, rest) = match rest.strip_prefix('-') {
        Some(rest) => ('-', rest),
        None => match rest.strip_prefix('+') {
            Some(rest) => ('+', rest),
            None => ('\0', rest),
        },
    };
    if !rest.is_empty() {
        let after_space = rest.strip_prefix(' ')?;
        let comment = after_space.trim_start_matches(' ');
        if !comment.is_empty() && !comment.starts_with('#') {
            return None;
        }
    }
    Some((style, chomping))
}

fn parse_yaml_block_scalar(
    lines: &[&str],
    mut index: usize,
    end: usize,
    style: char,
    chomping: char,
) -> Result<(String, usize), ()> {
    let mut content = Vec::new();
    let mut indentation = None;
    while index < end {
        let line = lines[index];
        if line.trim().is_empty() {
            content.push(String::new());
            index += 1;
            continue;
        }
        let line_indentation = line.bytes().take_while(|byte| *byte == b' ').count();
        if line_indentation == 0 {
            break;
        }
        let block_indentation = *indentation.get_or_insert(line_indentation);
        if line_indentation < block_indentation {
            return Err(());
        }
        content.push(line[block_indentation..].to_owned());
        index += 1;
    }

    let trailing_blank_lines = content
        .iter()
        .rev()
        .take_while(|line| line.is_empty())
        .count();
    let content_end = content.len().saturating_sub(trailing_blank_lines);
    let body = &content[..content_end];
    let mut parsed = if style == '|' {
        body.join("\n")
    } else {
        fold_yaml_block_lines(body)
    };
    let trailing_newlines = match chomping {
        '-' => 0,
        '+' => trailing_blank_lines + usize::from(content_end > 0),
        _ => usize::from(content_end > 0),
    };
    parsed.extend(std::iter::repeat('\n').take(trailing_newlines));
    Ok((parsed, index))
}

fn fold_yaml_block_lines(lines: &[String]) -> String {
    let mut folded = String::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].is_empty() {
            let start = index;
            while index < lines.len() && lines[index].is_empty() {
                index += 1;
            }
            folded.extend(std::iter::repeat('\n').take(index - start));
            continue;
        }
        let current_more_indented = lines[index].starts_with(' ');
        folded.push_str(&lines[index]);
        index += 1;
        if index == lines.len() {
            break;
        }
        let blank_start = index;
        while index < lines.len() && lines[index].is_empty() {
            index += 1;
        }
        if index == lines.len() {
            break;
        }
        let blank_lines = index - blank_start;
        if blank_lines > 0 {
            folded.extend(std::iter::repeat('\n').take(blank_lines));
        } else if current_more_indented || lines[index].starts_with(' ') {
            folded.push('\n');
        } else {
            folded.push(' ');
        }
    }
    folded
}

fn nonempty_yaml_string(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

fn parse_yaml_string(raw: &str) -> Option<String> {
    let value = raw.trim_start();
    if value.is_empty() {
        return None;
    }
    let parsed = match value.as_bytes()[0] {
        b'\'' => parse_yaml_single_quoted(value)?,
        b'"' => parse_yaml_double_quoted(value)?,
        _ => parse_yaml_plain_string(value)?,
    };
    nonempty_yaml_string(parsed)
}

fn parse_yaml_single_quoted(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut parsed = String::new();
    let mut cursor = 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'\'' {
            if bytes.get(cursor + 1) == Some(&b'\'') {
                parsed.push('\'');
                cursor += 2;
                continue;
            }
            return yaml_quoted_tail_is_valid(&value[cursor + 1..]).then_some(parsed);
        }
        let character = value.get(cursor..)?.chars().next()?;
        parsed.push(character);
        cursor += character.len_utf8();
    }
    None
}

fn parse_yaml_double_quoted(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut parsed = String::new();
    let mut cursor = 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => return yaml_quoted_tail_is_valid(&value[cursor + 1..]).then_some(parsed),
            b'\\' => {
                cursor += 1;
                let escaped = *bytes.get(cursor)?;
                cursor += 1;
                match escaped {
                    b'0' => parsed.push('\0'),
                    b'a' => parsed.push('\x07'),
                    b'b' => parsed.push('\x08'),
                    b't' | b'\t' => parsed.push('\t'),
                    b'n' => parsed.push('\n'),
                    b'v' => parsed.push('\x0b'),
                    b'f' => parsed.push('\x0c'),
                    b'r' => parsed.push('\r'),
                    b'e' => parsed.push('\x1b'),
                    b' ' => parsed.push(' '),
                    b'"' => parsed.push('"'),
                    b'/' => parsed.push('/'),
                    b'\\' => parsed.push('\\'),
                    b'N' => parsed.push('\u{0085}'),
                    b'_' => parsed.push('\u{00a0}'),
                    b'L' => parsed.push('\u{2028}'),
                    b'P' => parsed.push('\u{2029}'),
                    b'x' => parsed.push(decode_yaml_escape(value, &mut cursor, 2)?),
                    b'u' => parsed.push(decode_yaml_escape(value, &mut cursor, 4)?),
                    b'U' => parsed.push(decode_yaml_escape(value, &mut cursor, 8)?),
                    _ => return None,
                }
            }
            _ => {
                let character = value.get(cursor..)?.chars().next()?;
                parsed.push(character);
                cursor += character.len_utf8();
            }
        }
    }
    None
}

fn decode_yaml_escape(value: &str, cursor: &mut usize, digits: usize) -> Option<char> {
    let end = cursor.checked_add(digits)?;
    let codepoint = u32::from_str_radix(value.get(*cursor..end)?, 16).ok()?;
    *cursor = end;
    char::from_u32(codepoint)
}

fn yaml_quoted_tail_is_valid(tail: &str) -> bool {
    if tail.is_empty() {
        return true;
    }
    let Some(rest) = tail.strip_prefix(char::is_whitespace) else {
        return false;
    };
    let rest = rest.trim_start();
    rest.is_empty() || rest.starts_with('#')
}

fn parse_yaml_plain_string(value: &str) -> Option<String> {
    let end = value
        .char_indices()
        .find_map(|(index, character)| {
            (character == '#' && (index == 0 || value[..index].ends_with(char::is_whitespace)))
                .then_some(index)
        })
        .unwrap_or(value.len());
    let value = value[..end].trim_end();
    if value.is_empty()
        || value.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || value.contains(": ")
        || value.contains(":\t")
        || value.ends_with(':')
        || yaml_plain_scalar_is_non_string(value)
    {
        return None;
    }
    Some(value.to_owned())
}

// YAML 1.2 core schema: these plain scalars resolve to null, bool, int, or float.
// Everything else, including `infinity`, `nan`, `yes`, and `no`, stays a string.
fn yaml_plain_scalar_is_non_string(value: &str) -> bool {
    matches!(
        value,
        "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
    ) || yaml_core_integer(value)
        || yaml_core_float(value)
}

fn yaml_core_integer(value: &str) -> bool {
    if let Some(octal) = value.strip_prefix("0o") {
        return !octal.is_empty() && octal.bytes().all(|byte| matches!(byte, b'0'..=b'7'));
    }
    if let Some(hex) = value.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    yaml_decimal_digits(value.strip_prefix(['+', '-']).unwrap_or(value))
}

// [-+]? ( \.[0-9]+ | [0-9]+ ( \.[0-9]* )? ) ( [eE] [-+]? [0-9]+ )?, plus the
// signed `.inf` forms and the unsigned `.nan` forms.
fn yaml_core_float(value: &str) -> bool {
    if matches!(value, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(index) => (&unsigned[..index], Some(&unsigned[index + 1..])),
        None => (unsigned, None),
    };
    let mantissa_is_number = match mantissa.split_once('.') {
        Some(("", fraction)) => yaml_decimal_digits(fraction),
        Some((integer, fraction)) => {
            yaml_decimal_digits(integer) && (fraction.is_empty() || yaml_decimal_digits(fraction))
        }
        None => yaml_decimal_digits(mantissa),
    };
    match exponent {
        None => mantissa_is_number,
        Some(exponent) => {
            mantissa_is_number
                && yaml_decimal_digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent))
        }
    }
}

fn yaml_decimal_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn excluded_skill_path(path: &str) -> bool {
    path.split('/')
        .any(|part| part == ".git" || part == "__pycache__")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.ends_with(".pyc") || name == ".DS_Store")
}

fn validate_relative_file_path(path: &str) -> io::Result<()> {
    if path.is_empty() || path.contains('\\') || path.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "skill path is not a normalized relative path",
        ));
    }
    let parsed = Path::new(path);
    if parsed.is_absolute()
        || parsed
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        || parsed.components().count() != path.split('/').count()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "skill path is not a normalized relative path",
        ));
    }
    Ok(())
}

fn valid_entry_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .chars()
            .any(|character| matches!(character, '/' | '\\' | '\0'))
        && Path::new(name)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        && Path::new(name).components().count() == 1
}

fn join_relative(root: &Path, relative: &str) -> io::Result<PathBuf> {
    validate_relative_file_path(relative)?;
    Ok(relative
        .split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part)))
}

fn normalize_path_component(value: &str) -> String {
    value.nfc().collect()
}

fn digest_all_files(files: &[SkillFileFacts]) -> Digest {
    // collect_materialized_files_with_owner 已按完整的正規化路徑排序。
    Digest::of_slice(files)
}

fn canonical_path_within(root: &Path, candidate: &Path) -> io::Result<bool> {
    let canonical_root = fs::canonicalize(root)?;
    let canonical_candidate = fs::canonicalize(candidate)?;
    #[cfg(windows)]
    {
        let root_components = canonical_root
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>();
        let candidate_components = canonical_candidate
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>();
        Ok(candidate_components.len() >= root_components.len()
            && candidate_components[..root_components.len()] == root_components)
    }
    #[cfg(not(windows))]
    {
        Ok(canonical_candidate.starts_with(canonical_root))
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .eq(right
                .components()
                .map(|component| component.as_os_str().to_string_lossy().to_lowercase()))
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn open_file_nofollow(path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(not(any(unix, windows)))]
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(invalid_data("skill file is a symlink"));
    }

    let file = options.open(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid_data("skill file is a reparse point"));
        }
    }
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid_data("skill entry is not a regular file"));
    }
    Ok((file, metadata))
}

fn digest_file_nofollow(path: &Path) -> io::Result<(Digest, fs::Metadata)> {
    let (file, metadata) = open_file_nofollow(path)?;
    Ok((thala_git::worktree::raw_reader_digest(file)?, metadata))
}

fn read_file_nofollow(path: &Path) -> io::Result<(Vec<u8>, fs::Metadata)> {
    let (mut file, metadata) = open_file_nofollow(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, metadata))
}

fn executable(metadata: &fs::Metadata) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = metadata;
        false
    }
}

fn set_file_mode(path: &Path, is_executable: bool) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(if is_executable { 0o555 } else { 0o444 });
    }
    #[cfg(windows)]
    {
        let _ = is_executable;
        permissions.set_readonly(true);
    }
    fs::set_permissions(path, permissions)
}

fn set_directory_mode(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o555);
    }
    #[cfg(windows)]
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)
}

fn set_private_directory_mode(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut permissions = fs::metadata(path)?.permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions)
    }
    #[cfg(windows)]
    clear_windows_readonly(path)
}

fn set_credential_mode(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut permissions = fs::metadata(path)?.permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o600);
        fs::set_permissions(path, permissions)
    }
    #[cfg(windows)]
    clear_windows_readonly(path)
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_windows_readonly(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}

fn set_owner(path: &Path, owner: Option<(u32, u32)>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some((uid, gid)) = owner {
        crate::platform::unix::set_owner(path, uid, gid)?;
    }
    #[cfg(windows)]
    let _ = (path, owner);
    Ok(())
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod periodic_scan_tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn materialized_digest_uses_normalized_path_order_across_directories() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir(root.join("a")).unwrap();
        for name in ["a/z", "a-first", "e\u{301}", "f"] {
            fs::write(root.join(name), name).unwrap();
        }
        let mut files = collect_materialized_files(root, false).unwrap();
        assert_eq!(
            files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            ["a-first", "a/z", "f", "é"]
        );
        let digest = Digest::of(&files);
        assert_eq!(digest_all_files(&files), digest);
        assert_eq!(skill_content_digest(&files), digest);
        files.reverse();
        assert_eq!(skill_content_digest(&files), digest);
    }

    #[cfg(unix)]
    #[test]
    fn s9_6_periodic_scan_new_skill_visible_to_next_job() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        let generation = root.join("gen-7");
        let skill = generation.join("periodic-skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: periodic-skill\ndescription: periodic scan\n---\n",
        )
        .unwrap();
        fs::write(generation.join(".complete"), b"generation-seven").unwrap();
        symlink("gen-7", root.join("current")).unwrap();

        let snapshot = scan_skill_root(&root, &directory.path().join("cache"), Seq(7)).unwrap();

        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].name, "periodic-skill");
        assert_eq!(
            snapshot.source,
            Some(thala_domain::skill::SkillSourceRecord {
                generation: "gen-7".into(),
                complete_marker: Some(Digest::of(&b"generation-seven")),
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn s9_6_incomplete_generation_not_adopted() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        fs::create_dir_all(root.join("gen-8/incomplete-skill")).unwrap();
        fs::write(
            root.join("gen-8/incomplete-skill/SKILL.md"),
            "---\nname: incomplete-skill\ndescription: must not be adopted\n---\n",
        )
        .unwrap();
        symlink("gen-8", root.join("current")).unwrap();

        let error = scan_skill_root(&root, &directory.path().join("cache"), Seq(8)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!skill_generation_complete(&root));
    }

    #[cfg(unix)]
    #[test]
    fn s9_6_updated_skill_next_job_new_digest_previous_job_reproducible() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        let cache = directory.path().join("cache");
        let first = root.join("gen-1/reproducible-skill");
        fs::create_dir_all(&first).unwrap();
        fs::write(
            first.join("SKILL.md"),
            "---\nname: reproducible-skill\ndescription: first generation\n---\n",
        )
        .unwrap();
        fs::write(root.join("gen-1/.complete"), b"first").unwrap();
        symlink("gen-1", root.join("current")).unwrap();

        let first_snapshot = scan_skill_root(&root, &cache, Seq(1)).unwrap();
        let first_digest = first_snapshot.entries[0].digest;
        assert!(cache.join(first_digest.to_string()).is_dir());

        let second = root.join("gen-2/reproducible-skill");
        fs::create_dir_all(&second).unwrap();
        fs::write(
            second.join("SKILL.md"),
            "---\nname: reproducible-skill\ndescription: second generation\n---\n",
        )
        .unwrap();
        fs::write(root.join("gen-2/.complete"), b"second").unwrap();
        fs::remove_file(root.join("current")).unwrap();
        symlink("gen-2", root.join("current")).unwrap();

        let second_snapshot = scan_skill_root(&root, &cache, Seq(2)).unwrap();
        let second_digest = second_snapshot.entries[0].digest;
        assert_ne!(first_digest, second_digest);
        assert!(cache.join(first_digest.to_string()).is_dir());
        assert!(cache.join(second_digest.to_string()).is_dir());

        // Reproduce the pinned first job after its source generation has gone away.
        fs::remove_dir_all(root.join("gen-1")).unwrap();
        let mount = directory.path().join("job-a-skills");
        let job = thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from("wp5-job-a"),
            attempt: 1,
        };
        materialize_skills(&cache, &root, &mount, job, &first_snapshot).unwrap();
        assert_eq!(
            fs::read_to_string(mount.join("reproducible-skill/SKILL.md")).unwrap(),
            "---\nname: reproducible-skill\ndescription: first generation\n---\n"
        );
        let facts =
            inspect_skill_directory(&mount.join("reproducible-skill"), "reproducible-skill");
        assert_eq!(
            thala_domain::skill::validate_skill_directory(&facts).digest,
            first_digest
        );
    }

    #[cfg(unix)]
    #[test]
    fn m5_wp8_container_skill_mount_is_private_from_creation() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        let skill = root.join("private-skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: private-skill\ndescription: private\n---\n",
        )
        .unwrap();
        let cache = directory.path().join("cache");
        let snapshot = scan_skill_root(&root, &cache, Seq(1)).unwrap();
        let mount = directory.path().join("mount/job-1@1");
        let job = thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from("job-1"),
            attempt: 1,
        };

        materialize_skills_private(&cache, &root, &mount, job, &snapshot).unwrap();

        assert_eq!(
            fs::metadata(&mount).unwrap().permissions().mode() & 0o777,
            0o700,
            "container mount root must stay private until lease_apply authorizes its group"
        );
        assert!(mount.join("private-skill/SKILL.md").is_file());
    }

    /// F-SK7：entry 只解一層；巢狀越界 symlink 留在世代內且不進 cache／job；懸空 entry 仍進清單。
    #[cfg(unix)]
    #[test]
    fn s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let directory = tempfile::tempdir().unwrap();
        let host = directory.path().join("host");
        let source = directory.path().join("source");
        let outside = directory.path().join("outside");
        let bounded = outside.join("bounded-skill");
        fs::create_dir_all(&bounded).unwrap();
        fs::write(
            bounded.join("SKILL.md"),
            "---\nname: bounded\ndescription: stays inside\n---\nbounded-skill-body\n",
        )
        .unwrap();
        symlink("SKILL.md", bounded.join("notes.md")).unwrap();

        let canary = directory.path().join("canary-file");
        let canary_bytes = b"CANARY-BYTES-F-SK7-9f3a";
        fs::write(&canary, canary_bytes).unwrap();
        let escaped = source.join("escaped");
        fs::create_dir_all(escaped.join("nested")).unwrap();
        fs::write(
            escaped.join("SKILL.md"),
            "---\nname: escaped\ndescription: nested links leave the skill\n---\n",
        )
        .unwrap();
        // Link text is the path that remains outside the copied skill, not the source tree.
        let copied_nested = host.join("skills/gen-1/escaped/nested");
        symlink(
            relative_to(&copied_nested, &canary),
            escaped.join("nested/relative"),
        )
        .unwrap();
        symlink(&canary, escaped.join("nested/absolute")).unwrap();
        symlink(&bounded, source.join("bounded")).unwrap();
        symlink(source.join("missing-target"), source.join("dangling")).unwrap();

        let bin = directory.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let stub = bin.join("docker");
        fs::write(&stub, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let ctl =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/container/thala-ctl");
        let output = Command::new("bash")
            .arg("-c")
            .arg(
                r#"thala_disk_free_bytes() { printf '%s\n' "$THALA_TEST_FREE_BYTES"; }
export -f thala_disk_free_bytes
exec "$THALA_TEST_CTL" sync-skills --src "$THALA_TEST_SRC"
"#,
            )
            .arg("thala-ctl")
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("HOME", directory.path())
            .env("THALA_TEST_CTL", &ctl)
            .env("THALA_TEST_SRC", &source)
            .env("THALA_TEST_FREE_BYTES", "300000000000")
            .env("THALA_HOST_ROOT", &host)
            .env("THALA_HOST_DISK_PATHS", "/tmp")
            .env("THALA_HOST_DISK_CRITICAL_GIB", "0")
            .env("THALA_HOST_DISK_HYSTERESIS_GIB", "0")
            .env("THALA_CONTAINER", "wp4b-absent")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let skills = host.join("skills");
        assert_eq!(
            fs::read_link(skills.join("current")).unwrap(),
            PathBuf::from("gen-1")
        );
        assert_eq!(fs::read(skills.join("gen-1/.complete")).unwrap(), b"ok\n");
        assert_eq!(
            fs::read_link(skills.join("gen-1/dangling")).unwrap(),
            PathBuf::from(".missing/dangling")
        );
        assert!(
            fs::symlink_metadata(skills.join("gen-1/escaped/nested/relative"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            fs::symlink_metadata(skills.join("gen-1/escaped/nested/absolute"))
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let cache = directory.path().join("cache");
        let snapshot = scan_skill_root(&skills, &cache, Seq(1)).unwrap();
        let bounded_entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == "bounded")
            .unwrap();
        let direct = thala_domain::skill::validate_skill_directory(&inspect_skill_directory(
            &bounded, "bounded",
        ));
        assert!(
            matches!(bounded_entry.validation, SkillValidation::Valid),
            "{:?}",
            bounded_entry.validation
        );
        assert_eq!(bounded_entry.digest, direct.digest);
        let escaped_entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == "escaped")
            .unwrap();
        assert_eq!(
            escaped_entry.validation,
            SkillValidation::Invalid {
                reason: thala_domain::skill::skill_invalid_text(
                    thala_domain::skill::SkillInvalidReason::TargetOutsideRoot,
                )
                .to_owned(),
            }
        );
        let dangling_entry = snapshot
            .entries
            .iter()
            .find(|entry| entry.name == "dangling")
            .unwrap();
        assert_eq!(
            dangling_entry.validation,
            SkillValidation::Invalid {
                reason: thala_domain::skill::skill_invalid_text(
                    thala_domain::skill::SkillInvalidReason::DanglingSymlink,
                )
                .to_owned(),
            }
        );

        let mount = directory.path().join("job-skills");
        let job = thala_domain::job::JobRef {
            job: thala_domain::ids::JobId::from("f-sk7"),
            attempt: 1,
        };
        materialize_skills(&cache, &skills, &mount, job, &snapshot).unwrap();
        assert!(mount.join("bounded/SKILL.md").is_file());
        assert!(!mount.join("escaped").exists());
        assert!(!mount.join("dangling").exists());
        assert!(!tree_contains_bytes(&skills.join("gen-1"), canary_bytes));
        assert!(!tree_contains_bytes(&cache, canary_bytes));
        assert!(
            !tree_contains_bytes(&mount, canary_bytes),
            "半邊：待 WP8：launch 掛載由編排者實跑；此斷言只檢查 materialize"
        );
    }

    #[cfg(unix)]
    fn relative_to(from_dir: &Path, target: &Path) -> PathBuf {
        let from = from_dir.components().collect::<Vec<_>>();
        let to = target.components().collect::<Vec<_>>();
        let mut common = 0;
        while common < from.len() && common < to.len() && from[common] == to[common] {
            common += 1;
        }
        let mut relative = PathBuf::new();
        for _ in common..from.len() {
            relative.push("..");
        }
        for component in &to[common..] {
            relative.push(component);
        }
        relative
    }

    #[cfg(unix)]
    fn tree_contains_bytes(root: &Path, needle: &[u8]) -> bool {
        fn walk(path: &Path, needle: &[u8]) -> bool {
            let Ok(metadata) = fs::symlink_metadata(path) else {
                return false;
            };
            if metadata.file_type().is_symlink() {
                return false;
            }
            if metadata.is_file() {
                return fs::read(path)
                    .unwrap_or_default()
                    .windows(needle.len())
                    .any(|window| window == needle);
            }
            if metadata.is_dir() {
                let Ok(entries) = fs::read_dir(path) else {
                    return false;
                };
                return entries
                    .filter_map(Result::ok)
                    .any(|entry| walk(&entry.path(), needle));
            }
            false
        }
        walk(root, needle)
    }
}
