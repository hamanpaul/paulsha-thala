//! D5 唯讀演練：只觀察、不簽核、不取鎖、不寫任何狀態，輸出一行 JSON 報告。
//!
//! 報告是給主控與 owner 看的事實，不是判定；各節獨立計算，某節出錯只記錄在該節。
use super::cortex::CortexInstallConfigRecord;
use super::cortex_disable::DisableEntryKind;
use super::cortex_disable_exec::{observe_disabled, HostOpsPort};
use super::cortex_git_exec::GitPort;
use super::cortex_inventory::EntryKind;
use super::cortex_removal::{judge_removal, RemovalActionRecord, RemovalJudgmentRecord};
use super::cortex_removal_exec::{
    observe_removal, open_step, validate_disabled_paths, verify_absent_items, TrackedFilesPort,
};
use super::cortex_writers::{scan_legacy_roots, WriterProbePort};
use super::host::{io_error, read_cortex_config};
use super::retire::judge_retire_ready;
use super::retire_exec::RetireHostPort;
use super::InstallerError;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// 單一節的結果：本文、錯誤與阻擋項。
#[derive(Default)]
struct Section {
    body: Map<String, Value>,
    errors: Vec<String>,
    blockers: Vec<String>,
}

impl Section {
    fn fail(error: impl std::fmt::Display) -> Self {
        Self {
            errors: vec![error.to_string()],
            ..Self::default()
        }
    }
    fn set(&mut self, key: &str, value: Value) {
        self.body.insert(key.into(), value);
    }
    fn finish(mut self, name: &str, blocking: &mut Vec<String>) -> Value {
        if !self.errors.is_empty() {
            self.body
                .insert("error".into(), Value::String(self.errors.join("；")));
        }
        blocking.extend(self.errors.iter().map(|e| format!("{name}: 錯誤：{e}")));
        blocking.extend(self.blockers.iter().map(|b| format!("{name}: {b}")));
        Value::Object(self.body)
    }
}

fn expand(path: &str, home: &Path) -> PathBuf {
    path.strip_prefix("~/")
        .map_or_else(|| PathBuf::from(path), |p| home.join(p))
}

fn authority(config: &CortexInstallConfigRecord, writer: &dyn WriterProbePort) -> Section {
    let adapter = &config.adapter;
    let mut section = Section::default();
    let mut present = Vec::new();
    for (path, absent) in adapter
        .absent_roots
        .iter()
        .zip(verify_absent_items(&adapter.absent_roots))
    {
        match absent {
            Ok(true) => (),
            Ok(false) => {
                section.blockers.push(format!("預期不存在的根已出現: {}", path.display()));
                present.push(path.display().to_string());
            }
            Err(error) => section.errors.push(format!("{}: {error}", path.display())),
        }
    }
    section.set("absent_roots_present", json!(present));
    match scan_legacy_roots(writer, &adapter.authority_roots) {
        Ok(scan) => {
            if !scan.non_terminal_claims.is_empty() {
                section.blockers.push(format!("未終結 claim {} 筆", scan.non_terminal_claims.len()));
            }
            if scan.active_attempts > 0 {
                section.blockers.push(format!("進行中 attempt {} 筆", scan.active_attempts));
            }
            if scan.pending_effects > 0 {
                section.blockers.push(format!("未收斂外部效果 {} 筆", scan.pending_effects));
            }
            if !scan.live_writers.is_empty() {
                section.blockers.push(format!("存活 writer {} 個", scan.live_writers.len()));
            }
            section.set(
                "scan",
                json!({
                    "non_terminal_claims": scan.non_terminal_claims,
                    "active_attempts": scan.active_attempts,
                    "pending_effects": scan.pending_effects,
                    "live_writers": scan.live_writers,
                    "scanned_unix": scan.scanned_unix,
                }),
            );
        }
        Err(error) => section.errors.push(format!("{error:?}")),
    }
    section
}

fn writers(config: &CortexInstallConfigRecord, host: &mut impl HostOpsPort) -> Section {
    let inventory = &config.adapter.disable_inventory;
    let mut result: Vec<(String, bool)> = Vec::new();
    let mut collect = |host: &mut dyn HostOpsPort| -> Result<(), String> {
        for entry in &inventory.entries {
            let value = match &entry.kind {
                DisableEntryKind::UserTimer { unit, wants, .. } => {
                    let f = host.unit(unit, Some(wants))?.facts;
                    let wants_exists = f.wants_exists.ok_or("缺少 wants 狀態")?;
                    f.unit_file_state != "disabled" || wants_exists || f.active_state != "inactive"
                }
                DisableEntryKind::UserService { unit, wants } => {
                    let f = host.unit(unit, wants.as_deref())?.facts;
                    let wants_exists = if wants.is_some() {
                        f.wants_exists.ok_or("缺少 wants 狀態")?
                    } else {
                        false
                    };
                    f.unit_file_state != "disabled" || wants_exists
                }
                DisableEntryKind::ProgramCopy { path, .. } => {
                    host.copy(path)?.mode & 0o7777 != 0
                }
            };
            result.push((entry.id.clone(), value));
        }
        for process in host.processes()? {
            let old = process.started_unix < inventory.migrated_since_unix
                && inventory
                    .legacy_command_fragments
                    .iter()
                    .any(|fragment| process.command_line.contains(fragment));
            if old || process.command_line.contains("paulsha_cortex") {
                result.push((format!("pid:{}", process.pid), true));
            }
        }
        Ok(())
    };
    let mut section = Section::default();
    if let Err(error) = collect(host) {
        section.errors.push(error);
    }
    section
        .blockers
        .extend(result.iter().filter(|(_, a)| *a).map(|(id, _)| format!("writer 仍可啟動或存活：{id}")));
    section.set(
        "entries",
        Value::Array(
            result
                .iter()
                .map(|(id, can_restart)| json!({"id": id, "can_restart": can_restart}))
                .collect(),
        ),
    );
    section
}

fn disable(config: &CortexInstallConfigRecord, host: &mut impl HostOpsPort) -> Section {
    let adapter = &config.adapter;
    let mut section = Section::default();
    match observe_disabled(&adapter.disable_inventory, host, &adapter.probes) {
        Ok((evaluation, _)) => {
            section.blockers.extend(evaluation.blockers.iter().map(|b| format!("停用阻擋：{b:?}")));
            section.set(
                "blockers",
                json!(evaluation.blockers.iter().map(|b| format!("{b:?}")).collect::<Vec<_>>()),
            );
            section.set(
                "entries",
                Value::Array(
                    evaluation
                        .entries
                        .iter()
                        .map(|(id, disabled)| json!({"id": id, "disabled": disabled}))
                        .collect(),
                ),
            );
            section.set(
                "stop_processes",
                Value::Array(
                    evaluation
                        .stop_processes
                        .iter()
                        .map(|p| json!({"pid": p.pid, "command_line": p.command_line}))
                        .collect(),
                ),
            );
        }
        Err(error) => section.errors.push(error),
    }
    section
}

fn removal(config: &CortexInstallConfigRecord, tracked: &dyn TrackedFilesPort) -> Section {
    let adapter = &config.adapter;
    let plan = (|| -> Result<_, String> {
        let inventory = super::cortex_inventory::build_executable(&adapter.inventory)
            .map_err(|e| format!("{e:?}"))?;
        let mut clones = HashSet::new();
        let mut entries = Vec::new();
        for item in inventory.entries {
            let entry = item.entry();
            if let Some(id) = &entry.git_item {
                let path = expand(&entry.path, &adapter.home);
                let matches = match entry.kind {
                    EntryKind::Directory => {
                        clones.insert(id.clone())
                            && adapter
                                .git
                                .clones
                                .iter()
                                .any(|c| c.id == *id && Path::new(&c.path) == path)
                    }
                    EntryKind::GitRef => adapter
                        .git
                        .refs
                        .iter()
                        .any(|r| r.id == *id && r.ref_name == entry.path),
                    EntryKind::Worktree => adapter
                        .git
                        .worktrees
                        .iter()
                        .any(|w| w.id == *id && Path::new(&w.path) == path),
                    _ => false,
                };
                if !matches {
                    return Err("Git 清冊不一致".to_string());
                }
            } else {
                entries.push(item);
            }
        }
        if clones.len() != adapter.git.clones.len() {
            return Err("Git clone 清冊不一致".into());
        }
        let disabled: Vec<_> = adapter
            .disable_inventory
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                DisableEntryKind::ProgramCopy { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        let home = adapter.home.to_str().ok_or("HOME 不是 UTF-8")?.to_owned();
        validate_disabled_paths(&entries, &home, &disabled)?;
        let steps = super::cortex_removal::plan_removal(&entries, &home, &disabled)?;
        Ok((steps, home))
    })();
    let (steps, home) = match plan {
        Ok(plan) => plan,
        Err(error) => return Section::fail(error),
    };
    let mut section = Section::default();
    let mut items = Vec::new();
    for step in &steps {
        let action = match step.action {
            RemovalActionRecord::Remove => "remove".to_string(),
            RemovalActionRecord::RestoreMode { mode } => format!("restore_mode:{mode:o}"),
        };
        let expected = adapter.identities.get(&step.id);
        let judged: Result<String, String> = (|| {
            let (root, relative) = open_step(step)?;
            let facts = root.observe(&relative, true).map_err(|e| e.to_string())?;
            let observation = observe_removal(step, facts, tracked, &home)?;
            Ok(
                match judge_removal(&step.entry, expected, &observation, false, false, false, &home)? {
                    RemovalJudgmentRecord::Continue => "continue".into(),
                    RemovalJudgmentRecord::Completed => "completed".into(),
                    RemovalJudgmentRecord::Stop(reason)
                        if step.entry.rewritten_until_stop
                            && observation.exists
                            && observation.kind == Some(step.entry.kind)
                            && expected.is_some_and(|identity| observation.device == Some(identity.device) && observation.inode.is_some_and(|inode| inode != identity.inode))
                            && reason == "種類或身分改變" => {
                        match judge_removal(&step.entry, expected, &observation, false, false, true, &home)? {
                            RemovalJudgmentRecord::Continue => "rewritten_until_stop：writer 停止後接受".into(),
                            RemovalJudgmentRecord::Stop(reason) => format!("stop: {reason}"),
                            RemovalJudgmentRecord::Completed => "completed".into(),
                        }
                    }
                    RemovalJudgmentRecord::Stop(reason) => format!("stop: {reason}"),
                },
            )
        })();
        let path = step.path.display().to_string();
        let judgment = match judged {
            Ok(text) => {
                if text.starts_with("stop") {
                    section.blockers.push(format!("{path} {text}"));
                }
                json!(text)
            }
            Err(error) => {
                section.errors.push(format!("{path}: {error}"));
                json!(format!("error: {error}"))
            }
        };
        items.push(json!({"id": step.id, "path": path, "action": action, "judgment": judgment}));
    }
    section.set("steps", Value::Array(items));
    section
}

fn git(config: &CortexInstallConfigRecord, port: &dyn GitPort) -> Section {
    let record = &config.adapter.git;
    let mut section = Section::default();
    let mut mismatches = Vec::new();
    let mut refs = Vec::new();
    for item in &record.refs {
        let current = port.ref_oid(Path::new(&item.common_dir), &item.ref_name);
        match &current {
            Ok(Some(oid)) if *oid == item.oid => (),
            Ok(other) => mismatches.push(format!(
                "ref {} 目前 {} 與凍結 {} 不符",
                item.ref_name,
                other.as_deref().unwrap_or("不存在"),
                item.oid
            )),
            Err(error) => mismatches.push(format!("ref {} 觀察失敗：{error}", item.ref_name)),
        }
        refs.push(json!({
            "ref": item.ref_name,
            "frozen_oid": item.oid,
            "current_oid": current.ok().flatten(),
        }));
    }
    let mut worktrees = Vec::new();
    for item in &record.worktrees {
        let current = port
            .worktrees(Path::new(&item.common_dir))
            .map(|blocks| {
                let header = format!("worktree {}", item.path);
                blocks
                    .iter()
                    .find(|b| b.lines().any(|l| l == header))
                    .and_then(|b| b.lines().find_map(|l| l.strip_prefix("HEAD ").map(str::to_owned)))
            });
        match &current {
            Ok(Some(head)) if *head == item.head_oid => (),
            Ok(other) => mismatches.push(format!(
                "worktree {} 目前 HEAD {} 與凍結 {} 不符",
                item.path,
                other.as_deref().unwrap_or("未列出"),
                item.head_oid
            )),
            Err(error) => mismatches.push(format!("worktree {} 觀察失敗：{error}", item.path)),
        }
        worktrees.push(json!({
            "path": item.path,
            "frozen_head": item.head_oid,
            "current_head": current.ok().flatten(),
        }));
    }
    let mut clones = Vec::new();
    for item in &record.clones {
        let path = Path::new(&item.path);
        let exists = std::fs::symlink_metadata(path).is_ok();
        let mut entry = json!({"path": item.path, "exists": exists});
        if exists {
            match port.status_empty(path) {
                Ok(empty) => {
                    entry["status_empty"] = json!(empty);
                    if !empty {
                        mismatches.push(format!("clone {} 工作樹不乾淨", item.path));
                    }
                }
                Err(error) => mismatches.push(format!("clone {} status 觀察失敗：{error}", item.path)),
            }
            match port.stash_count(path) {
                Ok(count) => {
                    entry["stash_count"] = json!(count);
                    if count != 0 {
                        mismatches.push(format!("clone {} 有 {count} 筆 stash", item.path));
                    }
                }
                Err(error) => mismatches.push(format!("clone {} stash 觀察失敗：{error}", item.path)),
            }
        } else {
            mismatches.push(format!("clone {} 不存在", item.path));
        }
        clones.push(entry);
    }
    section.blockers.extend(mismatches.iter().cloned());
    section.set("refs", Value::Array(refs));
    section.set("worktrees", Value::Array(worktrees));
    section.set("clones", Value::Array(clones));
    section.set("mismatches", json!(mismatches));
    section
}

fn retire(retire: &mut impl RetireHostPort) -> Section {
    let mut section = Section::default();
    let record = |key: &str, result: Result<Value, String>, section: &mut Section| match result {
        Ok(value) => section.set(key, value),
        Err(error) => section.errors.push(format!("{key}: {error}")),
    };
    let facts = retire.facts();
    if let Ok(facts) = &facts {
        match judge_retire_ready(facts) {
            Ok(evaluation) => {
                let blockers: Vec<_> = evaluation.blockers.iter().map(|b| format!("{b:?}")).collect();
                section.blockers.extend(blockers.iter().map(|b| format!("退役阻擋：{b}")));
                section.set("blockers", json!(blockers));
            }
            Err(error) => section.errors.push(format!("judge: {error}")),
        }
    }
    record(
        "facts",
        facts.and_then(|f| serde_json::to_value(f).map_err(|e| e.to_string())),
        &mut section,
    );
    record("container_running", retire.container_running().map(|v| json!(v)), &mut section);
    record("restart_policy", retire.restart_policy().map(|v| json!(v)), &mut section);
    section
}

/// 彙整唯讀報告；只呼叫觀察方法。
pub fn rehearse<H, W, G, T, R>(
    config: &CortexInstallConfigRecord,
    fixed_list_sha256: &str,
    host: &mut H,
    writer: &W,
    git_port: &G,
    tracked: &T,
    retire_port: &mut R,
) -> Value
where
    H: HostOpsPort,
    W: WriterProbePort,
    G: GitPort,
    T: TrackedFilesPort,
    R: RetireHostPort,
{
    let mut blocking = Vec::new();
    let mut report = BTreeMap::new();
    report.insert("fixed_list_sha256", json!(fixed_list_sha256));
    report.insert("authority", authority(config, writer).finish("authority", &mut blocking));
    report.insert("writers", writers(config, host).finish("writers", &mut blocking));
    report.insert("disable", disable(config, host).finish("disable", &mut blocking));
    report.insert("removal", removal(config, tracked).finish("removal", &mut blocking));
    report.insert("git", git(config, git_port).finish("git", &mut blocking));
    report.insert("retire", retire(retire_port).finish("retire", &mut blocking));
    report.insert("blocking", json!(blocking));
    json!(report)
}

/// 以正式 port 執行演練並回傳一行 JSON；只有讀不到 config 才回錯誤。
pub fn run_system(
    config_path: &Path,
    environment: &std::collections::BTreeMap<String, String>,
) -> Result<String, InstallerError> {
    let (config, digest) = read_cortex_config(config_path)?;
    let mut host = super::cortex_disable_exec::SystemHostOpsPort::new(
        config.systemctl.clone(),
        config.adapter.home.clone(),
        config.copy_roots.clone(),
    );
    let mut retire_port = super::retire_ports::DockerRetireHostPort {
        config: config.retire.clone(),
        environment: environment
            .iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
        inventory_cache: None,
        bundle_cache: None,
    };
    let report = rehearse(
        &config,
        &digest,
        &mut host,
        &super::cortex_writers::SystemProbePort,
        &super::cortex_git_exec::CommandGitPort,
        &super::cortex_removal_exec::GitTrackedFilesPort,
        &mut retire_port,
    );
    serde_json::to_string(&report).map_err(io_error)
}
