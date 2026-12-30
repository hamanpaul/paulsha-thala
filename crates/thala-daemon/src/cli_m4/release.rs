//! Operator-owned release requests; this CLI never writes the release filesystem.
use crate::cli::CliError;
use crate::config::DaemonConfig;
use rusqlite::OptionalExtension;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thala_domain::digest::Digest;
use thala_domain::ids::{BuildId, Seq};
use thala_domain::release::{
    release_compat, ReleaseCompatVerdict, ReleaseId, ReleaseRequestKind, ReleaseRequestRecord,
};

#[derive(Debug, clap::Args)]
pub(crate) struct ReleaseArgs {
    #[command(subcommand)]
    command: ReleaseCommand,
}
#[derive(Debug, clap::Subcommand)]
enum ReleaseCommand {
    Install {
        #[arg(long)]
        from: String,
        #[arg(long)]
        expect_source_tree: Option<String>,
    },
    Promote {
        release: String,
        #[arg(long, required = true)]
        approve_sha256: String,
    },
    Rollback,
    AdoptImage,
    Status,
}
fn parse_release(value: &str) -> Result<ReleaseId, CliError> {
    let id = value.strip_prefix("build-").unwrap_or(value);
    if id.len() != 16
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(CliError::Input("release id 必須為 build-<16 小寫 hex>"));
    }
    Ok(ReleaseId(id.into()))
}
pub(crate) fn run(
    args: &ReleaseArgs,
    config: &DaemonConfig,
    environment: &BTreeMap<String, String>,
) -> Result<String, CliError> {
    let connection = thala_store::connection::open_checked(
        Path::new(&config.paths.state_db),
        &crate::release::daemon_schema_range(),
        !matches!(args.command, ReleaseCommand::Status),
    )
    .map_err(CliError::store_open)?;
    if matches!(args.command, ReleaseCommand::Status) {
        let status = crate::monitor::m4::release::load(&connection).map_err(|_| CliError::Store)?;
        let runtime =
            crate::release::runtime_facts(&connection, config).map_err(|_| CliError::Store)?;
        let installed = thala_store::facts::load_release_manifests(&connection)
            .map_err(|_| CliError::Store)?
            .into_iter()
            .map(|m| {
                serde_json::json!({
                    "release": m.release,
                    "sha256": m.binary_sha256,
                    "compatibility": release_compat(&m, &runtime),
                })
            })
            .collect::<Vec<_>>();
        // CLI-only presentation; the monitor's ReleaseStatusView wire contract is unchanged.
        let mut view = serde_json::to_value(status).map_err(|_| CliError::Store)?;
        view["installed"] = installed.into();
        return serde_json::to_string_pretty(&view).map_err(|_| CliError::Store);
    }
    let mut request = ReleaseRequestRecord {
        kind: ReleaseRequestKind::Install,
        release: None,
        source_path: None,
        expect_source_tree: None,
        approved_sha256: None,
        origin: environment
            .get("USER")
            .or_else(|| environment.get("USERNAME"))
            .cloned()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "operator".into()),
        requested_seq: Seq(0),
    };
    match &args.command {
        ReleaseCommand::Install {
            from,
            expect_source_tree,
        } => {
            request.source_path = Some(from.clone());
            if let Some(tree) = expect_source_tree {
                if !matches!(tree.len(), 40 | 64) || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(CliError::Input("--expect-source-tree 必須為 Git tree hex"));
                }
                request.expect_source_tree = Some(BuildId::of_candidate(
                    &thala_domain::candidate::CandidateIdentity::Git {
                        tree: thala_domain::ids::TreeId::from(tree.as_str()),
                        base: thala_domain::ids::CommitId::from(""),
                        work_diff: thala_domain::ids::WorkDiffId::from(""),
                    },
                ));
            }
        }
        ReleaseCommand::Promote {
            release,
            approve_sha256,
        } => {
            request.kind = ReleaseRequestKind::Promote;
            let id = parse_release(release)?;
            request.approved_sha256 = Some(
                serde_json::from_value::<Digest>(serde_json::Value::String(approve_sha256.clone()))
                    .map_err(|_| CliError::Input("--approve-sha256 必須為 64 hex"))?,
            );
            let manifest = thala_store::facts::load_release_manifests(&connection)
                .map_err(|_| CliError::Store)?
                .into_iter()
                .find(|m| m.release == id)
                .ok_or(CliError::Rejected("release 尚未安裝"))?;
            let runtime =
                crate::release::runtime_facts(&connection, config).map_err(|_| CliError::Store)?;
            let verdict = release_compat(&manifest, &runtime);
            if matches!(
                verdict,
                ReleaseCompatVerdict::RequiresImageUpgrade(_) | ReleaseCompatVerdict::Refused(_)
            ) {
                eprintln!("REFUSED {verdict:?}；請走 J8 image 升級");
                return Err(CliError::Rejected("release 不相容；請走 J8 image 升級"));
            }
            if crate::release::trial_freeze_blocks_migration(&connection, manifest.schema_version)
                .map_err(|_| CliError::Store)?
            {
                eprintln!("REFUSED 試跑中（量測凍結有效）不接受需 migration 的 release（§5.7）");
                return Err(CliError::Rejected("試跑中不接受需 migration 的 release"));
            }
            request.release = Some(id);
        }
        ReleaseCommand::Rollback => request.kind = ReleaseRequestKind::Rollback,
        ReleaseCommand::AdoptImage => request.kind = ReleaseRequestKind::AdoptImage,
        ReleaseCommand::Status => unreachable!(),
    }
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let request = thala_store::write::insert_release_request(&connection, &request, time).map_err(
        |e| match e {
            thala_store::connection::StoreError::ReleaseSwitchInProgress => {
                CliError::Rejected("維護中")
            }
            _ => CliError::Store,
        },
    )?;
    let start = Instant::now();
    loop {
        let result: Option<(Option<String>, Option<String>)> = connection
            .query_row(
                "SELECT outcome,detail FROM release_requests WHERE request_seq=?1",
                [request.requested_seq.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| CliError::Store)?;
        match result {
            Some((Some(outcome), detail)) if outcome == "done" => {
                let detail = detail.unwrap_or_else(|| "release 請求已完成".into());
                return Ok(if request.kind == ReleaseRequestKind::Promote {
                    format!("{detail}；待判定，看 release status")
                } else {
                    detail
                });
            }
            Some((Some(_), detail)) => {
                if let Some(detail) = detail {
                    eprintln!("{detail}");
                }
                return Err(CliError::Rejected("release 請求遭拒絕"));
            }
            None => return Err(CliError::Store),
            _ => {}
        }
        if start.elapsed() >= Duration::from_secs(120) {
            eprintln!("release 請求 {} 等待逾時", request.requested_seq.0);
            return Err(CliError::DrainTimeout {
                active_jobs: Vec::new(),
                pending_git_operations: Vec::new(),
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
#[cfg(test)]
mod tests {
    use clap::Parser;
    #[derive(Parser)]
    struct Command {
        #[command(flatten)]
        args: super::ReleaseArgs,
    }
    #[test]
    fn s17c_9_release_cli_requires_explicit_approval_and_install_source() {
        assert!(Command::try_parse_from([
            "release",
            "promote",
            "build-0123456789abcdef",
            "--approve-sha256",
            &"ab".repeat(32)
        ])
        .is_ok());
        assert!(Command::try_parse_from(["release", "promote", "build-0123456789abcdef"]).is_err());
        assert!(Command::try_parse_from([
            "release",
            "install",
            "--from",
            "/claim/core",
            "--expect-source-tree",
            &"ab".repeat(20)
        ])
        .is_ok());
        assert!(Command::try_parse_from(["release", "status"]).is_ok());
    }
}
