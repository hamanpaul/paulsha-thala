//! 退役時透過 Docker 操作舊環境。
#![allow(dead_code)]
use super::retire::*;
use super::retire_exec::RetireHostPort;
use crate::cli_m4::retire_inventory::RetireInventoryRecord;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConsumerLinkRecord {
    pub path: PathBuf,
    pub from: PathBuf,
    pub to: PathBuf,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetireConfigRecord {
    pub docker: PathBuf,
    pub git: PathBuf,
    pub backup_dir: String,
    pub container: String,
    pub volumes: Vec<String>,
    pub exec_user: String,
    pub daemon_config: String,
    pub thala_cli: String,
    pub core_bin: String,
    pub repo_dir: String,
    pub preserve_dir: PathBuf,
    pub stop_timeout_secs: u64,
    pub consumer_links: Vec<ConsumerLinkRecord>,
}
pub(crate) struct DockerRetireHostPort {
    pub config: RetireConfigRecord,
    pub environment: std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
    pub inventory_cache: Option<RetireInventoryRecord>,
    pub bundle_cache: Option<(String, PathBuf)>,
}
impl DockerRetireHostPort {
    fn docker(&self, kind: &str, args: &[&str]) -> Result<Option<String>, String> {
        self.docker_bytes(kind, args)?
            .map(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
            .transpose()
    }
    fn docker_bytes(&self, kind: &str, args: &[&str]) -> Result<Option<Vec<u8>>, String> {
        if !self.config.docker.is_absolute() || !self.config.preserve_dir.is_absolute() {
            return Err("docker 與保存目錄必須為絕對路徑".into());
        }
        let mut cmd = self.docker_command(args);
        let output = cmd.output().map_err(|e| format!("docker {kind}: {e}"))?;
        self.docker_result(kind, output)
    }
    fn docker_command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.config.docker);
        cmd.args(args).env_clear();
        for key in [
            "PATH",
            "HOME",
            "DOCKER_HOST",
            "DOCKER_CONTEXT",
            "DOCKER_CONFIG",
        ] {
            if let Some(value) = self.environment.get(std::ffi::OsStr::new(key)) {
                cmd.env(key, value);
            }
        }
        cmd
    }
    fn docker_result(
        &self,
        kind: &str,
        output: std::process::Output,
    ) -> Result<Option<Vec<u8>>, String> {
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if ["No such container", "No such object", "No such volume"]
                .iter()
                .any(|s| stderr.contains(s))
            {
                return Ok(None);
            }
            return Err(format!(
                "docker {kind}: {}",
                stderr.chars().take(512).collect::<String>()
            ));
        }
        Ok(Some(output.stdout))
    }
    pub(super) fn docker_to_file(
        &self,
        kind: &str,
        args: &[&str],
        path: &Path,
    ) -> Result<Option<()>, String> {
        use std::os::unix::fs::OpenOptionsExt;
        if !self.config.docker.is_absolute() || !self.config.preserve_dir.is_absolute() {
            return Err("docker 與保存目錄必須為絕對路徑".into());
        }
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        let output = self
            .docker_command(args)
            .stdout(Stdio::from(file))
            .output()
            .map_err(|e| format!("docker {kind}: {e}"))?;
        Ok(self.docker_result(kind, output)?.map(|_| ()))
    }
    fn change_consumers(&self, restore: bool) -> Result<(), String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for link in &self.config.consumer_links {
            let (source, destination) = if restore {
                (&link.to, &link.from)
            } else {
                (&link.from, &link.to)
            };
            let target = std::fs::read_link(&link.path)
                .map_err(|e| format!("讀取 consumer symlink 失敗：{e}"))?;
            if target == *destination {
                continue;
            }
            if target != *source {
                return Err("consumer symlink 目標不符".into());
            }
            let dir = link.path.parent().ok_or("consumer 路徑缺少目錄")?;
            let tmp = loop {
                let p = dir.join(format!(
                    ".thala-retire-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match std::os::unix::fs::symlink(destination, &p) {
                    Ok(()) => break p,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e.to_string()),
                }
            };
            if let Err(e) = std::fs::rename(&tmp, &link.path) {
                let _ = std::fs::remove_file(tmp);
                return Err(e.to_string());
            }
        }
        Ok(())
    }
    fn git(&self, args: &[&str]) -> Result<std::process::Output, String> {
        if !self.config.git.is_absolute() {
            return Err("git 必須為絕對路徑".into());
        }
        let mut cmd = Command::new(&self.config.git);
        cmd.args(args)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for key in ["PATH", "HOME"] {
            if let Some(value) = self.environment.get(std::ffi::OsStr::new(key)) {
                cmd.env(key, value);
            }
        }
        cmd.output().map_err(|e| format!("git: {e}"))
    }
    fn inventory(&self) -> Result<RetireInventoryRecord, String> {
        let env = format!("THALA_CONFIG={}", self.config.daemon_config);
        let out = self
            .docker(
                "retire-inventory",
                &[
                    "exec",
                    "--user",
                    &self.config.exec_user,
                    "-e",
                    &env,
                    &self.config.container,
                    &self.config.thala_cli,
                    "admin",
                    "retire-inventory",
                ],
            )?
            .ok_or("inventory 容器不存在")?;
        serde_json::from_str(&out).map_err(|e| format!("inventory 格式錯誤：{e}"))
    }
}
impl RetireHostPort for DockerRetireHostPort {
    fn close_intake(&mut self) -> Result<(), String> {
        let env = format!("THALA_CONFIG={}", self.config.daemon_config);
        self.docker(
            "intake close",
            &[
                "exec",
                "--user",
                &self.config.exec_user,
                "-e",
                &env,
                &self.config.container,
                &self.config.thala_cli,
                "intake",
                "close",
            ],
        )?
        .ok_or("容器不存在")?;
        Ok(())
    }
    fn facts(&mut self) -> Result<RetireFactsRecord, String> {
        let i = self.inventory()?;
        Ok(RetireFactsRecord {
            intake_closed: Some(i.intake_closed),
            open_claims: Some(i.open_claims.len() as u64),
            active_attempts: Some(i.active_attempts.len() as u64),
            unreconciled_git_operations: Some(i.unreconciled_git_operations.len() as u64),
            merge_queue_entries: Some(i.merge_queue_entries.len() as u64),
        })
    }
    fn preserve(&mut self, retain_until_unix: i64) -> Result<PreservationManifestRecord, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        if !self.config.preserve_dir.is_absolute() {
            return Err("保存目錄必須為絕對路徑".into());
        }
        let mut builder = std::fs::DirBuilder::new();
        builder
            .recursive(true)
            .mode(0o700)
            .create(&self.config.preserve_dir)
            .map_err(|e| e.to_string())?;
        let dir = loop {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos();
            let name = format!(
                "retire-{time}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let dir = self.config.preserve_dir.join(name);
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => break dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        let db_path = dir.join("state.sqlite");
        let bundle_path = dir.join("repo.bundle");
        let config_path = dir.join("container.json");
        let name = dir.file_name().ok_or("保存目錄名稱錯誤")?.to_string_lossy();
        let backup = format!(
            "{}/{}.sqlite",
            self.config.backup_dir.trim_end_matches('/'),
            name
        );
        let env = format!("THALA_CONFIG={}", self.config.daemon_config);
        let output = self
            .docker(
                "backup",
                &[
                    "exec",
                    "--user",
                    &self.config.exec_user,
                    "-e",
                    &env,
                    &self.config.container,
                    &self.config.core_bin,
                    "--backup-to",
                    &backup,
                ],
            )?
            .ok_or("容器不存在")?;
        let source = format!("{}:{backup}", self.config.container);
        write_private(&db_path, &[])?;
        self.docker(
            "cp",
            &["cp", &source, db_path.to_str().ok_or("路徑格式錯誤")?],
        )?
        .ok_or("容器不存在")?;
        std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        let db_backup = preserved_file(&db_path)?;
        for token in output
            .split(|c: char| !c.is_ascii_hexdigit())
            .filter(|s| s.len() == 64)
        {
            if !token.eq_ignore_ascii_case(&db_backup.sha256) {
                return Err("DB 備份 sha256 不符".into());
            }
        }
        self.docker_to_file(
            "bundle",
            &[
                "exec",
                "--user",
                &self.config.exec_user,
                &self.config.container,
                "git",
                "-C",
                &self.config.repo_dir,
                "bundle",
                "create",
                "-",
                "--all",
            ],
            &bundle_path,
        )?
        .ok_or("容器不存在")?;
        let listed = self.git(&[
            "bundle",
            "list-heads",
            bundle_path.to_str().ok_or("路徑格式錯誤")?,
        ])?;
        if !listed.status.success() {
            return Err("git bundle list-heads 失敗".into());
        }
        let listed = String::from_utf8(listed.stdout).map_err(|e| e.to_string())?;
        let mut bundle_refs = Vec::new();
        for line in listed.lines() {
            if let Some((oid, name)) = line.split_once(' ') {
                if name.starts_with("refs/") {
                    bundle_refs.push(PreservedRefRecord {
                        ref_name: name.into(),
                        oid: oid.into(),
                    });
                }
            }
        }
        bundle_refs.sort_by(|a, b| a.ref_name.cmp(&b.ref_name));
        self.docker_to_file(
            "inspect",
            &["inspect", "--type", "container", &self.config.container],
            &config_path,
        )?
        .ok_or("容器不存在")?;
        let manifest = PreservationManifestRecord {
            db_backup,
            git_bundle: preserved_file(&bundle_path)?,
            container_config: preserved_file(&config_path)?,
            bundle_refs,
            evidence_files: vec![],
            retain_until_unix,
        };
        write_private(
            &dir.join("manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
        )?;
        Ok(manifest)
    }
    fn expected_refs(&mut self) -> Result<Vec<PreservedRefRecord>, String> {
        let i = self.inventory()?;
        let mut refs = Vec::new();
        for name in i
            .candidate_refs
            .iter()
            .filter(|r| r.live)
            .map(|r| &r.ref_name)
            .chain(i.ship_refs.iter().filter(|r| r.live).map(|r| &r.ref_name))
        {
            let git = i
                .git_refs
                .iter()
                .find(|r| &r.ref_name == name)
                .ok_or_else(|| format!("缺少 git ref：{name}"))?;
            refs.push(PreservedRefRecord {
                ref_name: name.clone(),
                oid: git.oid.clone(),
            });
        }
        refs.sort_by(|a, b| a.ref_name.cmp(&b.ref_name));
        Ok(refs)
    }
    fn expected_evidence(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn min_retain_until_unix(&mut self) -> Result<i64, String> {
        Ok(self.inventory()?.min_retain_until_unix.unwrap_or(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_secs() as i64,
        ))
    }
    fn closed_claims(&mut self) -> Result<Vec<ReadbackCandidateRecord>, String> {
        Ok(self
            .inventory()?
            .closed_claims
            .into_iter()
            .map(|c| ReadbackCandidateRecord {
                claim_id: c.claim_id,
                ship_ref: c.ship_ref,
            })
            .collect())
    }
    fn readback(
        &mut self,
        sample: &ReadbackCandidateRecord,
        manifest: &PreservationManifestRecord,
    ) -> Result<ReadbackResultRecord, String> {
        for file in [&manifest.db_backup, &manifest.git_bundle] {
            if preserved_file(Path::new(&file.path))? != *file {
                return Err("保存物雜湊或大小不符".into());
            }
        }
        if self.inventory_cache.is_none() {
            self.inventory_cache = Some(self.inventory()?);
        }
        let expected = self.inventory_cache.as_ref().and_then(|i| {
            i.closed_claims
                .iter()
                .find(|c| c.claim_id == sample.claim_id)
        });
        let db = thala_store::connection::open_read_only(Path::new(&manifest.db_backup.path))
            .map_err(|e| e.to_string())?;
        use rusqlite::OptionalExtension;
        let row: Option<(Option<String>, u64)> = db.query_row("SELECT closure_kind, (SELECT count(*) FROM evidence WHERE claim_id=claims.claim_id) FROM claims WHERE claim_id=?1", [&sample.claim_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(|e| e.to_string())?;
        let evidence_ok = match (&row, expected) {
            (Some((Some(kind), count)), Some(e)) => {
                !kind.trim().is_empty() && *count == e.evidence_count
            }
            _ => false,
        };
        let merge = expected.and_then(|e| e.merge_commit.clone());
        let repo = if let Some((bundle, repo)) = &self.bundle_cache {
            if bundle != &manifest.git_bundle.path {
                return Err("bundle 與快取不符".into());
            }
            repo.clone()
        } else {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let parent = Path::new(&manifest.git_bundle.path)
                .parent()
                .ok_or("bundle 路徑錯誤")?;
            let repo = loop {
                let path = parent.join(format!(
                    "readback-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                if !path.exists() {
                    break path;
                }
            };
            let result = self.git(&[
                "clone",
                "--bare",
                "--quiet",
                &manifest.git_bundle.path,
                repo.to_str().ok_or("路徑格式錯誤")?,
            ])?;
            if !result.status.success() {
                return Err("git bundle 讀回失敗".into());
            }
            self.bundle_cache = Some((manifest.git_bundle.path.clone(), repo.clone()));
            repo
        };
        let candidate_prefix = format!("refs/thala/candidates/{}/", sample.claim_id);
        let ship_prefix = format!("refs/thala/ship/{}/", sample.claim_id);
        let mut candidate_ok = expected.is_some()
            && sample.ship_ref.as_ref().map_or(true, |r| {
                manifest.bundle_refs.iter().any(|item| &item.ref_name == r)
            });
        for oid in manifest
            .bundle_refs
            .iter()
            .filter(|r| {
                r.ref_name.starts_with(&candidate_prefix) || r.ref_name.starts_with(&ship_prefix)
            })
            .map(|r| &r.oid)
            .chain(merge.iter())
        {
            let commit = format!("{oid}^{{commit}}");
            let result = self.git(&[
                "-C",
                repo.to_str().ok_or("路徑格式錯誤")?,
                "cat-file",
                "-e",
                &commit,
            ])?;
            if !result.status.success() {
                candidate_ok = false;
            }
        }
        Ok(ReadbackResultRecord {
            claim_id: sample.claim_id.clone(),
            candidate_ok,
            evidence_ok,
        })
    }
    fn set_restart_no(&mut self) -> Result<(), String> {
        self.docker(
            "update",
            &["update", "--restart=no", &self.config.container],
        )?
        .ok_or("容器不存在")?;
        Ok(())
    }
    fn stop_container(&mut self) -> Result<(), String> {
        self.docker(
            "stop",
            &[
                "stop",
                "--time",
                &self.config.stop_timeout_secs.to_string(),
                &self.config.container,
            ],
        )?
        .ok_or("容器不存在")?;
        Ok(())
    }
    fn container_running(&mut self) -> Result<Option<bool>, String> {
        Ok(
            match self.docker(
                "inspect running",
                &[
                    "inspect",
                    "--type",
                    "container",
                    "--format",
                    "{{.State.Running}}",
                    &self.config.container,
                ],
            )? {
                None => Some(false),
                Some(s) => match s.trim() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                },
            },
        )
    }
    fn restart_policy(&mut self) -> Result<Option<String>, String> {
        Ok(
            match self.docker(
                "inspect restart",
                &[
                    "inspect",
                    "--type",
                    "container",
                    "--format",
                    "{{.HostConfig.RestartPolicy.Name}}",
                    &self.config.container,
                ],
            )? {
                None => Some("no".into()),
                Some(s) => {
                    let s = s.trim();
                    if s.is_empty() {
                        None
                    } else if s == "on-failure" {
                        let count = self
                            .docker(
                                "inspect restart retry count",
                                &[
                                    "inspect",
                                    "--type",
                                    "container",
                                    "--format",
                                    "{{.HostConfig.RestartPolicy.MaximumRetryCount}}",
                                    &self.config.container,
                                ],
                            )?
                            .ok_or("容器不存在")?;
                        let count: u64 = count.trim().parse().map_err(|_| "重新啟動次數不明")?;
                        Some(if count == 0 {
                            s.into()
                        } else {
                            format!("{s}:{count}")
                        })
                    } else {
                        Some(s.into())
                    }
                }
            },
        )
    }
    fn switch_consumers(&mut self) -> Result<(), String> {
        self.change_consumers(false)
    }
    fn restore_consumers(&mut self) -> Result<(), String> {
        self.docker(
            "inspect",
            &["inspect", "--type", "container", &self.config.container],
        )?
        .ok_or("容器不存在")?;
        self.change_consumers(true)
    }
    fn restore_restart_policy(&mut self, policy: &str) -> Result<(), String> {
        let valid = matches!(policy, "no" | "always" | "unless-stopped" | "on-failure")
            || policy.strip_prefix("on-failure:").is_some_and(|n| {
                !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit())
                    && n.bytes().any(|b| b != b'0')
            });
        if !valid {
            return Err("重新啟動策略無效".into());
        }
        self.docker(
            "update",
            &[
                "update",
                &format!("--restart={policy}"),
                &self.config.container,
            ],
        )?
        .ok_or("容器不存在")?;
        Ok(())
    }
    fn start_container(&mut self) -> Result<(), String> {
        self.docker("start", &["start", &self.config.container])?
            .ok_or("容器不存在")?;
        Ok(())
    }
    fn reopen_intake(&mut self) -> Result<(), String> {
        let env = format!("THALA_CONFIG={}", self.config.daemon_config);
        self.docker(
            "intake open",
            &[
                "exec",
                "--user",
                &self.config.exec_user,
                "-e",
                &env,
                &self.config.container,
                &self.config.thala_cli,
                "intake",
                "open",
            ],
        )?
        .ok_or("容器不存在")?;
        Ok(())
    }
    fn remove_container(&mut self) -> Result<(), String> {
        self.docker("rm", &["rm", &self.config.container])?;
        Ok(())
    }
    fn existing_volumes(&mut self) -> Result<Vec<String>, String> {
        Ok(self
            .docker("volume ls", &["volume", "ls", "--format", "{{.Name}}"])?
            .ok_or("volume 清單不存在")?
            .lines()
            .map(str::to_owned)
            .collect())
    }
    fn remove_volume(&mut self, name: &str) -> Result<(), String> {
        self.docker("volume rm", &["volume", "rm", name])?;
        Ok(())
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(data).map_err(|e| e.to_string())
}
fn preserved_file(path: &Path) -> Result<PreservedFileRecord, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(PreservedFileRecord {
        path: path.to_str().ok_or("路徑格式錯誤")?.into(),
        sha256: format!("{:x}", Sha256::digest(&data)),
        bytes: data.len() as u64,
    })
}
