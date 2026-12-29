//! §7.2 定稿輸出目錄（F-RPT7）、§6.5 第 5 點 follow-up 定稿快照（F-INT15）與輸出秘密掃描（F-SEC1）。定稿鎖全數
//! 通過後才呼叫；只產生 `report.json`、`report.md`、`follow-up-issues.json` 與 `manifest.json`，主 agent 放入 out
//! 目錄的其餘檔只納入 manifest 與掃描，不改寫。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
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
        refusals.sort_unstable();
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
            let result = File::open(entry.path())
                .and_then(scan_file)
                .map_err(|_| unreadable(&relative))?;
            files.insert(relative, result);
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
    let mut scan = SecretScan::default();
    scan.check(bytes, 0..bytes.len());
    scan.codes()
}

// R03 最長需看 3 + 16 個位元組。R08 以 Windows 磁碟機冒號判讀時需回看兩個位元組。
const LOOK_AHEAD: usize = 3 + 16 - 1;
const LOOK_BEHIND: usize = 2;

fn scan_file(mut input: impl Read) -> std::io::Result<(String, Vec<&'static str>)> {
    let mut hash = Sha256::new();
    let mut scan = SecretScan::default();
    let mut buffer = [0; 32 * 1024];
    let mut kept = 0;
    let mut start = 0;
    loop {
        let count = match input.read(&mut buffer[kept..]) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            scan.check(&buffer[..kept], start..kept);
            break;
        }
        let len = kept + count;
        hash.update(&buffer[kept..len]);
        // 區塊結尾可能還有樣式或字詞未讀完，等讀到下一段或檔尾再判定。
        let end = len.saturating_sub(LOOK_AHEAD);
        scan.check(&buffer[..len], start..end);
        let from = end.saturating_sub(LOOK_BEHIND);
        buffer.copy_within(from..len, 0);
        kept = len - from;
        start = end - from;
    }
    Ok((Digest(hash.finalize().into()).to_string(), scan.codes()))
}

#[derive(Default)]
struct SecretScan {
    hits: [bool; 8],
}

impl SecretScan {
    fn codes(self) -> Vec<&'static str> {
        ["R01", "R02", "R03", "R04", "R05", "R06", "R07", "R08"]
            .into_iter()
            .zip(self.hits)
            .filter_map(|(code, hit)| hit.then_some(code))
            .collect()
    }

    fn check(&mut self, text: &[u8], starts: std::ops::Range<usize>) {
        // 結果依規則編號輸出，掃描中的命中次序不影響結果。仍讀完檔案並計算摘要。
        use memchr::memchr3_iter;
        if starts.is_empty() || self.hits.iter().all(|hit| *hit) {
            return;
        }
        let bytes = &text[starts.clone()];
        // 起始字元密集時直接逐位元組判定，避免迭代器反覆搜尋相鄰位置。
        // 每段只看開頭決定走法，兩條路都會檢查整段。
        let dense = bytes.len() < 64
            || bytes[..64]
                .iter()
                .filter(|b| {
                    matches!(
                        b.to_ascii_lowercase(),
                        b's' | b'b' | b'g' | b'-' | b'/' | b':'
                    )
                })
                .count()
                >= 8;
        if dense {
            for start in starts {
                self.check_at(text, start);
            }
        } else {
            for offset in memchr3_iter(b's', b'b', b'g', bytes)
                .chain(memchr3_iter(b'S', b'B', b'G', bytes))
                .chain(memchr3_iter(b'-', b'/', b':', bytes))
            {
                self.check_at(text, starts.start + offset);
            }
        }
    }
    #[inline(always)]
    fn check_at(&mut self, text: &[u8], start: usize) {
        let hits = &mut self.hits;
        let rest = &text[start..];
        match rest[0].to_ascii_lowercase() {
            b's' if begins(rest, b"sk-") => {
                hits[0] |= begins(&rest[3..], b"ant-");
                hits[1] |= begins(&rest[3..], b"proj-");
                hits[2] |= rest
                    .get(3..=LOOK_AHEAD)
                    .is_some_and(|s| s.iter().all(|&b| is_word(b) || b == b'-'));
            }
            b'b' if begins(rest, b"bearer") => {
                hits[3] |= (start == 0 || !is_word(text[start - 1]))
                    && !rest.get(6).copied().is_some_and(is_word);
            }
            b'g' => match rest.get(1) {
                Some(b'h' | b'H') => hits[4] |= begins(rest, b"ghp_"),
                Some(b'i' | b'I') => hits[5] |= begins(rest, b"github_pat_"),
                _ => {}
            },
            b'-' if matches!(rest.get(5), Some(b'b' | b'B')) => {
                hits[6] |= begins(rest, b"-----begin")
            }
            b'/' if starts_absolute(text, start) => {
                hits[7] |= [concat!("/ho", "me/"), concat!("/us", "ers/")]
                    .iter()
                    .any(|root| {
                        begins(rest, root.as_bytes())
                            && rest.get(root.len()).copied().is_some_and(is_name)
                    });
            }
            b':' if start > 0
                && text[start - 1].is_ascii_alphabetic()
                && starts_absolute(text, start - 1) =>
            {
                // 兩處分隔符都接受斜線、反斜線或 JSON 跳脫的雙反斜線。
                hits[7] |= after_separator(&rest[1..])
                    .filter(|s| begins(s, b"users"))
                    .and_then(|s| after_separator(&s[5..]))
                    .and_then(|s| s.first())
                    .copied()
                    .is_some_and(is_name);
            }
            _ => {}
        }
    }
}

fn begins(text: &[u8], prefix: &[u8]) -> bool {
    text.get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
}

fn after_separator(text: &[u8]) -> Option<&[u8]> {
    text.strip_prefix(b"\\\\")
        .or_else(|| text.strip_prefix(b"\\"))
        .or_else(|| text.strip_prefix(b"/"))
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_name(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b'.' | b'-')
}

// 相對路徑中段的同名目錄不算。
fn starts_absolute(text: &[u8], start: usize) -> bool {
    start == 0 || !is_name(text[start - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_digest_and_patterns_span_short_reads() {
        let all = [
            " .Sk",
            "-aNt- ",
            "sK",
            "-PRoj- ",
            "SK",
            "-",
            &"a1_-".repeat(4),
            " Bear",
            "er ",
            "Gh",
            "P_ ",
            "GiTHuB",
            "_Pat_ ",
            "-----",
            "begIN ",
            "D:",
            r"\\Us",
            r"ers\\",
            "name",
        ]
        .concat();
        let none = [
            "xBea",
            "rer bear",
            "er_ xD:",
            r"\\Us",
            r"ers\\",
            "name rel/ho",
            "me/user sk",
            "-",
            &"a".repeat(15),
        ]
        .concat();
        for (s, codes) in [
            (
                all,
                vec!["R01", "R02", "R03", "R04", "R05", "R06", "R07", "R08"],
            ),
            (none, vec![]),
            (["/Us", "ers/."].concat(), vec!["R08"]),
            (["BEAR", "ER"].concat(), vec!["R04"]),
            ([" sk", "-", &"0".repeat(16)].concat(), vec!["R03"]),
        ] {
            let mut bytes = vec![0xff; 27];
            bytes.extend_from_slice(s.as_bytes());
            let digest = sha256_hex(&bytes);
            assert_eq!(secret_scan(&bytes), codes);
            for i in 0..=bytes.len() {
                let (left, right) = bytes.split_at(i);
                let (hash, found) = scan_file(left.chain(right)).unwrap();
                assert_eq!(hash, digest);
                assert_eq!(found, codes, "分段位置 {i}");
            }
        }
    }

    #[test]
    fn evidence_checks_late_matches_after_dense_and_sparse_prefixes() {
        for byte in [b's', b'-', b'0', 0xff] {
            let mut text = vec![byte; 65530];
            text.extend_from_slice(b" BEARER ");
            let (hash, codes) = scan_file(text.as_slice()).unwrap();
            assert_eq!(hash, sha256_hex(&text));
            assert_eq!(codes, vec!["R04"]);
        }
    }

    #[test]
    fn evidence_read_error_after_match_still_fails() {
        let mut bytes = vec![0; 100_000];
        bytes[32765..32771].copy_from_slice(b"BEARER");
        let (hash, found) = scan_file(&bytes[..]).unwrap();
        assert_eq!(found, ["R04"]);
        assert_eq!(hash, sha256_hex(&bytes));
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::UnexpectedEof.into())
            }
        }
        let error = scan_file(bytes.as_slice().chain(Broken)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    }
}
