//! Host `thala-ctl` mapping for install, health, doctor, and the fixed smoke claim.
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
        let volume = self.help(&["volume-key", "--help"])?;
        if !volume.contains("volume_set=") {
            return Err(InstallerError::Adapter(
                "thala-ctl volume-key 缺少 volume_set= 契約".into(),
            ));
        }
        let exec_help = self.help(&["exec", "--help"])?;
        if !exec_help.contains("admin claims") || !exec_help.contains("submit --smoke --claim-id") {
            return Err(InstallerError::Adapter(
                "thala-ctl exec 缺少 claims 或 smoke claim id 契約".into(),
            ));
        }
        Ok(())
    }
    fn spawn(&self, args: &[&str]) -> Result<std::process::Output, InstallerError> {
        Command::new(&self.ctl)
            .args(args)
            .output()
            .map_err(|error| InstallerError::Adapter(format!("thala-ctl：{error}")))
    }
    fn help(&self, args: &[&str]) -> Result<String, InstallerError> {
        let output = self.spawn(args)?;
        if !output.status.success() {
            return Err(InstallerError::Adapter(format!(
                "thala-ctl {}：退出 {:?}",
                args.first().copied().unwrap_or(""),
                output.status.code()
            )));
        }
        let mut text = String::from_utf8(output.stdout)
            .map_err(|error| InstallerError::Adapter(error.to_string()))?;
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        Ok(text)
    }
    fn command(&self, args: &[&str]) -> Result<String, InstallerError> {
        let output = self.spawn(args)?;
        if !output.status.success() {
            return Err(InstallerError::Adapter(format!(
                "thala-ctl {}：退出 {:?}；{}",
                args.first().copied().unwrap_or(""),
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        String::from_utf8(output.stdout).map_err(|error| InstallerError::Adapter(error.to_string()))
    }
    fn claims(&self) -> Result<Vec<ClaimClosure>, InstallerError> {
        let output = self.command(&["exec", "admin", "claims"])?;
        let json = output
            .find('[')
            .map(|index| &output[index..])
            .unwrap_or(output.as_str());
        serde_json::from_str(json).map_err(|error| InstallerError::Adapter(error.to_string()))
    }
}

#[derive(Debug, serde::Deserialize)]
struct ClaimClosure {
    id: String,
    closure: Option<String>,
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
            .ok_or_else(|| InstallerError::Adapter("volume-key 輸出缺少 volume_set=".into()))?;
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
        let output = self.spawn(&["exec", "doctor", "--strict"])?;
        match output.status.code() {
            Some(0) => {}
            Some(3) => return Ok(false),
            Some(code) => {
                return Err(InstallerError::Adapter(format!(
                    "doctor --strict 退出 {code}"
                )))
            }
            None => return Err(InstallerError::Adapter("doctor --strict 被訊號中斷".into())),
        }
        let claims = self.claims()?;
        if claims.is_empty() {
            return Ok(true);
        }
        let run: InstallerRunRecord = read_json(&self.state.join("journal.json"))?;
        if let Some(progress) = run.install_progress.as_ref() {
            if progress.smoke_submitted {
                if let Some(id) = progress.smoke_claim.as_ref() {
                    if claims.len() == 1 && claims[0].id == id.as_ref() {
                        let closure = claims[0].closure.as_deref();
                        if closure.is_none() || closure == Some("done") {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }
    fn health(&self) -> Result<bool, InstallerError> {
        let output = self.spawn(&["health"])?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(_) => Ok(false),
            None => Err(InstallerError::Adapter("health 被訊號中斷".into())),
        }
    }
    fn submit_smoke(&self, progress: &InstallProgressRecord) -> Result<(), InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        self.command(&["exec", "submit", "--smoke", "--claim-id", id.as_ref()])?;
        Ok(())
    }
    fn smoke_done(&self, progress: &InstallProgressRecord) -> Result<bool, InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        let claims = self.claims()?;
        Ok(claims
            .iter()
            .any(|claim| claim.id == id.as_ref() && claim.closure.as_deref() == Some("done")))
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.command(&["exec", "intake", "open"])?;
        Ok(())
    }
}
