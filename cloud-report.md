# m5-fault-gate r21 雲端報告（WP17-11c：F-INJ-13）

- 起點 HEAD：`ff33d9cd08b19fb95b023c886d682cd6396ed9cb`（已核對相符）
- 產出 commit：`84554a297b63443ac01d4878bc8f5477c435ca42`（已推回 `wt/m5-core/m5-fault-gate`）
- 改動檔案：`docker/tests/m5_fault_gate.py`、`docker/tests/m5_fault_gate_regressions.py`（`m5.sh` 的 F-INJ-13 調度在 r20 已指向本模組，本輪不需改）

## 做了什麼

### host（`m5_fault_gate.py host`，只有 host 呼叫 docker）
照 `wp14.py` 的 host＋inside 結構，改掉 r20 以 `--entrypoint python3` 起一次性容器（Core 從未啟動）的做法：

1. `docker image inspect` 釘 image：必須 `thala.flavor=ci-release`，之後一律用 image id，不用 tag。
2. 建 4 個暫存 volume（state、git、claim、releases）。
3. 第一次開機：以 image 的正常入口（tini → thala-init → daemon → Core）、image 內建預設設定與 fake harness、`--network none --read-only --cap-drop=ALL`＋六項 capability、`no-new-privileges` 啟動；輪詢 `init-ready`（daemon-ready.json、builtin release、`thala health --quiet`=0）。全新 volume 的初始化由產品自己完成（同 wp14／J2）。
4. `docker stop -t 55`＋`docker rm`，再以一次性容器跑 `prepare`：確認 4 個 volume-set 標記都是 complete 且 key 相同，再以 Core UID 建受管 repo（`/git/repo`，一個 commit）。原因：Core 啟動時會 `GitCli::open(repo_dir)`，doctor 也要開 repo；沒有 repo 時 Core 起不來。
5. 第二次開機，輪詢 `core-ready`（另要求 Core 存活、`core-tick.json` 晚於 `core-runtime.json`）。
6. `docker exec` 執行 `pause`：照 `wp14b_cases.pause_core`，先以 Core UID 的連線取得 state.db 寫入鎖（BEGIN IMMEDIATE），再對 Core 與 daemon 送 SIGSTOP，確認兩者都是 `State: T` 後才 ROLLBACK 放鎖；任何一步失敗就送 SIGCONT 還原。
7. `docker exec` 執行 `inside`。
8. 一定清理：`rm -f` 主容器與 prepare 容器、`volume rm` 4 個 volume；清理失敗也算 FAIL。失敗時先印 `docker logs --tail 120` 再清理。
9. 保留 r20 的 fail-closed 性質：image pin、每個 docker 命令都有逾時、SIGTERM 也會清理、任何失敗回非 0；每一步都要剛好一行 `OK F-INJ-13 <mode>`，inside 還要剛好一個 `doctor_marker=absent|present`，否則 FAIL。PASS 行會帶 `doctor_marker=`。

### inside（root 進容器；產品 CLI 以 Core UID 執行）
- 前置：image 內有 fake harness；`core-runtime.json` 與 `daemon-ready.json` 指向的 pid 是 argv[0] 為 `thala-core`／`thala-daemon` 的程序，而且都在暫停狀態（否則 FAIL，也不呼叫 CLI）。
- 用一條唯讀連線先取 `PRAGMA data_version` 與 state.db 的 mtime。
- `thala --config … status --json`：必須退出 0、是 JSON 物件、`degraded` 是 `true`（布林）；之後 data_version 與 mtime 都不能變。
- `thala --config … doctor --json`：必須退出 0、回傳 DoctorView（含 `entries` 陣列）；DoctorView 目前沒有標示欄，所以記 `doctor_marker=absent`；如果以後出現 `degraded` 欄位，就必須是 true（`doctor_marker=present`）。之後 data_version 與 mtime 也不能變。
- 最後再確認 Core 與 daemon 仍在暫停中、pid 沒變。
- 沒有新增任何產品欄位，也沒有改 cli.rs／projection.rs。

### 離線回歸（`m5_fault_gate_regressions.py`，不執行真 docker）
- 假 docker 擴充成可模擬 volume、`run -d`、exec（依 mode 回應，可以依序回應）、stop、rm、rm -f、logs，並記錄現存容器與 volume。
- host 測試：完整 argv 序列（`image inspect`、4×`volume create`、boot、init-ready、stop、rm、prepare、boot、core-ready、pause、inside、2×`rm -f`、4×`volume rm`）；兩次 boot 都走正常入口、用 image id、4 個 mount 都在；就緒輪詢；就緒逾時；探測失敗、stop／rm／prepare／pause 各自失敗時後面的步驟都不會跑；inside 失敗；退出 0 但成功行缺少或重複、marker 缺少或重複；沒有 docker；boot 失敗；volume 建立失敗；逾時；image pin 失敗（含 flavor=prod）；清理失敗。每一案都斷言沒有殘留容器或 volume。
- 容器端測試：用假 `thala` 可執行檔、暫存 WAL state.db，並用 argv[0] 為 `thala-core`／`thala-daemon` 的假程序：
  - `degraded=false`、degraded 是字串、status 或 doctor 退出非 0、輸出不是 JSON、doctor 不是 DoctorView、status 或 doctor 寫入（data_version 變）、doctor 只改 mtime、量測中 Core 被恢復 → 全部 FAIL；
  - 全部條件滿足 → OK，並記 `doctor_marker=absent`；
  - Core／daemon 沒暫停、身分不符、缺 fake harness → FAIL，且完全不呼叫 CLI；
  - `pause` 會停住兩者且不寫入；拿不到寫入鎖時不會停任何程序；身分不符或已經暫停 → 拒絕；
  - `init-ready`／`core-ready` 的各個未就緒分支；
  - `prepare` 在 volume 標記不是 complete 時拒絕，repo 已存在時也拒絕。
- 先紅後綠：新測試對 r20 程式碼跑出 41 tests、failures=20、errors=10（例如 `AttributeError: … does not have the attribute 'STATE_DIR'`、PASS 行缺 `doctor_marker=absent`、argv 序列不符）；實作後全綠。
- 變異檢查（scratch 副本，未提交）：移除 14 項防護（degraded、data_version、mtime、doctor 退出碼、暫停前置、最後的暫停檢查、寫入鎖、只停 Core、成功行判定、volume 清理、跳過 pause、flavor pin、tick 檢查、volume 標記檢查），14 個都被測試抓到。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `python3 -m py_compile docker/tests/m5_fault_gate.py` | rc=0 |
| `bash -n docker/tests/m5.sh` | rc=0 |
| `python3 -I docker/tests/m5_fault_gate_regressions.py` | Ran 41 tests，OK |
| `cargo fmt --all -- --check` | rc=0 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0（已裝 `gcc-mingw-w64-x86-64`，windows target 由 rust-toolchain 安裝） |
| `scripts/gates.sh . windows`（check＋clippy） | rc=0 |
| `scripts/gates.sh . domain-deps` | rc=0 |

### 沒跑的項目
- `cargo test`：本項沒有改任何 crate（只改 `docker/tests/*.py`），依 4b 不必跑，`--workspace` 與 test-support 全套也沒跑，交給編排者本機以非 root 重跑。
- 容器實跑：依規定不得執行 docker。需由編排者跑 `docker/tests/m5.sh <ci-release image> <ci-test image> --case F-INJ-13` 並回填結果。
- cargo 以 root 執行：只做 fmt／clippy／check（只編譯、不跑測試），root 身分不影響結果，所以沒有另外建非 root 使用者。
- 執行紀錄：變異檢查那條命令因為我漏設 timeout，被 harness 自動移到背景執行（不是我主動用 run_in_background）；它自己跑完了（exit 0），沒有留下背景程序。

## spec_gaps

1. **「Core 不在」與 monitor 所在位置（需編排者裁決）**：monitor 是 thala-daemon 內的 thread（`thala-daemon.rs` 約 460～477 行），不在 Core 裡；CLI 只有在 monitor 請求失敗時才改走 SQLite 直讀並設 `degraded=true`（`cli.rs` 的 `status_view`／`status_fallback`、`doctor_view`）；monitor 自己回的 Status 一律是 `degraded: false`（`monitor/server.rs:815`）。所以照字面只對 thala-core 送 SIGSTOP 時，status 會從 monitor 拿到 `degraded=false`，doctor 也不是直讀；而且 daemon 還活著，會定期寫 DB（discovery、credential poll、disk sample 等），data_version 可能在量測期間變動。要同時滿足任務列出的三個斷言（degraded=true、doctor 直讀、不寫入），本輪的 `pause` 讓 Core 與它的 daemon（monitor 所在）一起暫停，手法沿用 pause_core。請裁決 D-27 的「Core 不在」是否包含 daemon：如果只指 Core，就需要改產品（例如 status／doctor 依 Core 存活與否降級，這屬於 cli.rs，不在 WP17 範圍）；如果包含 daemon，則本輪做法符合。
2. **doctor 的「標示」**：DoctorView 沒有降級標示欄（`projection.rs:587`），D-27 對 doctor 的「並標示」目前做不到；本案例依指示只斷言直讀成功並記 `doctor_marker=absent`，沒有自行加欄位。要補欄位屬新契約（WP1 等），不在本包範圍。
3. **doctor 是否真的直讀無法從輸出證明**：沒有標示欄時，輸出長得和 monitor 回的一樣。本案例的依據是：monitor 所在的 daemon 已暫停（已驗證 `State: T`），同一段時間內 status 也回報 `degraded=true`，依 `doctor_view` 的程式碼就一定走直讀。等標示欄出現後，可以改成直接斷言。
4. **兩次開機**：fresh volume 第一次開機時還沒有受管 repo，Core 會一直重啟（`GitCli::open` 失敗），所以照 wp14 改成「開機初始化 → 停止 → prepare 建 repo → 再開機」。規格沒有寫 F-INJ-13 的 repo 前置，本輪沿用 wp14 的既有做法。

## 未完成項目
- 容器實跑結果（待編排者回填）。
- spec_gap 1 的裁決；若裁定「Core 不在」只指 Core，F-INJ-13 會一直是紅的，直到產品改動，或改成同時暫停 daemon 的版本被核可為止。
