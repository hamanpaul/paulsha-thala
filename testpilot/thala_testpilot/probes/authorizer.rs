use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use thala_store::{
    connection::{open_checked, open_path},
    facts::load_runtime_agent_observations,
};
fn main() {
    let arg = std::env::args().nth(1).unwrap();
    let file = std::path::Path::new(&arg);
    let _source = open_path(file).unwrap();
    let max = thala_store::migrate::MIGRATIONS.last().unwrap().0;
    let range = thala_domain::release::SchemaRangeRecord {
        readable_min: 6,
        readable_max: max,
        writable_min: 6,
        writable_max: max,
        migrates_to: None,
    };
    for writeable in [false, true] {
        for table in ["snapshots", "isolated_snapshots"] {
            for mode in [
                "plain",
                "flush",
                "uncached",
                "deferred",
                "rollback",
                "ignored-pragma",
            ] {
                let c = open_checked(file, &range, writeable).unwrap();
                let read = || load_runtime_agent_observations(&c);
                let initial = read().unwrap();
                assert_eq!(read().unwrap(), initial);
                if mode == "deferred" {
                    c.execute_batch("BEGIN DEFERRED").unwrap();
                    assert_eq!(read().unwrap(), initial);
                }
                let deny = move |ctx: AuthContext<'_>| match ctx.action {
                    AuthAction::Read { table_name, .. } if table_name == table => {
                        Authorization::Deny
                    }
                    AuthAction::Pragma {
                        pragma_name: "data_version",
                        ..
                    } if mode == "ignored-pragma" => Authorization::Ignore,
                    _ => Authorization::Allow,
                };
                c.authorizer(Some(deny));
                if mode == "flush" {
                    c.flush_prepared_statement_cache();
                }
                if mode == "uncached" {
                    c.set_prepared_statement_cache_capacity(0);
                }
                if mode == "rollback" && writeable {
                    c.execute_batch("BEGIN IMMEDIATE").unwrap();
                    let _ = read();
                    c.execute_batch("ROLLBACK").unwrap();
                }
                let denied = read().is_err();
                c.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
                let restored = read().is_ok_and(|v| v == initial);
                if mode == "deferred" {
                    c.execute_batch("ROLLBACK").unwrap();
                }
                println!("{writeable} {table} {mode} {denied} {restored}");
            }
        }
    }
}
