//! 依觀測順序完整核對歷史 snapshot。SQLite 連線和合併結果只由呼叫端持有。

use super::*;
use rusqlite::StatementStatus;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use thala_domain::agent::merge_discovery;

type Discoveries = BTreeMap<HarnessKind, DiscoveryRecord>;

#[derive(Default)]
pub(crate) struct RuntimeSnapshotFacts {
    version: i64,
    commits: Option<Weak<AtomicBool>>,
    quotas: Option<RuntimeQuotas>,
    raw: Option<Discoveries>,
    discoveries: Option<(RangeInclusive<u64>, Discoveries)>,
}

// Box 固定位址。弱參照在連線被交換或關閉時失效。短暫開啟另一條連線
// 不會取消前一條的登記。執行緒只留四個位置，超出時仍可逐筆讀取。
type Reader = (*const Connection, Weak<Mutex<RuntimeSnapshotFacts>>);
thread_local! {
    static READERS: RefCell<[Reader; 4]> =
        const { RefCell::new([const { (std::ptr::null(), Weak::new()) }; 4]) };
}

pub(crate) fn register_reader(connection: &Connection) -> Arc<Mutex<RuntimeSnapshotFacts>> {
    // data_version 不計同一連線的寫入。只有剛開啟、未交給呼叫端的連線會登記。
    // 回呼不影響交易結果。若呼叫端取代或移除它，弱參照失效，改回逐列核對。
    let mut facts = RuntimeSnapshotFacts::default();
    if !connection.is_readonly(rusqlite::MAIN_DB).unwrap_or(false) {
        let changed = Arc::new(AtomicBool::new(false));
        facts.commits = Some(Arc::downgrade(&changed));
        connection.commit_hook(Some(move || {
            changed.store(true, Ordering::Relaxed);
            false
        }));
    }
    let reader = Arc::new(Mutex::new(facts));
    let _ = READERS.try_with(|slots| {
        let mut slots = slots.borrow_mut();
        let last = slots
            .iter()
            .position(|(_, owner)| owner.strong_count() == 0)
            .unwrap_or(slots.len() - 1);
        slots[..=last].rotate_right(1);
        slots[0] = (connection, Arc::downgrade(&reader));
    });
    reader
}

fn reader(connection: &Connection) -> Option<Arc<Mutex<RuntimeSnapshotFacts>>> {
    let reader = READERS
        .try_with(|slots| {
            let slots = slots.borrow();
            let (_, owner) = slots
                .iter()
                .find(|(address, _)| std::ptr::eq(connection, *address))?;
            owner.upgrade()
        })
        .ok()??;

    if !crate::connection::main_reads_are_isolated(connection).ok()? {
        return None;
    }
    Some(reader)
}

// 取版本的敘述在讀完該類別前保持開啟，讓比較和逐列核對使用同一份 SQLite
// snapshot。若 SQLite 沒有持有讀取交易，或無法確認版本，照常查詢全部歷史。
fn with_verified<T>(
    connection: &Connection,
    load: impl FnOnce(Option<&mut RuntimeSnapshotFacts>) -> T,
) -> T {
    let Some(reader) = reader(connection) else {
        return load(None);
    };
    let Ok(mut statement) = connection.prepare_cached("/* runtime */ PRAGMA main.data_version")
    else {
        return load(None);
    };
    let mut rows = statement.raw_query();
    let Ok(Some(row)) = rows.next() else {
        return load(None);
    };
    let Ok(version) = row.get::<_, i64>(0) else {
        return load(None);
    };
    let Ok(mut facts) = reader.try_lock() else {
        return load(None);
    };
    // 更換 SQLite 讀取授權會令已準備的查詢失效，但不改變 data_version。
    // 敘述被重新編譯或從快取淘汰時，都須依目前的授權重新讀取。
    let version_query = row.as_ref();
    let same_statement = version_query.get_status(StatementStatus::Run) > 1
        && version_query.reset_status(StatementStatus::RePrepare) == 0;
    let changed = if let Some(commits) = &facts.commits {
        let Some(commits) = commits.upgrade() else {
            return load(None);
        };
        commits.swap(false, Ordering::Relaxed)
    } else {
        false
    };
    if facts.version != version || changed || !same_statement {
        *facts = RuntimeSnapshotFacts {
            version,
            commits: facts.commits.take(),
            ..Default::default()
        };
    }
    // 寫入交易內一律逐列核對，以免看見舊值或保留之後可能回滾的資料。
    if connection.transaction_state(Some(rusqlite::MAIN_DB)).ok()
        != Some(rusqlite::TransactionState::Read)
    {
        return load(None);
    }
    load(Some(&mut facts))
}

// 有讀取交易時，先沿 (kind, observed_seq) 索引走訪。若序號重複或無法核對順序，
// 丟棄整次累計，在同一份 SQLite snapshot 依序號與 ID 重讀。完整排序前不保存部分結果。
fn ordered<T>(
    connection: &Connection,
    load: impl Fn(Option<&mut RuntimeSnapshotFacts>, bool) -> Result<Option<T>, StoreError>,
) -> Result<T, StoreError> {
    with_verified(connection, |mut reader| {
        if let Some(facts) = reader.as_deref_mut() {
            if let Some(result) = load(Some(facts), false)? {
                return Ok(result);
            }
        }
        Ok(load(reader, true)?.expect("完整排序一定產生結果"))
    })
}

pub(super) fn load_runtime_quotas(connection: &Connection) -> Result<RuntimeQuotas, StoreError> {
    ordered(connection, |reader, by_id| {
        if let Some(quotas) = reader.as_ref().and_then(|r| r.quotas.as_ref()) {
            return Ok(Some(quotas.clone()));
        }
        let mut quotas = BTreeMap::new();
        if !visit(connection, SnapshotKind::Quota, by_id, &mut |observation| {
            if let Observation::Quota(value) = observation {
                quotas.insert(
                    (value.subscription.clone(), value.agent_model.clone()),
                    value,
                );
            }
        })? {
            return Ok(None);
        }
        if let Some(facts) = reader.filter(|_| {
            quotas.len() <= Batch::ROWS
                && quotas
                    .keys()
                    .map(|(s, m)| s.len() + m.model.len() + m.harness.len())
                    .sum::<usize>()
                    <= Batch::BYTES
        }) {
            facts.quotas = Some(quotas.clone());
        }
        Ok(Some(quotas))
    })
}

// 未指定時間時保留原始觀測（包含失敗期限），供 Core 安排重新盤點。
pub(super) fn load_runtime_discoveries(
    connection: &Connection,
    now_unix: Option<u64>,
) -> Result<BTreeMap<HarnessKind, DiscoveryRecord>, StoreError> {
    ordered(connection, |reader, by_id| {
        if let Some(rows) = reader.as_ref().and_then(|r| match now_unix {
            Some(now) => r
                .discoveries
                .as_ref()
                .filter(|(range, _)| range.contains(&now))
                .map(|(_, rows)| rows),
            None => r.raw.as_ref(),
        }) {
            return Ok(Some(rows.clone()));
        }
        let mut discoveries = BTreeMap::new();
        let (mut start, mut end) = (0, u64::MAX);
        let bounded = |v: &DiscoveryRecord| {
            v.available_models.len() <= Batch::ROWS
                && v.version.as_ref().map_or(0, String::len)
                    + v.available_models.iter().map(String::len).sum::<usize>()
                    <= Batch::BYTES
        };
        let mut merge = |fresh: DiscoveryRecord| {
            let record = match now_unix {
                Some(now) => {
                    // merge_discovery 只用時間判斷登入失敗的期限。每一筆都要算，
                    // 因為較早的失敗也可能被較新的未知狀態繼承。
                    if let Some(until) = fresh.login_failure_valid_until_unix {
                        if now < until {
                            end = end.min(until - 1);
                        } else {
                            start = start.max(until);
                        }
                    }
                    merge_discovery(discoveries.get(&fresh.harness), fresh, now)
                }
                None => fresh,
            };
            discoveries.insert(record.harness, record);
        };
        // 唯讀連線可能接著讀原始觀測。每個 harness 暫留最後一筆，到下一筆才
        // 合併前一筆，保留各自的順序。這樣只複製最後一組，不必再掃整段歷史。
        let mut raw = Discoveries::new();
        let mut save_raw = now_unix.is_some() && reader.as_ref().is_some_and(|r| r.raw.is_none());
        if !visit(
            connection,
            SnapshotKind::AgentCapability,
            by_id,
            &mut |observation| {
                if let Observation::Discovery(fresh) = observation {
                    if save_raw && !bounded(&fresh) {
                        // 大筆資料照常直接合併，不暫存第二份。
                        save_raw = false;
                        std::mem::take(&mut raw).into_values().for_each(&mut merge);
                    }
                    if save_raw {
                        if let Some(previous) = raw.insert(fresh.harness, fresh) {
                            merge(previous);
                        }
                    } else {
                        merge(fresh);
                    }
                }
            },
        )? {
            return Ok(None);
        }
        if let Some(facts) = reader {
            if save_raw {
                raw.values().cloned().for_each(merge);
                facts.raw = Some(raw);
            }
            if discoveries.values().all(bounded) {
                match now_unix {
                    Some(_) => facts.discoveries = Some((start..=end, discoveries.clone())),
                    None => facts.raw = Some(discoveries.clone()),
                }
            }
        }
        Ok(Some(discoveries))
    })
}

enum Observation {
    Quota(SubscriptionAvailability),
    Discovery(DiscoveryRecord),
}

fn project(body: SnapshotBody, emit: &mut dyn FnMut(Observation)) {
    match body {
        SnapshotBody::Quota(value) => emit(Observation::Quota(value)),
        SnapshotBody::AgentCapability { discovered, .. } => {
            for record in discovered {
                emit(Observation::Discovery(record));
            }
        }
        _ => unreachable!("只查詢 quota 和 agent_capability 且已驗證 kind"),
    }
}

fn invalid(id: &str, error: StoreError) -> StoreError {
    StoreError::InvalidData(format!("snapshot {id} 無法載入：{error}"))
}

// id 和內容在同一次查詢讀取。內容的分頁無法讀取時，SQLite 不會指出是哪一筆，
// Core 便無從隔離。此時只讀全部 id，再依序逐筆核對，回報第一筆無效的 snapshot。
// 逐筆重讀都成功代表錯誤已消失，沿用原本的錯誤，不隔離有效資料。
pub(super) fn locate_unreadable(
    connection: &Connection,
    kind: &str,
    error: rusqlite::Error,
) -> StoreError {
    use rusqlite::ErrorCode::{DatabaseCorrupt, SystemIoFailure};
    if !matches!(
        error.sqlite_error_code(),
        Some(DatabaseCorrupt | SystemIoFailure)
    ) {
        return error.into();
    }
    let ids = connection
        .prepare(
            "SELECT s.snapshot_id FROM snapshots s
             WHERE s.kind = ?1 AND NOT EXISTS (
               SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id
             )
             ORDER BY s.observed_seq, s.snapshot_id",
        )
        .and_then(|mut statement| {
            statement
                .query_map([kind], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        });
    let ids = match ids {
        Ok(ids) => ids,
        Err(error) => return error.into(),
    };
    for id in ids {
        if let Err(error) = load_snapshot(connection, &SnapshotId::from(id.clone())) {
            return invalid(&id, error);
        }
    }
    error.into()
}

// 一批只複製一段連續的 UTF-8，避免為每列的三個字串配置記憶體。
#[derive(Default)]
struct Batch {
    text: String,
    rows: Vec<(i64, usize, usize, usize)>,
    records: Vec<Observation>,
}

impl Batch {
    const ROWS: usize = 96;
    const BYTES: usize = 64 * 1024;

    fn push(&mut self, observed: i64, id: &str, body: &str, digest: &str) {
        if self.rows.is_empty() {
            self.rows.reserve_exact(Self::ROWS);
            self.text.reserve_exact(Self::BYTES);
        }
        self.text.push_str(id);
        let body_start = self.text.len();
        self.text.push_str(body);
        let digest_start = self.text.len();
        self.text.push_str(digest);
        self.rows
            .push((observed, body_start, digest_start, self.text.len()));
    }

    fn verify(mut self, kind: SnapshotKind, buffer: &mut Vec<u8>) -> Result<Self, StoreError> {
        let mut start = 0;
        let results = &mut self.records;
        for (observed, body, digest, end) in self.rows.drain(..) {
            let id = &self.text[start..body];
            let (_, verified) = verify_snapshot(
                kind,
                observed,
                &self.text[body..digest],
                &self.text[digest..end],
                id,
                buffer,
            )
            .map_err(|error| invalid(id, error))?;
            // 相鄰且訂閱、模型都相同的額度只會保留最後一筆。每筆仍先完整驗證，
            // 探索紀錄則有登入期限的合併規則，須全部按序回傳。
            project(verified, &mut |record| {
                if let (Some(Observation::Quota(last)), Observation::Quota(next)) =
                    (results.last(), &record)
                {
                    if last.subscription == next.subscription
                        && last.agent_model == next.agent_model
                    {
                        results.pop();
                    }
                }
                results.push(record);
            });
            start = end;
        }
        self.text.clear();
        Ok(self)
    }

    fn emit(&mut self, emit: &mut dyn FnMut(Observation)) {
        self.records.drain(..).for_each(emit);
        // 一筆觀測可能包含大量探索紀錄，不讓它們的空間留在後續批次。
        if self.records.capacity() > Self::ROWS.next_power_of_two() {
            self.records = Vec::new();
        }
    }
}

struct Worker {
    input: SyncSender<Batch>,
    output: Receiver<Result<Batch, StoreError>>,
}

impl Worker {
    fn start<'s>(scope: &'s thread::Scope<'s, '_>, kind: SnapshotKind) -> std::io::Result<Self> {
        let (input, batches) = sync_channel::<Batch>(1);
        let (return_results, output) = sync_channel(1);
        thread::Builder::new().spawn_scoped(scope, move || {
            let mut buffer = Vec::new();
            for batch in batches {
                let verified = batch.verify(kind, &mut buffer);
                if buffer.capacity() > Batch::BYTES {
                    buffer = Vec::new();
                }
                if return_results.send(verified).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { input, output })
    }
}

#[derive(Default)]
struct Workers {
    idle: Vec<Worker>,
    pending: VecDeque<Worker>,
    batch: Batch,
    buffer: Vec<u8>,
}

impl Workers {
    // 每個執行緒至多持有一批，先交付的先合併。發現損壞時也依這個順序回報。
    fn receive(&mut self, emit: &mut dyn FnMut(Observation)) -> Result<Batch, StoreError> {
        let first = self.pending.pop_front().expect("有待收取的 snapshot");
        let mut batch = first.output.recv().expect("snapshot 執行緒提前結束")?;
        self.idle.push(first);
        batch.emit(emit);
        Ok(batch)
    }

    fn drain(
        &mut self,
        kind: SnapshotKind,
        emit: &mut dyn FnMut(Observation),
    ) -> Result<(), StoreError> {
        while !self.pending.is_empty() {
            self.receive(emit)?;
        }
        let tail = std::mem::take(&mut self.batch);
        tail.verify(kind, &mut self.buffer)?.emit(emit);
        Ok(())
    }

    fn submit(&mut self, emit: &mut dyn FnMut(Observation)) -> Result<(), StoreError> {
        // 收到最早一批的結果時，輸入已清空。把同一塊空間交回讀取端填下一批。
        let empty = if self.idle.is_empty() {
            self.receive(emit)?
        } else {
            Batch::default()
        };
        let worker = self.idle.pop().expect("至少有一個閒置執行緒");
        worker
            .input
            .send(std::mem::replace(&mut self.batch, empty))
            .expect("snapshot 執行緒提前結束");
        self.pending.push_back(worker);
        Ok(())
    }
    fn process(
        &mut self,
        row: &Row<'_>,
        observed: Option<i64>,
        id: &str,
        kind: SnapshotKind,
        emit: &mut dyn FnMut(Observation),
    ) -> Result<(), StoreError> {
        let fields = snapshot_fields(row, observed);
        if !self.idle.is_empty() || !self.pending.is_empty() {
            if let Ok((observed, body, digest)) = &fields {
                let size = id.len() + body.len() + digest.len();
                if size <= Batch::BYTES {
                    if self.batch.rows.len() == Batch::ROWS
                        || self.batch.text.len() + size > Batch::BYTES
                    {
                        self.submit(emit)?;
                    }
                    self.batch.push(*observed, id, body, digest);
                    return Ok(());
                }
            }
            // 大列直接讀取。欄位錯誤仍須先確認前面沒有錯誤。
            self.drain(kind, emit)?;
        }
        let (observed, body, digest) = fields.map_err(|error| invalid(id, error.into()))?;
        let (_, verified) = verify_snapshot(kind, observed, &body, &digest, id, &mut self.buffer)
            .map_err(|error| invalid(id, error))?;
        // 大列直讀後釋放暫存，避免後續整輪保留尖峰配置。
        if self.buffer.capacity() > Batch::BYTES {
            self.buffer = Vec::new();
        }
        project(verified, emit);
        Ok(())
    }
}

fn visit(
    connection: &Connection,
    kind: SnapshotKind,
    by_id: bool,
    emit: &mut dyn FnMut(Observation),
) -> Result<bool, StoreError> {
    let sql = "SELECT s.snapshot_id, s.observed_seq, s.body_json, s.body_digest
         FROM snapshots s WHERE s.kind = ?1 AND (
           NOT EXISTS (SELECT snapshot_id FROM isolated_snapshots)
           OR NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
         )
         ORDER BY s.observed_seq";
    let mut statement = if by_id {
        connection.prepare_cached(&format!("{sql}, s.snapshot_id"))?
    } else {
        connection.prepare_cached(sql)?
    };
    let (name, _) = snapshot_tags(kind);
    let mut rows = statement.query([name])?;
    thread::scope(|scope| {
        let mut workers = Workers::default();
        let mut result = Ok(());
        const DIRECT_ROWS: usize = 256;
        let mut count = 0usize;
        let mut limit = 0;
        let mut previous = None;
        while let Some(row) = rows
            .next()
            .map_err(|error| locate_unreadable(connection, name, error))?
        {
            if !by_id {
                let Ok(seq) = row.get::<_, i64>(1) else {
                    return Ok(false);
                };
                if previous.is_some_and(|last| seq <= last) {
                    return Ok(false);
                }
                previous = Some(seq);
            }
            // 舊路徑先讀取全部 id。後續的 id 讀取錯誤優先於已發現的 body 錯誤。
            let id = match text_column(row, 0) {
                Ok(id) => id,
                Err(_) if !by_id => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            if result.is_err() {
                continue;
            }
            // 小量讀取直接借用 SQLite 欄位。執行緒不足時也能逐列處理。
            count += 1;
            if count == DIRECT_ROWS + 1 {
                limit = thread::available_parallelism().map_or(0, |n| (n.get() - 1).min(7));
            }
            // 長歷史沿索引單向讀取。唯讀連線可交還已用完的頁面，保留仍在用的游標、
            // 交易和呼叫端的快取設定。不在開檔時提早讀取資料庫。隨附的 SQLite 由同一行程的
            // 連線共用頁面配額，其他連線閒置的頁面也會一併釋放，之後須重新讀取。
            if count % DIRECT_ROWS == 0
                && connection.is_readonly(rusqlite::MAIN_DB).unwrap_or(false)
            {
                let _ = connection.release_memory();
            }
            // 前一批送出後才為下一批開執行緒，短查詢不必一次建立全部執行緒。
            if workers.pending.len() < limit && workers.idle.is_empty() {
                match Worker::start(scope, kind) {
                    Ok(worker) => workers.idle.push(worker),
                    Err(_) => limit = 0,
                }
            }
            // 依序號掃描時已讀過這一列。由 SQL 處理同序號排序時才在 process 讀取。
            result = workers.process(row, previous, &id, kind, emit);
        }
        result?;
        workers.drain(kind, emit)?;
        Ok(true)
    })
}
