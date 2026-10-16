//! Command mapping for WP4b. State/closure verification stays fail-closed until that boundary exists.
use super::*;
use std::process::Command;

pub(super) struct CtlTarget {
    ctl: PathBuf,
    state: PathBuf,
}
impl CtlTarget {
    pub(super) fn from_environment(
        state: &Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<Self, InstallerError> {
        let ctl = environment
            .get("THALA_CTL")
            .map(PathBuf::from)
            .or_else(|| {
                environment
                    .get("THALA_HOST_ROOT")
                    .map(|root| PathBuf::from(root).join("bin/thala-ctl"))
            })
            .unwrap_or_else(|| PathBuf::from("thala-ctl"));
        Ok(Self {
            ctl,
            state: state.into(),
        })
    }
    pub(super) fn require_contract(&self) -> Result<(), InstallerError> {
        Err(InstallerError::Adapter("半邊：待 WP4b；尚缺權威 claims 列舉、done 與 reject 查詢、內建 smoke 固定 claim id 輸入契約；在 legacy fence／stop／delete 前拒絕".into()))
    }
    fn command(&self, args: &[&str]) -> Result<String, InstallerError> {
        let output = Command::new(&self.ctl)
            .args(args)
            .output()
            .map_err(|e| InstallerError::Adapter(format!("thala-ctl：{e}")))?;
        if !output.status.success() {
            return Err(InstallerError::Adapter(format!(
                "thala-ctl {}：退出 {:?}；{}",
                args.first().unwrap_or(&""),
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        String::from_utf8(output.stdout).map_err(|e| InstallerError::Adapter(e.to_string()))
    }
}
impl InstallTargetPort for CtlTarget {
    fn install(&self, progress: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        // Recovery uses resumable creation even if docker succeeded before container_started was saved.
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        let mode = if progress.container_started || run.recovered_from.is_some() {
            "--resume-fresh"
        } else {
            "--fresh"
        };
        let mut args = vec![
            "up",
            mode,
            "--intake-closed",
            "--installer-run",
            &progress.installer_run_label,
        ];
        if let Some(key) = &progress.volume_set_key {
            args.extend(["--expect-volume-key", &key.0]);
        }
        self.command(&args)?;
        let output = self.command(&["volume-key"])?;
        // §3.5 defines key + state, but no machine representation yet. Never guess from arbitrary output.
        let key = output
            .split_whitespace()
            .find_map(|p| p.strip_prefix("volume_set="))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                InstallerError::Adapter("半邊：待 WP4b 定義 volume-key 輸出契約".into())
            })?;
        Ok(VolumeSetKey(key.into()))
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        let bundle = self.state.join("fixture.bundle");
        self.command(&[
            "seed-repo",
            "--if-same",
            bundle.to_str().ok_or(InstallerError::OutsideRoot)?,
        ])?;
        self.command(&["reload"])?;
        Ok(())
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        self.command(&["health"])?;
        Ok(())
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.require_contract()?;
        self.command(&["exec", "doctor", "--strict"])?;
        Ok(true)
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.command(&["health"])?;
        Ok(true)
    }
    fn submit_smoke(&self, _progress: &InstallProgressRecord) -> Result<(), InstallerError> {
        // StatusView.closed cannot distinguish done from reject. No new CLI or wire fields are invented here.
        Err(InstallerError::Adapter(
            "半邊：待 WP4b；需內建固定 smoke spec 與固定 claim id 的輸入契約".into(),
        ))
    }
    fn smoke_done(&self, _progress: &InstallProgressRecord) -> Result<bool, InstallerError> {
        Err(InstallerError::Adapter(
            "半邊：待 WP4b 與權威 done 查詢契約".into(),
        ))
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.command(&["exec", "intake", "open"])?;
        Ok(())
    }
}
