//! M5 試跑取樣器（trial sampler）：容器內 `/proc/net` 外連取樣（規格 §9.3 第 3 點、§13.4「取樣器」）。
//!
//! 每次取樣讀 `/proc/net/{tcp,tcp6,udp,udp6}` 的文字（含 TIME_WAIT 等狀態），uid 欄對得上 active 租約者
//! 歸因到該 job，其餘（uid 0 的 TIME_WAIT、judgment／proxy 等服務 UID）記 `job=None`，以時窗歸到容器層。
//! 取樣是歸因輔助，不是外連驗收的唯一必要證據；判定以 host 端紀錄為主（`thala_domain::trial::egress_verdict`）。
//! 每 2 秒的迴圈與 daemon 主迴圈接線歸 WP8-12。

use std::net::{Ipv4Addr, Ipv6Addr};

use rusqlite::Connection;
use thala_domain::job::UidLeaseRecord;
use thala_domain::trial::EgressSampleRecord;
use thala_store::connection::StoreError;

/// `/proc/net` 一列解析後的私有表示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcNetRow {
    proto: String,
    /// st 欄的狀態名（例如 `ESTABLISHED`、`TIME_WAIT`）；未知代碼保留十六進位原字串。
    state: String,
    /// uid 欄；無法解析時為 None（不歸因，仍寫列以保留證據）。
    uid: Option<u32>,
    local: String,
    remote: String,
}

/// 解析一份 `/proc/net/<proto>` 文字。標頭列與格式不符的列略過；資料列的欄位位置與核心輸出相同
/// （第 2 欄本地位址、第 3 欄遠端位址、第 4 欄 st、第 8 欄 uid）。無法解碼的位址保留原字串，
/// 判定端以 External 處理（fail-closed）。
pub(crate) fn parse_proc_net(proto: &str, text: &str) -> Vec<ProcNetRow> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // 資料列的第一欄為 "<序號>:"；標頭列（"sl"）不符合。
            if fields.len() < 8 || !fields[0].ends_with(':') {
                return None;
            }
            Some(ProcNetRow {
                proto: proto.to_owned(),
                state: state_name(fields[3]),
                uid: fields[7].parse().ok(),
                local: decode_addr(fields[1]),
                remote: decode_addr(fields[2]),
            })
        })
        .collect()
}

/// 寫入一批樣本（一次一批）。`enabled=false` 時不寫任何列（判定端因此得 `NoSamples`，不是 `Clean`）。
pub(crate) fn sample_once(
    connection: &Connection,
    enabled: bool,
    rows: &[ProcNetRow],
    leases: &[UidLeaseRecord],
    now_ms: u64,
) -> Result<usize, StoreError> {
    if !enabled {
        return Ok(0);
    }
    // uid 只能對到一個 active 租約（uid_leases 的唯一索引），歸因不會歧義。
    let samples: Vec<EgressSampleRecord> = rows
        .iter()
        .map(|row| EgressSampleRecord {
            job: row
                .uid
                .and_then(|uid| leases.iter().find(|lease| lease.uid == uid))
                .map(|lease| lease.job.clone()),
            proto: row.proto.clone(),
            socket_state: row.state.clone(),
            observed_unix_ms: now_ms,
            remote_addr: row.remote.clone(),
            uid: row.uid,
        })
        .collect();
    if samples.is_empty() {
        return Ok(0);
    }
    thala_store::write::record_egress_samples(connection, &samples)
}

/// 取樣一次：`text` 為 daemon 讀到的 `/proc/net/<proto>` 內容；讀取 active 租約、解析並寫入。
pub fn sample_proc_net(
    connection: &Connection,
    enabled: bool,
    proto: &str,
    text: &str,
    now_ms: u64,
) -> Result<usize, StoreError> {
    let leases = thala_store::facts::load_uid_leases(connection, false)?;
    sample_once(
        connection,
        enabled,
        &parse_proc_net(proto, text),
        &leases,
        now_ms,
    )
}

fn state_name(code: &str) -> String {
    let name = match code.to_ascii_uppercase().as_str() {
        "01" => "ESTABLISHED",
        "02" => "SYN_SENT",
        "03" => "SYN_RECV",
        "04" => "FIN_WAIT1",
        "05" => "FIN_WAIT2",
        "06" => "TIME_WAIT",
        "07" => "CLOSE",
        "08" => "CLOSE_WAIT",
        "09" => "LAST_ACK",
        "0A" => "LISTEN",
        "0B" => "CLOSING",
        "0C" => "NEW_SYN_RECV",
        _ => return code.to_owned(),
    };
    name.to_owned()
}

/// `HEX:HEX` → `ip:port` 或 `[v6]:port`；無法解碼時回傳原字串。
fn decode_addr(token: &str) -> String {
    let Some((ip_hex, port_hex)) = token.rsplit_once(':') else {
        return token.to_owned();
    };
    let Ok(port) = u16::from_str_radix(port_hex, 16) else {
        return token.to_owned();
    };
    match ip_hex.len() {
        8 => decode_v4(ip_hex).map(|ip| format!("{ip}:{port}")),
        32 => decode_v6(ip_hex).map(|ip| format!("[{ip}]:{port}")),
        _ => None,
    }
    .unwrap_or_else(|| token.to_owned())
}

/// `/proc/net` 的每個 32 位元字以小端列印：列印字串是網路位元組的逆序。
fn decode_v4(hex: &str) -> Option<Ipv4Addr> {
    let mut bytes = hex_bytes(hex)?;
    if bytes.len() != 4 {
        return None;
    }
    bytes.reverse();
    Some(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))
}

fn decode_v6(hex: &str) -> Option<Ipv6Addr> {
    let raw = hex_bytes(hex)?;
    if raw.len() != 16 {
        return None;
    }
    let mut out = [0u8; 16];
    for (chunk, dst) in raw.chunks(4).zip(out.chunks_mut(4)) {
        dst[0] = chunk[3];
        dst[1] = chunk[2];
        dst[2] = chunk[1];
        dst[3] = chunk[0];
    }
    Some(Ipv6Addr::from(out))
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok())
        .collect()
}
