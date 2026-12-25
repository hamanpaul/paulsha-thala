//! Host `thala-ctl` mapping for install, health, doctor, and the fixed smoke claim.
use super::*;
use std::io::Read;
use std::process::Command;

pub(crate) struct CtlTarget {
    ctl: PathBuf,
    state: PathBuf,
    pub(in crate::installer) environment: BTreeMap<String, String>,
}
impl CtlTarget {
    pub(crate) fn from_environment(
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
            environment: BTreeMap::new(),
        })
    }
    pub(in crate::installer) fn require_contract(&self) -> Result<(), InstallerError> {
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
            .envs(&self.environment)
            .output()
            .map_err(|error| InstallerError::Adapter(format!("thala-ctl：{error}")))
    }
    fn spawn_timeout(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output, InstallerError> {
        let mut command = Command::new(&self.ctl);
        command
            .args(args)
            .envs(&self.environment)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|error| InstallerError::Adapter(format!("thala-ctl：{error}")))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| InstallerError::Adapter("thala-ctl stdout 不可用".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| InstallerError::Adapter("thala-ctl stderr 不可用".into()))?;

        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut s = stdout;
            let _ = s.read_to_end(&mut buf);
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut s = stderr;
            let _ = s.read_to_end(&mut buf);
            buf
        });

        let deadline = std::time::Instant::now() + timeout;
        let mut child_status = None;
        loop {
            if child_status.is_none() {
                if let Some(status) = child
                    .try_wait()
                    .map_err(|error| InstallerError::Adapter(format!("thala-ctl：{error}")))?
                {
                    child_status = Some(status);
                }
            }

            if let Some(status) = child_status {
                if stdout_reader.is_finished() && stderr_reader.is_finished() {
                    let stdout = stdout_reader
                        .join()
                        .map_err(|_| InstallerError::Adapter("stdout 讀取失敗".into()))?;
                    let stderr = stderr_reader
                        .join()
                        .map_err(|_| InstallerError::Adapter("stderr 讀取失敗".into()))?;
                    return Ok(std::process::Output {
                        status,
                        stdout,
                        stderr,
                    });
                }
            }

            if std::time::Instant::now() >= deadline {
                if child_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                reap_descendants(&child);
                drop(stdout_reader);
                drop(stderr_reader);
                return Err(InstallerError::Adapter("thala-ctl 查詢逾時".into()));
            }

            std::thread::sleep(Duration::from_millis(10).min(timeout));
        }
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
    pub(in crate::installer) fn command(&self, args: &[&str]) -> Result<String, InstallerError> {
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
    pub(in crate::installer) fn command_timeout(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<String, InstallerError> {
        let output = self.spawn_timeout(args, timeout)?;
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
        Self::parse_claims(&output)
    }
    pub(in crate::installer) fn claims_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Vec<ClaimClosure>, InstallerError> {
        let output = self.command_timeout(&["exec", "admin", "claims"], timeout)?;
        Self::parse_claims(&output)
    }
    fn parse_claims(output: &str) -> Result<Vec<ClaimClosure>, InstallerError> {
        let json = output
            .find('[')
            .map(|index| &output[index..])
            .unwrap_or(output);
        let rows: Vec<serde_json::Value> = serde_json::from_str(json)
            .map_err(|error| InstallerError::Adapter(error.to_string()))?;
        let mut seen = std::collections::BTreeSet::new();
        rows.into_iter()
            .map(|row| {
                if row.get("closure").is_none() {
                    return Err(InstallerError::Adapter("claims 缺少 closure".into()));
                }
                let claim: ClaimClosure = serde_json::from_value(row)
                    .map_err(|error| InstallerError::Adapter(error.to_string()))?;
                if claim.id.is_empty()
                    || !seen.insert(claim.id.clone())
                    || !matches!(claim.closure.as_deref(), None | Some("done" | "reject"))
                {
                    return Err(InstallerError::Adapter("claims 非權威格式".into()));
                }
                Ok(claim)
            })
            .collect()
    }
    pub(in crate::installer) fn install_mode(
        &self,
        progress: &InstallProgressRecord,
        mode: &str,
    ) -> Result<VolumeSetKey, InstallerError> {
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
        let key = output
            .split_whitespace()
            .find_map(|p| p.strip_prefix("volume_set="))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| InstallerError::Adapter("volume-key 輸出缺少 volume_set=".into()))?;
        Ok(VolumeSetKey(key.into()))
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::installer) struct ClaimClosure {
    pub(in crate::installer) id: String,
    pub(in crate::installer) closure: Option<String>,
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
        self.install_mode(progress, mode)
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
    fn submit_smoke_timeout(
        &self,
        progress: &InstallProgressRecord,
        timeout: Duration,
    ) -> Result<(), InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        self.command_timeout(
            &["exec", "submit", "--smoke", "--claim-id", id.as_ref()],
            timeout,
        )?;
        Ok(())
    }
    fn smoke_done(&self, progress: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.smoke_done_timeout(progress, Duration::from_secs(1800))
    }
    fn smoke_done_timeout(
        &self,
        progress: &InstallProgressRecord,
        timeout: Duration,
    ) -> Result<bool, InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        let claims = self.claims_timeout(timeout)?;
        if claims
            .iter()
            .any(|claim| claim.id == id.as_ref() && claim.closure.as_deref() == Some("reject"))
        {
            return Err(InstallerError::Adapter("smoke claim 已 reject".into()));
        }
        Ok(claims
            .iter()
            .any(|claim| claim.id == id.as_ref() && claim.closure.as_deref() == Some("done")))
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.command(&["exec", "intake", "open"])?;
        Ok(())
    }
}

fn reap_descendants(child: &std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id();
        let _ = std::process::Command::new("/bin/kill")
            .args(["-s", "KILL", "--", &format!("-{pid}")])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .or_else(|_| {
                std::process::Command::new("kill")
                    .args(["-s", "KILL", "--", &format!("-{pid}")])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
            });
    }
    #[cfg(windows)]
    {
        let pid = child.id();
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    // 由子程序寫檔，避免其他測試執行緒 fork 時繼承寫入描述元。
    #[cfg(unix)]
    fn write_executable_without_write_fd(path: &std::path::Path, content: &str) {
        let status = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "umask 077 && set -C && printf '%s' \"$2\" > \"$1\"",
                "write-executable",
            ])
            .arg(path)
            .arg(content)
            .env_clear()
            .status()
            .expect("spawn executable writer");
        assert!(status.success(), "write executable: {status}");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
            .expect("chmod executable");
    }

    #[test]
    fn c9_ctl_target_done_reject_and_invalid_authority() {
        let root = tempfile::tempdir().unwrap();
        let ctl = root.path().join("ctl");
        write_executable_without_write_fd(
            &ctl,
            "#!/bin/sh\nprintf 'OK\\n'\ncat \"${0%/*}/claims.json\"\n",
        );
        let target = CtlTarget {
            ctl,
            state: root.path().into(),
            environment: BTreeMap::new(),
        };
        let progress = InstallProgressRecord {
            installer_run_label: "run".into(),
            container_started: true,
            volume_set_key: None,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId::from("smoke-fixed")),
            smoke_submitted: true,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        };
        let set = |text| std::fs::write(root.path().join("claims.json"), text).unwrap();
        set(r#"[{"id":"smoke-fixed","closure":"done"}]"#);
        assert!(target.smoke_done(&progress).unwrap());
        set(r#"[{"id":"smoke-fixed","closure":null}]"#);
        assert!(!target.smoke_done(&progress).unwrap());
        set(r#"[{"id":"smoke-fixed","closure":"reject"}]"#);
        assert!(
            target.smoke_done(&progress).is_err(),
            "reject must stop instead of waiting 1800s"
        );
        for text in [
            r#"[{"id":"smoke-fixed"}]"#,
            r#"[{"id":"smoke-fixed","closure":"other"}]"#,
            r#"[{"id":"smoke-fixed","closure":"done"},{"id":"smoke-fixed","closure":null}]"#,
        ] {
            set(text);
            assert!(target.claims().is_err(), "invalid authority {text}");
        }
    }

    #[test]
    fn c9_ctl_target_smoke_query_timeout_terminates_subprocess() {
        let root = tempfile::tempdir().unwrap();
        let ctl = root.path().join("ctl");
        write_executable_without_write_fd(&ctl, "#!/bin/sh\nexec sleep 30\n");
        let target = CtlTarget {
            ctl,
            state: root.path().into(),
            environment: BTreeMap::new(),
        };
        let progress = InstallProgressRecord {
            installer_run_label: "run".into(),
            container_started: true,
            volume_set_key: None,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId::from("smoke-fixed")),
            smoke_submitted: true,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        };
        let start = std::time::Instant::now();
        let result = target.smoke_done_timeout(&progress, Duration::from_millis(50));
        let elapsed = start.elapsed();
        assert!(result.is_err());
        assert!(
            elapsed < Duration::from_secs(5),
            "query must not block indefinitely: {elapsed:?}"
        );
        let err = result.unwrap_err().to_string();
        assert!(err.contains("逾時"), "{err}");
    }
}
