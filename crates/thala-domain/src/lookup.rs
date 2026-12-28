use std::borrow::Borrow;
use std::collections::HashSet;
use std::hash::{BuildHasherDefault, DefaultHasher, Hash, Hasher};
use std::marker::PhantomData;

// 以欄位作為查詢鍵，只保存原始列的參照。所有呼叫端的欄位選擇函式均不捕捉資料。
struct Row<'a, T, F, K>(&'a T, F, PhantomData<&'a K>);

impl<T, F: Fn(&T) -> &K, K> Borrow<K> for Row<'_, T, F, K> {
    fn borrow(&self) -> &K {
        (self.1)(self.0)
    }
}

impl<T, F: Fn(&T) -> &K, K: Hash> Hash for Row<'_, T, F, K> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.1)(self.0).hash(state);
    }
}

impl<T, F: Fn(&T) -> &K, K: Eq> PartialEq for Row<'_, T, F, K> {
    fn eq(&self, other: &Self) -> bool {
        (self.1)(self.0) == (other.1)(other.0)
    }
}

impl<T, F: Fn(&T) -> &K, K: Eq> Eq for Row<'_, T, F, K> {}

pub(crate) fn first_by_key<'a, T, K: Ord + Hash + 'a>(
    rows: &'a [T],
    key: impl Fn(&T) -> &K + Copy,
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
        let first = index.get_or_insert_with(|| {
            let mut first = HashSet::with_capacity_and_hasher(
                rows.len(),
                BuildHasherDefault::<DefaultHasher>::default(),
            );
            // 只按鍵讀取。相同鍵保留原順序的第一筆，不依索引排列輸出。
            for row in rows {
                first.insert(Row(row, key, PhantomData));
            }
            first
        });
        first.get(id).map(|row| row.0)
    }
}
