# M6 WP-A0：直接部署設計草案 r4

> 本文件是 M6 規格（`docs/m6-spec.md`）§3.2 要求的「設計先行」定稿，經對抗審查通過並已併入 owner 2026-12-05 的裁決（見文末）。審查紀錄在編排目錄。文中以 `~` 表示操作者家目錄，`<編排目錄>` 表示主 agent 的編排目錄，`../paulsha-cortex/` 表示與本 repo 同層的 cortex repo。

## 0. r4 修訂（owner 2026-12-16）

### 0.1 前提與裁決

本節與後文衝突時以本節為準。Q25：交接在 gb10；Q30：正式直接部署採非 root 同 UID，consumer 可讀 DB 為接受的差異。UID 隔離保留為可選模式，完整重驗移 M7（Q32）。Q31：以 owner 帳號（uid 1000）執行，設定 `docker_api_reachable_ack=true`；owner 明確接受 job 可經 Docker 取得主機 root 等效權限，doctor 標為 owner 已接受、`doctor --strict` 通過，unit 加 `NoNewPrivileges`，專屬帳號加固留 M7。Q33：A-INT 在 gb10 主機以獨立 instance、獨立 user unit 與真實 harness 彩排；Q34：a3dockerct 移 M7。Q23 更正：退回以升級前自動備份還原，放棄換版後資料，整套重裝為最後手段。Q13：正式記憶體上限 36g，`--memory-swap` 同值，不另給 swap；pids 上限 4096。Q12 的 `job_task_limit=400` 只作用於租約 UID，同 UID 無作用。

### 0.2 gb10 主機限制

12-16 唯讀查證：`kernel.apparmor_restrict_unprivileged_userns=1`，user unit 不能使用需要 mount namespace 的 `ProtectSystem`、`PrivateTmp`、`TemporaryFileSystem`、`LogNamespace`；`CapabilityBoundingSet` 在非 root 下無意義。可用 `RuntimeDirectory`（`/run/user/<uid>`，tmpfs、0700）、`MemoryMax`、`TasksMax` 與 `NoNewPrivileges`；`user@1000` 已委派 cpu、memory、pids，`Linger=yes` 使 unit 開機自動起。主機沒有 tini，須隨 runtime 帶入；主機與 image 均為 Ubuntu 24.04，glibc 相容。主機沒有 `/etc/codex`、`/etc/claude-code`，非 root 無法安裝系統層 harness 政策檔，改用逐 job 使用者層設定（a3harnesscfg）；job 可覆寫，為接受的差異。`NoNewPrivileges` 阻擋 job 透過 setuid（sudo、su）提權，但擋不住 `systemd-run --user` 等 IPC 途徑。

### 0.3 同 UID 正式布局

instance 預設 `default`，主控可調。

| 名稱 | 位置與內容 |
|---|---|
| P 程式 | `~/.local/share/thala/<instance>/runtimes/<build-id>/`，含 `thala/`、`harness/`、`node/`、`rust/`、`bin/tini`；`current` 為符號連結。 |
| C 設定 | `~/.config/thala/<instance>/`：`daemon.json`（0600）；D1-8 寫入 `deployment.json`（instance、S、R、P、mode=`same-uid`，A4 不依賴）；build-id 與 image digest 以 `P/current/export.json` 為準。`ctl.env`（0600）由 `scripts/direct/ctl-env.py` 寫入，鍵為 `THALA_DEPLOYMENT`、`THALA_HOST_ROOT`、`THALA_DIRECT_CONFIG`、`THALA_DIRECT_UNIT`、`THALA_DIRECT_RUN_DIR`、`THALA_DIRECT_RUNTIMES`。 |
| S 資料 | `~/.local/share/thala/<instance>/data/`（0700）。 |
| R 暫存 | `/run/user/<uid>/thala-<instance>`，user unit 的 `RuntimeDirectory`，tmpfs、0700。 |
| installer state | `~/.local/state/thala-installer/<instance>/`，保存交接 journal 與 kernel lock；位置固定，在刪除清單與正式 DB 之外。 |

產生器使用 `--same-uid-root S --same-uid-run R --managed-release --program-prefix P/current`；gate 逾時 7200、`judgment_providers` 為空。關閉 `egress_sampling` 與 ack 旗標屬 sameuidgen 卡。工具清單另含 `cargo-fmt`、`cargo-clippy`、`rustdoc`、`rustfmt`、`clippy-driver`，供 gate、doc test 與 job 直接執行。

### 0.4 user unit

unit 路徑為 `~/.config/systemd/user/thala-<instance>.service`。

| 項目 | 設定 |
|---|---|
| 啟動 | `ExecStart=P/current/bin/tini -s -- P/current/thala/bin/thala-init`；Environment 含 `THALA_CONFIG=C/daemon.json`、`THALA_RUN_DIR=%t/thala-<instance>`、`THALA_DAEMON_BIN=P/current/thala/bin/thala-daemon`、`PATH`、`LANG`；thala-init 已支援兩個 THALA 執行路徑變數。 |
| 暫存與監管 | `RuntimeDirectory=thala-<instance>`、`RuntimeDirectoryMode=0700`、`RuntimeDirectoryPreserve=no`；`KillMode=control-group`、`Restart=on-failure`、`TimeoutStopSec` 大於 thala-init 的 daemon 停止上限 50 秒。 |
| 上限與權限 | `MemoryMax=36G`、`MemorySwapMax=0`、`TasksMax=4096`、`NoNewPrivileges=yes`。另設 `UMask=0022`。 |
| 日誌 | `StandardOutput=journal`、`StandardError=journal`、`LogRateLimitIntervalSec=0`、`LogRateLimitBurst=0`；user unit 是否生效須實測。外層輸出進 user journal，以 `journalctl --user -u thala-<instance>` 讀取；不建需 root 的 journald namespace，user unit 也不支援 `LogNamespace`。容器 50 MiB×5 對照不適用。 |
| 啟用 | `WantedBy=default.target`。 |
| 禁用選項 | 不使用 `ProtectSystem`、`PrivateTmp`、`TemporaryFileSystem`、`LogNamespace` 或非 root 無意義的 `CapabilityBoundingSet`。 |

A3-10 驗收：① daemon 重啟保留 instance 與 job；② `systemctl --user stop`、`restart` 清空 cgroup，換 instance 並清除舊 run 內容；③ init 及子程序輸出出現在 user journal，容量門檻內突發訊息沒有缺漏（實測不成立時記為接受的差異）。測試在拋棄式 systemd 容器內建立非 root 使用者並開 linger（Q20），或在 gb10 以獨立 instance 實跑，不碰正式 user unit。

### 0.5 操作入口對照

| 入口 | 同 UID 行為 |
|---|---|
| build | 共用，產生 image，亦為 runtime 匯出來源。 |
| preflight | 主機前置檢查：linger、user@ 的 memory 與 pids controller、R 為 tmpfs 且 0700、git／python3／gcc、依裁決檢查 Docker API、S 可用空間。 |
| up --fresh | 僅 S/state 不存在時首次安裝：匯出 runtime、建立 S 布局、安裝啟用 unit 並 `systemctl --user start`；`daemon.json` 由 runbook 或 D1-8 預先以產生器產生，up 不產生設定。 |
| up／down／restart | up 執行 start 並等健康；down 先 `drain --wait` 再 stop，`--crash` 先 `systemctl --user kill -s KILL` 再 stop；忙碌或逾時不強停。restart 依序 drain、stop、start。 |
| reload／init-reset | `systemctl --user kill -s HUP --kill-whom=main`，由 tini 轉給 thala-init。 |
| exec | 同 UID 直接執行 `P/current/thala/bin/thala`，帶 `THALA_CONFIG`、`THALA_RUN_DIR`；exec-root、advance-target、m5 回不適用。 |
| health／doctor／logs | health 直接執行並帶 `THALA_RUN_DIR=R`（Local storage fault 輸出屬 A4-3b）；doctor 直接執行，分類隔離模式及 owner 已接受項目；logs 使用 `journalctl --user -u` 加應用程式日誌檔。 |
| sync-creds／sync-skills | 從操作者 HOME 依列名原子替換至 `S/credential-source`，0600，排除 jev/key；skills 使用 `S/skills` 世代目錄與原子切換。 |
| seed-repo | 同 UID 在 `S/git/repo` 建立非 bare 布局並設 `gc.auto=0`；同 UID 的 daemon `layout::ensure_missing` 不建 repo。 |
| volume-key／disk-guard／restore-backup | 分別讀 `S/state/volume-set.json`、取樣 S 所在檔案系統、服務停止時直接執行還原。 |
| 升降級／replace | `upgrade-image`、`rollback-image` 改為 `upgrade-runtime`、`rollback-runtime`；replace 為 D 線專用 installer。 |

### 0.6 同 UID 的升級與退回

`upgrade-runtime`：

1. 從新 image 匯出到 `P/<新 build-id>`，不覆寫現役，核對 digest、build-info 的 schema 契約與 harness 版本表；直接部署只接受 prod flavor image，容器 `upgrade-image` 另接受 ci-release。
2. `drain --reason upgrade --wait` 並記錄 gate 歸屬（#44）。以現役 Core 備份到 `S/state/backups/runtime-upgrade-<ts>.sqlite`，將 previous、new、backup 寫入 `C/runtime-upgrade.json`，避免還原 DB 時覆蓋。
3. `systemctl --user stop` 並確認 cgroup 清空，切換 `P/current`；升級不重產 daemon.json 與 unit，需變更時依 runbook 手動處理。
4. start，由 daemon 依新 builtin release 判定相容性並 migration；執行 doctor、health，只解除本次建立的 drain（#44），非 M5 部署不被 M5 檢查擋住（#70）。

`rollback-runtime`：stop，以舊 runtime 的 `thala volume restore-backup <備份> --accept-loss` 還原，將 `P/current` 指回舊版，start、doctor；放棄換版後寫入的資料。腳本不直接改 `S/releases/current`：舊 daemon 啟動時以 image-builtin promotion 改回，腳本啟動後驗證（a5rt-c；daemon 測試在 prombackoff107）。備份損壞時最後手段為整套重裝，先以 git bundle 匯出受管 repo。

### 0.7 對 claim 的影響

A3-10 拆為 a3direct-export（runtime 匯出，含 tini）與 a3direct-unit（user unit 與安裝腳本）；A3-11 由 a3sameuid-sec 驗收同 UID 適用項，root 部分移 M7；A3-12 之二為 doctoraccept-a（ack 標為 owner 已接受）。新增 doctoraccept-b（同 UID 隔離模式的 owner 已接受項目）、localvendor（受管 Local 的 Cargo vendor）、sameuidgen（產生器同 UID 預設）。a3uidexcl-b3x、a3dockerct、A2-4、A3-1 剩餘、root 啟動器、system unit、UID 矩陣與 UID 彩排移 M7。A4 約 5～6 張，不處理 root、exec-root 與 system unit；A-INT 只彩排一種直接模式（同 UID，加容器部署）。

## 1. 設計範圍與查證基準

本設計涵蓋 M6 規格 §3.2 的八項交付內容。

Docker 與直接部署都要支援。預設使用直接部署。正式環境採非 root 同 UID（owner 2026-12-16）；UID 隔離為可選模式，完整重驗在 M7。依據為 `docs/m6-spec.md:247–270、649`。

本版只修訂第 2 輪審查的 A1、A7、A8 及其驗收對照。A2～A6 沿用 r2 已獲第二輪審查確認的處置。文中的「新增」「改為」「必須」均描述待實作行為。

A1 依本次主 agent 指示，將限制的強制程度交 owner 裁決。數字維持 8，不再將範圍問題列為待查的工程缺項。

| 項目 | 命令與結果 |
|---|---|
| 工作分支 | `git branch --show-current` → `feature/m6-dogfood-3`。 |
| 程式版本 | `git rev-parse HEAD` → `6e459bab4b75ca852c86a02787e3d059e59a9047`。 |
| 規格版本 | `docs/m6-spec.md:1–5` → r16、2026-12-05 定稿。 |
| 工作目錄 | 查證前後的 `git status --short` 均無輸出。 |
| 本輪查證範圍 | 唯讀核對 wrapper、gate、程序啟動、health、儲存故障閂、Docker 啟動腳本及本機 systemd 手冊。 |
| 未執行項目 | 未修改檔案，未執行測試、建置、部署、服務操作或網路命令。 |

以下簡寫只用於檔案對照：

- `D/`：`crates/thala-daemon/src/`。
- `T/`：`crates/thala-daemon/tests/`。
- `CTL/`：`scripts/container/thala-ctl.d/`。
- 新列的測試名稱代表待實作的驗收契約。

本次沒有重現 DNS 延遲、長時間刷新逾期或升級後恢復派工的事故。這些問題的納入依據是已定稿規格；本版不宣稱已確認其執行期根因。

## 2. 現況與沿用邊界

| 已查證現況 | 依據 | 設計處置 |
|---|---|---|
| `DeploymentKind` 只有 `Local`、`Container`，預設為 `Local`。 | `D/config.rs:75–82` | 保留型別與序列化值。 |
| 現有 UID 隔離判斷要求 root、Core UID、persona UID 與合格的 Git 布局。 | `D/bin/thala-daemon.rs:1411–1445` | 擴充啟動檢查，沿用既有隔離模式。 |
| 條件不足時，現有程式依設定選擇同 UID 或觀察模式。 | `D/bin/thala-daemon.rs:1420–1424` | 安裝器提供完整同 UID 設定，保留 claim 授權檢查。 |
| UID 租約與憑證授予目前受容器部署分支限制。 | `D/uid_lease.rs:48–50、139–160`；`D/cred_grant.rs:18–25、83–85、175–177` | 改由實際隔離模式決定。 |
| wrapper 與 CargoTest gate 已有共用 Cargo 環境入口。 | `D/wrapper.rs:911–925`；`D/gate_runner.rs:517–533` | 擴為兩種部署共用；併行上限兩種部署都套用，incremental 與 debug 關閉只套用 UID 隔離，依 §5.4 裁決驗收。 |
| 已有設定產生器與逐 job harness 設定物化。 | `docker/generate-default-config.py:223–243、350–401`；`D/harness_config.rs:116–140` | 擴充既有入口，不新增平行設定系統。 |
| 操作入口以 Docker 為前提。 | `scripts/container/thala-ctl:20–24、38–95` | 保留單一入口，抽出部署相關操作。 |

新增機制限於既定需求所必需的部分。

| 機制 | 不加的具體代價 |
|---|---|
| 啟動時解析並固定隔離模式 | daemon、Core 與 wrapper 可能對同一 job 採用不同隔離判斷。 |
| root 保護的部署安裝紀錄 | 無法將主機 UID 範圍及回收範圍對回指定部署。 |
| 直接部署的 systemd 單元 | 必須另寫監管、整體停止及資源限制流程。 |
| 共用 runtime 安裝內容 | 兩種部署可能實際安裝不同 binary 或 wrapper。 |
| 主機 Docker API 阻擋措施 | job 可能接觸主機 loopback 或 Unix socket 上的 Docker API。 |
| 逐 job CPU cgroup，僅選 §5.4(b) 時新增 | 環境與參數無法限制刻意覆寫後的 CPU 用量。 |

安裝紀錄只保存部署識別、路徑、UID 配置與安裝版本。SQLite 繼續保存 claim、job、租約與 promotion 的狀態權威。

## 3. 特權模型與安裝布局

### 3.1 部署種類與隔離模式

`DeploymentKind` 決定安裝、監管與操作方式。

既有 `JobIsolation` 決定 job 的執行身分。啟動流程完成檢查後，固定本次 runtime 的隔離模式，再交給 Core 與 wrapper。

| 部署與模式 | 執行方式 | 邊界 |
|---|---|---|
| `Local`＋UID 隔離 | root daemon、專屬 Core UID、逐 job 租約 UID。 | 啟用租約、逐 attempt object、憑證授予撤銷與 candidate-test 隔離。 |
| `Local`＋同 UID | daemon、Core 與 job 使用同一個非 root UID。 | 使用獨立布局，不執行 UID 全域掃除。 |
| `Container`＋UID 隔離 | 沿用 root daemon 與租約池。 | 條件不足時拒絕啟動，不退為同 UID。 |

正式直接部署以產生器 `--managed-release` 輸出 `managed_release: true`，種入 builtin 並讓 Core 從 release 執行；開發與測試用的 Local 不設。

root 啟動器移 M7；其設計為發現 UID 隔離條件不足時，先選定碰撞範圍外的非 root 執行帳號，再以完整的同 UID 設定啟動 runtime。不得讓同 UID job 繼承 root。

正式路徑以目前的非 root UID 安裝與啟動。安裝器必須先驗證其設定、資料與 run 目錄可用。

同 UID 模式保留兩層控制：

- 部署設定允許 `same_uid_execution_enabled`。
- claim 授權允許 `same_uid_opt_in`。

既有拒絕行為的測試入口為 `T/uid_daemon.rs:930–946、1363–1385`。安裝器不得替 claim 補授權。

### 3.2 UID 隔離條件不足的判定

啟動流程依序執行：

1. 確認平台支援 Linux UID 隔離。
2. 確認 root 身分與必要能力。
3. 驗證服務 UID、GID 與租約池互不重疊。
4. 驗證 UID 範圍的專屬性。
5. 驗證狀態、repo、release 與憑證布局。
6. 驗證 job 降權後清除輔助群組，且沒有有效能力。
7. 固定隔離模式，發布 doctor 結果。

下列情況屬於條件不足：

- 缺少 root 或必要能力。
- 缺少服務帳號或租約池。
- UID 範圍遭外部帳號、部署、程序或檔案佔用。
- 專屬性盤點不完整。
- 布局無法滿足 UID 隔離契約。

直接部署在這些情況下不用該 UID 範圍，改採 §3.4 的同 UID 布局。

下列問題保留原有阻擋，不以退路消除：

- DB、release 或部署紀錄遭替換。
- promotion identity 不符。
- 必要證據缺漏或互相矛盾。
- 舊 runtime 尚未確認退出。

切換隔離模式前，必須停止派工、排空並停止舊 runtime。不得自動修改既有 UID 資料的擁有者，或將其交給同 UID runtime 接管。

### 3.3 UID 隔離模式的布局

`<instance>` 的正式預設值為 `default`。

| 內容 | 建議位置 | 擁有者與權限 |
|---|---|---|
| 版本化 runtime | `/opt/thala/<instance>/runtimes/<id>/` | root 擁有，job 可讀與執行、不可寫。 |
| runtime 指標 | `/opt/thala/<instance>/current` | root 管理，只隨整體 runtime 升級切換。 |
| daemon 設定 | `/etc/thala/<instance>/daemon.json` | root 擁有，按實際讀取者給讀權限。 |
| 安裝紀錄 | `/etc/thala/<instance>/deployment.json` | root 擁有，保存部署與 UID 配置。 |
| 正式狀態 | `/var/lib/thala/<instance>/state/` | Core 擁有，目錄 0700、DB 0600。 |
| 受管 repo | `/var/lib/thala/<instance>/git/repo/` | 沿用非 bare 布局，共用 objects 只有 Core 可寫。 |
| job 工作區 | `/var/lib/thala/<instance>/claim/` | 沿用逐 attempt HOME、worktree 與 object 目錄。 |
| Core release | `/var/lib/thala/<instance>/releases/` | root 管理，目錄與 binary 0555、manifest 0444。 |
| 憑證來源 | `/etc/thala/<instance>/credential-source/` | root 0700，只匯入列名來源。 |
| 憑證快取 | `/run/thala-<instance>/cred/` | root 0700，位於已驗證的 tmpfs。 |
| skill 世代 | `/var/lib/thala/<instance>/skills/` | 同步者管理，job 只讀。 |
| 監管資料 | `/run/thala-<instance>/` | root 管理，主機與服務共用，保存 instance、init health 與故障資料。 |

run 目錄由 §4.1 的 `RuntimeDirectory=` 管理。不得另在服務內以私有 tmpfs 覆蓋同一路徑。

狀態區沿用 `state.db.maint` 維護鎖。DB 還原不得替換該鎖，依據為 `docs/m4-spec.md:748`。

### 3.4 同 UID 模式的完整布局

同 UID 模式另用資料根目錄 `S` 與暫存根目錄 `R`。

root 安裝的預設值為：

- `S=/var/lib/thala/<instance>/same-uid`。
- `R=/run/thala-<instance>/same-uid`。

兩者均由退路執行帳號擁有，目錄模式為 0700。`R` 必須位於主機與服務共用的 tmpfs。

無 root 安裝必須明列可由執行 UID 管理的 `S` 與 `R`。安裝器不得默默改用操作者 HOME；`R` 的 tmpfs 掛載類型與權限必須通過檢查。

| 內容或既有設定欄位 | 同 UID 設定 | 權限與用途 |
|---|---|---|
| daemon 設定 | root 安裝使用 `/etc/thala/<instance>/daemon.same-uid.json`。 | root 擁有、執行帳號可讀；無 root 安裝則由執行 UID 擁有並設為 0600。 |
| `state_dir`、`state_db`、`monitor_endpoint` | `S/state`、其 DB 與 socket。 | 執行 UID 擁有，不引用 UID 模式的正式狀態。 |
| `repo_dir` | `S/git/repo`。 | 使用本模式獨立初始化的 repo。 |
| job、candidate、object、skill 工作目錄 | 由 `S/claim` 與 `S/skills` 推導。 | 執行 UID 可管理，不宣稱同 UID job 之間有隔離。 |
| `release_root` | `S/releases`。 | 維持唯讀模式與切換流程，不宣稱能防止同 UID job 改回權限。 |
| `credential_source_home`、`credential_source_dir` | 均明列為 `S/credential-source`。 | 執行 UID 擁有，目錄 0700、憑證檔 0600。 |
| `credential_cache_dir` | `R/cred`。 | 執行 UID 擁有，啟動時從本模式的來源重建。 |
| init、instance 與故障資料 | 從 `R` 推導。 | 主機操作入口使用相同的 `R`，不引用 root 私有的 run 子目錄。 |
| `core_uid`、`persona_uids`、`uid_pools` | `None`、空表、空表。 | 不使用失效或碰撞的 UID 配置。 |
| `same_uid_execution_enabled` | `true`。 | claim 仍須另有同 UID 授權。 |
| `judgment_providers` | 空清單。 | 不啟用需要受保護金鑰的 provider。 |
| harness 與工具鏈 | 指向同一份已安裝 runtime。 | root 安裝時仍由 root 保護共享工具。 |

這些欄位沿用 `D/config.rs:19–48、116–150` 與既有 provider 設定。現有 `Local` 的預設來源改寫位於 `D/config.rs:623–637`；安裝器明列路徑，避免觸發該相容退路。

一般 harness 憑證依下列順序交付：

1. 操作者透過 `sync-creds` 指定列名來源。
2. 同步者只複製該模式需要的 harness 憑證。
3. 同步者以同目錄原子替換更新 `S/credential-source`。
4. 非 root daemon 從該來源同步至 `R/cred`。
5. job 從本模式的快取取得自己的 HOME 內容。

來源尚未提供時，安裝器建立可讀的空來源目錄。daemon 必須能啟動並提供 doctor；缺少認證的 harness 不得被判定為可派工。

判斷金鑰另行處理：

- 不複製 `jev/key` 至同 UID 來源或快取。
- 不將 root 保護的金鑰改成退路 UID 可讀。
- 不將金鑰加入環境、argv 或日誌。
- doctor 顯示 provider 停用及原因。

現有 judgment runtime 依註冊結果決定是否啟動 proxy，金鑰物化也受註冊結果控制，見 `D/judgment_provider/runtime.rs:64–85、225–243`。同 UID 設定沿用這條路徑，不新增權限服務。

安裝器必須以實際退路 UID 驗證設定可讀、來源可讀、快取及 run 可寫，再啟動 daemon。只測 `trust_mode` 不算完成 A-R2。

### 3.5 路徑設定與產生器

沿用 `RuntimePaths`、`harness_executables` 與 `toolchain_executables`。新增必要的程式根目錄、run 目錄及工具鏈根目錄欄位，其餘位置由產生器推導。

擴充 `docker/generate-default-config.py`，讓它產生 Container、Local UID 與 Local 同 UID 設定。不新增獨立的 `scripts/deployment-config.py`。

| 固定假設 | 改為從何處取得 | 影響檔案 |
|---|---|---|
| daemon、probe、builtin release、vendor | 程式根目錄。 | `release_seed.rs`、`release.rs`、`isolation_run.rs`、`wrapper.rs`。 |
| instance-id、init health、storage fault | run 目錄。 | `thala-init/src/main.rs`、`storage_fault.rs`、`cli_m4/health.rs`。 |
| Cargo、Rustup、Node、harness 入口 | 工具鏈設定與已解析執行檔。 | `launch.rs`、`wrapper.rs`、既有設定產生器。 |
| harness wrapper 內部的真正 CLI | wrapper 自身所在產物。 | `docker/harness/agy-wrapper.sh`、`pi-wrapper.sh`、`copilot-wrapper.sh`。 |
| 判斷金鑰、body 與掃描範圍 | 憑證來源、快取與工作區設定。 | `judgment_provider/key.rs`、`jev.rs`、`scan.rs`。 |

**A2-1 實作（已落地）**：`docker/generate-default-config.py` 新增 `--root-prefix`（預設空字串）與 `--program-prefix`（預設 `/opt`），是唯一的產生規則。由 `--root-prefix` 推導：`paths` 全部 19 欄（`/state`、`/claim/*`、`/skills/current`、`/run/thala-cred-src`、`/run/thala/cred`、`/releases`、`/git/.thala-import`）與 `repo_dir`（`/git/repo`）。由 `--program-prefix` 推導：`inherited_env.PATH` 的四個程式目錄、`RUSTUP_HOME`，以及 `toolchain_executables` 的 `cargo`、`rustc`、`node`。`/usr/*` 系統工具與 `/etc/thala/daemon.json`、`daemon`／probe／builtin release／vendor 等程式內固定路徑不在本切片（後者屬 A2-3，`config.rs` 的 serde 預設維持容器值，載入端不變）。另新增 `paths.program_root`（由 `--program-prefix` 推導為 `<prefix>/thala`；`config.rs` 的 serde 預設為 `/opt/thala`，缺欄的舊設定照常載入；本切片只加欄位，使用端由 A2-3 改接）。預設值輸出與引入前逐欄相同，由 `crates/thala-daemon/tests/m6_a2_path_derivation.rs` 對照 `tests/fixtures/default-config.golden.json` 驗證，同檔另測非預設前綴下上述每個路徑都落在前綴內。

Docker 產生器保留現有路徑預設。Local 正式設定必須明列所有正式來源，不得退回操作者 HOME。

### 3.6 UID 範圍與碰撞檢查

直接部署接受一段候選 UID 範圍。正式與彩排各使用不同範圍，通過盤點後才採用。

配置包括：

- Core。
- discovery、forge、release-probe。
- judgment、judgment-proxy。
- planner、builder、reviewer 租約池。
- candidate-test 租約池。

每個帳號使用同號私有 GID，不加入輔助群組。

安裝時執行下列全部檢查。每次啟動執行第 1～4 步與第 6 步；第 5 步改為只核對本部署擁有的根目錄（owner 2026-12-16 裁決）：

1. 列舉 NSS 帳號與群組。
2. 核對其他 Thala 部署的安裝紀錄。
3. 核對執行中與保留容器的有效 UID 範圍，包括 user namespace 對映。
4. 掃描 `/proc` 的 UID 與程序 identity。
5. 列舉可見檔案系統與保留 volume 的擁有者 metadata（只在安裝時）。
6. 將範圍內資源逐項對回本部署。
7. 取得主機安裝鎖後重驗，再提交配置（只在安裝時）。

檔案盤點不讀內容、不跟隨 symlink，並逐一處理 mount 邊界。

每次啟動的根目錄核對只看設定推導的本部署根目錄本身：RuntimePaths 的目錄欄位與 repo_dir，skill 以世代目錄的上層代替 current。不跟隨 symlink、不遞迴；存在者必須是目錄，擁有者為 root 或本部署設定的 UID，群組為 root 或本部署設定的 GID。安裝時的全檔案系統盤點把這些根目錄視為本部署所有，不列舉其內容。

檔案殘留多半在安裝前已存在，安裝時盤點一次即可；每次啟動的第 1～4 步可以發現正在使用範圍的帳號、部署、容器與程序。

安裝時的盤點可由部署設定明列排除的掛載點，例如桌面 session 的 FUSE。排除的掛載點及其下的掛載不走訪，也不判為離線；排除項列入 doctor 的 UID 範圍檢查結果。

權限不足、逾時、未明列排除的離線儲存或無法辨識的容器對映，都代表「專屬性未證明」。直接部署不用該範圍，改用同 UID 布局。安裝器不得藉由刪除、改名或改擁有者取得範圍。

### 3.7 回收範圍

現有回收會依 UID 掃描 `/proc`，並清理全域暫存與 IPC，見 `D/uid_lease.rs:1475–1493、1759–1805`。

直接部署增加以下限制：

1. 只處理 DB 內尚未釋放、且屬於本部署的租約。
2. 發送訊號前核對 UID、PID start time 與部署 cgroup。
3. 發現同 UID 外部程序時保留租約，停止破壞性回收。
4. 只清理本部署工作區及服務私有暫存、IPC。
5. 程序、憑證與可寫路徑全部清除後才釋放租約。

同 UID 模式沿用程序 identity 與 process tree 收束。不得呼叫清除此 UID 全部程序或檔案的函式。

## 4. M4 §3.6 安全條件對照

### 4.1 等效措施與負面測試

以下逐項對照 `docs/m4-spec.md:814–823`。測試均為待新增或待參數化的驗收。

| M4 條件 | 直接部署措施 | 負面測試 |
|---|---|---|
| 唯讀 rootfs | UID 隔離 system unit（M7）使用 `ProtectSystem=strict`，只開放設定推導的可寫位置。 | `direct_readonly_system_paths`：job 寫程式、工具鏈及系統路徑失敗。 |
| `/run/thala`、`/tmp` 使用 tmpfs | run 使用已驗證 tmpfs 上的共用 `RuntimeDirectory=`；`/tmp` 使用 `TemporaryFileSystem=`（UID 隔離 system unit，M7）。 | `direct_private_runtime_storage`：主機與服務看到同一份 run 資料，兩者均驗證 tmpfs，並確認跨部署權限及整體重啟清理。 |
| drop 全部能力後加回六項 | UID 隔離 system unit（M7）的 bounding set 只含 `DAC_OVERRIDE`、`SETUID`、`SETGID`、`CHOWN`、`FOWNER`、`KILL`。 | `direct_capability_boundary`：逐項移除後對應操作失敗，額外能力也被拒絕。 |
| `no-new-privileges` | 設定 `NoNewPrivileges=yes`，驗證 job 繼承結果。 | `direct_setuid_cannot_elevate`：setuid fixture 無法取得 root。 |
| 禁止四項能力 | 不給 `SYS_PTRACE`、`DAC_READ_SEARCH`、`SYS_ADMIN`、`SETPCAP`。 | `direct_forbidden_capabilities`：掛載、任意 ptrace 與能力擴張失敗。 |
| 不使用 privileged | 不接受解除能力限制的 root 啟動模式。 | `direct_unbounded_root_refused`：未限縮 root 能力時不得宣稱 UID 隔離就緒。 |
| 不使用 host PID namespace | 暫採主機 PID namespace，以 UID、cgroup 與 identity 限制操作。 | `direct_foreign_process_untouched`：取消及回收不影響外部程序，差異另送 §13。 |
| 不掛 Docker socket | 遮蔽 rootful、rootless 與設定列出的 socket。 | `direct_docker_unix_socket_denied`：實際 job 身分連線失敗。 |
| 不掛 host HOME | UID 隔離 system unit（M7）使用 `ProtectHome=yes`，同步只匯入列名內容。 | `direct_operator_home_denied`：job 無法讀取模擬操作者 HOME。 |
| `/proc` 不得 hidepid | 保留 identity 與 UID 掃描需要的可見性。 | `direct_proc_scan_incomplete_blocks`：資料不完整時不能判定程序已清空。 |
| 只依 stat、status、cmdline 辨識 | 沿用既有 identity 判定及 M5 探針拒讀測試。 | `direct_pid_reuse_rejected`：PID 重用不能視為原 job。 |
| daemon 以 `DAC_OVERRIDE` 管理 Core 狀態 | Core 狀態目錄 0700，daemon 保留必要能力。 | `direct_state_access_roles`：daemon 可管理，job UID 不可讀 DB。 |
| PID 上限預設 4096 | `TasksMax=4096` 作整個 runtime 的外層限制。 | `direct_runtime_task_limit`：超額建立失敗，不影響其他服務。 |
| 記憶體上限由 owner 設定 | unit 從部署設定產生 `MemoryMax`。 | `direct_runtime_memory_limit`：超額配置受限，保留事故資訊。 |
| 自訂 bridge | 暫共用主機網路，以主機規則限制 job 存取主機服務。 | `direct_host_network_boundary`：驗證 IPv4、IPv6、loopback 與必要例外，差異另送 §13。 |
| Docker TCP API 不可達 | 阻擋本機 listener，從實際 job 身分探測。 | `direct_docker_tcp_denied`：loopback、主機介面及非預設埠 fixture 均不可達。 |
| 啟動及週期性 Docker API 檢查 | 兩種部署共用檢查，錯誤或證據不明時阻擋 launch。 | `docker_probe_failure_blocks_both_deployments`：逾時、DNS 延遲及紀錄失敗均不能顯示通過。 |
| `restart unless-stopped` | systemd 監管整體 runtime，`thala-init` 監管 daemon。 | `direct_runtime_restart_semantics`：整體重啟換 instance，daemon 重啟不換 instance。 |
| json-file、50 MiB×5 | 建議使用獨立 journald namespace 並停用限流；保存語意差異另送 §13。 | `direct_log_retention_semantics`：驗證輪替、容量、數量及容量門檻內的突發訊息完整性，裁決前不計為等效通過。 |
| HEALTHCHECK | 操作入口沿用 `thala health` 的分類與退出碼。 | `direct_health_reports_real_failure`：從主機正式入口讀到服務的故障閂，並正確回報 Core、刷新及必要探針失效。 |

主機網路規則由安裝操作建立。daemon 不取得 `NET_ADMIN`。

run 目錄的接線依序執行：

1. 安裝器確認主機 `/run` 的實際檔案系統為 tmpfs，並確認必要掛載選項。
2. system unit 使用 `RuntimeDirectory=thala-<instance>`、`RuntimeDirectoryMode=0755`、`RuntimeDirectoryPreserve=no`。
3. UID 模式由 root 管理 run 根目錄，憑證快取維持 0700；同 UID 子目錄依 §3.4 設定擁有者及 0700。
4. 設定產生器將相同 run 路徑交給 init、daemon 與主機操作入口。
5. unit 只將 `/tmp` 設為私有 tmpfs，不以 `TemporaryFileSystem=` 覆蓋 run 目錄。
6. 整體服務停止時移除受管 run 目錄；daemon 單獨重啟時保留。

同 UID 正式路徑使用 user unit 的 `RuntimeDirectory=`；必須驗證底層 tmpfs、目錄權限與主機入口可見性，不符合時拒絕宣稱安裝就緒。

其他暫存條件如下：

- run 所在 tmpfs：`rw,nosuid,nodev`，子目錄依實際讀寫者授權。
- `/tmp`：`rw,nosuid,nodev,mode=1777`，保留既有需要的執行能力。
- 私有共享記憶體與 IPC：沿用監管布局，驗證不暴露其他部署資源。

A7 成立。`TemporaryFileSystem=` 會建立服務的私有檔案系統 namespace；`RuntimeDirectory=` 則管理 system unit 的 `/run` 子目錄。依據為本機 `/usr/share/man/man5/systemd.exec.5.gz` 解壓後第 1641–1647、1687–1707、2001–2007 行。

這項修正沿用目錄與檔案權限，不新增跨 namespace 診斷通道。systemd 負責必要掛載，daemon 的 capability set 不因此增加。

### 4.2 日誌處理與明列差異

現有 `rotate_log_file` 只保存一份 `.1`。它不負責 Docker 的外層 stdout、stderr 五份輪替，見 `D/retention.rs:672–686` 與 `CTL/common.sh:99–101`。

以下 journald namespace 僅適用 UID 隔離的 system unit（M7）；同 UID user unit 使用 user journal，依 §0.4。system unit 將 init 及其子程序的外層輸出接到本部署獨立的 journald namespace，並明列 `StandardOutput=journal`、`StandardError=journal` 與 `LogNamespace=thala-<instance>`。

本部署的 journald namespace 設定包含：

- `Storage=persistent`。
- `SystemMaxFileSize=50M`、`RuntimeMaxFileSize=50M`。
- `SystemMaxFiles=5`、`RuntimeMaxFiles=5`。
- `SystemMaxUse=250M`、`RuntimeMaxUse=250M`。
- `RateLimitIntervalSec=0`、`RateLimitBurst=0`。

設定寫入 `/etc/systemd/journald@thala-<instance>.conf.d/`。不得只修改預設 namespace 的設定；獨立 namespace 使用自己的設定與 drop-in，依據為本機 `journald.conf(5)` 解壓後第 34–54 行。

unit 同時明列 `LogRateLimitIntervalSec=0`、`LogRateLimitBurst=0`。安裝檢查須核對合併後的 namespace 設定與 unit drop-in，避免其他設定重新啟用限流。

A8 成立。journald 預設會依服務限流並丟棄超額訊息，unit 也能另行設定；依據為本機 `journald.conf(5)` 第 191–205 行及 `systemd.exec(5)` 第 3684–3703 行。

沿用日誌整合測試，新增以下驗收：

1. 透過實際服務 stdout、stderr 輸出帶連續編號的突發訊息。
2. 訊息量須超過測試環境中啟用限流時的有效門檻，總容量則低於輪替及清理門檻。
3. 等待 journal 收取完成，核對各輸出來源的編號無缺漏。
4. 另驗證大小、數量及輪替行為，不以突發輸出測試代替保存驗收。

既有應用程式檔案輪替保持原用途，不把它計入外層等效證據。

這個方案仍有明確差異：journal 格式不同，且活動檔案不受封存檔清除規則完全約束。不能宣稱其總檔案數嚴格等於 Docker 的五份。

容量與活動檔語意的依據為本機 `journald.conf(5)` 第 267–323 行。第 323 行明列清除只作用於封存檔，活動檔可能使總數超過設定值。

格式及活動檔保存差異須由 owner 接受。限流則由本設計停用，不列為要求 owner 接受的訊息丟棄差異。裁決前，日誌列與 A-R4 保持未完成。

### 4.3 同 UID 模式的適用規則

同 UID 的 UID 隔離要求不適用，正式路徑依以下處置：

- job 不以 root 執行，unit 設 `NoNewPrivileges=yes`；其 IPC 限制見 §0.2。
- Docker API 依 Q31 設 `docker_api_reachable_ack=true`，doctor 標為 owner 已接受，`doctor --strict` 通過；專屬帳號加固移 M7。
- 判斷金鑰不交付 job：provider 停用，同 UID 憑證來源不得含 jev/key。
- 證據缺漏、identity 不符與 schema 不相容仍然阻擋。
- Claude job 以 `--permission-mode bypassPermissions` 啟動；依 owner 2026-12-23 Q51，將 M5 的 R38 擴及本模式。job 可以用部署帳號執行任何命令，這是 owner 接受的差異；僅適用於 `managed_release=true` 且 claim 授權含 `same_uid_opt_in` 的 job。未受管的 Local、Windows、出貨表、discovery 與其他 harness 不變。

系統層 harness 政策檔改為逐 job 使用者層設定，job 可覆寫，為接受的差異。布局與限制見 §0.2、§0.3；本模式不取得 UID 隔離或動態調度的驗收證據。

### 4.4 尚未取得完整等效性的項目

| 項目 | 尚存差異 | 處理 |
|---|---|---|
| PID namespace | job 看得到更多主機程序 metadata。 | 送 §13 裁決。 |
| 網路 namespace | 與主機共用網路堆疊，依賴主機規則。 | 送 §13 裁決。 |
| 外層日誌保存 | journald 的格式及活動檔保存語意不同，限流依 §4.2 停用。 | 送 §13 裁決，不以設定值相近宣稱等效。 |

這三項是 UID 隔離部署的差異，不包含在同 UID 模式的既有隔離豁免內。

## 5. harness CLI 與工具鏈

### 5.1 共用 runtime 產物

Docker 與直接部署使用同一次建置的 Thala binary、harness、工具鏈與 vendor 內容。

既有 Dockerfile 已區分正式 builder、test-support builder 與 runtime，見 `docker/Dockerfile:45–66`。在既有流程增加安裝內容匯出，供兩種部署共同使用。

內容包含：

- Thala binary 與 builtin release。
- Node、Rust 與 harness CLI。
- harness 版本表。
- Cargo vendor 與 lockfile digest。
- 不含機密的受管設定。
- 各檔案 digest、建置 identity 與 schema 契約。

正式安裝拒絕 test-support 或未知 source identity。fake harness 使用明確的測試產物標記。

### 5.2 wrapper 內部路徑

wrapper 必須從自身實際檔案位置解析同一產物內的工具。若經 symlink 啟動，先解析至產物內的實際 wrapper。

| wrapper | 待移除的固定依賴 | 修改 |
|---|---|---|
| agy | `/opt/harness/bin/agy-real`。 | 從自身 `bin` 目錄解析 `agy-real`。 |
| copilot | `/opt/harness/node_modules/.bin/copilot`。 | 從自身 harness 根目錄解析套件入口。 |
| pi | `/opt/node/bin/node` 與 `/opt/harness/node_modules/...`。 | 從自身產物位置解析同一份 Node 與套件入口。 |

現況依據為三個 wrapper 的第 4、34、119 行。

**實作（A3-9b）**：三個 wrapper 開頭以 `readlink -f -- "$0"` 取得自身實際路徑（symlink 先解析），令 `bin_dir`＝其所在目錄、`harness_root`＝`bin_dir` 的上一層。agy 取 `$bin_dir/agy-real`；copilot 取 `$harness_root/node_modules/.bin/copilot`；pi 取 `${harness_root%/*}/node/bin/node`（`<prefix>/harness` 與 `<prefix>/node` 為兄弟目錄）與 `$harness_root/node_modules/...`。Docker 的 `/opt/harness`、`/opt/node` 即 `prefix=/opt`，布局不變；程式內不再含任何 `/opt` 固定路徑，也不讀 PATH 找工具，因此預設位置缺席或放著另一版本都不影響。回歸測試為 `crates/thala-daemon/tests/wrapper_relocatable.rs`（非預設前綴、另一版本在 PATH 與工作目錄、symlink 啟動）。經 daemon 實際接線確認真正 CLI identity 的第③項驗收屬 §12 A3-9b 的後續接線，不在本切片。

共用產物保留可讓 harness 與 Node 相互定位的布局。Docker 將內容安裝至既有預設位置，直接部署將相同內容安裝至版本化 runtime。

驗收必須包含：

1. 將 runtime 安裝至非預設前綴。
2. 讓預設 `/opt/harness`、`/opt/node` 不存在。
3. 再以另一個案例，在預設位置放置不同版本的標記工具。
4. 經實際 daemon 接線啟動 wrapper，確認執行的是指定產物。

只驗證 daemon 找得到 wrapper 不算完成。

### 5.3 安裝與更新

從零安裝依序執行：

1. 驗證 digest、build identity 與正式標記。
2. 解開至新的版本化 runtime。
3. 設定擁有者與共享工具的唯讀權限。
4. 產生部署路徑及絕對執行檔設定。
5. 以實際執行身分檢查 CLI、wrapper、interpreter 與工具鏈。
6. 核對 vendor、lockfile 與 schema metadata。
7. 通過 preflight 後才選用該 runtime。

harness、Node、Rust、vendor 與 daemon 一律隨整體 runtime 更新。

不得原地更新共享套件，不得讓 job 更新 CLI，也不得用操作者 HOME 的同名工具補缺。vendor 不符時拒絕，不自動連網下載。

直接部署仍依賴主機系統套件。正式主機的套件版本及 ABI 尚未查證，runbook 必須保留安裝前檢查。

### 5.4 每個 agent job 的編譯與測試限制

規格記錄的數字為 8，依據為 `docs/m6-spec.md:522、654`。

本次主 agent 補充了裁決背景：owner 當時回答的是 agent job 自己執行 Cargo 時的編譯與測試併行數，問題來自 CPU 吃緊時的時序測試與 gate 偶發失敗。#32 的原始要求是讓 agent job 套用 gate 的建置環境。

限制的強制程度依下列兩個選項交 owner 裁決。

#### 現有入口與 cgroup 查證

| 現況 | 依據 |
|---|---|
| wrapper 已將共用 Cargo 環境交給 job 子程序。 | `D/wrapper.rs:911–939`。 |
| 環境組裝最後合併 runner 提供的額外值。 | `D/wrapper.rs:1033–1139`。 |
| 共用 Cargo 環境目前只有 incremental 與 debug 設定，且只套用 Container。（設計定稿時的現況；A3-13(a) 後併行上限兩種部署共用，incremental 與 debug 關閉依 owner 2026-12-16 裁決只套用 UID 隔離。） | `D/gate_runner.rs:517–533`。 |
| CargoTest 的併行參數目前只檢查正整數。 | `D/gate_runner.rs:401–404、465–477`。 |
| Unix 入口建立 wrapper 的 session，沒有逐 job CPU 配額接線。 | `D/platform/unix.rs:1049–1082`。 |
| Docker 啟動腳本提供整個容器的 PID 與記憶體限制，沒有逐 job CPU 配額。 | `CTL/common.sh:84–108`。 |

本輪在 `crates/thala-daemon/src`、`crates/thala-init/src`、`docker`、`scripts`、`.github` 搜尋 `cgroup`、`cpu.max`、`CPUQuota`、`Delegate=` 及 Docker CPU 參數，未找到可沿用的逐 job CPU cgroup 管理機制。

Docker 自身的容器 cgroup 與本設計的 systemd 服務 cgroup 可作部署父層。兩者都仍須新增逐 job 配額與生命週期管理。

#### 選項 (a)：合作式上限，作者建議

沿用共用 Cargo 環境與 CargoTest 參數解析，不新增命令攔截器。

做法如下：

1. 將共用建置環境擴為兩種部署使用；原有 incremental 與 debug 關閉設定只套用 UID 隔離（Container，或持有租約的 Local），Local 同 UID 與 Windows Local 保留 incremental 與 debuginfo（owner 2026-12-16 裁決）。
2. 在環境合併完成後固定 `CARGO_BUILD_JOBS=8` 與 `RUST_TEST_THREADS=8`。
3. 可信 CargoTest gate 的編譯與測試併行參數：缺少時補入 8；顯式指定 1～8 時保留原值；超過 8 時在驗證時拒絕。沿用既有的參數解析。
4. agent 自行執行命令時繼承這組環境。
5. agent 刻意以參數或子命令環境覆寫時不攔截，由送件的共同限制與審查約束。

修改落點為 `D/gate_runner.rs`、`D/wrapper.rs` 及既有 job／gate 回歸測試。受管的共同限制沿用既有送件與審查入口，不另建執行政策系統。

此選項保證：

- 實際 job 收到固定為 8 的環境值。
- 可信 CargoTest gate 的併行參數不超過 8（缺少時為 8，較低的顯式值保留）。
- 未覆寫時，Cargo 同時執行的編譯工作與 libtest 同時執行的測試工作各受該設定限制。

此選項不保證：

- agent 刻意覆寫後仍維持 8。
- 同一 job 自行並行啟動多個命令時，CPU 用量仍不超過 8 核。
- rustc 內部工作執行緒、其他工具或所有 job 的總負載都受此值限制。
- 時序測試從此不再失敗。

驗收使用實際 agent job：

1. 讀取 job 內的兩個環境值，並驗證部署設定或 launch 紀錄不能改掉最終注入值。
2. 讓 job 未帶併行覆寫地執行具有足夠獨立編譯單元的 Cargo fixture，記錄實際同時執行的編譯工作數。
3. 讓 job 執行具有足夠測試工作的 libtest fixture，記錄實際同時執行的測試數。
4. 在 Container、Local UID 與可派工的 Local 同 UID 模式各驗證；可信 gate 另測缺省補值及衝突拒絕。

編譯與測試 fixture 必須有足夠工作使限制可被觀察。只讀 env 或 argv 不足以通過。

#### 選項 (b)：硬性 CPU 上限

保留選項 (a) 的環境與可信 gate 接線，另對每個 job 的程序樹設定 cgroup v2 `cpu.max`。

配額固定為 `800000 100000`，表示每 100 ms 最多使用 800 ms CPU 時間，相當於 8 核的 CPU 頻寬。這是配額週期內的 CPU 用量限制，不限制建立的執行緒數，也不等同固定使用八顆 CPU。

做法如下：

1. 新增 Linux 專用的 `D/cgroup.rs`，由受信任的管理程序建立部署子樹、監管用 leaf 與逐 job leaf。
2. 父層啟用 `cpu` controller；監管程序置於自己的 leaf，避免在啟用子層 controller 的節點保留程序。
3. 由 `D/platform/unix.rs` 的 wrapper 啟動入口，在執行 job 程式碼前完成 cgroup 加入及配額核對。
4. wrapper 與所有後代程序繼承同一 job cgroup；job 不取得配額檔或可逃出該邊界的遷移權限。
5. daemon 重啟時依既有 job、attempt 與程序 identity 核對並接回 cgroup。
6. 正常結束、取消及回收後，確認 cgroup 無剩餘程序才移除；失敗時保留事故資訊及既有租約阻擋。

直接部署的 system unit 須新增 `Delegate=cpu`，將子樹交給受信任的管理程序。Docker 部署須由啟動流程提供本部署專用、可寫且已啟用 CPU controller 的 cgroup v2 子樹；不得掛入整個主機 cgroup 為可寫，也不得因此使用 privileged。

cgroup 路徑及委派檢查接入既有設定與安裝入口。只設定整個服務或整個容器的 `CPUQuota=800%`，不能完成逐 job 的此選項。

本機 `systemd.resource-control(5)` 第 262–301 行說明 CPU 配額與 `cpu.max` 的關係；第 1454–1464、1499 行說明委派及內部節點的程序配置條件。

此選項保證：在已驗證、job 無法修改或逃出的 cgroup 邊界內，即使命令要求更多執行緒或同時執行多個命令，該 job 程序樹仍受 8 核 CPU 頻寬限制。

此選項不保證測試工作只有八條，也不保證多個 job 的總 CPU 用量或時序測試結果。

同 UID 模式依下列規則處理：

- 無 cgroup 委派時，daemon 仍可啟動及提供 doctor，但拒絕派出需要此硬性上限的 job。
- 只有委派可寫權限仍不足；同 UID job 若也能修改配額或遷移程序，不能宣稱硬性上限成立。
- 要在此模式派工，主機須提供由不同特權身分保護的逐 job cgroup 管理入口，且只接受本部署已驗證的啟動與清理操作。
- 本設計不自動新增通用 sudo 或 root shell；沒有合格入口時保留拒絕，由 owner 改選 (a) 或另行授權補齊安裝條件。

驗收除選項 (a) 的接線外，須確認：

1. 實際 job cgroup 的 `cpu.max` 正確，所有後代均受其約束，job 無法放寬配額或遷移出去。
2. job 顯式要求 16 條及自行並行執行多個命令時，依 `cpu.stat` 與跨配額週期的量測確認 CPU 頻寬限制，負載足夠時可觀察到節流。
3. daemon 重啟、取消與回收保留正確歸屬，不遺留可執行程序或誤清其他 job。
4. Container、Local UID 通過實際接線；同 UID 缺委派或缺受保護管理入口時，doctor 說明原因並拒絕派工。

#### 作者建議與工作線分工

作者建議選 (a)。

依 `CLAUDE.md:23–26` 的 KISS、YAGNI，應先拿掉造成問題的來源。依本次提供的事故背景，來源是未設定時預設使用全部核心；(a) 直接補齊這個設定，並沿用 #32 原本要求的 gate 建置環境。

本次程式查證沒有證據顯示，問題必須靠攔截 agent 刻意覆寫或逐 job CPU 配額才能處理。若 owner 要求即使刻意覆寫也限制 CPU 用量，再選 (b)，並承擔新增 cgroup 管理及部署委派的成本。

工作線分工如下：

- A3-13 實作 owner 選定的方案及實際 job 回歸。
- 工作線 F 的 #32 沿用該實作及證據，完成磁碟用量與正式環境設定值的驗收。
- 不另建第二套建置環境或執行緒設定規則。
- owner 裁決前，A3-13 標示「待裁決」，不得宣稱 #32 已完成。

### 5.5 schema metadata 的單一來源

現況有三個不同位置：

- `docker/Dockerfile:85` 的 image schema label 為 `5..=5`。
- 同檔 `:147` 的 builtin schema 為 6。
- `D/cli.rs:2444–2454` 從已註冊 migration 計算程式支援範圍。

普通 migration 清單目前到 6，test-support 另註冊 fixture migration，見 `crates/thala-store/src/migrate.rs:11–31`。

修改方式如下：

1. 在既有 daemon `--build-info` 輸出增加 schema 契約，直接呼叫 `daemon_schema_range()`。
2. 共用產物保存該次建置 binary 輸出的契約。
3. image 的 `thala.schema-range` 從同份契約的 writable 範圍產生。
4. builtin manifest 沿用 Core 自報的 release manifest，核對正式 migration 目標。
5. 封裝完成後，再核對 binary、產物 metadata、image label 與 builtin manifest。

既有 daemon `--build-info` 入口見 `D/bin/thala-daemon.rs:151–154、194–213`。沿用此入口，不另做 schema 版本清單。

安裝與升級同時檢查完整的 readable、writable 契約。範圍與 migration 目標不要求文字相等，但必須相容。

metadata 缺少或互相矛盾時，拒絕安裝或升級。不得以 image label 蓋過 binary 自報結果，也不得將數字改成另一個常數後視為修完 #34。

## 6. 行程監管與操作入口

### 6.1 監管拓樸

```text
systemd
└─ tini -s
   └─ thala-init
      └─ thala-daemon
         ├─ thala-core
         ├─ wrapper → agent job
         └─ wrapper → candidate-test
```

沿用 `tini -s` 與 `thala-init`，避免重寫孤兒收取及 daemon 退避。既有分工見 `docs/m4-spec.md:694–708`。

`thala-init` 接受明列的 daemon、設定與 run 位置。既有設定產生器同時提供 unit 與 daemon 所需路徑。

unit 必須提供：

- 最小能力集合與禁止提權。
- 系統路徑唯讀與 HOME 遮蔽。
- §4.1 的共用 run 目錄、私有 `/tmp`、共享記憶體與 IPC。
- runtime 的 PID 與記憶體限制。
- 整體停止時收束服務 cgroup。
- 整體崩潰重啟及明確停止後不自動重啟。
- §4.2 的日誌接線與停用限流設定。
- 選 §5.4(b) 時所需的 CPU controller 委派。

必須檢查實際掛載、能力與 job 行為。unit 能被解析不算通過。

### 6.2 重啟與停止語意

| 操作 | instance 與 attempt | 必要行為 |
|---|---|---|
| Core 重啟 | instance 不變，同 attempt。 | 依 durable metadata 重接 job。 |
| daemon 崩潰 | init 保留，instance 不變。 | 保留 Core 與 job，由新 daemon 探索。 |
| 整體重啟 | 建立新 instance。 | 確認舊程序退出後才允許新 attempt。 |
| 相容 Core promotion | instance 不變。 | running job 繼續。 |
| runtime 升級 | 排空後建立新 instance。 | 保留狀態、repo、claim 與 releases。 |

依據為 `docs/refactor-plan-v0.3.10.txt:1793–1805、1828–1838`。

daemon 退避沿用既有的 1、2、4、8、16、32、60 秒序列，以及 600 秒視窗限制，見 `crates/thala-init/src/main.rs:6–24`。

正常停止依序執行：

1. 開啟持久 Drain。
2. 等待 active job、launch pending 與 pending git operation 歸零。
3. 確認沒有未完成的 release switch。
4. 停止服務。
5. 確認 cgroup 清空。

逾時時保留原 runtime，不自動強停。明示的 crash 操作才使用 C8-C 語意。

### 6.3 操作入口對等

保留 `thala-ctl`。命令解析、輸出與安全等待共用，服務操作依部署種類分支。

| 功能 | 直接部署處理 |
|---|---|
| 啟動、停止、重啟 | 使用 systemd，正常停止先 Drain。 |
| reload、init-reset | 沿用 init 操作，reload 前驗證設定。 |
| health、doctor | 使用相同 CLI，讀取部署設定指定的共用 run 目錄並補直接部署檢查。 |
| 管理命令 | 固定 binary、config 與受限執行身分。 |
| sync-creds | 列名檔案、原子替換，依實際模式選來源。 |
| sync-skills | 完整世代與原子切換。 |
| seed-repo | 使用設定根目錄及對應模式布局。 |
| 備份、還原 | 沿用備份、維護鎖與 identity 檢查。 |
| 停止派工、恢復 | 沿用 Drain，保留 gate 歸屬。 |
| 磁碟守門 | 從設定路徑取樣，沿用既有 gate。 |
| 升級、退回 | 執行 §8。 |
| 日誌 | 讀取本部署監管與程式日誌。 |

主機 health 入口不得自行猜測 `/run/thala`，也不得依賴進入服務的 mount namespace。它使用與服務相同的 run 設定，並以既有受限管理身分取得必要讀權限。

現有 health 直接讀取 `init-health.json`、`instance-id` 與 `storage-fault.json`，見 `D/cli_m4/health.rs:80–108`。故障檔不存在時會回傳 `None`，見同檔 `:204–212`；因此只注入相同路徑字串不足以解決 A7，必須使用 §4.1 的共用目錄。

`exec-root` 沿用命令白名單，依據為 `CTL/exec.sh:50–69`。不新增通用 root shell 或萬用免密碼 sudo。

### 6.4 健康檢查的既有缺陷與主機接線

A4-3 承接 `docs/m6-spec.md:299` 的 #67 與長時間刷新逾期問題。

沿用既有探針狀態及 freshness 紀錄。入口為：

- `D/container.rs:675–740` 的週期探針與 pending 結果處理。
- `D/cli_m4/health.rs:276–324` 的 freshness 判定。
- `D/schedule.rs` 的週期刷新與結果寫回。
- `D/cli_m4/health.rs:586–674` 的服務寫入 freshness 測試。

驗收必須區分下列情況：

| 情況 | 預期結果 |
|---|---|
| DNS 延遲使探針逾時 | 顯示失敗或逾期，保留必要阻擋。 |
| DNS 恢復，後續探針成功 | 依既有恢復條件更新狀態，不因舊 pending 或錯誤永久不健康。 |
| 持續跨多個刷新週期成功 | freshness 持續前進，經過原始啟動基準也不誤報逾期。 |
| 後續刷新停止或寫回失敗 | 正確轉為逾期，不能用舊成功永久維持健康。 |
| 服務留下超過 60 秒的儲存故障閂，monitor 仍正常 | 主機正式 `thala-ctl health` 回報失敗，不得因讀到掛載外的空目錄而通過。 |

Local 目前沒有故障檔輸出，見 `D/storage_fault.rs:355–358`。實作須沿用該模組，將輸出接到部署設定的 run 目錄，再由既有 health 讀取。

A7 的端到端驗收依序執行：

1. 在拋棄式 Local 服務中觸發既有儲存故障寫入路徑。
2. 確認服務與主機讀到同一份故障紀錄，且 monitor 與其他健康條件正常。
3. 讓故障持續超過 60 秒，從主機正式操作入口驗證失敗分類及退出碼。
4. 依既有恢復條件清除故障，確認主機入口同步恢復。

時間邊界可沿用注入時間的測試；端到端案例仍須驗證候選程式的實際寫入與主機讀取接線。UID 與同 UID 模式都要涵蓋，後者保留自身既有 degraded 語意。

DNS 與刷新測試先沿用可注入時間與探針結果，涵蓋首次失敗、恢復、再失敗。端到端再使用候選程式確認實際週期接線。

不得只延長逾時或移除 freshness 檢查，讓測試變綠。

## 7. 部署種類分支處理表

分類如下：

- **容器才有**：image、Docker volume、bridge 與 Docker lifecycle。
- **UID 隔離才有**：依實際 `JobIsolation::UidSeparated` 啟用。
- **兩者皆有**：兩種部署共同的產品契約。

| 分支群與現況位置 | 分類 | 修改方向 |
|---|---|---|
| `config.rs:623–637` 的 Local 路徑相容處理 | 兩者皆有 | 正式設定明列路徑，保留舊設定相容邊界。 |
| `container.rs:246–265` 的 image、能力與 rootfs 檢查 | 容器才有／UID 隔離才有 | Docker 識別保留，能力契約抽為共用。 |
| `container.rs:275–284、657–665` 的 API 檢查 | 兩者皆有 | Local 也執行主機端點與 job 身分檢查。 |
| `volume.rs:19–25、44–51` 的 identity 與鎖 | 容器才有／兩者皆有 | named volume 保留，Local 使用設定根目錄與既有 identity。 |
| `layout.rs:15–21、52–95` | UID 隔離才有 | Local UID 建立同等布局與權限。 |
| `uid_lease.rs:49、144、159` | UID 隔離才有 | 共用租約，主機回收加上部署範圍。 |
| `launch.rs:678–685` 的容器禁止同 UID | 容器才有 | 保留拒絕，Local 使用完整退路設定。 |
| `launch.rs:827–835、1656–1659` 的租約 | UID 隔離才有 | Local UID 在相同交易取得租約。 |
| `launch.rs:645–649、691–695、1113–1117、1160–1166` 的 candidate 工作區 | UID 隔離才有 | Local UID 使用獨立 HOME、state 與 tmp。 |
| `launch.rs:1124–1146、1201–1206` 的準備擁有者 | UID 隔離才有 | 準備區先由 daemon 保護，租約成立後交付。 |
| `launch.rs:1230–1238` 的私有 skill | UID 隔離才有 | 沿用同一物化流程。 |
| `cred.rs:27–30、95–102` 的來源布局 | 兩者皆有 | 依明列來源布局同步，不以容器名稱推定權限。 |
| `cred_grant.rs:19、84、176` | UID 隔離才有 | Local UID 記錄授予、撤銷與重試。 |
| `launch.rs:1267–1274、1368–1376` 的憑證與環境 | UID 隔離才有／兩者皆有 | UID 模式逐 job 授予，各模式建立明確 HOME 與環境。 |
| `launch.rs:1553–1559` 的 gate 憑證 | UID 隔離才有 | candidate-test 不取得正式 forge 憑證。 |
| `launch.rs:319、371、1743、3253、3278` 的事故與探針 | UID 隔離才有 | Local UID 執行相同拒絕、封存及清理。 |
| `launch.rs:44、1343、2283` 的 harness 接線 | UID 隔離才有／兩者皆有 | 權限旗標依隔離能力，受管設定與認證檢查共用。 |
| `harness/codex.json:34–39` 的 `config_files.deployments` | 兩者皆有 | 出貨列涵蓋 `local`、`container`，並驗證實際物化。 |
| `harness_config.rs:123、147–154` 的資料過濾 | 兩者皆有 | 沿用 materialization，不讓 Local 被出貨資料靜默排除。 |
| `wrapper.rs:355–358、943–949` 的 UID 與群組 | UID 隔離才有 | Local UID 清除輔助群組。 |
| `wrapper.rs:966、1055、1113、1123` 的 vendor、PATH、target | 兩者皆有 | 使用部署工具鏈與 vendor 設定。 |
| 三個 `docker/harness/*-wrapper.sh` 的內部路徑 | 兩者皆有 | 從自身產物解析工具，不回落全域 `/opt`。 |
| `wrapper.rs:1308–1316、1576–1580` 的 object context | UID 隔離才有 | 沿用逐 attempt identity。 |
| `worktree.rs:1067–1073、1098–1105` 的 Git 權限 | UID 隔離才有 | 共用 objects 只有 Core 可寫。 |
| `harvest.rs:223–227、481–489` | UID 隔離才有 | daemon 留摘要，缺證據不能成功收取。 |
| `gate_runner.rs:523–548、993` | 兩者皆有／UID 隔離才有 | 併行上限共用；incremental 與 debug 關閉及回收依實際模式（UID 隔離才有）。 |
| `schedule.rs:60、80、255、457` | 兩者皆有 | 來源變更、移除及刷新結果一致。 |
| `discovery.rs:190–207`、`cli.rs:1792` | 兩者皆有／UID 隔離才有 | 認證共用，降權盤點依實際模式。 |
| `harness_config.rs:62–68` 的 readiness | 兩者皆有 | 分辨實際缺少的驗收，保留 active freeze 的專屬限制。 |
| `db.rs:34–42、64–67、188–208、299–307、361–369` | 兩者皆有／UID 隔離才有 | identity 與 release 共用，擁有者依模式檢查。 |
| `release.rs:926、1084、1333、1368` | 兩者皆有 | Local 也執行正式 release 相容性檢查。 |
| `release.rs:1419、1468、1489、2072、2089` | UID 隔離才有 | 降權、digest 與還原擁有者依模式。 |
| `retention.rs:130–138` | UID 隔離才有／兩者皆有 | 租約目錄與一般保存政策分別沿用。 |
| `storage_fault.rs:355–358` | 兩者皆有 | Local 也寫入本部署共用 run 目錄，供主機 health 讀取。 |
| `cli_m4/admin.rs:66`、`cli_m4/volume.rs:45` | UID 隔離才有／容器才有 | 布局修復支援 Local，volume adopt 保留容器用途。 |
| `cli_m4/health.rs:319–323` | 兩者皆有 | Local 也要求 API 檢查刷新。 |
| `bin/thala-daemon.rs:284、336、523、1218、2334、2732、2776` | 兩者皆有／UID 隔離才有 | 共用啟動及契約判定，身分檢查依模式。 |

另須處理下列固定假設：

- `judgment_provider/jev.rs:28–31` 的 UID 與路徑。
- `judgment_provider/runtime.rs:27–29` 的服務 UID。
- `trial_sampler.rs:1019–1021` 的歸因範圍。
- `isolation_run.rs:37–38` 的 probe 路徑。
- `release_seed.rs:12–21` 的 builtin 路徑。

實作盤點必須同時搜尋程式分支、出貨 JSON、產生器及 wrapper。不能只搜尋 `DeploymentKind`。

Codex 驗收使用同一份出貨表，確認 Local UID 與 Container 都實際建立：

- 關閉 plugins、apps、hooks 等功能的 `config.toml`。
- 指向本 job 設定根目錄的 `CODEX_HOME`。
- 指向本 job 憑證的 auth 連結。

沿用 `D/harness_config.rs:177–218` 的物化，不另做設定系統。不得僅以函式回傳成功，替代檔案及 launch 環境斷言。

## 8. 升級與退回

### 8.1 Core release 切換

沿用 `release.rs` 的 promotion 狀態機。現有 identity、相容判定、migration 備份與回退入口見 `D/release.rs:1652–1785、1950–2004`。

1. 建立獨立 promotion claim。
2. 驗證核准的 source、binary digest 與 manifest。
3. 安裝至新的不可變 release 目錄。
4. 切換前重算已安裝 binary 的 identity。
5. 依現役 DB、daemon 與 running job 契約判斷相容性。
6. 相容時開啟 ReleaseSwitch，再切換指標並重啟 Core。
7. migration 前先 Drain、排空及備份。
8. 等待 Core identity 與健康視窗通過。
9. 記錄成功，只解除本流程擁有的 gate。

merge 不觸發 promotion，依據為 `docs/refactor-plan-v0.3.10.txt:1922–1930`。

### 8.2 整體 runtime 升級

1. 安裝新 runtime，保留現役版本。
2. 核對 §5.5 的 binary、metadata、label 與 schema 契約。
3. 開啟持久 Drain，記錄 gate 歸屬與 identity。
4. 等待 active job、launch pending 與 pending git operation 歸零。
5. 等待未收取結果、憑證撤銷與租約清理完成。
6. 建立並驗證 migration 前備份。
7. 寫入升級操作紀錄。
8. 停止舊 runtime，確認 cgroup 清空。
9. 切換 runtime 指標並啟動新版。
10. 完成 reconciliation、doctor、健康檢查與適用驗收。
11. 等待維護及 release switch 真正完成。
12. 只解除本次操作建立、且 identity 未變的 Drain。
13. 在沒有其他阻擋時，確認新 job 能實際派出。

metadata 不符或等待逾時時，不替換 runtime。

#44 的完成條件分成兩個情境：

- 只有升級流程持有 gate 時，升級完成後能恢復派工，不持續回覆「維護中」。
- 原本存在其他 gate，或操作期間 gate identity 改變時，保留該 gate，不為了恢復派工而解除。

現有升級腳本已有 Drain 歸屬及重開接線，見 `CTL/upgrade-image.sh:74–79、103–107、128–143`。沿用並補足實際派工驗收。

非 M5 部署不得因沒有 M5 凍結資料而拒絕升級或退回。有 active freeze 時仍保留專屬限制。此為 #70 的既定範圍，見 `docs/m6-spec.md:300`。

### 8.3 schema 退回規則

| 情況 | 退回方式 | 禁止行為 |
|---|---|---|
| 舊版可讀寫現役 schema | 切回舊程式，保留最新 DB。 | 不因程式較舊就自動還原 DB。 |
| 舊版不能讀寫現役 schema | 停止所有存取者，還原相符的 migration 前備份，再啟動舊版。 | 不讓舊 binary 嘗試開新 schema。 |
| 相符備份缺少或 digest 不符 | 保留 Drain，拒絕退回。 | 不挑時間最接近的備份替代。 |
| 手動還原會丟失後續資料 | 列出損失，要求既有明示接受參數。 | 不默認接受資料損失。 |

還原沿用維護排他鎖、暫存副本與 crash recovery，入口見 `D/release.rs:356–457`。

自動 promotion 回退只使用該 promotion 綁定的備份。手動災難還原維持獨立入口。

### 8.4 備份保留修正

現有 `retain_backups` 會列入目錄內的一般檔案，見 `D/release.rs:2107–2125`。

修改後只回收可由既有備份紀錄識別的備份。

實際 migration 測試必須包含：

- 超過保存數的真實備份。
- 比備份更舊的非備份檔。
- symlink。
- 尚被 promotion 引用的備份。

後三類必須保留。只測目錄過濾函式，不算完成 #11。

## 9. 彩排環境

彩排與正式使用相同產物、設定產生器及監管模板。

| 維度 | 正式 | 彩排 |
|---|---|---|
| instance | `default` | `rehearsal-<run>` |
| 程式前綴 | `/opt/thala/default/` | `/opt/thala/rehearsal-<run>/` |
| 設定前綴 | `/etc/thala/default/` | `/etc/thala/rehearsal-<run>/` |
| 資料前綴 | `/var/lib/thala/default/` | `/var/lib/thala/rehearsal-<run>/` |
| run 目錄 | `/run/thala-default/` | `/run/thala-rehearsal-<run>/` |
| 服務名稱 | `thala-default.service` | `thala-rehearsal-<run>.service` |
| UID 範圍 | 通過檢查的正式範圍 | 另一段通過檢查的範圍 |
| proxy 埠 | 正式設定值 | 另一個通過檢查的埠 |
| repo、DB | 正式資料 | 獨立 clone 與全新 DB |
| 憑證來源 | 正式列名來源 | 獨立同步的彩排來源 |

其餘條件保持一致：

- runtime 與 Core release identity。
- 系統相依檢查。
- capability、權限、tmpfs 與監管設定。
- 工具鏈、vendor、harness 版本。
- 資源設定、網路保護及 doctor 規則。
- owner 選定的 §5.4 方案。

非預設前綴驗收必須包含 §5.2 的 wrapper 測試。全域預設工具存在時，也不能改執行另一份 runtime。

同 UID 彩排計入 X7（owner 12-16 Q32）；UID 彩排移 M7；A-INT 直接部署彩排在 gb10 主機以獨立 instance 執行（Q33）。

root 與系統保護測試只在拋棄式環境執行。不得使用正式主機作測試夾具。

## 10. 測試矩陣與 CI 歸屬

### 10.1 現有入口

現有 workflow 包含：

- `linux` 的 workspace、test-support、root-mode 與 Windows cross-check。
- `container` 的 image 建置、`wp4a1.sh` 與 `wp8.sh`。
- 依事件或 `ci:windows` 條件觸發的 `windows`。

依據為 `.github/workflows/tests.yml:31–35、81–110、145–153、186–188、254–261、285–319`。

### 10.2 設計後矩陣

| 測試群 | 適用部署 | `.github/workflows/tests.yml` 歸屬 |
|---|---|---|
| 路徑、設定產生、模式與 doctor | 兩種部署 | `linux` 普通及 test-support 測試。 |
| Core promotion、schema、備份與還原 | 兩種部署 | `linux` 參數化測試，`container` 驗接線。 |
| §5.4(a) 的 env、可信 gate 及未覆寫時的實際併行數 | 兩種部署，含 Local 同 UID | `linux` 跑 Local job，`container` 跑 Container job。 |
| §5.4(b) 的逐 job CPU 配額，僅選 (b) 時執行 | 兩種部署；同 UID 另驗證條件不足時拒絕 | `linux` 在拋棄式委派環境執行，`container` 在專用 cgroup v2 環境執行。 |
| UID 租約、objects、憑證、candidate-test | 兩種 UID 部署 | `linux` root-mode 跑 Local，`container` 跑 Container。 |
| Codex 出貨表、設定檔與 `CODEX_HOME` | 兩種部署 | `linux` 與 `container` 使用同份出貨 JSON。 |
| wrapper 非預設前綴及錯誤全域工具 | 兩種部署 | `linux` 打包回歸，`container` 驗 image 接線。 |
| UID 碰撞與外部資源不受影響 | 直接部署 | `linux` 的獨立 direct root-mode 步驟。 |
| 安裝器產生設定後的同 UID 啟動 | 直接部署 | `linux` 非 root 與 daemon 整合測試。 |
| systemd、tmpfs、共用 run、cgroup、主機規則與日誌 | 直接部署 | `linux` 的拋棄式 systemd 環境，包含主機 health 與突發日誌完整性。 |
| image、Docker volume、唯讀 rootfs、tini PID 1 | 容器部署 | `container` 既有 driver。 |
| DNS 延遲恢復與跨刷新週期 | 兩種部署 | `linux` 可控時間回歸，`container` 驗實際接線。 |
| 從零安裝到 smoke | 兩種部署 | `linux` direct driver、`container` 容器 driver。 |
| 升級、migration、退回及恢復派工 | 兩種部署 | `linux`、`container` 各執行一次。 |
| Windows 編譯及既有回歸 | Windows | 保留 cross-check 與 `windows` 工作。 |

systemd 測試必須真正執行服務與掛載。外層可用拋棄式環境，但其中 Thala 必須以 `Local` 安裝。

M6 不新增 Windows 直接部署端到端驗收，依據為 `docs/m6-spec.md:648`。

### 10.3 沿用與防止漏跑

UID 共用契約從既有 fixture 參數化，不複製整套斷言。

沿用入口包括：

- `T/uid.rs:1526` 的 `m4_wp8` 群組。
- `T/uid.rs:2311–2336` 的正式 DB、socket 與 release 指標拒絕。
- `T/release.rs:731–919` 的 migration 與回退。
- `T/release.rs:2488–2561` 的維護鎖。
- `docker/tests/wp8-required-tests.txt:1–23` 的必要清單。

必要測試群逐一檢查：

1. 至少列舉到一個預期測試。
2. 名稱與實際結果一致。
3. 沒有忽略必要測試。
4. 失敗與逾時保留非零結果。

沿用 `.github/workflows/tests.yml:206–234` 的計數方法。

腳本回歸接入 `scripts/gates.sh`，不另做本機 gate 入口，依據為該檔 `:32–59`。

fake harness 證明接線與故障處理。真實 harness 的隔離證據仍由彩排提供。A3-13 依 owner 選定的方案收證；缺少該方案要求的實測時，矩陣必須顯示未完成。

## 11. A-R1～A-R13 驗收對照

| 需求 | 設計落點 | 完成證據 |
|---|---|---|
| A-R1 同一 release 支援兩種部署 | §5、§9、§10 | 同一 digest 產物各完成安裝與 smoke。 |
| A-R2 UID 優先與同 UID 退路 | §3.1–3.4 | UID 成立、碰撞退路完整啟動、doctor 與授權撤回測試。 |
| A-R3 UID 專屬與安全回收 | §3.6–3.7 | 帳號、程序、檔案及容器碰撞測試，外部資源不變。 |
| A-R4 安全條件 | §4 | 適用負面測試通過，PID、網路及日誌差異取得裁決，突發日誌無限流缺漏。 |
| A-R5 最小特權 | §3.1、§4.1、§6.3 | 六項能力逐項驗證，無通用 root 入口。 |
| A-R6 設定推導路徑 | §3.5、§5.2、§7 | 非預設前綴端到端通過，預設位置的另一版本不被使用。 |
| A-R7 行程監管 | §6.1–6.2 | C8 四種情境及孤兒收取測試。 |
| A-R8 操作入口對等 | §6.3–6.4、§8 | 主機正式 health 讀到服務故障閂，並通過兩種部署的操作與恢復派工驗收。 |
| A-R9 憑證鏈 | §3.3–3.4、§7 | UID 來源、快取、授予撤銷與 HOME 拒讀證據。 |
| A-R10 CLI 與工具鏈 | §5 | 真正 CLI 來自指定產物，共享工具不可寫，不依賴操作者 HOME。 |
| A-R11 升級與退回 | §5.5、§8 | metadata 一致、migration、備份還原、恢復派工及非備份檔保留。 |
| A-R12 自我開發邊界 | §3.3、§7、§10 | UID candidate-test 無法讀正式 DB、連 socket 或改 release 指標。 |
| A-R13 doctor 與健康 | §6.4、本節 | 區分失敗、不適用與待查，並通過主機故障閂、DNS 恢復及跨週期測試。 |

#32 另依 §5.4 與 A3-13 驗收，不擴寫 A-R1～A-R13 的原始內容。

doctor 至少輸出：

- 部署種類。
- 實際隔離模式。
- 退路原因。
- UID 範圍檢查結果，含安裝時明列排除的掛載點。
- 各安全檢查的適用性、結果與證據時間。
- 同 UID 模式的 provider 停用原因。
- 選 §5.4(b) 時的 CPU 配額可用性及派工阻擋原因。

| 狀況 | 顯示 |
|---|---|
| UID 隔離成立 | `直接部署；隔離模式：UID 隔離` |
| 退為同 UID | `直接部署；隔離模式：同 UID；原因：<原因>` |
| 同 UID 的隔離豁免 | `不適用：owner 已接受的同 UID 隔離差異` |
| owner 已接受的差異 | doctor 明細以 `accepted:` 開頭，文字輸出顯示 owner 已接受；`doctor --strict` 不拒絕。 |
| 必要檢查失敗 | `失敗：<原因>` |
| 尚未完成查證 | `待查：<原因>` |
| 尚待差異或方案裁決 | `待裁決：<項目>` |

同 UID 模式顯示 degraded。UID 專用檢查不得顯示通過。

Docker API 在同 UID 下依 Q31 歸為 owner 已接受；判斷金鑰保護及證據一致性不得標為不適用。`ship_required` gate 的證據在受管同 UID 部署採信，屬於 owner 已接受的差異（2026-12-23 Q53，`docs/m6-spec.md` §11.2）。必要檢查失敗或待查時保留相關 launch 阻擋。

## 12. 拆成 claim 的建議

以下列功能檔與測試入口。實作 claim 另依 `CLAUDE.md` 補 changelog fragment 與 Unreleased entry。

會改相同型別或檔案的 claim 依序進行。A3-13 依 owner 裁決選擇實作範圍，不新增工作線。

| Claim | 目標與影響檔案 | 驗收 |
|---|---|---|
| A2-1 路徑推導 | `D/config.rs`、`docker/generate-default-config.py`、設定產生測試。 | ① 非預設前綴全部正確。<br>② Container 預設相容。<br>③ 三種模式共用產生規則，沒有第二份產生器。 |
| A2-2 init 路徑注入 | `thala-init/src/main.rs`、既有測試、`D/cli_m4/health.rs`。 | ① daemon、config、run 可注入。<br>② 容器預設及健康語意不變。 |
| A2-3 release 與 probe 路徑 | `D/release_seed.rs`、`D/isolation_run.rs`、對應測試。 | ① Local 不使用預設 `/opt/thala`。<br>② probe 或 builtin identity 不符時拒絕。 |
| A2-4 判斷服務路徑 | `D/judgment_provider/key.rs`、`jev.rs`、`scan.rs`、對應測試。 | ① 非預設來源與快取可用。<br>② 掃描涵蓋實際機密及工作區。 |
| A3-1 UID 配置與歸因 | `D/config.rs`、`judgment_provider/runtime.rs`、`trial_sampler.rs`、對應測試。 | ① 服務不使用固定主機 UID。<br>② 外連樣本依配置歸因。 |
| A3-2 UID 專屬性 | 新增 `D/deployment.rs`、daemon 入口、direct 測試。 | ① 各類碰撞均不用該範圍。<br>② 盤點不完整不能宣稱專屬。 |
| A3-3 完整同 UID 退路 | daemon 入口、`D/config.rs`、既有產生器、judgment runtime、`T/uid_daemon.rs`。 | ① 以產生器設定完成一次 UID 碰撞後的非 root 啟動及 doctor 查詢。<br>② 設定、來源、快取及 run 權限均可用，空來源也可啟動診斷。<br>③ 判斷金鑰仍不可讀，provider 停用。<br>④ 無同 UID 授權不 launch，Container 不退路。 |
| A3-4 共用布局 | `D/layout.rs`、`D/db.rs`、`T/trust.rs`。 | ① Local UID 的 DB 與 repo 權限合格。<br>② 不修復或接管外部及被替換資料。 |
| A3-5 租約與回收 | `D/uid_lease.rs`、`D/launch.rs`、`T/uid.rs`。 | ① Local UID 使用租約。<br>② 外部資源不變，清理失敗不釋放。 |
| A3-6 憑證生命週期 | `D/cred_grant.rs`、`D/cred.rs`、`D/schedule.rs`、對應測試。 | ① Local UID 有授予、撤銷與重試。<br>② 來源變更及移除不能保留錯誤認證狀態。 |
| A3-7 object 與 harvest | `D/worktree.rs`、`D/wrapper.rs`、`D/harvest.rs`、`T/uid.rs`。 | ① job 只能寫自己的 object。<br>② 損壞 object 或缺少證據不能成功收取。 |
| A3-8 候選與 harness 執行域 | `D/launch.rs`、`D/gate_runner.rs`、`D/harness_config.rs`、`harness/codex.json`、`T/uid.rs`。 | ① candidate 使用獨立 HOME、state、socket，不能接觸正式可寫狀態。<br>② 同份出貨 JSON 在 Local UID、Container 都產生預期設定。<br>③ 實際 launch 環境具有正確 `CODEX_HOME` 與 auth 接線。 |
| A3-9a 共用產物與 schema metadata | `docker/Dockerfile`、`docker/build.sh`、daemon 入口、打包回歸測試。 | ① 雙部署使用相同 binary digest。<br>② schema metadata 來自該 binary，移除寫死 label。<br>③ label、產物、builtin 契約矛盾時拒絕。<br>④ 正式產物不含 test-support 或憑證。 |
| A3-9b wrapper 可搬移 | 三個 `docker/harness/*-wrapper.sh`、打包回歸測試。 | ① 預設工具位置不存在仍可執行。<br>② 預設位置放另一版本時仍執行指定產物。<br>③ 經 daemon 接線驗證真正 CLI identity。 |
| A3-10 直接部署監管 | a3direct-export：runtime 匯出與 tini；a3direct-unit：user unit、安裝腳本及監管整合測試。 | 同 UID 的 daemon 重啟、整體停止與重啟、user journal 驗收及測試環境依 §0.4；原 UID system unit 版移 M7。 |
| A3-11 系統安全條件 | a3sameuid-sec：user unit、`D/deployment.rs` 與同 UID 適用項測試。 | 驗證非 root、NoNewPrivileges、資源限制及 §0.4 的 run 布局；原 UID 隔離與 root 驗收移 M7。 |
| A3-12 Docker API 防護 | doctoraccept-a：doctor 與 ack 測試；a3dockerct 移 M7。 | 同 UID 依 Q31 將 Docker API ack 顯示為 owner 已接受，strict 通過；原 UID 阻擋及負面測試移 M7。 |
| A3-13(a) 合作式上限 | `D/gate_runner.rs`、`D/wrapper.rs`、job 回歸測試、gate 回歸測試。 | ① 實際 job 的兩個環境值固定為 8，合併來源不能改掉。<br>② 可信 gate 的參數缺少時補 8、顯式 1～8 保留（例如 `--test-threads 1`）、超過 8 拒絕。<br>③ 未覆寫時，實測 Cargo 編譯工作及 libtest 測試工作的併行數。<br>④ Container、Local UID、Local 同 UID 都通過；agent 刻意覆寫依共同限制與審查處理。 |
| A3-13(b1) 硬性 CPU 配額，僅選 (b) 時新增 | 新增 `D/cgroup.rs`、`D/platform/unix.rs`、`D/uid_lease.rs`、cgroup 整合測試。 | ① 沿用 (a) 的環境與 gate 接線，job 執行前已加入 `cpu.max=800000 100000` 的 cgroup。<br>② 顯式要求 16 及並行命令時仍受 CPU 頻寬限制，後代不能修改或逃出。<br>③ daemon 重接、取消與回收正確，不誤清其他 job。 |
| A3-13(b2) cgroup 部署接線，僅選 (b) 時新增 | direct unit、direct 安裝腳本、`CTL/common.sh`、部署整合測試。 | ① Local 與 Container 都取得本部署專用的 CPU controller 子樹。<br>② 不使用 privileged 或可寫的整個主機 cgroup 掛載。<br>③ 同 UID 無委派或無受保護管理入口時，daemon 可診斷但拒絕派工。 |
| A4-1 服務操作 | `thala-ctl`、`CTL/common.sh`、`up.sh`、`down.sh`、操作測試。 | ① Local 啟停不呼叫 Docker。<br>② 正常停止先 Drain，忙碌或逾時不強停。 |
| A4-2 資料操作 | `CTL/sync-creds.sh`、`sync-skills.sh`、`seed-repo.sh`、`restore-backup.sh`、操作測試。 | ① 依模式原子同步，布局契約一致。<br>② 還原拒絕運作中或 identity 不符來源。 |
| A4-3a doctor 狀態 | `D/cli_m4/health.rs`、`D/cli.rs`、`D/harness_config.rs`、對應測試。 | ① 顯示實際模式與退路原因。<br>② 失敗、待查、不適用及待裁決不混淆。 |
| A4-3b 健康恢復與主機接線 | `D/cli_m4/health.rs`、`D/container.rs`、`D/schedule.rs`、`D/storage_fault.rs`、健康整合測試。 | ① DNS 延遲後恢復，狀態能依成功結果更新。<br>② 跨刷新週期不誤報，真正停止或寫回失敗仍報錯。<br>③ Local UID 與同 UID 的服務故障閂，能從主機正式入口讀到並正確回報。<br>④ 雙部署實際接線通過。 |
| A4-4 磁碟與保存 | `CTL/disk-guard.sh`、`D/disk.rs`、`D/retention.rs`、對應測試。 | ① 取樣使用設定路徑。<br>② 低水位停止新 launch，清理與收取繼續。<br>③ 日誌按 owner 裁決後契約驗證大小、數量及輪替。<br>④ 經實際服務輸出的突發訊息在容量門檻內完整保存。 |
| A5-1 Core release | `D/release.rs`、daemon 入口、`T/release.rs`。 | ① Local 檢查 manifest 與現役 identity。<br>② 相容切換保留 job，migration 必須排空。 |
| A5-2 runtime 升降級 | 共用操作腳本、`CTL/upgrade-image.sh`、`rollback-image.sh`、操作回歸及端到端測試。 | ① 共用等待與 schema 判斷，矛盾 metadata 在停止前拒絕。<br>② 舊版不支援時還原相符備份，非 M5 不被 M5 專屬檢查擋住。<br>③ 無其他阻擋時升級後可實際派工。<br>④ 不解除其他 gate 或 identity 已變的 Drain。 |
| A5-3 備份回收 | `D/release.rs`、`T/release.rs`。 | ① 實際 migration 只回收已識別備份。<br>② 非備份檔、symlink 及被引用備份保留。 |
| A6-1 CI 接線 | `tests.yml`、既有 fixture driver、direct driver、workflow 測試。 | ① 各部署在適當環境執行。<br>② 必要測試列舉與結果一致，沒有忽略。 |
| A-INT 雙部署彩排 | direct runbook、容器 runbook、雙部署端到端 driver。 | gb10 主機使用獨立 instance、獨立 user unit 與真實 harness 彩排同 UID 及容器部署；各完成安裝、smoke、migration、升級與退回，保存健康恢復、恢復派工及 identity 證據。UID 彩排移 M7。 |

選 (a) 時，A3-13 到合作式方案的實測完成為止。選 (b) 時，沿用相同環境與 gate 修改，再完成 b1、b2；不得把 (a) 的證據當成 CPU 配額證據。

A3-11 的 PID 邊界、A3-12 的網路邊界，以及日誌驗收須依 §13 裁決完成。

A-INT 完成後才整理最終 runbook。文件不得將靜態檢查、fake harness 或未執行測試寫成正式證據。

## 13. 需要 owner 裁決的事

| 要裁決的事 | 作者建議 | 不採納建議的代價 |
|---|---|---|
| #32 的強制程度採 §5.4(a) 合作式上限，或 (b) 逐 job 硬性 CPU 上限。 | 採 (a)，固定 job 環境與可信 gate 參數為 8，移除預設用滿核心的來源。 | 選 (b) 須新增逐 job cgroup 管理、雙部署委派及回收接線；同 UID 無合格管理入口時不能派工。 |
| UID 隔離的直接部署是否接受主機 PID namespace。 | 接受以 UID、程序 identity、部署 cgroup 及受限回收替代，並保留 metadata 可見性的差異。 | 須補私有 PID namespace 的啟動與重接設計，重驗程序探索、孤兒收取及 C8。 |
| UID 隔離的直接部署是否接受共用主機網路。 | 接受部署身分限定的主機規則及真實 job 負面測試，daemon 不取得 `NET_ADMIN`。 | 須補私有網路 namespace、DNS 與 judgment proxy 接線，相關 claim 要等待新設計。 |
| 外層日誌是否接受 §4.2 的 journald 保存語意。 | 接受獨立 namespace 與容量設定，承認格式及活動檔清除語意不同於 Docker 50 MiB×5；限流依設計停用。 | 須補整個 runtime stdout、stderr 的嚴格五份輪替，包含 init 輸出，既有單份 `.1` 不能直接沿用。 |

A1 要裁決的是強制程度及其適用條件，數字維持 8。同 UID 退路布局、wrapper 路徑、Codex 出貨資料及 schema metadata 來源繼續由本設計承接。

## 14. 審查處置（第 1 輪）

本表保留處置沿革。A1 的 r2 方案由 r3 的 §5.4 及第 2 輪處置取代。

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| A1 | r2 處置已取代 | §5.4、§10、§12、§13 | r3 依主 agent 指示，改將強制程度列為 owner 的範圍裁決。 |
| A2 | 採納，第二輪確認到位 | §3.5、§5.2、§9、§12 A3-9b | 三個出貨 wrapper 確有固定路徑，改從自身產物定位並驗證非預設前綴及錯誤全域版本。 |
| A3 | 採納，第二輪確認到位 | §7、§10.2、§12 A3-8 | Codex 的資料過濾確會跳過 Local，將出貨 JSON 與實際設定、環境接線納入同一驗收。 |
| A4 | 採納，第二輪確認到位 | §3.1–3.4、§4.3、§12 A3-3 | 憑證同步錯誤會中止啟動，因此補齊非 root 可用布局並維持判斷金鑰隔離。 |
| A5 | 採納，第二輪確認原項到位 | §4、§6.1、§12、§13 | 明定真正 tmpfs，撤回日誌等效宣稱；本輪另以 A7、A8 補齊接線。 |
| A6 | 採納，第二輪確認到位 | §5.5、§6.4、§8.2、§12 | 沿用既有 claim 補入 schema 一致、DNS 恢復、跨週期刷新及升級後安全恢復派工的驗收。 |

## 15. 審查處置（第 2 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| A1 | 依主 agent 決定改為兩案送裁決，作者建議 (a) | §2、§5.4、§9–§13 | 強制程度屬需求範圍，合作式設定可先移除預設用滿核心的來源，硬性方案則須新增逐 job cgroup 管理。 |
| A7 | 查證成立，採納 | §3.3–3.4、§4.1、§6、§7、§10–§12 | 私有 tmpfs 會讓主機讀不到服務故障閂，改用共用的受管 run 目錄並驗證正式主機入口。 |
| A8 | 查證成立，採納 | §4.2、§6.1、§10–§13 | journald 與 unit 都可能限流丟訊息，明定停用並補容量門檻內的突發訊息完整性驗收。 |

## 審查處置（第 3 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| A9 | 採納 | §5.4(a)、§12 A3-13 | 上限是「最多 8」：缺少時補 8、1～8 保留、超過 8 才拒絕，不拒絕合法的低併行 gate。 |

## owner 裁決（2026-12-05）

§13 的四項全部照作者建議裁決（原話在編排目錄的裁決紀錄）：

1. #32 採 §5.4 的 (a) 合作式上限。A3-13 依 (a) 的驗收實作；(b) 不做。
2. UID 隔離的直接部署接受共用主機 PID namespace。
3. UID 隔離的直接部署接受共用主機網路，以部署身分限定的主機規則與真實 job 的負面測試限制。
4. 外層日誌接受 §4.2 的 journald 保存方式。


## owner 裁決（2026-12-16）

- Q25：交接在 gb10。
- Q30：正式直接部署採非 root 同 UID，接受 consumer 可讀 DB。
- Q31：owner uid 1000、Docker API ack 與 doctor 已接受；NoNewPrivileges，專屬帳號加固移 M7。
- Q32：UID 隔離完整重驗與 UID 彩排移 M7，同 UID 彩排計入 X7。
- Q33：gb10 以獨立 instance、user unit 與真實 harness 進行 A-INT。
- Q34：a3dockerct 移 M7。
- Q23 更正：退回還原升級前自動備份，放棄換版後資料；整套重裝為最後手段。
- Q13：記憶體 36g、不另給 swap，pids 4096。
- Q12：job_task_limit=400 僅作用於租約 UID，同 UID 無作用。
