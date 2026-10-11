use std::sync::OnceLock;

/// Crash injection points are armed by bin main; no library code reads the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "test-support", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "test-support", serde(rename_all = "snake_case"))]
pub enum CrashPoint {
    LaunchAfterRuntimeDirCreated,
    LaunchAfterJobHomeCreated,
    LaunchAfterSkillsMaterialized,
    LaunchAfterLaunchPendingRecorded,
    WorktreeAfterIntent,
    WorktreeAfterAdd,
    LaunchAfterLaunchJson,
    LaunchAfterSpawn,
    WrapperRuntimeTmpWritten,
    WrapperAfterRuntimeJson,
    LaunchAfterRuntimeObservedBeforeSqlite,
    WrapperTerminalTmpWritten,
    LaunchAfterSqliteLaunch,
    CoreHarvestBeforeCommit,
    GitAfterRefUpdateBeforeResult,
    CoreCandidateAcceptedBeforeRefIntent,
    WorktreeAfterRefPersistedBeforeDeleted,
    WorktreeAfterDeletedBeforeRemove,
    CoreDispatchAfterCommit,
}

static ARMED: OnceLock<Option<CrashPoint>> = OnceLock::new();

pub fn arm(point: Option<CrashPoint>) {
    let _ = ARMED.set(point);
}

pub fn crash_point(point: CrashPoint) {
    #[cfg(feature = "test-support")]
    if ARMED.get().copied().flatten() == Some(point) {
        std::process::abort();
    }
    #[cfg(not(feature = "test-support"))]
    let _ = (point, &ARMED);
}

#[cfg(all(test, not(feature = "test-support")))]
#[test]
fn ci_crash_point_compiled_out_without_test_support() {
    arm(Some(CrashPoint::WrapperAfterRuntimeJson));
    crash_point(CrashPoint::WrapperAfterRuntimeJson);
}
