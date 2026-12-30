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

- `harness_tables`（出貨表）：codex、claude 的 `skill_support` 為 `materialized_directory`、`skill_usage_reporting` 為 `true`（E4 實機 2026-10-15 查明）。`launch_argv` 含實跑必要的權限旗標：codex `--sandbox workspace-write`（local 部署；容器內建預設設定由 `docker/generate-default-config.py` 覆寫為 `--sandbox danger-full-access`，因容器 cap-drop=ALL 無法建立 codex 內建 sandbox 所需的 user namespace，改依 Thala 外層隔離）；claude `--permission-mode acceptEdits --add-dir {skills}`（`{skills}` 為 job 的 skill 掛載目錄）。無這些旗標時 harness 無法寫入 `payload.json`。agy 可派工至 `gemini-4-neon-high` 與 `gemini-4-hydrogen-high`；登入檔同步、job 授予及版本確認方式見 [agy 登入資料](docs/agy-credentials.md)。
- `same_uid_execution_enabled`：`false` 時 daemon 只觀察、不派工。設為 `true` 後，還需每個 claim 的授權明確 opt-in（`same_uid_opt_in`），兩者皆為真才派工（§6.9.2）。
- `persona_uids`、`core_uid`：Linux root 的 UID 分離模式才需要；留空時不進入該模式。
- 數值：`job_timeout_secs`（planner 900、builder 3600、reviewer 1800）、`gate_timeout_secs`（3600）、`worktree_capacity`（預設 8）與 `tick_interval_ms`（預設 1000）依規格；其餘數值為示例。

### 直接部署換版時核對設定

Linux 同 UID 直接部署換版前，先更新主機端的 `thala-ctl` 及同版的 `scripts/direct/`。單 repo 和多 repo 都用 `thala-ctl upgrade-runtime <image>`。命令會對照兩版出貨預設和目前的 `daemon.json`，列出新版新增但尚未設定的欄位，以及仍沿用舊預設的變更。切換 runtime 後，即使新版未能啟動也看得到提示。例如可能看到以下兩項。

```text
設定新增 toolchain_executables.rustfmt 未設定 → （已隱藏）
設定預設值變更 backup_keep 3 → 5
```

提示不會改寫設定。已自訂的值、已採用的新預設及 repo 登記資料不會列出。出貨表按名稱配對，字串與非空清單的內容會隱藏。需要採用某項變更時，在本機核對新版出貨表及產生器，手動調整該欄位，再用 `thala admin check-config` 檢查。

舊 runtime 若只有 `daemon.default.json`，這次只比較兩版都提供的容器預設。兩版都附同 UID 預設後，才會涵蓋直接部署專用的 gate 工具及已啟用的 Copilot 額度命令。無法讀取比對資料時會提示手動核對，不影響升級結果。

### 直接部署多個 repo

Linux 同 UID 直接部署可在服務執行中用 `thala-ctl repo add --repo team/beta --target-branch main <來源>` 加入第二個 repo，再用 `thala-ctl repo list` 查看載入狀態與可否派工。首次新增會保存原設定並自動轉成清單，保留原 checkout 與執行中的 job。沒有暫停或待套用的請求、未結案 claim、未完成 git 操作或存留 worktree 時，可用 `thala-ctl repo remove --repo team/beta` 取消登記，保留 checkout 和歷史。需保留退回舊版的能力時，請先依[操作手冊](docs/m7-multi-repo-upgrade.md)備份整組部署。相容性詳見[多 repo 設計](docs/plans/m7-multi-repo-plan.md)。

用 `thala-ctl pause --repo team/beta --reason "核對設定" --wait` 等目前步驟做完，或改用 `--claim ID` 只暫停一張。用 `thala-ctl resume --repo team/beta` 排入恢復請求。Core 每輪收取結果後按序套用，下一輪起生效。詳見[暫停與恢復](docs/m7-multi-repo-upgrade.md#pause)。升級到 schema 8 前請備份，0.0.4 無法開啟新版資料庫。

每個 repo 從自己的目標分支讀取 `.thala/gates/`，各自依序合併。使用 `thala status`、`thala decision-queue` 或 `thala doctor` 查看每張 claim 的 repo 和個別診斷。離線備援仍可用 `thala admin check-config` 與 `thala-ctl seed-repo <url|bundle> --repo <repo_id>`。容器維持原有單 repo 設定。

Linux 同 UID 受管直接部署若無法連線到 monitor，`thala status` 和 `thala doctor` 仍會讀取唯讀快照，並在標準錯誤輸出提示離線讀取。CLI 沿用 `repo list` 的程序檢查，核對 daemon 的 PID、啟動時間與檔案鎖。自動檢查服務狀態請用 `thala doctor --strict`，離線時會以 3 退出。未受管的 Local 若從未收到 daemon 回報，仍可單獨用 CLI 查閱資料庫。

Linux 同 UID 直接部署用 `thala-ctl sync-target --repo alpha [來源]` 快轉上游同名分支，省略來源時使用既有的 `origin`。同步只暫停指定 repo 的派工和合併。抓取前會檢查物件庫，若權限不符就列出異常總數與前 20 項的路徑及建議權限，不推進分支。同步後再次驗證物件與權限，通過即恢復。來源、重試及未結案 claim 的影響見[日常同步上游](docs/m7-multi-repo-upgrade.md#sync-target)。

在 Linux 同 UID 直接部署中，可為每個 repo 準備[送件授權範本](docs/m7-repo-template.md)。用 `thala-ctl exec submit --from-template --file request.json --dry-run` 核對目標分支、授權、gate 和 budget。一般完整送件仍用 `submit --file`。

### 容器部署（M4）

M4 以單一 Docker 容器部署（`tini` → `thala-init` → `thala-daemon` → `thala-core`），host 端統一透過 `scripts/container/thala-ctl` 操作（見 `docs/m4-spec.md` §1.6、§3.5 與 `docs/m4-exit-report.md`）。

#### 需求與環境變數
- Linux／WSL2 主機與 Docker Engine（容器不掛載 `docker.sock`、不開 `--privileged`，以 `--cap-drop=ALL` 加上六項最小 capability 執行）。
- `THALA_HOST_ROOT`：host 端工作根目錄（底下放置 `creds/`、`skills/`、`config/daemon.json`、`bin/thala-installer`、`installer/`；不得位於 WSL2 9p／drvfs 掛載點）。
- `THALA_IMAGE`：容器 image tag（建置預設 target 為 `prod`）。

#### `thala-ctl` 子命令與退出碼

`thala-ctl` 所有子命令的 stdout **第一行皆為唯一結論**（以 `OK`、`REFUSED` 或 `FAILED` 開頭），內層子命令輸出與診斷一律以兩格縮排附在後面。

| 退出碼 | 首行結論字首 | 語意 |
|---|---|---|
| `0` | `OK` | 操作完成 |
| `2` | `FAILED` | 用法或參數錯誤、缺少必要環境變數；`replace` 遇 installer 退出 2 時回報「installer 用法或 build flavor 不符」 |
| `3` | `REFUSED` | 安全檢查或前置條件拒絕（如磁碟低於門檻、工作樹不乾淨、`build` 發現 image source 或 installer flavor／source 不符、Drain 未關閉之 degraded health、release 不相容、備份還原未帶 `--accept-loss`） |
| `4` | `FAILED` | Docker 或容器內命令執行失敗（含升級後 `doctor --strict` 發現 error） |
| `5` | `FAILED` | 等待逾時（如 `pause --wait` 逾時仍保留請求、`drain --wait` 逾時、等待容器 healthy 逾時） |

唯讀監看可從 host 執行 `thala-ctl exec decision-queue` 與 `thala-ctl exec next-step --claim <CLAIM>`。兩者預設輸出 JSON，分別使用 monitor 的 `decision_queue` 和 `next_step_with_pauses`。不存在的 claim 回傳錯誤及非零退出碼。decision queue 是 `[claim, question]` 配對陣列；next-step 包含 `claim`、`facts_seq`、`rendered`（`actions`、`action_attempts`，有資料時含 `selection_traces`）、`questions`、`progress`、`closed`、`derived_unix`。有暫停或恢復請求時另列 `repo`、`pauses` 和 `view_stale`，首次推導前只列 claim 與這三個欄位。這些命令也可直接以 `thala decision-queue` 和 `thala next-step --claim <CLAIM>` 執行。

`satisfy_until_done` 的 claim 以 `done` 結案後，`next-step` 的 `progress.criteria` 會保留結案時全部通過的結果，即使目標分支繼續前進也一樣。取消或退回時保留原本的驗收進度。

| `thala-ctl` 子命令 | 用法與說明 |
|---|---|
| `build` | `thala-ctl build [--tag <T>]`：檢查乾淨工作樹與 vendor sha256、建置 image，並抽出同版本 `$THALA_HOST_ROOT/bin/thala-installer`。 |
| `preflight` | `thala-ctl preflight`：探測容器內 docker API 不可達、`/proc` 無 `hidepid`、`CapEff` 為六項最小集且無 docker socket。 |
| `up` | `thala-ctl up --fresh｜--resume-fresh [--intake-closed] [--installer-run <ID>] [--expect-volume-key <KEY>]`：檢查 9p／disk-guard／preflight 後啟動長駐容器並等待 healthy。 |
| `down` | `thala-ctl down [--crash]`：先開 `Drain` gate（origin＝`down`），確認 active job 歸零（或 `--crash` 強制）後 `docker stop`。 |
| `restart` | `thala-ctl restart [--crash]`：執行 `down`（`--crash` 傳給 `down`）後再以 `--resume-fresh` 啟動。 |
| `reload` | `thala-ctl reload`：先於容器內執行 `thala admin check-config`，通過後對容器送 `SIGHUP` 重載設定（不中斷執行中 job）。 |
| `init-reset` | `thala-ctl init-reset`：直接對容器送 `SIGHUP` 重置 `thala-init` 的 `restarts_exhausted` 狀態。 |
| `pause` | `thala-ctl pause (--claim ID ｜ --repo ID) --reason TEXT [--wait [--timeout SECS]]` 排入暫停，指定 `--wait` 會等到已暫停。 |
| `resume` | `thala-ctl resume (--claim ID ｜ --repo ID) [--expect-seq N]` 排入指定範圍的恢復請求。 |
| `exec` | `thala-ctl exec <thala 參數...>`：以 `thala-core` UID 在容器內執行 `thala` CLI（另支援 `status --runtime`、`admin claims`、`submit --smoke --claim-id <ID>`）。容器的 `exec --help` 另列出 `thala-ctl pause` 和 `thala-ctl resume` 捷徑。 |
| `exec-root` | `thala-ctl exec-root <thala 參數...>`：以 root 執行白名單管理命令，僅放行 `admin init-layout --repair` 與 `volume adopt ...`，其餘 REFUSED（退出碼 3）。 |
| `health` | `thala-ctl health`：結合 `docker inspect` 與容器內 `thala health`（額外參數如 `--quiet` 轉交給 `thala health`）；容器內退出碼 0 且 inspect 為 healthy 回 `OK`，1 或 inspect unhealthy 回 `FAILED`/4，2 回 `REFUSED`/3。 |
| `logs` | `thala-ctl logs [--since <DURATION>]`：擷取容器日誌。 |
| `sync-creds` | `thala-ctl sync-creds [--harness <codex\|claude\|pi\|agy\|forge>] [--remove <H>]`：在穩定父目錄下以同目錄暫存檔＋`mv -fT` 原子同步或移除憑證。 |
| `sync-skills` | `thala-ctl sync-skills [--src <DIR>]`：同步 skills 至 `gen-<n>`（entry 層只解一層參照、寫 `.complete`），以 `mv -T` 原子切換 `current` 相對連結並保留最近 3 代。 |
| `seed-repo` | `thala-ctl seed-repo <url\|bundle> [--if-same]`：以一次性容器在 `/git` volume 內 clone 受管 repo 並設定 Core UID 擁有權與唯讀 objects。 |
| `volume-key` | `thala-ctl volume-key`：讀取 `/git/volume-set.json` 的 `VolumeSetKey` 與 `state`。 |
| `disk-guard` | `thala-ctl disk-guard`：檢查 host 磁碟可用量，低於門檻時開啟 `HostDiskLow` gate 並拒絕操作；恢復至門檻加滯後值時自動解除該 gate。 |
| `doctor` | `thala-ctl doctor`：先跑 `disk-guard`，再合併容器內 `thala doctor`、`docker system df` 與 host 各監看路徑可用量。 |
| `upgrade-image` | `thala-ctl upgrade-image <tag> [--force]`：預檢新 image → `drain --wait` → 備份 DB → 替換容器 → 內建 release 採用 → `doctor --strict` → `drain --reopen`。 |
| `rollback-image` | `thala-ctl rollback-image <old-tag> [--accept-loss] [--force]`：drain → 手動還原升級前備份 → 替換回舊 image → `doctor --strict` → `drain --reopen`（失敗時保留或自動恢復原容器）。 |
| `restore-backup` | `thala-ctl restore-backup <備份檔名> [--accept-loss]`：備份檔名須為 `/state/backups` 下的 `.sqlite` 檔；確認容器已停止後，以一次性容器執行 `thala volume restore-backup`。 |
| `replace` | `thala-ctl replace [run\|resume --recover\|abort\|status] --legacy fixture --legacy-root <DIR> [--dry-run]`：包裝 host 端 `thala-installer` 執行 C9 十七步取代流程。 |

#### 操作者旅程 Runbook（J1～J12）
逐步命令、成功訊號、失敗回復與實跑紀錄見 `docs/runbook/`：
- [J1 建置 image](docs/runbook/j1.md)、[J2 首次啟動](docs/runbook/j2.md)、[J3 憑證](docs/runbook/j3.md)、[J4 skills](docs/runbook/j4.md)
- [J5 日常](docs/runbook/j5.md)、[J6 監看](docs/runbook/j6.md)、[J7 doctor 與磁碟](docs/runbook/j7.md)、[J8 image 升級](docs/runbook/j8.md)
- [J9 Core hot release](docs/runbook/j9.md)、[J10 設定變更](docs/runbook/j10.md)、[J11 C9 取代](docs/runbook/j11.md)、[J12 故障排除](docs/runbook/j12.md)

### thala 子命令

全域選項為 `--config <PATH>`（或 `THALA_CONFIG`，`--config` 優先）。`--json`（預設）與 `--text` 是各子命令各自的選項，不是全域選項。各子命令的 `--help` 顯示完整說明。下表依 `crates/thala-daemon/src/cli.rs` 與 `crates/thala-daemon/src/cli_m4/` 的 clap 定義核對（R-16 CLI help 同步）。

| 子命令 | 說明 | 主要參數與子命令 |
|---|---|---|
| `submit` | 提交 claim 或修訂 spec／授權 | `--file <PATH>`（SubmitRecord JSON）、`--revise-spec <CLAIM>`、`--revise-authorization <CLAIM>`、`--smoke`、`--claim-id <CLAIM_ID>`（`--claim-id` 需搭配 `--smoke`） |
| `status` | 讀取 status | `--claim <CLAIM>`、`--runtime`（輸出 runtime instance、Core 身分、gates、release 等執行期狀態；與 `--claim` 互斥） |
| `inspect` | 讀取 job 的用量與派工選模紀錄 | `--claim <CLAIM>`（必填）、位置參數 `<JOB@ATTEMPT>`（必填） |
| `decide` | 回答目前開放的問題 | `--claim <CLAIM>`、`--question <INDEX>`、`--answer <PATH>`（AnswerRecord JSON）；三者皆必填 |
| `pause` | 排入暫停，進行中的步驟照常完成 | `--claim ID` 或 `--repo ID` 擇一，`--reason TEXT` 必填，可加 `--wait [--timeout SECS]` |
| `resume` | 排入恢復，保留其他範圍的暫停 | `--claim ID` 或 `--repo ID` 擇一，可加 `--expect-seq N` 核對原暫停序號 |
| `cancel` | 結案並要求 daemon 取消執行中的 job | `<CLAIM>`（必填）、`--reason <TEXT>`（必填） |
| `doctor` | 檢查持久狀態與本機資源 | `--confirm-absent <JOB@ATTEMPT>`（只重查程序樹，不寫入資料）、`--reason <TEXT>`、`--strict`（任一項目為 error 時以退出碼 3 拒絕；不可搭配 `--confirm-absent`） |
| `refresh` | 立即更新 agent 或 skill 清單 | `--agents`（更新 agent 觀測）、`--skills`（更新 skill 清單）、`--forge`（建立 GitHub forge 手動刷新請求） |
| `drain` | 派工排空閘門管理 | `thala drain [--reason <upgrade\|release\|operator\|host-disk\|down>] [--wait [--timeout <SECS>]]`、`thala drain --reopen [--reason <REASON>]`、`thala drain status` |
| `intake` | 開放新 claim 收件（關閉 `IntakeClosed` gate） | `thala intake open` |
| `release` | release 安裝、相容判定與採用管理 | `release install --from <PATH> [--expect-source-tree <HEX>]`、`release promote <RELEASE_ID> --approve-sha256 <HEX>`（必填）、`release rollback`、`release adopt-image`、`release status`（唯讀） |
| `budget` | API 預算建立與升版 | `budget api create --profile <PROFILE> --limit <KILO_TOKENS>` |
| `retention` | 保留期預覽與清理狀態 | `thala retention`（唯讀預覽下一輪可清理項目） |
| `forge` | 顯示 forge 的本機持久狀態（不觸發外部 refresh） | `thala forge`（無參數） |
| `health` | 容器 HEALTHCHECK 與 host 健康檢查入口 | `thala health [--quiet]`（`--quiet` 供 docker HEALTHCHECK 使用；退出碼 0 healthy、1 unhealthy、2 degraded） |
| `admin` | 設定檔檢查與 root 布局修復 | `admin check-config`、`admin init-layout --repair`、`admin claims` |
| `volume` | volume 認領與停機備份還原 | `volume adopt --discard <VOLUME>`（必填，值限 `state`、`git`、`claim`、`releases`；僅適用 container deployment）、`volume restore-backup <BACKUP> [--accept-loss]`（`<BACKUP>` 為位置參數） |
| `restore` | 僅為導引：一律回錯誤「請使用 thala volume restore-backup」（退出碼 2），不執行還原 | 參數 `<BACKUP> [--accept-loss]` 被接受但不使用；實際還原請用 `volume restore-backup` |
| `setup` | 尚未實作的 stub，執行回「尚未實作」（退出碼 2） | 無 |

`setup`、`drain`、`intake`、`budget`、`retention`、`forge`、`volume`、`restore` 在 clap 定義中標為 `hide = true`，不出現在 `thala --help` 的子命令列表，但仍可直接呼叫（`setup` 除外，仍是 stub）。`thala` 退出碼：2 為輸入錯誤、3 為拒絕、4 為資料庫或本機讀寫失敗、5 為 `drain --wait` 逾時；`health` 另用 1（unhealthy）與 2（degraded）。事件串流不是 CLI 子命令，屬 monitor 協定查詢（`MonitorQuery::Events`）。

builder 在修復時若遇到 spec 衝突（`spec_conflict`）或無法靠檔案變更滿足的 finding（`not_fixable_by_file_changes`），可按修復提示回報 `blocker`。回報須指向這次輸入中待修復的 evidence、finding 並附上理由，不能同時交付檔案變更。若無法確認原檔案未變，或工作樹有新增的未追蹤或忽略檔案，Core 會拒絕回報。只改 commit 訊息不會形成新 candidate。有效回報不計入重試。Core 會清理理由中的敏感資訊，再保留最多 2,000 位元組。`status` 會列出要主 agent 決定的問題。

用 `decide` 回答時，`{"disposition":{"disposition":"repair"}}` 會要求繼續修復，`{"disposition":{"disposition":{"dismissed":{"reason":"已確認不需修改"}}}}` 會略過該 finding。全部確認略過後仍須重新審查或重跑原 gate 才能驗收。只有摘要而沒有結構化回報的無變更 job 依原規則處理。

`retry_limit` 限制同一 stage 的重試計數。計數達上限就停止派工，設為 0 時連首次也不派。
已預留但尚未啟動就被取代的 job 會占用 attempt 編號，不扣重試次數。例如 `retry_limit=1` 時，未啟動的 gate 第 1 次被取代後仍能派第 2 次。
[Core 回歸測試](crates/thala-daemon/tests/m7_git_retry/core_loop_tests.rs) 同時核對 attempt 編號和重試計數。

重試與對抗審查達上限時，依 `thala status --text` 顯示的最低值調高對應上限。修好登入等環境問題後，可只提高授權版本再派一次。隔離事故須先裁決。詳見[受阻原因與處理方式](docs/m7-blocked-resume.md)。

Core 啟動 job 時產生的 baseline.json 讀取上限為 256 MiB，其他 runtime 輸入的上限不變。
若無法讀取或驗證 baseline，或無法量測 worktree，導致缺少預期的 `BuildId`，結果只保留在歷史中，不扣重試次數。
同一 stage 第一次量測失敗時，Core 自動重派，建立新的 worktree 和 baseline。量測成功就重新計數，連續失敗兩次才停派。
用 `thala status` 查看受阻原因，並依 `thala doctor` 顯示的 claim 和 job 檢查該次的 `stderr.log`。
排除原因後，owner 可用 `thala submit --revise-authorization` 提交新版授權，讓 Core 再派工。連續失敗次數只計本版授權生效後的結果，無須提高 `retry_limit`。

### 測試

```bash
cargo test --workspace
cargo test -p thala-daemon --features test-support
cargo test -p thala-domain --test naming_lint
```

- `--features test-support` 會編譯 `thala-fake-harness` 並啟用測試注入點。
- root 模式測試標為 `#[ignore]`，由 CI 的 root 步驟或編排者本機以 root 與池帳號 UID 執行；一般使用者的本機執行不會跑到這些測試。
- 測試一律使用暫存目錄與空的 global git config，不讀寫使用者的設定或真實 `$HOME` 狀態。
- `THALA_FAKE_*`、`THALA_TEST_*` 與 `THALA_CRASH_POINT` 是測試注入用變數，正式環境不得設定。真流程 fixture 必須在 scenario 設定 `exec_count_dir`（該 key 已於 WP12b 合併），不依賴 fake harness 的全域 `THALA_FAKE_EXEC_COUNT` 退路；後者在多 job 共計時會誤判重跑。

### 已知限制

- M4 已完成 Linux 容器實機出關驗證（見 `docs/m4-exit-report.md`）：
  - **W-1 Windows 真 harness 未實跑**：Windows 主機上的真實 codex／claude 實跑本輪未執行，列為 **M6 前置條件**（Windows 交叉編譯與 CI 測試維持全綠）。
  - **J11 smoke 需真實憑證**：C9 installer 第 15 步內建 smoke claim 需要可派工的 harness 與憑證；在無憑證的 prod 實跑中會於 1800 秒單調時鐘截止後停在 `SmokeFailed`（`IntakeClosed` 保持開啟）。
  - **X7 只支援 Anthropic 官方端點**：pi fallback 在 M4 只支援 Anthropic 官方 API（`api.anthropic.com`），不傳遞自訂 `base_url`，Azure／LiteLLM 等非官方端點屬 M5。
  - **容器 codex 使用 `danger-full-access`**：容器以 `--cap-drop=ALL`、`no-new-privileges` 執行，非特權 user namespace 不可用，容器部署下 codex 使用 `--sandbox danger-full-access`（隔離依賴容器、每 job 租約 UID、唯讀 `/skills`、隔離 worktree 與 `0700` job HOME；local 部署仍為 `workspace-write`）。
- store 寫入遇 busy 採無進度期限：連續 120 秒無任何提交才回 BUSY，總上限 600 秒（規格 §5.4）（WP10 已合併，實作即此行為）。
- `runtime_root` 由 `runtime.lock` 限定單一 daemon。
- root 執行但 git 布局不合格時退回同 UID 模式，doctor 寫 `UidSeparationUnavailable`，但未指出具體原因。
- worktree add 與 candidate ref 解析的三次上限為 process 全域計數，daemon 重啟才重置。

## Version

`VERSION` 是本 repo 版本的唯一來源；release tag 為 `vX.Y.Z`。版本語意依 `.project-policy.yml` 的 `policy_profile: flat`。
