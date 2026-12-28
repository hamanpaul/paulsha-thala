//! §7.5 X3：#1302 target identity 不符計數與 restart 丟 job 計數（F-X3-1、F-X3-2）。

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use thala_domain::ids::{ClaimId, StageId};
use thala_domain::job::{Job, JobRef, JobState};
use thala_domain::measurement::{CohortReportView, MeasurementFreezeRecord};
use thala_store::facts;

use crate::cli::CliError;

/// `BindingMismatch::BuildId` 的 JSON 標籤；與 0002 觸發器的 `instr(mismatch_json, '"build_id"')` 同一判準。
const BUILD_ID_MISMATCH: &str = "\"build_id\"";

/// 未被攔下（applied）卻記有 build-id／target identity 不符的 job result 數；history_only 已攔下、不計。
/// 以原文比對，竄改成無法解碼的 mismatch 文字仍會被數到。
fn count_mismatch(count: &mut u32, applied: bool, mismatch: Option<&str>) {
    if applied && mismatch.is_some_and(|text| text.contains(BUILD_ID_MISMATCH)) {
        *count = count.saturating_add(1);
    }
}

struct Launch {
    job: JobRef,
    before: String,
    current: Option<String>,
}

#[derive(Default)]
struct StageJobs {
    latest_attempt: u32,
    launches: Vec<Launch>,
}

fn record_job(stages: &mut BTreeMap<(ClaimId, StageId), StageJobs>, job: Job) {
    // 新 attempt 可能換了 job id，也可能尚未啟動或已經收取。
    let stage = stages.entry((job.claim, job.stage)).or_default();
    stage.latest_attempt = stage.latest_attempt.max(job.r#ref.attempt);
    let Some(launch) = job.last_runtime_envelope else {
        return;
    };
    let current = match job.state {
        JobState::Terminal { collected: true } => return,
        JobState::Launched(envelope) => Some(envelope.runtime_instance_id),
        _ => None,
    };
    stage.launches.push(Launch {
        job: job.r#ref,
        before: launch.runtime_instance_id,
        current,
    });
}

/// 重啟前已啟動且尚未收取的 job，若沒有重新接手，也沒有退出後的新 attempt，則計為丟失。
fn count_restart_losses<'a>(
    stages: &'a BTreeMap<(ClaimId, StageId), StageJobs>,
    exits: &'a BTreeMap<JobRef, String>,
    lost: &'a mut u32,
) -> impl FnMut(&str, &str) + 'a {
    let mut launches = None;
    move |before, after| {
        let mut check = |launch: &Launch| {
            if launch.current.as_deref() != Some(after) {
                *lost = lost.saturating_add(1);
            }
        };
        // 第一筆重啟直接判斷。其餘待確認的啟動按 instance 排序，不留整段歷史。
        let pending = launches.get_or_insert_with(|| {
            let mut pending = Vec::new();
            for stage in stages.values() {
                for launch in &stage.launches {
                    if stage.latest_attempt > launch.job.attempt && exits.contains_key(&launch.job)
                    {
                        continue;
                    }
                    if launch.before == before {
                        check(launch);
                    } else {
                        pending.push((launch.before.as_str(), Some(launch)));
                    }
                }
            }
            pending.sort_unstable_by_key(|(id, _)| *id);
            pending
        });
        let start = pending.partition_point(|(id, _)| *id < before);
        // 保留排序鍵，取走已判斷的項目，同一個 instance 只採用第一次符合的變更。
        for (id, entry) in &mut pending[start..] {
            if *id != before {
                break;
            }
            let Some(launch) = entry.take() else {
                break;
            };
            check(launch);
        }
    }
}

/// 以 cohort claim（含子 claim）的 job 與凍結安裝後的 runtime instance 變更填入兩個 X3 計數。
/// 重啟時刻只取 C8 的 runtime instance 變更；instance 未變的 Core／daemon 重啟沒有 facts 列。
pub(super) fn populate(
    connection: &Connection,
    freeze: &MeasurementFreezeRecord,
    report: &mut CohortReportView,
) -> Result<(), CliError> {
    let installed_seq = facts::load_measurement_freezes(connection)
        .map_err(|_| CliError::Store)?
        .into_iter()
        .find(|(record, _, _, _)| record.freeze_digest == freeze.freeze_digest)
        .map(|(_, _, seq, _)| seq)
        .ok_or(CliError::Store)?;
    let claims: BTreeSet<&ClaimId> = report
        .items
        .iter()
        .flat_map(|item| item.claims.iter().chain(&item.child_claims))
        .collect();
    let mut mismatches = 0_u32;
    let mut stages = BTreeMap::new();
    let mut exits = BTreeMap::new();
    for claim in claims {
        facts::visit_job_result_acceptances(connection, claim, &mut |_, _, applied, mismatch| {
            count_mismatch(&mut mismatches, applied, mismatch);
        })
        .map_err(|_| CliError::Store)?;
        facts::visit_jobs(connection, claim, &mut |job| record_job(&mut stages, job))
            .map_err(|_| CliError::Store)?;
        exits.extend(
            facts::load_process_tree_exits(connection, claim).map_err(|_| CliError::Store)?,
        );
    }
    let mut lost = 0;
    facts::visit_runtime_restarts(
        connection,
        installed_seq,
        &mut count_restart_losses(&stages, &exits, &mut lost),
    )
    .map_err(|_| CliError::Store)?;
    report.target_identity_mismatches = mismatches;
    report.restart_lost_jobs = lost;
    Ok(())
}

/// 文字報表的 X3 計數列；任一計數非 0 即標未交付（#1302 另需 F-RC1，計數為 0 不代表已交付）。
pub(super) fn text_line(target_identity_mismatches: u32, restart_lost_jobs: u32) -> String {
    let mut line = format!(
        "X3 #1302 target identity 不符：{target_identity_mismatches}；restart 丟 job：{restart_lost_jobs}"
    );
    if target_identity_mismatches > 0 || restart_lost_jobs > 0 {
        line.push_str("（X3 未交付）");
    }
    line
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use thala_domain::authorization::AgentModel;
    use thala_domain::digest::Digest;
    use thala_domain::ids::{ClaimId, JobId, ReservationId, Seq, StageId};
    use thala_domain::job::{InputManifest, Job, JobRef, JobState, RuntimeEnvelope, Shell};
    use thala_domain::persona::Persona;

    use super::{text_line, BUILD_ID_MISMATCH};

    type StoredAcceptance = (JobRef, Seq, bool, Option<String>);

    fn target_identity_mismatches(results: &[StoredAcceptance]) -> u32 {
        let mut count = 0;
        for (_, _, applied, mismatch) in results {
            super::count_mismatch(&mut count, *applied, mismatch.as_deref());
        }
        count
    }

    fn restart_lost_jobs(
        jobs: &[Job],
        exits: &BTreeMap<JobRef, String>,
        restarts: &[(String, String)],
    ) -> u32 {
        let mut stages = BTreeMap::new();
        for job in jobs {
            super::record_job(&mut stages, job.clone());
        }
        let mut lost = 0;
        let mut count = super::count_restart_losses(&stages, exits, &mut lost);
        for (before, after) in restarts {
            count(before, after);
        }
        drop(count);
        lost
    }

    fn job_ref(name: &str, attempt: u32) -> JobRef {
        JobRef {
            job: JobId::from(name),
            attempt,
        }
    }

    fn envelope(instance: &str, nonce: &str) -> RuntimeEnvelope {
        RuntimeEnvelope {
            runtime_instance_id: instance.into(),
            pid: 41,
            process_start_time: 42,
            process_group_id: 41,
            nonce: nonce.into(),
        }
    }

    fn job(name: &str, attempt: u32, state: JobState, instance: Option<&str>) -> Job {
        Job {
            r#ref: job_ref(name, attempt),
            claim: ClaimId::from("x3-claim"),
            stage: StageId::from("build"),
            persona: Persona::Builder,
            agent_model: AgentModel {
                harness: "claude".into(),
                model: "haiku".into(),
            },
            shell: Shell::Bash,
            stage_contract_digest: Digest([1; 32]),
            input: InputManifest {
                child_inputs: Default::default(),
                skill_list_digest: Digest([2; 32]),
                required_skill_digests: BTreeSet::new(),
                seed_inputs: BTreeMap::new(),
                candidate_input: None,
                ship_candidate_input: None,
                memory_bundle: None,
                expected_build: None,
            },
            reservation: ReservationId::from(format!("r-{name}@{attempt}")),
            generation: 0,
            state,
            last_runtime_envelope: instance.map(|instance| envelope(instance, name)),
            current: true,
        }
    }

    fn launched(name: &str, attempt: u32, instance: &str) -> Job {
        job(
            name,
            attempt,
            JobState::Launched(envelope(instance, name)),
            Some(instance),
        )
    }

    /// F-X3-1：未被攔下的 build-id 不符計 1、X3 #1302 未交付；history_only（已攔下）計 0。
    #[test]
    fn x3_cohort_target_identity_mismatch_count_zero() {
        let applied_build = (
            job_ref("x3-applied", 1),
            Seq(7),
            true,
            Some(r#"["build_id"]"#.to_owned()),
        );
        let blocked_build = (
            job_ref("x3-blocked", 1),
            Seq(8),
            false,
            Some(r#"["build_id"]"#.to_owned()),
        );
        let applied_clean = (job_ref("x3-clean", 1), Seq(9), true, None);
        let applied_other = (
            job_ref("x3-other", 1),
            Seq(10),
            true,
            Some(r#"["agent_model"]"#.to_owned()),
        );

        let count = target_identity_mismatches(&[
            applied_build.clone(),
            blocked_build.clone(),
            applied_clean.clone(),
            applied_other.clone(),
        ]);
        assert_eq!(count, 1);
        assert!(
            text_line(count, 0).contains("未交付"),
            "{}",
            text_line(count, 0)
        );

        // 反例：已攔下（history_only）、無不符與非 target identity 的不符都不計。
        let count = target_identity_mismatches(&[blocked_build, applied_clean, applied_other]);
        assert_eq!(count, 0);
        assert!(
            !text_line(count, 0).contains("未交付"),
            "{}",
            text_line(count, 0)
        );
    }

    #[test]
    fn x3_build_id_token_matches_binding_mismatch_tag() {
        assert_eq!(
            serde_json::to_string(&thala_domain::job::BindingMismatch::BuildId).unwrap(),
            BUILD_ID_MISMATCH
        );
    }

    #[test]
    fn x3_target_identity_counts_tampered_undecodable_mismatch_text() {
        let tampered = (
            job_ref("x3-tampered", 1),
            Seq(11),
            true,
            Some(r#"{"build_id": "truncated"#.to_owned()),
        );
        assert_eq!(target_identity_mismatches(&[tampered]), 1);
    }

    #[test]
    fn x3_restart_lost_job_requires_reattach_collection_or_new_attempt() {
        let restarts = [("ri-before".to_owned(), "ri-after".to_owned())];
        let exits = BTreeMap::from([(job_ref("x3-absent", 1), "runtime_instance_changed".into())]);

        // 重啟前 launch、無任何後續 → 1。
        let lost = launched("x3-lost", 1, "ri-before");
        let count = restart_lost_jobs(&[lost], &BTreeMap::new(), &restarts);
        assert_eq!(count, 1);
        assert!(
            text_line(0, count).contains("未交付"),
            "{}",
            text_line(0, count)
        );

        // confirmed absent 但沒有新 attempt → 仍計 1；有新 attempt → 0。
        let absent = launched("x3-absent", 1, "ri-before");
        assert_eq!(
            restart_lost_jobs(std::slice::from_ref(&absent), &exits, &restarts),
            1
        );
        let retry = job("x3-absent", 2, JobState::Ready, None);
        assert_eq!(
            restart_lost_jobs(&[absent.clone(), retry], &exits, &restarts),
            0
        );

        // 新 attempt 必須屬同一 claim 與 stage。
        let mut elsewhere = job("x3-absent", 2, JobState::Ready, None);
        elsewhere.stage = StageId::from("review");
        assert_eq!(
            restart_lost_jobs(&[absent, elsewhere], &exits, &restarts),
            1
        );

        // terminal 已收取 → 0；terminal 未收取且無 confirmed absent → 1。
        let collected = job(
            "x3-collected",
            1,
            JobState::Terminal { collected: true },
            Some("ri-before"),
        );
        let uncollected = job(
            "x3-uncollected",
            1,
            JobState::Terminal { collected: false },
            Some("ri-before"),
        );
        assert_eq!(
            restart_lost_jobs(&[collected], &BTreeMap::new(), &restarts),
            0
        );
        assert_eq!(
            restart_lost_jobs(&[uncollected], &BTreeMap::new(), &restarts),
            1
        );

        // 同一 runtime instance 下的重啟：仍 launched＝reattached → 0。
        let same = [("ri-same".to_owned(), "ri-same".to_owned())];
        let reattached = launched("x3-reattached", 1, "ri-same");
        assert_eq!(restart_lost_jobs(&[reattached], &BTreeMap::new(), &same), 0);
    }

    #[test]
    fn x3_restart_uses_first_transition_and_later_attempt_in_the_same_claim_and_stage() {
        let lost = launched("original", 3, "before");
        let mut retry = job(
            "different-id",
            4,
            JobState::Terminal { collected: true },
            None,
        );
        let exits = BTreeMap::from([(lost.r#ref.clone(), "tree_exited".into())]);
        let restarts = [
            ("before".into(), "after".into()),
            ("before".into(), "before".into()),
        ];
        let count = |retry: Job| restart_lost_jobs(&[retry, lost.clone()], &exits, &restarts);
        assert_eq!(count(retry.clone()), 0);
        retry.r#ref.attempt = 3;
        assert_eq!(count(retry.clone()), 1);
        retry.r#ref.attempt = 4;
        retry.claim = ClaimId::from("unrelated");
        assert_eq!(count(retry), 1);
    }

    #[test]
    fn x3_restart_lost_job_ignores_jobs_outside_restarted_instances() {
        let restarts = [("ri-before".to_owned(), "ri-after".to_owned())];
        let ready = job("x3-ready", 1, JobState::Ready, None);
        let after = launched("x3-after", 1, "ri-after");
        let older = launched("x3-older", 1, "ri-older");
        assert_eq!(
            restart_lost_jobs(&[ready, after, older], &BTreeMap::new(), &restarts),
            0
        );
        assert_eq!(
            restart_lost_jobs(
                &[launched("x3-lost", 1, "ri-before")],
                &BTreeMap::new(),
                &[]
            ),
            0
        );
    }
}
