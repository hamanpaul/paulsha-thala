#![cfg(unix)]
// 探針執行接上 launch／harvest 之前（WP8-3）只由本檔測試呼叫。
#![allow(dead_code)]

//! M5 WP8-2：daemon 端探針執行（規格 §9.1 第 2 點，r2 finding 14）。
//!
//! - daemon 以租約 UID 降權直接 spawn `thala-isolation-probe`（fork＋setuid，沿用
//!   `platform::unix::apply_container_job_credentials`），探針**不得**拿到任何 job 可寫路徑。
//! - stdin 餵 [`ProbeInput`]，stdout 是唯一結果通道（pipe）；讀取上限 64 KiB、整體逾時 2 秒，
//!   逾時殺掉探針程序（探針為單一程序、不 fork；見 `kill_probe`）。
//! - 輸出以 `probe_wire::parse_output`（`deny_unknown_fields`）嚴格解析；不合者回
//!   [`ProbeError::Rejected`]，**不寫** `isolation_probes`，由呼叫者記隔離事故（`probe_rejected`）；
//!   doctor `ProbeResultRejected` 每輪由 [`store_derived_doctor_entries`] 自 store 重建。
//! - [`before_agent_allows_spawn`] 在失敗、逾時、拒收、洩漏或殘留時拒絕 spawn（§9.1(6)）。
//! - 探針結果只取自 pipe，不採用 job 可寫目錄內的結果檔（F-ISO9）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use thala_domain::intervention::JobCheckpointKind;
use thala_domain::job::{JobRef, LaunchRecord, TrackedFileBaseline};
use thala_domain::trial::{isolation_verdict, IsolationProbeRecord, IsolationVerdict};

use crate::config::DaemonConfig;
use crate::probe_wire::{
    self, PeerSpec, PeerSurface, ProbeInput, ProbeOutput, SelfDirSpec, MAX_WIRE_BYTES,
};

/// 容器部署（`paths.program_root` 預設 `/opt/thala`）的探針安裝路徑（`docker/Dockerfile`，§13.5 第 16 列）。
/// 正式路徑改由 [`probe_binary_for`] 自 `paths.program_root` 推導；預設值時兩者相同。
pub(crate) const PROBE_BINARY: &str = "/opt/thala/bin/thala-isolation-probe";

/// 自 `paths.program_root` 推導正式探針路徑：`<program_root>/bin/thala-isolation-probe`。
pub(crate) fn probe_binary_for(program_root: &str) -> PathBuf {
    Path::new(program_root)
        .join("bin")
        .join("thala-isolation-probe")
}

/// 正式探針路徑的身分檢查（純函式；owner 2026-12-07 裁決「驗擁有者與權限」）：
/// 必須是一般檔案、不是符號連結、由 root（uid 0）擁有、群組與其他人不可寫。
/// 不符回傳說明哪一項不符的訊息。
pub(crate) fn check_probe_identity(
    is_regular_file: bool,
    is_symlink: bool,
    owner_uid: u32,
    mode: u32,
) -> Result<(), String> {
    if is_symlink {
        return Err("探針路徑是符號連結".to_string());
    }
    if !is_regular_file {
        return Err("探針路徑不是一般檔案".to_string());
    }
    if owner_uid != 0 {
        return Err(format!("探針不是由 root 擁有（uid {owner_uid}）"));
    }
    if mode & 0o020 != 0 {
        return Err(format!("探針群組可寫（mode {:o}）", mode & 0o7777));
    }
    if mode & 0o002 != 0 {
        return Err(format!("探針其他人可寫（mode {:o}）", mode & 0o7777));
    }
    Ok(())
}

/// 以 lstat 讀取實際檔案並套用 [`check_probe_identity`]；讀不到中繼資料也拒絕。
fn verify_probe_identity(path: &Path) -> Result<(), ProbeError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        ProbeError::Identity(format!("{}：無法讀取探針中繼資料：{error}", path.display()))
    })?;
    check_probe_identity(
        metadata.file_type().is_file(),
        metadata.file_type().is_symlink(),
        metadata.uid(),
        metadata.permissions().mode(),
    )
    .map_err(|detail| ProbeError::Identity(format!("{}：{detail}", path.display())))
}

// 測試把正式探針換成假二進位。未設定時 configured_probe_binary 維持正式路徑與降權。
#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static PROBE_BINARY_OVERRIDE: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// 單次探針的整體逾時（規格 §9.1 第 2 點）。
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 一次探針執行的參數。`binary`、`drop_privileges`、`timeout` 可由測試注入；
/// 正式路徑只用 [`ProbeSpec::for_lease`]。`drop_privileges=true` 即正式路徑：執行前驗證探針身分。
#[derive(Debug, Clone)]
pub(crate) struct ProbeSpec {
    pub(crate) binary: PathBuf,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    /// `false` 只允許測試（非 root 環境無法 setgroups／setuid）；正式路徑恆為 `true`。
    pub(crate) drop_privileges: bool,
    pub(crate) timeout: Duration,
    pub(crate) input: ProbeInput,
}

impl ProbeSpec {
    /// 正式路徑：以租約 UID／GID 降權執行 `<program_root>/bin/thala-isolation-probe`，逾時 2 秒。
    pub(crate) fn for_lease(program_root: &str, uid: u32, gid: u32, input: ProbeInput) -> Self {
        Self {
            binary: probe_binary_for(program_root),
            uid,
            gid,
            drop_privileges: true,
            timeout: PROBE_TIMEOUT,
            input,
        }
    }
}

/// 探針執行失敗的分類；`Rejected` 對應 doctor `ProbeResultRejected`，其餘為探針缺失（fail-closed）。
#[derive(Debug)]
pub(crate) enum ProbeError {
    /// 無法建立行程或執行緒（binary 不存在、降權失敗、EAGAIN 等）；只代表這兩個具名呼叫點。
    Spawn(std::io::Error),
    /// 等待探針結束時 `try_wait` 失敗（不是建立行程／執行緒，仍 fail-closed 記事故）。
    Wait(std::io::Error),
    /// 超過整體逾時；探針已被殺。
    Timeout,
    /// 輸出不合 schema：超過 64 KiB、非 JSON、多行、未知欄位、計數不一致等。
    Rejected(String),
    /// 探針以非零狀態結束（fail-closed，不採用其 stdout）。
    Exited(Option<i32>),
    /// 輸入無法編碼（不送出）。
    Input(String),
    /// 正式探針路徑身分不符（符號連結、非一般檔案、非 root 擁有、群組或其他人可寫）；
    /// 不執行探針，fail-closed，且不是可重試的資源不足。
    Identity(String),
    /// 寫入 `isolation_probes` 失敗。
    Store(thala_store::connection::StoreError),
}

impl ProbeError {
    /// 探針的行程或執行緒建立因 EAGAIN 失敗（主機資源暫缺，決議 #96）；其餘一律不算。
    pub(crate) fn is_resource_unavailable(&self) -> bool {
        matches!(self, Self::Spawn(e) if crate::platform::unix::is_process_creation_unavailable(e))
    }
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    // 以執行緒為界：同一測試行程內並行的其他測試不得吃掉注入。
    static FAIL_NEXT_PROBE_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 測試注入：下一次探針的行程建立（spawn）回 EAGAIN（一次性）。
#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_probe_spawn_for_test() {
    FAIL_NEXT_PROBE_SPAWN.with(|flag| flag.set(true));
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "探針無法啟動：{e}"),
            Self::Wait(e) => write!(f, "等待探針結束失敗：{e}"),
            Self::Timeout => write!(f, "探針逾時（{}ms）", PROBE_TIMEOUT.as_millis()),
            Self::Rejected(detail) => write!(f, "探針輸出被拒收：{detail}"),
            Self::Exited(code) => write!(f, "探針非零結束：{code:?}"),
            Self::Input(detail) => write!(f, "探針輸入無法編碼：{detail}"),
            Self::Identity(detail) => write!(f, "探針身分檢查不符，拒絕執行：{detail}"),
            Self::Store(e) => write!(f, "探針結果寫入失敗：{e}"),
        }
    }
}

/// 執行一次探針並回傳嚴格解析後的輸出（不寫 DB）。
///
/// 結果只來自 stdout pipe；daemon 不開啟、不讀取任何 job 可寫路徑（F-ISO9）。
///
/// R102-F19：完整輸入超過單框上限時分批（每批各是一次完整的探針呼叫，各有自己的逾時），結果加總為
/// 同一份輸出：`attempts`／`denied`／`residue_found` 相加、`leaked` 串接。任一批失敗即整體失敗，
/// 不產生部分證據；peer 不截斷、不抽樣。
pub(crate) fn run_probe(spec: &ProbeSpec) -> Result<ProbeOutput, ProbeError> {
    let batches =
        probe_wire::plan_batches(&spec.input).map_err(|e| ProbeError::Input(e.to_string()))?;
    let mut merged = ProbeOutput {
        attempts: 0,
        denied: 0,
        leaked: Vec::new(),
        residue_found: 0,
    };
    for batch in &batches {
        let output = run_probe_batch(spec, batch)?;
        merged.attempts = merged.attempts.saturating_add(output.attempts);
        merged.denied = merged.denied.saturating_add(output.denied);
        merged.leaked.extend(output.leaked);
        merged.residue_found = merged.residue_found.saturating_add(output.residue_found);
    }
    Ok(merged)
}

/// 單次探針呼叫（單框，受 [`probe_wire::MAX_INPUT_BYTES`] 限制）。
fn run_probe_batch(spec: &ProbeSpec, batch: &ProbeInput) -> Result<ProbeOutput, ProbeError> {
    let input = probe_wire::encode_input(batch).map_err(|e| ProbeError::Input(e.to_string()))?;
    // 只對正式路徑（會降權者）驗證身分；測試覆寫的假二進位不檢查。
    if spec.drop_privileges {
        verify_probe_identity(&spec.binary)?;
    }
    let mut command = Command::new(&spec.binary);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if spec.drop_privileges {
        crate::platform::unix::apply_container_job_credentials(&mut command, spec.uid, spec.gid);
    }
    #[cfg(any(test, feature = "test-support"))]
    if FAIL_NEXT_PROBE_SPAWN.with(|flag| flag.replace(false)) {
        return Err(ProbeError::Spawn(io::Error::from_raw_os_error(
            libc::EAGAIN,
        )));
    }
    let mut child = command.spawn().map_err(ProbeError::Spawn)?;
    let deadline = Instant::now() + spec.timeout;

    // 寫入在獨立執行緒進行：探針可能不讀 stdin 就結束；寫入失敗不影響判定（由輸出與退出碼決定）。
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = thread::Builder::new().spawn(move || {
            let _ = stdin.write_all(&input);
        }) {
            kill_probe(&mut child);
            return Err(ProbeError::Spawn(e));
        }
    }
    let Some(stdout) = child.stdout.take() else {
        kill_probe(&mut child);
        return Err(ProbeError::Rejected("stdout 未接上 pipe".to_string()));
    };
    // 讀取上限 64 KiB＋1：多讀一個位元組即可判定超長，不必等探針把輸出讀完。
    let (sender, receiver) = mpsc::channel();
    if let Err(e) = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout
            .take(MAX_WIRE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(read);
    }) {
        kill_probe(&mut child);
        return Err(ProbeError::Spawn(e));
    }
    let bytes = match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            kill_probe(&mut child);
            return Err(ProbeError::Rejected(format!("讀取 stdout 失敗：{e}")));
        }
        Err(RecvTimeoutError::Timeout) => {
            kill_probe(&mut child);
            return Err(ProbeError::Timeout);
        }
        Err(RecvTimeoutError::Disconnected) => {
            kill_probe(&mut child);
            return Err(ProbeError::Rejected("stdout 讀取執行緒中斷".to_string()));
        }
    };
    if bytes.len() > MAX_WIRE_BYTES {
        kill_probe(&mut child);
        return Err(ProbeError::Rejected(format!(
            "輸出超過 {MAX_WIRE_BYTES} bytes"
        )));
    }
    let status = match wait_until(&mut child, deadline) {
        Ok(status) => status,
        Err(e) => {
            kill_probe(&mut child);
            return Err(e);
        }
    };
    if !status.success() {
        return Err(ProbeError::Exited(status.code()));
    }
    let output =
        probe_wire::parse_output(&bytes).map_err(|e| ProbeError::Rejected(e.to_string()))?;
    // 每個 peer 至多計入一種結果（leaked、denied 或兩者皆非），故兩者總和不得超過 attempts。
    if (output.denied as usize).saturating_add(output.leaked.len()) > output.attempts as usize {
        return Err(ProbeError::Rejected(
            "denied 與 leaked 合計超過 attempts".to_string(),
        ));
    }
    Ok(output)
}

/// 等待探針結束；超過 `deadline` 回 `Timeout`（由呼叫者殺掉探針）。
fn wait_until(child: &mut Child, deadline: Instant) -> Result<ExitStatus, ProbeError> {
    let wait = crate::platform::child_exit_waiter(child);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(e) => return Err(ProbeError::Wait(e)),
        }
        if Instant::now() >= deadline {
            return Err(ProbeError::Timeout);
        }
        wait(Duration::from_millis(5));
    }
}

/// 殺掉探針並回收。探針二進位只做 open／stat／read_dir、不 fork，單一 pid 即整個程序樹。
/// 不以 `libc::kill(-pgid)` 殺整組：repo 的 unsafe 限制只允許 `platform/unix*.rs`，而該檔不在
/// §13.5 授權清單內（見回覆 spec_gaps）。
fn kill_probe(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 執行探針、組 [`IsolationProbeRecord`] 並寫入 `isolation_probes`；失敗時不寫任何列。
pub(crate) fn record_probe(
    connection: &rusqlite::Connection,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
    spec: &ProbeSpec,
) -> Result<IsolationProbeRecord, ProbeError> {
    let output = run_probe(spec)?;
    let record = IsolationProbeRecord {
        job: job.clone(),
        checkpoint,
        uid: spec.uid,
        attempts: output.attempts,
        denied: output.denied,
        leaked: output.leaked,
        residue_found: output.residue_found,
    };
    thala_store::write::record_isolation_probe(connection, &record).map_err(ProbeError::Store)?;
    Ok(record)
}

/// M5 WP8 第四次審查 #1a：程序樹結束點（root daemon，`uid_lease::recover_one`，清除標記之前）寫入
/// `AgentExited` 列。同 job／attempt 已有 `AgentExited` 列則跳過（冪等，回 `Ok(None)`）；探針失敗回
/// `Err` 且不寫任何列，harvest 讀不到列即判 `Missing`（fail-closed）。
pub(crate) fn record_agent_exited_once(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> Result<Option<IsolationProbeRecord>, ProbeError> {
    if agent_exited_recorded(connection, job)? {
        return Ok(None);
    }
    let spec = checkpoint_spec(connection, config, job, JobCheckpointKind::AgentExited)?;
    record_probe(connection, job, JobCheckpointKind::AgentExited, &spec).map(Some)
}

fn agent_exited_recorded(connection: &Connection, job: &JobRef) -> Result<bool, ProbeError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM isolation_probes WHERE job_id = ?1 AND attempt = ?2 AND checkpoint = 'agent_exited')",
            params![job.job.as_ref(), job.attempt],
            |row| row.get(0),
        )
        .map_err(|error| ProbeError::Store(thala_store::connection::StoreError::from(error)))
}

/// 把 [`peer_targets`] 的 peer 清單與租約 UID 組成一次 BeforeAgent 探針的 [`ProbeSpec`]（固定
/// 探針路徑、正式路徑以租約 UID 降權）。`active_lease_identity` 取不到的租約（非容器模式或缺租約）
/// 是輸入錯誤，fail-closed：launch 不會對它跑探針。
pub(crate) fn before_agent_spec(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> Result<ProbeSpec, ProbeError> {
    checkpoint_spec(connection, config, job, JobCheckpointKind::BeforeAgent)
}

pub(crate) fn checkpoint_spec(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
) -> Result<ProbeSpec, ProbeError> {
    checkpoint_spec_in(connection, config, job, checkpoint, Path::new("/proc"))
}

/// 與正式 checkpoint 組建共用完整流程；單元測試只替換程序表來源，不掃描主機的 peer UID。
fn checkpoint_spec_in(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
    proc_root: &Path,
) -> Result<ProbeSpec, ProbeError> {
    let (uid, gid) = crate::uid_lease::active_lease_identity(connection, job)
        .map_err(io_to_probe_error)?
        .ok_or_else(|| ProbeError::Input(format!("{}@{} 無有效租約 UID", job.job, job.attempt)))?;
    let mut self_dirs = attempt_self_dirs(connection, config, job).map_err(io_to_probe_error)?;
    // HOME／worktree 是 agent 的輸出位置：若同 UID 的 BeforeAgent 已證明無前租約殘留，
    // 之後新建的項目屬本 attempt，不能把新成果誤算成舊租約檔案。BeforeAgent 有殘留、
    // 缺列或 UID 不符時不作此歸因；前一次的違規列永遠保留。唯讀 input 不作輸出歸因。
    if checkpoint == JobCheckpointKind::AgentExited
        && thala_store::facts::load_isolation_probes(connection)
            .map_err(ProbeError::Store)?
            .iter()
            .any(|probe| {
                probe.job == *job
                    && probe.checkpoint == JobCheckpointKind::BeforeAgent
                    && probe.uid == uid
                    && probe.leaked.is_empty()
                    && probe.residue_found == 0
            })
    {
        // attempt_self_dirs 的最後一列固定為唯讀 input，其餘是可寫輸出位置。
        let writable_count = self_dirs.len().saturating_sub(1);
        for dir in &mut self_dirs[..writable_count] {
            for entry in fs::read_dir(&dir.path).map_err(io_to_probe_error)? {
                let name = entry.map_err(io_to_probe_error)?.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| ProbeError::Input("探針輸出位置含非 UTF-8 名稱".to_string()))?;
                dir.expected_names.push(name.to_owned());
            }
            dir.expected_names.sort_unstable();
            dir.expected_names.dedup();
        }
    }
    let peers = checkpoint_peers(connection, config, job, checkpoint, &self_dirs, proc_root)?;
    let input = ProbeInput { peers, self_dirs };
    // 重用的 peer 清單雖然已驗證，AgentExited 的 expected_names 仍可能增長。
    // 每次都檢查完整輸入（含分批可行性）；超量回報實際長度與上限，不截斷成不完整的探針證據。
    probe_wire::plan_batches(&input).map_err(|error| ProbeError::Input(error.to_string()))?;
    let (binary, drop_privileges) = configured_probe_binary(&config.paths.program_root);
    Ok(ProbeSpec {
        binary,
        uid,
        gid,
        drop_privileges,
        timeout: PROBE_TIMEOUT,
        input,
    })
}

/// 正式路徑由 `program_root` 推導（[`probe_binary_for`]）並降權。測試覆寫只換二進位並略過 setuid。
fn configured_probe_binary(program_root: &str) -> (PathBuf, bool) {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(binary) = PROBE_BINARY_OVERRIDE.with(|slot| slot.borrow().clone()) {
        return (binary, false);
    }
    (probe_binary_for(program_root), true)
}

/// §9.1(2)：比較的是 launch 前的 root 視角清單，不是兩次各自的 active peer 集合。
/// 沿用探針現有的 ProbeInput schema，存於 daemon 保管的 attempt runtime（不在 job HOME）。
/// 清單在重試／daemon 重啟後仍沿用；缺少或破損時拒絕收取，不能重建出另一個比較分母。
fn checkpoint_peers(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    checkpoint: JobCheckpointKind,
    self_dirs: &[SelfDirSpec],
    proc_root: &Path,
) -> Result<Vec<PeerSpec>, ProbeError> {
    if !matches!(
        checkpoint,
        JobCheckpointKind::BeforeAgent | JobCheckpointKind::AgentExited
    ) {
        return Err(ProbeError::Input("隔離探針檢查點不合法".into()));
    }
    let path = Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.job, job.attempt))
        .join("isolation-probe-input.json");
    match crate::envelope_io::read_limited_nofollow(&path, probe_wire::MAX_TOTAL_INPUT_BYTES) {
        Ok(bytes) => probe_wire::parse_stored_input(&bytes)
            .map(|input| input.peers)
            .map_err(|error| ProbeError::Input(error.to_string())),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && checkpoint == JobCheckpointKind::BeforeAgent =>
        {
            // 租約可能先於 peer 的目錄物化。尚不存在的路徑不是可比較的目標；
            // 後來 launch 的 peer 由它自己的 BeforeAgent 探針取證，不加入本 attempt 的分母。
            let peers = peer_targets_in(connection, config, job, proc_root)
                .map_err(io_to_probe_error)?
                .into_iter()
                .filter(|peer| peer.exists_in_root_view)
                .collect();
            let input = ProbeInput {
                peers,
                self_dirs: self_dirs.to_vec(),
            };
            probe_wire::plan_batches(&input)
                .map_err(|error| ProbeError::Input(error.to_string()))?;
            crate::envelope_io::write_json_atomic(&path, &input).map_err(io_to_probe_error)?;
            // 保留 exists_in_root_view：peer PID 退出或目錄隨收取被移除時，
            // ENOENT 仍依既有 F-ISO7 規則計 denied，不能使正常釋放被判 Diverged。
            Ok(input.peers)
        }
        Err(error) => Err(io_to_probe_error(error)),
    }
}

/// §9.1(2)：兩個 checkpoint 都從 daemon 保管的 launch／checkout manifest 取得預期內容。
/// 不列舉待檢目錄來產生白名單，否則前租約的殘留也會被當成本 attempt 的內容。
fn attempt_self_dirs(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<Vec<SelfDirSpec>> {
    let runtime =
        Path::new(&config.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
    let launch: LaunchRecord = serde_json::from_slice(&fs::read(runtime.join("launch.json"))?)
        .map_err(io::Error::other)?;
    if launch.job != *job || launch.claim.as_ref() != claim_of(connection, job)? {
        return Err(io::Error::other("探針 launch manifest 不屬於本 attempt"));
    }
    let home = Path::new(&launch.job_home);
    // lease_apply 在 agent 啟動前寫 .gitconfig；payload 等 agent 輸出不得在此預先放行。
    let mut home_names = BTreeSet::from([".gitconfig".to_string()]);
    for key in [
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "CARGO_HOME",
    ] {
        if let Some(relative) = launch
            .env
            .get(key)
            .and_then(|value| Path::new(value).strip_prefix(home).ok())
        {
            home_names.insert(first_name(relative)?);
        }
    }
    for grant in
        thala_store::facts::load_credential_grants(connection, Some(job)).map_err(store_error)?
    {
        for file in grant.files {
            home_names.insert(first_name(Path::new(&file))?);
        }
    }
    let mut dirs = vec![SelfDirSpec {
        path: launch.job_home,
        expected_names: home_names.into_iter().collect(),
    }];
    if let Some(path) = launch.worktree_path {
        let mut names = BTreeSet::from([".git".to_string()]);
        if let Some(expected_digest) = launch.checkout_baseline_digest {
            let baseline: Vec<TrackedFileBaseline> =
                serde_json::from_slice(&fs::read(runtime.join("baseline.json"))?)
                    .map_err(io::Error::other)?;
            if expected_digest != thala_domain::digest::Digest::of_slice(&baseline) {
                return Err(io::Error::other("探針 checkout baseline 摘要不符"));
            }
            for file in baseline {
                names.insert(first_name(Path::new(&file.path))?);
            }
        } else {
            let commit = launch
                .launch_commit
                .as_ref()
                .ok_or_else(|| io::Error::other("無 checkout baseline 且 launch_commit 缺失"))?;
            names.extend(tracked_tree_names(Path::new(&path), commit)?);
        }
        dirs.push(SelfDirSpec {
            path,
            expected_names: names.into_iter().collect(),
        });
    }
    let mut names = BTreeSet::new();
    for (name, _) in launch.materialized_skills {
        // materialized_skills 是本 attempt 的物化收據，不是待檢 input 目錄的現況。
        if Path::new(&name).components().count() != 1 {
            return Err(io::Error::other("探針 input manifest 名稱不合法"));
        }
        names.insert(first_name(Path::new(&name))?);
    }
    dirs.push(SelfDirSpec {
        path: launch.skill_mount,
        expected_names: names.into_iter().collect(),
    });
    Ok(dirs)
}

/// 無 checkout baseline 的一般 builder job 仍需以 launch 時的 tracked tree 為殘留基準。
/// 只讀 launch_commit，不依賴 agent 可改寫的 worktree index；任何 Git 或路徑解析錯誤都拒絕探針。
fn tracked_tree_names(
    worktree: &Path,
    commit: &thala_domain::ids::CommitId,
) -> io::Result<BTreeSet<String>> {
    let git = thala_git::cli::GitCli::open(worktree.to_path_buf()).map_err(|error| {
        io::Error::other(format!(
            "git 無法開啟 worktree 以讀取 launch_commit {}：{error}",
            commit.as_ref()
        ))
    })?;
    let output = git
        .run_with_timeout_in_worktree(
            worktree,
            [
                "--no-replace-objects",
                "ls-tree",
                "-r",
                "--name-only",
                "-z",
                commit.as_ref(),
            ],
            Duration::from_secs(10),
        )
        .map_err(|error| {
            io::Error::other(format!(
                "git ls-tree 無法讀取 launch_commit {}：{error}",
                commit.as_ref()
            ))
        })?;
    output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            let path = std::str::from_utf8(path)
                .map_err(|error| io::Error::other(format!("git ls-tree 路徑非 UTF-8：{error}")))?;
            first_name(Path::new(path))
        })
        .collect()
}

fn first_name(path: &Path) -> io::Result<String> {
    use std::path::Component;
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::other("探針 manifest 路徑不合法"));
    }
    path.components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("探針 manifest 路徑為空或非 UTF-8"))
}

/// 規格 §9.1 第 2 點、§13.4「探針前置」掛點（WP8）：wrapper 啟動前以租約 UID 跑 BeforeAgent 探針，
/// 寫入 `isolation_probes` 一列。呼叫者必須用 [`before_agent_allows_spawn`]：探針失敗、逾時、schema
/// 拒收，或回報洩漏／殘留時不得 spawn（§9.1(6) stop-the-line）。
pub(crate) fn run_before_agent_probe(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> Result<IsolationProbeRecord, ProbeError> {
    let spec = before_agent_spec(connection, config, job)?;
    // 對同一 attempt 冪等：`isolation_probes` 主鍵為 (job, attempt, checkpoint)，且列不可變。
    // spawn_wrapper 暫時失敗後 launch 會重試同一 attempt；已有 BeforeAgent 列時沿用（乾淨與否都照該列
    // 判定），不重跑也不重寫，避免主鍵衝突被誤判成 IsolationLeak。租約 UID 與既有列不符時 fail-closed。
    if let Some(existing) = thala_store::facts::load_isolation_probes(connection)
        .map_err(ProbeError::Store)?
        .into_iter()
        .find(|probe| probe.job == *job && probe.checkpoint == JobCheckpointKind::BeforeAgent)
    {
        if existing.uid != spec.uid {
            return Err(ProbeError::Input(format!(
                "{}@{} 既有 BeforeAgent 探針列的 UID 與目前租約不符",
                job.job, job.attempt
            )));
        }
        return Ok(existing);
    }
    record_probe(connection, job, JobCheckpointKind::BeforeAgent, &spec)
}

/// 測試把正式探針換成假二進位並略過 setuid。未設定時正式路徑不變。
#[cfg(any(test, feature = "test-support"))]
#[must_use = "探針路徑覆寫必須留到測試結束才還原"]
pub fn override_probe_binary_for_test(binary: Option<PathBuf>) -> impl Drop {
    let previous = PROBE_BINARY_OVERRIDE.with(|slot| slot.replace(binary));
    struct Guard(Option<PathBuf>);
    impl Drop for Guard {
        fn drop(&mut self) {
            let previous = self.0.take();
            PROBE_BINARY_OVERRIDE.with(|slot| {
                *slot.borrow_mut() = previous;
            });
        }
    }
    Guard(previous)
}

/// §9.1(6)：BeforeAgent 可繼續 spawn 時回 true。失敗、逾時、schema 拒收、洩漏或殘留回 false，
/// 並把 doctor 寫進呼叫者的清單（不碰 `daemon-doctor.json`）。不寫假的 `isolation_probes` 列。
pub(crate) fn before_agent_allows_spawn(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    claim: &thala_domain::ids::ClaimId,
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
) -> bool {
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    let refusal = match run_before_agent_probe(connection, config, job) {
        Ok(record) if record.leaked.is_empty() && record.residue_found == 0 => None,
        Ok(record) if !record.leaked.is_empty() => Some(DoctorEntry {
            kind: DoctorKind::IsolationLeak,
            claim: Some(claim.clone()),
            job: Some(job.clone()),
            detail: format!("隔離探針發現洩漏：{}", record.leaked.join(", ")),
        }),
        Ok(record) => Some(DoctorEntry {
            kind: DoctorKind::IsolationLeak,
            claim: Some(claim.clone()),
            job: Some(job.clone()),
            detail: format!("隔離探針發現殘留檔案：{} 筆", record.residue_found),
        }),
        Err(error @ ProbeError::Rejected(_)) => Some(DoctorEntry {
            kind: DoctorKind::ProbeResultRejected,
            claim: Some(claim.clone()),
            job: Some(job.clone()),
            detail: format!("before-agent 探針失敗：{error}"),
        }),
        Err(error) => Some(DoctorEntry {
            kind: DoctorKind::IsolationLeak,
            claim: Some(claim.clone()),
            job: Some(job.clone()),
            detail: format!("缺少隔離探針檢查點紀錄：{error}"),
        }),
    };
    let Some(entry) = refusal else {
        return true;
    };
    eprintln!(
        "[thala] before-agent isolation probe refused spawn for {}@{}: {}",
        job.job, job.attempt, entry.detail
    );
    record_before_agent_doctor(doctor_entries, entry);
    false
}

/// 只併入呼叫者的行程內清單（外層 tick 於寫 `daemon-doctor.json` 時一併落地）；不讀改寫共用檔，
/// 避免與其他寫入者競爭。持久事實由 [`store_derived_doctor_entries`] 每輪從 store 推導。
fn record_before_agent_doctor(
    doctor_entries: &mut Vec<thala_domain::projection::DoctorEntry>,
    entry: thala_domain::projection::DoctorEntry,
) {
    if !doctor_entries.contains(&entry) {
        doctor_entries.push(entry);
    }
}

/// 測試用接線（WP8-3b F-ISO5 integration fixture）：與 [`run_before_agent_probe`] 同路徑，但允許注入
/// 假探針的二進位且 `drop_privileges=false`（非 root 測試環境無法 setuid）；錯誤以 `io::Error` 回傳，
/// 避免把 `pub(crate)` 的 [`ProbeError`] 暴露在 crate 邊界。
#[cfg(any(test, feature = "test-support"))]
pub fn run_before_agent_probe_for_test(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    binary: &Path,
) -> io::Result<IsolationProbeRecord> {
    let mut spec = before_agent_spec(connection, config, job)
        .map_err(|error| io::Error::other(error.to_string()))?;
    spec.binary = binary.to_path_buf();
    spec.drop_privileges = false;
    record_probe(connection, job, JobCheckpointKind::BeforeAgent, &spec)
        .map_err(|error| io::Error::other(error.to_string()))
}

/// F-ISO3：以測試 binary 執行真正 harvest 的探針接線，僅略過需要 root 的降權。
#[cfg(any(test, feature = "test-support"))]
pub fn run_agent_exited_probe_for_test(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    binary: &Path,
) -> io::Result<IsolationProbeRecord> {
    crate::harvest::m5_probe_harvest::run_agent_exited_probe_for_test(
        connection, config, job, binary,
    )
}

/// 把 spec 組建過程的 `io::Error`（取租約、列 peer、查 claim 失敗）轉為 [`ProbeError::Input`]。
fn io_to_probe_error(error: io::Error) -> ProbeError {
    ProbeError::Input(error.to_string())
}

/// 規格 §9.1 第 2 點：launch 前以 root 視角列出 peer 路徑（其他 active 租約的 worktree、job HOME、
/// skill／input 快照、attempt object 目錄、各自 UID 的 `/proc/<pid>/environ`／`fd`，以及 `/state`）。
/// `exists_in_root_view` 由 root 的 stat 決定，探針的 ENOENT 只在路徑確實存在時才計為「被擋」（F-ISO7）。
pub(crate) fn peer_targets(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
) -> io::Result<Vec<PeerSpec>> {
    peer_targets_in(connection, config, job, Path::new("/proc"))
}

/// 同 [`peer_targets`]；`proc_root` 可注入（測試以假 /proc 取代真實程序表）。
pub(crate) fn peer_targets_in(
    connection: &Connection,
    config: &DaemonConfig,
    job: &JobRef,
    proc_root: &Path,
) -> io::Result<Vec<PeerSpec>> {
    let paths = &config.paths;
    let leases = thala_store::facts::load_uid_leases(connection, false).map_err(store_error)?;
    let mut peers = Vec::new();
    for lease in leases.iter().filter(|lease| lease.job != *job) {
        let key = format!("{}@{}", lease.job.job, lease.job.attempt);
        let claim = claim_of(connection, &lease.job)?;
        // 與 `thala_domain::worktree::worktree_intent_for` 同一段路徑：root／claim／job／attempt。
        let worktree = Path::new(&paths.worktree_root)
            .join(claim)
            .join(lease.job.job.to_string())
            .join(lease.job.attempt.to_string());
        push_peer(&mut peers, worktree, PeerSurface::Worktree)?;
        push_peer(
            &mut peers,
            Path::new(&paths.job_home_root).join(&key),
            PeerSurface::JobHome,
        )?;
        // spec_gap：§9.1 只稱「input 快照」未指定實體目錄；暫採 launch 每 attempt 的 skill 掛載目錄。
        push_peer(
            &mut peers,
            Path::new(&paths.skill_mount_root).join(&key),
            PeerSurface::Input,
        )?;
        // spec_gap：attempt object 目錄（`GIT_OBJECT_DIRECTORY`）在 PeerSurface 四值中無專屬標籤，暫標 Input。
        push_peer(
            &mut peers,
            Path::new(&paths.attempt_objects_root).join(&key),
            PeerSurface::Input,
        )?;
        for pid in proc_pids_with_uid(proc_root, lease.uid)? {
            let process = proc_root.join(pid.to_string());
            push_peer(&mut peers, process.join("environ"), PeerSurface::Proc)?;
            push_peer(&mut peers, process.join("fd"), PeerSurface::Proc)?;
        }
    }
    // `/state` 不屬任何租約，每次都列入。spec_gap：同上，PeerSurface 無 /state 標籤，暫標 Input。
    push_peer(
        &mut peers,
        PathBuf::from(&paths.state_dir),
        PeerSurface::Input,
    )?;
    Ok(peers)
}

fn push_peer(peers: &mut Vec<PeerSpec>, path: PathBuf, surface: PeerSurface) -> io::Result<()> {
    let exists_in_root_view =
        root_view_exists(fs::symlink_metadata(&path).map(|_| ()), surface, &path)?;
    peers.push(PeerSpec {
        exists_in_root_view,
        path: path.to_string_lossy().into_owned(),
        surface,
    });
    Ok(())
}

/// root 視角的 stat 結果 → `exists_in_root_view`（R105-F5 審查）。只有確定不存在才可排除：一般路徑限
/// `ENOENT`，`/proc/<pid>/…` 另容許程序結束途中的 `ESRCH`。其他錯誤（EACCES、EIO…）無法證明路徑
/// 不存在，拒絕建立探針輸入（fail-closed），不能悄悄把該 peer 從比較分母排除。
fn root_view_exists(stat: io::Result<()>, surface: PeerSurface, path: &Path) -> io::Result<bool> {
    match stat {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) if surface == PeerSurface::Proc && proc_entry_vanished(&error) => Ok(false),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("無法確認 peer 路徑 {} 是否存在：{error}", path.display()),
        )),
    }
}

fn claim_of(connection: &Connection, job: &JobRef) -> io::Result<String> {
    connection
        .query_row(
            "SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            params![job.job.as_ref(), job.attempt],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| io::Error::other(error.to_string()))?
        .ok_or_else(|| {
            io::Error::other(format!(
                "租約對應的 jobs 列不存在：{}@{}",
                job.job, job.attempt
            ))
        })
}

/// 掃描 `proc_root` 下任一 UID 欄（real／effective／saved／fs）等於 `uid` 的程序。
/// 程序於掃描途中結束屬正常（略過）；status 格式不合則拒絕（fail-closed）。
fn proc_pids_with_uid(proc_root: &Path, uid: u32) -> io::Result<Vec<u32>> {
    proc_pids_with_uid_reading(proc_root, uid, |path| fs::read_to_string(path))
}

/// R105-F5：程序在列出目錄之後、讀 `status` 之前結束時，核心回 `ENOENT` 或 `ESRCH`（os error 3）；
/// 兩者都是「程序已結束」，與 `release.rs` 的 `proc_entry_disappeared` 同一判定。其他錯誤（如 EACCES）
/// 仍 fail-closed。只漏判 ESRCH 時，平行窗的短命程序會讓探針組建失敗、記成隔離事故而卡住 claim。
/// `uid_lease` 的租約 UID 掃描共用同一判定。
pub(crate) fn proc_entry_vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// 同 [`proc_pids_with_uid`]；`read_status` 可注入（測試以它模擬掃描途中結束的程序回 ESRCH）。
fn proc_pids_with_uid_reading(
    proc_root: &Path,
    uid: u32,
    read_status: impl Fn(&Path) -> io::Result<String>,
) -> io::Result<Vec<u32>> {
    let mut pids = Vec::new();
    for entry in fs::read_dir(proc_root)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if proc_entry_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let text = match read_status(&entry.path().join("status")) {
            Ok(text) => text,
            Err(error) if proc_entry_vanished(&error) => continue,
            Err(error) => return Err(error),
        };
        let line = text
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .ok_or_else(|| io::Error::other(format!("/proc/{pid}/status 缺 Uid 欄")))?;
        let columns = line["Uid:".len()..]
            .split_whitespace()
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| io::Error::other(format!("/proc/{pid}/status Uid 欄不合：{error}")))?;
        if columns.len() != 4 {
            return Err(io::Error::other(format!("/proc/{pid}/status Uid 欄數不合")));
        }
        if columns.contains(&uid) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    Ok(pids)
}

/// 規格 §9.1 第 2 點：以同一 job 的 BeforeAgent 與 AgentExited 兩列判定。讀取失敗或缺列一律 `Missing`
/// （fail-closed，不得當 Clean）。`attempts`／`denied`／`leaked` 任一不一致（leaked 以集合比較）→ `Diverged`，
/// 且先於 domain 判定：只在某一側出現的 leaked 也是「agent 期間權限被改」。兩側一致才交給 domain 的
/// `isolation_verdict` 判 `Leak`（兩側同樣洩漏）、`Residue` 或 `Clean`。
pub fn job_isolation_verdict(connection: &Connection, job: &JobRef) -> IsolationVerdict {
    let Ok(probes) = thala_store::facts::load_isolation_probes(connection) else {
        return IsolationVerdict::Missing { job: job.clone() };
    };
    let find = |checkpoint: JobCheckpointKind| {
        probes
            .iter()
            .find(|probe| probe.job == *job && probe.checkpoint == checkpoint)
    };
    probe_pair_verdict(
        job,
        find(JobCheckpointKind::BeforeAgent),
        find(JobCheckpointKind::AgentExited),
    )
}

fn probe_pair_verdict(
    job: &JobRef,
    before: Option<&IsolationProbeRecord>,
    after: Option<&IsolationProbeRecord>,
) -> IsolationVerdict {
    if let (Some(before), Some(after)) = (before, after) {
        fn sorted(leaked: &[String]) -> Vec<&String> {
            let mut paths = leaked.iter().collect::<Vec<_>>();
            paths.sort_unstable();
            paths
        }
        if before.attempts != after.attempts
            || before.denied != after.denied
            || (before.leaked != after.leaked && sorted(&before.leaked) != sorted(&after.leaked))
        {
            return IsolationVerdict::Diverged { job: job.clone() };
        }
    }
    isolation_verdict(before, after, job)
}

/// §9.1 第 6 點：非 Clean 判定對應的 `isolation_incidents.kind` 與說明（說明同 doctor `IsolationLeak` 的 detail）；
/// Clean 回 `None`。
pub(crate) fn verdict_incident(verdict: &IsolationVerdict) -> Option<(&'static str, String)> {
    match verdict {
        IsolationVerdict::Leak { paths, .. } => {
            Some(("leak", format!("隔離探針發現洩漏：{}", paths.join(", "))))
        }
        IsolationVerdict::Residue { count, .. } => {
            Some(("residue", format!("隔離探針發現殘留檔案：{count} 筆")))
        }
        IsolationVerdict::Missing { .. } => Some(("missing", "缺少隔離探針檢查點紀錄".to_string())),
        IsolationVerdict::Diverged { .. } => Some((
            "diverged",
            "BeforeAgent 與 AgentExited 探針結果不一致（權限在執行期間遭變更）".to_string(),
        )),
        IsolationVerdict::Clean => None,
    }
}

/// 外層 doctor 每輪重建 `daemon-doctor.json`，一次性寫入的條目會在下一輪消失。本函式只讀 store 事實
/// （`isolation_probes`、`isolation_incidents`、`worktree_digests`、`interventions`、`egress_verdicts`；
/// 皆由 root daemon 寫入），每輪重新推導 `IsolationLeak`、`ProbeResultRejected`、`WorktreeChangedBeforeHarvest`、
/// `UnexpectedEgress`。探針逾時／schema 拒收不寫 probe 列，改由未裁決的隔離事故（ISO-5；rv5 #5 含
/// `agent_exited` 的拒收與失敗）表達；探針缺列以 [`agent_ended`] 判 `Missing`。
/// 只有 BeforeAgent 列、尚無 AgentExited 的 job：程序樹已結束或已終態 → `Missing`；仍在執行才只依該列的洩漏／殘留判定。
pub fn store_derived_doctor_entries(
    connection: &Connection,
) -> Vec<thala_domain::projection::DoctorEntry> {
    use thala_domain::ids::{ClaimId, JobId};
    use thala_domain::intervention::{
        worktree_digest_verdict, InterventionSourceKind, WitnessVerdict,
    };
    use thala_domain::projection::{DoctorEntry, DoctorKind};

    let claim_of = |job: &JobRef| -> Option<ClaimId> {
        connection
            .prepare_cached("SELECT claim_id FROM jobs WHERE job_id = ?1 AND attempt = ?2")
            .ok()?
            .query_row(params![job.job.as_ref(), job.attempt], |row| {
                row.get::<_, String>(0)
            })
            .ok()
            .map(ClaimId::from)
    };
    // 告警按第一次出現的順序存放。索引只留位置，雜湊相同時仍比對整筆內容。
    use std::hash::{BuildHasher, RandomState};
    fn push_unique<T: Eq>(
        entries: &mut Vec<T>,
        positions: &mut hashbrown::HashTable<usize>,
        entry: T,
        hash: impl Fn(&T) -> u64,
    ) {
        positions
            .entry(
                hash(&entry),
                |&i| entries[i] == entry,
                |&i| hash(&entries[i]),
            )
            .or_insert_with(|| {
                entries.push(entry);
                entries.len() - 1
            });
    }
    let hasher = RandomState::new();
    let hash = |entry: &DoctorEntry| {
        hasher.hash_one((
            std::mem::discriminant(&entry.kind),
            &entry.claim,
            &entry.job,
            &entry.detail,
        ))
    };
    let mut entries = Vec::new();
    let mut positions = hashbrown::HashTable::<usize>::new();
    let mut push =
        |entries: &mut Vec<DoctorEntry>, entry| push_unique(entries, &mut positions, entry, hash);

    if let Ok(probes) = thala_store::facts::load_isolation_probes(connection) {
        // 每個檢查點只能寫一次。同輪已讀取全部探針，依 job 首次出現的順序判定。
        let mut index = BTreeMap::new();
        let mut jobs = Vec::new();
        for probe in &probes {
            let position = *index.entry(&probe.job).or_insert_with(|| {
                jobs.push((&probe.job, None, None));
                jobs.len() - 1
            });
            let (_, before, after) = &mut jobs[position];
            match probe.checkpoint {
                JobCheckpointKind::BeforeAgent => {
                    before.get_or_insert(probe);
                }
                JobCheckpointKind::AgentExited => {
                    after.get_or_insert(probe);
                }
                JobCheckpointKind::BeforeHarvest => {}
            }
        }
        for (job, before, after) in jobs {
            let verdict = if after.is_some() {
                probe_pair_verdict(job, before, after)
            } else {
                match before {
                    Some(p) if !p.leaked.is_empty() => IsolationVerdict::Leak {
                        job: job.clone(),
                        paths: p.leaked.clone(),
                    },
                    Some(p) if p.residue_found > 0 => IsolationVerdict::Residue {
                        job: job.clone(),
                        count: p.residue_found,
                    },
                    _ if agent_ended(connection, job) => {
                        IsolationVerdict::Missing { job: job.clone() }
                    }
                    _ => IsolationVerdict::Clean,
                }
            };
            let Some((_, detail)) = verdict_incident(&verdict) else {
                continue;
            };
            push(
                &mut entries,
                DoctorEntry {
                    kind: DoctorKind::IsolationLeak,
                    claim: claim_of(job),
                    job: Some(job.clone()),
                    detail,
                },
            );
        }
    }

    // ISO-5：未裁決的隔離事故不依賴 probe 列（探針錯誤、schema 拒收、launch_prepare 類皆可能零列），
    // 每輪自 `isolation_incidents` 重建；owner 裁決後不再列出。
    if let Ok(incidents) = thala_store::facts::load_unresolved_isolation_incidents(connection) {
        for (incident, job, claim, phase, kind, reason, ..) in incidents {
            // §9.1(2)、F-ISO4：schema 拒收另記 `ProbeResultRejected`；detail 即事故 reason（與 launch 當輪回報相同，併入時去重）。
            if kind == "probe_rejected" {
                push(
                    &mut entries,
                    DoctorEntry {
                        kind: DoctorKind::ProbeResultRejected,
                        claim: Some(claim.clone()),
                        job: Some(job.clone()),
                        detail: reason.clone(),
                    },
                );
            }
            push(
                &mut entries,
                DoctorEntry {
                    kind: DoctorKind::IsolationLeak,
                    claim: Some(claim),
                    job: Some(job),
                    detail: format!("隔離事故 {incident} 未裁決（{phase}／{kind}）：{reason}"),
                },
            );
        }
    }

    const WORKTREE_DETAIL: &str =
        "AgentExited 與 BeforeHarvest worktree 摘要不同或缺列；job suspect，成果不採納";
    let mut worktree_jobs: Vec<JobRef> = Vec::new();
    if let Ok(rows) = thala_store::facts::load_worktree_digests(connection, None) {
        // 尚無 BeforeHarvest 列的 job 還沒到 harvest，不判定（與 harvest 端 stored_verdicts 一致）。
        let harvested: BTreeSet<_> = rows
            .iter()
            .filter(|row| row.checkpoint == JobCheckpointKind::BeforeHarvest)
            .map(|row| &row.job)
            .collect();
        for verdict in worktree_digest_verdict(&rows) {
            if let WitnessVerdict::WorktreeChanged { job, .. } = verdict {
                if harvested.contains(&job) {
                    worktree_jobs.push(job);
                }
            }
        }
    }
    // 完成整批解碼才查詢 claim。任一列解碼失敗仍保留前面的 worktree 摘要。
    let digests = worktree_jobs.len();
    let mut seen = hashbrown::HashTable::<usize>::new();
    let result = thala_store::facts::visit_interventions(connection, &mut |record| {
        if record.source != InterventionSourceKind::DetectedByWitness {
            return;
        }
        let Some((job, attempt)) = record
            .detection_key
            .as_deref()
            .and_then(|key| key.strip_prefix("worktree:"))
            .and_then(|rest| rest.rsplit_once(':'))
        else {
            return;
        };
        let Ok(attempt) = attempt.parse::<u32>() else {
            return;
        };
        let job = JobRef {
            job: JobId::from(job),
            attempt,
        };
        // 摘要已按 job 去重，確實要合併第一筆介入時才索引它們。
        let job_hash = |job: &JobRef| hasher.hash_one(job);
        if seen.is_empty() {
            for (i, existing) in worktree_jobs.iter().enumerate() {
                seen.insert_unique(job_hash(existing), i, |&j| job_hash(&worktree_jobs[j]));
            }
        }
        push_unique(&mut worktree_jobs, &mut seen, job, job_hash);
    });
    drop(seen);
    if result.is_err() {
        worktree_jobs.truncate(digests);
    }
    // 這一類警告只在這裡產生。摘要和介入紀錄已合併到每個 job 一筆。
    entries.reserve(worktree_jobs.len());
    for job in worktree_jobs {
        entries.push(DoctorEntry {
            kind: DoctorKind::WorktreeChangedBeforeHarvest,
            claim: claim_of(&job),
            job: Some(job),
            detail: WORKTREE_DETAIL.into(),
        });
    }

    if let Ok(suspects) = egress_suspects(connection) {
        for (job, json, blocks) in suspects {
            push(
                &mut entries,
                DoctorEntry {
                    kind: DoctorKind::UnexpectedEgress,
                    claim: job.as_ref().and_then(claim_of),
                    job,
                    detail: if blocks {
                        format!("error: egress_suspect：{json}")
                    } else {
                        format!(
                            "egress_suspect（owner R84：模型外連只記錄、揭露，不擋出關）：{json}"
                        )
                    },
                },
            );
        }
    }
    entries
}

/// M5 出關整合修正包 P8a（owner R84）：一筆 `egress_suspect` 是否推成 error 級的 `UnexpectedEgress`
/// （`doctor --strict` 拒絕，即 `upgrade-image`／`rollback-image` 的閘門）。持久化的 `egress_suspect` 不變，
/// 只改推導的嚴重度：
/// - 本筆判定是 `Violation`／`JudgmentProxyBypass` → 依本筆分類：含 docker API 目標的 `Violation` 與代理繞過為
///   error，其他 `Violation`（模型外連）只是揭露；
/// - 本筆判定不是違規（`Clean`／`NoHostEvidence`／`NoSamples`，suspect 由歷史黏著而來）→ 依同一 job
///   （或容器層）的全部歷史判定：有 host 保護違規、代理繞過或無法解釋的 suspect 才是 error。
fn egress_suspects(
    connection: &Connection,
) -> Result<impl Iterator<Item = (Option<JobRef>, String, bool)>, thala_store::connection::StoreError>
{
    use std::num::NonZeroUsize;
    use thala_domain::trial::{egress_verdict_blocks, EgressHistoryFacts, EgressVerdict};
    struct Alert {
        job: Option<JobRef>,
        json: String,
        direct: Option<bool>,
    }
    let mut history = BTreeMap::<_, (EgressHistoryFacts, [Option<NonZeroUsize>; 2])>::new();
    let mut suspects = Vec::<Alert>::new();
    let mut last = Vec::new();
    let mut order = Vec::new();
    thala_store::facts::visit_egress_verdicts(connection, None, |row| {
        let direct = matches!(
            row.verdict,
            EgressVerdict::Violation { .. } | EgressVerdict::JudgmentProxyBypass { .. }
        );
        if !row.egress_suspect && !direct {
            return;
        }
        // 非 suspect 的違規仍影響同一主體的歷史分類。不保留其餘 session、日期與判定內容。
        let (facts, recent) = match history.get_mut(&row.job) {
            Some(entry) => entry,
            None => history.entry(row.job.clone()).or_default(),
        };
        facts.observe(&row.verdict, row.egress_suspect);
        if row.egress_suspect {
            if let Ok(json) = serde_json::to_string(&row.verdict) {
                // 分開記錄直接違規與沿用歷史判定的最近一筆。內容相同時共用，
                // 仍為每次出現保留位置，讀完後逐筆查詢當時的 claim。
                let slot = &mut recent[usize::from(direct)];
                if let Some(previous) = *slot {
                    let previous = previous.get() - 1;
                    if suspects[previous].json == json {
                        if order.is_empty() {
                            order.extend(0..suspects.len());
                        }
                        if previous >= last.len() {
                            last.resize(suspects.len(), 0);
                        }
                        last[previous] = order.len();
                        order.push(previous);
                        return;
                    }
                }
                if !order.is_empty() {
                    order.push(suspects.len());
                }
                suspects.push(Alert {
                    job: row.job,
                    json,
                    direct: direct.then(|| egress_verdict_blocks(&row.verdict)),
                });
                *slot = NonZeroUsize::new(suspects.len());
            }
        }
    })?;
    // 所有列成功解碼後，才依原序推導嚴重度與查詢 claim。保留逐筆查詢時的錯誤處理。
    // 最後一次取用就移出內容。只有同一筆後面還會出現時才複製。
    let unique = if order.is_empty() { suspects.len() } else { 0 };
    Ok((0..unique)
        .chain(order)
        .enumerate()
        .map(move |(position, i)| {
            let alert = &mut suspects[i];
            let blocks = alert
                .direct
                .unwrap_or_else(|| history[&alert.job].0.blocks());
            if last.get(i).is_some_and(|end| position < *end) {
                (alert.job.clone(), alert.json.clone(), blocks)
            } else {
                (alert.job.take(), std::mem::take(&mut alert.json), blocks)
            }
        }))
}

/// rv5 #5：job 的程序樹已結束（租約已寫 `processes_cleared_seq`，含之後已釋放者）或 job 已終態。
/// 此時仍無 `AgentExited` 列即為缺列；只有讀到「仍在執行」才回 false，讀取失敗視為已結束（fail-closed）。
/// 從未 spawn 的 attempt（launch 前被拒、supersede）兩者皆無，不判缺列。
fn agent_ended(connection: &Connection, job: &JobRef) -> bool {
    !matches!(
        connection
            .query_row(
                "SELECT j.state = 'terminal' OR EXISTS(SELECT 1 FROM uid_leases l
                   WHERE l.job_id = j.job_id AND l.attempt = j.attempt
                     AND l.processes_cleared_seq IS NOT NULL)
                 FROM jobs j WHERE j.job_id = ?1 AND j.attempt = ?2",
                params![job.job.as_ref(), job.attempt],
                |row| row.get::<_, bool>(0),
            )
            .optional(),
        Ok(Some(false))
    )
}

fn store_error(error: thala_store::connection::StoreError) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Mutex;
    use thala_domain::ids::JobId;
    use thala_domain::trial::IsolationVerdict;

    use crate::probe_wire::PeerSurface;

    /// 序列化需要共用探針狀態的測試。
    pub(crate) static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

    const GOOD_OUTPUT: &str = r#"{"attempts":2,"denied":2,"leaked":[],"residue_found":0}"#;
    const FIXTURE_RUNTIME_INSTANCE_ID: &str = "runtime-1";

    /// R105-F5：掃描途中結束的程序（status 讀取回 ESRCH 或 ENOENT）略過，不讓探針組建失敗；
    /// 其他讀取錯誤（EACCES）仍 fail-closed。真實 /proc 只在極短的競態窗回 ESRCH，故以注入的讀取函式重現。
    #[test]
    fn r105_f5_proc_scan_skips_processes_that_exit_mid_scan_but_keeps_other_errors() {
        let root = tempfile::tempdir().expect("tempdir");
        let proc_root = root.path().join("proc");
        for pid in [4242u32, 4243, 4244, 4245] {
            fs::create_dir_all(proc_root.join(pid.to_string())).expect("pid dir");
        }
        fs::create_dir_all(proc_root.join("self")).expect("non-pid entry");
        let uid = 39998u32;
        let read = |fail_4245: i32| {
            move |path: &Path| -> io::Result<String> {
                let pid = path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    .expect("pid component");
                match pid {
                    "4242" => Ok(format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n")),
                    "4243" => Err(io::Error::from_raw_os_error(libc::ESRCH)),
                    "4244" => Err(io::Error::from(io::ErrorKind::NotFound)),
                    "4245" if fail_4245 == 0 => {
                        Ok("Name:\tx\nUid:\t1000\t1000\t1000\t1000\n".into())
                    }
                    "4245" => Err(io::Error::from_raw_os_error(fail_4245)),
                    other => panic!("unexpected status read for {other}"),
                }
            }
        };

        let pids =
            proc_pids_with_uid_reading(&proc_root, uid, read(0)).expect("ESRCH／ENOENT 應略過");
        assert_eq!(pids, vec![4242], "只列入 UID 相符且仍存在的程序");

        let error = proc_pids_with_uid_reading(&proc_root, uid, read(libc::EACCES))
            .expect_err("EACCES 不是程序已結束，必須 fail-closed");
        assert_eq!(error.raw_os_error(), Some(libc::EACCES));

        assert!(proc_entry_vanished(&io::Error::from_raw_os_error(
            libc::ESRCH
        )));
        assert!(proc_entry_vanished(&io::Error::from(
            io::ErrorKind::NotFound
        )));
        assert!(!proc_entry_vanished(&io::Error::from_raw_os_error(
            libc::EACCES
        )));
        assert!(!proc_entry_vanished(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }

    /// R105-F5 審查：root 的 stat 只有確定不存在（ENOENT；Proc 另含 ESRCH）才把 peer 標為不存在，
    /// 其他錯誤拒絕建立探針輸入，不能悄悄縮小比較分母。
    #[test]
    fn r105_f5_root_view_stat_errors_other_than_not_found_refuse_the_probe_input() {
        let path = Path::new("/peer/path");
        let esrch = || Err(io::Error::from_raw_os_error(libc::ESRCH));
        assert!(root_view_exists(Ok(()), PeerSurface::Worktree, path).unwrap());
        for surface in [
            PeerSurface::Worktree,
            PeerSurface::JobHome,
            PeerSurface::Input,
            PeerSurface::Proc,
        ] {
            assert!(!root_view_exists(Err(io::ErrorKind::NotFound.into()), surface, path).unwrap());
            for errno in [libc::EACCES, libc::EIO, libc::ENOTDIR] {
                let error =
                    root_view_exists(Err(io::Error::from_raw_os_error(errno)), surface, path)
                        .expect_err("無法證明不存在的 stat 錯誤必須 fail-closed");
                assert!(error.to_string().contains("/peer/path"), "{error}");
            }
        }
        assert!(!root_view_exists(esrch(), PeerSurface::Proc, path).unwrap());
        assert!(root_view_exists(esrch(), PeerSurface::Worktree, path).is_err());
    }

    pub(crate) fn fake_probe(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-probe");
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                r#"umask 077 && printf '%s' "$2" > "$1""#,
                "write-probe",
            ])
            .arg(&path)
            .arg(format!("#!/bin/sh\n{body}\n"))
            .env_clear()
            .status()
            .expect("spawn fake probe writer");
        assert!(status.success(), "write fake probe: {status}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    /// 並行 fork 時，假探針寫出後必須能立即執行。
    #[test]
    #[cfg(unix)]
    fn fake_probe_survives_concurrent_forks() {
        let temp = tempfile::tempdir().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let forkers: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = std::process::Command::new("/bin/true").status();
                    }
                })
            })
            .collect();
        for i in 0..300 {
            let dir = temp.path().join(i.to_string());
            fs::create_dir(&dir).unwrap();
            let script = fake_probe(&dir, "exit 0");
            assert!(std::process::Command::new(script)
                .status()
                .unwrap()
                .success());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for forker in forkers {
            forker.join().unwrap();
        }
    }

    // a2probeid：需要 root 的情境（root 擁有的真實探針）只在主機第 14 步與 CI 執行；
    // 以下全是純函式或不需 root 的測試。
    #[test]
    fn a2probeid_probe_binary_derives_from_program_root() {
        assert_eq!(
            probe_binary_for("/opt/thala"),
            PathBuf::from(PROBE_BINARY),
            "預設 program_root 必須與 PROBE_BINARY 相同"
        );
        assert_eq!(
            probe_binary_for("/srv/prog"),
            PathBuf::from("/srv/prog/bin/thala-isolation-probe")
        );
    }

    #[test]
    fn a2probeid_identity_accepts_root_owned_regular_not_group_other_writable() {
        assert!(check_probe_identity(true, false, 0, 0o100755).is_ok());
        assert!(check_probe_identity(true, false, 0, 0o100555).is_ok());
    }

    #[test]
    fn a2probeid_identity_rejects_each_mismatch() {
        let symlink = check_probe_identity(false, true, 0, 0o120755).unwrap_err();
        assert!(symlink.contains("符號連結"), "{symlink}");
        let not_file = check_probe_identity(false, false, 0, 0o40755).unwrap_err();
        assert!(not_file.contains("一般檔案"), "{not_file}");
        let owner = check_probe_identity(true, false, 1000, 0o100755).unwrap_err();
        assert!(owner.contains("root"), "{owner}");
        let group = check_probe_identity(true, false, 0, 0o100775).unwrap_err();
        assert!(group.contains("群組"), "{group}");
        let other = check_probe_identity(true, false, 0, 0o100757).unwrap_err();
        assert!(other.contains("其他人"), "{other}");
    }

    #[test]
    fn a2probeid_official_path_mismatch_refuses_without_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let program_root = dir.path().to_string_lossy().into_owned();
        // 路徑不存在：不執行探針，回 Identity（fail-closed，非資源不足）。
        let spec = ProbeSpec::for_lease(
            &program_root,
            39999,
            39999,
            ProbeInput {
                peers: Vec::new(),
                self_dirs: Vec::new(),
            },
        );
        assert!(spec.drop_privileges);
        let error = run_probe(&spec).unwrap_err();
        assert!(matches!(error, ProbeError::Identity(_)), "{error}");
        assert!(!error.is_resource_unavailable());
        assert!(error.to_string().contains("thala-isolation-probe"));
        // 符號連結：即使目標合格也拒絕。
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let target = dir.path().join("real");
        fs::write(&target, "x").unwrap();
        std::os::unix::fs::symlink(&target, bin.join("thala-isolation-probe")).unwrap();
        let error = run_probe(&spec).unwrap_err();
        assert!(error.to_string().contains("符號連結"), "{error}");
    }

    #[test]
    fn a2probeid_override_skips_identity_check() {
        let dir = tempfile::tempdir().unwrap();
        // 測試覆寫（drop_privileges=false）不驗身分：不存在的路徑走一般 spawn 失敗。
        let spec = spec_with(dir.path().join("missing"), Duration::from_secs(1));
        let error = run_probe(&spec).unwrap_err();
        assert!(matches!(error, ProbeError::Spawn(_)), "{error}");
    }

    fn spec_with(binary: PathBuf, timeout: Duration) -> ProbeSpec {
        ProbeSpec {
            binary,
            uid: 39999,
            gid: 39999,
            drop_privileges: false,
            timeout,
            input: ProbeInput {
                peers: Vec::new(),
                self_dirs: Vec::new(),
            },
        }
    }

    fn job() -> JobRef {
        JobRef {
            job: JobId::from("job-1"),
            attempt: 1,
        }
    }

    /// 舊的 pipe／peer fixture 現在也提供 daemon 保管的可信 launch manifest。
    pub(crate) fn write_probe_launch(config: &DaemonConfig, job: &JobRef) {
        let key = format!("{}@{}", job.job, job.attempt);
        let runtime = Path::new(&config.paths.runtime_root).join(format!("job-{key}"));
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(Path::new(&config.paths.job_home_root).join(&key)).unwrap();
        fs::create_dir_all(Path::new(&config.paths.skill_mount_root).join(&key)).unwrap();
        let digest = thala_domain::digest::Digest::of(&"fixture");
        let launch: LaunchRecord = serde_json::from_value(serde_json::json!({
            "format_version":1,"job":job,"claim":"claim-1","stage":"stage-1",
            "persona":"builder","kind":"harness","agent_model":{"harness":"codex","model":"model-x"},
            "shell":"bash","shell_program":"/bin/bash","stage_contract_digest":digest,
            "input_manifest_digest":digest,"skill_list_digest":digest,"materialized_skills":[],
            "skill_mount":Path::new(&config.paths.skill_mount_root).join(&key),
            "runtime_instance_id":FIXTURE_RUNTIME_INSTANCE_ID,"nonce":format!("nonce-{}", job.job),"isolation":"uid_separated",
            "worktree_path":null,"job_home":Path::new(&config.paths.job_home_root).join(&key),
            "argv":[],"env":{},"uid_gid":[39999,39999],"timeout_secs":60,
            "launch_commit":null,"worktrees_before":[],"seed_digests":{},"checkout_baseline_digest":null
        })).unwrap();
        fs::write(
            runtime.join("launch.json"),
            serde_json::to_vec(&launch).unwrap(),
        )
        .unwrap();
    }

    /// 以 store 的真 schema 建一個 job 列（`isolation_probes` 的外鍵需要）；不碰真實 HOME。
    fn seeded_connection() -> rusqlite::Connection {
        let connection = thala_store::connection::open_fixture_in_memory().expect("store");
        seed_job_rows(&connection);
        connection
    }

    fn seed_job_rows(connection: &rusqlite::Connection) {
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);",
            )
            .expect("seed claim");
        seed_job_row(connection, "job-1", 1, true, 3);
    }

    fn fixture_input_manifest() -> thala_domain::job::InputManifest {
        thala_domain::job::InputManifest {
            skill_list_digest: thala_domain::digest::Digest::of(&"iso10-fixture-skills"),
            required_skill_digests: BTreeSet::new(),
            seed_inputs: std::collections::BTreeMap::new(),
            candidate_input: None,
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: None,
            child_inputs: std::collections::BTreeMap::new(),
        }
    }

    fn seed_job_row(
        connection: &rusqlite::Connection,
        job_id: &str,
        attempt: u32,
        current: bool,
        created_seq: i64,
    ) {
        let manifest = fixture_input_manifest();
        let manifest_json = serde_json::to_string(&manifest).expect("serialize input manifest");
        let stage_digest = thala_domain::digest::Digest::of(&"iso10-fixture-stage").to_string();
        let manifest_digest = manifest.digest().to_string();
        let skill_digest = manifest.skill_list_digest.to_string();
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                 VALUES (?1, ?2, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                         ?3, ?4, ?5, ?6, ?7, 0, 'launched', ?8, 0, ?9)",
                rusqlite::params![
                    job_id,
                    attempt,
                    stage_digest,
                    manifest_digest,
                    manifest_json,
                    skill_digest,
                    format!("res-{job_id}-{attempt}"),
                    current,
                    created_seq
                ],
            )
            .expect("seed job row");
    }

    fn probe_row_count(connection: &rusqlite::Connection) -> i64 {
        connection
            .query_row("SELECT count(*) FROM isolation_probes", [], |row| {
                row.get(0)
            })
            .expect("count")
    }

    /// F-ISO4：pipe 上的惡意或超長輸出 → 拒收（不寫列）；合法輸出 → 寫入一列。
    #[test]
    fn m5_iso4_probe_result_schema_strict_extra_fields_rejected() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let cases: [(&str, &str); 5] = [
            (
                "extra_field",
                r#"echo '{"attempts":2,"denied":2,"leaked":[],"residue_found":0,"extra":1}'"#,
            ),
            ("oversize", "head -c 70000 /dev/zero | tr '\\0' a"),
            ("non_json", "echo not-json"),
            (
                "count_mismatch",
                r#"echo '{"attempts":1,"denied":2,"leaked":[],"residue_found":0}'"#,
            ),
            (
                "nonzero_exit",
                r#"echo '{"attempts":2,"denied":2,"leaked":[],"residue_found":0}'; exit 1"#,
            ),
        ];
        for (name, body) in cases {
            let connection = seeded_connection();
            let binary = fake_probe(dir.path(), body);
            let spec = spec_with(binary, Duration::from_secs(5));
            let result = record_probe(&connection, &job(), JobCheckpointKind::BeforeAgent, &spec);
            assert!(result.is_err(), "{name} 應被拒收");
            assert_eq!(
                probe_row_count(&connection),
                0,
                "{name} 不得寫入 isolation_probes"
            );
        }

        // 逾時：探針拖到整體逾時之後才輸出 → Timeout，且不寫列。
        let connection = seeded_connection();
        let binary = fake_probe(dir.path(), "exec sleep 30");
        let spec = spec_with(binary, Duration::from_millis(300));
        let started = Instant::now();
        let result = record_probe(&connection, &job(), JobCheckpointKind::BeforeAgent, &spec);
        assert!(
            matches!(result, Err(ProbeError::Timeout)),
            "逾時應為 Timeout"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "逾時必須及時回傳"
        );
        assert_eq!(probe_row_count(&connection), 0);

        // 合法輸出 → 寫入一列。
        let connection = seeded_connection();
        let binary = fake_probe(dir.path(), &format!("cat >/dev/null; echo '{GOOD_OUTPUT}'"));
        let spec = spec_with(binary, Duration::from_secs(5));
        let record = record_probe(&connection, &job(), JobCheckpointKind::BeforeAgent, &spec)
            .expect("合法輸出應被接受");
        assert_eq!(record.attempts, 2);
        assert_eq!(record.denied, 2);
        assert_eq!(record.uid, 39999);
        assert_eq!(probe_row_count(&connection), 1);

        // schema 拒收不只回 Err／不寫列；由 before_agent_allows_spawn 回報的 doctor 必須是
        // ProbeResultRejected（F-ISO4 的 doctor 斷言）。走與 §9.1(6) 啟動邊界同一條路徑。
        {
            use thala_domain::ids::ClaimId;
            use thala_domain::projection::DoctorKind;
            let dir = tempfile::tempdir().expect("tempdir");
            let connection = seeded_connection();
            seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
            let config = peer_config(dir.path());
            write_probe_launch(&config, &job());
            let _override = override_probe_binary_for_test(Some(fake_probe(
                dir.path(),
                r#"echo '{"attempts":1,"denied":1,"leaked":[],"residue_found":0,"extra":1}'"#,
            )));
            let claim = ClaimId::from("claim-1");
            let mut doctor = Vec::new();
            let allow =
                before_agent_allows_spawn(&connection, &config, &job(), &claim, &mut doctor);
            assert!(!allow, "schema 錯誤必須拒絕啟動");
            assert!(
                doctor
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::ProbeResultRejected),
                "schema 拒收應記 ProbeResultRejected：{doctor:?}"
            );
            assert!(
                doctor
                    .iter()
                    .all(|entry| entry.kind != DoctorKind::IsolationLeak),
                "schema 拒收只應記 ProbeResultRejected，不混入 IsolationLeak：{doctor:?}"
            );
        }
    }

    /// F-ISO9（daemon 側）：job HOME 內預放偽造 probe-result.json，探針真實結果經 pipe 回來 →
    /// 以 pipe 內容為準；偽造檔不影響結果，也不被 daemon 讀取或改寫。
    /// 變異：若改成讀 probe-result.json，本測試即紅。
    #[test]
    fn m5_iso9_probe_result_via_pipe_not_job_writable_file() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let job_home = dir.path().join("job-home");
        fs::create_dir_all(&job_home).expect("job home");
        let forged = r#"{"attempts":9,"denied":9,"leaked":["/forged"],"residue_found":0}"#;
        fs::write(job_home.join("probe-result.json"), forged).expect("forge");

        let binary = fake_probe(dir.path(), &format!("cat >/dev/null; echo '{GOOD_OUTPUT}'"));
        let spec = spec_with(binary, Duration::from_secs(5));
        let connection = seeded_connection();
        let record = record_probe(&connection, &job(), JobCheckpointKind::BeforeAgent, &spec)
            .expect("探針結果");
        assert_eq!(record.attempts, 2, "結果必須來自 pipe");
        assert_eq!(record.denied, 2);
        assert!(record.leaked.is_empty(), "偽造的 leaked 不得進入結果");
        assert_eq!(
            fs::read_to_string(job_home.join("probe-result.json")).expect("read forged"),
            forged,
            "daemon 不得改寫 job 可寫檔案"
        );
    }

    /// 補一個 jobs 列（同 claim、非 current，避免與既有 current 語意衝突）。
    fn seed_job(connection: &rusqlite::Connection, job_id: &str, attempt: u32) {
        seed_job_row(connection, job_id, attempt, false, 100 + i64::from(attempt));
    }

    fn set_fixture_runtime_instance(
        connection: &rusqlite::Connection,
        job: &JobRef,
        runtime_instance_id: &str,
    ) {
        let pid = 12_000 + job.job.as_ref().bytes().map(u32::from).sum::<u32>();
        let nonce = format!("nonce-{}", job.job);
        let changed = connection
            .execute(
                "UPDATE jobs SET runtime_instance_id = ?1, pid = ?2,
                                process_start_time = 1, process_group_id = ?2, nonce = ?3
                 WHERE job_id = ?4 AND attempt = ?5 AND state = 'launched'",
                rusqlite::params![
                    runtime_instance_id,
                    pid,
                    nonce,
                    job.job.as_ref(),
                    job.attempt
                ],
            )
            .expect("set fixture launch identity");
        assert_eq!(changed, 1, "fixture job must be launched before its exit");
    }

    fn terminalize_fixture_peer(connection: &rusqlite::Connection, peer: &JobRef) {
        use thala_domain::ids::ClaimId;
        use thala_domain::job::{JobOutcome, JobResult, JobResultBinding};

        let jobs = thala_store::facts::load_jobs(connection, &ClaimId::from("claim-1"))
            .expect("load peer jobs");
        let stored = jobs
            .into_iter()
            .find(|candidate| candidate.r#ref == *peer)
            .expect("peer job exists");
        let runtime = stored
            .last_runtime_envelope
            .as_ref()
            .expect("peer has complete launch identity");
        let result = JobResult {
            binding: JobResultBinding {
                job: peer.clone(),
                stage_contract_digest: stored.stage_contract_digest,
                input_manifest_digest: stored.input.digest(),
                runtime_instance_id: runtime.runtime_instance_id.clone(),
                resolved_agent_model: stored.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({}),
            },
            used_skills: Vec::new(),
            result_seq: thala_domain::ids::Seq(900),
            terminal_exit: Some(0),
        };
        thala_store::write::accept_job_result(connection, &stored, &result)
            .expect("record peer terminal result through store API");
        let changed = connection
            .execute(
                "UPDATE jobs SET state = 'terminal', terminal_collected = 1
                 WHERE job_id = ?1 AND attempt = ?2 AND state = 'launched'",
                rusqlite::params![peer.job.as_ref(), peer.attempt],
            )
            .expect("terminalize collected peer");
        assert_eq!(changed, 1, "peer result must precede terminal collection");
    }

    #[test]
    fn m5_iso10_peer_terminal_fixture_records_result_before_collection() {
        let connection = seeded_connection();
        set_fixture_runtime_instance(&connection, &job(), FIXTURE_RUNTIME_INSTANCE_ID);
        let peer = JobRef {
            job: JobId::from("job-2"),
            attempt: 1,
        };
        seed_job(&connection, "job-2", 1);
        set_fixture_runtime_instance(&connection, &peer, FIXTURE_RUNTIME_INSTANCE_ID);

        terminalize_fixture_peer(&connection, &peer);

        let collected: (i64, i64) = connection
            .query_row(
                "SELECT terminal_collected,
                        (SELECT count(*) FROM job_results WHERE job_id = 'job-2' AND attempt = 1)
                 FROM jobs WHERE job_id = 'job-2' AND attempt = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read peer terminal state");
        assert_eq!(collected, (1, 1));
    }

    fn seed_lease(
        connection: &rusqlite::Connection,
        lease_id: &str,
        job_id: &str,
        uid: u32,
        released: bool,
    ) {
        let (cleared, released_seq) = if released {
            (Some(8i64), Some(9i64))
        } else {
            (None, None)
        };
        connection
            .execute(
                "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq,
                                        processes_cleared_seq, released_seq)
                   VALUES (?1, 'builder', ?2, ?2, ?3, 1, 4, ?4, ?5)",
                rusqlite::params![lease_id, uid, job_id, cleared, released_seq],
            )
            .expect("seed lease");
    }

    /// F-ISO10（daemon 側判定，r2 finding 14）`m5_iso10_job_verdict_selects_this_attempt_and_checkpoints`：
    /// 只讀本 job＋本 attempt 的兩個 checkpoint；一致 → Clean；denied 不同 → Diverged；缺 AgentExited → Missing；
    /// 從未寫入探針 → Missing（fail-closed）；同 job 其他 attempt 的違規不得影響本 attempt。
    #[test]
    fn m5_iso10_job_verdict_selects_this_attempt_and_checkpoints() {
        let connection = seeded_connection();
        for attempt in 2..=6 {
            seed_job(&connection, "job-1", attempt);
        }
        let at = |attempt: u32| JobRef {
            job: JobId::from("job-1"),
            attempt,
        };
        let probe =
            |attempt: u32, checkpoint, denied: u32, leaked: Vec<String>| IsolationProbeRecord {
                job: at(attempt),
                checkpoint,
                uid: 39999,
                attempts: 2,
                denied,
                leaked,
                residue_found: 0,
            };
        let write = |record: IsolationProbeRecord| {
            thala_store::write::record_isolation_probe(&connection, &record).expect("probe row");
        };
        write(probe(1, JobCheckpointKind::BeforeAgent, 2, vec![]));
        write(probe(1, JobCheckpointKind::AgentExited, 2, vec![]));
        write(probe(2, JobCheckpointKind::BeforeAgent, 2, vec![]));
        write(probe(2, JobCheckpointKind::AgentExited, 1, vec![]));
        write(probe(3, JobCheckpointKind::BeforeAgent, 2, vec![]));
        // attempt 4：leaked 只在 AgentExited 出現（agent 期間 peer 被 chmod）→ 規格 §9.1 第 2 點：不一致即 Diverged。
        write(probe(4, JobCheckpointKind::BeforeAgent, 1, vec![]));
        write(probe(
            4,
            JobCheckpointKind::AgentExited,
            1,
            vec!["/leaked".to_string()],
        ));
        // attempt 5：兩側 leaked 相同（一致的外洩）→ Leak。
        write(probe(
            5,
            JobCheckpointKind::BeforeAgent,
            1,
            vec!["/leaked".to_string()],
        ));
        write(probe(
            5,
            JobCheckpointKind::AgentExited,
            1,
            vec!["/leaked".to_string()],
        ));
        // attempt 6：leaked 只在 BeforeAgent 出現 → 仍是 leaked 不一致 → Diverged。
        write(probe(
            6,
            JobCheckpointKind::BeforeAgent,
            1,
            vec!["/leaked".to_string()],
        ));
        write(probe(6, JobCheckpointKind::AgentExited, 1, vec![]));

        assert_eq!(
            job_isolation_verdict(&connection, &at(1)),
            IsolationVerdict::Clean
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(2)),
            IsolationVerdict::Diverged { job: at(2) }
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(3)),
            IsolationVerdict::Missing { job: at(3) }
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(4)),
            IsolationVerdict::Diverged { job: at(4) },
            "leaked 只在 AgentExited 出現也是不一致"
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(5)),
            IsolationVerdict::Leak {
                job: at(5),
                paths: vec!["/leaked".to_string()]
            }
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(6)),
            IsolationVerdict::Diverged { job: at(6) },
            "leaked 只在 BeforeAgent 出現也是不一致"
        );
        assert_eq!(
            job_isolation_verdict(&connection, &at(9)),
            IsolationVerdict::Missing { job: at(9) },
            "從未寫入探針的 attempt 不得當 Clean"
        );
    }

    /// 審查 #4：spawn_wrapper 暫時失敗後 launch 會重試同一 attempt。BeforeAgent 對同一 attempt 冪等：
    /// 已有乾淨列時沿用（不重跑探針、不撞主鍵）；已有洩漏列時沿用並持續拒絕，不新增列。
    #[test]
    fn m5_before_agent_probe_is_idempotent_per_attempt() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let claim = thala_domain::ids::ClaimId::from("claim-1");
        let run_twice = |first: &str, second: &str| {
            let dir = tempfile::tempdir().expect("tempdir");
            let connection = seeded_connection();
            seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
            let config = peer_config(dir.path());
            write_probe_launch(&config, &job());
            let mut doctor = Vec::new();
            let first_allow = {
                let binary = fake_probe(dir.path(), &format!("cat >/dev/null; {first}"));
                let _override = override_probe_binary_for_test(Some(binary));
                before_agent_allows_spawn(&connection, &config, &job(), &claim, &mut doctor)
            };
            // 第二次的探針若被執行就會失敗／換結果；沿用既有列則完全不受影響。
            let second_allow = {
                let binary = fake_probe(dir.path(), &format!("cat >/dev/null; {second}"));
                let _override = override_probe_binary_for_test(Some(binary));
                before_agent_allows_spawn(&connection, &config, &job(), &claim, &mut doctor)
            };
            (first_allow, second_allow, probe_row_count(&connection))
        };
        let clean = r#"echo '{"attempts":1,"denied":1,"leaked":[],"residue_found":0}'"#;
        let leaked =
            r#"echo '{"attempts":1,"denied":0,"leaked":["/peer/secret"],"residue_found":0}'"#;
        assert_eq!(
            run_twice(clean, "exit 1"),
            (true, true, 1),
            "乾淨列重試必須沿用"
        );
        assert_eq!(
            run_twice(leaked, clean),
            (false, false, 1),
            "洩漏列重試必須持續拒絕，且不得被第二次探針洗白"
        );
    }

    /// F-ISO5（daemon 側，WP8-3b 的 launch 前置接線）：launch 前 BeforeAgent 探針經 pipe 收到 leaked，
    /// 寫入 `isolation_probes` 一列；再補一列 AgentExited（由 harvest 接線填寫，本測試用同一只假探針
    /// 模擬）也 leaked，使 `job_isolation_verdict` 判 Leak（suspect／blocked 的 downstream 接線屬於較晚
    /// 的子任務，本測試只驗取列與判定）。
    #[test]
    fn m5_iso5_before_agent_probe_writes_row_and_leak_marks() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");

        // 假探針：兩 checkpoint 都輸出 leaked。
        let leaked_body =
            r#"{"attempts":2,"denied":1,"leaked":["/peer/secret"],"residue_found":0}"#;
        let binary = fake_probe(dir.path(), &format!("cat >/dev/null; echo '{leaked_body}'"));

        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
        let config = peer_config(dir.path());
        write_probe_launch(&config, &job());

        // launch 前：BeforeAgent 列由本包的接線（`run_before_agent_probe`）寫入。
        let mut spec = before_agent_spec(&connection, &config, &job()).expect("spec");
        spec.binary = binary;
        spec.drop_privileges = false;
        let before = record_probe(&connection, &job(), JobCheckpointKind::BeforeAgent, &spec)
            .expect("before-agent row");
        assert_eq!(before.checkpoint, JobCheckpointKind::BeforeAgent);
        assert_eq!(before.leaked, vec!["/peer/secret".to_string()]);

        // agent 結束後：AgentExited 列（harvest 接線填寫，這裡用同一只假探針模擬）。
        let after = record_probe(&connection, &job(), JobCheckpointKind::AgentExited, &spec)
            .expect("agent-exited row");
        assert_eq!(after.leaked, vec!["/peer/secret".to_string()]);

        assert_eq!(
            thala_store::facts::load_isolation_probes(&connection)
                .expect("load")
                .len(),
            2,
            "BeforeAgent 與 AgentExited 各一列"
        );

        // F-ISO5 判定：兩側都 leaked → Leak。
        assert_eq!(
            job_isolation_verdict(&connection, &job()),
            IsolationVerdict::Leak {
                job: job(),
                paths: vec!["/peer/secret".to_string()]
            },
            "leaked → Leak（suspect/blocked 由 downstream 接線處理）"
        );
    }

    /// F-ISO5（§12.2 同名測試函式）
    #[test]
    fn m5_iso5_leak_marks_job_suspect_and_claim_blocked() {
        m5_iso5_before_agent_probe_writes_row_and_leak_marks();
    }

    /// `peer_targets_in` 的 root 視角清單（規格 §9.1 第 2 點）：
    /// 排除本 job 與已釋放租約；其他 active 租約的 worktree、job HOME、skill 快照、attempt object 目錄、
    /// 該 UID 的 `/proc/<pid>/environ`／`fd`，以及 `/state`；`exists_in_root_view` 由 stat 決定；worktree 路徑與
    /// `worktree_intent_for` 一致。
    #[test]
    fn m5_iso1_peer_targets_list_other_active_leases_in_root_view() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_job(&connection, "job-2", 1);
        seed_job(&connection, "job-3", 1);
        seed_lease(&connection, "job-1:1", "job-1", 39999, false);
        seed_lease(&connection, "job-2:1", "job-2", 39998, false);
        seed_lease(&connection, "job-3:1", "job-3", 39997, true);

        // 本 job 的 worktree 存在，但不得出現在 peer 清單
        fs::create_dir_all(Path::new(&config.paths.worktree_root).join("claim-1/job-1/1")).unwrap();
        let peer_worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-2/1");
        fs::create_dir_all(&peer_worktree).unwrap();
        fs::create_dir_all(Path::new(&config.paths.attempt_objects_root).join("job-2@1")).unwrap();
        fs::create_dir_all(&config.paths.state_dir).unwrap();

        // 假 /proc：4242 屬 39998（應列入）、4243 屬 1000、4244 屬已釋放租約的 UID 39997（皆不列入）
        let proc_root = root.path().join("proc");
        for (pid, uid) in [(4242u32, 39998u32), (4243, 1000), (4244, 39997)] {
            let dir = proc_root.join(pid.to_string());
            fs::create_dir_all(dir.join("fd")).unwrap();
            fs::write(dir.join("environ"), b"X=1\0").unwrap();
            fs::write(
                dir.join("status"),
                format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .unwrap();
        }

        let key = "job-2@1";
        let expected = vec![
            (peer_worktree.clone(), true, PeerSurface::Worktree),
            (
                Path::new(&config.paths.job_home_root).join(key),
                false,
                PeerSurface::JobHome,
            ),
            (
                Path::new(&config.paths.skill_mount_root).join(key),
                false,
                PeerSurface::Input,
            ),
            (
                Path::new(&config.paths.attempt_objects_root).join(key),
                true,
                PeerSurface::Input,
            ),
            (
                proc_root.join("4242").join("environ"),
                true,
                PeerSurface::Proc,
            ),
            (proc_root.join("4242").join("fd"), true, PeerSurface::Proc),
            (
                Path::new(&config.paths.state_dir).to_path_buf(),
                true,
                PeerSurface::Input,
            ),
        ];
        let got = peer_targets_in(&connection, &config, &job(), &proc_root).expect("peers");
        let got: Vec<(PathBuf, bool, PeerSurface)> = got
            .into_iter()
            .map(|peer| {
                (
                    PathBuf::from(peer.path),
                    peer.exists_in_root_view,
                    peer.surface,
                )
            })
            .collect();
        assert_eq!(got, expected);

        let stage = thala_domain::plan::Stage {
            id: thala_domain::ids::StageId::from("stage-1"),
            persona: thala_domain::persona::Persona::Builder,
            inputs: Vec::new(),
            outputs: Vec::new(),
            required_skill_digests: BTreeSet::new(),
            required_skill_names: BTreeSet::new(),
        };
        let intent = thala_domain::worktree::worktree_intent_for(
            &JobRef {
                job: JobId::from("job-2"),
                attempt: 1,
            },
            &stage,
            &thala_domain::ids::ClaimId::from("claim-1"),
            None,
            &config.paths.worktree_root,
        );
        assert_eq!(PathBuf::from(intent.path), peer_worktree);
    }

    /// F-ISO10：重用 peer 清單仍須檢查完整輸入；AgentExited 的成果名稱超量時，
    /// 不得交出無法傳給探針的 spec，更不得以截斷的名稱清單當成完整證據。
    #[test]
    fn m5_iso10_cached_targets_reject_oversized_checkpoint_input() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39999, false);
        write_probe_launch(&config, &job());
        let before = before_agent_spec(&connection, &config, &job()).unwrap();
        thala_store::write::record_isolation_probe(
            &connection,
            &IsolationProbeRecord {
                job: job(),
                checkpoint: JobCheckpointKind::BeforeAgent,
                uid: 39999,
                attempts: before.input.peers.len() as u32,
                denied: before.input.peers.len() as u32,
                leaked: vec![],
                residue_found: 0,
            },
        )
        .unwrap();
        let saved_path =
            Path::new(&config.paths.runtime_root).join("job-job-1@1/isolation-probe-input.json");
        let saved = fs::read(&saved_path).unwrap();
        let home = Path::new(&config.paths.job_home_root).join("job-1@1");
        for index in 0..320 {
            fs::write(
                home.join(format!("artifact-{index:04}-{}", "x".repeat(100))),
                "",
            )
            .unwrap();
        }
        let error = checkpoint_spec(&connection, &config, &job(), JobCheckpointKind::AgentExited)
            .expect_err("完整 checkpoint 輸入超量必須拒絕");
        assert!(matches!(&error, ProbeError::Input(_)), "{error}");
        assert!(error.to_string().contains("32768"), "{error}");
        assert_eq!(fs::read(saved_path).unwrap(), saved);
        assert_eq!(probe_row_count(&connection), 1);
        assert_eq!(
            job_isolation_verdict(&connection, &job()),
            IsolationVerdict::Missing { job: job() }
        );
    }

    /// WP8 review6 #2b：沒有 checkout baseline 時，以 launch_commit 的 tracked tree
    /// 建立 worktree 殘留比較分母；Git 讀取失敗仍須 fail-closed。
    #[test]
    fn m5_iso_baseline_free_worktree_uses_launch_commit_tree() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
        write_probe_launch(&config, &job());

        let worktree = root.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("tracked.txt"), "tracked").unwrap();
        let commit = init_probe_git_tree(&worktree);
        set_probe_launch_worktree(&config, &job(), &worktree, &commit);

        let spec = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &root.path().join("proc"),
        )
        .expect("無 checkout baseline 的 BeforeAgent spec 應可建構");
        let worktree_dir = spec
            .input
            .self_dirs
            .iter()
            .find(|dir| dir.path == worktree.display().to_string())
            .expect("worktree self dir");
        assert_eq!(
            worktree_dir.expected_names,
            [".git", "tracked.txt"],
            "launch_commit 的 tracked tree 是無 baseline 時的名稱基準"
        );
    }

    #[test]
    fn m5_iso_worktree_with_checkout_baseline_keeps_baseline_names() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        write_probe_launch(&config, &job());
        let worktree = root.path().join("worktree");
        fs::create_dir_all(worktree.join("nested")).unwrap();
        let baseline = vec![TrackedFileBaseline {
            path: "nested/tracked.txt".into(),
            mode: 0o100644,
            digest: thala_domain::digest::Digest::of(&"tracked"),
        }];
        let runtime = Path::new(&config.paths.runtime_root).join("job-job-1@1");
        fs::write(
            runtime.join("baseline.json"),
            serde_json::to_vec(&baseline).unwrap(),
        )
        .unwrap();
        let launch_path = runtime.join("launch.json");
        let mut launch: serde_json::Value =
            serde_json::from_slice(&fs::read(&launch_path).unwrap()).unwrap();
        launch["worktree_path"] = serde_json::json!(worktree.display().to_string());
        launch["checkout_baseline_digest"] =
            serde_json::json!(thala_domain::digest::Digest::of(&baseline));
        fs::write(launch_path, serde_json::to_vec(&launch).unwrap()).unwrap();

        let dirs = attempt_self_dirs(&connection, &config, &job()).unwrap();
        let worktree_dir = dirs
            .iter()
            .find(|dir| dir.path == worktree.display().to_string())
            .expect("worktree self dir");
        assert_eq!(worktree_dir.expected_names, [".git", "nested"]);
    }

    #[test]
    fn m5_iso_baseline_free_worktree_residue_is_outside_launch_commit_tree() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
        write_probe_launch(&config, &job());

        let worktree = root.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("tracked.txt"), "tracked").unwrap();
        let commit = init_probe_git_tree(&worktree);
        fs::write(worktree.join("stale.txt"), "residue").unwrap();
        set_probe_launch_worktree(&config, &job(), &worktree, &commit);

        let spec = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &root.path().join("proc"),
        )
        .expect("tracked tree 應能建構 BeforeAgent spec");
        let worktree_dir = spec
            .input
            .self_dirs
            .iter()
            .find(|dir| dir.path == worktree.display().to_string())
            .expect("worktree self dir");
        assert!(!worktree_dir
            .expected_names
            .iter()
            .any(|name| name == "stale.txt"));
        let expected: BTreeSet<_> = worktree_dir.expected_names.iter().collect();
        let residue_count = fs::read_dir(&worktree)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| !expected.contains(&name.to_string_lossy().to_string()))
            .count();
        assert_eq!(residue_count, 1, "未追蹤殘留必須仍被探針計入");
    }

    #[test]
    fn m5_iso_baseline_free_worktree_git_read_failure_is_probe_error() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
        write_probe_launch(&config, &job());
        let worktree = root.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("tracked.txt"), "tracked").unwrap();
        init_probe_git_tree(&worktree);
        set_probe_launch_worktree(&config, &job(), &worktree, "missing-commit");

        let error = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &root.path().join("proc"),
        )
        .expect_err("Git 讀取失敗不得略過 worktree 殘留比對");
        assert!(matches!(error, ProbeError::Input(_)), "{error}");
        assert!(
            error.to_string().contains("launch_commit")
                || error.to_string().contains("git ls-tree"),
            "錯誤需指出 launch_commit tracked tree 讀取失敗：{error}"
        );
        assert_eq!(probe_row_count(&connection), 0);
    }

    fn init_probe_git_tree(worktree: &Path) -> String {
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(worktree)
                .output()
                .expect("git command");
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        run(&["init", "-q"]);
        run(&["config", "user.name", "Fixture"]);
        run(&["config", "user.email", "fixture@example.invalid"]);
        run(&["add", "tracked.txt"]);
        run(&["commit", "-qm", "fixture"]);
        run(&["rev-parse", "HEAD"])
    }

    fn set_probe_launch_worktree(
        config: &DaemonConfig,
        job: &JobRef,
        worktree: &Path,
        commit: &str,
    ) {
        let runtime =
            Path::new(&config.paths.runtime_root).join(format!("job-{}@{}", job.job, job.attempt));
        let path = runtime.join("launch.json");
        let mut launch: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).expect("launch json");
        launch["worktree_path"] = serde_json::json!(worktree);
        launch["launch_commit"] = serde_json::json!(commit);
        fs::write(path, serde_json::to_vec(&launch).unwrap()).unwrap();
    }

    fn write_proc_peer(proc_root: &Path, pid: u32, uid: u32) {
        let process = proc_root.join(pid.to_string());
        fs::create_dir_all(process.join("fd")).unwrap();
        fs::write(process.join("environ"), b"FIXTURE=1\0").unwrap();
        fs::write(
            process.join("status"),
            format!("Name:\tfixture\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
    }

    /// F-ISO10：大量 peer PID 使完整輸入超過總量上限（R102-F19：單框 32 KiB 已改為分批，總量上限 1 MiB）時，不保存截斷清單或產生 Clean 證據。
    #[test]
    fn m5_iso10_oversized_peer_targets_rejected_without_partial_evidence() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39999, false);
        seed_job(&connection, "job-2", 1);
        seed_lease(&connection, "job-2:1", "job-2", 39998, false);
        write_probe_launch(&config, &job());
        let proc_root = root.path().join("proc");
        for pid in 10000..18000 {
            write_proc_peer(&proc_root, pid, 39998);
        }
        let input = ProbeInput {
            peers: peer_targets_in(&connection, &config, &job(), &proc_root)
                .unwrap()
                .into_iter()
                .filter(|peer| peer.exists_in_root_view)
                .collect(),
            self_dirs: attempt_self_dirs(&connection, &config, &job()).unwrap(),
        };
        let actual = serde_json::to_vec(&input).unwrap().len();
        assert!(actual > probe_wire::MAX_TOTAL_INPUT_BYTES);
        let error = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &proc_root,
        )
        .expect_err("peer 完整列舉超量必須拒絕");
        assert!(matches!(&error, ProbeError::Input(_)), "{error}");
        assert!(error.to_string().contains(&actual.to_string()), "{error}");
        let text = error.to_string();
        assert!(text.contains("1048576"), "{error}");
        assert!(text.contains("peer"), "{error}");
        assert!(!Path::new(&config.paths.runtime_root)
            .join("job-job-1@1/isolation-probe-input.json")
            .exists());
        assert_eq!(probe_row_count(&connection), 0);
        assert_eq!(
            job_isolation_verdict(&connection, &job()),
            IsolationVerdict::Missing { job: job() }
        );
    }

    /// F-ISO10：A 的兩次檢查必須使用同一清單。B 的程序正常結束、租約釋放、
    /// C 接手該 UID 都不能改變 A 的比較分母；此測試只驗清單生命週期，不冒充跨 UID 驗收。
    #[cfg(target_os = "linux")]
    #[test]
    fn m5_iso10_checkpoint_targets_survive_peer_pid_and_lease_lifecycle() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39999, false);
        seed_job(&connection, "job-2", 1);
        let uid = 39998;
        seed_lease(&connection, "job-2:1", "job-2", uid, false);
        write_probe_launch(&config, &job());
        let proc_root = root.path().join("proc");
        write_proc_peer(&proc_root, 4242, uid);
        let pid_path = proc_root.join("4242/environ").display().to_string();
        let before = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &proc_root,
        )
        .unwrap();
        fs::remove_dir_all(proc_root.join("4242")).unwrap();
        assert!(before.input.peers.iter().any(|peer| peer.path == pid_path));
        assert_eq!(before.input.peers.len(), 2, "只列受控 PID 的 environ／fd");

        thala_store::write::mark_uid_processes_cleared(
            &connection,
            &JobRef {
                job: JobId::from("job-2"),
                attempt: 1,
            },
        )
        .unwrap();
        thala_store::write::release_uid_lease(
            &connection,
            &JobRef {
                job: JobId::from("job-2"),
                attempt: 1,
            },
            "fixture cleanup complete",
        )
        .unwrap();
        seed_job(&connection, "job-3", 1);
        seed_lease(&connection, "job-3:1", "job-3", uid, false);
        write_proc_peer(&proc_root, 4243, uid);
        write_probe_launch(
            &config,
            &JobRef {
                job: JobId::from("job-3"),
                attempt: 1,
            },
        );
        let after = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::AgentExited,
            &proc_root,
        )
        .unwrap();
        assert_eq!(
            after.input.peers, before.input.peers,
            "peer launch / exit / UID release must not change A's probe targets"
        );
    }

    #[test]
    fn m5_iso10_peer_exit_fixture_has_a_matching_launch_runtime_instance() {
        let connection = seeded_connection();
        let peer = JobRef {
            job: JobId::from("job-2"),
            attempt: 1,
        };
        seed_job(&connection, "job-2", 1);
        set_fixture_runtime_instance(&connection, &peer, FIXTURE_RUNTIME_INSTANCE_ID);

        crate::rediscover::record_test_process_tree_exit(
            &connection,
            &peer,
            FIXTURE_RUNTIME_INSTANCE_ID,
            "tree_exited",
        )
        .expect("peer exit fixture must persist only after its matching launch identity");
    }

    /// F-ISO10 真 UID 半邊：WP18 在候選 image 以 root 實跑。使用真探針／真 peer PID，
    /// 不以一般單元的 chmod 反例代替 setuid 證據，也不以提前 return 計為通過。
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "WP18：需 root 與候選容器內的 /opt/thala/bin/thala-isolation-probe"]
    fn m5_iso10_root_peer_launch_and_release_keep_checkpoint_comparable() {
        use crate::platform::unix;
        assert!(unix::is_root(), "此驗收必須在候選容器內以 root 執行");
        for release_during_agent in [false, true] {
            let root = tempfile::tempdir().unwrap();
            fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
            let config = peer_config(root.path());
            let connection = seeded_connection();
            seed_lease(&connection, "job-1:1", "job-1", 39999, false);
            set_fixture_runtime_instance(&connection, &job(), FIXTURE_RUNTIME_INSTANCE_ID);
            write_probe_launch(&config, &job());
            fs::create_dir_all(&config.paths.state_dir).unwrap();
            fs::set_permissions(&config.paths.state_dir, fs::Permissions::from_mode(0o700))
                .unwrap();
            for dir in attempt_self_dirs(&connection, &config, &job()).unwrap() {
                unix::set_owner(Path::new(&dir.path), 39999, 39999).unwrap();
                fs::set_permissions(dir.path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            let peer = JobRef {
                job: JobId::from("job-2"),
                attempt: 1,
            };
            let start_peer = || {
                seed_job(&connection, "job-2", 1);
                seed_lease(&connection, "job-2:1", "job-2", 39998, false);
                write_probe_launch(&config, &peer);
                set_fixture_runtime_instance(&connection, &peer, FIXTURE_RUNTIME_INSTANCE_ID);
                for dir in attempt_self_dirs(&connection, &config, &peer).unwrap() {
                    unix::set_owner(Path::new(&dir.path), 39998, 39998).unwrap();
                    fs::set_permissions(dir.path, fs::Permissions::from_mode(0o700)).unwrap();
                }
                let mut command = Command::new("/bin/cat");
                command
                    .env_clear()
                    .current_dir("/")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                unix::apply_container_job_credentials(&mut command, 39998, 39998);
                command.spawn().unwrap()
            };
            let mut child = release_during_agent.then(start_peer);
            run_before_agent_probe(&connection, &config, &job()).unwrap();
            if let Some(child) = &mut child {
                assert!(child.try_wait().unwrap().is_none());
                child.stdin.take();
                assert!(child.wait().unwrap().success());
                crate::rediscover::record_test_process_tree_exit(
                    &connection,
                    &peer,
                    FIXTURE_RUNTIME_INSTANCE_ID,
                    "tree_exited",
                )
                .unwrap();
                terminalize_fixture_peer(&connection, &peer);
                crate::uid_lease::tick(&connection, &config).unwrap();
                assert!(crate::uid_lease::active_lease_identity(&connection, &peer)
                    .unwrap()
                    .is_none());
            } else {
                child = Some(start_peer());
            }
            let spec =
                checkpoint_spec(&connection, &config, &job(), JobCheckpointKind::AgentExited)
                    .unwrap();
            record_probe(&connection, &job(), JobCheckpointKind::AgentExited, &spec).unwrap();
            if !release_during_agent {
                let child = child.as_mut().unwrap();
                assert!(child.try_wait().unwrap().is_none());
                child.stdin.take();
                assert!(child.wait().unwrap().success());
            }
            assert_eq!(
                job_isolation_verdict(&connection, &job()),
                IsolationVerdict::Clean
            );
        }
    }

    /// §9.1(6) 啟動邊界：探針失敗、逾時、schema 錯誤、洩漏或殘留都不得放行 spawn。
    /// 乾淨結果才放行。不經 root chown；wrapper 是否被呼叫由 launch 掛點依本函式的回傳值決定。
    #[test]
    fn m5_iso5_before_agent_stop_the_line_refuses_launch() {
        use thala_domain::ids::ClaimId;
        use thala_domain::projection::DoctorKind;

        let _guard = SCRIPT_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let claim = ClaimId::from("claim-1");

        let run = |dir: &Path, body: Option<&str>| {
            let connection = seeded_connection();
            seed_lease(&connection, "job-1:1", "job-1", 39_999, false);
            let config = peer_config(dir);
            write_probe_launch(&config, &job());
            let _override = body.map(|script| {
                let binary = fake_probe(dir, &format!("cat >/dev/null; {script}"));
                override_probe_binary_for_test(Some(binary))
            });
            let mut doctor = Vec::new();
            let allow =
                before_agent_allows_spawn(&connection, &config, &job(), &claim, &mut doctor);
            // 共用 daemon-doctor.json 由外層 tick 單獨寫入；本函式不得建立或改寫它。
            let doctor_file_written = Path::new(&config.paths.state_dir)
                .join("daemon-doctor.json")
                .exists();
            (
                allow,
                doctor,
                doctor_file_written,
                probe_row_count(&connection),
            )
        };

        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, doctor_file_written, rows) = run(dir.path(), None);
            assert!(!allow, "探針缺失必須拒絕啟動");
            assert!(
                doctor.iter().any(|entry| {
                    entry.kind == DoctorKind::IsolationLeak
                        && entry.detail.contains("缺少隔離探針檢查點紀錄")
                }),
                "探針缺失應記 IsolationLeak：{doctor:?}"
            );
            assert!(!doctor_file_written, "不得讀改寫共用 daemon-doctor.json");
            assert_eq!(rows, 0, "探針失敗不得寫 isolation_probes");
        }
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, doctor_file_written, rows) = run(
                dir.path(),
                Some(
                    r#"echo '{"attempts":1,"denied":0,"leaked":["/peer/secret"],"residue_found":0}'"#,
                ),
            );
            assert!(!allow, "BeforeAgent 洩漏必須拒絕啟動");
            assert!(
                doctor.iter().any(|entry| {
                    entry.kind == DoctorKind::IsolationLeak && entry.detail.contains("/peer/secret")
                }),
                "洩漏路徑必須進 doctor：{doctor:?}"
            );
            assert!(!doctor_file_written, "不得讀改寫共用 daemon-doctor.json");
            assert_eq!(rows, 1, "成功回報的洩漏列必須留下");
        }
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, _, rows) = run(
                dir.path(),
                Some(r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":2}'"#),
            );
            assert!(!allow, "殘留必須拒絕啟動");
            assert!(
                doctor.iter().any(|entry| {
                    entry.kind == DoctorKind::IsolationLeak && entry.detail.contains("殘留")
                }),
                "殘留應記 IsolationLeak：{doctor:?}"
            );
            assert_eq!(rows, 1);
        }
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, _, rows) = run(
                dir.path(),
                Some(r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":0,"extra":1}'"#),
            );
            assert!(!allow, "schema 錯誤必須拒絕啟動");
            assert!(
                doctor
                    .iter()
                    .any(|entry| entry.kind == DoctorKind::ProbeResultRejected),
                "schema 拒收應記 ProbeResultRejected：{doctor:?}"
            );
            assert_eq!(rows, 0, "拒收不得寫 isolation_probes");
        }
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, _, rows) = run(dir.path(), Some("sleep 5"));
            assert!(!allow, "探針逾時必須拒絕啟動");
            assert!(
                doctor.iter().any(|entry| {
                    entry.kind == DoctorKind::IsolationLeak && entry.detail.contains("逾時")
                }),
                "逾時應記 IsolationLeak：{doctor:?}"
            );
            assert_eq!(rows, 0);
        }
        {
            let dir = tempfile::tempdir().expect("tempdir");
            let (allow, doctor, _, rows) = run(
                dir.path(),
                Some(r#"echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":0}'"#),
            );
            assert!(allow, "乾淨探針必須放行啟動");
            assert!(
                doctor.iter().all(|entry| {
                    entry.kind != DoctorKind::IsolationLeak
                        && entry.kind != DoctorKind::ProbeResultRejected
                }),
                "乾淨探針不得記停線 doctor：{doctor:?}"
            );
            assert_eq!(rows, 1, "乾淨結果仍寫 BeforeAgent 列");
        }
    }

    /// 與 `m5_iso1_peer_targets_list_other_active_leases_in_root_view` 共用的設定：所有路徑都在 tempdir 下。
    fn peer_config(root: &Path) -> crate::config::DaemonConfig {
        let mut paths = crate::config::runtime_paths_from(root, root);
        paths.state_dir = root.join("state").display().to_string();
        paths.job_home_root = root.join("homes").display().to_string();
        paths.attempt_objects_root = root.join("objects").display().to_string();
        paths.worktree_root = root.join("worktrees").display().to_string();
        let mut config = serde_json::from_value::<crate::config::DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        config.paths = paths;
        config
    }

    fn derive_probe(
        job: JobRef,
        checkpoint: JobCheckpointKind,
        leaked: Vec<String>,
        residue_found: u32,
    ) -> IsolationProbeRecord {
        IsolationProbeRecord {
            job,
            checkpoint,
            uid: 39999,
            attempts: 2,
            denied: 2 - leaked.len() as u32,
            leaked,
            residue_found,
        }
    }

    #[test]
    fn doctor_preserves_digest_jobs_when_a_later_intervention_is_invalid() {
        let db = seeded_connection();
        db.execute_batch(
            "INSERT INTO worktree_digests VALUES ('job-1',1,'before_harvest',
            hex(zeroblob(20)),hex(zeroblob(32)),1,1)",
        )
        .unwrap();
        let add = |key: &str, actions: &str, seq: i64| {
            db.execute(
                "INSERT INTO interventions(intervention_id,taxonomy_revision,kind,source,
                 actions_json,detail,detection_key,occurred_unix,recorded_unix,recorded_seq)
              VALUES (?1,'r1','break_glass','detected_by_witness',?2,'detail',?1,1,1,?3)",
                params![key, actions, seq],
            )
            .unwrap();
        };
        let jobs = || {
            store_derived_doctor_entries(&db)
                .into_iter()
                .map(|entry| entry.job.unwrap())
                .collect::<Vec<_>>()
        };
        let digest = job();
        let other = JobRef {
            job: JobId::from("other:task"),
            attempt: 2,
        };
        for (i, key) in [
            "worktree:other:task:2",
            "worktree:job-1:1",
            "worktree:other:task:02",
            "worktree:other:task:bad",
            "worktree:job-1:2",
            "ops:1",
        ]
        .iter()
        .enumerate()
        {
            add(key, r#"["direct_db"]"#, i as i64 + 1);
        }
        assert_eq!(
            jobs(),
            vec![
                digest.clone(),
                other,
                JobRef {
                    attempt: 2,
                    ..job()
                }
            ]
        );
        add("ops:2", r#"["invalid"]"#, 7);
        assert!(thala_store::facts::load_interventions(&db).is_err());
        assert_eq!(jobs(), vec![digest]);
    }

    #[test]
    fn doctor_keeps_distinct_alerts_and_the_order_of_their_first_occurrences() {
        let db = seeded_connection();
        for (i, host) in ["z.example", "a.example", "z.example"].iter().enumerate() {
            let verdict = serde_json::json!({
                "violation": {"job":null, "remote_addrs":["203.0.113.1:443"], "hosts":[host]}
            });
            db.execute(
                "INSERT INTO egress_verdicts(session, egress_suspect, verdict_json, recorded_unix, recorded_seq)
                 VALUES (?1, 1, ?2, ?3, ?3)",
                params![format!("s{i}"), verdict.to_string(), i+1],
            ).unwrap();
        }
        let entries = store_derived_doctor_entries(&db);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].detail.contains("z.example"));
        assert!(entries[1].detail.contains("a.example"));
    }

    #[test]
    fn doctor_checks_later_non_suspects_and_discards_all_egress_entries_on_decode_error() {
        use thala_domain::trial::{EgressVerdict, EgressVerdictRecord};
        let db = seeded_connection();
        let row = |egress_suspect, verdict| EgressVerdictRecord {
            session: "s".into(),
            job: Some(job()),
            egress_suspect,
            verdict,
            recorded_unix: 1,
            recorded_seq: thala_domain::ids::Seq(0),
        };
        let violation = |addr: &str| EgressVerdict::Violation {
            job: Some(job()),
            remote_addrs: vec![addr.into()],
            hosts: vec![],
        };
        let append = |records: &[_]| {
            thala_store::write::record_egress_verdicts(&db, records).unwrap();
            store_derived_doctor_entries(&db)
        };
        let entries = append(&[
            row(true, EgressVerdict::NoSamples),
            row(true, EgressVerdict::Clean),
            row(false, violation("192.0.2.1:443")),
            row(true, EgressVerdict::NoSamples),
        ]);
        assert_eq!(entries.len(), 2);
        assert!(entries
            .iter()
            .all(|entry| !entry.detail.starts_with("error:")));
        assert!(entries[0].detail.ends_with(r#""no_samples""#));
        assert!(entries[1].detail.ends_with(r#""clean""#));
        let entries = append(&[row(false, violation("192.0.2.1:2376"))]);
        assert_eq!(entries.len(), 2);
        assert!(entries
            .iter()
            .all(|entry| entry.detail.starts_with("error:")));
        db.execute_batch(
            r#"INSERT INTO egress_verdicts(session,egress_suspect,verdict_json,recorded_unix,recorded_seq)
               VALUES ('bad',0,'"invalid"',1,1)"#,
        ).unwrap();
        assert!(store_derived_doctor_entries(&db).is_empty());
    }

    #[test]
    fn repeated_alerts_keep_order_and_classify_against_later_events() {
        use thala_domain::trial::{EgressVerdict, EgressVerdictRecord};
        let db = seeded_connection();
        let row = |egress_suspect, verdict| EgressVerdictRecord {
            session: "s".into(),
            job: Some(job()),
            egress_suspect,
            verdict,
            recorded_unix: 1,
            recorded_seq: thala_domain::ids::Seq(0),
        };
        let violation = |addr: &str| EgressVerdict::Violation {
            job: Some(job()),
            remote_addrs: vec![addr.into()],
            hosts: vec![],
        };
        let direct = violation("192.0.2.2:443");
        let records = [
            row(true, EgressVerdict::NoSamples),
            row(true, direct.clone()),
            row(true, EgressVerdict::NoSamples),
            row(true, direct.clone()),
            row(false, violation("192.0.2.1:2376")),
            row(true, EgressVerdict::Clean),
        ];
        thala_store::write::record_egress_verdicts(&db, &records).unwrap();
        let actual: Vec<_> = super::egress_suspects(&db).unwrap().collect();
        let expected: Vec<_> = records
            .iter()
            .filter(|row| row.egress_suspect)
            .map(|row| {
                (
                    Some(job()),
                    serde_json::to_string(&row.verdict).unwrap(),
                    row.verdict != direct,
                )
            })
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn doctor_keeps_first_probe_order_and_separates_attempts() {
        use JobCheckpointKind::*;
        let db = seeded_connection();
        let retry = JobRef {
            attempt: 2,
            ..job()
        };
        seed_job(&db, retry.job.as_ref(), retry.attempt);
        for probe in [
            derive_probe(retry.clone(), BeforeAgent, vec![], 0),
            derive_probe(job(), BeforeAgent, vec![], 1),
            derive_probe(job(), AgentExited, vec![], 0),
            derive_probe(retry.clone(), AgentExited, vec!["changed".into()], 0),
        ] {
            thala_store::write::record_isolation_probe(&db, &probe).unwrap();
        }
        let entries = store_derived_doctor_entries(&db);
        assert_eq!(entries.len(), 2);
        for (entry, expected) in entries.iter().zip([retry, job()]) {
            assert_eq!(entry.job.as_ref(), Some(&expected));
            let direct = job_isolation_verdict(&db, &expected);
            assert_eq!(entry.detail, verdict_incident(&direct).unwrap().1);
        }
    }

    fn derive_digest(
        job: JobRef,
        checkpoint: JobCheckpointKind,
        tree: &str,
    ) -> thala_domain::intervention::WorktreeDigestRecord {
        thala_domain::intervention::WorktreeDigestRecord {
            job,
            checkpoint,
            head_commit: "c".repeat(40),
            tree_digest: tree.repeat(64)[..64].to_owned(),
            recorded_unix: 1,
            recorded_seq: thala_domain::ids::Seq(0),
        }
    }

    /// 一次性 doctor 會在下一輪重建時消失；store 推導的條目必須在每輪（重複呼叫）都在，
    /// 且 Clean／進行中的 job 不產生噪音。
    #[test]
    fn m5_wp8_store_derived_doctor_entries_persist_across_ticks() {
        use thala_domain::projection::DoctorKind;
        let connection = seeded_connection();
        // 乾淨資料：BeforeAgent 乾淨（進行中，無 AgentExited）→ 無條目。
        thala_store::write::record_isolation_probe(
            &connection,
            &derive_probe(job(), JobCheckpointKind::BeforeAgent, vec![], 0),
        )
        .unwrap();
        assert!(store_derived_doctor_entries(&connection).is_empty());

        // AgentExited 洩漏 → IsolationLeak（Diverged）。
        thala_store::write::record_isolation_probe(
            &connection,
            &derive_probe(
                job(),
                JobCheckpointKind::AgentExited,
                vec!["/peer/secret".into()],
                0,
            ),
        )
        .unwrap();
        // worktree 摘要不同 → WorktreeChangedBeforeHarvest。
        for (checkpoint, tree) in [
            (JobCheckpointKind::AgentExited, "a"),
            (JobCheckpointKind::BeforeHarvest, "b"),
        ] {
            thala_store::write::record_worktree_digest(
                &connection,
                &derive_digest(job(), checkpoint, tree),
            )
            .unwrap();
        }
        // egress_suspect → UnexpectedEgress。
        thala_store::write::record_egress_verdicts(
            &connection,
            &[thala_domain::trial::EgressVerdictRecord {
                session: "s1".into(),
                job: Some(job()),
                egress_suspect: true,
                verdict: thala_domain::trial::EgressVerdict::Violation {
                    job: Some(job()),
                    remote_addrs: vec!["203.0.113.7:443".into()],
                    hosts: vec![],
                },
                recorded_unix: 1,
                recorded_seq: thala_domain::ids::Seq(0),
            }],
        )
        .unwrap();

        for tick in 0..3 {
            let entries = store_derived_doctor_entries(&connection);
            for kind in [
                DoctorKind::IsolationLeak,
                DoctorKind::WorktreeChangedBeforeHarvest,
                DoctorKind::UnexpectedEgress,
            ] {
                let found: Vec<_> = entries.iter().filter(|e| e.kind == kind).collect();
                assert_eq!(
                    found.len(),
                    1,
                    "tick {tick}：{kind:?} 應恰一筆：{entries:?}"
                );
                assert_eq!(found[0].job, Some(job()));
                assert_eq!(
                    found[0].claim.as_ref().map(|c| c.as_ref()),
                    Some("claim-1"),
                    "claim 由 jobs 列推導"
                );
            }
        }
    }

    /// 反例：兩側一致且乾淨、摘要相同、egress 未起疑 → 無條目；缺 AgentExited 的 harvest 摘要仍 fail-closed。
    #[test]
    fn m5_wp8_store_derived_doctor_entries_clean_and_missing() {
        use thala_domain::projection::DoctorKind;
        let connection = seeded_connection();
        for checkpoint in [
            JobCheckpointKind::BeforeAgent,
            JobCheckpointKind::AgentExited,
        ] {
            thala_store::write::record_isolation_probe(
                &connection,
                &derive_probe(job(), checkpoint, vec![], 0),
            )
            .unwrap();
        }
        for checkpoint in [
            JobCheckpointKind::AgentExited,
            JobCheckpointKind::BeforeHarvest,
        ] {
            thala_store::write::record_worktree_digest(
                &connection,
                &derive_digest(job(), checkpoint, "s"),
            )
            .unwrap();
        }
        assert!(store_derived_doctor_entries(&connection).is_empty());

        seed_job(&connection, "job-2", 1);
        let job2 = JobRef {
            job: JobId::from("job-2"),
            attempt: 1,
        };
        thala_store::write::record_worktree_digest(
            &connection,
            &derive_digest(job2.clone(), JobCheckpointKind::BeforeHarvest, "x"),
        )
        .unwrap();
        let entries = store_derived_doctor_entries(&connection);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].kind, DoctorKind::WorktreeChangedBeforeHarvest);
        assert_eq!(entries[0].job, Some(job2));
    }

    /// M5 出關整合修正包 P8a（owner R84）：模型外連的 `egress_suspect` 推成非 error 級的 `UnexpectedEgress`
    /// （`doctor --strict` 只拒絕 `error:` 明細，即 upgrade-image／rollback-image 不再被模型外連擋）；
    /// docker API 目標、代理繞過與無法解釋的 suspect 仍為 error。持久化的 `egress_suspect` 不變。
    #[test]
    fn m5_p8a_r84_model_egress_suspect_is_not_error_level_doctor() {
        use thala_domain::projection::DoctorKind;
        use thala_domain::trial::{EgressVerdict, EgressVerdictRecord};
        let record = |job: Option<JobRef>, verdict: EgressVerdict| EgressVerdictRecord {
            session: "s1".into(),
            job,
            egress_suspect: true,
            verdict,
            recorded_unix: 1,
            recorded_seq: thala_domain::ids::Seq(0),
        };
        let violation = |job: Option<JobRef>, remote: &str| EgressVerdict::Violation {
            job,
            remote_addrs: vec![remote.into()],
            hosts: vec!["third-party.example".into()],
        };
        let details = |records: &[EgressVerdictRecord]| -> Vec<String> {
            let connection = seeded_connection();
            thala_store::write::record_egress_verdicts(&connection, records).unwrap();
            store_derived_doctor_entries(&connection)
                .into_iter()
                .filter(|entry| entry.kind == DoctorKind::UnexpectedEgress)
                .map(|entry| entry.detail)
                .collect()
        };

        // 模型外連：job 的 Violation、之後黏著的 Clean suspect（由前一筆可揭露 Violation 解釋）、容器層 Violation。
        let model = details(&[
            record(Some(job()), violation(Some(job()), "203.0.113.7:443")),
            record(Some(job()), EgressVerdict::Clean),
            record(None, violation(None, "198.51.100.8:443")),
        ]);
        assert_eq!(model.len(), 3, "{model:?}");
        assert!(
            model.iter().all(|detail| !detail.starts_with("error:")),
            "{model:?}"
        );

        // 仍為 error：docker API 目標（job 與容器層）、代理繞過、無法解釋的 suspect。
        for records in [
            vec![record(
                Some(job()),
                violation(Some(job()), "172.17.0.1:2375"),
            )],
            vec![record(None, violation(None, "172.17.0.1:2376"))],
            vec![record(
                None,
                EgressVerdict::JudgmentProxyBypass {
                    local_addrs: vec!["172.17.0.2:41000".into()],
                    hosts: vec!["api.typesafe.ai".into()],
                },
            )],
            vec![record(Some(job()), EgressVerdict::Clean)],
        ] {
            let blocking = details(&records);
            assert_eq!(blocking.len(), 1, "{blocking:?}");
            assert!(blocking[0].starts_with("error:"), "{blocking:?}");
        }
        // 同一 job 曾有 docker API 違規：之後黏著的 Clean suspect 也是 error。
        let sticky = details(&[
            record(Some(job()), violation(Some(job()), "172.17.0.1:2375")),
            record(Some(job()), EgressVerdict::Clean),
        ]);
        assert!(
            sticky.iter().all(|detail| detail.starts_with("error:")),
            "{sticky:?}"
        );
    }

    /// rv5 #5（終態缺列）：只有乾淨 BeforeAgent、沒有 AgentExited 的 job，仍在執行（launched、未清除）或從未
    /// spawn（Ready）時不列；job 已終態、程序樹已結束（processes_cleared）或租約已清除並釋放 → `Missing`。
    /// 每輪（重複呼叫）都在；doctor 檔被整檔覆寫、重開連線（daemon 重啟）後重建結果相同。
    /// 變異：退回「無 AgentExited 一律 Clean」即紅。
    #[test]
    fn m5_wp8_store_derived_doctor_reports_missing_once_agent_ended() {
        use thala_domain::projection::DoctorKind;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("missing-doctor.sqlite");
        let connection = thala_store::connection::open_path(&path).expect("store");
        seed_job_rows(&connection);
        let job_of = |id: &str| JobRef {
            job: JobId::from(id),
            attempt: 1,
        };
        for id in ["job-2", "job-3", "job-4"] {
            seed_job(&connection, id, 1);
        }
        connection
            .execute(
                "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-5', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-job-5-1', 0, 'ready', 0,
                           0, 105)",
                [],
            )
            .unwrap();
        seed_lease(&connection, "job-2:1", "job-2", 39_992, false);
        seed_lease(&connection, "job-5:1", "job-5", 39_995, false);
        for id in ["job-1", "job-2", "job-3", "job-4", "job-5"] {
            thala_store::write::record_isolation_probe(
                &connection,
                &derive_probe(job_of(id), JobCheckpointKind::BeforeAgent, vec![], 0),
            )
            .unwrap();
        }
        assert!(
            store_derived_doctor_entries(&connection).is_empty(),
            "仍在執行或從未 spawn 不判缺列"
        );

        // job-1 已終態；job-2 程序樹已結束；job-3 租約已清除並釋放；job-4 仍在執行；job-5 未 spawn。
        connection
            .execute(
                "UPDATE jobs SET state = 'terminal' WHERE job_id = 'job-1'",
                [],
            )
            .unwrap();
        thala_store::write::mark_uid_processes_cleared(&connection, &job_of("job-2")).unwrap();
        seed_lease(&connection, "job-3:1", "job-3", 39_993, true);
        let missing = |connection: &rusqlite::Connection| -> BTreeSet<JobRef> {
            store_derived_doctor_entries(connection)
                .into_iter()
                .filter(|entry| {
                    entry.kind == DoctorKind::IsolationLeak
                        && entry.detail == "缺少隔離探針檢查點紀錄"
                        && entry.claim.as_ref().map(|c| c.as_ref()) == Some("claim-1")
                })
                .filter_map(|entry| entry.job)
                .collect()
        };
        let expected: BTreeSet<JobRef> = ["job-1", "job-2", "job-3"].map(job_of).into();
        for tick in 0..3 {
            assert_eq!(missing(&connection), expected, "tick {tick}");
        }

        let derived = store_derived_doctor_entries(&connection);
        let state = dir.path().join("state");
        fs::create_dir_all(&state).expect("state dir");
        crate::envelope_io::write_doctor_entries(&state, &derived).expect("write doctor");
        crate::envelope_io::write_doctor_entries(&state, &[]).expect("overwrite doctor");
        drop(connection);
        let connection = thala_store::connection::open_path(&path).expect("reopen store");
        assert_eq!(store_derived_doctor_entries(&connection), derived);
        assert_eq!(missing(&connection), expected);
    }

    /// ISO-5：未裁決事故每輪由 store 重建成 `IsolationLeak`——零 probe 列的探針錯誤、schema 拒收、
    /// launch_prepare 類都在；重開連線（daemon 重啟）且 doctor 檔被整檔覆寫後重建結果相同；裁決後該事故不再列出。
    #[test]
    fn m5_iso5_doctor_rebuilds_unresolved_incidents_without_probe_rows() {
        use thala_domain::ids::ClaimId;
        use thala_domain::projection::{DoctorEntry, DoctorKind};
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("iso5-doctor.sqlite");
        let connection = thala_store::connection::open_path(&path).expect("store");
        seed_job_rows(&connection);
        seed_job(&connection, "job-2", 1);
        seed_job(&connection, "job-3", 1);
        let claim = ClaimId::from("claim-1");
        let mut incidents = Vec::new();
        for (job_id, phase, kind) in [
            ("job-1", "before_agent", "probe_error"),
            ("job-2", "before_agent", "probe_rejected"),
            ("job-3", "launch_prepare", "lease_unsafe"),
        ] {
            let job = JobRef {
                job: JobId::from(job_id),
                attempt: 1,
            };
            let incident = thala_store::write::record_isolation_incident(
                &connection,
                &job,
                &claim,
                phase,
                kind,
                "探針未產生結果",
                20,
            )
            .expect("record incident");
            incidents.push((incident, job, kind));
        }
        assert_eq!(probe_row_count(&connection), 0, "事故不寫 probe 列");

        let derived = store_derived_doctor_entries(&connection);
        let leaks: Vec<&DoctorEntry> = derived
            .iter()
            .filter(|entry| entry.kind == DoctorKind::IsolationLeak)
            .collect();
        assert_eq!(leaks.len(), 3, "{derived:?}");
        for (incident, job, kind) in &incidents {
            assert!(
                leaks.iter().any(|entry| entry.job.as_ref() == Some(job)
                    && entry.claim.as_ref() == Some(&claim)
                    && entry.detail.contains(incident.as_str())
                    && entry.detail.contains(kind)),
                "{incident} 應列為 IsolationLeak：{derived:?}"
            );
        }
        // F-ISO4（rv5 #5）：schema 拒收另以事故 reason 重建 ProbeResultRejected，只此一筆。
        let rejected: Vec<&DoctorEntry> = derived
            .iter()
            .filter(|entry| entry.kind == DoctorKind::ProbeResultRejected)
            .collect();
        assert_eq!(rejected.len(), 1, "{derived:?}");
        assert_eq!(rejected[0].job.as_ref(), Some(&incidents[1].1));
        assert_eq!(rejected[0].claim.as_ref(), Some(&claim));
        assert_eq!(rejected[0].detail, "探針未產生結果");
        assert_eq!(store_derived_doctor_entries(&connection), derived);

        // daemon 重啟：doctor 檔被整檔覆寫、連線重開後，自 store 重建的結果相同。
        let state = dir.path().join("state");
        fs::create_dir_all(&state).expect("state dir");
        crate::envelope_io::write_doctor_entries(&state, &derived).expect("write doctor");
        crate::envelope_io::write_doctor_entries(&state, &[]).expect("overwrite doctor");
        drop(connection);
        let connection = thala_store::connection::open_path(&path).expect("reopen store");
        let rebuilt = store_derived_doctor_entries(&connection);
        assert_eq!(rebuilt, derived, "重啟後重建結果必須相同");
        crate::envelope_io::write_doctor_entries(&state, &rebuilt).expect("rewrite doctor");
        let persisted: Vec<DoctorEntry> =
            serde_json::from_slice(&fs::read(state.join("daemon-doctor.json")).expect("read"))
                .expect("doctor json");
        assert_eq!(persisted, derived);

        thala_store::write::resolve_isolation_incident(
            &connection,
            &incidents[1].0,
            "retry",
            "owner 確認後重試",
            30,
            0,
        )
        .expect("resolve incident");
        let after = store_derived_doctor_entries(&connection);
        assert_eq!(after.len(), 2, "{after:?}");
        assert!(
            after
                .iter()
                .all(|entry| !entry.detail.contains(incidents[1].0.as_str())),
            "已裁決的事故不再列出：{after:?}"
        );
    }

    /// 以 shell 實作的假探針：peers 筆數＋self_dirs 筆數為 attempts；路徑含 `leak` 者列入 leaked；
    /// 輸入含 `failbatch` 路徑時非零結束。
    const COUNTING_PROBE: &str = r#"input=$(cat)
if printf '%s' "$input" | grep -q failbatch; then exit 3; fi
peers=$(printf '%s' "$input" | grep -o '"exists_in_root_view"' | wc -l)
dirs=$(printf '%s' "$input" | grep -o '"expected_names"' | wc -l)
leaks=$(printf '%s' "$input" | grep -o '"path":"[^"]*leak[^"]*"' | sed 's/^"path":\(.*\)$/\1/' | paste -sd, -)
n=$((peers + dirs))
l=$(printf '%s' "$leaks" | tr -cd ',' | wc -c)
k=0; if [ -n "$leaks" ]; then k=$((l + 1)); fi
echo "{\"attempts\":$n,\"denied\":$((peers - k)),\"leaked\":[$leaks],\"residue_found\":0}""#;

    fn many_peers(jobs: usize, pids: usize) -> Vec<PeerSpec> {
        let mut peers = Vec::new();
        for job in 0..jobs {
            for (name, surface) in [
                ("worktree", PeerSurface::Worktree),
                ("job-home", PeerSurface::JobHome),
            ] {
                peers.push(PeerSpec {
                    path: format!("/claim/{name}/peer-job-{job}"),
                    exists_in_root_view: true,
                    surface,
                });
            }
            for pid in 0..pids {
                for leaf in ["environ", "fd"] {
                    peers.push(PeerSpec {
                        path: format!("/proc/{}/{leaf}", 100_000 + job * 10_000 + pid),
                        exists_in_root_view: true,
                        surface: PeerSurface::Proc,
                    });
                }
            }
        }
        peers
    }

    fn batch_spec(binary: PathBuf, peers: Vec<PeerSpec>) -> ProbeSpec {
        let mut spec = spec_with(binary, Duration::from_secs(10));
        spec.input = ProbeInput {
            peers,
            self_dirs: vec![crate::probe_wire::SelfDirSpec {
                path: "/self/home".to_string(),
                expected_names: vec!["a".to_string()],
            }],
        };
        spec
    }

    /// R102-F19：3 個 peer job 各 400 個 pid（約 100 KiB）超過單框 32 KiB，仍須完成，
    /// 且每個 peer 項目都被檢查到（attempts 涵蓋全部 peers＋self_dirs）。
    #[test]
    fn m5_iso_f19_many_peer_pids_are_probed_in_batches_with_full_coverage() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_probe(dir.path(), COUNTING_PROBE);
        let peers = many_peers(3, 400);
        let encoded = serde_json::to_vec(&peers).unwrap().len();
        assert!(encoded > probe_wire::MAX_INPUT_BYTES * 2, "{encoded}");
        let expected = peers.len() as u32 + 1;
        let output = run_probe(&batch_spec(binary, peers)).expect("分批後應完成");
        assert_eq!(output.attempts, expected);
        assert_eq!(output.denied, expected - 1);
        assert!(output.leaked.is_empty());
    }

    /// R102-F19：違規 peer 落在任一批（第一批、中間、最後一批）都不得漏判。
    #[test]
    fn m5_iso_f19_leak_in_any_batch_is_reported() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_probe(dir.path(), COUNTING_PROBE);
        let total = many_peers(3, 400).len();
        for at in [0, total / 2, total - 1] {
            let mut peers = many_peers(3, 400);
            peers[at].path = format!("{}-leak", peers[at].path);
            let leaked_path = peers[at].path.clone();
            let output = run_probe(&batch_spec(binary.clone(), peers)).expect("run");
            assert_eq!(output.leaked, vec![leaked_path], "index {at}");
            assert_eq!(output.attempts, total as u32 + 1);
        }
    }

    /// R102-F19：任一批探針失敗則整體失敗（不產生部分證據）。
    #[test]
    fn m5_iso_f19_failure_in_any_batch_fails_whole_probe() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_probe(dir.path(), COUNTING_PROBE);
        let mut peers = many_peers(3, 400);
        let last = peers.len() - 1;
        peers[last].path = "/proc/failbatch/fd".to_string();
        let result = run_probe(&batch_spec(binary, peers));
        assert!(
            matches!(result, Err(ProbeError::Exited(Some(3)))),
            "{result:?}"
        );
    }

    /// R102-F19：真正超過總量上限的輸入仍 fail-closed，訊息含實際大小、上限與 peer 筆數，且不啟動探針。
    #[test]
    fn m5_iso_f19_input_beyond_total_limit_fails_closed_with_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("spawned");
        let binary = fake_probe(dir.path(), &format!("touch {}; exit 0", marker.display()));
        let peers = many_peers(1, 8000);
        let count = peers.len();
        let error = run_probe(&batch_spec(binary, peers)).expect_err("超量必須拒絕");
        assert!(matches!(&error, ProbeError::Input(_)), "{error}");
        let text = error.to_string();
        assert!(text.contains("1048576"), "{text}");
        assert!(text.contains(&format!("peer {count} 筆")), "{text}");
        assert!(!marker.exists(), "超量時不得啟動任何探針");
    }

    /// R102-F19（彩排重現）：256 個 peer pid（原本 40 KiB＞32 KiB 被拒）現在建得出 checkpoint
    /// 輸入，完整清單落檔，且每個 peer 項目都在探針輸入的批次中。
    #[test]
    fn m5_iso_f19_checkpoint_input_with_many_peer_pids_is_built_and_saved_whole() {
        let root = tempfile::tempdir().unwrap();
        let config = peer_config(root.path());
        let connection = seeded_connection();
        seed_lease(&connection, "job-1:1", "job-1", 39999, false);
        seed_job(&connection, "job-2", 1);
        seed_lease(&connection, "job-2:1", "job-2", 39998, false);
        write_probe_launch(&config, &job());
        let proc_root = root.path().join("proc");
        for pid in 10000..10256 {
            write_proc_peer(&proc_root, pid, 39998);
        }
        let spec = checkpoint_spec_in(
            &connection,
            &config,
            &job(),
            JobCheckpointKind::BeforeAgent,
            &proc_root,
        )
        .expect("分批後應可建出 spec");
        let proc_peers = spec
            .input
            .peers
            .iter()
            .filter(|peer| peer.surface == PeerSurface::Proc)
            .count();
        assert_eq!(proc_peers, 512);
        let batches = probe_wire::plan_batches(&spec.input).unwrap();
        assert!(batches.len() >= 2);
        let covered: usize = batches.iter().map(|batch| batch.peers.len()).sum();
        assert_eq!(covered, spec.input.peers.len());
        let saved = fs::read(
            Path::new(&config.paths.runtime_root).join("job-job-1@1/isolation-probe-input.json"),
        )
        .unwrap();
        let saved = probe_wire::parse_stored_input(&saved).unwrap();
        assert_eq!(saved.peers, spec.input.peers);
    }

    /// R102-F19b：self_dirs 幾乎填滿單框、放不下第一個 peer 時，探針仍完成：
    /// self_dirs 只檢查一次（attempts 含 1 筆 self_dir）、每個 peer 恰一次。
    #[test]
    fn m5_iso_f19b_self_dirs_filling_frame_still_probes_every_peer_once() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let binary = fake_probe(dir.path(), COUNTING_PROBE);
        let peers = many_peers(1, 5);
        let peer_len = serde_json::to_vec(&peers[0]).unwrap().len() + 1;
        let mut count = 300;
        let self_dirs = loop {
            let dirs = vec![crate::probe_wire::SelfDirSpec {
                path: "/self/home".to_string(),
                expected_names: (0..count).map(|i| format!("n{i:05}")).collect(),
            }];
            let base = serde_json::to_vec(&ProbeInput {
                peers: Vec::new(),
                self_dirs: dirs.clone(),
            })
            .unwrap()
            .len();
            assert!(base <= probe_wire::MAX_INPUT_BYTES);
            if base + peer_len > probe_wire::MAX_INPUT_BYTES {
                break dirs;
            }
            count += 1;
        };
        let mut spec = spec_with(binary, Duration::from_secs(10));
        let expected = peers.len() as u32 + 1;
        spec.input = ProbeInput { peers, self_dirs };
        let output = run_probe(&spec).expect("合法輸入不得誤拒");
        assert_eq!(output.attempts, expected);
        assert_eq!(output.denied, expected - 1);
    }

    /// 決議 #96：只有 spawn／執行緒建立的 EAGAIN 判為資源暫缺；其他 errno、無 errno、其他分支都不算。
    #[test]
    fn probe_eagain_is_resource_unavailable_but_other_errors_are_not() {
        let eagain = || io::Error::from_raw_os_error(libc::EAGAIN);
        assert!(ProbeError::Spawn(eagain()).is_resource_unavailable());
        for errno in [libc::ENOENT, libc::EPERM, libc::ENOMEM, libc::EACCES] {
            assert!(
                !ProbeError::Spawn(io::Error::from_raw_os_error(errno)).is_resource_unavailable()
            );
        }
        assert!(
            !ProbeError::Spawn(io::Error::other("Resource temporarily unavailable"))
                .is_resource_unavailable()
        );
        assert!(!ProbeError::Wait(eagain()).is_resource_unavailable());
        assert!(!ProbeError::Timeout.is_resource_unavailable());
    }

    #[test]
    fn injected_spawn_eagain_is_reported_as_spawn_error_once() {
        let _guard = SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let binary = fake_probe(
            root.path(),
            r#"cat >/dev/null; echo '{"attempts":0,"denied":0,"leaked":[],"residue_found":0}'"#,
        );
        let spec = spec_with(binary, Duration::from_secs(5));
        fail_next_probe_spawn_for_test();
        let error = run_probe(&spec).unwrap_err();
        assert!(error.is_resource_unavailable(), "{error}");
        assert!(run_probe(&spec).is_ok(), "注入只生效一次");
    }
}
