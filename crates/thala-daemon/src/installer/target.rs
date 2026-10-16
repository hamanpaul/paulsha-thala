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
        // Current status lists only derived_views (monitor/server.rs), so an unprojected claim
        // is invisible. Treating that list as DB authority would make the empty-DB check fake-green.
        Err(InstallerError::Adapter("半邊：待 WP4b；需權威 claims 數與固定 smoke claim 查詢，現有 status 只列 derived_views".into()))
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.command(&["exec", "doctor", "--strict"])?;
        Ok(true)
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.command(&["health"])?;
        Ok(true)
    }
    fn smoke(&self, _progress: &InstallProgressRecord) -> Result<bool, InstallerError> {
        // StatusView.closed cannot distinguish done from reject. No new CLI or wire fields are invented here.
        Err(InstallerError::Adapter(
            "半邊：待 WP4b；需可驗證 done 的 smoke claim 查詢與 claim.json 傳入容器路徑契約".into(),
        ))
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.command(&["exec", "intake", "open"])?;
        Ok(())
    }
}
