//! M5 copilot harness（規格 §9.5）：出貨表 `harness/copilot.json` 與 agent 介面的 copilot 實作。
//!
//! Discovery 只執行出貨表已確認的免費版本命令；launch 與 collect 由後續子任務交付。

use thala_domain::agent::{DiscoveryRecord, HarnessKind};

use super::{CommandRunPort, HarnessCommandTable};

pub(super) fn discover(
    table: &HarnessCommandTable,
    runner: &dyn CommandRunPort,
) -> DiscoveryRecord {
    crate::discovery::discover_for_harness(HarnessKind::Copilot, table, runner, |_| None)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::io;
    use std::path::Path;
    use std::sync::Mutex;

    use thala_domain::agent::{
        DiscoverySignalKind, HarnessCommandKind, HarnessKind, LoginState, SkillSupport,
    };

    use crate::agents::{
        adapter_for, harness_table_free_commands_valid, load_harness_command_table,
        load_harness_command_tables, CommandOutcome, CommandRunPort, HarnessCommandTable,
    };

    struct VersionRunner {
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl CommandRunPort for VersionRunner {
        fn run(
            &self,
            program: &str,
            argv: &[String],
            env: &BTreeMap<String, String>,
            timeout_secs: u64,
        ) -> CommandOutcome {
            assert_eq!(program, "THALA_COPILOT_BIN");
            assert!(env.is_empty());
            assert_eq!(timeout_secs, 10);
            self.calls.lock().unwrap().push(argv.to_vec());
            CommandOutcome {
                exit_code: Some(0),
                stdout: b"copilot fake 1.0.59\n".to_vec(),
                stderr: Vec::new(),
                not_found: false,
            }
        }
    }

    #[test]
    fn s11_12_copilot_discovery_executes_only_declared_version_command() {
        let table = shipped_table();
        let directory = tempfile::tempdir().unwrap();
        let modes = if cfg!(feature = "test-support") {
            vec![false, true]
        } else {
            vec![false]
        };
        for fake_harness in modes {
            let runner = VersionRunner {
                calls: Mutex::new(Vec::new()),
            };
            let record = adapter_for(HarnessKind::Copilot, fake_harness, &table)
                .unwrap()
                .discover(&table, &runner, None, directory.path());
            assert_eq!(
                *runner.calls.lock().unwrap(),
                vec![vec!["--version".to_owned()]]
            );
            assert_eq!(record.harness, HarnessKind::Copilot);
            assert!(record.cli_present);
            assert_eq!(record.version.as_deref(), Some("copilot fake 1.0.59"));
            assert_eq!(record.login, LoginState::Unknown);
            assert!(!record.quota_readable);
            assert_eq!(
                record.signals,
                BTreeSet::from([DiscoverySignalKind::CliVersion])
            );
            assert!(!table.dispatch_enabled);
        }
    }

    fn shipped_table() -> HarnessCommandTable {
        load_harness_command_table(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/copilot.json"),
        )
        .expect("the shipped copilot table must pass static checks")
    }

    fn assert_load_rejected(table: &HarnessCommandTable) {
        assert!(!harness_table_free_commands_valid(table));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("copilot.json");
        std::fs::write(&path, serde_json::to_vec(table).unwrap()).unwrap();
        assert_eq!(
            load_harness_command_table(path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn s11_12_copilot_table_free_commands_disjoint_from_launch() {
        let table = shipped_table();
        assert_eq!(table.harness, HarnessKind::Copilot);
        assert_eq!(table.subscription, "copilot");
        assert_eq!(table.executable_env, "THALA_COPILOT_BIN");
        assert_eq!(table.models, ["gpt-5.4"]);
        assert_eq!(table.credential_files, ["copilot/token"]);
        assert_eq!(table.skill_support, SkillSupport::Unknown);
        assert!(!table.skill_usage_reporting);
        assert_eq!(table.env_passthrough, ["NO_COLOR", "CI"]);
        assert!(!table.dispatch_enabled);
        assert_eq!(table.commands.len(), 1);
        assert_eq!(table.commands[&HarnessCommandKind::Version], ["--version"]);

        let launch_tokens = table
            .launch_argv
            .iter()
            .filter(|token| !token.contains('{'))
            .collect::<BTreeSet<_>>();
        assert!(table
            .commands
            .values()
            .flatten()
            .all(|token| !launch_tokens.contains(token)));

        let directory = tempfile::tempdir().unwrap();
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("harness/copilot.json"),
            directory.path().join("copilot.json"),
        )
        .unwrap();
        assert_eq!(
            load_harness_command_tables(directory.path())
                .unwrap()
                .as_slice(),
            std::slice::from_ref(&table)
        );

        for (kind, argv) in [
            (HarnessCommandKind::Version, vec!["-p", "prompt"]),
            (HarnessCommandKind::Version, vec!["--help"]),
            (HarnessCommandKind::Version, vec!["--version", "extra"]),
            (HarnessCommandKind::LoginStatus, vec!["--version"]),
            (HarnessCommandKind::LoginStatus, vec!["-p", "prompt"]),
            (HarnessCommandKind::FreeQuota, vec!["--version"]),
        ] {
            let mut invalid = table.clone();
            invalid
                .commands
                .insert(kind, argv.into_iter().map(str::to_owned).collect());
            assert_load_rejected(&invalid);
        }
    }

    #[test]
    fn s5_copilot_identity_observable_or_dispatch_disabled() {
        let mut table = shipped_table();
        assert!(table.identity_pointer.is_none());
        assert!(harness_table_free_commands_valid(&table));
        table.dispatch_enabled = true;
        assert_load_rejected(&table);

        // A synthetic observable identity isolates this static guard from runtime evidence.
        table.identity_pointer = Some("/model".into());
        assert!(harness_table_free_commands_valid(&table));
        table.dispatch_enabled = false;
        assert!(harness_table_free_commands_valid(&table));
    }

    #[test]
    fn s11_12_copilot_prompt_never_in_argv_table_part() {
        let mut table = shipped_table();
        assert!(!table
            .launch_argv
            .iter()
            .any(|part| part.contains("{prompt}")));
        // Keep the identity check satisfied so it cannot mask a missing prompt guard.
        table.dispatch_enabled = true;
        table.identity_pointer = Some("/model".into());
        assert!(harness_table_free_commands_valid(&table));
        for prompt in ["{prompt}", "--prompt={prompt}", "-p{prompt}"] {
            let mut invalid = table.clone();
            invalid.launch_argv.push(prompt.into());
            assert_load_rejected(&invalid);
        }
    }
}
