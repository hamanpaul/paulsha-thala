use std::collections::BTreeMap;

use rusqlite::{
    params_from_iter,
    types::{Value as SqlValue, ValueRef},
    Connection,
};
use serde_json::Value;
use thala_domain::projection::{
    MonitorError, MonitorReply, TableRowView, TableRowsView, TableView,
};

use super::server::{json_size, MAX_JSON_LINE};

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn names(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt =
        db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?;
    let result = stmt.query_map([], |row| row.get(0))?.collect();
    result
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare(&format!("PRAGMA table_info({})", quoted(table)))?;
    let result = stmt.query_map([], |row| row.get(1))?.collect();
    result
}

pub(super) fn tables(db: &Connection) -> MonitorReply {
    fn run(db: &Connection) -> rusqlite::Result<Vec<TableView>> {
        names(db)?
            .into_iter()
            .map(|name| {
                let rows = db.query_row(
                    &format!("SELECT count(*) FROM {}", quoted(&name)),
                    [],
                    |r| r.get(0),
                )?;
                Ok(TableView {
                    columns: columns(db, &name)?,
                    name,
                    rows,
                })
            })
            .collect()
    }
    run(db)
        .map(MonitorReply::Tables)
        .unwrap_or(MonitorReply::Error(MonitorError::Malformed))
}

pub(super) fn table_rows(
    db: &Connection,
    table: &str,
    filter: &BTreeMap<String, Value>,
    before: Option<i64>,
    limit: u32,
) -> MonitorReply {
    fn run(
        db: &Connection,
        table: &str,
        filter: &BTreeMap<String, Value>,
        before: Option<i64>,
        limit: u32,
    ) -> Result<TableRowsView, MonitorError> {
        let malformed = |_| MonitorError::Malformed;
        if !names(db)
            .map_err(malformed)?
            .iter()
            .any(|name| name == table)
        {
            return Err(MonitorError::NotFound);
        }
        let columns = columns(db, table).map_err(malformed)?;
        if filter.keys().any(|key| {
            !columns.contains(key) || (table == "volume_identity" && key == "volume_set_key")
        }) {
            return Err(MonitorError::NotFound);
        }
        let mut args = Vec::new();
        let mut conditions = Vec::new();
        for (key, value) in filter {
            let value = match value {
                Value::Null => SqlValue::Null,
                Value::String(s) => SqlValue::Text(s.clone()),
                Value::Number(n) => SqlValue::Integer(n.as_i64().ok_or(MonitorError::Malformed)?),
                _ => return Err(MonitorError::Malformed),
            };
            conditions.push(format!("{} IS ?", quoted(key)));
            args.push(value);
        }
        if let Some(before) = before {
            conditions.push("rowid < ?".into());
            args.push(SqlValue::Integer(before));
        }
        let mut page = TableRowsView {
            table: table.into(),
            columns,
            rows: Vec::new(),
            next: None,
        };
        if limit == 0 {
            return Ok(page);
        }
        args.push(SqlValue::Integer(i64::from(limit.min(100)) + 1));
        let sql = format!(
            "SELECT rowid, * FROM {} {} ORDER BY rowid DESC LIMIT ?",
            quoted(table),
            if conditions.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", conditions.join(" AND "))
            }
        );
        let mut stmt = db.prepare(&sql).map_err(malformed)?;
        let mut rows = stmt
            .query(params_from_iter(args.iter()))
            .map_err(malformed)?;
        // 保留 next 與換行的最大長度，逐列計算，不重複編碼整頁。
        let mut size = json_size(&MonitorReply::TableRows(page.clone()))
            .map_err(|_| MonitorError::Malformed)?
            + 30;
        while let Some(row) = rows.next().map_err(malformed)? {
            if page.rows.len() == limit.min(100) as usize {
                page.next = page.rows.last().map(|r| r.rowid);
                break;
            }
            let rowid = row.get(0).map_err(malformed)?;
            let mut view = TableRowView {
                rowid,
                values: Vec::with_capacity(page.columns.len()),
                omitted: Vec::new(),
            };
            // 先以 null 留下文字欄位的位置。只借用 SQLite 的文字，確認能放進頁面才複製。
            let mut strings = Vec::new();
            let mut string_bytes = 0;
            for (i, name) in page.columns.iter().enumerate() {
                let cell = row.get_ref(i + 1).map_err(malformed)?;
                let value = if table == "volume_identity" && name == "volume_set_key" {
                    view.omitted.push(name.clone());
                    Value::Null
                } else {
                    match cell {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(n) => Value::from(n),
                        ValueRef::Real(n) => match serde_json::Number::from_f64(n) {
                            Some(n) => Value::Number(n),
                            None => {
                                view.omitted.push(name.clone());
                                Value::Null
                            }
                        },
                        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                            Ok(s) => {
                                string_bytes += s.len();
                                strings.push((i, s, s.len()));
                                Value::Null
                            }
                            Err(_) => {
                                view.omitted.push(name.clone());
                                Value::Null
                            }
                        },
                        ValueRef::Blob(_) => {
                            view.omitted.push(name.clone());
                            Value::Null
                        }
                    }
                };
                view.values.push(value);
            }
            let mut measured = false;
            let row_size = loop {
                // 原文已放不下就先省略，避免反覆掃描超大欄位。能放下時才計入跳脫與引號。
                if size + string_bytes <= MAX_JSON_LINE {
                    if !measured {
                        string_bytes = 0;
                        for (_, text, len) in &mut strings {
                            *len = json_size(text).map_err(|_| MonitorError::Malformed)?;
                            string_bytes += *len;
                        }
                        measured = true;
                    }
                    // 文字已計入，須先扣掉原本留在該位置的 null。
                    let fixed = json_size(&view).map_err(|_| MonitorError::Malformed)? + 1
                        - strings.len() * b"null".len();
                    if size + fixed + string_bytes <= MAX_JSON_LINE {
                        break fixed + string_bytes;
                    }
                }
                if !page.rows.is_empty() {
                    page.next = page.rows.last().map(|r| r.rowid);
                    return Ok(page);
                }
                // 仍按原文字節長度省略，等長時先省略最右欄。
                let slot = strings
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, (i, s, _))| (s.len(), *i))
                    .map(|(slot, _)| slot)
                    .ok_or(MonitorError::Malformed)?;
                let (index, _, bytes) = strings.swap_remove(slot);
                string_bytes -= bytes;
                view.omitted.push(page.columns[index].clone());
            };
            for (index, text, _) in strings {
                view.values[index] = Value::String(text.into());
            }
            size += row_size;
            page.rows.push(view);
        }
        Ok(page)
    }
    run(db, table, filter, before, limit)
        .map(MonitorReply::TableRows)
        .unwrap_or_else(MonitorReply::Error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_row(db: &Connection) -> TableRowView {
        let MonitorReply::TableRows(mut page) = table_rows(db, "t", &BTreeMap::new(), None, 1)
        else {
            panic!("應回傳第一列");
        };
        assert_eq!(page.rows.len(), 1);
        page.rows.pop().unwrap()
    }

    #[test]
    fn escaped_text_fits_the_exact_page_budget() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t(body)").unwrap();
        let empty = MonitorReply::TableRows(TableRowsView {
            table: "t".into(),
            columns: vec!["body".into()],
            rows: Vec::new(),
            next: None,
        });
        let mut body = "中文\n😀\"\\\0".to_owned();
        let row = TableRowView {
            rowid: 1,
            values: vec![Value::from(body.as_str())],
            omitted: Vec::new(),
        };
        // 沿用既有的 30 位元組保留量及每列一個分隔符，避免同時使用受測的長度計算。
        let used = serde_json::to_vec(&empty).unwrap().len()
            + 30
            + serde_json::to_vec(&row).unwrap().len()
            + 1;
        body.extend(std::iter::repeat_n('x', MAX_JSON_LINE - used));
        db.execute("INSERT INTO t VALUES (?)", [&body]).unwrap();
        let kept = first_row(&db);
        assert_eq!(kept.values[0].as_str().map(str::len), Some(body.len()));
        assert!(kept.omitted.is_empty());
        db.execute("UPDATE t SET body = body || 'x'", []).unwrap();
        let large = first_row(&db);
        assert_eq!(large.values, [Value::Null]);
        assert_eq!(large.omitted, ["body"]);
    }

    #[test]
    fn omissions_use_raw_byte_length_and_rightmost_ties() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t(data, escaped, a, b, keep)")
            .unwrap();
        db.execute(
            "INSERT INTO t VALUES (x'01', ?1, ?2, ?2, '短')",
            ["\u{1}".repeat(710_000), "a".repeat(720_000)],
        )
        .unwrap();
        let row = first_row(&db);
        assert_eq!(row.omitted, ["data", "b", "a", "escaped"]);
        assert!(row.values[..4].iter().all(Value::is_null));
        assert_eq!(row.values[4], "短");
    }
}
