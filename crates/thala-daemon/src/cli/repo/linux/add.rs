use super::*;
use crate::config::ForgeAccessRecord;
use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};

fn original(config: &DaemonConfig) -> Result<RepoRegistrationRecord, CliError> {
    let db = database(config)?;
    let mut first = config
        .registrations()
        .next()
        .ok_or(CliError::Rejected("原 repo 未登記"))?;
    let (low, high, gates): (Option<String>, Option<String>, bool) = db
        .query_row(
            "SELECT min(repo), max(repo), EXISTS(SELECT 1 FROM gates) FROM claims",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|_| CliError::Store)?;
    if low != high
        || low.as_deref() == Some("")
        || gates && low.is_none()
        || !first.repo_id.is_empty() && low.as_ref().is_some_and(|id| *id != first.repo_id)
    {
        return Err(CliError::Rejected(
            "原 repo 與歷史 claim 或 gate 歸屬不符，請依手冊核對",
        ));
    }
    DaemonConfig::check_git_dir(&Path::new(&first.repo_dir).join(".git"), false)
        .map_err(io_at("檢查原 repo 目錄"))?;
    if first.repo_id.is_empty() {
        first.repo_id = low.ok_or(CliError::Rejected("沒有歷史 claim，請先明定原 repo_id"))?;
        let id: String = db
            .query_row(
                "SELECT claim_id FROM claims ORDER BY created_seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .map_err(|_| CliError::Store)?;
        let facts = thala_store::facts::load_claim_facts(&db, &id.into())
            .map_err(|_| CliError::Rejected("無法核對原 repo 的目標分支 snapshot"))?;
        if !checkout(&first)?
            .commit_object_exists(&facts.merge_queue.current_tip)
            .map_err(io_at("核對原 repo 歷史"))?
        {
            return Err(CliError::Rejected(
                "原 checkout 缺少歷史 claim 的目標 commit",
            ));
        }
    }
    Ok(first)
}

/// 共用種入工具。只從 stdin 交付暫存清單，不在命令列或錯誤輸出展開設定。
fn seed(
    config: &DaemonConfig,
    id: &str,
    source: &str,
    existing: bool,
) -> Result<BTreeMap<String, String>, CliError> {
    if source.is_empty() || source.starts_with('-') {
        return Err(CliError::Input("來源須為本機 repo、bundle 或 URL"));
    }
    let mut process = Command::new("python3")
        .args([
            "-I",
            "-c",
            include_str!("../../../../../../scripts/container/thala-ctl.d/seed-repo.py"),
            if existing {
                "--source-heads"
            } else {
                "--prepare"
            },
            if Path::new(source).is_file() {
                "1"
            } else {
                "0"
            },
            source,
            "-",
            id,
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(io_at("啟動種入工具"))?;
    let written = serde_json::to_writer(process.stdin.take().unwrap(), config);
    let output = process.wait_with_output().map_err(io_at("等待種入"))?;
    written.map_err(io_at("傳入暫存設定"))?;
    if !output.status.success() {
        return Err(CliError::Rejected(
            "種入或比對失敗，請先執行 git ls-remote <來源> 檢查存取權、HEAD 與分支，再核對目的目錄",
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(io_at("讀取來源 refs"))
}

// 查詢來源和種入都在鎖外。取得排他鎖後才比對 checkout，不能沿用等鎖前的本地 refs。
// 受管分支由 CAS 前進，index 與工作檔可能停在較早的版本。
fn compare_heads(
    git: &GitCli,
    source: &BTreeMap<String, String>,
    existing: bool,
) -> Result<(), CliError> {
    let mut actual = git
        .for_each_ref("refs/heads/")
        .map_err(io_at("列出 checkout 分支"))?
        .into_iter()
        .map(|(name, oid)| (name, oid.to_string()))
        .collect::<BTreeMap<_, _>>();
    if let Some(head) = git.head_commit(&git.repo_dir).map_err(io_at("檢查 HEAD"))? {
        actual.insert("HEAD".into(), head.to_string());
    }
    if &actual == source {
        return Ok(());
    }
    let mut message = String::from("來源與 checkout 不符");
    for key in source.keys().chain(actual.keys()).collect::<BTreeSet<_>>() {
        if actual.get(key) != source.get(key) {
            message.push_str(&format!(
                "\n{key} 來源={} checkout={}",
                source.get(key).map_or("缺少", String::as_str),
                actual.get(key).map_or("缺少", String::as_str)
            ));
        }
    }
    if existing {
        message.push_str(&format!(
            "\n若尚未登記，核對後可用保留的 checkout 本身當來源重跑 repo add（{}），登記後再用 sync-target 快轉上游",
            git.repo_dir.display()
        ));
    }
    Err(CliError::ConfigRejected(message))
}

pub(super) fn run(
    config: &DaemonConfig,
    path: &Path,
    id: String,
    branch: Option<String>,
    forge_path: Option<PathBuf>,
    source: &str,
) -> Result<String, CliError> {
    let mut next = config.clone();
    if config.repos.is_empty() {
        next.repos.push(original(config)?);
        next.repo_id.clear();
        next.repo_dir.clear();
        next.forge = None;
    }
    let forge: Option<ForgeAccessRecord> = forge_path
        .map(read_json)
        .transpose()
        .map_err(config_at("讀取 forge 設定"))?;
    if forge.as_ref().is_some_and(|a| {
        !crate::github::forge_enabled(a)
            || a.token_file.is_empty()
            || !Path::new(&a.token_file)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
    }) {
        return Err(CliError::Input("forge 設定或 token_file 相對路徑無效"));
    }
    let registered = next.repos.iter().find(|r| r.repo_id == id);
    let retained = if registered.is_none() {
        remove::retained_checkout(path, &id)?
    } else {
        None
    };
    let reuse = retained.is_some();
    let dest = registered
        .map(|r| PathBuf::from(&r.repo_dir))
        .or(retained)
        .unwrap_or_else(|| {
            parent(Path::new(&config.paths.state_dir))
                .join("git")
                .join(&id)
        });
    let entry = RepoRegistrationRecord {
        repo_id: id.clone(),
        repo_dir: dest.to_string_lossy().into_owned(),
        target_branch: branch,
        forge,
    };
    let already = registered.is_some();
    if let Some(old) = registered {
        if old != &entry {
            return Err(CliError::Rejected(
                "同一 ID 已登記不同的目標分支或 forge 設定",
            ));
        }
    } else {
        next.repos.push(entry.clone());
    }
    next.validate()
        .map_err(|e| CliError::ConfigRejected(crate::cli::config_diagnostic(&e)))?;
    next.scoped_repo(&entry, true)
        .map_err(io_at("檢查種入目錄"))?;
    let existing = match fs::read_dir(&dest) {
        Ok(mut contents) => contents.next().is_some(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(io_at("檢查目的目錄")(e)),
    };
    let (stage, expected) = if existing {
        next.for_repo(&id).map_err(io_at("檢查保留的 checkout"))?;
        (None, seed(&next, &id, source, true)?)
    } else {
        if already
            || reuse
            || database(config)?
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM claims WHERE repo=?1)",
                    [&id],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(|_| CliError::Store)?
        {
            return Err(CliError::Rejected("找不到原 checkout，不可重種覆蓋歷史"));
        }
        fs::create_dir_all(parent(&dest)).map_err(io_at("建立 Git 父目錄"))?;
        let stage = tempfile::Builder::new()
            .prefix(".thala-add-")
            .tempdir_in(parent(&dest))
            .map_err(io_at("建立私有種入目錄"))?;
        let mut temporary = next.clone();
        temporary.repos.last_mut().unwrap().repo_dir = stage.path().to_string_lossy().into_owned();
        (Some(stage), seed(&temporary, &id, source, false)?)
    };
    let directory = stage.as_ref().map_or(dest.as_path(), |s| s.path());
    let git_dir = directory.join(".git");
    let _repo = lock_directory(&git_dir, false, WAIT, "等待 repo 鎖逾時")?;
    if git_dir
        .join(crate::gates::SYNC_PENDING)
        .try_exists()
        .map_err(io_at("檢查同步標記"))?
    {
        return Err(CliError::Rejected("請先完成 repo 同步"));
    }
    let mut seeded = entry;
    seeded.repo_dir = directory.to_string_lossy().into_owned();
    let git = checkout(&seeded)?;
    compare_heads(&git, &expected, existing)?;
    git.fsck_target().map_err(io_at("檢查 Git 物件完整性"))?;
    let _writer = config_lock(path, false)?;
    recheck(path, config)?;
    if already {
        return Ok(format!("repo={id} 已登記，checkout 相同"));
    }
    if config.repos.is_empty() && original(config)? != next.repos[0] {
        return Err(CliError::Rejected("原 repo 歷史已變更，請重試"));
    }
    if let Some(stage) = stage {
        fs::rename(stage.path(), &dest).map_err(io_at("移入已驗證的 checkout"))?;
        File::open(parent(&dest))
            .and_then(|dir| dir.sync_all())
            .map_err(io_at("同步 checkout 目錄"))?;
    }
    next.for_repo(&id).map_err(io_at("重新核對 checkout"))?;
    publish(path, config, &next.repos)?;
    Ok(format!("repo={id} 已登記，請用 repo list 確認載入狀態"))
}
