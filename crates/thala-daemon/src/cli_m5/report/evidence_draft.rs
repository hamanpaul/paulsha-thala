//! `thala report --evidence-draft`：由試跑事實彙整 `uid-recheck.json` 與 `egress/summary.json`（§9.1 第 5 點、
//! §9.3 第 4 點；編排者裁決 D-1）。只讀 store 與 host 事件，只寫 `--out` 下這兩個摘要檔；判定一律重用 WP8 的
//! `isolation_verdict`、`job_egress_verdict`、`container_egress_verdict`，與 finalize 的 (q)(t) 重算同源。

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use thala_domain::digest::Digest;
use thala_domain::intervention::JobCheckpointKind;
use thala_domain::measurement::MeasurementFreezeRecord;
use thala_domain::trial::{
    egress_verdict_blocks, isolation_verdict, EgressVerdict, IsolationProbeRecord, IsolationVerdict,
};
use thala_store::facts;

use super::finalize::{
    egress_finding_line, history_findings, isolated_overlap, refused, regular_event_directory,
    report_history, required_routes, trial_egress_window, trial_jobs, CertifiedWindows,
    EgressSummary, JobEgressEvidence, RouteIsolationEvidence, TrialJob, UidRecheck,
};
use crate::cli::CliError;
use crate::config::DaemonConfig;
use crate::trial_sampler;

const UID_FILE: &str = "uid-recheck.json";
const SUMMARY_FILE: &str = "egress/summary.json";

/// trial_jobs 已依 job_id、attempt 排序。各檢查點仍取讀取順序的最後一筆。
fn clean_routes(jobs: &[TrialJob], probes: &[IsolationProbeRecord]) -> Vec<RouteIsolationEvidence> {
    let mut pairs = vec![(None, None); jobs.len()];
    for probe in probes {
        let Ok(i) = jobs.binary_search_by(|job| job.job.cmp(&probe.job)) else {
            continue;
        };
        match probe.checkpoint {
            JobCheckpointKind::BeforeAgent => pairs[i].0 = Some(probe),
            JobCheckpointKind::AgentExited => pairs[i].1 = Some(probe),
            JobCheckpointKind::BeforeHarvest => {}
        }
    }
    jobs.iter()
        .zip(pairs)
        .filter_map(|(job, (before, after))| clean_route(job, before?, after?))
        .collect()
}

/// 與 finalize (q) 的單列條件相同；不符者不收錄（不捏造）。
fn clean_route(
    job: &TrialJob,
    before: &IsolationProbeRecord,
    after: &IsolationProbeRecord,
) -> Option<RouteIsolationEvidence> {
    let window_ms = job.window_ms?;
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
    let mut latest: std::collections::BTreeMap<_, &RouteIsolationEvidence> = Default::default();
    for route in candidates {
        let key = (&route.agent_model.harness, &route.agent_model.model);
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

/// 為每個必要路由挑一對（該路由的 job、與其在認證並行視窗內重疊且 UID 不同的另一 job），
/// 盡量重用已選的 job 以縮小證據集；結果以與 finalize 相同的 `concurrent_routes` 驗證。
/// `certified` 只含凍結 target repo 的認證視窗（P8b）。
/// 回傳 `(收錄的 job, 找不到配對的必要路由)`；缺任一路由時收錄集合不保證通過 finalize。
fn overlap_combination(
    candidates: &[RouteIsolationEvidence],
    required: &BTreeSet<(String, String)>,
    certified: &CertifiedWindows,
) -> (Vec<RouteIsolationEvidence>, Vec<(String, String)>) {
    let mut ordered: Vec<&RouteIsolationEvidence> = candidates
        .iter()
        .filter(|r| certified.intersects(r.window_ms))
        .collect();
    ordered.sort_by(|a, b| {
        (b.window_ms[0], &b.job.job, b.job.attempt).cmp(&(
            a.window_ms[0],
            &a.job.job,
            a.job.attempt,
        ))
    });
    // 依開始時間降序。若存在重疊，較早開始的那筆也一定與它前一筆重疊。
    if !ordered
        .windows(2)
        .any(|p| p[0].before.uid != p[1].before.uid)
        || !ordered
            .windows(2)
            .any(|p| p[1].window_ms[1] > p[0].window_ms[0])
    {
        return (Vec::new(), required.iter().cloned().collect());
    }
    let mut chosen: Vec<RouteIsolationEvidence> = Vec::new();
    let mut selected = BTreeSet::new();
    let mut missing = Vec::new();
    for key in required {
        // 保留原降序。相同分數只取第一對，所以先找能重用的配對，無法降低分數時就略過。
        let reused = ordered
            .iter()
            .copied()
            .filter(|r| selected.contains(&r.job))
            .collect::<Vec<_>>();
        let mut best = None;
        let mut score = 3; // 一對最多新增兩個 job。
        for &a in ordered.iter().filter(|r| r.matches_route(key)) {
            let added = usize::from(!selected.contains(&a.job));
            if added >= score {
                continue;
            }
            if let Some(&b) = reused.iter().find(|b| isolated_overlap(a, b, certified)) {
                best = Some((a, b));
                score = added;
                if score == 0 {
                    break;
                }
            } else if added + 1 < score {
                if let Some(&b) = ordered.iter().find(|b| isolated_overlap(a, b, certified)) {
                    best = Some((a, b));
                    score = added + 1;
                    if reused.is_empty() {
                        break;
                    }
                }
            }
        }
        match best {
            Some((a, b)) => {
                for route in [a, b] {
                    if selected.insert(&route.job) {
                        chosen.push(route.clone());
                    }
                }
            }
            None => missing.push(key.clone()),
        }
    }

    chosen.sort_unstable_by(|a, b| {
        (a.window_ms[0], &a.job.job, a.job.attempt).cmp(&(
            b.window_ms[0],
            &b.job.job,
            b.job.attempt,
        ))
    });
    (chosen, missing)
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
    config: &DaemonConfig,
) -> Result<String, CliError> {
    let service_uids = config.service_uid_set();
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
    trial_sampler::visit_host_events(host_dir, &mut |_| {})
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
    let active = facts::load_active_measurement_freeze(&tx).map_err(store)?;
    if active.as_ref() != Some(&(freeze.clone(), installed)) {
        return Err(refused(&["(draft) active freeze 已切換".into()]));
    }
    let input = thala_domain::measurement::measurement_input(freeze).map_err(|e| refused(&[e]))?;
    let jobs = trial_jobs(&tx, freeze, installed, now).map_err(store)?;
    if jobs.iter().any(|j| {
        j.agent_model.harness != "local" && !input.required_routes.contains(&j.agent_model)
    }) {
        return Err(refused(&["(draft) 正式 job 超出凍結名單".into()]));
    }

    let probes = facts::load_isolation_probes(&tx).map_err(store)?;
    let resolutions = facts::load_egress_resolutions(&tx, None).map_err(store)?;
    let proxy_evidence = facts::load_judgment_proxy_evidence(&tx).map_err(store)?;
    // P10a（sol 審查 D）：與 finalize 相同的歷史判定，草稿一併列出歷史阻擋與揭露。
    let history = report_history(&tx, &jobs, installed, now).map_err(store)?;

    let required = required_routes(input, &jobs);
    let candidates = clean_routes(&jobs, &probes);
    drop(probes);
    let mut gaps: Vec<String> = required
        .iter()
        .filter(|key| !candidates.iter().any(|route| route.matches_route(key)))
        .map(|(harness, model)| format!("{harness}/{model} 無可用 Clean 探針的 job"))
        .collect();
    // 與 finalize 同源：認證過的並行視窗（`load_parallel_windows`），經同一個轉換入口限縮到凍結
    // target repo 並保留視窗識別（P8b）。
    let certified = CertifiedWindows::for_freeze(
        &facts::load_parallel_windows(&tx, freeze, now).map_err(store)?,
        freeze,
        &jobs,
    );
    let (mut combination, mut unpaired) = overlap_combination(&candidates, &required, &certified);
    let mut outside_window = false;
    let mut window_note = false;
    if !unpaired.is_empty() {
        // 認證視窗內找不到：改以不限視窗找（僅供提示，finalize 仍會以認證視窗擋下）。
        let (loose, loose_unpaired) =
            overlap_combination(&candidates, &required, &certified.without_time_limit());
        if loose_unpaired.is_empty() {
            combination = loose;
            unpaired = Vec::new();
            outside_window = true;
        }
    }
    let routes = if unpaired.is_empty() && !outside_window {
        combination
    } else if unpaired.is_empty() {
        window_note = true;
        combination
    } else {
        if gaps.is_empty() {
            for (harness, model) in &unpaired {
                gaps.push(format!(
                    "{harness}/{model} 找不到與不同 UID job 時間重疊的 Clean job"
                ));
            }
        }
        // 無合格配對：退回各路由最新的 Clean job，finalize (q) 仍會擋下。
        latest_per_route(&candidates)
    };

    // (t)：與 finalize 相同的 job 視窗、resolution 對應與 container 視窗。
    let window = trial_egress_window(&tx, freeze, installed, &jobs).map_err(store)?;
    let events = trial_sampler::load_host_events_chained(host_dir, window, &tx)
        .map_err(|_| refused(&["(draft) host 擷取完整性或時間覆蓋不足".into()]))?;
    let provider_hosts = trial_sampler::egress_provider_hosts();
    let daemon_hosts = trial_sampler::egress_daemon_hosts();
    let samples = trial_sampler::EgressSamples::load(
        &tx,
        &events,
        config.egress_judgment_uid(),
        (window[0], window[1]),
        &proxy_evidence,
        jobs.iter().filter_map(TrialJob::egress_window),
    )
    .map_err(store)?;
    let host_events_digest = Digest::of_slice(&events);
    let evidence = trial_sampler::EgressEvidence::new(
        &samples,
        &resolutions,
        events.into(),
        &proxy_evidence,
        &provider_hosts,
        &service_uids,
    );
    let verdicts = evidence.resolved_verdicts(jobs.iter().map(|job| {
        (
            &job.job,
            job.agent_model.harness.as_str(),
            job.window_ms.map(|[start, end]| (start, end)),
        )
    }));
    let mut rows = Vec::with_capacity(jobs.len());
    let mut windows = Vec::new();
    let mut windowless = Vec::new();
    for (job, verdict) in jobs.iter().zip(verdicts) {
        if let Some([start, stop]) = job.window_ms {
            windows.push((job.job.clone(), start, stop));
        } else {
            windowless.push(format!("{}@{}", job.job.job, job.job.attempt));
        }
        rows.push(JobEgressEvidence {
            agent_model: job.agent_model.clone(),
            job: job.job.clone(),
            window_ms: job.window_ms.unwrap_or([0, 0]),
            verdict: verdict.unwrap_or(EgressVerdict::NoHostEvidence),
        });
    }
    let mut container = evidence.container_verdict(&daemon_hosts, &windows);
    if container.is_empty() {
        container.push(EgressVerdict::Clean);
    }
    let summary = EgressSummary {
        freeze: freeze.freeze_digest,
        window_ms: window,
        host_events_digest,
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
    if window_note {
        text.push_str(
            "\n注意 (q)：必要路由的重疊不在任何認證並行視窗內，finalize (q) 會擋下，需先形成並認證並行視窗",
        );
    }
    for job in &windowless {
        text.push_str(&format!(
            "\n缺口 (t)：job {job} 無有效視窗，判為 NoHostEvidence"
        ));
    }
    // R84（M5 出關整合修正包 P8a）：揭露的外連與仍擋定稿的項目分開列；P10a 起歷史判定也列（與 finalize 同源）。
    let findings = summary
        .jobs
        .iter()
        .map(|row| {
            (
                format!("job {}@{}", row.job.job, row.job.attempt),
                &row.verdict,
            )
        })
        .chain(
            summary
                .container
                .iter()
                .map(|verdict| ("容器層".to_owned(), verdict)),
        );
    for (subject, verdict) in findings {
        let Some(line) = egress_finding_line(&subject, verdict) else {
            continue;
        };
        if egress_verdict_blocks(verdict) {
            text.push_str(&format!("\n阻擋 (t)：{line}"));
        } else {
            text.push_str(&format!(
                "\n揭露 (t)：{line}（owner R84：只記錄、揭露，不擋定稿）"
            ));
        }
    }
    let history = trial_sampler::EgressHistory::new(&history);
    let container = history.container(installed, now);
    let histories = summary
        .jobs
        .iter()
        .map(|row| {
            (
                format!("job {}@{}", row.job.job, row.job.attempt),
                history.records(Some(&row.job)),
            )
        })
        .chain(std::iter::once(("容器層".to_owned(), container.as_slice())));
    for (subject, records) in histories {
        let (blocking, disclosed) = history_findings(&subject, records);
        if let Some(line) = blocking {
            text.push_str(&format!("\n阻擋 (t)：{line}"));
        }
        for line in disclosed {
            text.push_str(&format!(
                "\n揭露 (t)：{line}（歷史判定；owner R84：只記錄、揭露，不擋定稿）"
            ));
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::super::finalize::concurrent_routes;
    use super::*;
    use std::collections::BTreeMap;
    use thala_domain::authorization::AgentModel;
    use thala_domain::ids::ClaimId;
    use thala_domain::job::JobRef;
    use thala_domain::measurement::ParallelWindowView;

    /// `repo` 的認證視窗（時段以毫秒給、須為整秒），claims 含 j-a～j-d 的根 claim。
    fn certified_in(repo: &str, windows_ms: &[[u64; 2]]) -> CertifiedWindows {
        let windows: Vec<_> = windows_ms
            .iter()
            .map(|window_ms| ParallelWindowView {
                repo: repo.into(),
                start_unix: window_ms[0] / 1000,
                end_unix: window_ms[1] / 1000,
                claims: BTreeSet::from([ClaimId::from("root")]),
                min_concurrent_claims: 3,
                gap_tolerance_secs: 300,
                isolation_violations: 0,
                certified: true,
            })
            .collect();
        let roots: BTreeMap<JobRef, ClaimId> = ["j-a", "j-b", "j-c", "j-d"]
            .into_iter()
            .map(|job| {
                (
                    JobRef {
                        job: job.into(),
                        attempt: 1,
                    },
                    ClaimId::from("root"),
                )
            })
            .collect();
        CertifiedWindows::new("owner/repo", &windows, roots)
    }

    fn certified(windows_ms: &[[u64; 2]]) -> CertifiedWindows {
        certified_in("owner/repo", windows_ms)
    }

    fn route(harness: &str, job: &str, uid: u32, window_s: [u64; 2]) -> RouteIsolationEvidence {
        let job = JobRef {
            job: job.into(),
            attempt: 1,
        };
        let probe = |checkpoint| IsolationProbeRecord {
            job: job.clone(),
            checkpoint,
            uid,
            attempts: 4,
            denied: 4,
            leaked: Vec::new(),
            residue_found: 0,
        };
        RouteIsolationEvidence {
            agent_model: AgentModel {
                harness: harness.into(),
                model: "m".into(),
            },
            job: job.clone(),
            window_ms: [window_s[0] * 1000, window_s[1] * 1000],
            before: probe(JobCheckpointKind::BeforeAgent),
            after: probe(JobCheckpointKind::AgentExited),
        }
    }

    #[test]
    fn draft_keeps_last_probe_per_checkpoint_and_attempt_in_job_order() {
        let first = route("a", "j-a", 4, [10, 20]);
        let last = route("b", "j-z", 8, [20, 30]);
        let job = |r: &RouteIsolationEvidence, attempt| TrialJob {
            job: JobRef {
                job: r.job.job.clone(),
                attempt,
            },
            agent_model: r.agent_model.clone(),
            window_ms: Some(r.window_ms),
            root_claim: "root".into(),
        };
        let jobs = [job(&first, 1), job(&first, 2), job(&last, 1)];
        let mut denied = first.before.clone();
        denied.denied = 0;
        let mut retry = first.after.clone();
        retry.job.attempt = 2;
        let mut probes = vec![
            last.after.clone(),
            denied.clone(),
            first.after.clone(),
            retry,
            route("a", "j-b", 7, [1, 2]).before,
            first.before.clone(),
            last.before.clone(),
        ];
        let clean = clean_routes(&jobs, &probes);
        assert_eq!(clean.len(), 2);
        assert_eq!(clean[0].job, first.job);
        assert_eq!(clean[1].job, last.job);
        probes.push(denied);
        let clean = clean_routes(&jobs, &probes);
        assert_eq!(clean.len(), 1);
        assert_eq!(clean[0].job, last.job);
    }

    fn required(harnesses: &[&str]) -> BTreeSet<(String, String)> {
        harnesses
            .iter()
            .map(|harness| ((*harness).to_owned(), "m".to_owned()))
            .collect()
    }

    /// R63：草稿為每條必要路由挑一個認證視窗內與不同 UID job 重疊的配對；沒有配對的路由列為缺口。
    #[test]
    fn draft_prefers_reuse_then_the_first_pair_in_descending_order() {
        let windows = certified(&[[0, 100_000]]);
        let routes = [
            route("a", "j-a", 1, [10, 25]),
            route("b", "j-b", 2, [11, 45]),
            route("c", "j-c", 3, [30, 65]),
            route("d", "j-d", 4, [40, 60]),
        ];
        // a 只與 b 重疊。c 可以選較新的 d，但應優先沿用 b。
        let (chosen, missing) = overlap_combination(&routes, &required(&["a", "c"]), &windows);
        assert!(missing.is_empty());
        let jobs = |rows: &[RouteIsolationEvidence]| {
            rows.iter()
                .map(|row| row.job.job.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(jobs(&chosen), ["j-a", "j-b", "j-c"]);
        // 同一開始時間取較大的 job 編號，同一編號則保留第一筆。首尾相接不算重疊。
        let tied = [
            route("b", "j-b", 2, [20, 35]),
            route("c", "j-c", 3, [20, 30]),
            route("c", "j-c", 4, [20, 40]),
            route("d", "j-d", 5, [25, 40]),
            routes[0].clone(),
        ];
        let (chosen, missing) = overlap_combination(&tied, &required(&["a"]), &windows);
        assert!(missing.is_empty());
        assert_eq!(jobs(&chosen), ["j-a", "j-c"]);
        assert_eq!(chosen[1].before.uid, 3);
    }

    #[test]
    fn m5_exit_c02_overlap_combination_pairs_each_route_and_reports_unpaired() {
        let candidates = vec![
            route("a", "j-a", 1, [0, 100]),
            route("b", "j-b", 2, [50, 150]),
            route("c", "j-c", 3, [140, 250]),
            route("d", "j-d", 3, [240, 300]),
        ];
        let windows = certified(&[[0, 300_000]]);
        let (chosen, unpaired) =
            overlap_combination(&candidates, &required(&["a", "b", "c"]), &windows);
        assert!(unpaired.is_empty(), "{unpaired:?}");
        assert!(concurrent_routes(
            &chosen,
            &required(&["a", "b", "c"]),
            &windows
        ));
        // d 只和相同 UID 的 c 重疊：沒有合格配對。
        let (_, unpaired) = overlap_combination(&candidates, &required(&["a", "d"]), &windows);
        assert_eq!(unpaired, vec![("d".to_owned(), "m".to_owned())]);
        // 認證視窗外：全部沒有配對。
        let (_, unpaired) = overlap_combination(
            &candidates,
            &required(&["a"]),
            &certified(&[[200_000, 300_000]]),
        );
        assert_eq!(unpaired.len(), 1);
    }

    /// M5 出關整合修正包 P8b（R63）：只有其他 repo 的認證視窗時，草稿找不到認證視窗內的配對；
    /// 不限時段的提示仍找得到（stdout 會出「注意 (q)」，finalize 擋下）。
    #[test]
    fn m5_exit_p8b_r63_other_repo_window_leaves_routes_unpaired() {
        let candidates = vec![
            route("a", "j-a", 1, [0, 100]),
            route("b", "j-b", 2, [50, 150]),
        ];
        let other = certified_in("other/repo", &[[0, 300_000]]);
        let (_, unpaired) = overlap_combination(&candidates, &required(&["a", "b"]), &other);
        assert_eq!(unpaired.len(), 2, "{unpaired:?}");
        let (chosen, unpaired) = overlap_combination(
            &candidates,
            &required(&["a", "b"]),
            &other.without_time_limit(),
        );
        assert!(unpaired.is_empty(), "{unpaired:?}");
        assert_eq!(chosen.len(), 2);
    }
}
