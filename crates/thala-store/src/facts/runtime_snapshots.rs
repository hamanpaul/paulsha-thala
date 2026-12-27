//! 依觀測順序完整核對歷史 snapshot。SQLite 連線和合併結果只由呼叫端持有。

use super::*;
use std::collections::VecDeque;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread;
use thala_domain::agent::merge_discovery;

pub(super) fn load_runtime_quotas(connection: &Connection) -> Result<RuntimeQuotas, StoreError> {
    let mut quotas = BTreeMap::new();
    visit(connection, SnapshotKind::Quota, &mut |observation| {
        if let Observation::Quota(value) = observation {
            quotas.insert(
                (value.subscription.clone(), value.agent_model.clone()),
                value,
            );
        }
    })?;
    Ok(quotas)
}

// 未指定時間時保留原始觀測（包含失敗期限），供 Core 安排重新盤點。
pub(super) fn load_runtime_discoveries(
    connection: &Connection,
    now_unix: Option<u64>,
) -> Result<BTreeMap<HarnessKind, DiscoveryRecord>, StoreError> {
    let mut discoveries = BTreeMap::new();
    visit(
        connection,
        SnapshotKind::AgentCapability,
        &mut |observation| {
            if let Observation::Discovery(fresh) = observation {
                let record = match now_unix {
                    Some(now) => merge_discovery(discoveries.get(&fresh.harness), fresh, now),
                    None => fresh,
                };
                discoveries.insert(record.harness, record);
            }
        },
    )?;
    Ok(discoveries)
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

// 一批只複製一段連續的 UTF-8，避免為每列的三個字串配置記憶體。
#[derive(Default)]
struct Batch {
    text: String,
    rows: Vec<(i64, usize, usize, usize)>,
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

    fn verify(self, kind: SnapshotKind) -> Result<Vec<Observation>, StoreError> {
        let mut start = 0;
        let mut buffer = Vec::new();
        let mut results = Vec::with_capacity(self.rows.len());
        for (observed, body, digest, end) in self.rows {
            let id = &self.text[start..body];
            let snapshot = verify_snapshot(
                kind,
                observed,
                &self.text[body..digest],
                &self.text[digest..end],
                id,
                &mut buffer,
            )
            .map_err(|error| invalid(id, error))?;
            // 相鄰且訂閱、模型都相同的額度只會保留最後一筆。每筆仍先完整驗證，
            // 探索紀錄則有登入期限的合併規則，須全部按序回傳。
            project(snapshot.body, &mut |record| {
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
        Ok(results)
    }
}

struct Worker {
    input: SyncSender<Batch>,
    output: Receiver<Result<Vec<Observation>, StoreError>>,
}

impl Worker {
    fn start<'s>(scope: &'s thread::Scope<'s, '_>, kind: SnapshotKind) -> std::io::Result<Self> {
        let (input, batches) = sync_channel::<Batch>(1);
        let (return_results, output) = sync_channel(1);
        thread::Builder::new().spawn_scoped(scope, move || {
            for batch in batches {
                if return_results.send(batch.verify(kind)).is_err() {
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
    fn receive(&mut self, emit: &mut dyn FnMut(Observation)) -> Result<(), StoreError> {
        let first = self.pending.pop_front().expect("有待收取的 snapshot");
        let records = first.output.recv().expect("snapshot 執行緒提前結束")?;
        self.idle.push(first);
        records.into_iter().for_each(emit);
        Ok(())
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
        tail.verify(kind)?.into_iter().for_each(emit);
        Ok(())
    }

    fn submit(&mut self, emit: &mut dyn FnMut(Observation)) -> Result<(), StoreError> {
        if self.idle.is_empty() {
            self.receive(emit)?;
        }
        let worker = self.idle.pop().expect("至少有一個閒置執行緒");
        worker
            .input
            .send(std::mem::take(&mut self.batch))
            .expect("snapshot 執行緒提前結束");
        self.pending.push_back(worker);
        Ok(())
    }
    fn process(
        &mut self,
        row: &Row<'_>,
        id: &str,
        kind: SnapshotKind,
        emit: &mut dyn FnMut(Observation),
    ) -> Result<(), StoreError> {
        let fields = snapshot_fields(row);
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
        let snapshot = verify_snapshot(kind, observed, &body, &digest, id, &mut self.buffer)
            .map_err(|error| invalid(id, error))?;
        // 大列直讀後釋放暫存，避免後續整輪保留尖峰配置。
        if self.buffer.capacity() > Batch::BYTES {
            self.buffer = Vec::new();
        }
        project(snapshot.body, emit);
        Ok(())
    }
}

fn visit(
    connection: &Connection,
    kind: SnapshotKind,
    emit: &mut dyn FnMut(Observation),
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT s.snapshot_id, s.observed_seq, s.body_json, s.body_digest
         FROM snapshots s WHERE s.kind = ?1 AND NOT EXISTS (
           SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id
         )
         ORDER BY s.observed_seq, s.snapshot_id",
    )?;
    let (name, _) = snapshot_tags(kind);
    let mut rows = statement.query([name])?;
    thread::scope(|scope| {
        let mut workers = Workers::default();
        let mut result = Ok(());
        const DIRECT_ROWS: usize = 256;
        let mut count = 0usize;
        let mut limit = 0;
        while let Some(row) = rows.next()? {
            // 舊路徑先讀取全部 id。後續的 id 讀取錯誤優先於已發現的 body 錯誤。
            let id = text_column(row, 0)?;
            if result.is_err() {
                continue;
            }
            // 小量讀取直接借用 SQLite 欄位。執行緒不足時也能逐列處理。
            count += 1;
            if count == DIRECT_ROWS + 1 {
                limit = thread::available_parallelism().map_or(0, |n| (n.get() - 1).min(7));
            }
            // 前一批送出後才為下一批開執行緒，短查詢不必一次建立全部執行緒。
            if workers.pending.len() < limit && workers.idle.is_empty() {
                match Worker::start(scope, kind) {
                    Ok(worker) => workers.idle.push(worker),
                    Err(_) => limit = 0,
                }
            }
            result = workers.process(row, &id, kind, emit);
        }
        result?;
        workers.drain(kind, emit)
    })
}
