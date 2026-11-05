//! F-CDX2：codex 出貨表 `config_files` 範本對上 SP1 結論。
//! 少一鍵、多了 `mcp_servers`、`env_pointer` 改名，或 SP1 表缺可繞過欄，本測試轉紅。

use std::path::Path;

use thala_daemon::agents::load_harness_command_tables;
use thala_daemon::config::DeploymentKind;
use thala_domain::agent::HarnessKind;

/// WP10-0 定案的 `CODEX_HOME` 縱深範本。強制層是 `/etc/codex/requirements.toml`；
/// 這裡只關 features，且不含 MCP 段與 projects 信任。
const CODEX_HOME_TEMPLATE: &str = "\
[features]
plugins = false
remote_plugin = false
apps = false
hooks = false
plugin_sharing = false
";

#[test]
fn m5_cdx2_config_keys_match_spike_findings_plugin_and_mcp_disabled() {
    let harness_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("harness");
    let tables = load_harness_command_tables(&harness_dir).expect("load shipped harness tables");
    let codex = tables
        .iter()
        .find(|table| table.harness == HarnessKind::Codex)
        .expect("codex harness table");
    assert_eq!(
        codex.config_files.len(),
        1,
        "codex config_files must be one entry"
    );
    let file = &codex.config_files[0];
    assert_eq!(file.path, "config.toml");
    assert_eq!(file.env_pointer.as_deref(), Some("CODEX_HOME"));
    assert_eq!(file.deployments, vec![DeploymentKind::Container]);
    assert_eq!(file.contents, CODEX_HOME_TEMPLATE);
    for assignment in ["plugins = false", "remote_plugin = false", "apps = false"] {
        assert!(
            file.contents.lines().any(|line| line.trim() == assignment),
            "template missing line {assignment}"
        );
    }
    assert!(
        !file.contents.contains("mcp_servers"),
        "clearing MCP is omission of the section, not an mcp_servers key"
    );
    assert!(
        !file.contents.contains("[projects"),
        "template must not grant project trust"
    );

    let spikes_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/m5-spikes.md");
    let spikes = std::fs::read_to_string(&spikes_path).expect("read m5-spikes.md");
    let section = sp1_section(&spikes);
    assert!(
        section.contains("features.plugins=false") || section.contains("plugins = false"),
        "SP1 must record plugins disabled"
    );
    for needle in ["remote_plugin", "apps", "CODEX_HOME"] {
        assert!(section.contains(needle), "SP1 missing {needle}");
    }
    assert_sp1_bypass_column(section);
}

fn sp1_section(document: &str) -> &str {
    let start = document
        .find("## SP1")
        .expect("m5-spikes.md must contain ## SP1");
    let remainder = &document[start..];
    let next = remainder[3..]
        .find("## ")
        .map(|offset| offset + 3)
        .unwrap_or(remainder.len());
    &remainder[..next]
}

fn assert_sp1_bypass_column(section: &str) {
    let mut rows = section
        .lines()
        .filter(|line| line.trim_start().starts_with('|'));
    let header = rows.next().expect("SP1 must contain a markdown table");
    assert!(
        header.contains("覆寫是否可被 agent 繞過"),
        "SP1 table header missing the bypass column"
    );
    let mut data_rows = 0_usize;
    for row in rows {
        if is_separator_row(row) {
            continue;
        }
        data_rows += 1;
        let last = markdown_last_cell(row);
        assert!(
            !last.is_empty(),
            "SP1 data row has an empty bypass cell: {row}"
        );
    }
    assert!(data_rows > 0, "SP1 table has no data rows");
}

fn is_separator_row(row: &str) -> bool {
    let cells = markdown_cells(row);
    !cells.is_empty()
        && cells
            .iter()
            .all(|cell| cell.chars().all(|c| matches!(c, '-' | ':')))
}

fn markdown_last_cell(row: &str) -> &str {
    markdown_cells(row).last().copied().unwrap_or("")
}

fn markdown_cells(row: &str) -> Vec<&str> {
    row.trim()
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect()
}
