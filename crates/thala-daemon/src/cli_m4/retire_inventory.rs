//! 退役交接的唯讀盤點。
use crate::{cli::CliError, config::DaemonConfig};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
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
        closed_claims: rows(db, "SELECT c.claim_id, c.closure_kind, (SELECT ref_name FROM ship_refs s WHERE s.claim_id=c.claim_id AND s.recycled_seq IS NULL ORDER BY ref_name LIMIT 1), CASE WHEN c.closure_kind='done' THEN json_extract(c.closure_json, '$.done.merge_commit') END, (SELECT count(*) FROM evidence e WHERE e.claim_id=c.claim_id) FROM claims c WHERE c.closure_kind IS NOT NULL ORDER BY c.claim_id", |r| Ok(ClosedClaimRecord {claim_id:r.get(0)?,closure_kind:r.get(1)?,ship_ref:r.get(2)?,merge_commit:r.get(3)?,evidence_count:r.get(4)?}))?,
        candidate_refs: rows(db, "SELECT ref_name, claim_id, candidate_id, retain_until_unix, recycled_by IS NULL FROM candidate_refs ORDER BY ref_name", |r| Ok(CandidateRefRecord {ref_name:r.get(0)?,claim_id:r.get(1)?,candidate_id:r.get(2)?,retain_until_unix:r.get(3)?,live:r.get(4)?}))?,
        ship_refs: rows(db, "SELECT ref_name, claim_id, ship_candidate_id, recycled_seq IS NULL FROM ship_refs ORDER BY ref_name, ship_candidate_id", |r| Ok(ShipRefRecord {ref_name:r.get(0)?,claim_id:r.get(1)?,ship_candidate_id:r.get(2)?,live:r.get(3)?}))?,
        min_retain_until_unix: db.query_row("SELECT max(retain_until_unix) FROM candidate_refs", [], |r| r.get(0))?, git_refs,
    })
}
pub(crate) fn run(config: &DaemonConfig) -> Result<String, CliError> {
    let db = thala_store::connection::open_read_only(Path::new(&config.paths.state_db))
        .map_err(|_| CliError::Store)?;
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
    #[test]
    fn empty_inventory_is_round_trip_and_rejects_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let db = thala_store::connection::open_path(&dir.path().join("state.sqlite")).unwrap();
        let record = inventory(&db, vec![]).unwrap();
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["open_claims"], serde_json::json!([]));
        assert_eq!(json["min_retain_until_unix"], serde_json::Value::Null);
        let parsed: RetireInventoryRecord = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(record, parsed);
        let mut unknown = json;
        unknown["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<RetireInventoryRecord>(unknown).is_err());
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
}
