use std::collections::BTreeMap;
#[cfg(unix)]
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use thala_domain::judgment::{JudgmentPoint, JudgmentReply};
use thala_domain::judgment_provider::JudgmentProviderKind;
use thala_domain::judgment_provider::{
    normalize_provider_reply, strict_endpoint_check, JudgmentCallOutcomeKind,
    JudgmentEndpointRefusalReason, JudgmentModelRef, JudgmentOutboundRecord,
    JudgmentPayloadRefusalReason, JudgmentProviderRecord, JEV_ENDPOINT_HOST, JEV_ENDPOINT_PATHS,
};

#[cfg(unix)]
use super::key::JudgmentApiKey;
use super::JudgmentProviderPort;
use crate::config::DaemonConfig;
use thala_domain::ids::Seq;

const QUESTION_REVISION: &str = "m5-q-1";
const MAX_OUTBOUND_BYTES: usize = 8 * 1024;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const JUDGMENT_BODY_DIR: &str = "/run/thala/judgment";
const JUDGMENT_KEY_RELATIVE_PATH: &str = "jev/key";
const JUDGMENT_CURL_PATH: &str = "curl";
const JUDGMENT_CHILD_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
#[cfg(feature = "test-support")]
const DEFAULT_JUDGMENT_PROXY_PORT: u16 = 39_443;

/// body 目錄位於 credential cache 的同層（正式環境＝`/run/thala/judgment`）；與金鑰物化同一個 runtime 根。
pub(crate) fn body_dir_for(config: &DaemonConfig) -> PathBuf {
    Path::new(&config.paths.credential_cache_dir)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || PathBuf::from(JUDGMENT_BODY_DIR),
            |parent| parent.join("judgment"),
        )
}

/// 金鑰物化後的路徑：`credential_cache_dir` 之下（預設＝`/run/thala/cred/jev/key`）。
pub(crate) fn key_path_for(config: &DaemonConfig) -> PathBuf {
    Path::new(&config.paths.credential_cache_dir).join(JUDGMENT_KEY_RELATIVE_PATH)
}

/// 由 root daemon 建立並驗證 body 目錄：真目錄（不跟隨符號連結）、擁有者＝daemon 有效 UID、
/// mode 0711（judgment UID 只可穿越讀取自己被 chown 的 body 檔，不可列舉、不可寫）。
pub(crate) fn ensure_body_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "body directory is not a real directory",
            ));
        }
        if metadata.uid() != crate::platform::unix::current_uid_gid().0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "body directory has unexpected owner",
            ));
        }
        if metadata.permissions().mode() & 0o777 != 0o711 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o711))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 每次呼叫前的唯讀檢查：目錄不存在、非真目錄或權限不符 → false（worker 延後，不連網）。
pub(crate) fn body_dir_ok(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        std::fs::symlink_metadata(path).is_ok_and(|metadata| {
            metadata.file_type().is_dir()
                && metadata.uid() == crate::platform::unix::current_uid_gid().0
                && metadata.permissions().mode() & 0o777 == 0o711
        })
    }
    #[cfg(not(unix))]
    {
        path.is_dir()
    }
}

/// JEV transport. Production paths and credentials are fixed by `new`; tests
/// may inject only a fake executable, private temporary paths, and TLS flags.
pub struct JevJudgmentPort {
    record: JudgmentProviderRecord,
    proxy_port: u16,
    uid: Option<(u32, u32)>,
    body_dir: PathBuf,
    key_path: PathBuf,
    curl_path: PathBuf,
    extra_args: Vec<String>,
}

impl JevJudgmentPort {
    pub(crate) fn new(record: JudgmentProviderRecord, config: &DaemonConfig) -> Self {
        Self {
            record,
            proxy_port: config.judgment_proxy_port,
            // 無法決定（Local＋root 缺欄位）時 runtime 啟動代理前就已明確失敗，不會走到這個 port。
            uid: config.judgment_uids().ok().map(|uids| uids.judgment),
            body_dir: body_dir_for(config),
            key_path: key_path_for(config),
            curl_path: PathBuf::from(JUDGMENT_CURL_PATH),
            extra_args: Vec::new(),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn for_test(
        record: JudgmentProviderRecord,
        curl_path: impl Into<PathBuf>,
        body_dir: impl Into<PathBuf>,
        key_path: impl Into<PathBuf>,
        extra_args: Vec<String>,
        run_as: Option<(u32, u32)>,
    ) -> Self {
        Self {
            record,
            proxy_port: DEFAULT_JUDGMENT_PROXY_PORT,
            uid: run_as,
            body_dir: body_dir.into(),
            key_path: key_path.into(),
            curl_path: curl_path.into(),
            extra_args,
        }
    }
}

impl JudgmentProviderPort for JevJudgmentPort {
    fn provider_id(&self) -> &str {
        &self.record.provider_id
    }

    fn kind(&self) -> JudgmentProviderKind {
        self.record.kind
    }

    fn supports(&self, point: JudgmentPoint) -> bool {
        self.record.points.contains(&point)
    }

    fn declared_qualification(
        &self,
        point: JudgmentPoint,
    ) -> Option<thala_domain::judgment::QualificationKey> {
        self.supports(point)
            .then(|| self.record.qualification.clone())
    }

    fn ask(
        &self,
        shadow: &str,
        #[cfg(unix)] body: &JudgmentOutboundRecord,
        #[cfg(not(unix))] _body: &JudgmentOutboundRecord,
        attempt: u32,
        #[cfg(unix)] deadline_ms: u32,
        #[cfg(not(unix))] _deadline_ms: u32,
    ) -> (
        JudgmentReply,
        thala_domain::judgment_provider::JudgmentProviderCallRecord,
    ) {
        #[cfg(unix)]
        {
            self.ask_unix(shadow, body, attempt, deadline_ms)
        }
        #[cfg(not(unix))]
        {
            let started = unix_millis();
            let call = self.call_record(
                shadow,
                attempt,
                CallFields {
                    outcome: JudgmentCallOutcomeKind::TransportError,
                    started_unix_ms: started,
                    finished_unix_ms: unix_millis(),
                    http_status: None,
                    local_addr: None,
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                },
            );
            (JudgmentReply::Unavailable, call)
        }
    }
}

struct CallFields {
    outcome: JudgmentCallOutcomeKind,
    started_unix_ms: u64,
    finished_unix_ms: u64,
    http_status: Option<u16>,
    local_addr: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    model: Option<String>,
}

impl JevJudgmentPort {
    #[cfg(unix)]
    fn ask_unix(
        &self,
        shadow: &str,
        body: &JudgmentOutboundRecord,
        attempt: u32,
        deadline_ms: u32,
    ) -> (
        JudgmentReply,
        thala_domain::judgment_provider::JudgmentProviderCallRecord,
    ) {
        use std::fs::OpenOptions;
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::process::{Command, Stdio};

        let started = unix_millis();
        let unavailable = |outcome, http_status, local_addr, input, output, model| {
            let call = self.call_record(
                shadow,
                attempt,
                CallFields {
                    outcome,
                    started_unix_ms: started,
                    finished_unix_ms: unix_millis(),
                    http_status,
                    local_addr,
                    input_tokens: input,
                    output_tokens: output,
                    model,
                },
            );
            (JudgmentReply::Unavailable, call)
        };

        let key = match std::fs::read(&self.key_path)
            .ok()
            .and_then(|bytes| JudgmentApiKey::parse(&bytes))
        {
            Some(key) => key,
            None => {
                return unavailable(
                    JudgmentCallOutcomeKind::Unavailable,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            }
        };
        let Ok(endpoint) = endpoint_url(&self.record) else {
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        };
        let Ok(request_body) = request_body(&self.record, body) else {
            return unavailable(
                JudgmentCallOutcomeKind::PayloadRefused,
                None,
                None,
                None,
                None,
                None,
            );
        };
        if !safe_shadow_id(shadow) {
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        }

        let body_path = self.body_dir.join(format!("{shadow}-{attempt}.json"));
        let mut body_file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&body_path)
        {
            Ok(file) => file,
            Err(_) => {
                return unavailable(
                    JudgmentCallOutcomeKind::TransportError,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            }
        };
        let _body_cleanup = RemoveFile(body_path.clone());
        if let Some((uid, gid)) = self.uid {
            if std::os::unix::fs::chown(&body_path, Some(uid), Some(gid)).is_err() {
                return unavailable(
                    JudgmentCallOutcomeKind::TransportError,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
            }
        }
        let mut permissions = match body_file.metadata() {
            Ok(metadata) => metadata.permissions(),
            Err(_) => {
                return unavailable(
                    JudgmentCallOutcomeKind::TransportError,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            }
        };
        permissions.set_mode(0o600);
        if body_file.set_permissions(permissions).is_err()
            || body_file.write_all(&request_body).is_err()
        {
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        }
        drop(body_file);

        let mut command = Command::new(&self.curl_path);
        command
            .args(curl_argv_with_extra(
                self.proxy_port,
                self.record.timeout_ms,
                self.record.connect_timeout_ms,
                &body_path.to_string_lossy(),
                &endpoint,
                &self.extra_args,
            ))
            .env_clear()
            .env("PATH", JUDGMENT_CHILD_PATH)
            .env("LANG", "C")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some((uid, gid)) = self.uid {
            crate::platform::unix::apply_container_job_credentials(&mut command, uid, gid);
        }
        crate::platform::unix::install_session_leader(&mut command);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(_) => {
                return unavailable(
                    JudgmentCallOutcomeKind::TransportError,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            }
        };
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        };
        if key.write_curl_header(&mut stdin).is_err() {
            let _ = kill_process_group(child.id());
            let _ = child.wait();
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        }
        drop(stdin);

        let Some(stdout) = child.stdout.take() else {
            let _ = kill_process_group(child.id());
            let _ = child.wait();
            return unavailable(
                JudgmentCallOutcomeKind::TransportError,
                None,
                None,
                None,
                None,
                None,
            );
        };
        let output_reader = std::thread::spawn(move || read_bounded(stdout));
        // Reserve the final 100 ms of the timeout_ms + 2 s allowance for
        // terminating and reaping the isolated curl process group.
        let timeout = Duration::from_millis(u64::from(deadline_ms.max(1)) + 1_900);
        let wait = crate::platform::child_exit_waiter(&child);
        let deadline = Instant::now() + timeout;
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(Ok(status)),
                Ok(None) if Instant::now() < deadline => wait(Duration::from_millis(10)),
                Ok(None) => {
                    timed_out = true;
                    let _ = kill_process_group(child.id());
                    let _ = child.wait();
                    break None;
                }
                Err(_) => {
                    let _ = kill_process_group(child.id());
                    break Some(child.wait());
                }
            }
        };
        let output = output_reader.join().unwrap_or_default();
        let Some(status) = status else {
            return unavailable(
                JudgmentCallOutcomeKind::Timeout,
                None,
                None,
                None,
                None,
                None,
            );
        };
        let Ok(status) = status else {
            let outcome = if timed_out {
                JudgmentCallOutcomeKind::Timeout
            } else {
                JudgmentCallOutcomeKind::TransportError
            };
            return unavailable(outcome, None, None, None, None, None);
        };
        let (body_bytes, write_out) = split_write_out(&output);
        let (outcome, reply, http_status, local_addr, input_tokens, output_tokens, reply_model) =
            classify(
                status.code().unwrap_or(1),
                write_out,
                body_bytes,
                false,
                body_point(body),
                &self.record,
            );
        let call = self.call_record(
            shadow,
            attempt,
            CallFields {
                outcome,
                started_unix_ms: started,
                finished_unix_ms: unix_millis(),
                http_status,
                local_addr,
                input_tokens,
                output_tokens,
                model: reply_model,
            },
        );
        (reply, call)
    }

    fn call_record(
        &self,
        shadow: &str,
        attempt: u32,
        fields: CallFields,
    ) -> thala_domain::judgment_provider::JudgmentProviderCallRecord {
        thala_domain::judgment_provider::JudgmentProviderCallRecord {
            call_id: format!("jpc-{attempt}"),
            provider_id: self.record.provider_id.clone(),
            kind: self.record.kind,
            shadow: shadow.to_owned(),
            attempt,
            outcome: fields.outcome,
            http_status: fields.http_status,
            started_unix_ms: fields.started_unix_ms,
            finished_unix_ms: fields.finished_unix_ms,
            local_addr: fields.local_addr,
            proxy_event: None,
            endpoint_host: JEV_ENDPOINT_HOST.to_owned(),
            model: fields.model.unwrap_or_else(|| self.record.model.clone()),
            input_tokens: fields.input_tokens,
            output_tokens: fields.output_tokens,
            cost_micros: 0,
            cost_estimated: false,
            deferral: None,
            recorded_seq: Seq(0),
        }
    }
}

#[cfg(unix)]
fn body_point(body: &JudgmentOutboundRecord) -> JudgmentPoint {
    match body {
        JudgmentOutboundRecord::AgentModelSelection { .. } => JudgmentPoint::AgentModelSelection,
        JudgmentOutboundRecord::SizingAndUsageForecast { .. } => {
            JudgmentPoint::SizingAndUsageForecast
        }
        JudgmentOutboundRecord::CostControlOptionEvaluation { .. } => {
            JudgmentPoint::CostControlOptionEvaluation
        }
        JudgmentOutboundRecord::ModelCapabilityEvidence { .. } => {
            JudgmentPoint::ModelCapabilityEvidence
        }
    }
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

fn safe_shadow_id(shadow: &str) -> bool {
    !shadow.is_empty()
        && shadow
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(unix)]
struct RemoveFile(PathBuf);

#[cfg(unix)]
impl Drop for RemoveFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn read_bounded(mut reader: impl std::io::Read) -> Vec<u8> {
    let prefix_limit = MAX_REPLY_BYTES + 1;
    let suffix_limit = 2_048;
    // 多留一個位元組供超限判斷，尾端保留 curl 的連線與回應狀態。
    let mut prefix = Vec::with_capacity(prefix_limit + suffix_limit);
    let mut suffix = VecDeque::<u8>::new();
    let mut chunk = [0_u8; 8 * 1024];
    while let Ok(read) = reader.read(&mut chunk) {
        if read == 0 {
            break;
        }
        let (head, rest) = chunk[..read].split_at(read.min(prefix_limit - prefix.len()));
        prefix.extend_from_slice(head);
        if !rest.is_empty() {
            let tail = &rest[rest.len().saturating_sub(suffix_limit)..];
            suffix.drain(..(suffix.len() + tail.len()).saturating_sub(suffix_limit));
            suffix.extend(tail);
        }
    }
    prefix.extend(suffix);
    prefix
}

#[cfg(unix)]
fn split_write_out(output: &[u8]) -> (&[u8], &str) {
    let Some(separator) = output.iter().rposition(|byte| *byte == b'\n') else {
        return (&[], "");
    };
    (
        &output[..separator],
        std::str::from_utf8(&output[separator + 1..]).unwrap_or(""),
    )
}

#[cfg(unix)]
fn curl_argv_with_extra(
    proxy_port: u16,
    timeout_ms: u32,
    connect_timeout_ms: u32,
    body_path: &str,
    url: &str,
    extra_args: &[String],
) -> Vec<String> {
    // Deliberate direct-connect fault injection is available only through the
    // test-support constructor; production argv always keeps the CONNECT proxy.
    #[cfg(feature = "test-support")]
    let omit_proxy = extra_args.iter().any(|arg| arg == "omit_proxy");
    #[cfg(not(feature = "test-support"))]
    let omit_proxy = false;
    let mut argv = curl_argv(proxy_port, timeout_ms, connect_timeout_ms, body_path, url);
    if omit_proxy {
        argv.drain(1..4);
    }
    let mut safe_args = Vec::new();
    let mut index = 0;
    while index < extra_args.len() {
        match extra_args[index].as_str() {
            "omit_proxy" => index += 1,
            flag @ ("--cacert" | "--resolve") if index + 1 < extra_args.len() => {
                let value = &extra_args[index + 1];
                if !value.is_empty()
                    && !value.starts_with('-')
                    && !value
                        .bytes()
                        .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
                {
                    safe_args.push(flag.to_owned());
                    safe_args.push(value.clone());
                }
                index += 2;
            }
            _ => index += 1,
        }
    }
    let insertion = argv
        .iter()
        .position(|arg| arg == "--data-binary")
        .unwrap_or(argv.len());
    argv.splice(insertion..insertion, safe_args);
    argv
}

#[cfg(unix)]
fn kill_process_group(process_id: u32) -> std::io::Result<()> {
    crate::platform::unix::kill_process_group(process_id)
}

fn parse_write_out(s: &str) -> (Option<String>, Option<u16>, Option<u16>) {
    let mut fields = s.split_ascii_whitespace();
    let local_addr = fields.next().and_then(|field| {
        let (ip, port) = field.rsplit_once(':')?;
        let ip = ip.parse::<std::net::IpAddr>().ok()?;
        let port = port.parse::<u16>().ok()?;
        (port > 0).then(|| format!("{ip}:{port}"))
    });
    let http_connect = fields.next().and_then(parse_http_code);
    let http_code = fields.next().and_then(parse_http_code);
    if fields.next().is_some() {
        return (None, None, None);
    }
    (local_addr, http_connect, http_code)
}

fn parse_http_code(value: &str) -> Option<u16> {
    value
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
}

fn valid_probabilities(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    let probabilities = value.as_object()?;
    probabilities
        .values()
        .all(|value| {
            value
                .as_f64()
                .is_some_and(|probability| (0.0..=1.0).contains(&probability))
        })
        .then_some(probabilities)
}

type ClassifiedReply = (
    JudgmentCallOutcomeKind,
    JudgmentReply,
    Option<u16>,
    Option<String>,
    Option<u64>,
    Option<u64>,
    Option<String>,
);

/// curl 的 CURLE_OPERATION_TIMEDOUT 退出碼。
const CURL_EXIT_OPERATION_TIMEDOUT: i32 = 28;

fn classify(
    exit_code: i32,
    write_out: &str,
    body_bytes: &[u8],
    timed_out: bool,
    point: JudgmentPoint,
    record: &JudgmentProviderRecord,
) -> ClassifiedReply {
    let (local_addr, http_connect, http_status) = parse_write_out(write_out);
    let failure = |outcome| {
        (
            outcome,
            JudgmentReply::Unavailable,
            http_status,
            local_addr.clone(),
            None,
            None,
            None,
        )
    };

    if timed_out {
        return failure(JudgmentCallOutcomeKind::Timeout);
    }
    if http_connect == Some(403) {
        return failure(JudgmentCallOutcomeKind::ProxyRefused);
    }
    // curl 自行逾時（--max-time／--connect-timeout）以 28 退出（§10.5(4)）。
    if exit_code == CURL_EXIT_OPERATION_TIMEDOUT {
        return failure(JudgmentCallOutcomeKind::Timeout);
    }
    let Some(status) = http_status.filter(|_| exit_code == 0) else {
        return failure(JudgmentCallOutcomeKind::TransportError);
    };
    if matches!(status, 429 | 529) {
        return failure(JudgmentCallOutcomeKind::RateLimited);
    }
    if (300..400).contains(&status) {
        return failure(JudgmentCallOutcomeKind::TransportError);
    }
    if !(200..300).contains(&status) {
        return failure(JudgmentCallOutcomeKind::HttpError);
    }

    let malformed = || failure(JudgmentCallOutcomeKind::MalformedReply);
    if body_bytes.len() > MAX_REPLY_BYTES {
        return malformed();
    }
    let Ok(root) = serde_json::from_slice::<Value>(body_bytes) else {
        return malformed();
    };
    let Some(root) = root.as_object() else {
        return malformed();
    };
    let Some(answers) = root.get("answers").and_then(Value::as_object) else {
        return malformed();
    };
    let question_types = match point {
        JudgmentPoint::AgentModelSelection => {
            &[("pick", "choice"), ("usage_over_budget", "noul")][..]
        }
        JudgmentPoint::SizingAndUsageForecast => {
            &[("size", "score"), ("usage_over_budget", "noul")][..]
        }
        JudgmentPoint::CostControlOptionEvaluation => &[("pick", "choice")][..],
        JudgmentPoint::ModelCapabilityEvidence => {
            &[("first_review_pass", "noul"), ("quality_level", "score")][..]
        }
        _ => return malformed(),
    };
    if answers.len() != question_types.len() {
        return malformed();
    }
    let mut normalized_answers = serde_json::Map::new();
    for (name, answer_kind) in question_types {
        let Some(answer) = answers.get(*name).and_then(Value::as_object) else {
            return malformed();
        };
        if answer.get("type").and_then(Value::as_str) != Some(*answer_kind) {
            return malformed();
        }
        let converted = match *answer_kind {
            "choice" => {
                let confidence = answer.get("confidence").and_then(Value::as_f64);
                let probabilities = answer.get("probabilities").and_then(valid_probabilities);
                match (
                    answer.get("choice").and_then(Value::as_str),
                    confidence.filter(|value| (0.0..=1.0).contains(value)),
                    probabilities,
                ) {
                    (Some(choice), Some(_), Some(_)) if !choice.is_empty() => Some(json!(choice)),
                    _ => None,
                }
            }
            "noul" => answer
                .get("noul")
                .and_then(Value::as_f64)
                .filter(|value| (0.0..=1.0).contains(value))
                .map(|value| json!(value >= 0.5)),
            "score" => {
                let confidence = answer.get("confidence").and_then(Value::as_f64);
                let valid_confidence = confidence.is_some_and(|value| (0.0..=1.0).contains(&value));
                let valid_score = answer.get("score").and_then(Value::as_f64).is_some();
                let valid_legend = answer.get("legend").and_then(Value::as_object).is_some();
                if !(valid_confidence && valid_score && valid_legend) {
                    None
                } else {
                    answer
                        .get("probabilities")
                        .and_then(valid_probabilities)
                        .and_then(|probabilities| {
                            probabilities
                                .iter()
                                .filter_map(|(key, value)| {
                                    Some((key.parse::<u64>().ok()?, value.as_f64()?))
                                })
                                .max_by(|left, right| left.1.total_cmp(&right.1))
                                .map(|(level, _)| json!(level))
                        })
                }
            }
            _ => None,
        };
        let Some(converted) = converted else {
            return malformed();
        };
        normalized_answers.insert((*name).to_owned(), converted);
    }
    let Ok(value) = serde_json::to_value(normalized_answers) else {
        return malformed();
    };
    let reply = JudgmentReply::Answer {
        value,
        qualification: record.qualification.clone(),
    };
    let Ok(normalized_body) = serde_json::to_vec(&reply) else {
        return malformed();
    };
    let (outcome, reply) = normalize_provider_reply(point, &record.qualification, &normalized_body);
    if outcome != JudgmentCallOutcomeKind::Answer {
        return (outcome, reply, http_status, local_addr, None, None, None);
    }
    let token = |name: &str| {
        root.get("usage")
            .and_then(Value::as_object)
            .and_then(|usage| usage.get(name))
            .and_then(Value::as_u64)
    };
    let reply_model = root.get("model").and_then(Value::as_str).map(str::to_owned);
    (
        outcome,
        reply,
        http_status,
        local_addr,
        token("input_tokens"),
        token("output_tokens"),
        reply_model,
    )
}

fn curl_argv(
    proxy_port: u16,
    timeout_ms: u32,
    connect_timeout_ms: u32,
    body_path: &str,
    url: &str,
) -> Vec<String> {
    let timeout_secs = timeout_ms.div_ceil(1_000);
    let connect_timeout_secs = connect_timeout_ms.div_ceil(1_000);
    [
        "-q".to_owned(),
        "--proxy".to_owned(),
        format!("http://127.0.0.1:{proxy_port}"),
        "--proxytunnel".to_owned(),
        "--proto".to_owned(),
        "=https".to_owned(),
        "--proto-redir".to_owned(),
        "=https".to_owned(),
        "--max-redirs".to_owned(),
        "0".to_owned(),
        "--no-progress-meter".to_owned(),
        "--max-time".to_owned(),
        timeout_secs.to_string(),
        "--connect-timeout".to_owned(),
        connect_timeout_secs.to_string(),
        "-K".to_owned(),
        "-".to_owned(),
        "-w".to_owned(),
        "\\n%{local_ip}:%{local_port} %{http_connect} %{http_code}".to_owned(),
        // curl 的 --data-binary 預設送 application/x-www-form-urlencoded；JEV API 只接受 JSON body，
        // 少了這個 header 時每次都被 422 拒絕（2026-11-17 出關審查 C-05：正式環境 40 次全數 422）。
        "-H".to_owned(),
        "Content-Type: application/json".to_owned(),
        "--data-binary".to_owned(),
        format!("@{body_path}"),
        url.to_owned(),
    ]
    .into()
}

fn endpoint_url(record: &JudgmentProviderRecord) -> Result<String, JudgmentEndpointRefusalReason> {
    let url = match &record.endpoint_url {
        Some(url) => url.clone(),
        None => format!(
            "https://{}{}",
            JEV_ENDPOINT_HOST,
            JEV_ENDPOINT_PATHS.first().copied().unwrap_or_default()
        ),
    };
    strict_endpoint_check(record.kind, &url)?;
    Ok(url)
}

fn model_key(model: &JudgmentModelRef) -> Result<String, JudgmentPayloadRefusalReason> {
    let harness = serde_json::to_value(model.harness)
        .map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    let Some(harness) = harness.as_str() else {
        return Err(JudgmentPayloadRefusalReason::PointNotSupported);
    };
    Ok(format!("{harness}:{}", model.model))
}

fn question(kind: &str, instructions: &str, criteria: Option<Value>) -> Value {
    let mut question = serde_json::Map::new();
    question.insert("type".to_owned(), Value::String(kind.to_owned()));
    question.insert(
        "instructions".to_owned(),
        Value::String(instructions.to_owned()),
    );
    if let Some(criteria) = criteria {
        question.insert("criteria".to_owned(), criteria);
    }
    Value::Object(question)
}

fn request_body(
    record: &JudgmentProviderRecord,
    body: &JudgmentOutboundRecord,
) -> Result<Vec<u8>, JudgmentPayloadRefusalReason> {
    if record.question_revision != QUESTION_REVISION {
        return Err(JudgmentPayloadRefusalReason::PointNotSupported);
    }
    let state =
        serde_json::to_value(body).map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    let mut questions = BTreeMap::new();
    match body {
        JudgmentOutboundRecord::AgentModelSelection { eligible, .. } => {
            let mut criteria = BTreeMap::new();
            for model in eligible {
                let key = model_key(model)?;
                criteria.insert(key.clone(), key);
            }
            questions.insert(
                "pick",
                question(
                    "choice",
                    "依 persona 與可選模型，哪一個最適合擔任此角色",
                    Some(json!(criteria)),
                ),
            );
            questions.insert(
                "usage_over_budget",
                question(
                    "noul",
                    "此工作的 token 用量是否會超過所選模型的典型 job",
                    None,
                ),
            );
        }
        JudgmentOutboundRecord::SizingAndUsageForecast { .. } => {
            questions.insert(
                "size",
                question(
                    "score",
                    "依 task class、criteria 數量與 touched area 數量，評估工作的規模",
                    Some(json!(["極小", "小", "中", "大", "極大"])),
                ),
            );
            questions.insert(
                "usage_over_budget",
                question(
                    "noul",
                    "此工作的 token 用量是否會超過所選模型的典型 job",
                    None,
                ),
            );
        }
        JudgmentOutboundRecord::CostControlOptionEvaluation { options } => {
            let mut criteria = BTreeMap::new();
            for (index, (model, cost_micros)) in options.iter().enumerate() {
                let key = format!("opt{index}");
                criteria.insert(
                    key,
                    format!("{}，估算成本 {cost_micros} micros", model_key(model)?),
                );
            }
            questions.insert(
                "pick",
                question(
                    "choice",
                    "在品質足夠前提下，哪一個選項成本最合理",
                    Some(json!(criteria)),
                ),
            );
        }
        JudgmentOutboundRecord::ModelCapabilityEvidence { .. } => {
            questions.insert(
                "first_review_pass",
                question("noul", "此 builder 的產出是否會在第一次 review 通過", None),
            );
            questions.insert(
                "quality_level",
                question(
                    "score",
                    "依 quality 四項評分，評估整體品質水準",
                    Some(json!(["極低", "偏低", "中等", "偏高", "極高"])),
                ),
            );
        }
    }
    let request = json!({
        "model": record.model,
        "state": state,
        "questions": questions,
    });
    let bytes = serde_json::to_vec(&request)
        .map_err(|_| JudgmentPayloadRefusalReason::PointNotSupported)?;
    if bytes.len() > MAX_OUTBOUND_BYTES {
        return Err(JudgmentPayloadRefusalReason::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn bounded_reply_keeps_the_first_excess_byte_and_the_last_status_bytes() {
        const PREFIX: usize = super::MAX_REPLY_BYTES + 1;
        const TAIL: usize = 2048;
        struct Chunks<'a>(&'a [u8], usize);
        impl std::io::Read for Chunks<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.1.min(buf.len());
                self.0.read(&mut buf[..n])
            }
        }
        let body: Vec<u8> = (0..3 * PREFIX).map(|i| (i % 251) as u8).collect();
        for len in [
            0,
            PREFIX - 1,
            PREFIX,
            PREFIX + 1,
            PREFIX + TAIL,
            PREFIX + TAIL + 1,
            body.len(),
        ] {
            let input = &body[..len];
            let mut expected = input.to_vec();
            if len > PREFIX + TAIL {
                expected.drain(PREFIX..len - TAIL);
            }
            for size in [1, 17, TAIL - 1, TAIL, TAIL + 1, 8192] {
                let reader = Chunks(input, size);
                assert_eq!(
                    super::read_bounded(reader),
                    expected,
                    "len={len}, size={size}"
                );
            }
        }
    }

    /// 以容器預設 golden 設定為底，供各模組的路徑推導測試改寫 `paths`。
    fn golden_config(overrides: &[(&str, &str)]) -> crate::config::DaemonConfig {
        let mut raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/default-config.golden.json"
        ))
        .expect("golden");
        for (key, value) in overrides {
            raw["paths"][*key] = serde_json::json!(value);
        }
        serde_json::from_value(raw).expect("config")
    }

    #[test]
    fn m6_a2_key_path_follows_credential_cache_dir() {
        let default = golden_config(&[]);
        assert_eq!(
            key_path_for(&default),
            std::path::PathBuf::from("/run/thala/cred/jev/key")
        );
        let custom = golden_config(&[("credential_cache_dir", "/synthetic-root/cache/cred")]);
        assert_eq!(
            key_path_for(&custom),
            std::path::PathBuf::from("/synthetic-root/cache/cred/jev/key")
        );
    }

    use std::collections::BTreeSet;

    use serde_json::{json, Value};
    use thala_domain::agent::HarnessKind;
    use thala_domain::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
    use thala_domain::judgment_provider::{
        JudgmentCallOutcomeKind, JudgmentEndpointRefusalReason, JudgmentModelRef,
        JudgmentOutboundRecord, JudgmentPayloadRefusalReason, JudgmentProviderKind,
        JudgmentProviderRecord,
    };
    use thala_domain::persona::Persona;

    use super::{classify, curl_argv, endpoint_url, key_path_for, parse_write_out, request_body};

    fn record() -> JudgmentProviderRecord {
        JudgmentProviderRecord {
            provider_id: "jev".to_owned(),
            kind: JudgmentProviderKind::Jev,
            endpoint_url: None,
            model: "jev-latest".to_owned(),
            qualification: QualificationKey {
                model_rev: "m1".to_owned(),
                criteria_rev: "c1".to_owned(),
                schema_rev: "s1".to_owned(),
                domain: "test".to_owned(),
                dataset_rev: "d1".to_owned(),
            },
            question_revision: "m5-q-1".to_owned(),
            credential_file: "jev/key".to_owned(),
            points: BTreeSet::new(),
            timeout_ms: 2_001,
            connect_timeout_ms: 1_001,
            max_attempts: 2,
            max_calls_per_hour: 120,
            monthly_cost_cap_micros: Some(1),
            per_call_upper_bound_micros: 1,
        }
    }

    fn model(harness: HarnessKind, name: &str) -> JudgmentModelRef {
        JudgmentModelRef {
            harness,
            model: name.to_owned(),
        }
    }

    #[test]
    fn m5_wp14_jev_classify_table() {
        let provider = record();
        let point = JudgmentPoint::AgentModelSelection;
        let native_reply = json!({
            "model": "jev-1.14.0",
            "usage": {"input_tokens": 433, "output_tokens": 75},
            "answers": {
                "pick": {"type": "choice", "choice": "codex:gpt-6.1-sol", "confidence": 0.88, "probabilities": {}},
                "usage_over_budget": {"type": "noul", "noul": 0.49}
            }
        });
        let body = serde_json::to_vec(&native_reply).unwrap();

        let (outcome, _, status, addr, input, output, model) =
            classify(7, ":0 000 000", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::TransportError);
        assert_eq!(
            (status, addr, input, output, model),
            (None, None, None, None, None)
        );

        let (outcome, _, status, _, _, _, _) =
            classify(0, "127.0.0.1:43210 403 000", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::ProxyRefused);
        assert_eq!(status, None);

        for status in [429, 529] {
            let output = format!("127.0.0.1:43210 200 {status}");
            let (outcome, _, http_status, _, _, _, _) =
                classify(0, &output, &body, false, point, &provider);
            assert_eq!(outcome, JudgmentCallOutcomeKind::RateLimited);
            assert_eq!(http_status, Some(status));
        }

        let (outcome, _, status, _, _, _, _) =
            classify(0, "127.0.0.1:43210 200 500", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::HttpError);
        assert_eq!(status, Some(500));

        let (outcome, reply, status, addr, input, output, model) =
            classify(0, "127.0.0.1:43210 200 200", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::Answer);
        assert!(matches!(reply, JudgmentReply::Answer { .. }));
        assert_eq!(status, Some(200));
        assert_eq!(addr.as_deref(), Some("127.0.0.1:43210"));
        assert_eq!((input, output), (Some(433), Some(75)));
        assert_eq!(model.as_deref(), Some("jev-1.14.0"));

        let too_large = vec![b' '; 64 * 1024 + 1];
        let (outcome, reply, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &too_large,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);
        assert_eq!(reply, JudgmentReply::Unavailable);

        let missing_usage = json!({
            "model": "jev-1.14.0",
            "answers": native_reply["answers"]
        });
        let missing_usage = serde_json::to_vec(&missing_usage).unwrap();
        let (outcome, _, _, _, input, output, _) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &missing_usage,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::Answer);
        assert_eq!((input, output), (None, None));

        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            b"not-json",
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let missing_answers = br#"{"model":"jev-1.14.0","answers":{},"usage":{}}"#;
        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            missing_answers,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let wrong_title = json!({
            "model": "jev-1.14.0",
            "answers": {"wrong": native_reply["answers"]["pick"]},
            "usage": {"input_tokens": 433, "output_tokens": 75}
        });
        let wrong_title = serde_json::to_vec(&wrong_title).unwrap();
        let (outcome, ..) = classify(
            0,
            "127.0.0.1:43210 200 200",
            &wrong_title,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::MalformedReply);

        let (outcome, ..) = classify(0, "127.0.0.1:43210 200 200", &body, true, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::Timeout);

        let (outcome, ..) = classify(7, "127.0.0.1:43210 200 200", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::TransportError);

        // curl 自行逾時（--max-time／--connect-timeout）以 28 退出 → Timeout；代理拒絕優先。
        let (outcome, ..) = classify(28, ":0 000 000", &body, false, point, &provider);
        assert_eq!(outcome, JudgmentCallOutcomeKind::Timeout);
        let (outcome, ..) = classify(
            28,
            "127.0.0.1:43210 200 000",
            &body,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::Timeout);
        let (outcome, ..) = classify(
            28,
            "127.0.0.1:43210 403 000",
            &body,
            false,
            point,
            &provider,
        );
        assert_eq!(outcome, JudgmentCallOutcomeKind::ProxyRefused);

        assert_eq!(parse_write_out(":0 000 000"), (None, None, None));
    }

    #[test]
    fn m5_wp14_jev_argv_exact_order() {
        let argv = curl_argv(
            39_443,
            2_001,
            1_001,
            "/tmp/body.json",
            "https://api.typesafe.ai/v1/systemone",
        );
        assert_eq!(
            argv,
            [
                "-q",
                "--proxy",
                "http://127.0.0.1:39443",
                "--proxytunnel",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-redirs",
                "0",
                "--no-progress-meter",
                "--max-time",
                "3",
                "--connect-timeout",
                "2",
                "-K",
                "-",
                "-w",
                "\\n%{local_ip}:%{local_port} %{http_connect} %{http_code}",
                "-H",
                "Content-Type: application/json",
                "--data-binary",
                "@/tmp/body.json",
                "https://api.typesafe.ai/v1/systemone",
            ]
        );
        assert_eq!(argv.first().map(String::as_str), Some("-q"));
        // C-05：JSON body 必須明確宣告 Content-Type，緊接在 --data-binary 之前。
        let data = argv.iter().position(|arg| arg == "--data-binary").unwrap();
        assert_eq!(argv[data - 2], "-H");
        assert_eq!(argv[data - 1], "Content-Type: application/json");
        assert_eq!(
            argv.iter().filter(|arg| arg.as_str() == "--proxy").count(),
            1
        );
        assert!(argv.iter().any(|arg| arg == "--proxytunnel"));
        for forbidden in [
            "--noproxy",
            "--preproxy",
            "--socks4",
            "--socks5",
            "--connect-to",
            "--resolve",
            "--unix-socket",
            "--interface",
            "--cacert",
            "--capath",
            "-k",
            "--insecure",
        ] {
            assert!(
                !argv.iter().any(|arg| arg == forbidden),
                "found {forbidden}"
            );
        }
    }

    #[test]
    fn m5_wp14_jev_endpoint_url_default_and_strict() {
        let mut provider = record();
        assert_eq!(
            endpoint_url(&provider).unwrap(),
            "https://api.typesafe.ai/v1/systemone"
        );
        provider.endpoint_url = Some("https://API.typesafe.ai/v1/systemone".to_owned());
        assert_eq!(
            endpoint_url(&provider),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );
    }

    #[test]
    fn m5_wp14_jev_request_body_shape_per_point() {
        let examples = [
            (
                JudgmentOutboundRecord::AgentModelSelection {
                    persona: Persona::Builder,
                    eligible: vec![model(HarnessKind::Codex, "gpt-6.1-sol")],
                },
                vec![("pick", "choice"), ("usage_over_budget", "noul")],
            ),
            (
                JudgmentOutboundRecord::SizingAndUsageForecast {
                    task_class: None,
                    criteria_count: 3,
                    touched_area_count: 2,
                    missing_field_count: 0,
                    agent_models: vec![model(HarnessKind::Claude, "claude-haiku")],
                },
                vec![("size", "score"), ("usage_over_budget", "noul")],
            ),
            (
                JudgmentOutboundRecord::CostControlOptionEvaluation {
                    options: vec![
                        (model(HarnessKind::Codex, "gpt-6.1-sol"), 100),
                        (model(HarnessKind::Claude, "claude-haiku"), 50),
                    ],
                },
                vec![("pick", "choice")],
            ),
            (
                JudgmentOutboundRecord::ModelCapabilityEvidence {
                    builder: model(HarnessKind::Codex, "gpt-6.1-sol"),
                    reviewer: model(HarnessKind::Claude, "claude-haiku"),
                    quality: Some([4, 4, 3, 5]),
                    first_review_pass: true,
                },
                vec![("first_review_pass", "noul"), ("quality_level", "score")],
            ),
        ];

        for (state, expected_questions) in examples {
            let bytes = request_body(&record(), &state).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                request
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                ["model", "questions", "state"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            );
            assert_eq!(request["model"], "jev-latest");
            assert_eq!(request["state"], serde_json::to_value(&state).unwrap());
            let questions = request["questions"].as_object().unwrap();
            assert_eq!(questions.len(), expected_questions.len());
            for (name, kind) in expected_questions {
                assert_eq!(questions[name]["type"], kind);
                assert!(questions[name]["instructions"].is_string());
                match kind {
                    "choice" => assert!(questions[name]["criteria"].is_object()),
                    "score" => assert!(questions[name]["criteria"].is_array()),
                    "noul" => assert!(questions[name].get("criteria").is_none()),
                    _ => unreachable!(),
                }
            }
            match &state {
                JudgmentOutboundRecord::AgentModelSelection { eligible, .. } => {
                    let expected = eligible
                        .iter()
                        .map(|model| {
                            (
                                format!("{}:{}", "codex", model.model),
                                Value::String(format!("{}:{}", "codex", model.model)),
                            )
                        })
                        .collect::<serde_json::Map<_, _>>();
                    assert_eq!(questions["pick"]["criteria"], Value::Object(expected));
                }
                JudgmentOutboundRecord::CostControlOptionEvaluation { options } => {
                    assert_eq!(
                        questions["pick"]["criteria"],
                        json!({
                            "opt0": "codex:gpt-6.1-sol，估算成本 100 micros",
                            "opt1": "claude:claude-haiku，估算成本 50 micros"
                        })
                    );
                    assert_eq!(options.len(), 2);
                }
                JudgmentOutboundRecord::SizingAndUsageForecast { .. }
                | JudgmentOutboundRecord::ModelCapabilityEvidence { .. } => {
                    let score = if questions.get("size").is_some() {
                        &questions["size"]
                    } else {
                        &questions["quality_level"]
                    };
                    assert_eq!(score["criteria"].as_array().unwrap().len(), 5);
                }
            }
        }

        let mut wrong_revision = record();
        wrong_revision.question_revision = "other".to_owned();
        assert_eq!(
            request_body(
                &wrong_revision,
                &JudgmentOutboundRecord::AgentModelSelection {
                    persona: Persona::Builder,
                    eligible: vec![model(HarnessKind::Codex, "gpt-6.1-sol")],
                }
            ),
            Err(JudgmentPayloadRefusalReason::PointNotSupported)
        );

        let large = JudgmentOutboundRecord::AgentModelSelection {
            persona: Persona::Builder,
            eligible: (0..200)
                .map(|index| {
                    model(
                        HarnessKind::Codex,
                        &format!("model-{index}-{}", "x".repeat(50)),
                    )
                })
                .collect(),
        };
        assert_eq!(
            request_body(&record(), &large),
            Err(JudgmentPayloadRefusalReason::TooLarge)
        );
    }
}
