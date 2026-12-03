//! §7.2 定稿輸出目錄（F-RPT7）、§6.5 第 5 點 follow-up 定稿快照（F-INT15）與輸出秘密掃描（F-SEC1）。定稿鎖全數
//! 通過後才呼叫；只產生 `report.json`、`report.md`、`follow-up-issues.json` 與 `manifest.json`，主 agent 放入 out
//! 目錄的其餘檔只納入 manifest 與掃描，不改寫。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use serde::Serialize;
use sha2::{Digest as _, Sha256};
use thala_domain::digest::Digest;
use thala_domain::intervention::{
    FollowUpFetchKind, FollowUpIssueCheckRecord, FollowUpIssueVerdict,
};
use thala_domain::measurement::{CohortItemKey, CohortReportView};

const REPORT_JSON: &str = "report.json";
const REPORT_MD: &str = "report.md";
const FOLLOW_UPS: &str = "follow-up-issues.json";
const MANIFEST: &str = "manifest.json";

/// `follow-up-issues.json` 的一列：判定與判定所用讀回的快照欄位；不含 title／body 原文。
#[derive(Serialize)]
struct FollowUpSnapshot<'a> {
    intervention: &'a str,
    issue: Option<&'a CohortItemKey>,
    verdict: FollowUpIssueVerdict,
    check_id: Option<&'a str>,
    created_unix: Option<u64>,
    author_login: Option<&'a str>,
    state: Option<&'a str>,
    markers: Option<&'a BTreeSet<String>>,
    body_digest: Option<Digest>,
}

/// 寫出定稿 evidence；`checks` 須取自組報表的同一份唯讀快照。`follow-up-issues.json` 已存在（已定稿）、讀不到
/// out 目錄或任一檔命中秘密掃描 → 一個檔都不寫，Err 為拒絕理由（每列一行，只有檔名與樣式代號）。Ok 為 manifest
/// 所列檔數（整合測試需從 crate 外呼叫）。
pub fn write_evidence(
    out_dir: &Path,
    report: &CohortReportView,
    checks: &[FollowUpIssueCheckRecord],
    report_md: &str,
) -> Result<usize, Vec<String>> {
    if fs::symlink_metadata(out_dir.join(MANIFEST)).is_ok() {
        return Err(vec![format!(
            "{MANIFEST} 已存在：定稿後不重判（含 follow-up-issues.json）"
        )]);
    }
    let mut produced = vec![
        (REPORT_JSON, json_bytes(report)?),
        (REPORT_MD, text_bytes(report_md)),
        (FOLLOW_UPS, json_bytes(&follow_up_snapshot(report, checks))?),
    ];
    // 相對路徑 → (sha256, 命中代號)；產生的檔取代 out 目錄內的同名舊檔。
    let mut files = BTreeMap::new();
    collect_existing(out_dir, "", &mut files).map_err(|error| vec![error])?;
    for (name, bytes) in &produced {
        files.insert((*name).to_owned(), (sha256_hex(bytes), secret_scan(bytes)));
    }
    let manifest: BTreeMap<&str, &str> = files
        .iter()
        .map(|(path, (digest, _))| (path.as_str(), digest.as_str()))
        .collect();
    let manifest = json_bytes(&manifest)?;
    let manifest_hits = secret_scan(&manifest);
    let mut refusals: Vec<String> = files
        .iter()
        .map(|(path, (_, hits))| (path.as_str(), hits))
        .chain([(MANIFEST, &manifest_hits)])
        .filter(|(_, hits)| !hits.is_empty())
        .map(|(path, hits)| {
            // 檔名本身命中時不印檔名。
            let shown = if secret_scan(path.as_bytes()).is_empty() {
                path
            } else {
                "（檔名命中，不印）"
            };
            format!("secret_scan {shown}: {}", hits.join(","))
        })
        .collect();
    if !refusals.is_empty() {
        refusals.sort();
        return Err(refusals);
    }
    let count = files.len();
    produced.push((MANIFEST, manifest));
    for (name, bytes) in &produced {
        replace_file(out_dir, name, bytes).map_err(|_| vec![format!("{name} 寫入失敗")])?;
    }
    Ok(count)
}

/// §6.5 第 5 點：每筆 follow-up 的判定與判定所用讀回（與 `follow_up_issue_verdict` 同一筆：該 issue 最近一筆有
/// HTTP 回應者）；依 intervention 排序。
fn follow_up_snapshot<'a>(
    report: &'a CohortReportView,
    checks: &'a [FollowUpIssueCheckRecord],
) -> Vec<FollowUpSnapshot<'a>> {
    let mut rows: Vec<_> = report
        .follow_up_issues
        .iter()
        .map(|(intervention, issue, verdict, _)| {
            let check = issue.as_ref().and_then(|issue| {
                checks
                    .iter()
                    .filter(|check| {
                        &check.issue == issue && check.fetch != FollowUpFetchKind::ForgeUnavailable
                    })
                    .max_by_key(|check| check.recorded_seq)
            });
            FollowUpSnapshot {
                intervention,
                issue: issue.as_ref(),
                verdict: *verdict,
                check_id: check.map(|check| check.check_id.as_str()),
                created_unix: check.and_then(|check| check.created_unix),
                author_login: check.and_then(|check| check.author_login.as_deref()),
                state: check.and_then(|check| check.state.as_deref()),
                markers: check.map(|check| &check.markers),
                body_digest: check.and_then(|check| check.body_digest),
            }
        })
        .collect();
    rows.sort_by(|left, right| left.intervention.cmp(right.intervention));
    rows
}

/// out 目錄下既有的一般檔（遞迴、不跟隨 symlink；頂層 manifest.json 與本次產生的檔除外）。相對路徑一律 `/` 分隔；
/// 讀取失敗或檔名非 UTF-8 → Err（fail-closed，不略過）。
fn collect_existing(
    directory: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, (String, Vec<&'static str>)>,
) -> Result<(), String> {
    let unreadable = |relative: &str| {
        if relative.is_empty() {
            "out 目錄讀取失敗".to_owned()
        } else {
            format!("{relative} 讀取失敗")
        }
    };
    for entry in fs::read_dir(directory).map_err(|_| unreadable(prefix))? {
        let entry = entry.map_err(|_| unreadable(prefix))?;
        let Ok(name) = entry.file_name().into_string() else {
            return Err("out 目錄含非 UTF-8 檔名".to_owned());
        };
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if prefix.is_empty()
            && (relative == ".git"
                || [REPORT_JSON, REPORT_MD, FOLLOW_UPS, MANIFEST]
                    .iter()
                    .any(|name| relative == format!(".{name}.tmp")))
        {
            continue;
        }
        // DirEntry::file_type 不跟隨 symlink。
        let kind = entry.file_type().map_err(|_| unreadable(&relative))?;
        if kind.is_dir() {
            collect_existing(&entry.path(), &relative, files)?;
        } else if kind.is_file()
            && !(prefix.is_empty()
                && [REPORT_JSON, REPORT_MD, FOLLOW_UPS, MANIFEST].contains(&relative.as_str()))
        {
            let bytes = fs::read(entry.path()).map_err(|_| unreadable(&relative))?;
            files.insert(relative, (sha256_hex(&bytes), secret_scan(&bytes)));
        }
    }
    Ok(())
}

/// 同目錄暫存檔＋rename。
fn replace_file(out_dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = out_dir.join(format!(".{name}.tmp"));
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, out_dir.join(name))
}

/// 依型別宣告的欄位序序列化（pretty），結尾換行。
fn json_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, Vec<String>> {
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|_| vec!["定稿輸出序列化失敗".to_owned()])?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn text_bytes(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    bytes
}

fn sha256_hex(bytes: &[u8]) -> String {
    Digest(Sha256::digest(bytes).into()).to_string()
}

/// F-SEC1：沿用 WP14c TOKEN 樣式語意（不分大小寫）另加 GitHub token、PEM 標頭與個人絕對路徑；回傳命中的樣式代號
/// （代號本身不會命中）。R01 `sk-ant-`、R02 `sk-proj-`、R03 `sk-` 後接至少 16 個 `[a-z0-9_-]`、R04 獨立字詞
/// bearer、R05 `ghp_`、R06 `github_pat_`、R07 `-----BEGIN`、R08 個人家目錄的絕對路徑。整合測試需從 crate 外呼叫。
pub fn secret_scan(bytes: &[u8]) -> Vec<&'static str> {
    let text = bytes.to_ascii_lowercase();
    [
        ("R01", contains(&text, b"sk-ant-")),
        ("R02", contains(&text, b"sk-proj-")),
        ("R03", long_sk_token(&text)),
        ("R04", bearer_word(&text)),
        ("R05", contains(&text, b"ghp_")),
        ("R06", contains(&text, b"github_pat_")),
        ("R07", contains(&text, b"-----begin")),
        ("R08", personal_path(&text)),
    ]
    .into_iter()
    .filter_map(|(code, hit)| hit.then_some(code))
    .collect()
}

fn positions<'a>(text: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    text.windows(needle.len())
        .enumerate()
        .filter(move |(_, window)| *window == needle)
        .map(|(index, _)| index)
}

fn contains(text: &[u8], needle: &[u8]) -> bool {
    positions(text, needle).next().is_some()
}

fn long_sk_token(text: &[u8]) -> bool {
    positions(text, b"sk-").any(|start| {
        text[start + 3..]
            .iter()
            .take_while(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(**byte, b'_' | b'-')
            })
            .count()
            >= 16
    })
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn bearer_word(text: &[u8]) -> bool {
    positions(text, b"bearer").any(|start| {
        let before = start.checked_sub(1).map(|index| text[index]);
        let after = text.get(start + 6).copied();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')
}

/// 絕對路徑起點：前一字元不是路徑名稱字元（文字開頭、引號、空白、`=`、斜線等），所以相對路徑中段的同名目錄不算。
fn starts_absolute(text: &[u8], start: usize) -> bool {
    !start
        .checked_sub(1)
        .is_some_and(|index| is_name(text[index]))
}

/// 個人家目錄的絕對路徑：POSIX 家目錄根（Linux 的 home、macOS 的 Users）或 Windows 磁碟根的 Users 目錄之下再接一段
/// 名稱（Windows 形式含 JSON 跳脫的雙反斜線）；輸入已轉小寫。樣式字串以拼接產生，原始碼本身不出現這些路徑前綴
/// （R-21）。
fn personal_path(text: &[u8]) -> bool {
    let unix = [concat!("/ho", "me/"), concat!("/us", "ers/")];
    let posix = unix.iter().any(|root| {
        positions(text, root.as_bytes()).any(|start| {
            starts_absolute(text, start)
                && text.get(start + root.len()).copied().is_some_and(is_name)
        })
    });
    let users = concat!("us", "ers").as_bytes();
    let windows = positions(text, users).any(|start| {
        let before = &text[..start];
        let drive = before
            .strip_suffix(b"\\")
            .map(|rest| rest.strip_suffix(b"\\").unwrap_or(rest))
            .or_else(|| before.strip_suffix(b"/"))
            .and_then(|rest| rest.strip_suffix(b":"))
            .is_some_and(|rest| {
                rest.last().is_some_and(u8::is_ascii_lowercase)
                    && starts_absolute(rest, rest.len() - 1)
            });
        let after = &text[start + users.len()..];
        let name = after
            .strip_prefix(b"\\\\")
            .or_else(|| after.strip_prefix(b"\\"))
            .or_else(|| after.strip_prefix(b"/"))
            .and_then(|rest| rest.first())
            .copied()
            .is_some_and(is_name);
        drive && name
    });
    posix || windows
}
