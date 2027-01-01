//! 唯讀的每日調度彙整。
use super::scheduling::{open_read, render};
use crate::cli::CliError;
use crate::config::DaemonConfig;
use serde_json::{json, Value};
use thala_domain::ids::Seq;

/// 指定時區當日零時的 Unix 秒數。
pub(crate) fn day_start(date: &str, offset: &str) -> Result<i64, CliError> {
    let date_seconds = crate::github::rfc3339_utc_to_unix(&format!("{date}T00:00:00Z"))
        .ok_or(CliError::Input("日期格式或數值無效"))?;
    let bytes = offset.as_bytes();
    if bytes.len() != 6
        || !matches!(bytes[0], b'+' | b'-')
        || bytes[3] != b':'
        || ![bytes[1], bytes[2], bytes[4], bytes[5]]
            .iter()
            .all(u8::is_ascii_digit)
    {
        return Err(CliError::Input("UTC 偏移格式無效"));
    }
    let hours = i64::from((bytes[1] - b'0') * 10 + bytes[2] - b'0');
    let minutes = i64::from((bytes[4] - b'0') * 10 + bytes[5] - b'0');
    let magnitude = hours * 60 + minutes;
    if minutes > 59
        || (bytes[0] == b'+' && magnitude > 14 * 60)
        || (bytes[0] == b'-' && magnitude > 12 * 60)
    {
        return Err(CliError::Input("UTC 偏移超出範圍"));
    }
    let seconds = magnitude * 60 * if bytes[0] == b'+' { 1 } else { -1 };
    Ok(i64::try_from(date_seconds).map_err(|_| CliError::Input("日期超出範圍"))? - seconds)
}

pub(super) fn run(
    config: &DaemonConfig,
    date: &str,
    offset: &str,
    as_of: Option<u64>,
    text: bool,
) -> Result<String, CliError> {
    let start = day_start(date, offset)?;
    let conn = open_read(config)?;
    let current = thala_store::facts::load_current_facts_seq(&conn).map_err(|_| CliError::Store)?;
    let cutoff = as_of.unwrap_or(current.0);
    if cutoff > current.0 {
        return Err(CliError::ConfigRejected(
            json!({"error":"截止序號大於目前序號", "current_seq":current.0}).to_string(),
        ));
    }
    let summary = thala_store::facts::load_daily_summary(&conn, start, start + 86400, Seq(cutoff))
        .map_err(|_| CliError::Store)?;
    let mut value = serde_json::to_value(summary).map_err(|_| CliError::Io)?;
    let object = value.as_object_mut().ok_or(CliError::Io)?;
    object.insert("date".into(), json!(date));
    object.insert("utc_offset".into(), json!(offset));
    if text {
        for key in ["usage", "api_spend"] {
            if let Some(Value::Array(rows)) = object.get_mut(key) {
                for row in rows {
                    if let Value::Object(fields) = row {
                        for field in fields.values_mut() {
                            if field.is_null() {
                                *field = json!("未知");
                            }
                        }
                    }
                }
            }
        }
    }
    render(&value, text)
}
