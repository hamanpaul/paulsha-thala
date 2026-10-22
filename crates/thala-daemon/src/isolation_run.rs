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
//!   [`ProbeError::Rejected`]，**不寫** `isolation_probes`，由呼叫者記 doctor `ProbeResultRejected`。
//! - daemon 完全不讀 job 可寫目錄上的任何檔案（F-ISO9）。

use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use thala_domain::intervention::JobCheckpointKind;
use thala_domain::job::JobRef;
use thala_domain::trial::IsolationProbeRecord;

use crate::probe_wire::{self, ProbeInput, ProbeOutput, MAX_WIRE_BYTES};

/// 探針的固定安裝路徑（`docker/Dockerfile` 的 `/opt/thala/bin`，§13.5 第 16 列）。
pub(crate) const PROBE_BINARY: &str = "/opt/thala/bin/thala-isolation-probe";

/// 單次探針的整體逾時（規格 §9.1 第 2 點）。
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 一次探針執行的參數。`binary`、`drop_privileges`、`timeout` 可由測試注入；
/// 正式路徑只用 [`ProbeSpec::for_lease`]。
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
    /// 正式路徑：以租約 UID／GID 降權執行固定路徑的探針，逾時 2 秒。
    pub(crate) fn for_lease(uid: u32, gid: u32, input: ProbeInput) -> Self {
        Self {
            binary: PathBuf::from(PROBE_BINARY),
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
    /// 無法啟動（binary 不存在、降權失敗等）。
    Spawn(std::io::Error),
    /// 超過整體逾時；探針已被殺。
    Timeout,
    /// 輸出不合 schema：超過 64 KiB、非 JSON、多行、未知欄位、計數不一致等。
    Rejected(String),
    /// 探針以非零狀態結束（fail-closed，不採用其 stdout）。
    Exited(Option<i32>),
    /// 輸入無法編碼（不送出）。
    Input(String),
    /// 寫入 `isolation_probes` 失敗。
    Store(thala_store::connection::StoreError),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "探針無法啟動：{e}"),
            Self::Timeout => write!(f, "探針逾時（{}ms）", PROBE_TIMEOUT.as_millis()),
            Self::Rejected(detail) => write!(f, "探針輸出被拒收：{detail}"),
            Self::Exited(code) => write!(f, "探針非零結束：{code:?}"),
            Self::Input(detail) => write!(f, "探針輸入無法編碼：{detail}"),
            Self::Store(e) => write!(f, "探針結果寫入失敗：{e}"),
        }
    }
}

/// 執行一次探針並回傳嚴格解析後的輸出（不寫 DB）。
///
/// 結果只來自 stdout pipe；daemon 不開啟、不讀取任何 job 可寫路徑（F-ISO9）。
pub(crate) fn run_probe(spec: &ProbeSpec) -> Result<ProbeOutput, ProbeError> {
    let input =
        probe_wire::encode_input(&spec.input).map_err(|e| ProbeError::Input(e.to_string()))?;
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
    let mut child = command.spawn().map_err(ProbeError::Spawn)?;
    let deadline = Instant::now() + spec.timeout;

    // 寫入在獨立執行緒進行：探針可能不讀 stdin 就結束；寫入失敗不影響判定（由輸出與退出碼決定）。
    if let Some(mut stdin) = child.stdin.take() {
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let Some(stdout) = child.stdout.take() else {
        kill_probe(&mut child);
        return Err(ProbeError::Rejected("stdout 未接上 pipe".to_string()));
    };
    // 讀取上限 64 KiB＋1：多讀一個位元組即可判定超長，不必等探針把輸出讀完。
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout
            .take(MAX_WIRE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(read);
    });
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
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(e) => return Err(ProbeError::Spawn(e)),
        }
        if Instant::now() >= deadline {
            return Err(ProbeError::Timeout);
        }
        thread::sleep(Duration::from_millis(5));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Mutex;
    use thala_domain::ids::JobId;

    /// 寫出可執行的假探針；與其他測試的 fork 競爭以 `SCRIPT_LOCK` 序列化，避免 ETXTBSY。
    static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

    const GOOD_OUTPUT: &str = r#"{"attempts":2,"denied":2,"leaked":[],"residue_found":0}"#;

    fn fake_probe(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-probe");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake probe");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        path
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

    /// 以 store 的真 schema 建一個 job 列（`isolation_probes` 的外鍵需要）；不碰真實 HOME。
    fn seeded_connection() -> rusqlite::Connection {
        let connection = thala_store::connection::open_in_memory().expect("store");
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
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'launched', 1, 0,
                           3);",
            )
            .expect("seed job");
        connection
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
}
