//! 舊環境退役的可續跑編排；實際操作由呼叫端提供。
#![allow(dead_code)]
use super::retire::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use thala_domain::replacement_fence::{
    InstallerItemKey, InstallerItemScopeKind, InstallerRunRecord,
};

pub trait RetireHostPort {
    fn close_intake(&mut self) -> Result<(), String>;
    fn facts(&mut self) -> Result<RetireFactsRecord, String>;
    fn preserve(&mut self, retain_until_unix: i64) -> Result<PreservationManifestRecord, String>;
    fn expected_refs(&mut self) -> Result<Vec<PreservedRefRecord>, String>;
    fn expected_evidence(&mut self) -> Result<Vec<String>, String>;
    fn min_retain_until_unix(&mut self) -> Result<i64, String>;
    fn closed_claims(&mut self) -> Result<Vec<ReadbackCandidateRecord>, String>;
    fn readback(
        &mut self,
        sample: &ReadbackCandidateRecord,
        manifest: &PreservationManifestRecord,
    ) -> Result<ReadbackResultRecord, String>;
    fn set_restart_no(&mut self) -> Result<(), String>;
    fn stop_container(&mut self) -> Result<(), String>;
    fn container_running(&mut self) -> Result<Option<bool>, String>;
    fn restart_policy(&mut self) -> Result<Option<String>, String>;
    fn switch_consumers(&mut self) -> Result<(), String>;
    fn restore_restart_policy(&mut self, policy: &str) -> Result<(), String>;
    fn start_container(&mut self) -> Result<(), String>;
    fn restore_consumers(&mut self) -> Result<(), String>;
    fn reopen_intake(&mut self) -> Result<(), String>;
    fn remove_container(&mut self) -> Result<(), String>;
    fn existing_volumes(&mut self) -> Result<Vec<String>, String>;
    fn remove_volume(&mut self, name: &str) -> Result<(), String>;
}
pub trait RetireJournalPort {
    fn intent(&self, step: &str) -> Result<bool, String>;
    fn completed(&self, step: &str) -> Result<bool, String>;
    fn record_intent(&mut self, step: &str) -> Result<(), String>;
    fn record_result(&mut self, step: &str, value: Value) -> Result<(), String>;
    fn result(&self, step: &str) -> Result<Option<Value>, String>;
}
#[derive(Default)]
pub struct RetireMemoryJournalRecord {
    items: BTreeMap<String, Option<Value>>,
}
impl RetireJournalPort for RetireMemoryJournalRecord {
    fn intent(&self, s: &str) -> Result<bool, String> {
        Ok(self.items.contains_key(s))
    }
    fn completed(&self, s: &str) -> Result<bool, String> {
        Ok(self.items.get(s).is_some_and(Option::is_some))
    }
    fn record_intent(&mut self, s: &str) -> Result<(), String> {
        self.items.entry(s.into()).or_insert(None);
        Ok(())
    }
    fn record_result(&mut self, s: &str, v: Value) -> Result<(), String> {
        let item = self.items.get_mut(s).ok_or("缺少意圖")?;
        if item.as_ref().is_some_and(|old| old != &v) {
            return Err("結果不可改寫".into());
        }
        *item = Some(v);
        Ok(())
    }
    fn result(&self, s: &str) -> Result<Option<Value>, String> {
        Ok(self.items.get(s).cloned().flatten())
    }
}
pub(crate) struct RetireReplacementJournal<'a> {
    run: &'a mut InstallerRunRecord,
    persist: &'a mut dyn FnMut(&InstallerRunRecord) -> Result<(), String>,
}
impl<'a> RetireReplacementJournal<'a> {
    pub(crate) fn new(
        run: &'a mut InstallerRunRecord,
        persist: &'a mut dyn FnMut(&InstallerRunRecord) -> Result<(), String>,
    ) -> Result<Self, String> {
        if run.replacement.is_none() {
            return Err("缺少 replacement 紀錄".into());
        }
        Ok(Self { run, persist })
    }
    fn key(s: &str) -> InstallerItemKey {
        InstallerItemKey {
            scope: InstallerItemScopeKind::Retire,
            id: "retire".into(),
            step: s.into(),
        }
    }
}
impl RetireJournalPort for RetireReplacementJournal<'_> {
    fn intent(&self, s: &str) -> Result<bool, String> {
        Ok(self
            .run
            .replacement
            .as_ref()
            .unwrap()
            .item_intended(&Self::key(s)))
    }
    fn completed(&self, s: &str) -> Result<bool, String> {
        Ok(self
            .run
            .replacement
            .as_ref()
            .unwrap()
            .item_completed(&Self::key(s)))
    }
    fn record_intent(&mut self, s: &str) -> Result<(), String> {
        self.run
            .replacement
            .as_mut()
            .unwrap()
            .record_item_intent(Self::key(s), None)?;
        (self.persist)(self.run)
    }
    fn record_result(&mut self, s: &str, v: Value) -> Result<(), String> {
        self.run.replacement.as_mut().unwrap().record_item_result(
            &Self::key(s),
            serde_json::to_string(&v).map_err(|e| e.to_string())?,
        )?;
        (self.persist)(self.run)
    }
    fn result(&self, s: &str) -> Result<Option<Value>, String> {
        self.run
            .replacement
            .as_ref()
            .unwrap()
            .items
            .iter()
            .find(|i| i.key == Self::key(s))
            .and_then(|i| i.observation.as_ref())
            .map(|v| serde_json::from_str(v).map_err(|e| e.to_string()))
            .transpose()
    }
}
#[derive(Serialize, Deserialize)]
struct PreservationRecord {
    manifest: PreservationManifestRecord,
    expected_refs: Vec<PreservedRefRecord>,
    expected_evidence: Vec<String>,
    min_retain_until_unix: i64,
    closed_claims: Vec<ReadbackCandidateRecord>,
    samples: Vec<ReadbackCandidateRecord>,
}
#[derive(Serialize, Deserialize)]
struct ReadbackRecord {
    samples: Vec<ReadbackCandidateRecord>,
    results: Vec<ReadbackResultRecord>,
}
pub(crate) fn step_name(k: RetireStepKind) -> &'static str {
    match k {
        RetireStepKind::CloseWrites => "close_writes",
        RetireStepKind::ConfirmZeros => "confirm_zeros",
        RetireStepKind::Preserve => "preserve",
        RetireStepKind::Readback => "readback",
        RetireStepKind::DisableRestart => "disable_restart",
        RetireStepKind::StopContainer => "stop_container",
        RetireStepKind::ConfirmStopped => "confirm_stopped",
        RetireStepKind::SwitchConsumers => "switch_consumers",
        RetireStepKind::RemoveContainer => "remove_container",
        RetireStepKind::RemoveVolumes => "remove_volumes",
    }
}
fn load<T: serde::de::DeserializeOwned>(
    j: &impl RetireJournalPort,
    step: &str,
) -> Result<T, String> {
    serde_json::from_value(
        j.result(step)?
            .ok_or_else(|| format!("缺少步驟結果：{step}"))?,
    )
    .map_err(|e| e.to_string())
}
fn encode<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}
fn checked_plan(plan: &[RetireStepRecord]) -> Result<(), String> {
    let expected = [
        RetireStepKind::CloseWrites,
        RetireStepKind::ConfirmZeros,
        RetireStepKind::Preserve,
        RetireStepKind::Readback,
        RetireStepKind::DisableRestart,
        RetireStepKind::StopContainer,
        RetireStepKind::ConfirmStopped,
        RetireStepKind::SwitchConsumers,
        RetireStepKind::RemoveContainer,
        RetireStepKind::RemoveVolumes,
    ];
    if plan.len() != expected.len()
        || plan.iter().zip(expected).enumerate().any(|(i, (s, k))| {
            s.kind != k
                || s.stage
                    != if i < 8 {
                        RetireStageKind::BeforeIrreversible
                    } else {
                        RetireStageKind::Irreversible
                    }
        })
    {
        return Err("退役計畫順序錯誤".into());
    }
    Ok(())
}
pub fn retire_before_irreversible(
    port: &mut impl RetireHostPort,
    journal: &mut impl RetireJournalPort,
    plan: &[RetireStepRecord],
    seed: &str,
    sample_count: usize,
) -> Result<(), String> {
    checked_plan(plan)?;
    if journal.completed("restored")? {
        return Err("退役已恢復，需新的 run".into());
    }
    for step in &plan[..8] {
        let name = step_name(step.kind);
        if journal.completed(name)? {
            continue;
        }
        if step.kind == RetireStepKind::CloseWrites && !journal.completed("intake_original")? {
            let closed = port.facts()?.intake_closed.ok_or("intake 原狀不明")?;
            journal.record_intent("intake_original")?;
            journal.record_result("intake_original", json!({"intake_closed": closed}))?;
        }
        if step.kind == RetireStepKind::DisableRestart && !journal.completed("restart_original")? {
            let policy = port.restart_policy()?.ok_or("重新啟動策略原狀不明")?;
            journal.record_intent("restart_original")?;
            journal.record_result("restart_original", json!({"policy": policy}))?;
        }
        journal.record_intent(name)?;
        let value = match step.kind {
            RetireStepKind::CloseWrites => {
                port.close_intake()?;
                Value::Null
            }
            RetireStepKind::ConfirmZeros => {
                let facts = port.facts()?;
                let verdict = judge_retire_ready(&facts)?;
                if !verdict.blockers.is_empty() {
                    return Err(format!("退役受阻：{:?}", verdict.blockers));
                }
                encode(facts)?
            }
            RetireStepKind::Preserve => {
                let min = port.min_retain_until_unix()?;
                let manifest = port.preserve(min)?;
                let refs = port.expected_refs()?;
                let evidence = port.expected_evidence()?;
                let verdict = judge_preservation(&manifest, &refs, &evidence, min);
                if !verdict.passed {
                    return Err(format!("保存核對失敗：{:?}", verdict.issues));
                }
                let closed = port.closed_claims()?;
                let samples = select_readback_samples(
                    &closed,
                    seed,
                    if closed.is_empty() {
                        sample_count
                    } else {
                        sample_count.max(1)
                    },
                );
                if !closed.is_empty() && samples.is_empty() {
                    return Err("讀回樣本不可為空".into());
                }
                encode(PreservationRecord {
                    manifest,
                    expected_refs: refs,
                    expected_evidence: evidence,
                    min_retain_until_unix: min,
                    closed_claims: closed,
                    samples,
                })?
            }
            RetireStepKind::Readback => {
                let saved: PreservationRecord = load(journal, "preserve")?;
                if !saved.closed_claims.is_empty() && saved.samples.is_empty() {
                    return Err("讀回樣本不可為空".into());
                }
                let results = saved
                    .samples
                    .iter()
                    .map(|s| port.readback(s, &saved.manifest))
                    .collect::<Result<Vec<_>, _>>()?;
                let verdict = judge_readback(&saved.samples, &results);
                if !verdict.passed {
                    return Err(format!("讀回失敗：{:?}", verdict.failed_claims));
                }
                encode(ReadbackRecord {
                    samples: saved.samples,
                    results,
                })?
            }
            RetireStepKind::DisableRestart => {
                port.set_restart_no()?;
                Value::Null
            }
            RetireStepKind::StopContainer => {
                port.stop_container()?;
                Value::Null
            }
            RetireStepKind::ConfirmStopped => {
                if port.container_running()? != Some(false) {
                    return Err("容器尚未停止或狀態不明".into());
                }
                Value::Null
            }
            RetireStepKind::SwitchConsumers => {
                port.switch_consumers()?;
                Value::Null
            }
            _ => unreachable!(),
        };
        journal.record_result(name, value)?;
    }
    Ok(())
}
pub fn retire_restore(
    port: &mut impl RetireHostPort,
    journal: &mut impl RetireJournalPort,
    plan: &[RetireStepRecord],
) -> Result<(), String> {
    checked_plan(plan)?;
    if journal.intent("remove_container")? || journal.intent("remove_volumes")? {
        return Err("不可回頭階段已開始".into());
    }
    if journal.intent("disable_restart")? && !journal.completed("restore_restart")? {
        let original = journal
            .result("restart_original")?
            .ok_or("缺少 restart 原狀")?;
        let policy = original
            .get("policy")
            .and_then(Value::as_str)
            .ok_or("restart 原狀無效")?;
        journal.record_intent("restore_restart")?;
        port.restore_restart_policy(policy)?;
        journal.record_result("restore_restart", Value::Null)?;
    }
    if journal.intent("stop_container")? && !journal.completed("start_container")? {
        journal.record_intent("start_container")?;
        port.start_container()?;
        if port.container_running()? != Some(true) {
            return Err("容器尚未啟動或狀態不明".into());
        }
        journal.record_result("start_container", Value::Null)?;
    }
    if journal.intent("switch_consumers")? && !journal.completed("restore_consumers")? {
        journal.record_intent("restore_consumers")?;
        port.restore_consumers()?;
        journal.record_result("restore_consumers", Value::Null)?;
    }
    if journal.intent("close_writes")? {
        let original = journal
            .result("intake_original")?
            .ok_or("缺少 intake 原狀")?;
        let closed = original
            .get("intake_closed")
            .and_then(Value::as_bool)
            .ok_or("intake 原狀無效")?;
        if !closed && !journal.completed("reopen_intake")? {
            journal.record_intent("reopen_intake")?;
            port.reopen_intake()?;
            journal.record_result("reopen_intake", Value::Null)?;
        }
    }
    if !journal.completed("restored")? {
        journal.record_intent("restored")?;
        journal.record_result("restored", Value::Null)?;
    }
    Ok(())
}
pub fn retire_irreversible(
    port: &mut impl RetireHostPort,
    journal: &mut impl RetireJournalPort,
    plan: &[RetireStepRecord],
    fixed_volumes: &[String],
    step10_started: bool,
) -> Result<Vec<String>, String> {
    checked_plan(plan)?;
    let mut completed = Vec::new();
    for step in &plan[..8] {
        if journal.completed(step_name(step.kind))? {
            completed.push(step.kind);
        }
    }
    judge_irreversible_ready(&RetireProgressRecord { completed }, step10_started)?;
    let saved: PreservationRecord = load(journal, "preserve")?;
    let read: ReadbackRecord = load(journal, "readback")?;
    if saved.samples != read.samples
        || (!saved.closed_claims.is_empty() && saved.samples.is_empty())
    {
        return Err("讀回樣本不一致".into());
    }
    let preservation = judge_preservation(
        &saved.manifest,
        &saved.expected_refs,
        &saved.expected_evidence,
        saved.min_retain_until_unix,
    );
    let readback = judge_readback(&read.samples, &read.results);
    let mut removed = Vec::new();
    for step in &plan[8..] {
        let name = step_name(step.kind);
        if journal.completed(name)? {
            continue;
        }
        journal.record_intent(name)?;
        match step.kind {
            RetireStepKind::RemoveContainer => {
                let running = port.container_running()?.ok_or("容器狀態不明")?;
                let policy = port.restart_policy()?.ok_or("重新啟動策略不明")?;
                if running || policy != "no" {
                    return Err("容器尚未停止或重新啟動策略不符".into());
                }
                if !preservation.passed || !readback.passed {
                    return Err("保存或讀回核對失敗".into());
                }
                port.remove_container()?;
                journal.record_result(name, Value::Null)?;
            }
            RetireStepKind::RemoveVolumes => {
                let existing = port.existing_volumes()?;
                let targets = judge_volume_removal(
                    fixed_volumes,
                    &existing,
                    false,
                    "no",
                    &readback,
                    &preservation,
                )?;
                for v in targets {
                    port.remove_volume(&v)?;
                    removed.push(v);
                }
                journal.record_result(name, json!(removed))?;
            }
            _ => unreachable!(),
        }
    }
    Ok(removed)
}
