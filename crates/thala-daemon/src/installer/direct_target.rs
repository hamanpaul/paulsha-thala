use super::host::{atomic_json, checked_path, io_error, nonce, target::CtlTarget};
use super::smoke_submit::{prepare_smoke_submit, verify_smoke_submit};
use super::*;
use crate::cli_m4::post_install_facts::PostInstallFactsRecord;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thala_domain::release::{InitHealthRecord, InitStateKind};

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct DirectDeploymentRecord {
    version: u32,
    instance: String,
    unit: String,
    config: String,
    host_root: String,
    run_dir: String,
    runtimes: String,
    state_dir: String,
    state_db: String,
    mode: String,
}

pub struct DirectTargetRecord {
    ctl: CtlTarget,
    state: PathBuf,
    repo_id: String,
    record: DirectDeploymentRecord,
    /// 取得 image Id 的 docker 執行檔；環境 THALA_DOCKER 可覆寫，預設走 PATH 的 docker。
    docker: PathBuf,
}

pub use DirectTargetRecord as DirectTarget;

impl DirectTargetRecord {
    pub fn from_environment(
        state: &Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<Self, InstallerError> {
        let fail = || InstallerError::Adapter("直接部署設定不符".into());
        let env_path = Path::new(environment.get("THALA_HOST_ENV").ok_or_else(fail)?);
        checked_path(env_path).map_err(|_| fail())?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(env_path)
            .map_err(|_| fail())?;
        let meta = file.metadata().map_err(|_| fail())?;
        if !meta.is_file()
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != crate::platform::unix::current_uid_gid().0
        {
            return Err(fail());
        }
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|_| fail())?;
        if text.contains('\r') {
            return Err(fail());
        }
        let mut values = BTreeMap::new();
        for line in text.lines() {
            let (key, value) = line.split_once('=').ok_or_else(fail)?;
            if values.insert(key, value).is_some() {
                return Err(fail());
            }
        }
        let keys = [
            "THALA_DEPLOYMENT",
            "THALA_HOST_ROOT",
            "THALA_DIRECT_CONFIG",
            "THALA_DIRECT_UNIT",
            "THALA_DIRECT_RUN_DIR",
            "THALA_DIRECT_RUNTIMES",
        ];
        if values.len() != keys.len()
            || keys.iter().any(|k| !values.contains_key(k))
            || values["THALA_DEPLOYMENT"] != "direct"
        {
            return Err(fail());
        }
        for key in [
            "THALA_HOST_ROOT",
            "THALA_DIRECT_CONFIG",
            "THALA_DIRECT_RUN_DIR",
            "THALA_DIRECT_RUNTIMES",
        ] {
            checked_path(Path::new(values[key])).map_err(|_| fail())?;
            let value = values[key];
            if value.len() < 2
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._@+-".contains(&b))
            {
                return Err(fail());
            }
        }
        let unit = values["THALA_DIRECT_UNIT"];
        let instance = unit
            .strip_prefix("thala-")
            .and_then(|s| s.strip_suffix(".service"))
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 32
                    && (s.as_bytes()[0].is_ascii_lowercase() || s.as_bytes()[0].is_ascii_digit())
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            .ok_or_else(fail)?;
        let config_file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(values["THALA_DIRECT_CONFIG"])
            .map_err(|_| fail())?;
        let meta = config_file.metadata().map_err(|_| fail())?;
        if !meta.is_file()
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != crate::platform::unix::current_uid_gid().0
        {
            return Err(fail());
        }
        let config: serde_json::Value =
            serde_json::from_reader(std::io::BufReader::new(config_file)).map_err(|_| fail())?;
        if config
            .get("same_uid_execution_enabled")
            .and_then(|v| v.as_bool())
            != Some(true)
        {
            return Err(InstallerError::Adapter("UID 隔離的直接部署屬 M7".into()));
        }
        let get = |v: Option<&serde_json::Value>| -> Result<String, InstallerError> {
            Ok(v.and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(fail)?
                .to_string())
        };
        let repo_id = get(config.get("repo_id"))?;
        let state_dir = get(config.pointer("/paths/state_dir"))?;
        let state_db = get(config.pointer("/paths/state_db"))?;
        checked_path(Path::new(&state_dir)).map_err(|_| fail())?;
        checked_path(Path::new(&state_db)).map_err(|_| fail())?;
        let record = DirectDeploymentRecord {
            version: 1,
            instance: instance.into(),
            unit: unit.into(),
            config: values["THALA_DIRECT_CONFIG"].into(),
            host_root: values["THALA_HOST_ROOT"].into(),
            run_dir: values["THALA_DIRECT_RUN_DIR"].into(),
            runtimes: values["THALA_DIRECT_RUNTIMES"].into(),
            state_dir,
            state_db,
            mode: "same-uid".into(),
        };
        let mut ctl = CtlTarget::from_environment(state, environment)?;
        ctl.environment.insert(
            "THALA_HOST_ENV".into(),
            env_path.to_string_lossy().into_owned(),
        );
        if let Some(image) = environment.get("THALA_IMAGE") {
            ctl.environment.insert("THALA_IMAGE".into(), image.clone());
        }
        let docker = environment
            .get("THALA_DOCKER")
            .map_or_else(|| PathBuf::from("docker"), PathBuf::from);
        Ok(Self {
            ctl,
            state: state.into(),
            repo_id,
            record,
            docker,
        })
    }
    /// 讀取一般檔（不跟隨最後一段 symlink）。
    fn read_plain_file(path: &Path) -> Result<Vec<u8>, InstallerError> {
        let fail = |what: &str| InstallerError::Adapter(format!("交接產物：{what}"));
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| fail(&format!("無法讀取 {}：{e}", path.display())))?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(fail(&format!("{} 不是一般檔", path.display())));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(io_error)?;
        Ok(bytes)
    }
    fn plain_digest(value: &str) -> Option<String> {
        (value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| value.to_owned())
    }
    fn image_id_digest(value: &str) -> Result<String, InstallerError> {
        value
            .strip_prefix("sha256:")
            .and_then(Self::plain_digest)
            .ok_or_else(|| {
                InstallerError::Adapter("交接產物：image Id 格式必須是 sha256:<64 hex>".into())
            })
    }
    pub fn require_contract(&self) -> Result<(), InstallerError> {
        self.ctl.require_contract()
    }
    pub(super) fn deployment_identity(&self) -> Result<String, InstallerError> {
        let mismatch = || InstallerError::Adapter("部署身分不符".into());
        let root = Path::new(&self.record.host_root);
        let path = root.join("deployment.json");
        checked_path(&path).map_err(|_| mismatch())?;
        if !path.exists() {
            let temporary = root.join(format!(".deployment-{}.json", nonce()));
            atomic_json(&temporary, &self.record)?;
            let result = fs::hard_link(&temporary, &path);
            let _ = fs::remove_file(&temporary);
            if let Err(e) = result {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(io_error(e));
                }
            }
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|_| mismatch())?;
        let meta = file.metadata().map_err(|_| mismatch())?;
        if !meta.is_file() || meta.mode() & 0o7777 != 0o600 {
            return Err(mismatch());
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|_| mismatch())?;
        let record: DirectDeploymentRecord =
            serde_json::from_slice(&bytes).map_err(|_| mismatch())?;
        if record != self.record {
            return Err(mismatch());
        }
        Ok(format!("{:x}", Sha256::digest(&bytes)))
    }
    pub(super) fn seed_repo_with_timeout(&self, timeout: Duration) -> Result<(), InstallerError> {
        self.ctl.seed_bundle()?;
        // SIGHUP 會沿用 runtime instance id。等 init 啟動新的 daemon，才查詢 health，
        // 避免舊 daemon 尚能回應時就繼續驗證 DB。
        let path = Path::new(&self.record.run_dir).join("init-health.json");
        let read_init = || super::host::read_json::<InitHealthRecord>(&path);
        let before =
            read_init().map_err(|_| InstallerError::Adapter("無法讀取 init 健康檔".into()))?;
        let deadline = Instant::now() + timeout;
        self.ctl.command_timeout(&["reload"], timeout)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(InstallerError::Adapter(
                    "匯入 repo 後等待 daemon 就緒逾時".into(),
                ));
            }
            if read_init().is_ok_and(|current| {
                current.state == InitStateKind::Running
                    && (current.runtime_instance_id != before.runtime_instance_id
                        || current.daemon_starts > before.daemon_starts)
            }) && self.ctl.command_timeout(&["health"], remaining).is_ok()
            {
                return Ok(());
            }
            std::thread::sleep(
                super::host::POST_INSTALL_RETRY
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }
    fn submit(
        &self,
        progress: &InstallProgressRecord,
        timeout: Option<Duration>,
    ) -> Result<(), InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        let prepared = prepare_smoke_submit(&self.state, &self.repo_id, id.as_ref(), true)?;
        let path = if let Some(expected) = &progress.smoke_submit_sha256 {
            verify_smoke_submit(&self.state, expected)?
        } else {
            prepared.path
        };
        let path = path.to_str().ok_or(InstallerError::OutsideRoot)?;
        let args = ["exec", "submit", "--smoke", "--file", path];
        if let Some(timeout) = timeout {
            self.ctl.command_timeout(&args, timeout)?;
        } else {
            self.ctl.command(&args)?;
        }
        Ok(())
    }
}
impl InstallTargetPort for DirectTargetRecord {
    fn db_identity(&self) -> Result<Option<String>, InstallerError> {
        let output = self.ctl.command(&["exec", "status", "--runtime"])?;
        let json = output.find('{').map(|i| &output[i..]).unwrap_or(&output);
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| InstallerError::Adapter(e.to_string()))?;
        let identity = value
            .get("db_identity")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| InstallerError::Adapter("缺少 DB 身分".into()))?;
        Ok(Some(identity.into()))
    }
    fn verify_clean_state(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
        let fail = || InstallerError::Adapter("DB 狀態驗證失敗".into());
        if !self.health()? {
            return Err(fail());
        }
        let output = self.ctl.command(&["volume-key"])?;
        let key = output
            .split_whitespace()
            .find_map(|s| s.strip_prefix("volume_set="));
        if key.is_none() || key != p.volume_set_key.as_ref().map(|k| k.0.as_str()) {
            return Err(fail());
        }
        let identity = self.db_identity()?;
        if p.db_identity.is_none() || identity != p.db_identity {
            return Err(fail());
        }
        let output = self.ctl.command(&["exec", "admin", "retire-inventory"])?;
        let json = output.find('{').map(|i| &output[i..]).unwrap_or(&output);
        let value: serde_json::Value = serde_json::from_str(json).map_err(|_| fail())?;
        if value.get("intake_closed").and_then(|v| v.as_bool()) != Some(true) {
            return Err(fail());
        }
        let open = value
            .get("open_claims")
            .and_then(|v| v.as_array())
            .ok_or_else(fail)?;
        let closed = value
            .get("closed_claims")
            .and_then(|v| v.as_array())
            .ok_or_else(fail)?;
        let smoke = p.smoke_claim.as_ref().map(|c| c.as_ref());
        for id in open.iter().map(|v| v.as_str()).chain(
            closed
                .iter()
                .map(|v| v.get("claim_id").and_then(|v| v.as_str())),
        ) {
            if id.is_none() || id != smoke {
                return Err(fail());
            }
        }
        Ok(())
    }
    fn post_install_facts(
        &self,
        target_branch: &str,
    ) -> Result<PostInstallFactsRecord, InstallerError> {
        let output = self.ctl.command(&[
            "exec",
            "admin",
            "post-install-facts",
            "--target-branch",
            target_branch,
        ])?;
        let json = output.find('{').map(|i| &output[i..]).unwrap_or(&output);
        serde_json::from_str(json).map_err(|e| InstallerError::Adapter(e.to_string()))
    }
    fn runtime_instance_id(&self) -> Result<String, InstallerError> {
        let output = self.ctl.command(&["exec", "status", "--runtime"])?;
        let json = output.find('{').map(|i| &output[i..]).unwrap_or(&output);
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| InstallerError::Adapter(e.to_string()))?;
        value
            .get("runtime_instance_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| InstallerError::Adapter("缺少 runtime 實例識別".into()))
    }
    fn handoff_artifact(&self) -> Result<HandoffArtifactRecord, InstallerError> {
        let current = Path::new(&self.record.runtimes).join("current");
        match fs::symlink_metadata(&current) {
            Ok(_) => {
                let export: serde_json::Value = serde_json::from_slice(&Self::read_plain_file(
                    &current.join("export.json"),
                )?)
                .map_err(|e| InstallerError::Adapter(format!("交接產物：export.json：{e}")))?;
                let id = export.get("Id").and_then(|v| v.as_str()).ok_or_else(|| {
                    InstallerError::Adapter("交接產物：export.json 缺少 Id".into())
                })?;
                let image_digest = Self::image_id_digest(id)?;
                let manifest: serde_json::Value = serde_json::from_slice(&Self::read_plain_file(
                    &current.join("thala/builtin-release/manifest.json"),
                )?)
                .map_err(|e| InstallerError::Adapter(format!("交接產物：manifest.json：{e}")))?;
                let binary_digest = manifest
                    .get("binary_sha256")
                    .and_then(|v| v.as_str())
                    .and_then(Self::plain_digest)
                    .ok_or_else(|| {
                        InstallerError::Adapter(
                            "交接產物：manifest.json 的 binary_sha256 無效".into(),
                        )
                    })?;
                Ok(HandoffArtifactRecord {
                    image_digest,
                    binary_digest: Some(binary_digest),
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let image = self.ctl.environment.get("THALA_IMAGE").ok_or_else(|| {
                    InstallerError::Adapter(
                        "交接產物：沒有 current runtime 也沒有 THALA_IMAGE".into(),
                    )
                })?;
                let output = std::process::Command::new(&self.docker)
                    .args(["image", "inspect", "--format", "{{.Id}}", image])
                    .output()
                    .map_err(|e| InstallerError::Adapter(format!("交接產物：docker：{e}")))?;
                if !output.status.success() {
                    return Err(InstallerError::Adapter(format!(
                        "交接產物：docker image inspect 退出 {:?}",
                        output.status.code()
                    )));
                }
                let text = String::from_utf8(output.stdout)
                    .map_err(|e| InstallerError::Adapter(e.to_string()))?;
                Ok(HandoffArtifactRecord {
                    image_digest: Self::image_id_digest(text.trim())?,
                    binary_digest: None,
                })
            }
            Err(e) => Err(io_error(e)),
        }
    }
    fn restart(&self) -> Result<(), InstallerError> {
        self.ctl
            .command_timeout(&["restart"], Duration::from_secs(600))?;
        Ok(())
    }
    fn deployment_identity(&self) -> Result<Option<String>, InstallerError> {
        Ok(Some(DirectTargetRecord::deployment_identity(self)?))
    }
    fn prepare_smoke(
        &self,
        progress: &InstallProgressRecord,
    ) -> Result<Option<String>, InstallerError> {
        let id = progress
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        let prepared = prepare_smoke_submit(&self.state, &self.repo_id, id.as_ref(), true)?;
        if let Some(expected) = &progress.smoke_submit_sha256 {
            verify_smoke_submit(&self.state, expected)?;
        }
        Ok(Some(prepared.sha256))
    }
    fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
        let label_path = Path::new(&self.record.host_root).join("installer-run");
        let mode = match fs::read_to_string(label_path) {
            Ok(label)
                if label == p.installer_run_label
                    || label.strip_suffix('\n') == Some(p.installer_run_label.as_str()) =>
            {
                "--resume-fresh"
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !Path::new(&self.record.state_db).exists()
                    && !Path::new(&self.record.state_dir)
                        .join("volume-set.json")
                        .exists() =>
            {
                "--fresh"
            }
            _ => {
                return Err(InstallerError::Adapter(
                    "不明 DB 或其他 installer run 的部署".into(),
                ))
            }
        };
        self.deployment_identity()?;
        self.ctl.install_mode(p, mode)
    }
    fn seed_repo(&self) -> Result<(), InstallerError> {
        self.seed_repo_with_timeout(super::host::POST_INSTALL_DEADLINE)
    }
    fn initialize_clean_state(&self) -> Result<(), InstallerError> {
        self.ctl.initialize_clean_state()
    }
    fn doctor_clean(&self) -> Result<bool, InstallerError> {
        self.ctl.doctor_clean()
    }
    fn health(&self) -> Result<bool, InstallerError> {
        self.ctl.health()
    }
    fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
        self.submit(p, None)
    }
    fn submit_smoke_timeout(
        &self,
        p: &InstallProgressRecord,
        t: Duration,
    ) -> Result<(), InstallerError> {
        self.submit(p, Some(t))
    }
    fn smoke_done(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
        self.smoke_done_timeout(p, Duration::from_secs(1800))
    }
    fn smoke_done_timeout(
        &self,
        p: &InstallProgressRecord,
        t: Duration,
    ) -> Result<bool, InstallerError> {
        let id = p
            .smoke_claim
            .as_ref()
            .ok_or_else(|| InstallerError::Adapter("smoke claim id 未設定".into()))?;
        let claims = self.ctl.claims_timeout(t)?;
        if claims.len() != 1 || claims[0].id != id.as_ref() {
            return Err(InstallerError::Adapter("DB 出現 smoke 以外的 claim".into()));
        }
        match claims[0].closure.as_deref() {
            Some("reject") => Err(InstallerError::Adapter("smoke claim 已 reject".into())),
            Some("done") => Ok(true),
            _ => Ok(false),
        }
    }
    fn enable_intake(&self) -> Result<(), InstallerError> {
        self.ctl.enable_intake()
    }
}
