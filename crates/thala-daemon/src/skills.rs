use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use thala_domain::digest::Digest;
use thala_domain::ids::Seq;
use thala_domain::job::{JobRef, LaunchRefusal};
use thala_domain::projection::{DoctorEntry, DoctorKind};
use thala_domain::skill::{
    skill_content_digest, validate_skill_directory, MaterializationReceipt, SkillDirectoryFacts,
    SkillFileFacts, SkillListEntry, SkillListSnapshot, SkillValidation,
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
    fs::create_dir_all(skill_cache_root)?;
    let mut children = fs::read_dir(&root)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|entry| entry.file_name());

    let mut entries = Vec::with_capacity(children.len());
    for child in children {
        let name = child.file_name();
        let Some(name) = name.to_str() else {
            let mut facts = empty_facts(name.to_string_lossy().into_owned());
            facts.unreadable = true;
            entries.push(validate_skill_directory(&facts));
            continue;
        };
        let facts = inspect_skill_directory(&child.path(), name);
        let entry = cache_skill_directory(&child.path(), &facts, skill_cache_root)?;
        entries.push(entry);
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(SkillListSnapshot {
        entries,
        scanned_seq,
    })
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
    let source_files = fresh.facts.files.clone();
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
        for file in &source_files {
            validate_relative_file_path(&file.path)?;
            let source = fresh.sources.get(&file.path).ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "scanned skill file disappeared")
            })?;
            let source = fs::canonicalize(source)?;
            if !canonical_path_within(&canonical_entry, &source)? {
                return Err(invalid_data("skill symlink target escaped its entry"));
            }
            let (bytes, metadata) = read_file_nofollow(&source)?;
            let executable = executable(&metadata);
            let target = join_relative(&temporary, &file.path)?;
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            output.write_all(&bytes)?;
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
                let _ = fs::remove_dir_all(&temporary);
                if !verify_cache_entry(&final_path, digest).unwrap_or(false) {
                    return Err(error);
                }
            }
            Err(error) => {
                let _ = fs::remove_dir_all(&temporary);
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
    let existed = path_exists(skill_mount);
    let result =
        materialize_skills_inner(skill_cache_root, skills_root, skill_mount, &job, snapshot);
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
) -> io::Result<MaterializationReceipt> {
    if path_exists(skill_mount) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "per-job skill mount already exists",
        ));
    }
    fs::create_dir_all(skill_mount)?;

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
    make_tree_readonly(skill_mount)?;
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
                digest_all_files(&collect_materialized_files(&directory, false)?),
            )),
        }
    }
    result.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(result)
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
        let children = match fs::read_dir(&canonical) {
            Ok(children) => children.collect::<Result<Vec<_>, _>>(),
            Err(_) => {
                state.unreadable = true;
                state.directory_stack.pop();
                return;
            }
        };
        let mut children = match children {
            Ok(children) => children,
            Err(_) => {
                state.unreadable = true;
                state.directory_stack.pop();
                return;
            }
        };
        children.sort_by_key(|entry| entry.file_name());
        let mut normalized_children = BTreeSet::new();
        for child in children {
            let Some(name) = child.file_name().to_str().map(str::to_owned) else {
                state.unreadable = true;
                continue;
            };
            let normalized_name = normalize_path_component(&name);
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
                &child.path(),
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
        let (bytes, metadata) = match read_file_nofollow(&canonical) {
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
            digest: thala_git::worktree::raw_bytes_digest(&bytes),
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
    let (frontmatter_name, frontmatter_description) =
        if files.iter().any(|file| file.path == "SKILL.md") {
            frontmatter(&read_file_nofollow(&canonical_root.join("SKILL.md"))?.0)
                .map_err(|()| invalid_data("skill manifest is malformed"))?
        } else {
            (None, None)
        };
    Ok(SkillDirectoryFacts {
        dir_name: dir_name.to_owned(),
        symlink_dangling: false,
        symlink_outside_root: false,
        has_skill_md: files.iter().any(|file| file.path == "SKILL.md"),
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
    let metadata = fs::symlink_metadata(directory)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(invalid_data("skill snapshot root is not a directory"));
    }
    let canonical_root = fs::canonicalize(directory)?;
    let mut state = WalkState::default();
    collect_entry_path(
        &canonical_root,
        &canonical_root,
        "",
        apply_exclusions,
        &mut state,
    );
    if state.symlink_dangling || state.symlink_outside_root || state.unreadable {
        return Err(invalid_data("skill snapshot contains an unreadable entry"));
    }
    state
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    Ok(state.files)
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
    let mut children = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    children.sort_by_key(|entry| entry.file_name());
    for child in children {
        let metadata = fs::symlink_metadata(child.path())?;
        if metadata.file_type().is_symlink() {
            return Err(invalid_data("skill snapshot contains a symlink"));
        }
        if metadata.is_dir() {
            make_tree_readonly(&child.path())?;
        }
    }
    set_directory_mode(directory)
}

fn remove_readonly_tree(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        for child in fs::read_dir(path)? {
            remove_readonly_tree(&child?.path())?;
        }
        set_private_directory_mode(path)?;
        fs::remove_dir(path)
    } else {
        if !metadata.file_type().is_symlink() {
            set_credential_mode(path)?;
        }
        fs::remove_file(path)
    }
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
        .find_map(|(index, line)| (line.trim() == "---").then_some(index))
    else {
        return Ok((None, None));
    };
    let mut name = None;
    let mut description = None;
    for line in &lines[1..end] {
        if let Some(value) = line.strip_prefix("name:") {
            if name.is_some() {
                return Err(());
            }
            name = parse_yaml_string(value);
        } else if let Some(value) = line.strip_prefix("description:") {
            if description.is_some() {
                return Err(());
            }
            description = parse_yaml_string(value);
        }
    }
    Ok((name, description))
}

fn parse_yaml_string(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty()
        || value == "null"
        || value == "~"
        || value.starts_with('|')
        || value.starts_with('>')
    {
        return None;
    }
    let parsed = if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
        serde_json::from_str::<String>(value).ok()?
    } else if value.starts_with('\'') && value.ends_with('\'') && value.len() >= 2 {
        value[1..value.len() - 1].replace("''", "'")
    } else if value.starts_with(['"', '\'']) {
        return None;
    } else {
        value.to_owned()
    };
    (!parsed.trim().is_empty()).then_some(parsed)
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
    let mut sorted = files.to_vec();
    sorted.sort_by(|left, right| left.path.cmp(&right.path));
    Digest::of(&sorted)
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

fn read_file_nofollow(path: &Path) -> io::Result<(Vec<u8>, fs::Metadata)> {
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

    let mut file = options.open(path)?;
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
