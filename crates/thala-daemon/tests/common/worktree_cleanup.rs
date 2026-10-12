use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::TestRuntime;
use thala_domain::ids::CommitId;
use thala_domain::projection::DoctorEntry;
use thala_git::cli::GitCli;

pub fn managed_orphan(runtime: &TestRuntime, name: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(&runtime.paths.worktree_root)
        .join("claim-worktree")
        .join(name)
        .join("1");
    fs::create_dir_all(path.parent().expect("managed orphan has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(&path, &head, None)
        .map_err(io::Error::other)?;
    Ok(path)
}

pub fn add_worktree(runtime: &TestRuntime, path: &Path) -> io::Result<CommitId> {
    fs::create_dir_all(path.parent().expect("worktree has parent"))?;
    let git = GitCli::open(runtime.repo_dir.clone()).map_err(io::Error::other)?;
    let head = git
        .head_commit(&runtime.repo_dir)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("fixture repository has no HEAD"))?;
    git.worktree_add(path, &head, None)
        .map_err(io::Error::other)?;
    Ok(head)
}

pub fn reconcile(
    runtime: &TestRuntime,
    connection: &rusqlite::Connection,
    now_unix: u64,
) -> io::Result<Vec<DoctorEntry>> {
    let config = super::daemon_config(runtime)?;
    Ok(thala_daemon::worktree::worktree_reconcile(
        &config, connection, now_unix,
    ))
}

pub fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
