//! M5 copilot harness（規格 §9.5）：出貨表 `harness/copilot.json` 與 agent 介面的 copilot 實作。
//!
//! WP11-1 交付出貨表靜態檢查；adapter 行為由 WP11-2 交付。

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::io;
    use std::path::Path;

    use thala_domain::agent::{HarnessCommandKind, HarnessKind, SkillSupport};

    use crate::agents::{
        harness_table_free_commands_valid, load_harness_command_table, load_harness_command_tables,
        HarnessCommandTable,
    };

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
