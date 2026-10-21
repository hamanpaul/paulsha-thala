# paulsha-thala

> 取代 `paulsha-cortex` 的全新 AI agent 工作編排核心：Rust＋SQLite、單一狀態權威、Linux 與 Windows 並行、單一 Docker 容器部署並在容器內自我開發。

規範來源：`docs/refactor-plan-v0.3.10.html`（重構計畫 v0.3.10）與 `docs/m1-spec.md`（M1 實作規格）。

## Install

```bash
cargo build --workspace
```

目前為 M3 開發階段（尚未出關）：`cargo build --workspace` 會產出 daemon 與各 bin；Core（WP10）與 CLI（WP13）已合併，M3 出關前仍有未完成項（見 `docs/m3-exit-report.md`）；替換安裝流程見計畫 §19。

## Usage

本節說明 M3 的啟動方式與 CLI。M3 尚未出關：`thala-daemon` 可依設定檔前景執行；Core（`thala-core`）與 CLI（`thala`）已隨 WP10、WP13 合併，但 M3 實機驗收尚未執行（交 M4）。

### 元件

| 元件 | 執行檔 | 說明 |
|---|---|---|
| daemon | `thala-daemon` | 前景程式。取得單例鎖後讀取設定檔、整理 job 與 worktree 狀態、開啟 monitor endpoint，並監督 Core（§6.1.1）。 |
| Core | `thala-core` | 無狀態 tick 迴圈，由 daemon spawn 與監督，不需手動執行。 |
| CLI | `thala` | 主 agent 入口，子命令見下。 |
| 測試用 harness | `thala-fake-harness` | 需 `--features test-support`，只供測試使用。 |

### 需求

- Rust stable（依 `rust-toolchain.toml`）。
- git ≥ 2.38：`thala-git` 以系統 git CLI 實作，`GitCli::open` 會檢查版本。git 不在 PATH 上時，設定環境變數 `THALA_GIT_BIN` 指定執行檔。
- pwsh ≥ 7.4（Windows）：於設定檔 `powershell_bin` 指定執行檔（例如 `pwsh`）。
- Linux 的多 UID 模式需要 root 與 persona UID；非 root 或 Windows 以同 UID 模式運作（見設定檔說明）。

### 啟動 daemon

```bash
cargo build --workspace
target/debug/thala-daemon --config "$HOME/.config/thala/daemon.json"
```

也可以改用環境變數 `THALA_CONFIG` 指定設定檔（`--config` 優先）。缺少設定檔時 daemon 拒絕啟動，不猜測預設路徑。

### 設定檔

設定檔為 JSON。JSON 不展開環境變數，實際使用時把 `$HOME` 換成實際路徑；`harness_executables` 與 `toolchain_executables` 的值必須是絕對路徑。以下為節錄：`harness_tables` 以陣列收三個命令表（內容與 `crates/thala-daemon/harness/{codex,claude,agy}.json` 相同），其餘欄位完整列出。

```json
{
  "paths": {
    "state_dir": "$HOME/.local/state/thala",
    "state_db": "$HOME/.local/state/thala/state.sqlite",
    "runtime_root": "$HOME/.local/state/thala/runtime",
    "worktree_root": "$HOME/.local/state/thala/worktrees",
    "isolation_root": "$HOME/.local/state/thala/isolation",
    "job_home_root": "$HOME/.local/state/thala/job-homes",
    "skill_mount_root": "$HOME/.local/state/thala/skill-mounts",
    "skills_root": "$HOME/.agents/skills",
    "skill_cache_root": "$HOME/.cache/thala/skills",
    "credential_source_home": "$HOME",
    "monitor_endpoint": "$HOME/.local/state/thala/monitor.sock"
  },
  "repo_dir": "$HOME/prj_pri/paulsha-thala",
  "harness_tables": [
    { "...": "codex.json 的內容" },
    { "...": "claude.json 的內容" },
    { "...": "agy.json 的內容" }
  ],
  "persona_uids": {},
  "core_uid": null,
  "same_uid_execution_enabled": false,
  "discovery_concurrency": 3,
  "launch_quota_max_age_secs": 600,
  "job_timeout_secs": { "planner": 900, "builder": 3600, "reviewer": 1800 },
  "gate_timeout_secs": 3600,
  "straggler_grace_secs": 5,
  "kill_grace_secs": 10,
  "retention_secs": 604800,
  "tick_interval_ms": 1000,
  "worktree_capacity": 8,
  "job_git_identity": ["thala-job", "thala-job@localhost"],
  "powershell_bin": "pwsh",
  "inherited_env": {},
  "toolchain_executables": {}
}
```

- `harness_tables`（出貨表）：codex、claude 的 `skill_support` 為 `materialized_directory`、`skill_usage_reporting` 為 `true`（E4 實機 2026-10-15 查明）。`launch_argv` 含實跑必要的權限旗標：codex `--sandbox workspace-write`（local 部署；容器內建預設設定由 `docker/generate-default-config.py` 覆寫為 `--sandbox danger-full-access`，因容器 cap-drop=ALL 無法建立 codex 內建 sandbox 所需的 user namespace，改依 Thala 外層隔離）；claude `--permission-mode acceptEdits --add-dir {skills}`（`{skills}` 為 job 的 skill 掛載目錄）。無這些旗標時 harness 無法寫入 `payload.json`。agy 不派工，表不變。
- `same_uid_execution_enabled`：`false` 時 daemon 只觀察、不派工。設為 `true` 後，還需每個 claim 的授權明確 opt-in（`same_uid_opt_in`），兩者皆為真才派工（§6.9.2）。
- `persona_uids`、`core_uid`：Linux root 的 UID 分離模式才需要；留空時不進入該模式。
- 數值：`job_timeout_secs`（planner 900、builder 3600、reviewer 1800）、`gate_timeout_secs`（3600）、`worktree_capacity`（預設 8）與 `tick_interval_ms`（預設 1000）依規格；其餘數值為示例。

### thala 子命令

全域選項為 `--config <PATH>`（或 `THALA_CONFIG`，`--config` 優先）。`--json`（預設）與 `--text` 是各子命令各自的選項，不是全域選項。各子命令的 `--help` 顯示完整說明。下表依 `crates/thala-daemon/src/cli.rs` 的 clap 定義核對（2026-10-14，WP13 合併後，`235c88f`；與 `thala <子命令> --help` 實際輸出逐項比對）。

| 子命令 | 說明 | 主要參數 |
|---|---|---|
| `submit` | 提交 claim 或修訂 spec／授權 | `--file <PATH>`（SubmitRecord JSON）、`--revise-spec <CLAIM>`、`--revise-authorization <CLAIM>` |

`retry_limit`（authorization 欄）為允許的 attempt 總數（含首次）；0 表示該 stage 不可執行（不得派工）。
| `status` | 讀取 status | `--claim <CLAIM>` |
| `decide` | 回答目前開放的問題 | `--claim <CLAIM>`、`--question <INDEX>`、`--answer <PATH>`（AnswerRecord JSON）；三者皆必填 |
| `cancel` | 結案並要求 daemon 取消執行中的 job | `<CLAIM>`（必填）、`--reason <TEXT>`（必填） |
| `doctor` | 檢查持久狀態與本機資源 | `--confirm-absent <JOB@ATTEMPT>`（只重查程序樹，不寫入資料）、`--reason <TEXT>` |
| `refresh` | 立即更新 agent 或 skill 清單 | `--agents`、`--skills` |

### 測試

```bash
cargo test --workspace
cargo test -p thala-daemon --features test-support
cargo test -p thala-domain --test naming_lint
```

- `--features test-support` 會編譯 `thala-fake-harness` 並啟用測試注入點。
- root 模式測試標為 `#[ignore]`（共 23 處），由 CI 的 root 步驟以 sudo 與 persona UID 執行；一般使用者的本機執行不會跑到這些測試。
- 測試一律使用暫存目錄與空的 global git config，不讀寫使用者的設定或真實 `$HOME` 狀態。
- `THALA_FAKE_*`、`THALA_TEST_*` 與 `THALA_CRASH_POINT` 是測試注入用變數，正式環境不得設定。真流程 fixture 必須在 scenario 設定 `exec_count_dir`（該 key 已於 WP12b 合併），不依賴 fake harness 的全域 `THALA_FAKE_EXEC_COUNT` 退路；後者在多 job 共計時會誤判重跑。

### 已知限制

- M3 判定出關（Linux 實機；Windows 真 harness 與容器內實跑屬 M4，見 `docs/m3-exit-report.md`）。E4 已於 2026-10-15 以 Linux 實機 job 取得證據（codex、claude 各一組）。
- store 寫入遇 busy 採無進度期限：連續 120 秒無任何提交才回 BUSY，總上限 600 秒（規格 §5.4）（WP10 已合併，實作即此行為）。
- `runtime_root` 由 `runtime.lock` 限定單一 daemon。
- root 執行但 git 布局不合格時退回同 UID 模式，doctor 寫 `UidSeparationUnavailable`，但未指出具體原因。
- worktree add 與 candidate ref 解析的三次上限為 process 全域計數，daemon 重啟才重置。

## Version

`VERSION` 是本 repo 版本的唯一來源；release tag 為 `vX.Y.Z`。版本語意依 `.project-policy.yml` 的 `policy_profile: flat`。
