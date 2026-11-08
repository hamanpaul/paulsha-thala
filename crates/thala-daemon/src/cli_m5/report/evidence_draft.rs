//! `thala report --evidence-draft`：由試跑事實彙整 `uid-recheck.json` 與 `egress/summary.json`（§9.1 第 5 點、
//! §9.3 第 4 點；編排者裁決 D-1）。只讀 store 與 host 事件，只寫 `--out` 下這兩個摘要檔；判定一律重用 WP8 的
//! `isolation_verdict`、`job_egress_verdict`、`container_egress_verdict`，與 finalize 的 (q)(t) 重算同源。

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use thala_domain::judgment_provider::JEV_ENDPOINT_HOST;

use rusqlite::Connection;
use thala_domain::digest::Digest;
use thala_domain::intervention::JobCheckpointKind;
use thala_domain::measurement::MeasurementFreezeRecord;
use thala_domain::trial::{
    isolation_verdict, EgressVerdict, IsolationProbeRecord, IsolationVerdict,
};
use thala_store::facts;

use super::finalize::{
    concurrent_routes, refused, regular_event_directory, required_routes, route_key, trial_jobs,
    EgressSummary, JobEgressEvidence, RouteIsolationEvidence, TrialJob, UidRecheck,
};
use crate::cli::CliError;
use crate::trial_sampler;

const UID_FILE: &str = "uid-recheck.json";
const SUMMARY_FILE: &str = "egress/summary.json";

fn last_probe<'a>(
    probes: &'a [IsolationProbeRecord],
    job: &TrialJob,
    checkpoint: JobCheckpointKind,
) -> Option<&'a IsolationProbeRecord> {
    probes
        .iter()
        .rev()
        .find(|probe| probe.job == job.job && probe.checkpoint == checkpoint)
}

/// 與 finalize (q) 的單列條件相同；不符者不收錄（不捏造）。
fn clean_route(job: &TrialJob, probes: &[IsolationProbeRecord]) -> Option<RouteIsolationEvidence> {
    let window_ms = job.window_ms?;
    let before = last_probe(probes, job, JobCheckpointKind::BeforeAgent)?;
    let after = last_probe(probes, job, JobCheckpointKind::AgentExited)?;
    let clean = before.uid == after.uid
        && before.uid != 0
        && before.attempts > 0
        && before.denied == before.attempts
        && after.denied == after.attempts
        && isolation_verdict(Some(before), Some(after), &job.job) == IsolationVerdict::Clean;
    clean.then(|| RouteIsolationEvidence {
        agent_model: job.agent_model.clone(),
        job: job.job.clone(),
        window_ms,
        before: before.clone(),
        after: after.clone(),
    })
}

fn latest_per_route(candidates: &[RouteIsolationEvidence]) -> Vec<RouteIsolationEvidence> {
    let mut latest: std::collections::BTreeMap<(String, String), &RouteIsolationEvidence> =
        Default::default();
    for route in candidates {
        let key = route_key(&route.agent_model);
        let newer = latest.get(&key).map_or(true, |kept| {
            (route.window_ms[0], &route.job.job, route.job.attempt)
                > (kept.window_ms[0], &kept.job.job, kept.job.attempt)
        });
        if newer {
            latest.insert(key, route);
        }
    }
    latest.into_values().cloned().collect()
}

/// 以每個候選的 `window_ms[0]` 為錨點，為每個必要路由挑當下 active 且 UID 互異的 job；
/// 結果必須通過與 finalize 相同的 `concurrent_routes`。
fn concurrent_combination(
    candidates: &[RouteIsolationEvidence],
    required: &BTreeSet<(String, String)>,
) -> Option<Vec<RouteIsolationEvidence>> {
    fn pick(
        keys: &[&(String, String)],
        active: &[&RouteIsolationEvidence],
        chosen: &mut Vec<RouteIsolationEvidence>,
    ) -> bool {
        let Some((key, rest)) = keys.split_first() else {
            return true;
        };
        for route in active.iter().filter(|r| &route_key(&r.agent_model) == *key) {
            if chosen.iter().any(|c| c.before.uid == route.before.uid) {
                continue;
            }
            chosen.push((*route).clone());
            if pick(rest, active, chosen) {
                return true;
            }
            chosen.pop();
        }
        false
    }
    let keys: Vec<&(String, String)> = required.iter().collect();
    let mut anchors: Vec<u64> = candidates.iter().map(|c| c.window_ms[0]).collect();
    anchors.sort_unstable_by(|a, b| b.cmp(a));
    anchors.dedup();
    for at in anchors {
        let active: Vec<&RouteIsolationEvidence> = candidates
            .iter()
            .filter(|r| r.window_ms[0] <= at && at < r.window_ms[1])
            .collect();
        let mut chosen = Vec::new();
        if pick(&keys, &active, &mut chosen) && concurrent_routes(&chosen, required) {
            return Some(chosen);
        }
    }
    None
}

fn write_new(path: &Path, value: &impl serde::Serialize) -> Result<(), CliError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| CliError::Store)?;
    bytes.push(b'\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| refused(&["(draft) 輸出檔已存在或無法建立，不覆寫".to_owned()]))?;
    file.write_all(&bytes)
        .map_err(|_| CliError::Input("寫入 evidence 草稿失敗"))
}

pub(super) fn run(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    installed: u64,
    out: Option<&Path>,
    host_dir: Option<&Path>,
) -> Result<String, CliError> {
    let (Some(out), Some(host_dir)) = (out, host_dir) else {
        return Err(CliError::Input(
            "--evidence-draft 需要 --out 與 --host-egress",
        ));
    };
    let uid_path = out.join(UID_FILE);
    let summary_path = out.join(SUMMARY_FILE);
    if fs::symlink_metadata(&uid_path).is_ok() || fs::symlink_metadata(&summary_path).is_ok() {
        return Err(refused(&[
            "(draft) uid-recheck.json 或 egress/summary.json 已存在，不覆寫".to_owned(),
        ]));
    }
    if !regular_event_directory(host_dir) {
        return Err(refused(&["(draft) host 外連事件目錄無法讀取".to_owned()]));
    }
    let events = trial_sampler::load_host_events(host_dir)
        .map_err(|_| refused(&["(draft) host 外連事件無法解析".to_owned()]))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| CliError::Store)?
        .as_secs();
    // One read-only snapshot for all facts, as finalize does.
    let tx = connection
        .unchecked_transaction()
        .map_err(|_| CliError::Store)?;
    let store = |_| CliError::Store;
    let jobs = trial_jobs(&tx, freeze, installed, now).map_err(store)?;
    let probes = facts::load_isolation_probes(&tx).map_err(store)?;
    let resolutions = facts::load_egress_resolutions(&tx, None).map_err(store)?;
    let proxy_events = facts::load_judgment_proxy_events(&tx).map_err(store)?;

    let required = required_routes(freeze, &jobs);
    let candidates: Vec<RouteIsolationEvidence> = jobs
        .iter()
        .filter_map(|job| clean_route(job, &probes))
        .collect();
    let mut gaps: Vec<String> = required
        .iter()
        .filter(|key| {
            !candidates
                .iter()
                .any(|c| &route_key(&c.agent_model) == *key)
        })
        .map(|(harness, model)| format!("{harness}/{model} 無可用 Clean 探針的 job"))
        .collect();
    let routes = match concurrent_combination(&candidates, &required) {
        Some(routes) => routes,
        None => {
            if gaps.is_empty() {
                gaps.push(
                    "必要路由找不到同一瞬間同時 active 且 UID 互異的 Clean job 組合".to_owned(),
                );
            }
            // 無合格組合：退回各路由最新的 Clean job，finalize (q) 仍會擋下。
            latest_per_route(&candidates)
        }
    };

    // (t)：與 finalize 相同的 job 視窗、resolution 對應與 container 視窗。
    let last_closure: Option<u64> = tx
        .query_row(
            "SELECT MAX(c.closure_unix) FROM claims c JOIN claim_clock cc USING(claim_id)
             WHERE c.repo = ?1 AND cc.submitted_unix >= ?2",
            rusqlite::params![freeze.target_repo, installed],
            |row| row.get(0),
        )
        .map_err(|_| CliError::Store)?;
    let end = jobs
        .iter()
        .filter_map(|job| job.window_ms.map(|window| window[1]))
        .max()
        .unwrap_or(installed.saturating_mul(1000))
        .max(last_closure.unwrap_or(installed).saturating_mul(1000));
    let window = [installed.saturating_mul(1000), end];
    let provider_hosts = BTreeSet::from([JEV_ENDPOINT_HOST.to_owned()]);
    let daemon_hosts = BTreeSet::from([JEV_ENDPOINT_HOST.to_owned(), "api.github.com".to_owned()]);
    let mut rows = Vec::new();
    let mut windows = Vec::new();
    let mut windowless = Vec::new();
    for job in &jobs {
        let verdict = if let Some([start, stop]) = job.window_ms {
            windows.push((job.job.clone(), start, stop));
            let resolution = resolutions.iter().find(|r| {
                r.job == job.job
                    && (serde_json::to_value(r.harness)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .as_deref()
                        == Some(&job.agent_model.harness)
                        || job.agent_model.harness == "local")
            });
            match resolution {
                Some(r)
                    if job.agent_model.harness == "local"
                        && r.hosts.is_empty()
                        && r.ips.is_empty() =>
                {
                    trial_sampler::gate_egress_verdict(&tx, &job.job, (start, stop), &events)
                        .map_err(store)?
                }
                Some(r) if job.agent_model.harness != "local" => trial_sampler::job_egress_verdict(
                    &tx,
                    &job.job,
                    (start, stop),
                    &events,
                    &r.hosts,
                    &r.ips,
                    &proxy_events,
                    &provider_hosts,
                )
                .map_err(store)?,
                _ => EgressVerdict::NoHostEvidence,
            }
        } else {
            windowless.push(format!("{}@{}", job.job.job, job.job.attempt));
            EgressVerdict::NoHostEvidence
        };
        rows.push(JobEgressEvidence {
            agent_model: job.agent_model.clone(),
            job: job.job.clone(),
            window_ms: job.window_ms.unwrap_or([0, 0]),
            verdict,
        });
    }
    let mut container = trial_sampler::container_egress_verdict(
        &tx,
        (window[0], window[1]),
        &events,
        &proxy_events,
        &provider_hosts,
        &daemon_hosts,
        23013,
        &windows,
    )
    .map_err(store)?;
    if container.is_empty() {
        container.push(EgressVerdict::Clean);
    }
    let summary = EgressSummary {
        freeze: freeze.freeze_digest,
        window_ms: window,
        host_events_digest: Digest::of(&events),
        jobs: rows,
        container,
    };
    let uid = UidRecheck {
        freeze: freeze.freeze_digest,
        routes,
    };

    fs::create_dir_all(out.join("egress"))
        .map_err(|_| CliError::Input("無法建立 evidence 草稿目錄"))?;
    write_new(&uid_path, &uid)?;
    write_new(&summary_path, &summary)?;

    let mut text = format!(
        "evidence-draft：routes={} jobs={}\n已寫入 {UID_FILE}、{SUMMARY_FILE}",
        uid.routes.len(),
        summary.jobs.len()
    );
    for gap in &gaps {
        text.push_str(&format!("\n缺口 (q)：{gap}，未收錄"));
    }
    for job in &windowless {
        text.push_str(&format!(
            "\n缺口 (t)：job {job} 無有效視窗，判為 NoHostEvidence"
        ));
    }
    Ok(text)
}
