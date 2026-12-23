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

use super::server::MAX_JSON_LINE;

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
        let mut size = serde_json::to_vec(&MonitorReply::TableRows(page.clone()))
            .map_err(|_| MonitorError::Malformed)?
            .len()
            + 30;
        while let Some(row) = rows.next().map_err(malformed)? {
            if page.rows.len() == limit.min(100) as usize {
                page.next = page.rows.last().map(|r| r.rowid);
                break;
            }
            let rowid = row.get(0).map_err(malformed)?;
            let mut view = TableRowView {
                rowid,
                values: Vec::new(),
                omitted: Vec::new(),
            };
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
                            Ok(s) => Value::String(s.into()),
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
            let mut row_size = serde_json::to_vec(&view)
                .map_err(|_| MonitorError::Malformed)?
                .len()
                + 1;
            if size + row_size > MAX_JSON_LINE && !page.rows.is_empty() {
                page.next = page.rows.last().map(|r| r.rowid);
                break;
            }
            while size + row_size > MAX_JSON_LINE {
                let index = view
                    .values
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| v.as_str().map(|s| (i, s.len())))
                    .max_by_key(|(_, len)| *len)
                    .map(|(i, _)| i)
                    .ok_or(MonitorError::Malformed)?;
                view.values[index] = Value::Null;
                view.omitted.push(page.columns[index].clone());
                row_size = serde_json::to_vec(&view)
                    .map_err(|_| MonitorError::Malformed)?
                    .len()
                    + 1;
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
