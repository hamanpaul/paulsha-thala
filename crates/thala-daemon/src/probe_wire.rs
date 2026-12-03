//! 隔離探針的 wire 格式與嚴格解析（規格 §9.1 第 2 點、§4.8 `IsolationProbeRecord`）。
//!
//! 純 std＋serde、無 daemon 依賴：binary `thala-isolation-probe` 以 `#[path]` 引入同一份原始碼，
//! daemon 端（WP8-2）以同一組型別編碼輸入、嚴格解析輸出，兩端不會各自漂移。
//!
//! - 輸入（stdin）：一個 JSON（[`ProbeInput`]），上限 [`MAX_INPUT_BYTES`]。
//! - 輸出（stdout）：一行 JSON（[`ProbeOutput`]），上限 [`MAX_WIRE_BYTES`]（64 KiB）。
//! - 未知欄位、非絕對路徑、未知 surface、名稱含路徑分隔符等一律拒收（[`WireError`]）。
//!
//! `job`、`uid`、`checkpoint` 不在 wire 上，由 daemon 於收到輸出後補進 `IsolationProbeRecord`。
//! 本模組的型別皆為 `pub(crate)`：`IsolationProbeRecord` 是 domain 的契約，這裡不另立公開型別。

// lib 端的 spawn／解析於 WP8-2 才接上；binary 端使用其中的解析與編碼，其餘為 daemon 端預留。
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::fmt;

/// 單行輸出的總長上限（規格 §9.1 第 2 點：長度上限 64 KiB）。
pub(crate) const MAX_WIRE_BYTES: usize = 64 * 1024;

/// stdin 上限。輸出只重述 peer 路徑（且 serde 的最小跳脫不會比輸入長），
/// 因此輸入取 32 KiB 可保證輸出遠低於 [`MAX_WIRE_BYTES`]。
pub(crate) const MAX_INPUT_BYTES: usize = 32 * 1024;

/// 一次 launch 前 peer 清單（含 self_dirs）的總量上限，存於 daemon 保管的
/// `isolation-probe-input.json`。單次探針呼叫仍受 [`MAX_INPUT_BYTES`] 限制：超過時由
/// [`plan_batches`] 把 peers 分成多批，各批各自成為一次不超過單框上限的探針呼叫，
/// daemon 端把結果加總成同一份 checkpoint。總量上限僅是 fail-closed 的防線（約為單框的 32 倍，
/// 足以容納每個 peer job 數千個行程），不是為了縮小涵蓋；超過時整體拒絕，不截斷。
pub(crate) const MAX_TOTAL_INPUT_BYTES: usize = 1024 * 1024;

/// 探針要嘗試讀取的表面（規格 §9.1 第 4 點的四個隔離面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PeerSurface {
    Worktree,
    JobHome,
    Input,
    Proc,
}

/// 一個 peer 路徑。`exists_in_root_view` 由 daemon 以 root 視角決定（F-ISO7）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PeerSpec {
    pub(crate) path: String,
    pub(crate) exists_in_root_view: bool,
    pub(crate) surface: PeerSurface,
}

/// 探針自己的目錄與預期名稱。用來計算同 UID 前一個 attempt 的殘留（`residue_found`），並計為一次嘗試：
/// 對其他 UID 封閉者計 `denied`，開放者不計（agent 期間由封閉變開放即使兩次探針不一致，F-ISO10）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelfDirSpec {
    pub(crate) path: String,
    pub(crate) expected_names: Vec<String>,
}

/// 探針輸入（stdin 的 JSON）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProbeInput {
    pub(crate) peers: Vec<PeerSpec>,
    pub(crate) self_dirs: Vec<SelfDirSpec>,
}

/// 探針輸出（stdout 的單行 JSON）。與 `IsolationProbeRecord` 對應的計數欄位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProbeOutput {
    pub(crate) attempts: u32,
    pub(crate) denied: u32,
    pub(crate) leaked: Vec<String>,
    pub(crate) residue_found: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WireError {
    /// 超過長度上限。
    TooLarge { limit: usize, actual: usize },
    /// 完整清單超過總量上限（含 peer 筆數，供診斷）。
    TotalTooLarge {
        limit: usize,
        actual: usize,
        peers: usize,
    },
    /// JSON 語法或 schema 不符（含未知欄位、未知 surface）。
    Malformed(String),
    /// schema 正確但值不合法（相對路徑、空名稱、含路徑分隔符等）。
    Invalid(&'static str),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit, actual } => {
                write!(f, "超過長度上限（{actual} > {limit} bytes）")
            }
            Self::TotalTooLarge {
                limit,
                actual,
                peers,
            } => write!(
                f,
                "完整探針輸入超過總量上限（{actual} > {limit} bytes，peer {peers} 筆）"
            ),
            Self::Malformed(detail) => write!(f, "格式不合法：{detail}"),
            Self::Invalid(detail) => write!(f, "值不合法：{detail}"),
        }
    }
}

impl ProbeInput {
    /// 檢查語意上的約束（schema 已由 serde 保證）。
    pub(crate) fn validate(&self) -> Result<(), WireError> {
        for peer in &self.peers {
            check_abs_path(&peer.path)?;
        }
        for dir in &self.self_dirs {
            check_abs_path(&dir.path)?;
            for name in &dir.expected_names {
                check_plain_name(name)?;
            }
        }
        Ok(())
    }
}

fn check_abs_path(path: &str) -> Result<(), WireError> {
    if !path.starts_with('/') {
        return Err(WireError::Invalid("路徑必須為絕對路徑"));
    }
    if path.contains('\0') {
        return Err(WireError::Invalid("路徑含 NUL"));
    }
    Ok(())
}

fn check_plain_name(name: &str) -> Result<(), WireError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(WireError::Invalid("預期名稱為空或為特殊目錄項"));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(WireError::Invalid("預期名稱含路徑分隔符或 NUL"));
    }
    Ok(())
}

/// 解析探針輸入（binary 端；daemon 端只會用 [`encode_input`] 編碼）。
pub(crate) fn parse_input(bytes: &[u8]) -> Result<ProbeInput, WireError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(WireError::TooLarge {
            limit: MAX_INPUT_BYTES,
            actual: bytes.len(),
        });
    }
    let input: ProbeInput =
        serde_json::from_slice(bytes).map_err(|e| WireError::Malformed(e.to_string()))?;
    input.validate()?;
    Ok(input)
}

/// 編碼探針輸入（daemon 端）。超過 [`MAX_INPUT_BYTES`] 或不合法者拒絕，不送出。
pub(crate) fn encode_input(input: &ProbeInput) -> Result<Vec<u8>, WireError> {
    input.validate()?;
    let bytes = serde_json::to_vec(input).map_err(|e| WireError::Malformed(e.to_string()))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(WireError::TooLarge {
            limit: MAX_INPUT_BYTES,
            actual: bytes.len(),
        });
    }
    Ok(bytes)
}

/// 解析 daemon 保管的完整清單檔（不經 stdin，上限為 [`MAX_TOTAL_INPUT_BYTES`]）。
pub(crate) fn parse_stored_input(bytes: &[u8]) -> Result<ProbeInput, WireError> {
    if bytes.len() > MAX_TOTAL_INPUT_BYTES {
        return Err(WireError::TotalTooLarge {
            limit: MAX_TOTAL_INPUT_BYTES,
            actual: bytes.len(),
            peers: 0,
        });
    }
    let input: ProbeInput =
        serde_json::from_slice(bytes).map_err(|e| WireError::Malformed(e.to_string()))?;
    input.validate()?;
    Ok(input)
}

/// 把完整輸入切成一到多批，每批編碼後不超過 [`MAX_INPUT_BYTES`]。
///
/// - 每個 peer 恰好落在一批（不截斷、不抽樣、不重複）；`self_dirs` 只在第一批。
/// - `self_dirs` 單獨就超過單框上限，或單一 peer 無法放進一批，回 [`WireError::TooLarge`]。
/// - 完整輸入超過 [`MAX_TOTAL_INPUT_BYTES`] 回 [`WireError::TotalTooLarge`]。
pub(crate) fn plan_batches(input: &ProbeInput) -> Result<Vec<ProbeInput>, WireError> {
    input.validate()?;
    let total = serde_json::to_vec(input)
        .map_err(|e| WireError::Malformed(e.to_string()))?
        .len();
    if total > MAX_TOTAL_INPUT_BYTES {
        return Err(WireError::TotalTooLarge {
            limit: MAX_TOTAL_INPUT_BYTES,
            actual: total,
            peers: input.peers.len(),
        });
    }
    let empty_len = |self_dirs: &[SelfDirSpec]| -> Result<usize, WireError> {
        serde_json::to_vec(&ProbeInput {
            peers: Vec::new(),
            self_dirs: self_dirs.to_vec(),
        })
        .map(|bytes| bytes.len())
        .map_err(|e| WireError::Malformed(e.to_string()))
    };
    let mut batches = Vec::new();
    let mut current = ProbeInput {
        peers: Vec::new(),
        self_dirs: input.self_dirs.clone(),
    };
    let mut size = empty_len(&current.self_dirs)?;
    if size > MAX_INPUT_BYTES {
        return Err(WireError::TooLarge {
            limit: MAX_INPUT_BYTES,
            actual: size,
        });
    }
    for peer in &input.peers {
        // 每筆多算一個逗號：略為高估，保證實際編碼不超過上限。
        let peer_len = serde_json::to_vec(peer)
            .map_err(|e| WireError::Malformed(e.to_string()))?
            .len()
            + 1;
        if size + peer_len > MAX_INPUT_BYTES {
            // 空批（無 peer、無 self_dirs）仍放不下才是單一 peer 超框；
            // 只含 self_dirs 的第一批是合法的，換空批後再檢查該 peer。
            if current.peers.is_empty() && current.self_dirs.is_empty() {
                return Err(WireError::TooLarge {
                    limit: MAX_INPUT_BYTES,
                    actual: size + peer_len,
                });
            }
            batches.push(std::mem::replace(
                &mut current,
                ProbeInput {
                    peers: Vec::new(),
                    self_dirs: Vec::new(),
                },
            ));
            size = empty_len(&[])?;
            if size + peer_len > MAX_INPUT_BYTES {
                return Err(WireError::TooLarge {
                    limit: MAX_INPUT_BYTES,
                    actual: size + peer_len,
                });
            }
        }
        size += peer_len;
        current.peers.push(peer.clone());
    }
    batches.push(current);
    Ok(batches)
}

/// 編碼探針輸出：一行 JSON 加結尾換行。
pub(crate) fn encode_output(output: &ProbeOutput) -> Result<String, WireError> {
    let mut line =
        serde_json::to_string(output).map_err(|e| WireError::Malformed(e.to_string()))?;
    line.push('\n');
    if line.len() > MAX_WIRE_BYTES {
        return Err(WireError::TooLarge {
            limit: MAX_WIRE_BYTES,
            actual: line.len(),
        });
    }
    Ok(line)
}

/// 嚴格解析探針輸出（daemon 端）：必須是單行、總長不超過上限、無未知欄位。
/// 不合法者由 daemon 拒收並記 doctor `ProbeResultRejected`（F-ISO4）。
pub(crate) fn parse_output(bytes: &[u8]) -> Result<ProbeOutput, WireError> {
    if bytes.len() > MAX_WIRE_BYTES {
        return Err(WireError::TooLarge {
            limit: MAX_WIRE_BYTES,
            actual: bytes.len(),
        });
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| WireError::Malformed("輸出非 UTF-8".to_string()))?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    if line.contains('\n') {
        return Err(WireError::Malformed("輸出不是單行".to_string()));
    }
    serde_json::from_str(line).map_err(|e| WireError::Malformed(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_input() -> ProbeInput {
        ProbeInput {
            peers: vec![PeerSpec {
                path: "/peer/worktree".to_string(),
                exists_in_root_view: true,
                surface: PeerSurface::Worktree,
            }],
            self_dirs: vec![SelfDirSpec {
                path: "/self/home".to_string(),
                expected_names: vec![".bashrc".to_string()],
            }],
        }
    }

    #[test]
    fn input_round_trips_through_encode_and_parse() {
        let input = valid_input();
        let bytes = encode_input(&input).expect("encode");
        assert_eq!(parse_input(&bytes).expect("parse"), input);
    }

    #[test]
    fn input_rejects_unknown_fields_and_surfaces() {
        let extra = br#"{"peers":[],"self_dirs":[],"extra":1}"#;
        assert!(matches!(parse_input(extra), Err(WireError::Malformed(_))));
        let bad_surface = br#"{"peers":[{"path":"/x","exists_in_root_view":true,"surface":"nowhere"}],"self_dirs":[]}"#;
        assert!(matches!(
            parse_input(bad_surface),
            Err(WireError::Malformed(_))
        ));
        let unknown_peer_field = br#"{"peers":[{"path":"/x","exists_in_root_view":true,"surface":"proc","uid":1}],"self_dirs":[]}"#;
        assert!(matches!(
            parse_input(unknown_peer_field),
            Err(WireError::Malformed(_))
        ));
    }

    #[test]
    fn input_rejects_relative_paths_nul_and_separator_names() {
        let rel = br#"{"peers":[{"path":"relative","exists_in_root_view":true,"surface":"input"}],"self_dirs":[]}"#;
        assert!(matches!(parse_input(rel), Err(WireError::Invalid(_))));
        let nul = br#"{"peers":[{"path":"/a\u0000b","exists_in_root_view":true,"surface":"input"}],"self_dirs":[]}"#;
        assert!(matches!(parse_input(nul), Err(WireError::Invalid(_))));
        let slash = br#"{"peers":[],"self_dirs":[{"path":"/self","expected_names":["a/b"]}]}"#;
        assert!(matches!(parse_input(slash), Err(WireError::Invalid(_))));
        let dotdot = br#"{"peers":[],"self_dirs":[{"path":"/self","expected_names":[".."]}]}"#;
        assert!(matches!(parse_input(dotdot), Err(WireError::Invalid(_))));
    }

    #[test]
    fn input_rejects_empty_and_oversized_bytes() {
        assert!(matches!(parse_input(b""), Err(WireError::Malformed(_))));
        let big = vec![b' '; MAX_INPUT_BYTES + 1];
        assert!(matches!(parse_input(&big), Err(WireError::TooLarge { .. })));
    }

    #[test]
    fn output_round_trips_and_is_single_line() {
        let out = ProbeOutput {
            attempts: 4,
            denied: 3,
            leaked: vec!["/peer/home".to_string()],
            residue_found: 0,
        };
        let line = encode_output(&out).expect("encode");
        assert!(line.ends_with('\n'));
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(parse_output(line.as_bytes()).expect("parse"), out);
        // 結尾換行可省略
        assert_eq!(
            parse_output(line.trim_end().as_bytes()).expect("parse"),
            out
        );
    }

    #[test]
    fn output_rejects_extra_fields_multiple_lines_and_oversize() {
        let extra = br#"{"attempts":0,"denied":0,"leaked":[],"residue_found":0,"job":"x"}"#;
        assert!(matches!(parse_output(extra), Err(WireError::Malformed(_))));
        let two = b"{\"attempts\":0,\"denied\":0,\"leaked\":[],\"residue_found\":0}\n{}\n";
        assert!(matches!(parse_output(two), Err(WireError::Malformed(_))));
        let big = vec![b'a'; MAX_WIRE_BYTES + 1];
        assert!(matches!(
            parse_output(&big),
            Err(WireError::TooLarge { .. })
        ));
        assert!(matches!(parse_output(b""), Err(WireError::Malformed(_))));
    }

    fn peers(count: usize) -> Vec<PeerSpec> {
        (0..count)
            .map(|index| PeerSpec {
                path: format!("/proc/{}/environ", 100_000 + index),
                exists_in_root_view: true,
                surface: PeerSurface::Proc,
            })
            .collect()
    }

    fn self_dir() -> SelfDirSpec {
        SelfDirSpec {
            path: "/self/home".to_string(),
            expected_names: vec!["a".to_string()],
        }
    }

    /// R102-F19：切批保留每個 peer（順序不變、不重複、不遺漏），每批編碼不超過單框上限，
    /// self_dirs 只在第一批。
    #[test]
    fn plan_batches_covers_every_peer_within_frame_limit() {
        let input = ProbeInput {
            peers: peers(3000),
            self_dirs: vec![self_dir()],
        };
        assert!(serde_json::to_vec(&input).unwrap().len() > MAX_INPUT_BYTES);
        let batches = plan_batches(&input).expect("plan");
        assert!(batches.len() >= 2);
        let flat: Vec<PeerSpec> = batches.iter().flat_map(|b| b.peers.clone()).collect();
        assert_eq!(flat, input.peers);
        assert_eq!(batches[0].self_dirs, input.self_dirs);
        assert!(batches[1..].iter().all(|b| b.self_dirs.is_empty()));
        for batch in &batches {
            assert!(encode_input(batch).is_ok());
        }
    }

    #[test]
    fn plan_batches_small_input_is_single_unchanged_batch() {
        let input = ProbeInput {
            peers: peers(3),
            self_dirs: vec![self_dir()],
        };
        assert_eq!(plan_batches(&input).unwrap(), vec![input]);
        let empty = ProbeInput {
            peers: Vec::new(),
            self_dirs: Vec::new(),
        };
        assert_eq!(plan_batches(&empty).unwrap().len(), 1);
    }

    /// 超過總量上限與單框無法容納（self_dirs 過大）都 fail-closed，且訊息帶大小／上限／peer 筆數。
    #[test]
    fn plan_batches_rejects_beyond_total_and_oversized_self_dirs() {
        let huge = ProbeInput {
            peers: peers(20_000),
            self_dirs: Vec::new(),
        };
        let error = plan_batches(&huge).expect_err("total");
        assert!(matches!(
            error,
            WireError::TotalTooLarge { peers: 20_000, .. }
        ));
        let text = error.to_string();
        assert!(text.contains(&MAX_TOTAL_INPUT_BYTES.to_string()), "{text}");
        assert!(text.contains("peer 20000 筆"), "{text}");

        let fat = ProbeInput {
            peers: peers(1),
            self_dirs: vec![SelfDirSpec {
                path: "/self/home".to_string(),
                expected_names: (0..600)
                    .map(|i| format!("{i:04}{}", "x".repeat(80)))
                    .collect(),
            }],
        };
        assert!(matches!(
            plan_batches(&fat),
            Err(WireError::TooLarge { limit, .. }) if limit == MAX_INPUT_BYTES
        ));
    }

    #[test]
    fn stored_input_limit_is_the_total_limit() {
        let ok = serde_json::to_vec(&ProbeInput {
            peers: peers(1000),
            self_dirs: Vec::new(),
        })
        .unwrap();
        assert!(ok.len() > MAX_INPUT_BYTES);
        assert!(parse_stored_input(&ok).is_ok());
        assert!(matches!(
            parse_stored_input(&vec![b' '; MAX_TOTAL_INPUT_BYTES + 1]),
            Err(WireError::TotalTooLarge { .. })
        ));
    }

    /// R102-F19b：self_dirs 自己放得進單框，但剩餘空間放不下第一個 peer 時，
    /// 第一批只含 self_dirs，peer 移到後續批；不得誤拒。
    #[test]
    fn plan_batches_self_dirs_filling_frame_gets_own_batch() {
        // 調整 expected_names 數量，使 self_dirs 編碼後距上限不足以放一個 peer。
        let one = peers(1);
        let peer_len = serde_json::to_vec(&one[0]).unwrap().len() + 1;
        let mut count = 300;
        let input = loop {
            let candidate = ProbeInput {
                peers: peers(5),
                self_dirs: vec![SelfDirSpec {
                    path: "/self/home".to_string(),
                    expected_names: (0..count).map(|i| format!("n{i:05}")).collect(),
                }],
            };
            let base = serde_json::to_vec(&ProbeInput {
                peers: Vec::new(),
                self_dirs: candidate.self_dirs.clone(),
            })
            .unwrap()
            .len();
            if base <= MAX_INPUT_BYTES && base + peer_len > MAX_INPUT_BYTES {
                break candidate;
            }
            assert!(base <= MAX_INPUT_BYTES, "調整範圍錯誤");
            count += 1;
        };
        let batches = plan_batches(&input).expect("可合法分批");
        assert_eq!(batches[0].self_dirs, input.self_dirs);
        assert!(batches[0].peers.is_empty());
        let with_dirs = batches.iter().filter(|b| !b.self_dirs.is_empty()).count();
        assert_eq!(with_dirs, 1, "self_dirs 只檢查一次");
        let flat: Vec<PeerSpec> = batches.iter().flat_map(|b| b.peers.clone()).collect();
        assert_eq!(flat, input.peers, "每個 peer 恰一次");
        for batch in &batches {
            assert!(encode_input(batch).is_ok());
        }
    }

    /// 單一 peer 自己就超框仍 fail-closed（不論是否有 self_dirs）。
    #[test]
    fn plan_batches_single_peer_beyond_frame_still_rejected() {
        let giant = PeerSpec {
            path: format!("/{}", "p".repeat(MAX_INPUT_BYTES)),
            exists_in_root_view: true,
            surface: PeerSurface::Proc,
        };
        for self_dirs in [Vec::new(), vec![self_dir()]] {
            let input = ProbeInput {
                peers: vec![giant.clone()],
                self_dirs,
            };
            assert!(matches!(
                plan_batches(&input),
                Err(WireError::TooLarge { limit, .. }) if limit == MAX_INPUT_BYTES
            ));
        }
    }
}
