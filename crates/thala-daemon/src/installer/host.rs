#[path = "handoff.rs"]
pub(super) mod handoff;

use super::*;
use clap::{Parser, Subcommand};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
const SMOKE_DEADLINE_SECONDS: u64 = 1800;
pub(super) const POST_INSTALL_DEADLINE: Duration = Duration::from_secs(60);
pub(super) const POST_INSTALL_RETRY: Duration = Duration::from_secs(3);
pub(super) use std::fs::{self, File, OpenOptions};
pub(super) use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
pub(super) use std::path::{Path, PathBuf};
pub(super) use std::time::{Duration, SystemTime, UNIX_EPOCH};
pub(super) use thala_domain::ids::ClaimId;
pub(super) use thala_domain::replacement_fence::{
    installer_next, InstallerBindingRecord, InstallerLockRecord, InstallerReplacementRecord,
    InstallerRunId, InstallerRunRecord, InstallerStepEvent, InstallerStepKind, InstallerStopReason,
    OwnerSignoffRecord, ReplacementFence,
};

// 摘要與長度均取自同一次讀取。交接與退役各自依原有路徑規則開檔。
pub(super) fn file_sha256(mut file: File) -> io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut bytes = 0;
    loop {
        let n = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buffer[..n]);
        bytes += n as u64;
    }
    Ok((
        thala_domain::digest::Digest(hash.finalize().into()).to_string(),
        bytes,
    ))
}

pub(super) fn io_error(error: impl std::fmt::Display) -> InstallerError {
    InstallerError::Journal(error.to_string())
}
#[cfg(feature = "test-support")]
fn installer_kill_seq(environment: &BTreeMap<String, String>) -> Option<u64> {
    environment
        .get("THALA_INSTALLER_KILL_SEQ")
        .and_then(|value| value.parse().ok())
}
#[cfg(feature = "test-support")]
fn installer_kill_point(environment: &BTreeMap<String, String>) -> Option<String> {
    environment.get("THALA_INSTALLER_KILL_POINT").cloned()
}
#[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
fn installer_kill_seq(_environment: &BTreeMap<String, String>) -> Option<u64> {
    None
}
#[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
fn installer_kill_point(_environment: &BTreeMap<String, String>) -> Option<String> {
    None
}
pub(super) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub(super) fn nonce() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reject symlinks in every existing path component before opening or deleting anything.
pub(super) fn checked_path(path: &Path) -> Result<PathBuf, InstallerError> {
    if !path.is_absolute() {
        return Err(InstallerError::OutsideRoot);
    }
    let path = path.to_path_buf();
    let mut at = PathBuf::new();
    for component in path.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(InstallerError::OutsideRoot);
        }
        at.push(component);
        match fs::symlink_metadata(&at) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(InstallerError::OutsideRoot)
            }
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(path)
}
pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, InstallerError> {
    let bytes = read_json_bytes(path)?;
    serde_json::from_slice(&bytes).map_err(io_error)
}
fn read_json_bytes(path: &Path) -> Result<Vec<u8>, InstallerError> {
    checked_path(path)?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(InstallerError::OutsideRoot);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io_error)?;
    Ok(bytes)
}
#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(dead_code)]
pub(super) fn read_cortex_config(
    path: &Path,
) -> Result<(super::cortex::CortexInstallConfigRecord, String), InstallerError> {
    use sha2::{Digest, Sha256};
    let bytes = read_json_bytes(path)?;
    let config: super::cortex::CortexInstallConfigRecord =
        serde_json::from_slice(&bytes).map_err(io_error)?;
    if config.readback_samples == 0 || config.retire.volumes.is_empty() {
        return Err(io_error("讀回樣本數與退役 volume 清單不可為空"));
    }
    super::retire::retire_plan(&config.retire.container, &config.retire.volumes)
        .map_err(InstallerError::Adapter)?;
    Ok((config, format!("{:x}", Sha256::digest(&bytes))))
}
#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(dead_code)]
pub(super) fn cortex_binding(
    fixed_list_sha256: String,
    source_tree: &str,
    machine_id: &Path,
    owner_uid: u32,
    home: &Path,
    instance: &str,
    deployment_sha256: String,
) -> Result<InstallerBindingRecord, InstallerError> {
    let mut components = Path::new(instance).components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(io_error("instance 必須是單一目錄名稱"));
    }
    checked_path(home)?;
    let host_id = fs::read_to_string(machine_id).map_err(io_error)?;
    let host_id = host_id.trim();
    if host_id.is_empty() {
        return Err(io_error("machine-id 不可為空"));
    }
    let state_dir = home.join(".local/state/thala-installer").join(instance);
    let path_string = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| io_error("路徑不是 UTF-8"))
    };
    Ok(InstallerBindingRecord {
        adapter_kind: "cortex".into(),
        fixed_list_sha256,
        source_tree: source_tree.into(),
        host_id: host_id.into(),
        owner_uid,
        home: path_string(home)?,
        state_dir: path_string(&state_dir)?,
        deployment_sha256,
    })
}
#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(dead_code)]
pub(super) fn system_cortex_legacy(
    config: super::cortex::CortexInstallConfigRecord,
    journal: &Path,
) -> super::cortex::CortexLegacy<
    super::cortex_disable_exec::SystemHostOpsPort,
    super::cortex_writers::SystemProbePort,
    super::replacement_journal::FileReplacementJournal,
    super::cortex_git_exec::CommandGitPort,
    super::cortex_removal_exec::GitTrackedFilesPort,
    super::replacement_journal::FileReplacementJournal,
> {
    use std::cell::RefCell;
    let host = super::cortex_disable_exec::SystemHostOpsPort::new(
        config.systemctl,
        config.adapter.home.clone(),
        config.copy_roots,
    );
    super::cortex::CortexLegacy {
        config: config.adapter,
        host: RefCell::new(host),
        writer: super::cortex_writers::SystemProbePort,
        journal: RefCell::new(super::replacement_journal::FileReplacementJournal::new(
            journal.to_path_buf(),
        )),
        git: super::cortex_git_exec::CommandGitPort,
        tracked: super::cortex_removal_exec::GitTrackedFilesPort,
        removal_journal: RefCell::new(super::replacement_journal::FileReplacementJournal::new(
            journal.to_path_buf(),
        )),
    }
}
#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(dead_code)]
pub(super) fn system_retiring_legacy(
    config: super::cortex::CortexInstallConfigRecord,
    journal: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<impl LegacyAdapterPort, InstallerError> {
    let retire = config.retire.clone();
    let sample_count = config.readback_samples;
    let seed = config.instance.clone();
    let fixed_volumes = retire.volumes.clone();
    let plan = super::retire::retire_plan(&retire.container, &fixed_volumes)
        .map_err(InstallerError::Adapter)?;
    let inner = system_cortex_legacy(config, journal);
    Ok(super::retire_stage::RetiringLegacy {
        inner,
        port: std::cell::RefCell::new(super::retire_ports::DockerRetireHostPort {
            config: retire,
            environment: environment
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v)))
                .collect(),
            inventory_cache: None,
            bundle_cache: None,
        }),
        journal: std::cell::RefCell::new(super::replacement_journal::FileReplacementJournal::new(
            journal.to_path_buf(),
        )),
        plan,
        fixed_volumes,
        seed,
        sample_count,
    })
}
pub(super) fn atomic_json(path: &Path, value: &impl Serialize) -> Result<(), InstallerError> {
    checked_path(path)?;
    let parent = path.parent().ok_or(InstallerError::OutsideRoot)?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let temporary = parent.join(format!(".installer-{}.tmp", nonce()));
    let result = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(io_error)?;
        let mut out = std::io::BufWriter::new(&file);
        serde_json::to_writer_pretty(&mut out, value).map_err(io_error)?;
        out.write_all(b"\n").map_err(io_error)?;
        out.flush().map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
        fs::rename(&temporary, path).map_err(io_error)?;
        File::open(parent)
            .and_then(|file| file.sync_all())
            .map_err(io_error)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
#[allow(clippy::incompatible_msrv)] // Workspace pins Rust 1.96.1, matching existing Core/store locks.
pub(super) fn lock_state(state: &Path) -> Result<File, InstallerError> {
    checked_path(state)?;
    fs::create_dir_all(state).map_err(io_error)?;
    let path = state.join("installer.lock");
    checked_path(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(InstallerError::OutsideRoot);
    }
    file.try_lock().map_err(|_| InstallerError::LockHeld)?;
    let opened = file.metadata().map_err(io_error)?;
    let linked = fs::symlink_metadata(&path).map_err(io_error)?;
    if opened.ino() != linked.ino()
        || opened.dev() != linked.dev()
        || linked.file_type().is_symlink()
    {
        return Err(InstallerError::OutsideRoot);
    }
    Ok(file)
}
#[allow(clippy::incompatible_msrv)] // Workspace pins the std flock API.
pub(super) fn with_state_lock<T>(
    state: &Path,
    action: impl FnOnce(&File) -> Result<T, InstallerError>,
) -> Result<T, InstallerError> {
    let lock = lock_state(state)?;
    let result = action(&lock);
    // A concurrent fork may retain a duplicate descriptor even after this scope closes its fd.
    // Explicit unlock releases this completed scope's open-file-description lock in that case.
    lock.unlock().map_err(io_error)?;
    result
}
fn start_ticks(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
pub(super) fn fresh_run() -> InstallerRunRecord {
    InstallerRunRecord {
        id: InstallerRunId(format!("{}-{}", unix_now(), nonce())),
        step: InstallerStepKind::AcquireLock,
        fence: ReplacementFence::default(),
        first_scan: None,
        post_shutdown_scan: None,
        stopped: None,
        deletion_started: false,
        recovered_from: None,
        install_progress: None,
        aborted: false,
        target: None,
        replacement: None,
        journal_seq: 0,
    }
}
pub(super) fn step_number(step: InstallerStepKind) -> u8 {
    step as u8 + 1
}

fn monotonic_now() -> Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

pub(super) struct Engine<'a> {
    pub(super) state: PathBuf,
    pub(super) formal: Option<InstallerBindingRecord>,
    /// 第 14 步安裝後驗證的預期值（來自凍結設定；fixture 路徑為 None）。
    pub(super) post_install: Option<super::cortex::PostInstallExpectationRecord>,
    pub(super) legacy_root: Option<PathBuf>,
    pub(super) legacy_identity: Option<thala_domain::replacement_fence::InstallerTargetRecord>,
    pub(super) legacy: &'a dyn LegacyAdapterPort,
    pub(super) target: &'a dyn InstallTargetPort,
    pub(super) sleep: fn(Duration),
    pub(super) now: fn() -> Duration,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    pub(super) kill_seq: Option<u64>,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    pub(super) kill_point: Option<String>,
    pub(super) out: Box<dyn Write + 'a>,
}
/// 讀一次實測值並與預期值比較；不符時以 Adapter 錯誤回報全部不符項（以「；」相接）。
/// 成功時回傳實測值的單行 JSON。
fn check_post_install_facts(
    target: &dyn InstallTargetPort,
    expected: &super::cortex::PostInstallExpectationRecord,
) -> Result<String, InstallerError> {
    let facts = target.post_install_facts(&expected.target_branch)?;
    // 整合測試以 #[path] 引入本檔，預期值型別可能是另一份副本：以 serde 轉成比較函式的型別。
    let expected = serde_json::to_value(expected)
        .and_then(serde_json::from_value)
        .map_err(|e| InstallerError::Adapter(e.to_string()))?;
    let mismatches = super::post_install::judge_post_install(&expected, &facts);
    if !mismatches.is_empty() {
        return Err(InstallerError::Adapter(mismatches.join("；")));
    }
    serde_json::to_string(&facts).map_err(|e| InstallerError::Adapter(e.to_string()))
}

impl Engine<'_> {
    fn crash(&self, point: &str) {
        #[cfg(not(feature = "test-support"))]
        let _ = point;
        #[cfg(feature = "test-support")]
        if self.kill_point.as_deref() == Some(point) {
            #[cfg(test)]
            panic!("故障點：{point}");
            #[cfg(not(test))]
            std::process::abort();
        }
    }
    /// 第 15 步在 smoke_done 落盤後的交接 marker（M6 §7.2）：核對條件、寫入一次、續跑不重寫。
    fn handoff_marker_step(
        &self,
        run: &mut InstallerRunRecord,
        binding: &InstallerBindingRecord,
    ) -> Result<(), InstallerError> {
        let fail = |detail: String| InstallerError::Adapter(format!("交接條件：{detail}"));
        let mut progress = run
            .install_progress
            .clone()
            .ok_or_else(|| InstallerError::Adapter("缺少 install progress".into()))?;
        let mut unmet = Vec::new();
        if progress
            .post_install
            .as_ref()
            .and_then(|p| p.verified_unix)
            .is_none()
        {
            unmet.push("X12 安裝後驗證尚未通過".to_owned());
        }
        if progress.db_identity.is_none() {
            unmet.push("缺少 db_identity".to_owned());
        }
        let mut verified = None;
        match self.target.handoff_artifact() {
            Err(error) => unmet.push(format!("無法取得交接產物身分：{error}")),
            Ok(artifact) => match handoff::verify_evidence(&self.state, &artifact.image_digest) {
                Ok(evidence) => verified = Some((artifact, evidence)),
                Err(errors) => unmet.extend(
                    errors
                        .iter()
                        .map(|e| format!("{}：{}", e.condition, e.reason)),
                ),
            },
        }
        let (Some((artifact, evidence)), Some(db_identity)) =
            (verified, progress.db_identity.clone())
        else {
            return Err(fail(format!("未滿足 {}", unmet.join("；"))));
        };
        if !unmet.is_empty() {
            return Err(fail(format!("未滿足 {}", unmet.join("；"))));
        }
        let actual = handoff::marker_file_sha256(&self.state)
            .map_err(|e| fail(format!("marker 無效：{e}")))?;
        // journal 已有紀錄：檔案必須存在且 sha256 相符，不重寫。
        if let Some(recorded) = &progress.handoff_marker_sha256 {
            return match actual {
                None => Err(fail("journal 已記錄 marker 但檔案不存在".into())),
                Some(actual) if actual != *recorded => {
                    Err(fail("marker 檔內容與 journal 記錄的 sha256 不符".into()))
                }
                Some(_) => Ok(()),
            };
        }
        let expected = handoff::HandoffMarkerRecord::new(
            progress.installer_run_label.clone(),
            db_identity,
            format!("{}+{}", env!("CARGO_PKG_VERSION"), binding.source_tree),
            artifact.image_digest,
            artifact.binary_digest,
            evidence.evidence_manifest_sha256,
        );
        let recorded = match actual {
            // 落盤後、記 journal 前中斷：逐欄核對後補記，不重寫。
            Some(actual) => {
                let marker = handoff::read_marker(&self.state)
                    .map_err(|e| fail(format!("marker 無效：{e}")))?
                    .ok_or_else(|| fail("marker 檔案消失".into()))?;
                let fields = marker.mismatched_fields(&expected);
                if !fields.is_empty() {
                    return Err(fail(format!("既有 marker 欄位不符：{}", fields.join("、"))));
                }
                actual
            }
            None => {
                self.crash("15_before_marker");
                let sha = handoff::write_marker(&self.state, &expected)
                    .map_err(|e| fail(format!("寫入 marker 失敗：{e}")))?;
                self.crash("15_after_marker_before_journal");
                sha
            }
        };
        progress.handoff_marker_sha256 = Some(recorded);
        run.install_progress = Some(progress);
        self.save(run)
    }
    pub(super) fn save(&self, run: &mut InstallerRunRecord) -> Result<(), InstallerError> {
        let path = self.state.join("journal.json");
        if run.replacement.is_some() && path.try_exists().map_err(io_error)? {
            let disk: InstallerRunRecord = read_json(&path)?;
            if disk.id == run.id {
                if let (Some(current), Some(saved)) = (&mut run.replacement, disk.replacement) {
                    current.items = saved.items;
                }
            }
        }
        run.journal_seq = run
            .journal_seq
            .checked_add(1)
            .ok_or_else(|| io_error("journal seq overflow"))?;
        atomic_json(&self.state.join("journal.json"), run)?;
        // Only the test-support binary has crash injection. The journal is durable before it can fire.
        #[cfg(feature = "test-support")]
        if self.kill_seq == Some(run.journal_seq) {
            std::process::abort();
        }
        Ok(())
    }
    pub(super) fn write_lock_record(&self, run: &InstallerRunRecord) -> Result<(), InstallerError> {
        let record = InstallerLockRecord {
            run: run.id.clone(),
            pid: std::process::id(),
            start_time_ticks: start_ticks(std::process::id())
                .ok_or_else(|| io_error("/proc 不可讀"))?,
            nonce: nonce(),
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.state.join("installer.lock"))
            .map_err(io_error)?;
        file.set_len(0).map_err(io_error)?;
        file.rewind().map_err(io_error)?;
        serde_json::to_writer(&mut file, &record).map_err(io_error)?;
        file.sync_all().map_err(io_error)
    }
    fn event(
        &self,
        run: InstallerRunRecord,
        event: InstallerStepEvent,
    ) -> Result<InstallerRunRecord, InstallerError> {
        let (mut run, _) = installer_next(&run, &event);
        self.save(&mut run)?;
        Ok(run)
    }
    pub(super) fn failed(
        &self,
        run: InstallerRunRecord,
        detail: &str,
    ) -> Result<InstallerRunRecord, InstallerError> {
        let failing_step = run.step;
        let mut run = self.event(
            run,
            InstallerStepEvent::StepFailed {
                detail: detail.into(),
            },
        )?;
        if step_number(failing_step) <= 7 {
            run.step = InstallerStepKind::StopIfAnyFailed;
            self.save(&mut run)?;
        }
        Ok(run)
    }
    #[cfg(test)]
    #[cfg(feature = "test-support")]
    pub(super) fn execute(
        &mut self,
        recover: bool,
        dry_run: bool,
    ) -> Result<InstallerRunRecord, InstallerError> {
        self.verify_state()?;
        let state = self.state.clone();
        with_state_lock(&state, |_| self.execute_locked(recover, dry_run))
    }
    fn execute_locked(
        &mut self,
        recover: bool,
        dry_run: bool,
    ) -> Result<InstallerRunRecord, InstallerError> {
        self.verify_state()?;
        let journal = self.state.join("journal.json");
        let prior = if journal.try_exists().map_err(io_error)? {
            Some(read_json::<InstallerRunRecord>(&journal)?)
        } else {
            None
        };
        if self.formal.is_some() {
            if let Some(prior) = &prior {
                self.verify_target(prior)?;
            }
        }
        let replacement = if let Some(binding) = &self.formal {
            let value = if let Some(mut previous) = prior
                .as_ref()
                .filter(|run| recover && !run.aborted)
                .and_then(|run| run.replacement.clone())
            {
                previous.resume_removal = false;
                previous
            } else {
                let path = self.state.join("signoffs.json");
                let signoffs = if path.try_exists().map_err(io_error)? {
                    read_json(&path)?
                } else {
                    Vec::new()
                };
                InstallerReplacementRecord {
                    binding: binding.clone(),
                    items: Vec::new(),
                    signoffs,
                    resume_removal: false,
                }
            };
            value.validate().map_err(io_error)?;
            value.judge_signoffs(unix_now() as i64).map_err(io_error)?;
            Some(value)
        } else {
            None
        };
        if dry_run {
            let scan = self.legacy.authority_scan()?;
            let restart = self.legacy.writers_can_restart()?;
            writeln!(
                self.out,
                "OK dry-run：{}",
                serde_json::json!({"scan":scan,"restart_sources":restart})
            )
            .map_err(io_error)?;
            return Ok(fresh_run());
        }
        if let Some(prior) = prior.as_ref().filter(|prior| journal_binds_root(prior)) {
            self.verify_target(prior)?;
        }
        let mut run = if let Some(prior) = prior.filter(|p| !p.aborted) {
            if prior.step == InstallerStepKind::ReleaseLock && prior.stopped.is_none() {
                return Ok(prior);
            }
            if !recover {
                // The OS lock is free but an unfinished run is durable. Never silently take over.
                let holder: InstallerLockRecord = read_json(&self.state.join("installer.lock"))?;
                let reason = if start_ticks(holder.pid) == Some(holder.start_time_ticks) {
                    InstallerStopReason::LockHeld
                } else {
                    InstallerStopReason::LockHolderDead {
                        run: prior.id.clone(),
                    }
                };
                let mut refused = prior;
                refused.stopped = Some(reason);
                self.save(&mut refused)?;
                return Ok(refused);
            }
            let mut next = fresh_run();
            next.replacement = replacement.clone();
            next.target = prior.target;
            next.recovered_from = Some(prior.id);
            next.deletion_started = prior.deletion_started;
            next.install_progress = prior.install_progress;
            next.journal_seq = prior.journal_seq;
            if next.deletion_started {
                // Only durable verification of step 11 permits skipping legacy fencing/scanning.
                if step_number(prior.step) >= 12 {
                    next.step = prior.step;
                    next.fence = prior.fence;
                    next.post_shutdown_scan = prior.post_shutdown_scan;
                    next.first_scan = prior.first_scan;
                    self.save(&mut next)?;
                    self.write_lock_record(&next)?;
                    if !self.legacy.verify_absent()? {
                        next.stopped = Some(InstallerStopReason::AbsenceNotVerified);
                        self.save(&mut next)?;
                        return Ok(next);
                    }
                    return self.drive(next);
                }
                if self.formal.is_some() {
                    // 正式續跑（設計 §7.4）：不回頭重建停用與掃描，只核對入口仍停用、
                    // writer 無法復活，再依 journal 逐項紀錄續做第 10 步。
                    if let Some(replacement) = next.replacement.as_mut() {
                        replacement.resume_removal = true;
                    }
                    next.step = InstallerStepKind::VerifyFenceEffective;
                    next.fence = prior.fence;
                    next.post_shutdown_scan = prior.post_shutdown_scan;
                    next.first_scan = prior.first_scan;
                } else {
                    // fixture：部分刪除後丟棄所有舊的安全觀察，重跑第 2～9 步。
                    next.step = InstallerStepKind::EstablishFence;
                }
            } else {
                next.step = InstallerStepKind::EstablishFence;
            }
            next
        } else {
            fresh_run()
        };
        if self.formal.is_some() {
            // 續跑路徑已在 run.replacement 設好 resume_removal，不得被覆蓋。
            run.replacement = run.replacement.take().or(replacement);
        } else {
            run.target = Some(self.current_target()?);
        }
        self.save(&mut run)?;
        self.write_lock_record(&run)?;
        self.drive(run)
    }
    pub(super) fn drive(
        &mut self,
        mut run: InstallerRunRecord,
    ) -> Result<InstallerRunRecord, InstallerError> {
        loop {
            let before = run.step;
            run = self.step(run)?;
            if let Some(reason) = &run.stopped {
                writeln!(
                    self.out,
                    "[{}/17] {before:?} Stopped({reason:?})",
                    step_number(before)
                )
                .map_err(io_error)?;
                let message = if run.deletion_started {
                    "刪除已開始；請修正後 resume --recover"
                } else {
                    "資料已保留；請修正後 resume --recover 或 abort"
                };
                writeln!(self.out, "REFUSED {message}").map_err(io_error)?;
                return Ok(run);
            }
            writeln!(self.out, "[{}/17] {before:?} Done", step_number(before)).map_err(io_error)?;
            if before == InstallerStepKind::ReleaseLock {
                return Ok(run);
            }
        }
    }
    pub(super) fn step(
        &mut self,
        mut run: InstallerRunRecord,
    ) -> Result<InstallerRunRecord, InstallerError> {
        if self.formal.is_none()
            && run.step == InstallerStepKind::AcquireLock
            && run.target.is_none()
        {
            run.target = Some(self.current_target()?);
        }
        self.verify_target(&run)?;
        self.save(&mut run)?; // durable intent before every external effect
        let result: Result<InstallerStepEvent, InstallerError> = (|| {
            use InstallerStepEvent as E;
            use InstallerStepKind as S;
            Ok(match run.step {
                S::AcquireLock => {
                    run.first_scan = Some(self.legacy.authority_scan()?);
                    self.save(&mut run)?;
                    E::LockAcquired
                }
                // EstablishFence 是沿用的 journal 名稱，代表停用入口。
                S::EstablishFence => {
                    self.legacy.disable_entrypoints()?;
                    E::FenceEstablished
                }
                // VerifyFenceEffective 是沿用的 journal 名稱，代表確認入口停用。
                S::VerifyFenceEffective => {
                    let probes = self.legacy.probe_surfaces()?;
                    if probes.is_empty() {
                        return Err(InstallerError::Adapter("沒有 intake surface".into()));
                    }
                    // rejected 表示該入口已確認停用。
                    for (surface, rejected) in probes {
                        run = self.event(run.clone(), E::FenceProbe { surface, rejected })?;
                        if run.stopped.is_some() {
                            return Ok(E::StepSucceeded);
                        }
                    }
                    E::StepSucceeded
                }
                S::StopLegacy => {
                    self.legacy.stop_and_disable()?;
                    E::LegacyStopped
                }
                S::AwaitShutdownAck => E::ShutdownAcked {
                    acknowledged: self.legacy.shutdown_acknowledged(30)?,
                },
                S::AuthorityScan => E::Scanned(self.legacy.authority_scan()?),
                S::VerifyZero | S::StopIfAnyFailed => E::StepSucceeded,
                S::VerifyNoAutoRestart => {
                    if let Some(reason) = observe_restart(self.legacy, &mut self.sleep)? {
                        let writer = match reason {
                            InstallerStopReason::WriterCanRestart { writer } => writer,
                            _ => unreachable!(),
                        };
                        E::AutoRestartProbe {
                            writer,
                            can_restart: true,
                        }
                    } else {
                        E::StepSucceeded
                    }
                }
                S::RemoveLegacy => {
                    self.legacy.remove_all()?;
                    E::RemovalProgress { finished: true }
                }
                S::VerifyAbsent => E::AbsenceVerified {
                    absent: self.legacy.verify_absent()?,
                },
                S::InstallThala => {
                    if run.install_progress.is_none() {
                        run.install_progress = Some(InstallProgressRecord {
                            installer_run_label: run.id.0.clone(),
                            container_started: false,
                            volume_set_key: None,
                            repo_seeded: false,
                            healthy: false,
                            smoke_claim: None,
                            smoke_submitted: false,
                            smoke_done: false,
                            deployment_sha256: None,
                            db_identity: None,
                            smoke_submit_sha256: None,
                            post_install: None,
                            handoff_marker_sha256: None,
                        });
                        self.save(&mut run)?;
                    }
                    let mut progress = run.install_progress.clone().expect("created above");
                    let identity = self.target.deployment_identity()?;
                    if progress.deployment_sha256.is_some()
                        && progress.deployment_sha256 != identity
                    {
                        return Err(InstallerError::Adapter("部署身分與 journal 不符".into()));
                    }
                    if progress.deployment_sha256.is_none() && identity.is_some() {
                        if progress.container_started {
                            return Err(InstallerError::Adapter("部署身分與 journal 不符".into()));
                        }
                        progress.deployment_sha256 = identity;
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    // Revalidate ownership/key even when container_started was already journaled.
                    let key = self.target.install(&progress)?;
                    self.crash("12a_after_start_before_journal");
                    if progress
                        .volume_set_key
                        .as_ref()
                        .is_some_and(|prior| prior != &key)
                    {
                        return Err(InstallerError::Adapter("volume-set key 改變".into()));
                    }
                    progress.container_started = true;
                    progress.volume_set_key = Some(key);
                    run.install_progress = Some(progress.clone());
                    self.save(&mut run)?;
                    if !progress.repo_seeded {
                        self.target.seed_repo()?;
                        progress.repo_seeded = true;
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    self.crash("12b_after_seed");
                    if !progress.healthy {
                        self.crash("12c_before_health");
                        if !self.target.health()? {
                            return Err(InstallerError::Adapter("health 失敗".into()));
                        }
                        progress.healthy = true;
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    if let Some(identity) = self.target.db_identity()? {
                        if let Some(prior) = &progress.db_identity {
                            if prior != &identity {
                                return Err(InstallerError::Adapter(
                                    "DB 身分與 journal 不符".into(),
                                ));
                            }
                        } else {
                            progress.db_identity = Some(identity);
                            run.install_progress = Some(progress);
                            self.save(&mut run)?;
                        }
                    }
                    E::StepSucceeded
                }
                S::InitializeSqlite => {
                    let progress = run
                        .install_progress
                        .as_ref()
                        .ok_or_else(|| InstallerError::Adapter("缺少 install progress".into()))?;
                    self.target.verify_clean_state(progress)?;
                    self.crash("13_after_initialize");
                    E::StepSucceeded
                }
                S::Doctor if self.formal.is_some() => self.post_install_step(&mut run)?,
                S::Doctor => {
                    if self.target.doctor_clean()? {
                        E::StepSucceeded
                    } else {
                        E::StepFailed {
                            detail: "doctor".into(),
                        }
                    }
                }
                S::ProductionSmoke => {
                    let mut progress = run
                        .install_progress
                        .clone()
                        .ok_or_else(|| InstallerError::Adapter("缺少 install progress".into()))?;
                    if progress.smoke_claim.is_none() {
                        progress.smoke_claim =
                            Some(ClaimId(format!("smoke-{}", progress.installer_run_label)));
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    self.crash("15_after_claim_id");
                    let digest = self.target.prepare_smoke(&progress)?;
                    if progress.smoke_submit_sha256.is_some()
                        && progress.smoke_submit_sha256 != digest
                    {
                        return Err(InstallerError::Adapter(
                            "smoke 提交內容與 journal 不符".into(),
                        ));
                    }
                    if progress.smoke_submit_sha256.is_none() && digest.is_some() {
                        progress.smoke_submit_sha256 = digest;
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    // One monotonic deadline for the whole step, started before submission.
                    let deadline = (self.now)() + Duration::from_secs(SMOKE_DEADLINE_SECONDS);
                    if !progress.smoke_submitted {
                        self.target.submit_smoke_timeout(
                            &progress,
                            deadline.saturating_sub((self.now)()),
                        )?;
                        self.crash("15_after_submit_before_journal");
                        progress.smoke_submitted = true;
                        run.install_progress = Some(progress.clone());
                        self.save(&mut run)?;
                    }
                    if !progress.smoke_done {
                        let mut done = false;
                        loop {
                            if (self.now)() > deadline {
                                break;
                            }
                            // Include query time in the deadline; a late success is still
                            // a timeout, and no sleep or further poll follows expiry.
                            let remaining = deadline.saturating_sub((self.now)());
                            let ready = self.target.smoke_done_timeout(&progress, remaining)?;
                            let now = (self.now)();
                            if now > deadline {
                                break;
                            }
                            if ready {
                                done = true;
                                break;
                            }
                            let remaining = deadline.saturating_sub(now);
                            if remaining.is_zero() {
                                break;
                            }
                            (self.sleep)(remaining.min(Duration::from_secs(1)));
                        }
                        if !done {
                            return Err(InstallerError::Adapter(
                                "等待 done 逾時（1800 秒）".into(),
                            ));
                        }
                        self.crash("15_after_done_before_journal");
                        progress.smoke_done = true;
                        run.install_progress = Some(progress);
                        self.save(&mut run)?;
                    }
                    if let Some(binding) = self.formal.clone() {
                        self.handoff_marker_step(&mut run, &binding)?;
                    }
                    E::StepSucceeded
                }
                S::EnableThala => {
                    self.target.enable_intake()?;
                    E::StepSucceeded
                }
                S::ReleaseLock => E::StepSucceeded,
            })
        })();
        match result {
            Ok(event) => {
                let mut next = self.event(run, event)?;
                if next.stopped.is_some() && step_number(next.step) <= 7 {
                    next.step = InstallerStepKind::StopIfAnyFailed;
                    self.save(&mut next)?;
                }
                Ok(next)
            }
            Err(error) => {
                // A failed journal write is never converted to a recoverable step outcome.
                if matches!(error, InstallerError::Journal(_)) {
                    return Err(error);
                }
                let detail = match (&error, run.step) {
                    (InstallerError::Adapter(detail), InstallerStepKind::ProductionSmoke)
                        if detail.starts_with("交接條件：") =>
                    {
                        detail.clone()
                    }
                    (InstallerError::Adapter(detail), InstallerStepKind::ProductionSmoke) => {
                        format!("Thala smoke：{detail}")
                    }
                    (InstallerError::Adapter(detail), InstallerStepKind::Doctor)
                        if self.formal.is_some() =>
                    {
                        format!("安裝後驗證：{detail}")
                    }
                    _ => error.to_string(),
                };
                writeln!(self.out, "診斷：{detail}").map_err(io_error)?;
                self.failed(run, &detail)
            }
        }
    }
    /// 等到 `ready` 為 true；每 3 秒重試，60 秒期限以 Engine 的 now／sleep 計。
    fn poll_until(
        &mut self,
        what: &str,
        mut ready: impl FnMut(&Self) -> Result<bool, InstallerError>,
    ) -> Result<(), InstallerError> {
        let deadline = (self.now)() + POST_INSTALL_DEADLINE;
        loop {
            if ready(self)? {
                return Ok(());
            }
            let now = (self.now)();
            if now >= deadline {
                return Err(InstallerError::Adapter(format!(
                    "{what}（{} 秒內未恢復）",
                    POST_INSTALL_DEADLINE.as_secs()
                )));
            }
            (self.sleep)(deadline.saturating_sub(now).min(POST_INSTALL_RETRY));
        }
    }
    fn save_post_install(
        &self,
        run: &mut InstallerRunRecord,
        progress: &InstallProgressRecord,
    ) -> Result<(), InstallerError> {
        run.install_progress = Some(progress.clone());
        self.save(run)
    }
    /// 第 14 步（正式路徑）：存活確認、doctor、比較、重啟恰一次、重啟後再驗。
    fn post_install_step(
        &mut self,
        run: &mut InstallerRunRecord,
    ) -> Result<InstallerStepEvent, InstallerError> {
        let expected = self
            .post_install
            .clone()
            .ok_or_else(|| InstallerError::Adapter("缺少安裝後驗證預期值".into()))?;
        let mut progress = run
            .install_progress
            .clone()
            .ok_or_else(|| InstallerError::Adapter("缺少 install progress".into()))?;
        // a. 存活只以 health 判斷；停止時以 install 啟動既有部署。
        if !self.target.health()? {
            self.target.install(&progress)?;
            self.poll_until("daemon 未存活", |e| e.target.health())?;
        }
        // b.
        if !self.target.doctor_clean()? {
            return Ok(InstallerStepEvent::StepFailed {
                detail: "doctor".into(),
            });
        }
        // c. 第一次比較：不符不重啟。
        let compare = |e: &Self| check_post_install_facts(e.target, &expected);
        compare(self)?;
        // d. 重啟恰一次，依 journal 沿用。
        let mut record = progress.post_install.clone().unwrap_or_default();
        if record.instance_after_restart.is_none() {
            let current = self.target.runtime_instance_id()?;
            let before = match record.instance_before_restart.clone() {
                Some(before) => before,
                None => {
                    record.instance_before_restart = Some(current.clone());
                    progress.post_install = Some(record.clone());
                    self.save_post_install(run, &progress)?; // 重啟前先落盤意圖
                    self.crash("14_after_intent");
                    current.clone()
                }
            };
            if current == before {
                self.target.restart()?;
                self.crash("14_after_restart_before_journal");
            }
            let after = self.target.runtime_instance_id()?;
            if after == before {
                return Err(InstallerError::Adapter(
                    "重啟後 runtime instance id 未改變".into(),
                ));
            }
            record.instance_after_restart = Some(after);
            progress.post_install = Some(record.clone());
            self.save_post_install(run, &progress)?;
        }
        // e. 重啟後再驗。
        self.poll_until("重啟後 health 或 doctor 未通過", |e| {
            Ok(e.target.health()? && e.target.doctor_clean()?)
        })?;
        let observed = compare(self)?;
        record.expected = Some(
            serde_json::to_string(&expected).map_err(|e| InstallerError::Adapter(e.to_string()))?,
        );
        record.observed = Some(observed);
        record.verified_unix = Some(unix_now());
        progress.post_install = Some(record);
        self.save_post_install(run, &progress)?;
        Ok(InstallerStepEvent::StepSucceeded)
    }
    pub(super) fn current_target(
        &self,
    ) -> Result<thala_domain::replacement_fence::InstallerTargetRecord, InstallerError> {
        let root = self
            .legacy_root
            .as_ref()
            .ok_or_else(|| io_error("缺少 fixture 根目錄"))?;
        let root = fs::canonicalize(checked_path(root)?).map_err(io_error)?;
        let current = super::rooted::Root::open(&root)?.identity(&root)?;
        if Some(&current) != self.legacy_identity.as_ref() {
            return Err(InstallerError::Journal("legacy 根目錄已被替換".into()));
        }
        Ok(current)
    }
    fn verify_state(&self) -> Result<(), InstallerError> {
        if let Some(binding) = &self.formal {
            let state = fs::canonicalize(checked_path(&self.state)?).map_err(io_error)?;
            let expected =
                fs::canonicalize(checked_path(Path::new(&binding.state_dir))?).map_err(io_error)?;
            if state != expected {
                return Err(io_error("state 路徑與綁定不符"));
            }
        }
        Ok(())
    }
    fn verify_target(&self, run: &InstallerRunRecord) -> Result<(), InstallerError> {
        if let Some(binding) = &self.formal {
            if run.replacement.as_ref().map(|r| &r.binding) != Some(binding) {
                return Err(io_error("正式綁定不符"));
            }
            return Ok(());
        }
        if run.target.as_ref() != Some(&self.current_target()?) {
            return Err(InstallerError::Journal(
                "legacy adapter fixture 的根目錄身分與原 run 不符或未記錄".into(),
            ));
        }
        Ok(())
    }
    #[cfg(test)]
    #[cfg(feature = "test-support")]
    pub(super) fn abort(&self) -> Result<InstallerRunRecord, InstallerError> {
        self.verify_state()?;
        with_state_lock(&self.state, |_| self.abort_locked())
    }
    fn abort_locked(&self) -> Result<InstallerRunRecord, InstallerError> {
        let mut run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        if self.formal.is_some() {
            self.verify_target(&run)?;
        }
        if !journal_binds_root(&run) {
            if run.aborted {
                return Ok(run);
            }
            return Err(InstallerError::Adapter("abort 只適用於 Stop".into()));
        }
        self.verify_target(&run)?;
        if run.deletion_started {
            return Err(InstallerError::Adapter(
                "刪除已開始，只能 resume --recover".into(),
            ));
        }
        if run.aborted {
            return Ok(run);
        }
        if run.stopped.is_none() {
            return Err(InstallerError::Adapter("abort 只適用於 Stop".into()));
        }
        self.save(&mut run)?;
        self.legacy.reenable_entrypoints()?;
        run.aborted = true;
        self.save(&mut run)?;
        Ok(run)
    }
}

// 只讓明確選用的單元測試接管第 9 步的等待。每次仍呼叫實際的重啟探測。
#[cfg(test)]
thread_local! {
    pub(super) static RESTART_WAIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

pub(super) fn observe_restart(
    legacy: &dyn LegacyAdapterPort,
    sleep: &mut dyn FnMut(Duration),
) -> Result<Option<InstallerStopReason>, InstallerError> {
    #[cfg(test)]
    let sleep = &mut |duration| match RESTART_WAIT.get() {
        Some(elapsed) => {
            assert_eq!(duration, Duration::from_millis(100));
            RESTART_WAIT.set(Some(elapsed + duration));
        }
        None => sleep(duration),
    };
    let window = legacy.restart_period_secs().saturating_mul(2).max(30);
    for tick in 0..=window.saturating_mul(10) {
        for (writer, can_restart) in legacy.writers_can_restart()? {
            if can_restart {
                return Ok(Some(InstallerStopReason::WriterCanRestart { writer }));
            }
        }
        if tick < window.saturating_mul(10) {
            sleep(Duration::from_millis(100));
        }
    }
    Ok(None)
}

#[derive(Parser)]
#[command(name = "thala-installer", about = "C9 host installer")]
pub(super) struct Cli {
    #[arg(long)]
    list_adapters: bool,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
pub(super) enum Command {
    #[cfg(any(feature = "test-support", feature = "replacement-install"))]
    Freeze {
        #[arg(long, value_parser = ["cortex"])]
        legacy: String,
        #[arg(long)]
        draft: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// 唯讀演練：只觀察並輸出 JSON 報告，不取鎖、不簽核、不寫狀態。
    #[cfg(any(feature = "test-support", feature = "replacement-install"))]
    Rehearse {
        #[arg(long, value_parser = ["cortex"])]
        legacy: String,
        #[arg(long)]
        config: PathBuf,
    },
    Handoff {
        #[arg(long)]
        config: PathBuf,
    },
    Run {
        #[arg(long, value_parser = ["fixture", "cortex"])]
        legacy: String,
        // replacement-install 不接受 fixture：此處不要求 --legacy-root，交由 run_cli_inner 回拒絕訊息。
        #[cfg_attr(
            feature = "test-support",
            arg(long, required_if_eq("legacy", "fixture"), conflicts_with = "config")
        )]
        #[cfg_attr(not(feature = "test-support"), arg(long, conflicts_with = "config"))]
        legacy_root: Option<PathBuf>,
        #[arg(
            long,
            required_if_eq("legacy", "cortex"),
            conflicts_with = "legacy_root"
        )]
        config: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    Resume {
        #[arg(long, required = true)]
        recover: bool,
        #[arg(long, required_unless_present = "config", conflicts_with = "config")]
        legacy_root: Option<PathBuf>,
        #[arg(
            long,
            required_unless_present = "legacy_root",
            conflicts_with = "legacy_root"
        )]
        config: Option<PathBuf>,
    },
    Abort {
        #[arg(long, required_unless_present = "config", conflicts_with = "config")]
        legacy_root: Option<PathBuf>,
        #[arg(
            long,
            required_unless_present = "legacy_root",
            conflicts_with = "legacy_root"
        )]
        config: Option<PathBuf>,
    },
    Signoff {
        #[arg(long, conflicts_with = "start_unix", required_unless_present = "start_unix", value_parser = parse_digest)]
        fixed_list_sha256: Option<String>,
        #[arg(
            long,
            conflicts_with = "fixed_list_sha256",
            required_unless_present = "fixed_list_sha256"
        )]
        start_unix: Option<i64>,
    },
    Status,
}
fn parse_digest(value: &str) -> Result<String, String> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(value.to_owned())
    } else {
        Err("digest 必須為 64 位小寫 hex".into())
    }
}

/// Entry point shared by the host executable and its process fixtures.
pub fn run_cli(
    arguments: Vec<OsString>,
    environment: BTreeMap<String, String>,
    current_dir: PathBuf,
) -> u8 {
    run_cli_inner(arguments, environment, current_dir, None)
}

/// Test-support process harness: exercises the candidate engine with an injected target port.
/// The installed executable always uses CtlTarget and its prerequisite check.
#[cfg(feature = "test-support")]
pub fn run_fixture_cli(
    arguments: Vec<OsString>,
    environment: BTreeMap<String, String>,
    current_dir: PathBuf,
    target: &dyn InstallTargetPort,
) -> u8 {
    run_fixture_cli_with_sleep(
        arguments,
        environment,
        current_dir,
        target,
        std::thread::sleep,
    )
}

struct Fixture<'a> {
    target: &'a dyn InstallTargetPort,
    #[cfg(feature = "test-support")]
    sleep: fn(Duration),
}

/// 跨程序測試以同一個安裝流程執行，在父程序核對每個等待要求後才繼續。
#[cfg(feature = "test-support")]
pub fn run_fixture_cli_with_sleep(
    arguments: Vec<OsString>,
    environment: BTreeMap<String, String>,
    current_dir: PathBuf,
    target: &dyn InstallTargetPort,
    sleep: fn(Duration),
) -> u8 {
    run_cli_inner(
        arguments,
        environment,
        current_dir,
        Some(Fixture { target, sleep }),
    )
}

fn run_cli_inner(
    arguments: Vec<OsString>,
    environment: BTreeMap<String, String>,
    current_dir: PathBuf,
    target: Option<Fixture<'_>>,
) -> u8 {
    if arguments.get(1).and_then(|s| s.to_str()) == Some("--build-info") {
        println!(
            "{}",
            serde_json::json!({"build_flavor": if cfg!(feature="test-support") { "test_support" } else if cfg!(feature="replacement-install") { "replacement_install" } else { "release" },
            "source_tree": option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown")})
        );
        return 0;
    }
    let cli = Cli::parse_from(arguments);
    if cli.list_adapters {
        println!(
            "{}",
            if cfg!(feature = "test-support") {
                "fixture"
            } else if cfg!(feature = "replacement-install") {
                "cortex"
            } else {
                "M4 無正式 legacy adapter（M6）"
            }
        );
        return 0;
    }
    let Some(command) = cli.command else {
        eprintln!("缺少子命令");
        return 2;
    };
    #[cfg(any(feature = "test-support", feature = "replacement-install"))]
    if let Command::Freeze {
        ref draft, ref out, ..
    } = command
    {
        let draft = if draft.is_absolute() {
            draft.clone()
        } else {
            current_dir.join(draft)
        };
        let out = if out.is_absolute() {
            out.clone()
        } else {
            current_dir.join(out)
        };
        return match super::cortex_freeze::freeze(
            &draft,
            &out,
            environment.get("PATH").map(std::ffi::OsStr::new),
        ) {
            Ok(digest) => {
                println!("FROZEN sha256={digest} path={}", out.display());
                0
            }
            Err(error) => {
                eprintln!("REFUSED {error}");
                4
            }
        };
    }
    #[cfg(any(feature = "test-support", feature = "replacement-install"))]
    if let Command::Rehearse { ref config, .. } = command {
        let config = if config.is_absolute() {
            config.clone()
        } else {
            current_dir.join(config)
        };
        return match super::cortex_rehearse::run_system(&config, &environment) {
            Ok(report) => {
                println!("{report}");
                0
            }
            Err(error) => {
                eprintln!("REFUSED {error}");
                4
            }
        };
    }
    if let Command::Handoff { ref config } = command {
        let result = (|| -> Result<_, String> {
            let config = if config.is_absolute() {
                config.clone()
            } else {
                current_dir.join(config)
            };
            let (config, _) = read_cortex_config(&config).map_err(|e| e.to_string())?;
            let state = environment
                .get("THALA_INSTALLER_STATE")
                .ok_or("缺少 THALA_INSTALLER_STATE")?;
            let state = PathBuf::from(state);
            let state = if state.is_absolute() {
                state
            } else {
                current_dir.join(state)
            };
            let state = checked_path(&state).map_err(|e| e.to_string())?;
            let mut components = Path::new(&config.instance).components();
            if !matches!(components.next(), Some(std::path::Component::Normal(_)))
                || components.next().is_some()
            {
                return Err("instance 必須是單一目錄名稱".into());
            }
            let expected = config
                .adapter
                .home
                .join(".local/state/thala-installer")
                .join(&config.instance);
            if state != expected {
                return Err("state 路徑與綁定不符".into());
            }
            handoff::read_marker(&state)
        })();
        return match result {
            Ok(marker) => {
                println!(
                    "{}",
                    serde_json::json!({"present": marker.is_some(), "marker": marker})
                );
                0
            }
            Err(error) => {
                eprintln!("{error}");
                1
            }
        };
    }
    #[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
    if matches!(command, Command::Run { ref legacy, .. } if legacy != "cortex") {
        eprintln!("此產物只支援 cortex");
        return 2;
    }
    if !cfg!(feature = "test-support")
        && !cfg!(feature = "replacement-install")
        && !matches!(command, Command::Status)
    {
        eprintln!("M4 無正式 legacy adapter（M6）");
        return 2;
    }
    let Some(state) = environment.get("THALA_INSTALLER_STATE").map(PathBuf::from) else {
        eprintln!("缺少 THALA_INSTALLER_STATE");
        return 2;
    };
    let state = if state.is_absolute() {
        state
    } else {
        current_dir.join(state)
    };
    match dispatch_with_target(command, &state, &environment, &current_dir, target) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("REFUSED {error}");
            if matches!(error, InstallerError::LockHeld) {
                3
            } else {
                4
            }
        }
    }
}
#[cfg(test)]
#[cfg(feature = "test-support")]
pub(super) fn dispatch(
    command: Command,
    state: &Path,
    environment: &BTreeMap<String, String>,
    current_dir: &Path,
) -> Result<u8, InstallerError> {
    dispatch_with_target(command, state, environment, current_dir, None)
}
fn journal_binds_root(run: &InstallerRunRecord) -> bool {
    !(run.aborted || run.step == InstallerStepKind::ReleaseLock && run.stopped.is_none())
}

fn dispatch_with_target(
    command: Command,
    state: &Path,
    environment: &BTreeMap<String, String>,
    current_dir: &Path,
    fixture: Option<Fixture<'_>>,
) -> Result<u8, InstallerError> {
    let target_override = fixture.as_ref().map(|f| f.target);
    if matches!(command, Command::Status) {
        let run: InstallerRunRecord = read_json(&state.join("journal.json"))?;
        println!("{}", serde_json::to_string_pretty(&run).map_err(io_error)?);
        return Ok(0);
    }
    if let Command::Signoff {
        fixed_list_sha256,
        start_unix,
    } = command
    {
        return with_state_lock(state, |_| {
            let path = state.join("signoffs.json");
            let mut signoffs: Vec<OwnerSignoffRecord> = if path.try_exists().map_err(io_error)? {
                read_json(&path)?
            } else {
                Vec::new()
            };
            let recorded_unix = unix_now() as i64;
            let signoff = match (fixed_list_sha256, start_unix) {
                (Some(fixed_list_sha256), None) => OwnerSignoffRecord::FixedList {
                    fixed_list_sha256: parse_digest(&fixed_list_sha256).map_err(io_error)?,
                    recorded_unix,
                },
                (None, Some(start_unix)) => OwnerSignoffRecord::StartTime {
                    start_unix,
                    recorded_unix,
                },
                _ => return Err(io_error("簽核參數須恰好一個")),
            };
            if signoffs.iter().any(|existing| {
                std::mem::discriminant(existing) == std::mem::discriminant(&signoff)
            }) {
                return Err(io_error("同種簽核已存在"));
            }
            signoffs.push(signoff);
            atomic_json(&path, &signoffs)?;
            Ok(0)
        });
    }
    #[cfg(any(feature = "test-support", feature = "replacement-install"))]
    {
        let cortex = match &command {
            Command::Run {
                legacy,
                config,
                dry_run,
                ..
            } if legacy == "cortex" => Some((config.as_ref(), false, *dry_run, false)),
            Command::Resume {
                config: Some(config),
                recover,
                ..
            } => Some((Some(config), *recover, false, false)),
            Command::Abort {
                config: Some(config),
                ..
            } => Some((Some(config), false, false, true)),
            _ => None,
        };
        if let Some((config, recover, dry, abort)) = cortex {
            let config = config.ok_or_else(|| io_error("缺少 config"))?;
            #[cfg(feature = "test-support")]
            return dispatch_cortex(
                state,
                environment,
                current_dir,
                config,
                recover,
                dry,
                abort,
                target_override,
                Path::new("/etc/machine-id"),
                crate::platform::unix::current_uid_gid().0,
                &|config, journal| {
                    Box::new(
                        system_retiring_legacy(config, journal, environment)
                            .expect("退役計畫設定無效"),
                    )
                },
            );
            #[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
            return dispatch_cortex_system(
                state,
                environment,
                current_dir,
                config,
                recover,
                dry,
                abort,
                target_override,
            );
        }
        #[cfg(feature = "test-support")]
        {
            let (root, recover, dry, abort) = match command {
                Command::Run {
                    legacy,
                    legacy_root,
                    config: _,
                    dry_run,
                } => {
                    if legacy != "fixture" {
                        return Err(InstallerError::Adapter("M4 只接受 fixture".into()));
                    }
                    (
                        legacy_root.ok_or_else(|| io_error("缺少 legacy-root"))?,
                        false,
                        dry_run,
                        false,
                    )
                }
                Command::Resume {
                    recover,
                    legacy_root,
                    config: _,
                } => (
                    legacy_root.ok_or_else(|| io_error("缺少 legacy-root"))?,
                    recover,
                    false,
                    false,
                ),
                Command::Abort {
                    legacy_root,
                    config: _,
                } => (
                    legacy_root.ok_or_else(|| io_error("缺少 legacy-root"))?,
                    false,
                    false,
                    true,
                ),
                Command::Status
                | Command::Signoff { .. }
                | Command::Freeze { .. }
                | Command::Rehearse { .. }
                | Command::Handoff { .. } => {
                    unreachable!()
                }
            };
            let root = if root.is_absolute() {
                root
            } else {
                current_dir.join(root)
            };
            let state = checked_path(state)?;
            // Read terminal state under the lock before touching the legacy root. A completed
            // resume or repeated abort remains valid even after that root was removed.
            let result = with_state_lock(&state, |_| {
                let journal = state.join("journal.json");
                if journal.try_exists().map_err(io_error)? {
                    let recorded: InstallerRunRecord = read_json(&journal)?;
                    if !journal_binds_root(&recorded) {
                        if abort && recorded.aborted || !abort && !recorded.aborted {
                            return Ok(recorded);
                        }
                        if abort {
                            return Err(InstallerError::Adapter("abort 只適用於 Stop".into()));
                        }
                    }
                }
                let root = fs::canonicalize(checked_path(&root)?).map_err(io_error)?;
                if root.starts_with(&state) || state.starts_with(&root) {
                    return Err(InstallerError::OutsideRoot);
                }
                let legacy = FixtureLegacy::open(&root)?;
                let target = CtlTarget::from_environment(&state, environment)?;
                let direct = if !dry
                    && target_override.is_none()
                    && environment
                        .get("THALA_DEPLOYMENT")
                        .is_some_and(|v| v == "direct")
                {
                    Some(super::direct_target::DirectTarget::from_environment(
                        &state,
                        environment,
                    )?)
                } else {
                    None
                };
                let selected: &dyn InstallTargetPort = target_override.unwrap_or_else(|| {
                    direct
                        .as_ref()
                        .map_or(&target as &dyn InstallTargetPort, |d| d)
                });
                let mut engine = Engine {
                    state: state.clone(),
                    formal: None,
                    post_install: None,
                    legacy_identity: Some(legacy.identity(&root)?),
                    legacy_root: Some(root),
                    legacy: &legacy,
                    target: selected,
                    sleep: fixture.as_ref().map_or(std::thread::sleep, |f| f.sleep),
                    now: monotonic_now,
                    kill_seq: installer_kill_seq(environment),
                    kill_point: installer_kill_point(environment),
                    out: Box::new(io::stdout()),
                };
                if abort {
                    engine.abort_locked()
                } else {
                    if journal.try_exists().map_err(io_error)? {
                        let recorded: InstallerRunRecord = read_json(&journal)?;
                        if journal_binds_root(&recorded) {
                            engine.verify_target(&recorded)?;
                            if let Some(progress) = &recorded.install_progress {
                                if !dry
                                    && progress.deployment_sha256.is_some()
                                    && progress.deployment_sha256
                                        != selected.deployment_identity()?
                                {
                                    return Err(InstallerError::Adapter(
                                        "部署身分與 journal 不符".into(),
                                    ));
                                }
                                if progress.container_started
                                    && progress.deployment_sha256.is_none()
                                    && direct.is_some()
                                {
                                    return Err(InstallerError::Adapter(
                                        "部署身分與 journal 不符".into(),
                                    ));
                                }
                            }
                        }
                    }
                    if target_override.is_none() && !dry {
                        if let Some(direct) = &direct {
                            direct.require_contract()?;
                        } else {
                            target.require_contract()?;
                        }
                    }
                    engine.execute_locked(recover, dry)
                }
            })?;
            Ok(if result.stopped.is_some() && !result.aborted {
                3
            } else {
                0
            })
        }
        #[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
        {
            Err(InstallerError::Adapter("此產物只支援 cortex".into()))
        }
    }
    #[cfg(not(any(feature = "test-support", feature = "replacement-install")))]
    {
        let _ = state;
        Err(InstallerError::Adapter(
            "M4 無正式 legacy adapter（M6）".into(),
        ))
    }
}

#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(clippy::too_many_arguments)]
fn dispatch_cortex_inner(
    state: &Path,
    environment: &BTreeMap<String, String>,
    current_dir: &Path,
    config_path: &Path,
    recover: bool,
    dry: bool,
    abort: bool,
    target_override: Option<&dyn InstallTargetPort>,
    machine_id: &Path,
    owner_uid: u32,
    factory: &dyn Fn(super::cortex::CortexInstallConfigRecord, &Path) -> Box<dyn LegacyAdapterPort>,
) -> Result<u8, InstallerError> {
    if environment.get("THALA_DEPLOYMENT").map(String::as_str) != Some("direct") {
        return Err(io_error("cortex 必須使用 direct 部署"));
    }
    let config_path = if config_path.is_absolute() {
        config_path.to_path_buf()
    } else {
        current_dir.join(config_path)
    };
    let (mut config, digest) = read_cortex_config(&config_path)?;
    // 安裝（含 --dry-run）與續跑都需要完整的安裝後驗證設定；abort 不受限。
    let post_install = config.post_install.take();
    if !abort {
        match &post_install {
            None => return Err(io_error("凍結設定缺少 post_install（安裝後驗證預期值）")),
            Some(expected) => {
                if let Err(errors) = expected.validate() {
                    return Err(io_error(format!(
                        "凍結設定 post_install 無效：{}",
                        errors.join("；")
                    )));
                }
            }
        }
    }
    let state = if state.is_absolute() {
        state.to_path_buf()
    } else {
        current_dir.join(state)
    };
    let state = checked_path(&state)?;
    let mut binding = cortex_binding(
        digest,
        option_env!("THALA_BUILD_SOURCE_TREE").unwrap_or("unknown"),
        machine_id,
        owner_uid,
        &config.adapter.home,
        &config.instance,
        String::new(),
    )?;
    // 鎖前以字面路徑核對：路徑不符時不得建立任何目錄或檔案。
    if state != Path::new(&binding.state_dir) {
        return Err(io_error("state 路徑與綁定不符"));
    }
    let direct = if target_override.is_none() {
        Some(super::direct_target::DirectTarget::from_environment(
            &state,
            environment,
        )?)
    } else {
        None
    };
    let target: &dyn InstallTargetPort = match target_override {
        Some(target) => target,
        None => direct.as_ref().unwrap(),
    };
    // 刪除前先核對交接證據（第 15 步已在刪除之後，屆時才發現缺漏只能停在半途）。
    // 已開始刪除的 resume 與 abort 不受限，仍由第 15 步把關。
    if !abort {
        let journal = state.join("journal.json");
        let deletion_started = recover
            && !dry
            && journal.try_exists().map_err(io_error)?
            && read_json::<InstallerRunRecord>(&journal)
                .map(|prior| prior.deletion_started && !prior.aborted)
                .unwrap_or(false);
        if !deletion_started {
            let mut unmet = Vec::new();
            match target.handoff_artifact() {
                Err(error) => unmet.push(format!("無法取得交接產物身分：{error}")),
                Ok(artifact) => {
                    if let Err(errors) = handoff::verify_evidence(&state, &artifact.image_digest) {
                        unmet.extend(
                            errors
                                .iter()
                                .map(|e| format!("{}：{}", e.condition, e.reason)),
                        );
                    }
                }
            }
            if !unmet.is_empty() {
                return Err(InstallerError::Adapter(format!(
                    "交接條件：刪除前核對未滿足 {}",
                    unmet.join("；")
                )));
            }
        }
    }
    binding.deployment_sha256 = target
        .deployment_identity()?
        .ok_or_else(|| io_error("缺少部署身分"))?;
    with_state_lock(&state, |_| {
        let legacy = factory(config, &state.join("journal.json"));
        let mut engine = Engine {
            state: state.clone(),
            formal: Some(binding),
            post_install,
            legacy_root: None,
            legacy_identity: None,
            legacy: legacy.as_ref(),
            target,
            sleep: std::thread::sleep,
            now: monotonic_now,
            kill_seq: installer_kill_seq(environment),
            kill_point: installer_kill_point(environment),
            out: Box::new(io::stdout()),
        };
        engine.verify_state()?;
        if let Some(direct) = &direct {
            if !dry && !abort {
                direct.require_contract()?;
            }
        }
        let run = if abort {
            engine.abort_locked()?
        } else {
            engine.execute_locked(recover, dry)?
        };
        Ok(if run.stopped.is_some() && !run.aborted {
            3
        } else {
            0
        })
    })
}

#[cfg(feature = "test-support")]
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_cortex(
    state: &Path,
    environment: &BTreeMap<String, String>,
    current_dir: &Path,
    config_path: &Path,
    recover: bool,
    dry: bool,
    abort: bool,
    target_override: Option<&dyn InstallTargetPort>,
    machine_id: &Path,
    owner_uid: u32,
    factory: &dyn Fn(super::cortex::CortexInstallConfigRecord, &Path) -> Box<dyn LegacyAdapterPort>,
) -> Result<u8, InstallerError> {
    dispatch_cortex_inner(
        state,
        environment,
        current_dir,
        config_path,
        recover,
        dry,
        abort,
        target_override,
        machine_id,
        owner_uid,
        factory,
    )
}

#[cfg(all(feature = "replacement-install", not(feature = "test-support")))]
#[allow(clippy::too_many_arguments)]
fn dispatch_cortex_system(
    state: &Path,
    environment: &BTreeMap<String, String>,
    current_dir: &Path,
    config_path: &Path,
    recover: bool,
    dry: bool,
    abort: bool,
    target_override: Option<&dyn InstallTargetPort>,
) -> Result<u8, InstallerError> {
    dispatch_cortex_inner(
        state,
        environment,
        current_dir,
        config_path,
        recover,
        dry,
        abort,
        target_override,
        Path::new("/etc/machine-id"),
        crate::platform::unix::current_uid_gid().0,
        &|config, journal| {
            Box::new(
                system_retiring_legacy(config, journal, environment).expect("退役計畫設定無效"),
            )
        },
    )
}

#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[path = "target.rs"]
pub(super) mod target;
#[cfg(any(feature = "test-support", feature = "replacement-install"))]
#[allow(unused_imports)]
pub(super) use target::CtlTarget;
#[cfg(feature = "test-support")]
pub fn run_fake_legacy(arguments: Vec<OsString>, current_dir: PathBuf, executable: PathBuf) -> u8 {
    super::fixture::run(arguments, current_dir, executable)
}
