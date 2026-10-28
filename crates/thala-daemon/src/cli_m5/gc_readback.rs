//! F-GC4：GC 讀回的子命令內前置檢查（§11.5）。

use std::path::Path;

use thala_domain::measurement::ExitGateVerdict;

use crate::cli::CliError;
use crate::config::DaemonConfig;

// WP17-13 待 WP8 的 m5_root 分派合併後接線。
#[allow(dead_code)]
pub(crate) fn run(config: &DaemonConfig) -> Result<String, CliError> {
    #[cfg(unix)]
    let is_root = crate::platform::unix::is_root();
    #[cfg(not(unix))]
    let is_root = false;

    run_with_checks(
        is_root,
        || {
            let connection =
                thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
                    .map_err(|_| CliError::Store)?;
            let runtime =
                crate::release::runtime_facts(&connection, config).map_err(|_| CliError::Io)?;
            Ok((runtime.drain_gate_active, runtime.active_jobs))
        },
        || super::exit_gate::exit_gate_view(config).map(|(_, verdict)| verdict),
        // WP17-5 接上受管 repo 的 GC／讀回；此處不執行 git 命令。
        || Err(CliError::Input(super::NOT_IMPLEMENTED)),
    )
}

fn gc_readback_precheck(
    is_root: bool,
    drain_gate_active: bool,
    active_jobs: u32,
    exit_gate: &ExitGateVerdict,
) -> Result<(), &'static str> {
    if !is_root {
        Err("root_required")
    } else if !drain_gate_active {
        Err("drain_gate_inactive")
    } else if active_jobs > 0 {
        Err("active_jobs")
    } else if !matches!(exit_gate, ExitGateVerdict::Pass) {
        Err("exit_gate_not_pass")
    } else {
        Ok(())
    }
}

fn run_with_checks(
    is_root: bool,
    runtime_facts: impl FnOnce() -> Result<(bool, u32), CliError>,
    exit_gate_view: impl FnOnce() -> Result<ExitGateVerdict, CliError>,
    git_readback: impl FnOnce() -> Result<String, CliError>,
) -> Result<String, CliError> {
    if !is_root {
        return Err(CliError::Rejected("root_required"));
    }
    let (drain_gate_active, active_jobs) = runtime_facts()?;
    // 先只驗前三項；實際 exit-gate 查詢含唯讀 git，必須等前三項通過。
    gc_readback_precheck(
        is_root,
        drain_gate_active,
        active_jobs,
        &ExitGateVerdict::Pass,
    )
    .map_err(CliError::Rejected)?;
    let exit_gate = exit_gate_view()?;
    gc_readback_precheck(is_root, drain_gate_active, active_jobs, &exit_gate)
        .map_err(CliError::Rejected)?;
    git_readback()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn m5_gc_readback_precheck_non_root() {
        assert!(gc_readback_precheck(false, true, 0, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_drain_inactive() {
        assert!(gc_readback_precheck(true, false, 0, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_active_job() {
        assert!(gc_readback_precheck(true, true, 1, &ExitGateVerdict::Pass).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_fail() {
        let verdict = ExitGateVerdict::Fail {
            reasons: vec!["residual_local_branches".into()],
        };
        assert!(gc_readback_precheck(true, true, 0, &verdict).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_refused_active_jobs() {
        assert!(gc_readback_precheck(true, true, 0, &ExitGateVerdict::RefusedActiveJobs).is_err());
    }

    #[test]
    fn m5_gc_readback_precheck_all_satisfied() {
        assert_eq!(
            gc_readback_precheck(true, true, 0, &ExitGateVerdict::Pass),
            Ok(())
        );
    }

    // 拿掉前三項檢查，或把 exit-gate 查詢提前，必須讓本組測試失敗。
    fn assert_early_refusal(is_root: bool, drain_gate_active: bool, active_jobs: u32) {
        let runtime_calls = Cell::new(0);
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            is_root,
            || {
                runtime_calls.set(runtime_calls.get() + 1);
                Ok((drain_gate_active, active_jobs))
            },
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(ExitGateVerdict::Pass)
            },
            || {
                git_calls.set(git_calls.get() + 1);
                Ok(String::new())
            },
        );
        assert_eq!(exit_gate_calls.get(), 0);
        assert_eq!(git_calls.get(), 0);
        assert_eq!(runtime_calls.get(), u32::from(is_root));
        assert!(matches!(result, Err(CliError::Rejected(_))), "{result:?}");
    }

    #[test]
    fn m5_gc_readback_precheck_non_root_skips_exit_gate_and_git() {
        assert_early_refusal(false, false, 1);
    }

    #[test]
    fn m5_gc_readback_precheck_drain_inactive_skips_exit_gate_and_git() {
        assert_early_refusal(true, false, 1);
    }

    #[test]
    fn m5_gc_readback_precheck_active_job_skips_exit_gate_and_git() {
        assert_early_refusal(true, true, 1);
    }

    fn assert_exit_gate_refusal(verdict: ExitGateVerdict) {
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            true,
            || Ok((true, 0)),
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(verdict)
            },
            || {
                git_calls.set(git_calls.get() + 1);
                Ok(String::new())
            },
        );
        assert_eq!(exit_gate_calls.get(), 1);
        assert_eq!(git_calls.get(), 0);
        assert!(matches!(result, Err(CliError::Rejected(_))), "{result:?}");
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_fail_skips_git() {
        assert_exit_gate_refusal(ExitGateVerdict::Fail {
            reasons: vec!["residual_local_branches".into()],
        });
    }

    #[test]
    fn m5_gc_readback_precheck_exit_gate_refused_active_jobs_skips_git() {
        assert_exit_gate_refusal(ExitGateVerdict::RefusedActiveJobs);
    }

    #[test]
    fn m5_gc_readback_precheck_pass_reaches_readback_after_exit_gate() {
        let exit_gate_calls = Cell::new(0);
        let git_calls = Cell::new(0);
        let result = run_with_checks(
            true,
            || Ok((true, 0)),
            || {
                exit_gate_calls.set(exit_gate_calls.get() + 1);
                Ok(ExitGateVerdict::Pass)
            },
            || {
                assert_eq!(exit_gate_calls.get(), 1);
                git_calls.set(git_calls.get() + 1);
                Err(CliError::Input(super::super::NOT_IMPLEMENTED))
            },
        );
        assert_eq!(git_calls.get(), 1);
        assert!(matches!(
            result,
            Err(CliError::Input(super::super::NOT_IMPLEMENTED))
        ));
    }
}
