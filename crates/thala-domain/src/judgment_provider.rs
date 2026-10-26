//! M5 判斷提供者（judgment provider）的領域型別與純函式（規格 §4.11a、§10.5、§10.6）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；有 I/O 的 trait `JudgmentProviderPort` 在
//! thala-daemon `judgment_provider/mod.rs`，由 WP14 交付。

use crate::agent::HarnessKind;
use crate::capability::ShadowInputRecord;
use crate::ids::Seq;
use crate::judgment::{JudgmentPoint, JudgmentReply, QualificationKey};
use crate::measurement::PriceRecord;
use crate::persona::Persona;
use crate::workflow::TaskClass;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentProviderKind {
    Jev, // TypeSafe System One（Jev）；M5 唯一實作（m5-owner-14）
}

/// r5：JEV 端點寫死在程式；設定只能更嚴，不能換 host 或 port。
pub const JEV_ENDPOINT_HOST: &str = "api.typesafe.ai";
pub const JEV_ENDPOINT_PORT: u16 = 443;
pub const JEV_ENDPOINT_PATHS: &[&str] = &["/v1/systemone"];

/// daemon 設定 judgment_providers 的一列（不含任何 secret；金鑰只以 credential_file 參照）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProviderRecord {
    pub provider_id: String, // 例 "jev"；shadow_routes 以此引用
    pub kind: JudgmentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>, // r5：None＝"https://api.typesafe.ai/v1/systemone"；Some 必過 strict_endpoint_check
    pub model: String,                   // 容器預設 "jev-latest"
    pub qualification: QualificationKey, // 每次請求宣告的 key；回覆的 key 不同 → MalformedReply
    pub question_revision: String,       // 決策點 → provider 題型的對照版本（SP6 定稿）
    pub credential_file: String,         // 相對憑證來源目錄，容器預設 "jev/key"
    pub points: BTreeSet<JudgmentPoint>, // 此 provider 支援的決策點
    pub timeout_ms: u32,                 // 單次呼叫上限；預設 20_000、上限 60_000
    pub connect_timeout_ms: u32,         // 預設 5_000
    pub max_attempts: u32,               // 每個 shadow 輸入最多「連網」嘗試次數；預設 2、上限 4
    pub max_calls_per_hour: u32,         // 暫定 120（Q-F2）；只計連網嘗試
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_cost_cap_micros: Option<u64>, // owner 填（Q-F2）；None 或 0 → 不註冊＋doctor
    pub per_call_upper_bound_micros: u64, // usage 不可觀測時的單次估價（寧高估）
}

/// r5（finding 16）：嚴格 URL 檢查的拒絕原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentEndpointRefusalReason {
    NotHttps,            // scheme 不是小寫 "https://"
    CharacterNotAllowed, // 非 ASCII、空白、控制字元、`%`、`\`
    UserInfo,            // authority 內含 `@`
    HostNotAllowed,      // host 不逐字等於該 kind 的常數
    PortNotAllowed,      // 有埠且不是 443
    PathNotAllowed,      // 路徑不在 JEV_ENDPOINT_PATHS
    QueryOrFragment,     // 含 `?` 或 `#`
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentCallOutcomeKind {
    Answer,         // 回覆合法且 qualification 與宣告相同
    NotQualified,   // provider 明示未達 qualified
    Unavailable,    // provider 明示不可用
    Timeout,        // 超過 timeout_ms（子程序組被終止）
    TransportError, // 連線、TLS、DNS 失敗，或被 --max-redirs 0 拒絕的轉址
    HttpError,      // 非 2xx（429／529 另列）
    RateLimited,    // 429／529
    MalformedReply, // 不合 schema、超過 64 KiB、缺欄、qualification 不符
    ProxyRefused,   // r5：容器內代理拒絕 CONNECT
    PayloadRefused, // r5：外送 body 不在白名單或送前掃描命中；不連網、attempt＝0
    Expired,        // 輸入超過 shadow_result_deadline_secs 仍未收斂
}

/// r5（finding 22）：不連網的延後原因；不寫 judgment_provider_calls。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentCallDeferralReason {
    Disabled,              // 該決策點無路由或 provider 停用
    ProviderNotRegistered, // 設定列不合（含缺 monthly_cost_cap_micros、URL 不合）
    CredentialMissing,     // 金鑰物化檔不存在或形狀不合
    HourlyCapReached,      // 最近一小時連網嘗試數 ≥ max_calls_per_hour
    MonthlyCapReached,     // 本 UTC 月 cost_micros 合計 ≥ 上限
    RetryBackoff,          // 退避中
    ProxyUnavailable,      // r6（N6）：listener 自檢不符或受監管的代理程序未存活
}

/// 0006 judgment_provider_calls 的一列（append-only；不含金鑰、header、request／response 原文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProviderCallRecord {
    pub call_id: String, // "jpc-<seq>"
    pub provider_id: String,
    pub kind: JudgmentProviderKind,
    pub shadow: String, // judgment_shadow_inputs.shadow_id
    pub attempt: u32,   // r5：連網嘗試 1..=max_attempts；PayloadRefused／Expired 為 0
    pub outcome: JudgmentCallOutcomeKind,
    pub http_status: Option<u16>,
    pub started_unix_ms: u64,
    pub finished_unix_ms: u64,
    pub local_addr: Option<String>, // r5：curl 到代理的 loopback 端位址
    pub proxy_event: Option<String>, // r5：配對到的 judgment_proxy_events.event_id；Answer 必填
    pub endpoint_host: String,      // 必等於 JEV_ENDPOINT_HOST
    pub model: String,
    pub input_tokens: Option<u64>, // 回覆 usage；不可觀測為 None
    pub output_tokens: Option<u64>,
    pub cost_micros: u64,     // r5：worker 以 tokens × 凍結價格表重算
    pub cost_estimated: bool, // true＝以上限估
    pub deferral: Option<JudgmentCallDeferralReason>, // r5：只有 Expired 列帶「最後一次延後原因」
    pub recorded_seq: Seq,    // store 填
}

/// r5（m5-owner-24）：送往外部 provider 的唯一 body 型別；四個決策點各一變體。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "point", rename_all = "snake_case", deny_unknown_fields)]
pub enum JudgmentOutboundRecord {
    AgentModelSelection {
        persona: Persona,
        eligible: Vec<JudgmentModelRef>,
    },
    SizingAndUsageForecast {
        task_class: Option<TaskClass>,
        criteria_count: u32,
        touched_area_count: u32,
        missing_field_count: u8,
        agent_models: Vec<JudgmentModelRef>,
    }, // touched_areas、uncertainty、candidate_context 不送（路徑與自由文字）
    CostControlOptionEvaluation {
        options: Vec<(JudgmentModelRef, u64)>,
    }, // (模型, 以凍結價格表估的成本 micros)
    ModelCapabilityEvidence {
        builder: JudgmentModelRef,
        reviewer: JudgmentModelRef,
        quality: Option<[u8; 4]>,
        first_review_pass: bool,
    }, // quality 四項 1..=5；Missing → None；不送 finding
}

/// r5：外送 body 中的模型識別；model 必須在凍結價格表的模型集合內，且符合 [A-Za-z0-9._:-]{1,64}。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentModelRef {
    pub harness: HarnessKind,
    pub model: String,
}

/// r5（m5-owner-24）：外送拒絕原因（只記在本機呼叫列與 doctor，不外送）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentPayloadRefusalReason {
    PointNotSupported, // 輸入的決策點無對應變體
    ModelNotPriced,    // 模型 id 不在凍結價格表或字元集不合
    SecretScanHit,     // 序列化後的 body 命中 outbound_secret_scan
    TooLarge,          // 序列化後 > 8 KiB
}

/// r5（m5-owner-22）：容器內 CONNECT 代理的拒絕原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentProxyRefusalReason {
    PeerUidNotAllowed { uid: u32 }, // 對端 socket 擁有者不是 judgment UID
    PeerUnresolved,                 // /proc/net/tcp 找不到對端 ESTABLISHED socket（fail-closed）
    MethodNotConnect,               // 不是 CONNECT
    MalformedRequest, // 請求頭 > 4 KiB、2 秒內未完成、非 ASCII、request-target 非 authority-form
    IpLiteral,        // 目標是 IPv4／IPv6 字面值
    HostNotAllowed,   // 目標 host 不逐字等於 JEV_ENDPOINT_HOST
    PortNotAllowed { port: u16 }, // 目標埠不是 443
    ResolvedAddressNotPublic, // 唯一一次解析的結果含任一非公網位址
}

/// r5（m5-owner-22）：0006 judgment_proxy_events 的一列（代理每個連入請求一列，含拒絕；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProxyEventRecord {
    pub event_id: String,                            // "jpx-<seq>"
    pub peer_addr: String,      // 連入端 127.0.0.1:port（＝curl 的 local_addr）
    pub peer_uid: Option<u32>,  // /proc/net/tcp 查得的對端 socket 擁有者；查不到 None
    pub target: Option<String>, // CONNECT 的 authority；請求不合法時 None
    pub refusal: Option<JudgmentProxyRefusalReason>, // None＝放行
    pub upstream_local_addr: Option<String>, // 放行時代理對外 socket 的容器端位址
    pub upstream_remote_addr: Option<String>,
    pub opened_unix_ms: u64,
    pub closed_unix_ms: u64,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub recorded_seq: Seq,
}

/// r5（finding 16）：嚴格 URL 檢查（不經任何寬鬆正規化）。
pub fn strict_endpoint_check(
    kind: JudgmentProviderKind,
    url: &str,
) -> Result<(), JudgmentEndpointRefusalReason> {
    let JudgmentProviderKind::Jev = kind;
    let (host_constant, paths) = (JEV_ENDPOINT_HOST, JEV_ENDPOINT_PATHS);
    if url.chars().any(|ch| {
        !ch.is_ascii()
            || ch.is_ascii_whitespace()
            || ch.is_ascii_control()
            || ch == '%'
            || ch == '\\'
    }) {
        return Err(JudgmentEndpointRefusalReason::CharacterNotAllowed);
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(JudgmentEndpointRefusalReason::NotHttps);
    };
    if rest.contains('?') || rest.contains('#') {
        return Err(JudgmentEndpointRefusalReason::QueryOrFragment);
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err(JudgmentEndpointRefusalReason::UserInfo);
    }
    let (host, port) = if authority.starts_with('[') {
        (authority, None)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if host != host_constant {
        return Err(JudgmentEndpointRefusalReason::HostNotAllowed);
    }
    if port.is_some_and(|port| port != JEV_ENDPOINT_PORT.to_string()) {
        return Err(JudgmentEndpointRefusalReason::PortNotAllowed);
    }
    if !paths.contains(&path) {
        return Err(JudgmentEndpointRefusalReason::PathNotAllowed);
    }
    Ok(())
}

/// r5（m5-owner-22）：代理對一個連入請求的判定（純函式；I/O 在代理程序）。Ok＝(host, 443)。
pub fn judgment_proxy_verdict(
    peer_uid: Option<u32>,
    allowed_uid: u32,
    request_head: &[u8],
) -> Result<(String, u16), JudgmentProxyRefusalReason> {
    const MAX_HEAD_BYTES: usize = 4 * 1024;
    let Some(peer_uid) = peer_uid else {
        return Err(JudgmentProxyRefusalReason::PeerUnresolved);
    };
    if peer_uid != allowed_uid {
        return Err(JudgmentProxyRefusalReason::PeerUidNotAllowed { uid: peer_uid });
    }
    let malformed = Err(JudgmentProxyRefusalReason::MalformedRequest);
    if request_head.len() > MAX_HEAD_BYTES || !request_head.is_ascii() {
        return malformed;
    }
    let Ok(head) = std::str::from_utf8(request_head) else {
        return malformed;
    };
    let request_line = head.split("\r\n").next().unwrap_or_default();
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return malformed;
    };
    if method != "CONNECT" {
        return Err(JudgmentProxyRefusalReason::MethodNotConnect);
    }
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return malformed;
    }
    // authority-form：host:port，不得含路徑、userinfo。
    let Some((host, port)) = target.rsplit_once(':') else {
        return malformed;
    };
    if host.is_empty()
        || target.contains('/')
        || target.contains('@')
        || port.is_empty()
        || !port.bytes().all(|byte| byte.is_ascii_digit())
    {
        return malformed;
    }
    let Ok(port) = port.parse::<u16>() else {
        return malformed;
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if host.starts_with('[') || bare.parse::<std::net::IpAddr>().is_ok() {
        return Err(JudgmentProxyRefusalReason::IpLiteral);
    }
    if host != JEV_ENDPOINT_HOST {
        return Err(JudgmentProxyRefusalReason::HostNotAllowed);
    }
    if port != JEV_ENDPOINT_PORT {
        return Err(JudgmentProxyRefusalReason::PortNotAllowed { port });
    }
    Ok((host.to_owned(), port))
}

/// 外送 body 的上限（序列化後位元組數）。
const MAX_OUTBOUND_BYTES: usize = 8 * 1024;

/// AgentModel → 外送模型識別；harness 必須是已知 HarnessKind、model 必須在凍結價格表且合字元集。
fn model_ref(
    agent_model: &crate::authorization::AgentModel,
    priced_models: &BTreeSet<String>,
) -> Result<JudgmentModelRef, JudgmentPayloadRefusalReason> {
    let not_priced = Err(JudgmentPayloadRefusalReason::ModelNotPriced);
    let Ok(harness) = serde_json::from_value::<HarnessKind>(serde_json::Value::String(
        agent_model.harness.clone(),
    )) else {
        return not_priced;
    };
    let model = &agent_model.model;
    let charset_ok = (1..=64).contains(&model.len())
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'));
    if !charset_ok || !priced_models.contains(model) {
        return not_priced;
    }
    Ok(JudgmentModelRef {
        harness,
        model: model.clone(),
    })
}

/// ModelCapabilityEvidence 的 Opaque 輸入形狀（WP14 記錄點依此寫入）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityEvidenceInput {
    builder: crate::authorization::AgentModel,
    reviewer: crate::authorization::AgentModel,
    quality: Option<[u8; 4]>,
    first_review_pass: bool,
}

/// r5（m5-owner-24）：由 shadow 輸入推出外送 body（白名單）；送前掃描在 daemon，本函式不做 I/O。
pub fn outbound_payload_for(
    input: &ShadowInputRecord,
    priced_models: &BTreeSet<String>,
) -> Result<JudgmentOutboundRecord, JudgmentPayloadRefusalReason> {
    use crate::judgment::JudgmentInput;
    let unsupported = Err(JudgmentPayloadRefusalReason::PointNotSupported);
    let refs = |models: &[crate::authorization::AgentModel]| {
        models
            .iter()
            .map(|model| model_ref(model, priced_models))
            .collect::<Result<Vec<_>, _>>()
    };
    let body = match (input.request.point, &input.request.input) {
        (
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection { persona, eligible },
        ) => JudgmentOutboundRecord::AgentModelSelection {
            persona: *persona,
            eligible: refs(eligible)?,
        },
        (JudgmentPoint::SizingAndUsageForecast, JudgmentInput::Sizing(fields)) => {
            let missing_field_count = match fields.completeness() {
                crate::spec::Completeness::Complete => 0,
                crate::spec::Completeness::Incomplete { missing } => {
                    u8::try_from(missing.len()).unwrap_or(u8::MAX)
                }
            };
            let sizing = fields.sizing_inputs.as_ref();
            JudgmentOutboundRecord::SizingAndUsageForecast {
                task_class: fields.task_class,
                criteria_count: sizing.map_or(0, |sizing| sizing.criteria_count),
                touched_area_count: sizing.map_or(0, |sizing| {
                    u32::try_from(sizing.touched_areas.len()).unwrap_or(u32::MAX)
                }),
                missing_field_count,
                agent_models: refs(&fields.agent_model_context)?,
            }
        }
        (JudgmentPoint::CostControlOptionEvaluation, JudgmentInput::Opaque(value)) => {
            let Ok(options) = serde_json::from_value::<Vec<(crate::authorization::AgentModel, u64)>>(
                value.clone(),
            ) else {
                return unsupported;
            };
            JudgmentOutboundRecord::CostControlOptionEvaluation {
                options: options
                    .iter()
                    .map(|(model, cost)| Ok((model_ref(model, priced_models)?, *cost)))
                    .collect::<Result<Vec<_>, JudgmentPayloadRefusalReason>>()?,
            }
        }
        (JudgmentPoint::ModelCapabilityEvidence, JudgmentInput::Opaque(value)) => {
            let Ok(evidence) = serde_json::from_value::<CapabilityEvidenceInput>(value.clone())
            else {
                return unsupported;
            };
            if evidence
                .quality
                .is_some_and(|scores| scores.iter().any(|score| !(1..=5).contains(score)))
            {
                return unsupported;
            }
            JudgmentOutboundRecord::ModelCapabilityEvidence {
                builder: model_ref(&evidence.builder, priced_models)?,
                reviewer: model_ref(&evidence.reviewer, priced_models)?,
                quality: evidence.quality,
                first_review_pass: evidence.first_review_pass,
            }
        }
        _ => return unsupported,
    };
    let size = serde_json::to_vec(&body).map_or(usize::MAX, |bytes| bytes.len());
    if size > MAX_OUTBOUND_BYTES {
        return Err(JudgmentPayloadRefusalReason::TooLarge);
    }
    Ok(body)
}

/// 呼叫前的上限判定（純函式）：Err＝延後原因；用量只計連網嘗試。
pub fn provider_call_allowed(
    record: &JudgmentProviderRecord,
    calls_last_hour: u32,
    cost_month_micros: u64,
) -> Result<(), JudgmentCallDeferralReason> {
    let Some(cap) = record.monthly_cost_cap_micros.filter(|cap| *cap > 0) else {
        return Err(JudgmentCallDeferralReason::ProviderNotRegistered);
    };
    if calls_last_hour >= record.max_calls_per_hour {
        return Err(JudgmentCallDeferralReason::HourlyCapReached);
    }
    if cost_month_micros >= cap {
        return Err(JudgmentCallDeferralReason::MonthlyCapReached);
    }
    Ok(())
}

/// r5（finding 20）：成本由 worker 以 tokens × 凍結價格表重算；任一 token 數缺 → (per_call_upper_bound_micros, true)。
pub fn recomputed_cost_micros(
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    price: &PriceRecord,
    upper_bound_micros: u64,
) -> (u64, bool) {
    let (Some(input), Some(output)) = (input_tokens, output_tokens) else {
        return (upper_bound_micros, true);
    };
    let total = u128::from(input) * u128::from(price.input_micros_per_mtok)
        + u128::from(output) * u128::from(price.output_micros_per_mtok);
    let micros = u64::try_from(total.div_ceil(1_000_000)).unwrap_or(u64::MAX);
    (
        micros.saturating_add(price.per_request_micros.unwrap_or(0)),
        false,
    )
}

/// provider 回覆正規化：只接受固定 schema 與長度上限；任何不符 → (MalformedReply, JudgmentReply::Unavailable)。
pub fn normalize_provider_reply(
    point: JudgmentPoint,
    declared: &QualificationKey,
    body: &[u8],
) -> (JudgmentCallOutcomeKind, JudgmentReply) {
    // 固定 schema＝JudgmentReply 的序列化形狀（SP6 定稿 provider 原生格式前的契約；point 保留給逐點 schema）。
    const MAX_REPLY_BYTES: usize = 64 * 1024;
    let _ = point;
    let malformed = (
        JudgmentCallOutcomeKind::MalformedReply,
        JudgmentReply::Unavailable,
    );
    if body.len() > MAX_REPLY_BYTES {
        return malformed;
    }
    match serde_json::from_slice::<JudgmentReply>(body) {
        Ok(reply @ JudgmentReply::Answer { .. }) => match &reply {
            JudgmentReply::Answer { qualification, .. } if qualification == declared => {
                (JudgmentCallOutcomeKind::Answer, reply)
            }
            _ => malformed,
        },
        Ok(JudgmentReply::NotQualified) => (
            JudgmentCallOutcomeKind::NotQualified,
            JudgmentReply::NotQualified,
        ),
        Ok(JudgmentReply::Unavailable) => (
            JudgmentCallOutcomeKind::Unavailable,
            JudgmentReply::Unavailable,
        ),
        Err(_) => malformed,
    }
}

/// 某 shadow 輸入在某 provider 是否已收斂。
pub fn shadow_result_final(
    calls: &[JudgmentProviderCallRecord],
    record: &JudgmentProviderRecord,
) -> bool {
    let own: Vec<_> = calls
        .iter()
        .filter(|call| call.provider_id == record.provider_id)
        .collect();
    let terminal = own
        .iter()
        .max_by_key(|call| call.recorded_seq)
        .is_some_and(|call| {
            matches!(
                call.outcome,
                JudgmentCallOutcomeKind::Answer
                    | JudgmentCallOutcomeKind::NotQualified
                    | JudgmentCallOutcomeKind::Unavailable
                    | JudgmentCallOutcomeKind::PayloadRefused
                    | JudgmentCallOutcomeKind::Expired
            )
        });
    let attempts = own.iter().filter(|call| call.attempt >= 1).count();
    terminal || attempts >= record.max_attempts as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::AgentModel;
    use crate::digest::Digest;
    use crate::ids::ClaimId;
    use crate::judgment::{JudgmentInput, JudgmentRequest};
    use crate::spec::{JevTypedFields, SizingInputs};

    fn key() -> QualificationKey {
        QualificationKey {
            model_rev: "jev-latest".into(),
            criteria_rev: "c1".into(),
            schema_rev: "s1".into(),
            domain: "thala".into(),
            dataset_rev: "d1".into(),
        }
    }

    fn record() -> JudgmentProviderRecord {
        JudgmentProviderRecord {
            provider_id: "jev".into(),
            kind: JudgmentProviderKind::Jev,
            endpoint_url: None,
            model: "jev-latest".into(),
            qualification: key(),
            question_revision: "q1".into(),
            credential_file: "jev/key".into(),
            points: BTreeSet::from([JudgmentPoint::AgentModelSelection]),
            timeout_ms: 20_000,
            connect_timeout_ms: 5_000,
            max_attempts: 2,
            max_calls_per_hour: 120,
            monthly_cost_cap_micros: Some(5_000_000),
            per_call_upper_bound_micros: 20_000,
        }
    }

    #[test]
    fn m5_jpv13_strict_endpoint_and_config_tolerance() {
        let check = |url| strict_endpoint_check(JudgmentProviderKind::Jev, url);
        assert_eq!(check("https://api.typesafe.ai/v1/systemone"), Ok(()));
        assert_eq!(check("https://api.typesafe.ai:443/v1/systemone"), Ok(()));
        assert_eq!(
            check("https://api.typesafe.ai@evil/"),
            Err(JudgmentEndpointRefusalReason::UserInfo)
        );
        assert_eq!(
            check("https://api.typesafe.ai.evil/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai:8443/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::PortNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai:/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::PortNotAllowed)
        );
        assert_eq!(
            check("https://API.typesafe.ai/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai./v1/systemone"),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );
        assert_eq!(
            check("http://api.typesafe.ai/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::NotHttps)
        );
        assert_eq!(
            check("HTTPS://api.typesafe.ai/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::NotHttps)
        );
        assert_eq!(
            check("https://api.typesafe.ai/v1/%73ystemone"),
            Err(JudgmentEndpointRefusalReason::CharacterNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai/v1/systemone "),
            Err(JudgmentEndpointRefusalReason::CharacterNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai\\v1"),
            Err(JudgmentEndpointRefusalReason::CharacterNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai/v1/systemone?x=1"),
            Err(JudgmentEndpointRefusalReason::QueryOrFragment)
        );
        assert_eq!(
            check("https://api.typesafe.ai/v1/systemone#x"),
            Err(JudgmentEndpointRefusalReason::QueryOrFragment)
        );
        assert_eq!(
            check("https://api.typesafe.ai/v2/other"),
            Err(JudgmentEndpointRefusalReason::PathNotAllowed)
        );
        assert_eq!(
            check("https://api.typesafe.ai"),
            Err(JudgmentEndpointRefusalReason::PathNotAllowed)
        );
        assert_eq!(
            check("https://[::1]/v1/systemone"),
            Err(JudgmentEndpointRefusalReason::HostNotAllowed)
        );

        // 設定列：缺 cap、cap 為 0 → 未註冊；多一個未知欄 → 該列反序列化失敗（只停用該列由 daemon 處理）。
        let mut no_cap = record();
        no_cap.monthly_cost_cap_micros = None;
        assert_eq!(
            provider_call_allowed(&no_cap, 0, 0),
            Err(JudgmentCallDeferralReason::ProviderNotRegistered)
        );
        no_cap.monthly_cost_cap_micros = Some(0);
        assert_eq!(
            provider_call_allowed(&no_cap, 0, 0),
            Err(JudgmentCallDeferralReason::ProviderNotRegistered)
        );
        let mut json = serde_json::to_value(record()).unwrap();
        assert!(json.get("monthly_cost_cap_micros").is_some());
        json["unexpected"] = serde_json::json!(1);
        assert!(serde_json::from_value::<JudgmentProviderRecord>(json).is_err());
        let mut missing = serde_json::to_value(record()).unwrap();
        missing
            .as_object_mut()
            .unwrap()
            .remove("monthly_cost_cap_micros");
        assert_eq!(
            serde_json::from_value::<JudgmentProviderRecord>(missing)
                .unwrap()
                .monthly_cost_cap_micros,
            None
        );
    }

    #[test]
    fn provider_call_allowed_counts_hourly_and_monthly_caps() {
        let record = record();
        assert_eq!(provider_call_allowed(&record, 119, 4_999_999), Ok(()));
        assert_eq!(
            provider_call_allowed(&record, 120, 0),
            Err(JudgmentCallDeferralReason::HourlyCapReached)
        );
        assert_eq!(
            provider_call_allowed(&record, 0, 5_000_000),
            Err(JudgmentCallDeferralReason::MonthlyCapReached)
        );
    }

    #[test]
    fn recomputed_cost_ignores_provider_self_report() {
        let price = crate::measurement::PriceRecord {
            agent_model: AgentModel {
                harness: "jev".into(),
                model: "jev-latest".into(),
            },
            input_micros_per_mtok: 1_000_000,
            output_micros_per_mtok: 3_000_000,
            cache_read_micros_per_mtok: 0,
            cache_write_micros_per_mtok: 0,
            per_request_micros: None,
        };
        assert_eq!(
            recomputed_cost_micros(Some(1_000), Some(1_000), &price, 20_000),
            (4_000, false)
        );
        assert_eq!(
            recomputed_cost_micros(Some(1), Some(0), &price, 20_000),
            (1, false),
            "不足 1 micro 進位"
        );
        assert_eq!(
            recomputed_cost_micros(None, Some(1_000), &price, 20_000),
            (20_000, true)
        );
        assert_eq!(
            recomputed_cost_micros(Some(1_000), None, &price, 20_000),
            (20_000, true)
        );
    }

    #[test]
    fn m5_jpv5_normalize_provider_reply_pure_contract() {
        // 純函式部分（WP1）：固定 schema＝JudgmentReply 的序列化；契約測試套件與 hostile fake 由 WP14 交付。
        let point = JudgmentPoint::AgentModelSelection;
        let answer = serde_json::to_vec(&JudgmentReply::Answer {
            value: serde_json::json!({"model": "x"}),
            qualification: key(),
        })
        .unwrap();
        assert!(matches!(
            normalize_provider_reply(point, &key(), &answer),
            (
                JudgmentCallOutcomeKind::Answer,
                JudgmentReply::Answer { .. }
            )
        ));
        let mut other = key();
        other.dataset_rev = "d2".into();
        assert_eq!(
            normalize_provider_reply(point, &other, &answer),
            (
                JudgmentCallOutcomeKind::MalformedReply,
                JudgmentReply::Unavailable
            )
        );
        assert_eq!(
            normalize_provider_reply(point, &key(), br#""not_qualified""#),
            (
                JudgmentCallOutcomeKind::NotQualified,
                JudgmentReply::NotQualified
            )
        );
        assert_eq!(
            normalize_provider_reply(point, &key(), br#""unavailable""#),
            (
                JudgmentCallOutcomeKind::Unavailable,
                JudgmentReply::Unavailable
            )
        );
        for body in [
            &b"not json"[..],
            br#"{"answer":{"value":1}}"#,
            b"",
            &[0xff, 0xfe],
        ] {
            assert_eq!(
                normalize_provider_reply(point, &key(), body),
                (
                    JudgmentCallOutcomeKind::MalformedReply,
                    JudgmentReply::Unavailable
                )
            );
        }
        let huge = vec![b' '; 64 * 1024 + 1];
        assert_eq!(
            normalize_provider_reply(point, &key(), &huge),
            (
                JudgmentCallOutcomeKind::MalformedReply,
                JudgmentReply::Unavailable
            )
        );
    }

    fn call(
        attempt: u32,
        outcome: JudgmentCallOutcomeKind,
        seq: u64,
    ) -> JudgmentProviderCallRecord {
        JudgmentProviderCallRecord {
            call_id: format!("jpc-{seq}"),
            provider_id: "jev".into(),
            kind: JudgmentProviderKind::Jev,
            shadow: "shadow-1".into(),
            attempt,
            outcome,
            http_status: None,
            started_unix_ms: 0,
            finished_unix_ms: 1,
            local_addr: None,
            proxy_event: None,
            endpoint_host: JEV_ENDPOINT_HOST.into(),
            model: "jev-latest".into(),
            input_tokens: None,
            output_tokens: None,
            cost_micros: 0,
            cost_estimated: false,
            deferral: None,
            recorded_seq: Seq(seq),
        }
    }

    #[test]
    fn shadow_result_final_by_outcome_or_attempts() {
        let record = record();
        assert!(!shadow_result_final(&[], &record));
        assert!(!shadow_result_final(
            &[call(1, JudgmentCallOutcomeKind::Timeout, 1)],
            &record
        ));
        assert!(shadow_result_final(
            &[
                call(1, JudgmentCallOutcomeKind::Timeout, 1),
                call(2, JudgmentCallOutcomeKind::RateLimited, 2)
            ],
            &record
        ));
        for outcome in [
            JudgmentCallOutcomeKind::Answer,
            JudgmentCallOutcomeKind::NotQualified,
            JudgmentCallOutcomeKind::Unavailable,
        ] {
            assert!(shadow_result_final(&[call(1, outcome, 1)], &record));
        }
        assert!(shadow_result_final(
            &[call(0, JudgmentCallOutcomeKind::PayloadRefused, 1)],
            &record
        ));
        assert!(shadow_result_final(
            &[call(0, JudgmentCallOutcomeKind::Expired, 1)],
            &record
        ));
        let mut other_provider = call(1, JudgmentCallOutcomeKind::Answer, 1);
        other_provider.provider_id = "other".into();
        assert!(!shadow_result_final(&[other_provider], &record));
    }

    fn shadow(point: JudgmentPoint, input: JudgmentInput) -> ShadowInputRecord {
        let request = JudgmentRequest {
            point,
            claim: Some(ClaimId::from("claim-secret-name")),
            input,
        };
        ShadowInputRecord {
            id: "shadow-1".into(),
            claim: ClaimId::from("claim-secret-name"),
            job: None,
            request_digest: Digest::of(&request),
            request,
            actual: serde_json::json!({"selected": "pi:gemini-4-argon"}),
            feature_schema_revision: "f1".into(),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        }
    }

    fn agent(harness: &str, model: &str) -> AgentModel {
        AgentModel {
            harness: harness.into(),
            model: model.into(),
        }
    }

    #[test]
    fn m5_jpv14_outbound_payload_whitelist_and_secret_scan() {
        let priced: BTreeSet<String> = ["gemini-4-argon", "claude-haiku-5-5", "mai-code-1.1-flash"]
            .map(str::to_owned)
            .into();
        let selection = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection {
                persona: Persona::Builder,
                eligible: vec![
                    agent("pi", "gemini-4-argon"),
                    agent("claude", "claude-haiku-5-5"),
                ],
            },
        );
        let body = outbound_payload_for(&selection, &priced).unwrap();
        let json = serde_json::to_value(&body).unwrap();
        let keys: BTreeSet<_> = json.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "point".to_owned(),
                "persona".to_owned(),
                "eligible".to_owned()
            ])
        );
        assert_eq!(json["point"], "agent_model_selection");
        assert_eq!(
            serde_json::from_value::<JudgmentOutboundRecord>(json.clone()).unwrap(),
            body
        );
        let text = json.to_string();
        assert!(
            !text.contains("claim-secret-name") && !text.contains("selected"),
            "{text}"
        );
        let mut extra = json.clone();
        extra["claim"] = serde_json::json!("x");
        assert!(
            serde_json::from_value::<JudgmentOutboundRecord>(extra).is_err(),
            "deny_unknown_fields"
        );

        let sizing = shadow(
            JudgmentPoint::SizingAndUsageForecast,
            JudgmentInput::Sizing(JevTypedFields {
                task_class: Some(crate::workflow::TaskClass::Research),
                sizing_inputs: Some(SizingInputs {
                    criteria_count: 3,
                    touched_areas: vec!["/claim/private/path".into(), "src/lib.rs".into()],
                }),
                uncertainty: Some("free text uncertainty".into()),
                candidate_context: Some("free text context".into()),
                agent_model_context: vec![agent("pi", "gemini-4-argon")],
            }),
        );
        let body = outbound_payload_for(&sizing, &priced).unwrap();
        assert_eq!(
            body,
            JudgmentOutboundRecord::SizingAndUsageForecast {
                task_class: Some(crate::workflow::TaskClass::Research),
                criteria_count: 3,
                touched_area_count: 2,
                missing_field_count: 0,
                agent_models: vec![JudgmentModelRef {
                    harness: HarnessKind::Pi,
                    model: "gemini-4-argon".into()
                }],
            }
        );
        let text = serde_json::to_string(&body).unwrap();
        for leaked in ["/claim/private/path", "src/lib.rs", "free text"] {
            assert!(!text.contains(leaked), "{leaked} 不得外送");
        }

        let cost = shadow(
            JudgmentPoint::CostControlOptionEvaluation,
            JudgmentInput::Opaque(
                serde_json::json!([[{"harness": "pi", "model": "gemini-4-argon"}, 1200]]),
            ),
        );
        assert_eq!(
            outbound_payload_for(&cost, &priced),
            Ok(JudgmentOutboundRecord::CostControlOptionEvaluation {
                options: vec![(
                    JudgmentModelRef {
                        harness: HarnessKind::Pi,
                        model: "gemini-4-argon".into()
                    },
                    1_200
                )],
            })
        );
        let capability = shadow(
            JudgmentPoint::ModelCapabilityEvidence,
            JudgmentInput::Opaque(serde_json::json!({
                "builder": {"harness": "claude", "model": "claude-haiku-5-5"},
                "reviewer": {"harness": "copilot", "model": "mai-code-1.1-flash"},
                "quality": [4, 5, 3, 4],
                "first_review_pass": true
            })),
        );
        assert!(matches!(
            outbound_payload_for(&capability, &priced),
            Ok(JudgmentOutboundRecord::ModelCapabilityEvidence {
                quality: Some([4, 5, 3, 4]),
                first_review_pass: true,
                ..
            })
        ));

        // 模型不在價格表、字元集不合、harness 不認得 → ModelNotPriced；不支援的決策點 → PointNotSupported。
        let unpriced = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection {
                persona: Persona::Reviewer,
                eligible: vec![agent("pi", "unknown-model")],
            },
        );
        assert_eq!(
            outbound_payload_for(&unpriced, &priced),
            Err(JudgmentPayloadRefusalReason::ModelNotPriced)
        );
        let bad_harness = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection {
                persona: Persona::Reviewer,
                eligible: vec![agent("other", "mai-code-1.1-flash")],
            },
        );
        assert_eq!(
            outbound_payload_for(&bad_harness, &priced),
            Err(JudgmentPayloadRefusalReason::ModelNotPriced)
        );
        let path_model: BTreeSet<String> = ["/claim/x".to_owned()].into();
        let sneaky = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection {
                persona: Persona::Reviewer,
                eligible: vec![agent("pi", "/claim/x")],
            },
        );
        assert_eq!(
            outbound_payload_for(&sneaky, &path_model),
            Err(JudgmentPayloadRefusalReason::ModelNotPriced)
        );
        let unsupported = shadow(
            JudgmentPoint::ClaimOrSkip,
            JudgmentInput::Opaque(serde_json::json!({})),
        );
        assert_eq!(
            outbound_payload_for(&unsupported, &priced),
            Err(JudgmentPayloadRefusalReason::PointNotSupported)
        );
        let mismatched = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::Opaque(serde_json::json!({})),
        );
        assert_eq!(
            outbound_payload_for(&mismatched, &priced),
            Err(JudgmentPayloadRefusalReason::PointNotSupported)
        );
        let many: Vec<_> = (0..400).map(|_| agent("pi", "gemini-4-argon")).collect();
        let large = shadow(
            JudgmentPoint::AgentModelSelection,
            JudgmentInput::AgentSelection {
                persona: Persona::Builder,
                eligible: many,
            },
        );
        assert_eq!(
            outbound_payload_for(&large, &priced),
            Err(JudgmentPayloadRefusalReason::TooLarge)
        );
    }

    #[test]
    fn judgment_proxy_verdict_accepts_only_connect_to_jev_443() {
        let uid = 23_013;
        let head = |text: &str| text.as_bytes().to_vec();
        let connect =
            head("CONNECT api.typesafe.ai:443 HTTP/1.1\r\nHost: api.typesafe.ai:443\r\n\r\n");
        assert_eq!(
            judgment_proxy_verdict(Some(uid), uid, &connect),
            Ok(("api.typesafe.ai".into(), 443))
        );
        assert_eq!(
            judgment_proxy_verdict(None, uid, &connect),
            Err(JudgmentProxyRefusalReason::PeerUnresolved)
        );
        assert_eq!(
            judgment_proxy_verdict(Some(23_001), uid, &connect),
            Err(JudgmentProxyRefusalReason::PeerUidNotAllowed { uid: 23_001 })
        );
        let refuse = |text: &str| judgment_proxy_verdict(Some(uid), uid, &head(text));
        assert_eq!(
            refuse("GET http://api.typesafe.ai/ HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::MethodNotConnect)
        );
        assert_eq!(
            refuse("CONNECT 203.0.113.9:443 HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::IpLiteral)
        );
        assert_eq!(
            refuse("CONNECT [::1]:443 HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::IpLiteral)
        );
        assert_eq!(
            refuse("CONNECT API.typesafe.ai:443 HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::HostNotAllowed)
        );
        assert_eq!(
            refuse("CONNECT api.typesafe.ai.:443 HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::HostNotAllowed)
        );
        assert_eq!(
            refuse("CONNECT api.typesafe.ai:8443 HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::PortNotAllowed { port: 8443 })
        );
        assert_eq!(
            refuse("CONNECT api.typesafe.ai HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::MalformedRequest)
        );
        assert_eq!(
            refuse("CONNECT /x HTTP/1.1\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::MalformedRequest)
        );
        assert_eq!(
            refuse("CONNECT api.typesafe.ai:443\r\n\r\n"),
            Err(JudgmentProxyRefusalReason::MalformedRequest)
        );
        assert_eq!(
            judgment_proxy_verdict(
                Some(uid),
                uid,
                "CONNECT api.typesafe.ai:443 HTTP/1.1\r\nX: é\r\n\r\n".as_bytes()
            ),
            Err(JudgmentProxyRefusalReason::MalformedRequest)
        );
        let mut oversized = connect.clone();
        oversized.splice(connect.len() - 2..connect.len() - 2, vec![b'a'; 4096]);
        assert_eq!(
            judgment_proxy_verdict(Some(uid), uid, &oversized),
            Err(JudgmentProxyRefusalReason::MalformedRequest)
        );
    }
}
