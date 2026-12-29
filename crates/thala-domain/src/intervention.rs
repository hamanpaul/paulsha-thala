//! M5 介入、ops 稽核、follow-up issue 與 witness 的領域型別（規格 §4.4）。
//!
//! 型別與純函式由 WP1（`m5-domain-types`）交付；寫入與報表接線歸 WP5、WP6。
//! 回傳 `Vec<WitnessVerdict>` 的判定函式只列出不符項；空集合＝一致（`Consistent`）。

use crate::decision::DecisionKind;
use crate::digest::Digest;
use crate::forge::ForgeResponseKind;
use crate::ids::{ClaimId, DecisionId, NonEmptyString, Seq};
use crate::job::JobRef;
use crate::measurement::{CohortItemKey, MeasurementFreezeRecord};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// 介入分類表 m5-taxonomy-1（Q-A4 (a)：L2331 母表＋L2455 補充）。前九種計入；後四種不計入但必須記錄。
/// 凍結後 enum、SQL CHECK 與 counted_intervention_kinds() 不得改（改＝新 revision＋新 cohort）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    ManualRetry,           // L2331 手動重試（含額度耗盡或限流後的手動續跑）
    ManualAgentSwitch,     // L2331 手動換 agent／模型
    Takeover,              // L2331 接手
    ManualGitFix,          // L2331 手動修 git
    DataSupplement,        // L2331 補資料（含憑證修復、sync-creds）
    BreakGlass,            // L2331、L1936～L1938
    ForcedReconcile,       // L2455
    BypassOverride,        // L2455
    MalfunctionDecision,   // L2455：因 Thala malfunction 新增的 Decision；必須綁 decision
    Submission,            // 不計入：提交 claim
    FinalApproval,         // 不計入：最終核准
    SpecQuestionAnswer,    // 不計入：spec 本來就要問的判斷
    UnqualifiedReapproval, // 不計入：P4 未 qualified 時的重新核准（L2723）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionSourceKind {
    MainAgentDeclared,            // thala intervene record
    ClassifiedFromOperatorAction, // thala intervene unclassified --classify（對應 ops.jsonl 的 op_id）
    DetectedByWitness,            // witness 不符時自動寫入（kind=BreakGlass、actions={DirectDb}）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionActionKind {
    DirectDb,        // 直接改 SQLite（X3 違反）
    DirectState,     // 直接改 /state 其他檔（X3 違反）
    DirectWorkspace, // 直接改 worktree／job HOME／isolation（X3 違反）
    ManualGit,       // 在受管 repo 手動 git 操作
    ManualRestart,   // 手動重啟 daemon／容器
    CliOnly,         // 只用 Thala CLI
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionRecord {
    pub id: String,             // "int-<seq>"
    pub claim: Option<ClaimId>, // 只有 BreakGlass 可為 None
    pub freeze: Option<Digest>, // 記錄當下 active 凍結；None 不進 cohort 計數
    pub taxonomy_revision: String,
    pub kind: InterventionKind,
    pub source: InterventionSourceKind,
    pub actions: BTreeSet<InterventionActionKind>, // BreakGlass 必須非空
    pub detail: NonEmptyString,
    pub decision: Option<DecisionId>,  // MalfunctionDecision 必填
    pub op_id: Option<String>,         // 對應 ops.jsonl
    pub signoff: Option<String>, // r2：source=ClassifiedFromOperatorAction 且 kind 為四個不計入類時必填
    pub detection_key: Option<String>, // r3：source=DetectedByWitness 時必填、其他來源必為 None
    pub occurred_unix: u64,      // r5：事件實際時刻；≤ recorded_unix
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 23）：witness 誤報的 owner 沖銷；只能指向 source=DetectedByWitness 的列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionRetractionRecord {
    pub intervention: String,
    pub signoff: String, // subject=WitnessRetraction
    pub reason: NonEmptyString,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4（m5-owner-8）：break-glass 恢復後必開的 bug issue。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionFollowUpRecord {
    pub intervention: String,
    pub issue: CohortItemKey, // repo 必須是凍結的 source_repo；issue＝十進位正整數
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4／r5：follow-up issue 的 forge 唯讀讀回判定；只有 Verified 不阻擋定稿。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpIssueVerdict {
    Verified, // 存在、不是 PR、作者在白名單、含本筆標記、created ≥ occurred_unix − 300、讀回不超過 max_age
    Missing,  // 沒有 follow-up 列
    NotFound, // forge 回 404／410
    NotAnIssue, // 是 pull request
    CreatedBeforeIntervention, // created < occurred_unix − 300
    Unverifiable, // 從未取得任何 HTTP 回應（fail-closed：不得當 Verified）
    MarkerMissing, // r5：title／body 不含 follow_up_issue_marker(本筆 id)
    AuthorNotAllowed, // r5：user.login 不在凍結的 follow_up_issue_authors
    Moved,    // r5：回應的 repository_url 不是登記的 repo
    Stale,    // r5：可用的最近一次 HTTP 回應早於 now − follow_up_check_max_age_secs
}

/// r5／r6：follow_up_issue_checks 的 fetch 欄。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpFetchKind {
    Fetched,          // 200，repository_url 與 number 皆與登記相符
    NotFound,         // 404／410
    Moved,            // 200，但 repository_url 或 number 與登記不符
    ForgeUnavailable, // 已發請求但無可判定的回應
}

/// r5：forge worker 代取的 follow-up issue 讀回快照（0006 follow_up_issue_checks 一列；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpIssueCheckRecord {
    pub check_id: String, // "fic-<seq>"
    pub issue: CohortItemKey,
    pub request: String, // forge_refresh_requests.request_id
    pub fetch: FollowUpFetchKind,
    pub http_status: Option<u16>, // r6：ForgeUnavailable 時 None
    pub is_pull_request: Option<bool>,
    pub created_unix: Option<u64>,
    pub author_login: Option<String>,
    pub state: Option<String>,
    pub markers: BTreeSet<String>, // r6（N7）：follow_up_issue_markers(title ＋ "\n" ＋ body)
    pub body_digest: Option<Digest>,
    pub etag: Option<String>,
    pub checked_unix: u64,
    pub recorded_seq: Seq,
}

/// r6（N2）：forge worker 對 issue key 一次 HTTP 回應的可判定部分（`ForgeFetchRecord.issue` 的載體）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeIssueRecord {
    pub http_status: u16, // 200／404／410
    pub repository_url: Option<String>,
    pub number: Option<u64>,
    pub is_pull_request: Option<bool>,
    pub created_unix: Option<u64>,
    pub author_login: Option<String>,
    pub state: Option<String>,
    pub markers: BTreeSet<String>,
    pub body_digest: Option<Digest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum InterventionError {
    #[error("介入種類不在凍結的分類表")]
    KindNotInTaxonomy,
    #[error("分類表版本與凍結不符")]
    TaxonomyMismatch,
    #[error("break-glass 必須列出實際動作")]
    BreakGlassWithoutActions,
    #[error("非 break-glass 介入必須指定 claim")]
    ClaimRequired,
    #[error("malfunction decision 必須綁定 decision")]
    DecisionRequired,
    #[error("follow-up 只能接在 break-glass 之後")]
    FollowUpNotBreakGlass,
    #[error("follow-up issue 必須在凍結的 source_repo")]
    FollowUpRepoMismatch, // r4（m5-owner-8）
}

/// host ops.jsonl 的一行（thala-ctl main() 分派前追加；報表時唯讀匯入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorActionRecord {
    pub op_id: String, // "<unix_ms>-<seq>"
    pub at_unix_ms: u64,
    pub command: String,         // 子命令名
    pub flag_names: Vec<String>, // 只記旗標名，不記值、不記 stdin
    pub mutating: bool,
    pub claim: Option<String>,
    pub declared_purpose: Option<String>, // r2：由 thala-ctl 依命令固定對應產生，不收操作者輸入
    /// `exec trial freeze install` 列：凍結目錄最新 preflight 證據的 sha256（§5.2；實作期修訂，WP4 review7 #4）。
    /// 其餘列為 None 且不序列化，舊列與 hash 鏈不變。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight_digest: Option<String>,
    pub prev_hash: String, // hash 鏈（前一行 sha256）
    pub hash: String,
}

/// r2（finding 4；凍結內容 command_map 的一列）：ops 命令 → 候選介入種類。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandClassRecord {
    pub command: String,
    pub flag_names: Vec<String>, // 空＝不看旗標
    pub kinds: BTreeSet<InterventionKind>,
}

/// r2（finding 7）：host ops 鏈頭的容器內簽收。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpsChainReceipt {
    pub op_id: String,
    pub head_hash: String,  // 該行的 hash（sha256 hex）
    pub received_unix: u64, // daemon 時鐘
    pub received_seq: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorActionClassKind {
    Counted,      // 已對應到計入的介入列，或映射表只給計入種類且已分類
    NotCounted,   // 映射表唯一不計入、thala-ctl 固定宣告用途，或帶 owner 簽註的人工不計入
    Unclassified, // 必須由主 agent 依映射表分類，否則阻擋定稿；報表在定稿前以「計入」暫計
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorAuditVerdict {
    Clean,
    Unclassified { op_ids: Vec<String> },
    ChainBroken { at_op_id: String },
    Missing, // ops.jsonl 不存在或不可讀（fail-closed：不得當 Clean）
}

/// append-only 表的筆數證人（store API 同交易維護；直接 SQL 不會更新它）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateWitnessRecord {
    pub table: String,
    pub expected_rows: u64,
    pub rowid_gap: Option<u64>, // r3：基線 max(rowid)−count(*)；None＝不檢查
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WitnessMismatchKind {
    RowsAdded,      // 疑似直接 INSERT
    RowsRemoved,    // 觸發器之外的刪除路徑
    CounterMissing, // 表在清單內但無計數列
    RowidGapGrew,   // r3：max(rowid)−count(*) 大於基線＝直連 INSERT OR REPLACE
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WitnessVerdict {
    Consistent,
    Mismatch {
        table: String,
        kind: WitnessMismatchKind,
        expected: u64,
        actual: u64,
    },
    UnattestedMutation {
        table: String,
        row_id: i64,
        observed: u64,
        attested: u64,
        retracted: u64,
    },
    TriggerSetDrift {
        missing: Vec<String>,
        unexpected: Vec<String>,
    },
    WorktreeChanged {
        job: JobRef,
        from: JobCheckpointKind,
        to: JobCheckpointKind,
    },
    OpsReceiptMismatch {
        op_id: String,
    },
}

/// r2（finding 7）：mutation_audit 的一列（只由觸發器寫入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRecord {
    pub audit_id: i64, // r3：排序鍵（取代牆鐘）
    pub table: String,
    pub row_id: i64,
    pub op: MutationOpKind,
    pub kind: MutationAuditKind,
    pub facts_seq_hint: Option<Seq>, // r3：觸發當下讀到的 sequence.next；只作對照
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationAuditKind {
    Observed, // 主 schema 的 <t>_mutation_audit_{insert,update,delete}
    Attested, // store API 連線的 TEMP 觸發器 <t>_mutation_attest_{insert,update,delete}
}

/// r3（finding 1）：被稽核的寫入種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOpKind {
    Insert,
    Update,
    Delete,
}

/// r3（finding 2）：可變表稽核誤報的 owner 沖銷；原列保留，只扣差額。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRetractionRecord {
    pub table: String,
    pub row_id: i64,
    pub through_audit_id: i64, // 沖銷涵蓋到此 audit_id
    pub observed_count: u64,   // through 時點該列 observed 數
    pub attested_count: u64,   // 同上 attested 數；observed_count > attested_count
    pub intervention: String,  // 綁定的 DetectedByWitness 介入列
    pub signoff: String,       // subject=WitnessRetraction
    pub reason: NonEmptyString,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r3（finding 5）：mutation_audit 的保留彙總。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRollupRecord {
    pub first_audit_id: i64,
    pub last_audit_id: i64,
    pub row_count: u64,
    pub per_table: BTreeMap<String, u64>, // 各表列數
    pub rows_digest: Digest,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 7、14）：job 生命週期上的檢查點（探針與 worktree 摘要共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCheckpointKind {
    BeforeAgent,   // agent 程序啟動前
    AgentExited,   // agent 程序樹結束、harvest 交易開始前
    BeforeHarvest, // harvest 讀取 worktree 之前一刻（只用於 worktree 摘要）
}

/// r2（finding 7）：worktree HEAD 與內容摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeDigestRecord {
    pub job: JobRef,
    pub checkpoint: JobCheckpointKind,
    pub head_commit: String,
    pub tree_digest: String,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// 前九種，依宣告順序。
pub fn counted_intervention_kinds() -> Vec<InterventionKind> {
    vec![
        InterventionKind::ManualRetry,
        InterventionKind::ManualAgentSwitch,
        InterventionKind::Takeover,
        InterventionKind::ManualGitFix,
        InterventionKind::DataSupplement,
        InterventionKind::BreakGlass,
        InterventionKind::ForcedReconcile,
        InterventionKind::BypassOverride,
        InterventionKind::MalfunctionDecision,
    ]
}

/// 後四種（r2：人工歸類到這四種需 owner 簽註）。
pub fn not_counted_intervention_kinds() -> Vec<InterventionKind> {
    vec![
        InterventionKind::Submission,
        InterventionKind::FinalApproval,
        InterventionKind::SpecQuestionAnswer,
        InterventionKind::UnqualifiedReapproval,
    ]
}

const DIRECT_ACTIONS: [InterventionActionKind; 3] = [
    InterventionActionKind::DirectDb,
    InterventionActionKind::DirectState,
    InterventionActionKind::DirectWorkspace,
];

/// actions 是否含任一 Direct*（X3 違反的動作）。
pub(crate) fn has_direct_action(actions: &BTreeSet<InterventionActionKind>) -> bool {
    DIRECT_ACTIONS.iter().any(|action| actions.contains(action))
}

pub fn validate_intervention(
    record: &InterventionRecord,
    freeze: Option<&MeasurementFreezeRecord>,
) -> Result<(), InterventionError> {
    match freeze {
        Some(freeze) => {
            if record.taxonomy_revision != freeze.taxonomy_revision {
                return Err(InterventionError::TaxonomyMismatch);
            }
            if !freeze.counted_kinds.contains(&record.kind)
                && !not_counted_intervention_kinds().contains(&record.kind)
            {
                return Err(InterventionError::KindNotInTaxonomy);
            }
        }
        None if record.taxonomy_revision != crate::measurement::TAXONOMY_REVISION => {
            return Err(InterventionError::TaxonomyMismatch);
        }
        None => {}
    }
    if record.kind == InterventionKind::BreakGlass {
        if record.actions.is_empty() {
            return Err(InterventionError::BreakGlassWithoutActions);
        }
    } else if record.claim.is_none() {
        return Err(InterventionError::ClaimRequired);
    }
    if record.kind == InterventionKind::MalfunctionDecision && record.decision.is_none() {
        return Err(InterventionError::DecisionRequired);
    }
    Ok(())
}

/// X3「直接 DB/state/workspace 救援＝0」：任一列含 Direct* 即違反（已經 owner 沖銷的 witness 列除外）。
pub fn violates_direct_rescue(record: &InterventionRecord, retracted: &BTreeSet<String>) -> bool {
    has_direct_action(&record.actions)
        && !(record.source == InterventionSourceKind::DetectedByWitness
            && retracted.contains(&record.id))
}

/// r5：follow-up issue 判定（依序 NotFound → Moved → NotAnIssue → AuthorNotAllowed →
/// CreatedBeforeIntervention → MarkerMissing → Stale → Verified）。
pub fn follow_up_issue_verdict(
    record: Option<&InterventionFollowUpRecord>,
    intervention: &InterventionRecord,
    checks: &[FollowUpIssueCheckRecord],
    authors: &BTreeSet<String>,
    max_age_secs: u64,
    now: u64,
) -> FollowUpIssueVerdict {
    let Some(record) = record else {
        return FollowUpIssueVerdict::Missing;
    };
    let latest = checks
        .iter()
        .filter(|check| check.issue == record.issue)
        .filter(|check| check.fetch != FollowUpFetchKind::ForgeUnavailable)
        .max_by_key(|check| check.recorded_seq);
    let Some(check) = latest else {
        return FollowUpIssueVerdict::Unverifiable;
    };
    match check.fetch {
        FollowUpFetchKind::NotFound => return FollowUpIssueVerdict::NotFound,
        FollowUpFetchKind::Moved => return FollowUpIssueVerdict::Moved,
        FollowUpFetchKind::Fetched | FollowUpFetchKind::ForgeUnavailable => {}
    }
    if check.is_pull_request != Some(false) {
        return FollowUpIssueVerdict::NotAnIssue;
    }
    if !check
        .author_login
        .as_ref()
        .is_some_and(|login| authors.contains(login))
    {
        return FollowUpIssueVerdict::AuthorNotAllowed;
    }
    let earliest = intervention.occurred_unix.saturating_sub(300);
    if !check
        .created_unix
        .is_some_and(|created| created >= earliest)
    {
        return FollowUpIssueVerdict::CreatedBeforeIntervention;
    }
    if !check
        .markers
        .contains(&follow_up_issue_marker(&intervention.id))
    {
        return FollowUpIssueVerdict::MarkerMissing;
    }
    if check.checked_unix < now.saturating_sub(max_age_secs) {
        return FollowUpIssueVerdict::Stale;
    }
    FollowUpIssueVerdict::Verified
}

/// r5：本筆 break-glass 的 issue 標記 "thala-int:<intervention id>"。
pub fn follow_up_issue_marker(intervention: &str) -> String {
    format!("{FOLLOW_UP_MARKER_PREFIX}{intervention}")
}

const FOLLOW_UP_MARKER_PREFIX: &str = "thala-int:";

/// r6（N7）：從 issue 文字抽出全部標記。
pub fn follow_up_issue_markers(text: &str) -> BTreeSet<String> {
    let id_byte = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    let bytes = text.as_bytes();
    let mut markers = BTreeSet::new();
    for (start, _) in text.match_indices(FOLLOW_UP_MARKER_PREFIX) {
        if start > 0 && id_byte(bytes[start - 1]) {
            continue;
        }
        let id_start = start + FOLLOW_UP_MARKER_PREFIX.len();
        let id_len = bytes[id_start..]
            .iter()
            .take_while(|byte| id_byte(**byte))
            .count();
        let id = &text[id_start..id_start + id_len];
        let valid = id.strip_prefix("int-").is_some_and(|number| {
            !number.is_empty()
                && !number.starts_with('0')
                && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if valid {
            markers.insert(follow_up_issue_marker(id));
        }
    }
    markers
}

/// r6（N2）：一次 forge 回應 → follow_up_issue_checks 的 (fetch, http_status)。
pub fn follow_up_fetch_kind(
    repo: &str,
    issue: u64,
    response: &ForgeResponseKind,
    record: Option<&ForgeIssueRecord>,
) -> (FollowUpFetchKind, Option<u16>) {
    const API_PREFIX: &str = "https://api.github.com/repos/";
    match (response, record) {
        (ForgeResponseKind::Fresh, Some(record)) if record.http_status == 200 => {
            let same_repo = record
                .repository_url
                .as_deref()
                .and_then(|url| url.strip_prefix(API_PREFIX))
                .is_some_and(|url_repo| url_repo.eq_ignore_ascii_case(repo));
            if same_repo && record.number == Some(issue) {
                (FollowUpFetchKind::Fetched, Some(200))
            } else {
                (FollowUpFetchKind::Moved, Some(200))
            }
        }
        (ForgeResponseKind::NotFound, Some(record)) if matches!(record.http_status, 404 | 410) => {
            (FollowUpFetchKind::NotFound, Some(record.http_status))
        }
        _ => (FollowUpFetchKind::ForgeUnavailable, None),
    }
}

/// r5（finding 6）：readiness 的「一次 break-glass 事件」＝未沖銷 break-glass 列依 occurred_unix
/// 排序後，相鄰差 ≤ gap_secs 的最大列群（單鏈結）。
pub fn break_glass_events(
    rows: &[InterventionRecord],
    retracted: &BTreeSet<String>,
    gap_secs: u64,
) -> Vec<BTreeSet<String>> {
    let mut glass: Vec<_> = rows
        .iter()
        .filter(|row| row.kind == InterventionKind::BreakGlass && !retracted.contains(&row.id))
        .collect();
    glass.sort_by(|left, right| {
        (left.occurred_unix, &left.id).cmp(&(right.occurred_unix, &right.id))
    });
    let mut events: Vec<BTreeSet<String>> = Vec::new();
    let mut previous: Option<u64> = None;
    for row in glass {
        match (previous, events.last_mut()) {
            (Some(at), Some(event)) if row.occurred_unix - at <= gap_secs => {
                event.insert(row.id.clone());
            }
            _ => events.push(BTreeSet::from([row.id.clone()])),
        }
        previous = Some(row.occurred_unix);
    }
    events
}

/// 命令映射表中對應此動作的唯一最具體列；同等具體但候選種類不同時回傳 None。
fn command_class<'a>(
    action: &OperatorActionRecord,
    command_map: &'a [CommandClassRecord],
) -> Option<&'a CommandClassRecord> {
    let action_flags: BTreeSet<_> = action.flag_names.iter().map(String::as_str).collect();
    let matches: Vec<_> = command_map
        .iter()
        .filter(|entry| entry.command == action.command)
        .filter_map(|entry| {
            let flags: BTreeSet<_> = entry.flag_names.iter().map(String::as_str).collect();
            flags
                .is_subset(&action_flags)
                .then_some((flags.len(), entry))
        })
        .collect();
    let most_specific = matches.iter().map(|(count, _)| *count).max()?;
    let mut candidates = matches
        .into_iter()
        .filter(|(count, _)| *count == most_specific)
        .map(|(_, entry)| entry);
    let selected = candidates.next()?;
    if candidates.any(|candidate| candidate.kinds != selected.kinds) {
        return None;
    }
    Some(selected)
}

fn all_intervention_kinds() -> BTreeSet<InterventionKind> {
    counted_intervention_kinds()
        .into_iter()
        .chain(not_counted_intervention_kinds())
        .collect()
}

/// r2：decision_kind＝以 op_id 對到 decision_clock→decisions.kind 的結果（無則 None）。
pub fn classify_operator_action(
    action: &OperatorActionRecord,
    command_map: &[CommandClassRecord],
    decision_kind: Option<DecisionKind>,
) -> OperatorActionClassKind {
    if !action.mutating || action.declared_purpose.is_some() {
        return OperatorActionClassKind::NotCounted;
    }
    let Some(entry) = command_class(action, command_map) else {
        return OperatorActionClassKind::Unclassified;
    };
    if entry.kinds.is_empty() {
        return OperatorActionClassKind::NotCounted;
    }
    // owner R67（2026-11-17）：generate_select 的 candidate 選擇與最終核准同屬 workflow 設計內的
    // 主 agent 回答，兩者都依 command_map 的 FinalApproval 欄自動判為不計入。
    let approved = matches!(
        decision_kind,
        Some(
            DecisionKind::FinalApproval(_)
                | DecisionKind::DerivedApproval { .. }
                | DecisionKind::CandidateSelected { .. }
        )
    );
    if approved && entry.kinds.contains(&InterventionKind::FinalApproval) {
        return OperatorActionClassKind::NotCounted;
    }
    let mut kinds = entry.kinds.clone();
    kinds.remove(&InterventionKind::FinalApproval);
    let not_counted = not_counted_intervention_kinds();
    match kinds.iter().next() {
        Some(kind) if kinds.len() == 1 && not_counted.contains(kind) => {
            OperatorActionClassKind::NotCounted
        }
        _ => OperatorActionClassKind::Unclassified,
    }
}

/// r2：候選種類（映射不唯一或未列 → 全部計入種類＋四個不計入種類）。
pub fn candidate_intervention_kinds(
    action: &OperatorActionRecord,
    command_map: &[CommandClassRecord],
) -> BTreeSet<InterventionKind> {
    let Some(entry) = command_class(action, command_map) else {
        return all_intervention_kinds();
    };
    let counted = counted_intervention_kinds();
    let has_counted = entry.kinds.iter().any(|kind| counted.contains(kind));
    let has_not_counted = entry.kinds.iter().any(|kind| !counted.contains(kind));
    if has_counted && has_not_counted {
        all_intervention_kinds()
    } else {
        entry.kinds.clone()
    }
}

pub fn operator_audit_verdict(
    actions: &[OperatorActionRecord],
    classified_op_ids: &BTreeSet<String>,
) -> OperatorAuditVerdict {
    if actions.is_empty() {
        return OperatorAuditVerdict::Missing;
    }
    for pair in actions.windows(2) {
        if pair[1].prev_hash != pair[0].hash {
            return OperatorAuditVerdict::ChainBroken {
                at_op_id: pair[1].op_id.clone(),
            };
        }
    }
    let unclassified: Vec<String> = actions
        .iter()
        .filter(|action| action.mutating && action.declared_purpose.is_none())
        .filter(|action| !classified_op_ids.contains(&action.op_id))
        .map(|action| action.op_id.clone())
        .collect();
    if unclassified.is_empty() {
        OperatorAuditVerdict::Clean
    } else {
        OperatorAuditVerdict::Unclassified {
            op_ids: unclassified,
        }
    }
}

/// r3：actual 的值＝(count(*), max(rowid))；rowid_gap 為 Some 者另比 max(rowid)−count(*)。
pub fn witness_verdict(
    expected: &[StateWitnessRecord],
    actual: &BTreeMap<String, (u64, u64)>,
) -> Vec<WitnessVerdict> {
    let mut verdicts = Vec::new();
    let mismatch = |table: &str, kind, expected, actual| WitnessVerdict::Mismatch {
        table: table.to_owned(),
        kind,
        expected,
        actual,
    };
    for witness in expected {
        let Some(&(count, max_rowid)) = actual.get(&witness.table) else {
            verdicts.push(mismatch(
                &witness.table,
                WitnessMismatchKind::RowsRemoved,
                witness.expected_rows,
                0,
            ));
            continue;
        };
        if count > witness.expected_rows {
            verdicts.push(mismatch(
                &witness.table,
                WitnessMismatchKind::RowsAdded,
                witness.expected_rows,
                count,
            ));
        } else if count < witness.expected_rows {
            verdicts.push(mismatch(
                &witness.table,
                WitnessMismatchKind::RowsRemoved,
                witness.expected_rows,
                count,
            ));
        }
        if let Some(gap) = witness.rowid_gap {
            let observed_gap = max_rowid.saturating_sub(count);
            if observed_gap > gap {
                verdicts.push(mismatch(
                    &witness.table,
                    WitnessMismatchKind::RowidGapGrew,
                    gap,
                    observed_gap,
                ));
            }
        }
    }
    for (table, (count, _)) in actual {
        if !expected.iter().any(|witness| &witness.table == table) {
            verdicts.push(mismatch(
                table,
                WitnessMismatchKind::CounterMissing,
                0,
                *count,
            ));
        }
    }
    verdicts
}

/// r2／r3：每個 (table, row_id) 的 observed−attested，再扣 through 最大一列沖銷差額；殘差 ≠ 0 → UnattestedMutation。
pub fn mutation_audit_verdict(
    rows: &[MutationAuditRecord],
    retractions: &[MutationAuditRetractionRecord],
) -> Vec<WitnessVerdict> {
    let mut counts: BTreeMap<(&str, i64), (u64, u64)> = BTreeMap::new();
    for row in rows {
        let entry = counts.entry((row.table.as_str(), row.row_id)).or_default();
        match row.kind {
            MutationAuditKind::Observed => entry.0 += 1,
            MutationAuditKind::Attested => entry.1 += 1,
        }
    }
    let mut verdicts = Vec::new();
    for ((table, row_id), (observed, attested)) in counts {
        let retracted = retractions
            .iter()
            .filter(|retraction| retraction.table == table && retraction.row_id == row_id)
            .max_by_key(|retraction| retraction.through_audit_id)
            .map_or(0, |retraction| {
                retraction
                    .observed_count
                    .saturating_sub(retraction.attested_count)
            });
        let residual = i128::from(observed) - i128::from(attested) - i128::from(retracted);
        if residual != 0 {
            verdicts.push(WitnessVerdict::UnattestedMutation {
                table: table.to_owned(),
                row_id,
                observed,
                attested,
                retracted,
            });
        }
    }
    verdicts
}

/// r3（finding 2）：自動介入列的去重鍵（§4.13 第 4 節格式）；Consistent → None。
///
/// `epoch`＝該表 witness 基線被重設的次數；`unpaired_audit_id`＝該列最後一筆未成對 observed 的 audit_id
/// （皆由 store 推導）。新格式：`witness:{table}:e{epoch}:d{actual-expected}`、
/// `rowid:{table}:e{epoch}:{gap}`、`mutation:{table}:{row_id}:{u}`。
pub fn detection_key_for(
    verdict: &WitnessVerdict,
    epoch: i64,
    unpaired_audit_id: Option<i64>,
) -> Option<String> {
    match verdict {
        WitnessVerdict::Consistent => None,
        WitnessVerdict::Mismatch {
            table,
            kind: WitnessMismatchKind::RowidGapGrew,
            actual,
            ..
        } => Some(format!("rowid:{table}:e{epoch}:{actual}")),
        WitnessVerdict::Mismatch {
            table,
            expected,
            actual,
            ..
        } => Some(format!(
            "witness:{table}:e{epoch}:d{}",
            i128::from(*actual) - i128::from(*expected)
        )),
        WitnessVerdict::UnattestedMutation { table, row_id, .. } => {
            unpaired_audit_id.map(|u| format!("mutation:{table}:{row_id}:{u}"))
        }
        WitnessVerdict::TriggerSetDrift {
            missing,
            unexpected,
        } => Some(format!("triggers:{}", Digest::of(&(missing, unexpected)))),
        WitnessVerdict::WorktreeChanged { job, .. } => {
            Some(format!("worktree:{}:{}", job.job, job.attempt))
        }
        WitnessVerdict::OpsReceiptMismatch { op_id } => Some(format!("ops:{op_id}")),
    }
}

/// r3（finding 5）：與 SQL 觸發器 mutation_audit_rollups_balanced_only 的列內條件同義。
pub fn rollup_range_eligible(
    rows: &[MutationAuditRecord],
    first: i64,
    last: i64,
    max_audit_id: i64,
    freeze_active: bool,
) -> bool {
    if freeze_active || first > last || last >= max_audit_id {
        return false;
    }
    let in_range = |id: i64| id >= first && id <= last;
    let find = |id: i64| rows.iter().find(|row| row.audit_id == id);
    let same_target = |left: &MutationAuditRecord, right: &MutationAuditRecord| {
        left.table == right.table && left.row_id == right.row_id && left.op == right.op
    };
    rows.iter()
        .filter(|row| in_range(row.audit_id))
        .all(|row| match row.kind {
            MutationAuditKind::Observed => find(row.audit_id - 1).is_some_and(|attested| {
                in_range(attested.audit_id)
                    && attested.kind == MutationAuditKind::Attested
                    && same_target(attested, row)
            }),
            MutationAuditKind::Attested => find(row.audit_id + 1).is_some_and(|observed| {
                in_range(observed.audit_id)
                    && observed.kind == MutationAuditKind::Observed
                    && same_target(observed, row)
            }),
        })
}

/// r2：同一 job 的 AgentExited 與 BeforeHarvest 摘要必須相同；缺任一 → WorktreeChanged（fail-closed）。
pub fn worktree_digest_verdict(rows: &[WorktreeDigestRecord]) -> Vec<WitnessVerdict> {
    // 依 job 首次出現的順序輸出。與 max_by_key 相同，序號相同時取最後一列。
    let mut index = BTreeMap::new();
    let mut jobs = Vec::new();
    for row in rows {
        let position = *index.entry(&row.job).or_insert_with(|| {
            jobs.push((&row.job, None, None));
            jobs.len() - 1
        });
        let (_, exited, harvest) = &mut jobs[position];
        let latest = match row.checkpoint {
            JobCheckpointKind::BeforeAgent => continue,
            JobCheckpointKind::AgentExited => exited,
            JobCheckpointKind::BeforeHarvest => harvest,
        };
        if latest.map_or(true, |prev: &WorktreeDigestRecord| {
            row.recorded_seq >= prev.recorded_seq
        }) {
            *latest = Some(row);
        }
    }
    jobs.into_iter()
        .filter(|(_, exited, harvest)| {
            !matches!((exited, harvest), (Some(a), Some(b))
                if a.head_commit == b.head_commit && a.tree_digest == b.tree_digest)
        })
        .map(|(job, _, _)| WitnessVerdict::WorktreeChanged {
            job: job.clone(),
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        })
        .collect()
}

/// r2：每個已簽收 op_id 的行 hash 必須等於 receipt.head_hash。
pub fn ops_receipt_verdict(
    actions: &[OperatorActionRecord],
    receipts: &[OpsChainReceipt],
) -> Vec<WitnessVerdict> {
    receipts
        .iter()
        .filter(|receipt| {
            !actions
                .iter()
                .any(|action| action.op_id == receipt.op_id && action.hash == receipt.head_hash)
        })
        .map(|receipt| WitnessVerdict::OpsReceiptMismatch {
            op_id: receipt.op_id.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measurement::tests::sample_freeze;
    use crate::measurement::{cohort_item_key, TAXONOMY_REVISION};

    fn record(id: &str, kind: InterventionKind) -> InterventionRecord {
        InterventionRecord {
            id: id.into(),
            claim: Some(ClaimId::from("claim")),
            freeze: None,
            taxonomy_revision: TAXONOMY_REVISION.into(),
            kind,
            source: InterventionSourceKind::MainAgentDeclared,
            actions: BTreeSet::new(),
            detail: NonEmptyString::new("detail").unwrap(),
            decision: None,
            op_id: None,
            signoff: None,
            detection_key: None,
            occurred_unix: 10_000,
            recorded_unix: 10_100,
            recorded_seq: Seq(1),
        }
    }

    fn break_glass(id: &str, occurred: u64) -> InterventionRecord {
        let mut row = record(id, InterventionKind::BreakGlass);
        row.claim = None;
        row.actions = BTreeSet::from([InterventionActionKind::ManualRestart]);
        row.occurred_unix = occurred;
        row.recorded_unix = occurred;
        row
    }

    #[test]
    fn counted_and_not_counted_kinds_partition_taxonomy() {
        let counted = counted_intervention_kinds();
        let not_counted = not_counted_intervention_kinds();
        assert_eq!(counted.len(), 9);
        assert_eq!(counted[0], InterventionKind::ManualRetry);
        assert_eq!(counted[8], InterventionKind::MalfunctionDecision);
        assert_eq!(
            not_counted,
            vec![
                InterventionKind::Submission,
                InterventionKind::FinalApproval,
                InterventionKind::SpecQuestionAnswer,
                InterventionKind::UnqualifiedReapproval,
            ]
        );
        assert!(counted.iter().all(|kind| !not_counted.contains(kind)));
    }

    #[test]
    fn s18_1_intervention_shape_constraints() {
        let freeze = sample_freeze();
        assert_eq!(
            validate_intervention(
                &record("int-1", InterventionKind::ManualRetry),
                Some(&freeze)
            ),
            Ok(())
        );
        let mut unbound = record("int-1", InterventionKind::ManualRetry);
        unbound.claim = None;
        assert_eq!(
            validate_intervention(&unbound, Some(&freeze)),
            Err(InterventionError::ClaimRequired)
        );
        let malfunction = record("int-1", InterventionKind::MalfunctionDecision);
        assert_eq!(
            validate_intervention(&malfunction, None),
            Err(InterventionError::DecisionRequired)
        );
        let mut glass = break_glass("int-1", 10);
        glass.actions.clear();
        assert_eq!(
            validate_intervention(&glass, None),
            Err(InterventionError::BreakGlassWithoutActions)
        );
        assert_eq!(
            validate_intervention(&break_glass("int-1", 10), None),
            Ok(())
        );
        let mut stale = record("int-1", InterventionKind::ManualRetry);
        stale.taxonomy_revision = "m5-taxonomy-0".into();
        assert_eq!(
            validate_intervention(&stale, Some(&freeze)),
            Err(InterventionError::TaxonomyMismatch)
        );
        assert_eq!(
            validate_intervention(&stale, None),
            Err(InterventionError::TaxonomyMismatch)
        );
        let mut short = freeze.clone();
        short
            .counted_kinds
            .retain(|kind| *kind != InterventionKind::ManualRetry);
        assert_eq!(
            validate_intervention(
                &record("int-1", InterventionKind::ManualRetry),
                Some(&short)
            ),
            Err(InterventionError::KindNotInTaxonomy)
        );
        // 不計入四種不進計入清單（分子）。
        for kind in not_counted_intervention_kinds() {
            assert!(!freeze.counted_kinds.contains(&kind));
            assert_eq!(
                validate_intervention(&record("int-1", kind), Some(&freeze)),
                Ok(())
            );
        }
    }

    #[test]
    fn violates_direct_rescue_ignores_only_retracted_witness_rows() {
        let mut row = break_glass("int-1", 10);
        assert!(!violates_direct_rescue(&row, &BTreeSet::new()));
        row.actions.insert(InterventionActionKind::DirectWorkspace);
        assert!(violates_direct_rescue(&row, &BTreeSet::new()));
        let retracted = BTreeSet::from(["int-1".to_owned()]);
        assert!(
            violates_direct_rescue(&row, &retracted),
            "非 witness 列不可沖銷"
        );
        row.source = InterventionSourceKind::DetectedByWitness;
        assert!(!violates_direct_rescue(&row, &retracted));
    }

    fn check(
        seq: u64,
        fetch: FollowUpFetchKind,
        created: Option<u64>,
        checked: u64,
    ) -> FollowUpIssueCheckRecord {
        let answered = matches!(fetch, FollowUpFetchKind::Fetched | FollowUpFetchKind::Moved);
        FollowUpIssueCheckRecord {
            check_id: format!("fic-{seq}"),
            issue: cohort_item_key("owner/repo", "7").unwrap(),
            request: format!("req-{seq}"),
            fetch,
            http_status: match fetch {
                FollowUpFetchKind::Fetched | FollowUpFetchKind::Moved => Some(200),
                FollowUpFetchKind::NotFound => Some(404),
                FollowUpFetchKind::ForgeUnavailable => None,
            },
            is_pull_request: answered.then_some(false),
            created_unix: created.filter(|_| answered),
            author_login: answered.then(|| "owner".to_owned()),
            state: answered.then(|| "open".to_owned()),
            markers: if answered {
                BTreeSet::from([follow_up_issue_marker("int-42")])
            } else {
                BTreeSet::new()
            },
            body_digest: answered.then_some(Digest([4; 32])),
            etag: None,
            checked_unix: checked,
            recorded_seq: Seq(seq),
        }
    }

    #[test]
    fn m5_int12_follow_up_issue_verdict_table() {
        let intervention = {
            let mut row = break_glass("int-42", 10_000);
            row.recorded_unix = 50_000;
            row
        };
        let follow_up = InterventionFollowUpRecord {
            intervention: "int-42".into(),
            issue: cohort_item_key("owner/repo", "7").unwrap(),
            recorded_unix: 50_000,
            recorded_seq: Seq(1),
        };
        let authors = BTreeSet::from(["owner".to_owned()]);
        let now = 200_000;
        let verdict = |checks: &[FollowUpIssueCheckRecord]| {
            follow_up_issue_verdict(
                Some(&follow_up),
                &intervention,
                checks,
                &authors,
                86_400,
                now,
            )
        };
        let fetched = |created| check(2, FollowUpFetchKind::Fetched, Some(created), now);

        // 300 秒邊界以 occurred_unix 為準。
        assert_eq!(
            verdict(&[fetched(10_000 - 299)]),
            FollowUpIssueVerdict::Verified
        );
        assert_eq!(
            verdict(&[fetched(10_000 - 300)]),
            FollowUpIssueVerdict::Verified
        );
        assert_eq!(
            verdict(&[fetched(10_000 - 301)]),
            FollowUpIssueVerdict::CreatedBeforeIntervention
        );
        assert_eq!(
            verdict(&[fetched(20_000)]),
            FollowUpIssueVerdict::Verified,
            "不得以 recorded_unix 為基準"
        );
        assert_eq!(
            verdict(&[check(2, FollowUpFetchKind::NotFound, None, now)]),
            FollowUpIssueVerdict::NotFound
        );
        assert_eq!(
            verdict(&[check(2, FollowUpFetchKind::Moved, Some(10_000), now)]),
            FollowUpIssueVerdict::Moved
        );
        let mut pr = fetched(10_000);
        pr.is_pull_request = Some(true);
        assert_eq!(verdict(&[pr]), FollowUpIssueVerdict::NotAnIssue);
        let mut stranger = fetched(10_000);
        stranger.author_login = Some("stranger".into());
        assert_eq!(verdict(&[stranger]), FollowUpIssueVerdict::AuthorNotAllowed);
        let mut unmarked = fetched(10_000);
        unmarked.markers = BTreeSet::from([follow_up_issue_marker("int-4")]);
        assert_eq!(verdict(&[unmarked]), FollowUpIssueVerdict::MarkerMissing);
        let old = check(2, FollowUpFetchKind::Fetched, Some(10_000), now - 86_401);
        assert_eq!(verdict(&[old]), FollowUpIssueVerdict::Stale);
        assert_eq!(
            verdict(&[check(2, FollowUpFetchKind::ForgeUnavailable, None, now)]),
            FollowUpIssueVerdict::Unverifiable
        );
        assert_eq!(verdict(&[]), FollowUpIssueVerdict::Unverifiable);
        // 最新是 forge_unavailable 而前一筆 2 小時前 Verified → Verified。
        let earlier = check(2, FollowUpFetchKind::Fetched, Some(10_000), now - 7_200);
        let unavailable = check(3, FollowUpFetchKind::ForgeUnavailable, None, now);
        assert_eq!(
            verdict(&[unavailable.clone(), earlier]),
            FollowUpIssueVerdict::Verified
        );
        assert_eq!(
            follow_up_issue_verdict(None, &intervention, &[unavailable], &authors, 86_400, now),
            FollowUpIssueVerdict::Missing
        );
    }

    #[test]
    fn m5_int12_follow_up_issue_markers_table() {
        assert_eq!(follow_up_issue_marker("int-42"), "thala-int:int-42");
        assert_eq!(
            follow_up_issue_markers("fix thala-int:int-42 here"),
            BTreeSet::from(["thala-int:int-42".to_owned()])
        );
        assert!(!follow_up_issue_markers("thala-int:int-42").contains("thala-int:int-4"));
        for text in [
            "xthala-int:int-4",
            "THALA-INT:int-4",
            "thala-int:int-04",
            "thala-int:int-4x",
            "thala-int:int-0",
        ] {
            assert!(follow_up_issue_markers(text).is_empty(), "{text}");
        }
        for text in [
            "(thala-int:int-4)",
            "thala-int:int-4.",
            "title\nthala-int:int-4",
        ] {
            assert_eq!(
                follow_up_issue_markers(text),
                BTreeSet::from(["thala-int:int-4".to_owned()]),
                "{text}"
            );
        }
        assert_eq!(
            follow_up_issue_markers("thala-int:int-1 thala-int:int-2").len(),
            2
        );
    }

    fn forge_issue(status: u16, url: Option<&str>, number: Option<u64>) -> ForgeIssueRecord {
        ForgeIssueRecord {
            http_status: status,
            repository_url: url.map(str::to_owned),
            number,
            is_pull_request: None,
            created_unix: None,
            author_login: None,
            state: None,
            markers: BTreeSet::new(),
            body_digest: None,
        }
    }

    #[test]
    fn m5_int12_follow_up_fetch_kind_table() {
        let ok = forge_issue(
            200,
            Some("https://api.github.com/repos/Owner/Repo"),
            Some(7),
        );
        assert_eq!(
            follow_up_fetch_kind("owner/repo", 7, &ForgeResponseKind::Fresh, Some(&ok)),
            (FollowUpFetchKind::Fetched, Some(200))
        );
        let other_number = forge_issue(
            200,
            Some("https://api.github.com/repos/owner/repo"),
            Some(8),
        );
        assert_eq!(
            follow_up_fetch_kind(
                "owner/repo",
                7,
                &ForgeResponseKind::Fresh,
                Some(&other_number)
            ),
            (FollowUpFetchKind::Moved, Some(200))
        );
        let other_repo = forge_issue(
            200,
            Some("https://api.github.com/repos/owner/renamed"),
            Some(7),
        );
        assert_eq!(
            follow_up_fetch_kind(
                "owner/repo",
                7,
                &ForgeResponseKind::Fresh,
                Some(&other_repo)
            ),
            (FollowUpFetchKind::Moved, Some(200))
        );
        let gone = forge_issue(410, None, None);
        assert_eq!(
            follow_up_fetch_kind("owner/repo", 7, &ForgeResponseKind::NotFound, Some(&gone)),
            (FollowUpFetchKind::NotFound, Some(410))
        );
        for response in [
            ForgeResponseKind::Malformed,
            ForgeResponseKind::Transport,
            ForgeResponseKind::NotModified,
            ForgeResponseKind::Forbidden {
                retry_after_secs: None,
                reset_unix: None,
            },
            ForgeResponseKind::TooManyRequests {
                retry_after_secs: Some(1),
                reset_unix: None,
            },
        ] {
            assert_eq!(
                follow_up_fetch_kind("owner/repo", 7, &response, Some(&ok)),
                (FollowUpFetchKind::ForgeUnavailable, None),
                "{response:?}"
            );
        }
        assert_eq!(
            follow_up_fetch_kind("owner/repo", 7, &ForgeResponseKind::Fresh, None),
            (FollowUpFetchKind::ForgeUnavailable, None)
        );
    }

    #[test]
    fn m5_int17_break_glass_event_granularity() {
        let none = BTreeSet::new();
        // 同一次恢復拆成 3 列（10 分鐘內）→ 1 個事件。
        let split = [
            break_glass("int-1", 1_000),
            break_glass("int-2", 1_300),
            break_glass("int-3", 1_600),
        ];
        assert_eq!(break_glass_events(&split, &none, 1_800).len(), 1);
        // 一列多個 actions → 1 個事件。
        let mut multi = break_glass("int-4", 1_000);
        multi.actions.extend([
            InterventionActionKind::DirectDb,
            InterventionActionKind::ManualGit,
        ]);
        assert_eq!(break_glass_events(&[multi], &none, 1_800).len(), 1);
        // 相隔 2 小時的兩次 → 2 個事件。
        let apart = [
            break_glass("int-5", 1_000),
            break_glass("int-6", 1_000 + 7_200),
        ];
        assert_eq!(break_glass_events(&apart, &none, 1_800).len(), 2);
        // 主 agent 合寫一列，但第二次有 witness 自動列（偵測時刻不同）→ 2 個事件。
        let mut witness = break_glass("int-8", 1_000 + 7_200);
        witness.source = InterventionSourceKind::DetectedByWitness;
        witness.detection_key = Some("witness:jobs:e0:d1".into());
        let events = break_glass_events(
            &[break_glass("int-7", 1_000), witness.clone()],
            &none,
            1_800,
        );
        assert_eq!(events.len(), 2);
        // 已沖銷的自動列不計。
        let retracted = BTreeSet::from(["int-8".to_owned()]);
        assert_eq!(
            break_glass_events(&[break_glass("int-7", 1_000), witness], &retracted, 1_800),
            vec![BTreeSet::from(["int-7".to_owned()])]
        );
        // 非 break-glass 列不計；單鏈結跨越 gap 的鏈仍為一個事件。
        let chain = [
            break_glass("a", 0),
            break_glass("b", 1_800),
            break_glass("c", 3_600),
        ];
        assert_eq!(break_glass_events(&chain, &none, 1_800).len(), 1);
        assert!(break_glass_events(
            &[record("int-9", InterventionKind::ManualRetry)],
            &none,
            1_800
        )
        .is_empty());
    }

    fn op(
        id: &str,
        command: &str,
        flags: &[&str],
        mutating: bool,
        prev: &str,
        hash: &str,
    ) -> OperatorActionRecord {
        OperatorActionRecord {
            op_id: id.into(),
            at_unix_ms: 1,
            command: command.into(),
            flag_names: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            mutating,
            claim: None,
            declared_purpose: None,
            preflight_digest: None,
            prev_hash: prev.into(),
            hash: hash.into(),
        }
    }

    fn command_map() -> Vec<CommandClassRecord> {
        vec![
            CommandClassRecord {
                command: "exec submit".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::from([InterventionKind::Submission]),
            },
            CommandClassRecord {
                command: "exec decide".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::from([
                    InterventionKind::FinalApproval,
                    InterventionKind::SpecQuestionAnswer,
                    InterventionKind::UnqualifiedReapproval,
                    InterventionKind::MalfunctionDecision,
                ]),
            },
            CommandClassRecord {
                command: "sync-creds".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::from([InterventionKind::DataSupplement]),
            },
            CommandClassRecord {
                command: "exec trial lane open".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::new(),
            },
        ]
    }

    #[test]
    fn m5_exit_r67_candidate_selection_answer_is_not_counted() {
        // owner R67（2026-11-17）：generate_select 的「主 agent 選擇 candidate」是 workflow 設計內的正常
        // 回答，比照最終核准自動判為不計入；其他 decide（例如 BlockedResolved）維持未分類。
        let map = command_map();
        let decide = op("r67", "exec decide", &["--claim"], true, "", "h");
        let selected = DecisionKind::CandidateSelected {
            selected: crate::ids::CandidateId::from("candidate-a"),
            considered: [
                crate::ids::CandidateId::from("candidate-a"),
                crate::ids::CandidateId::from("candidate-b"),
            ]
            .into_iter()
            .collect(),
            selection_evidence: Default::default(),
            spec_version: 1,
        };
        assert_eq!(
            classify_operator_action(&decide, &map, Some(selected)),
            OperatorActionClassKind::NotCounted
        );
        assert_eq!(
            classify_operator_action(&decide, &map, None),
            OperatorActionClassKind::Unclassified
        );
    }

    #[test]
    fn classify_operator_action_follows_command_map() {
        let map = command_map();
        let classify = |action: &OperatorActionRecord, decision| {
            classify_operator_action(action, &map, decision)
        };
        assert_eq!(
            classify(&op("1", "exec status", &[], false, "", "h1"), None),
            OperatorActionClassKind::NotCounted
        );
        assert_eq!(
            classify(&op("2", "exec submit", &["--file"], true, "", "h"), None),
            OperatorActionClassKind::NotCounted
        );
        assert_eq!(
            classify(&op("3", "sync-creds", &[], true, "", "h"), None),
            OperatorActionClassKind::Unclassified
        );
        assert_eq!(
            classify(&op("4", "exec trial lane open", &[], true, "", "h"), None),
            OperatorActionClassKind::NotCounted
        );
        assert_eq!(
            classify(&op("5", "exec unknown", &[], true, "", "h"), None),
            OperatorActionClassKind::Unclassified
        );
        let decide = op("6", "exec decide", &[], true, "", "h");
        let final_approval = DecisionKind::FinalApproval(crate::decision::FinalApproval {
            work_diff: crate::ids::WorkDiffId::from("diff"),
            spec_version: 1,
            source_candidate: crate::ids::CandidateId::from("candidate"),
            ship_candidate_id: None,
        });
        assert_eq!(
            classify(&decide, Some(final_approval)),
            OperatorActionClassKind::NotCounted
        );
        assert_eq!(
            classify(
                &decide,
                Some(DecisionKind::BlockedResolved {
                    reason_resolved: "x".into()
                })
            ),
            OperatorActionClassKind::Unclassified,
            "非最終核准的 decide 不得自動不計入"
        );
        assert_eq!(
            classify(&decide, None),
            OperatorActionClassKind::Unclassified
        );
        let mut purpose = op("7", "exec-root m5 gc-readback", &[], true, "", "h");
        purpose.declared_purpose = Some("gc_readback".into());
        assert_eq!(
            classify(&purpose, None),
            OperatorActionClassKind::NotCounted
        );

        let all: BTreeSet<_> = counted_intervention_kinds()
            .into_iter()
            .chain(not_counted_intervention_kinds())
            .collect();
        assert_eq!(
            candidate_intervention_kinds(&op("8", "exec unknown", &[], true, "", "h"), &map),
            all
        );
        assert_eq!(
            candidate_intervention_kinds(&decide, &map),
            all,
            "映射不唯一 → 全部候選"
        );
        assert_eq!(
            candidate_intervention_kinds(&op("9", "sync-creds", &[], true, "", "h"), &map),
            BTreeSet::from([InterventionKind::DataSupplement])
        );
    }

    #[test]
    fn command_class_uses_flag_subsets_and_prefers_the_most_specific_match() {
        let map = vec![
            CommandClassRecord {
                command: "exec report".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::from([InterventionKind::DataSupplement]),
            },
            CommandClassRecord {
                command: "exec report".into(),
                flag_names: vec!["--finalize".into()],
                kinds: BTreeSet::new(),
            },
        ];

        let finalize_with_output = op("10", "exec report", &["--finalize", "--out"], true, "", "h");
        assert_eq!(
            command_class(&finalize_with_output, &map),
            Some(&map[1]),
            "{{--finalize, --out}} must match the --finalize mapping"
        );
        assert_eq!(
            candidate_intervention_kinds(&finalize_with_output, &map),
            BTreeSet::new()
        );

        let output_only = op("11", "exec report", &["--out"], true, "", "h");
        assert_eq!(command_class(&output_only, &map), Some(&map[0]));
        assert_eq!(
            candidate_intervention_kinds(&output_only, &map),
            BTreeSet::from([InterventionKind::DataSupplement])
        );
    }

    #[test]
    fn command_class_tied_specificity_with_different_candidates_is_ambiguous() {
        let map = vec![
            CommandClassRecord {
                command: "exec report".into(),
                flag_names: Vec::new(),
                kinds: BTreeSet::from([InterventionKind::DataSupplement]),
            },
            CommandClassRecord {
                command: "exec report".into(),
                flag_names: vec!["--finalize".into()],
                kinds: BTreeSet::new(),
            },
            CommandClassRecord {
                command: "exec report".into(),
                flag_names: vec!["--out".into()],
                kinds: BTreeSet::from([InterventionKind::Submission]),
            },
        ];
        let action = op("12", "exec report", &["--finalize", "--out"], true, "", "h");

        assert_eq!(command_class(&action, &map), None);
        assert_eq!(
            classify_operator_action(&action, &map, None),
            OperatorActionClassKind::Unclassified
        );
        assert_eq!(
            candidate_intervention_kinds(&action, &map),
            all_intervention_kinds(),
            "ambiguous mappings must use the default include-all candidate set"
        );
    }

    #[test]
    fn operator_audit_verdict_chain_and_classification() {
        assert_eq!(
            operator_audit_verdict(&[], &BTreeSet::new()),
            OperatorAuditVerdict::Missing
        );
        let chain = vec![
            op("1", "exec status", &[], false, "", "h1"),
            op("2", "sync-creds", &[], true, "h1", "h2"),
        ];
        assert_eq!(
            operator_audit_verdict(&chain, &BTreeSet::new()),
            OperatorAuditVerdict::Unclassified {
                op_ids: vec!["2".into()]
            }
        );
        assert_eq!(
            operator_audit_verdict(&chain, &BTreeSet::from(["2".to_owned()])),
            OperatorAuditVerdict::Clean
        );
        let broken = vec![
            op("1", "exec status", &[], false, "", "h1"),
            op("2", "sync-creds", &[], true, "zz", "h2"),
        ];
        assert_eq!(
            operator_audit_verdict(&broken, &BTreeSet::from(["2".to_owned()])),
            OperatorAuditVerdict::ChainBroken {
                at_op_id: "2".into()
            }
        );
    }

    #[test]
    fn witness_and_mutation_audit_verdicts() {
        let expected = vec![
            StateWitnessRecord {
                table: "decisions".into(),
                expected_rows: 3,
                rowid_gap: Some(0),
            },
            StateWitnessRecord {
                table: "evidence".into(),
                expected_rows: 2,
                rowid_gap: None,
            },
        ];
        let actual = BTreeMap::from([
            ("decisions".to_owned(), (3, 3)),
            ("evidence".to_owned(), (2, 9)),
        ]);
        assert!(witness_verdict(&expected, &actual).is_empty());
        let actual = BTreeMap::from([
            ("decisions".to_owned(), (3, 4)),
            ("evidence".to_owned(), (3, 3)),
            ("interventions".to_owned(), (1, 1)),
        ]);
        let verdicts = witness_verdict(&expected, &actual);
        assert!(verdicts.contains(&WitnessVerdict::Mismatch {
            table: "decisions".into(),
            kind: WitnessMismatchKind::RowidGapGrew,
            expected: 0,
            actual: 1,
        }));
        assert!(verdicts.contains(&WitnessVerdict::Mismatch {
            table: "evidence".into(),
            kind: WitnessMismatchKind::RowsAdded,
            expected: 2,
            actual: 3,
        }));
        assert!(verdicts.contains(&WitnessVerdict::Mismatch {
            table: "interventions".into(),
            kind: WitnessMismatchKind::CounterMissing,
            expected: 0,
            actual: 1,
        }));
        let removed = witness_verdict(
            &expected,
            &BTreeMap::from([
                ("decisions".to_owned(), (2, 2)),
                ("evidence".to_owned(), (2, 2)),
            ]),
        );
        assert_eq!(
            removed[0],
            WitnessVerdict::Mismatch {
                table: "decisions".into(),
                kind: WitnessMismatchKind::RowsRemoved,
                expected: 3,
                actual: 2,
            }
        );

        let audit = |id, row_id, op, kind| MutationAuditRecord {
            audit_id: id,
            table: "claims".into(),
            row_id,
            op,
            kind,
            facts_seq_hint: None,
        };
        let paired = vec![
            audit(1, 5, MutationOpKind::Insert, MutationAuditKind::Attested),
            audit(2, 5, MutationOpKind::Insert, MutationAuditKind::Observed),
        ];
        assert!(mutation_audit_verdict(&paired, &[]).is_empty());
        let mut direct = paired.clone();
        direct.push(audit(
            3,
            5,
            MutationOpKind::Update,
            MutationAuditKind::Observed,
        ));
        assert_eq!(
            mutation_audit_verdict(&direct, &[]),
            vec![WitnessVerdict::UnattestedMutation {
                table: "claims".into(),
                row_id: 5,
                observed: 2,
                attested: 1,
                retracted: 0,
            }]
        );
        let retraction = MutationAuditRetractionRecord {
            table: "claims".into(),
            row_id: 5,
            through_audit_id: 3,
            observed_count: 2,
            attested_count: 1,
            intervention: "int-1".into(),
            signoff: "so-1".into(),
            reason: NonEmptyString::new("運維直連").unwrap(),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        };
        assert!(mutation_audit_verdict(&direct, std::slice::from_ref(&retraction)).is_empty());
        direct.push(audit(
            4,
            5,
            MutationOpKind::Delete,
            MutationAuditKind::Observed,
        ));
        assert_eq!(
            mutation_audit_verdict(&direct, &[retraction]).len(),
            1,
            "沖銷後再被直連 → 重新報"
        );

        assert!(rollup_range_eligible(&paired, 1, 2, 3, false));
        assert!(
            !rollup_range_eligible(&paired, 1, 2, 3, true),
            "有 active 凍結"
        );
        assert!(!rollup_range_eligible(&paired, 1, 2, 2, false), "含最新列");
        assert!(
            !rollup_range_eligible(&direct, 1, 3, 9, false),
            "含未成對列"
        );
        assert!(
            !rollup_range_eligible(&paired, 2, 2, 9, false),
            "attested 在範圍外"
        );
    }

    #[test]
    fn detection_keys_follow_section_4_13_format() {
        let job = JobRef {
            job: crate::ids::JobId("job".into()),
            attempt: 2,
        };
        assert_eq!(
            detection_key_for(&WitnessVerdict::Consistent, 0, None),
            None
        );
        assert_eq!(
            detection_key_for(
                &WitnessVerdict::Mismatch {
                    table: "jobs".into(),
                    kind: WitnessMismatchKind::RowsAdded,
                    expected: 1,
                    actual: 2
                },
                0,
                None
            ),
            Some("witness:jobs:e0:d1".into())
        );
        assert_eq!(
            detection_key_for(
                &WitnessVerdict::Mismatch {
                    table: "jobs".into(),
                    kind: WitnessMismatchKind::RowidGapGrew,
                    expected: 0,
                    actual: 3
                },
                0,
                None
            ),
            Some("rowid:jobs:e0:3".into())
        );
        let mutation = WitnessVerdict::UnattestedMutation {
            table: "claims".into(),
            row_id: 5,
            observed: 2,
            attested: 1,
            retracted: 0,
        };
        assert_eq!(
            detection_key_for(&mutation, 0, Some(9)),
            Some("mutation:claims:5:9".into())
        );
        assert_eq!(detection_key_for(&mutation, 0, None), None);
        let drift = detection_key_for(
            &WitnessVerdict::TriggerSetDrift {
                missing: vec!["t".into()],
                unexpected: Vec::new(),
            },
            0,
            None,
        )
        .unwrap();
        assert!(drift.starts_with("triggers:") && drift.len() == "triggers:".len() + 64);
        assert_eq!(
            detection_key_for(
                &WitnessVerdict::WorktreeChanged {
                    job,
                    from: JobCheckpointKind::AgentExited,
                    to: JobCheckpointKind::BeforeHarvest
                },
                0,
                None
            ),
            Some("worktree:job:2".into())
        );
        assert_eq!(
            detection_key_for(
                &WitnessVerdict::OpsReceiptMismatch {
                    op_id: "op-1".into()
                },
                0,
                None
            ),
            Some("ops:op-1".into())
        );
    }

    #[test]
    fn digest_verdict_preserves_attempt_order_and_last_equal_sequence() {
        use JobCheckpointKind::*;
        let row = |attempt, checkpoint, seq, tree: &str| WorktreeDigestRecord {
            job: JobRef {
                job: crate::ids::JobId::from("job"),
                attempt,
            },
            checkpoint,
            head_commit: "head".into(),
            tree_digest: tree.into(),
            recorded_unix: 0,
            recorded_seq: Seq(seq),
        };
        let rows = [
            row(3, BeforeAgent, 1, "x"),
            row(2, BeforeHarvest, 4, "y"),
            row(1, AgentExited, 2, "x"),
            row(2, AgentExited, 3, "x"),
            row(2, AgentExited, 3, "y"),
            row(2, AgentExited, 2, "x"),
        ];
        let changed = |i: usize| WitnessVerdict::WorktreeChanged {
            job: rows[i].job.clone(),
            from: AgentExited,
            to: BeforeHarvest,
        };
        assert_eq!(worktree_digest_verdict(&rows), [changed(0), changed(2)]);
    }

    #[test]
    fn worktree_digest_and_ops_receipt_verdicts() {
        let job = JobRef {
            job: crate::ids::JobId("job".into()),
            attempt: 1,
        };
        let digest = |checkpoint, tree: &str| WorktreeDigestRecord {
            job: job.clone(),
            checkpoint,
            head_commit: "c".into(),
            tree_digest: tree.into(),
            recorded_unix: 1,
            recorded_seq: Seq(1),
        };
        let changed = WitnessVerdict::WorktreeChanged {
            job: job.clone(),
            from: JobCheckpointKind::AgentExited,
            to: JobCheckpointKind::BeforeHarvest,
        };
        assert!(worktree_digest_verdict(&[
            digest(JobCheckpointKind::BeforeAgent, "x"),
            digest(JobCheckpointKind::AgentExited, "t"),
            digest(JobCheckpointKind::BeforeHarvest, "t"),
        ])
        .is_empty());
        assert_eq!(
            worktree_digest_verdict(&[
                digest(JobCheckpointKind::AgentExited, "t"),
                digest(JobCheckpointKind::BeforeHarvest, "u")
            ]),
            vec![changed.clone()]
        );
        assert_eq!(
            worktree_digest_verdict(&[digest(JobCheckpointKind::AgentExited, "t")]),
            vec![changed]
        );

        let actions = vec![op("1", "sync-creds", &[], true, "", "h1")];
        let receipt = |id: &str, hash: &str| OpsChainReceipt {
            op_id: id.into(),
            head_hash: hash.into(),
            received_unix: 1,
            received_seq: Seq(1),
        };
        assert!(ops_receipt_verdict(&actions, &[receipt("1", "h1")]).is_empty());
        assert_eq!(
            ops_receipt_verdict(&actions, &[receipt("1", "zz"), receipt("2", "h2")]),
            vec![
                WitnessVerdict::OpsReceiptMismatch { op_id: "1".into() },
                WitnessVerdict::OpsReceiptMismatch { op_id: "2".into() },
            ]
        );
    }
}
