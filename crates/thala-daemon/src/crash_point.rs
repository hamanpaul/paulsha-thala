#[cfg(feature = "test-support")]
use std::path::PathBuf;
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
    CoreHarvestAfterCommit,
    GitAfterRefUpdateBeforeResult,
    GitMergeAfterIntentBeforeCas,
    CoreCandidateAcceptedBeforeRefIntent,
    WorktreeAfterRefPersistedBeforeDeleted,
    WorktreeAfterDeletedBeforeRemove,
    CoreDispatchBeforeCommit,
    CoreDispatchAfterCommit,
    CoreAuthorizationRestoreBeforeCommit,
    CoreAuthorizationRestoreAfterCommit,
    CoreInitBeforeCommit,
}

static ARMED: OnceLock<Option<CrashPoint>> = OnceLock::new();

pub fn arm(point: Option<CrashPoint>) {
    let _ = ARMED.set(point);
}

#[cfg(feature = "test-support")]
static PAUSE: OnceLock<(CrashPoint, PathBuf)> = OnceLock::new();

/// Test-only: arms the cut-point pause handshake. Bin main and test children read the environment
/// and inject it here; this module never reads the environment itself.
#[cfg(feature = "test-support")]
pub fn arm_pause(point: CrashPoint, directory: PathBuf) {
    let _ = PAUSE.set((point, directory));
}

pub fn crash_point(point: CrashPoint) {
    #[cfg(feature = "test-support")]
    {
        pause_at_cut_if_requested(point);
        if ARMED.get().copied().flatten() == Some(point) {
            std::process::abort();
        }
    }
    #[cfg(not(feature = "test-support"))]
    let _ = (point, &ARMED);
}

/// Test-only two-process cut-point handshake, armed through `arm_pause`. With nothing armed, crash
/// injection keeps its existing behavior. A matching point publishes `<point>.paused` and waits up
/// to 30 seconds for `<point>.release`; a missing/invalid handshake aborts so tests cannot silently
/// pass.
#[cfg(feature = "test-support")]
fn pause_at_cut_if_requested(point: CrashPoint) {
    use std::fs;
    use std::time::{Duration, Instant};

    const PAUSE_TIMEOUT: Duration = Duration::from_secs(30);
    let Some((configured, directory)) = PAUSE.get() else {
        return;
    };
    if *configured != point {
        return;
    }
    let Some(name) = serde_json::to_value(point)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
    else {
        std::process::abort();
    };
    let paused = directory.join(format!("{name}.paused"));
    let release = directory.join(format!("{name}.release"));
    if fs::create_dir_all(directory).is_err() || fs::write(&paused, b"paused").is_err() {
        std::process::abort();
    }
    let deadline = Instant::now() + PAUSE_TIMEOUT;
    while !release.is_file() {
        if Instant::now() >= deadline {
            std::process::abort();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(all(test, not(feature = "test-support")))]
#[test]
fn ci_crash_point_compiled_out_without_test_support() {
    arm(Some(CrashPoint::WrapperAfterRuntimeJson));
    crash_point(CrashPoint::WrapperAfterRuntimeJson);
}
