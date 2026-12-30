//! 退役交接的唯讀盤點。
use crate::{cli::CliError, config::DaemonConfig};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::path::Path;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct IntakeGateRecord {
    pub(crate) origin: String,
    pub(crate) detail: String,
    pub(crate) opened_seq: i64,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActiveAttemptRecord {
    pub(crate) job_id: String,
    pub(crate) attempt: i64,
    pub(crate) claim_id: String,
    pub(crate) state: String,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitOperationRecord {
    pub(crate) operation_id: String,
    pub(crate) kind: String,
    pub(crate) claim_id: String,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MergeQueueRecord {
    pub(crate) repo: String,
    pub(crate) target_branch: String,
    pub(crate) claim_id: String,
    pub(crate) ready_seq: i64,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClosedClaimRecord {
    pub(crate) claim_id: String,
    pub(crate) closure_kind: String,
    pub(crate) ship_ref: Option<String>,
    pub(crate) merge_commit: Option<String>,
    pub(crate) evidence_count: u64,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CandidateRefRecord {
    pub(crate) ref_name: String,
    pub(crate) claim_id: String,
    pub(crate) candidate_id: String,
    pub(crate) retain_until_unix: Option<i64>,
    pub(crate) live: bool,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShipRefRecord {
    pub(crate) ref_name: String,
    pub(crate) claim_id: String,
    pub(crate) ship_candidate_id: String,
    pub(crate) live: bool,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitRefRecord {
    pub(crate) ref_name: String,
    pub(crate) oid: String,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetireInventoryRecord {
    pub(crate) intake_closed: bool,
    pub(crate) intake_gate: Option<IntakeGateRecord>,
    pub(crate) release_switch_open: bool,
    pub(crate) open_claims: Vec<String>,
    pub(crate) active_attempts: Vec<ActiveAttemptRecord>,
    pub(crate) unreconciled_git_operations: Vec<GitOperationRecord>,
    pub(crate) merge_queue_entries: Vec<MergeQueueRecord>,
    pub(crate) closed_claims: Vec<ClosedClaimRecord>,
    pub(crate) candidate_refs: Vec<CandidateRefRecord>,
    pub(crate) ship_refs: Vec<ShipRefRecord>,
    pub(crate) git_refs: Vec<GitRefRecord>,
    pub(crate) min_retain_until_unix: Option<i64>,
}

fn rows<T>(
    db: &Connection,
    sql: &str,
    f: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    db.prepare(sql)?.query_map([], f)?.collect()
}

fn closed_claims(db: &Connection) -> rusqlite::Result<Vec<ClosedClaimRecord>> {
    // ref_name 不可為 NULL，每個 claim 的最小值就是原本按名稱排序的第一筆。
    rows(
        db,
        "WITH live AS (
            SELECT claim_id, min(ref_name) AS ship_ref FROM ship_refs
            WHERE recycled_seq IS NULL GROUP BY claim_id
         )
         SELECT c.claim_id, c.closure_kind, live.ship_ref,
                CASE WHEN c.closure_kind='done' THEN json_extract(c.closure_json, '$.done.merge_commit') END,
                (SELECT count(*) FROM evidence e WHERE e.claim_id=c.claim_id)
         FROM claims c LEFT JOIN live ON live.claim_id=c.claim_id
         WHERE c.closure_kind IS NOT NULL ORDER BY c.claim_id",
        |r| Ok(ClosedClaimRecord {
            claim_id: r.get(0)?,
            closure_kind: r.get(1)?,
            ship_ref: r.get(2)?,
            merge_commit: r.get(3)?,
            evidence_count: r.get(4)?,
        }),
    )
}

fn inventory(
    db: &Connection,
    git_refs: Vec<GitRefRecord>,
) -> rusqlite::Result<RetireInventoryRecord> {
    let intake_gate = db.query_row("SELECT origin, detail, opened_seq FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL", [], |r| Ok(IntakeGateRecord { origin:r.get(0)?, detail:r.get(1)?, opened_seq:r.get(2)? })).optional()?;
    Ok(RetireInventoryRecord {
        intake_closed: intake_gate.is_some(), intake_gate,
        release_switch_open: db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='release_switch' AND closed_seq IS NULL)", [], |r| r.get(0))?,
        open_claims: rows(db, "SELECT claim_id FROM claims WHERE closure_kind IS NULL ORDER BY claim_id", |r| r.get(0))?,
        active_attempts: rows(db, "SELECT job_id, attempt, claim_id, state FROM jobs WHERE (state IN ('launched','terminal') AND terminal_collected=0) OR (state='ready' AND (is_current=1 OR launch_pending_seq IS NOT NULL)) ORDER BY job_id, attempt", |r| Ok(ActiveAttemptRecord {job_id:r.get(0)?,attempt:r.get(1)?,claim_id:r.get(2)?,state:r.get(3)?}))?,
        unreconciled_git_operations: rows(db, "SELECT operation_id, kind, claim_id FROM git_operations WHERE result_kind IS NULL ORDER BY operation_id", |r| Ok(GitOperationRecord {operation_id:r.get(0)?,kind:r.get(1)?,claim_id:r.get(2)?}))?,
        merge_queue_entries: rows(db, "SELECT repo, target_branch, claim_id, ready_seq FROM merge_queue ORDER BY repo, target_branch, claim_id", |r| Ok(MergeQueueRecord {repo:r.get(0)?,target_branch:r.get(1)?,claim_id:r.get(2)?,ready_seq:r.get(3)?}))?,
        closed_claims: closed_claims(db)?,
        candidate_refs: rows(db, "SELECT ref_name, claim_id, candidate_id, retain_until_unix, recycled_by IS NULL FROM candidate_refs ORDER BY ref_name", |r| Ok(CandidateRefRecord {ref_name:r.get(0)?,claim_id:r.get(1)?,candidate_id:r.get(2)?,retain_until_unix:r.get(3)?,live:r.get(4)?}))?,
        ship_refs: rows(db, "SELECT ref_name, claim_id, ship_candidate_id, recycled_seq IS NULL FROM ship_refs ORDER BY ref_name, ship_candidate_id", |r| Ok(ShipRefRecord {ref_name:r.get(0)?,claim_id:r.get(1)?,ship_candidate_id:r.get(2)?,live:r.get(3)?}))?,
        min_retain_until_unix: db.query_row("SELECT max(retain_until_unix) FROM candidate_refs", [], |r| r.get(0))?, git_refs,
    })
}
pub(crate) fn run(config: &DaemonConfig, db: &Connection) -> Result<String, CliError> {
    let tx = db.unchecked_transaction().map_err(|_| CliError::Store)?;
    let git = thala_git::cli::GitCli::open(&config.repo_dir).map_err(|error| CliError::IoAt {
        stage: "打開 Git 倉庫",
        detail: error.to_string(),
    })?;
    let mut refs: Vec<_> = git
        .for_each_ref("refs/thala/")
        .map_err(|error| CliError::IoAt {
            stage: "列出 thala ref",
            detail: error.to_string(),
        })?
        .into_iter()
        .map(|(ref_name, oid)| GitRefRecord {
            ref_name,
            oid: oid.to_string(),
        })
        .collect();
    refs.sort_by(|a, b| a.ref_name.cmp(&b.ref_name));
    let record = inventory(&tx, refs).map_err(|_| CliError::Store)?;
    tx.commit().map_err(|_| CliError::Store)?;
    serde_json::to_string(&record).map_err(|_| CliError::Store)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn test_config(root: &Path, database: &Path) -> DaemonConfig {
        let root = root.to_string_lossy().into_owned();
        let database = database.to_string_lossy().into_owned();
        serde_json::from_value(serde_json::json!({
            "paths": {
                "state_dir": root,
                "state_db": database,
                "runtime_root": root,
                "worktree_root": root,
                "isolation_root": root,
                "job_home_root": root,
                "skill_mount_root": root,
                "skills_root": root,
                "skill_cache_root": root,
                "credential_source_home": root,
                "monitor_endpoint": root
            },
            "repo_dir": root,
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 3600,
            "job_timeout_secs": {},
            "gate_timeout_secs": 1,
            "straggler_grace_secs": 1,
            "kill_grace_secs": 1,
            "retention_secs": 1,
            "tick_interval_ms": 10,
            "worktree_capacity": 1,
            "job_git_identity": ["Test", "test@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {}
        }))
        .expect("deserialize minimal daemon config")
    }

    #[test]
    fn empty_inventory_is_round_trip_and_rejects_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        drop(thala_store::connection::open_path(&path).unwrap());
        assert!(std::process::Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
        let db = thala_store::connection::open_read_only(&path).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&run(&test_config(dir.path(), &path), &db).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "intake_closed":false,"intake_gate":null,"release_switch_open":false,
                "open_claims":[],"active_attempts":[],"unreconciled_git_operations":[],"merge_queue_entries":[],
                "closed_claims":[],"candidate_refs":[],"ship_refs":[],"git_refs":[],"min_retain_until_unix":null
            })
        );
        let record: RetireInventoryRecord = serde_json::from_value(json.clone()).unwrap();
        let parsed: RetireInventoryRecord = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(record, parsed);
        let mut unknown = json;
        unknown["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<RetireInventoryRecord>(unknown).is_err());
    }
    #[test]
    fn closed_claims_select_first_live_ship_ref_by_name() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE claims(claim_id TEXT, closure_kind TEXT, closure_json TEXT);
             CREATE TABLE ship_refs(claim_id TEXT, ref_name TEXT NOT NULL, recycled_seq INTEGER);
             CREATE TABLE evidence(claim_id TEXT);
             INSERT INTO claims VALUES ('a','reject',NULL), ('b','reject',NULL), ('c',NULL,NULL);
             INSERT INTO ship_refs VALUES ('a','z',NULL), ('a','x',3), ('a','y',NULL),
                                          ('b','x',2), ('c','v',NULL);
             INSERT INTO evidence VALUES ('a'), ('a');",
        )
        .unwrap();
        let claims = closed_claims(&db).unwrap();
        assert_eq!(claims.len(), 2);
        assert_eq!(claims[0].ship_ref.as_deref(), Some("y"));
        assert_eq!(claims[0].evidence_count, 2);
        assert_eq!(claims[1].ship_ref, None);
    }

    #[test]
    fn inventory_selects_and_sorts_all_facts() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(r#"
          CREATE TABLE dispatch_gates(reason TEXT, origin TEXT, detail TEXT, opened_seq INTEGER, closed_seq INTEGER);
          CREATE TABLE claims(claim_id TEXT, closure_kind TEXT, closure_json TEXT);
          CREATE TABLE jobs(job_id TEXT, attempt INTEGER, claim_id TEXT, state TEXT, terminal_collected INTEGER, is_current INTEGER, launch_pending_seq INTEGER);
          CREATE TABLE git_operations(operation_id TEXT, kind TEXT, claim_id TEXT, result_kind TEXT);
          CREATE TABLE merge_queue(repo TEXT, target_branch TEXT, claim_id TEXT, ready_seq INTEGER);
          CREATE TABLE ship_refs(ref_name TEXT, claim_id TEXT, ship_candidate_id TEXT, recycled_seq INTEGER);
          CREATE TABLE candidate_refs(ref_name TEXT, claim_id TEXT, candidate_id TEXT, retain_until_unix INTEGER, recycled_by TEXT);
          CREATE TABLE evidence(claim_id TEXT);
          INSERT INTO dispatch_gates VALUES('intake_closed','operator','closed',1,NULL);
          INSERT INTO claims VALUES('open',NULL,NULL),('b','done','{"done":{"merge_commit":"abc"}}'),('a','reject','{}');
          INSERT INTO jobs VALUES('z',1,'open','terminal',0,0,NULL),('a',1,'open','launched',0,0,NULL),('b',1,'open','ready',0,0,7),('skip',1,'open','terminal',1,0,NULL);
          INSERT INTO git_operations VALUES('op','archive','open',NULL),('done','archive','open','succeeded');
          INSERT INTO merge_queue VALUES('repo','main','open',7);
          INSERT INTO ship_refs VALUES('refs/thala/ship/a','a','s1',NULL),('refs/thala/ship/b','b','s2',2);
          INSERT INTO candidate_refs VALUES('refs/thala/c/b','b','c2',99,'recycle'),('refs/thala/c/a','a','c1',10,NULL);
          INSERT INTO evidence VALUES('b'),('b');
        "#).unwrap();
        let actual = serde_json::to_value(
            inventory(
                &db,
                vec![GitRefRecord {
                    ref_name: "refs/thala/ship/a".into(),
                    oid: "abc".into(),
                }],
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            actual,
            serde_json::json!({
              "intake_closed":true,"intake_gate":{"origin":"operator","detail":"closed","opened_seq":1},"release_switch_open":false,
              "open_claims":["open"],"active_attempts":[{"job_id":"a","attempt":1,"claim_id":"open","state":"launched"},{"job_id":"b","attempt":1,"claim_id":"open","state":"ready"},{"job_id":"z","attempt":1,"claim_id":"open","state":"terminal"}],
              "unreconciled_git_operations":[{"operation_id":"op","kind":"archive","claim_id":"open"}],"merge_queue_entries":[{"repo":"repo","target_branch":"main","claim_id":"open","ready_seq":7}],
              "closed_claims":[{"claim_id":"a","closure_kind":"reject","ship_ref":"refs/thala/ship/a","merge_commit":null,"evidence_count":0},{"claim_id":"b","closure_kind":"done","ship_ref":null,"merge_commit":"abc","evidence_count":2}],
              "candidate_refs":[{"ref_name":"refs/thala/c/a","claim_id":"a","candidate_id":"c1","retain_until_unix":10,"live":true},{"ref_name":"refs/thala/c/b","claim_id":"b","candidate_id":"c2","retain_until_unix":99,"live":false}],
              "ship_refs":[{"ref_name":"refs/thala/ship/a","claim_id":"a","ship_candidate_id":"s1","live":true},{"ref_name":"refs/thala/ship/b","claim_id":"b","ship_candidate_id":"s2","live":false}],
              "git_refs":[{"ref_name":"refs/thala/ship/a","oid":"abc"}],"min_retain_until_unix":99
            })
        );
    }
    #[test]
    fn run_reads_migrated_database_and_real_git_refs() {
        use sha2::{Digest, Sha256};
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("state.sqlite");
        let db = thala_store::connection::open_path(&path).unwrap();
        db.execute_batch(r#"
          PRAGMA foreign_keys=OFF;
          INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq,closure_kind,closure_json,closure_seq) VALUES
          ('open','open','repo','main','s',1,'w',1,1,NULL,NULL,NULL),
          ('b','b','repo','main','s',1,'w',1,1,'done','{"done":{"merge_commit":"abc"}}',2),
          ('a','a','repo','main','s',1,'w',1,1,'reject','{"reason":"test"}',2);
          INSERT INTO dispatch_gates VALUES('gate','intake_closed','operator','closed',1,NULL);
          INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,state,is_current,terminal_collected,launch_pending_seq,created_seq) VALUES
          ('z',1,'open','s','builder','h','m','bash','x','x','{}','x','r','terminal',0,0,NULL,1),
          ('a',1,'open','s','builder','h','m','bash','x','x','{}','x','r','launched',0,0,NULL,1),
          ('b',1,'open','s','builder','h','m','bash','x','x','{}','x','r','ready',0,0,7,1),
          ('skip',1,'open','s','builder','h','m','bash','x','x','{}','x','r','terminal',0,1,NULL,1);
          INSERT INTO git_operations(operation_id,claim_id,kind,requested_seq,result_kind,completed_seq) VALUES('op','open','archive',1,NULL,NULL),('done','open','archive',1,'succeeded',2);
          INSERT INTO merge_queue VALUES('repo','main','open',7);
          INSERT INTO ship_refs VALUES('s1','a','refs/thala/ship/a',1,NULL),('s2','b','refs/thala/ship/b',1,2);
          INSERT INTO candidate_refs VALUES('refs/thala/candidates/a/c1','a','c1','op',NULL,10),('refs/thala/candidates/b/c2','b','c2','op','done',99);
          INSERT INTO evidence(evidence_id,claim_id,subject_kind,subject_id,producer_kind,gate_identity,origin_job_id,origin_attempt,criteria_json,required_surfaces_json,verdict,provenance_json,created_seq) VALUES
          ('e1','b','spec','s','gate','g','z',1,'{}','{}','pass','{}',1),('e2','b','spec','s','gate','g','z',1,'{}','{}','pass','{}',1);
        "#).unwrap();
        drop(db);
        assert!(Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        std::fs::write(root.join("blob"), b"fixture").unwrap();
        let output = Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .args(["hash-object", "-w", "blob"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success());
        let oid = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        assert!(Command::new("git")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .args(["update-ref", "refs/thala/ship/a", &oid])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let before = Sha256::digest(std::fs::read(&path).unwrap());
        let db = thala_store::connection::open_read_only(&path).unwrap();
        let json = run(&test_config(root, &path), &db).unwrap();
        let after = Sha256::digest(std::fs::read(&path).unwrap());
        assert_eq!(before, after);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "intake_closed":true,"intake_gate":{"origin":"operator","detail":"closed","opened_seq":1},"release_switch_open":false,
                "open_claims":["open"],"active_attempts":[{"job_id":"a","attempt":1,"claim_id":"open","state":"launched"},{"job_id":"b","attempt":1,"claim_id":"open","state":"ready"},{"job_id":"z","attempt":1,"claim_id":"open","state":"terminal"}],
                "unreconciled_git_operations":[{"operation_id":"op","kind":"archive","claim_id":"open"}],"merge_queue_entries":[{"repo":"repo","target_branch":"main","claim_id":"open","ready_seq":7}],
                "closed_claims":[{"claim_id":"a","closure_kind":"reject","ship_ref":"refs/thala/ship/a","merge_commit":null,"evidence_count":0},{"claim_id":"b","closure_kind":"done","ship_ref":null,"merge_commit":"abc","evidence_count":2}],
                "candidate_refs":[{"ref_name":"refs/thala/candidates/a/c1","claim_id":"a","candidate_id":"c1","retain_until_unix":10,"live":true},{"ref_name":"refs/thala/candidates/b/c2","claim_id":"b","candidate_id":"c2","retain_until_unix":99,"live":false}],
                "ship_refs":[{"ref_name":"refs/thala/ship/a","claim_id":"a","ship_candidate_id":"s1","live":true},{"ref_name":"refs/thala/ship/b","claim_id":"b","ship_candidate_id":"s2","live":false}],
                "git_refs":[{"ref_name":"refs/thala/ship/a","oid":oid}],"min_retain_until_unix":99
            })
        );
        let record: RetireInventoryRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_value(record).unwrap(), value);
    }
}
