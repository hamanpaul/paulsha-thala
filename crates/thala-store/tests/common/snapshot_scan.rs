// ID 是小寫十六進位的摘要。若形狀或順序不符，保留游標，讓原 SQL 在同一讀取交易重掃。
// visit 只用於核對順序。回傳 None 時，呼叫端必須丟棄這次累計的資料。
pub fn ordered_ids(
    rows: &mut rusqlite::Rows<'_>,
    mut visit: impl FnMut(&str),
) -> rusqlite::Result<Option<usize>> {
    let mut last = i64::MIN;
    let mut previous = String::with_capacity(64);
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let (Ok(id), Ok(seq)) = (row.get_ref(0)?.as_str(), row.get_ref(1)?.as_i64()) else {
            return Ok(None);
        };
        if id.len() > 64 || (seq, id) < (last, previous.as_str()) {
            return Ok(None);
        }
        last = seq;
        previous.clear();
        previous.push_str(id);
        visit(id);
        count += 1;
    }
    Ok(Some(count))
}
