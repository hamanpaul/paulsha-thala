pub(crate) fn first_by_key<'a, T, K: Ord + 'a>(
    rows: &'a [T],
    key: impl Fn(&T) -> &K,
) -> impl FnMut(&K) -> Option<&'a T> {
    // 每張表先直接查找。僅在反覆查大表時建立索引，以免少量查詢多配置記憶體。
    let mut next = 0;
    let mut direct = 8_u8;
    let mut index = None;
    move |id| {
        // 只有從第一筆起嚴格遞增的前段能直接向前取值。遇到重複鍵仍找最早一筆。
        if let Some(row) = rows.get(next) {
            if key(row) == id && (next == 0 || key(&rows[next - 1]) < id) {
                next += 1;
                return Some(row);
            }
        }
        if rows.len() <= 32 || direct > 0 {
            direct = direct.saturating_sub(1);
            return rows.iter().find(|row| key(row) == id);
        }
        let ordered = index.get_or_insert_with(|| {
            let mut ordered: Vec<_> = rows.iter().collect();
            // 穩定排序後取第一筆，維持原本重複鍵的選擇順序。
            ordered.sort_by(|a, b| key(a).cmp(key(b)));
            ordered
        });
        let i = ordered.partition_point(|row| key(row) < id);
        ordered.get(i).copied().filter(|row| key(row) == id)
    }
}
