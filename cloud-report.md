# m5-fault-gate r20 雲端報告（WP17-11b）

- 基準 HEAD：`9c2a6013012e34ecc8374750be5ce3dd285fd73b`（核對相符）
- 產出 commit：`ff33d9cd08b19fb95b023c886d682cd6396ed9cb`，已推送到 `wt/m5-core/m5-fault-gate`
- 改動檔案（只限本項列出者）：`docker/tests/m5_fault_gate.py`、`docker/tests/m5_trial_driver.py`、`docker/tests/m5_fault_gate_regressions.py`。`docker/tests/m5.sh` 掃描後不需修改。未改任何 Rust、changelog 或 docs。

## 做了什麼

### (1) `m5_fault_gate.py host()` 改為真的執行
- `shutil.which("docker")` 找不到時印 `FAIL F-INJ-13 …: 找不到 docker`，回 1。
- 以 `docker image inspect <release>` pin image：要求 `thala.flavor` label 非空（與 m5.sh 相同），id 必須符合 `sha256:<64 hex>`；之後以 image id 執行，不用可變的 tag。
- 啟動一次性容器：`docker run --rm --name thala-m5-f-inj-13-<隨機> --network none --read-only --user thala-core --cap-drop=ALL --security-opt=no-new-privileges --entrypoint python3 <image-id> -I -c <本檔原文> inside --case F-INJ-13`。entrypoint 改成 python3，image 原本的 tini → thala-init → Core 不會啟動，所以容器內 Core 不在。本檔以 `-c` 傳入，不需 bind mount（沿用 wp14.py `verify_runtime_base` 的 `python3 -c` 作法）。
- 判定：退出碼必須為 0，且 stdout 恰好一行 `OK F-INJ-13 inside`，兩項都成立才 PASS；非 0、沒有這行或這行重複、啟動失敗（125）、逾時（`CONTAINER_TIMEOUT_S`=120）、docker 無法執行，一律 FAIL 並回 1。
- 清理：容器一旦啟動，`finally` 一律 `docker rm -f <name>`（`No such container` 視為已清除），清理失敗時即使 inside 成功也判 FAIL。SIGTERM 轉成 KeyboardInterrupt，確保仍會清理（wp14.py 作法）。docker 只拿到過濾後的環境變數，HOME 指向暫存目錄，結束後刪除（wp14.py 作法）。

### (2) 掃描容器案例入口：未執行實際檢查就 PASS 或回 0 的路徑
| 位置 | 原行為 | 改為 |
|---|---|---|
| `m5_fault_gate.py host` | 只檢查參數非空就印 PASS、回 0 | 見 (1) |
| `m5_fault_gate.py inside` | 只自己以唯讀方式讀 sqlite，從未呼叫產品的 status／doctor，卻輸出 `degraded: true`、`doctor_marker=absent`，回 0 | `FAILED F-INJ-13 not_implemented mode=inside`，回 4 |
| `m5_fault_gate.py status`／`doctor` 子命令 | 模擬產品 CLI，輸出假的降級結果，回 0 | `FAILED F-INJ-13 not_implemented mode=status/doctor`，回 4 |
| `m5_trial_driver.py --fake` | 旗標被接受但沒有作用：trial／rehearsal 會呼叫真的 thala-ctl 後回 0 | 呼叫 thala-ctl 之前就 `FAILED --fake 離線模式尚未實作`，回 4 |
| `m5_trial_driver.py --mode fault` 的佔位情境（INJ-01～10 全部） | 輪詢 status 120 秒後寫 NOT_COUNTED 紀錄，回 3（「precondition 未滿足」並非事實；屬於未實作） | 不呼叫 thala-ctl、不寫 evidence，`FAILED INJ-nn 情境尚未實作`，回 4。已 patch 實作的情境不受影響，F-INJ-12 的 NOT_COUNTED 路徑照舊 |
| `m5.sh` 調度表 | `__UNIMPLEMENTED__` 印 FAILED 並回 4；`--rc-subset` 回 4；只有 F-INJ-13 會走到 host | 不需修改（F-INJ-13 經由 host 修正）；已加回歸測試守護 |
| `m5_trial_driver.py` rehearsal／trial（未加 --fake） | 觀測後回 0 | 不改：依 S-13 這兩個模式只觀測，不是檢查案例，也不會印 PASS |

### (3) 離線回歸（`m5_fault_gate_regressions.py`，新增 13 個測試，總數 27）
在暫存目錄建立假 `docker`，以 PATH 前置；它會記錄 argv、HOME，並模擬仍存活的容器。沒有任何測試會執行真 docker；docker 不存在的案例使用空的 PATH。
- host：inside 成功 → PASS，並檢查 pin id、entrypoint 不是 thala-init、`-c` 帶入的是本檔原文、清理順序、HOME 已隔離並刪除；inside 失敗 → FAIL 且非 0；退出碼 0 但沒有成功行（或成功行重複）→ FAIL；docker 不存在 → FAIL 且非 0、沒有任何呼叫；啟動失敗（125 且容器殘留）→ FAIL 且無殘留；逾時 → FAIL 且容器已移除；image pin 失敗、缺 flavor、id 異常 → FAIL 且不啟動容器；清理失敗 → FAIL。
- inside／status／doctor：即使 state db 可讀，仍回 4 並輸出 not_implemented，不出現 PASS、OK 或 degraded。
- trial driver：三種 `--fake` 組合、十個佔位情境都回 4、沒有 thala-ctl 呼叫、沒有 evidence。
- m5.sh：F-INJ-13 只在 inside 成功時 PASS；調度表中其餘每個 F 碼都回 4，輸出 `FAILED <case> not_implemented`，也不啟動容器；`--rc-subset` 回 4。

紅燈紀錄（先寫測試、再實作）：修正前跑一次 27 個測試，失敗 29 個（含 subTest）。例如 host 類 `AssertionError: 0 == 0`（未執行就回 0）、`Lists differ: [] != [['image','inspect'],['run','--rm'],['rm','-f']]`；inside/status/doctor `0 != 4`；`--fake` 為 `0 != 4`／`3 != 4`；佔位情境 `3 != 4`；m5.sh F-INJ-13 `['run','--rm'] not found`。實作後全綠。

## 驗收命令結果
- `python3 -m py_compile`：m5_fault_gate.py、m5_trial_driver.py、m5_fault_gate_regressions.py、m5_gc_readback.py 全部 OK（bytecode 導到暫存目錄，repo 內沒有留下 `__pycache__`）
- `bash -n docker/tests/m5.sh`：OK
- `python3 -I docker/tests/m5_fault_gate_regressions.py`：27 個測試 OK，約 8 秒；在 repo 根目錄與 `/` 各跑一次，加上重複執行，共 4 次全綠
- `cargo fmt --check`：OK（健全性檢查）
- 沒跑的項目：clippy（含 test-support 與 Windows target）、cargo test、windows gate。原因：子任務驗收寫明「本項不改 Rust，不需跑 cargo」，本次 diff 也只有 `docker/tests/*`。真 docker 實跑依指示交給編排者實機驗收。
- R-21：diff 掃描未發現個人路徑、帳號或 token 字面。

## spec_gaps
1. **描述與現況不符**：子任務要求「依 `docker/tests/m5.sh` 既有慣例（image 啟動、volume、使用者、清理）」，但 m5.sh 只有 image label pin 與 F 碼調度，沒有容器啟動、volume、使用者或清理的慣例。我改用 repo 既有的作法：thala-ctl `restore-backup` 的一次性容器（`--rm --network none --read-only --user thala-core --entrypoint`）、wp14.py 的 `--name` 命名、`rm -f` 清理、SIGTERM 處理、HOME 隔離，以及 `python3 -c`。沒有新增其他參數。若編排者要求別的慣例，請裁決。
2. **F-INJ-13 的實際檢查尚未實作**：產品 `thala status`／`doctor` 在 Core 不在時降級的檢查，需要 (a) 有 state 的情境前提，也就是 runtime 曾運行、Core 被 kill，依 §11.3 屬於 INJ-01 注入期間，而 trial driver 的情境本體尚未交付；(b) 一次性容器目前沒有 state volume，也沒有 bootstrap，這部分需要編排者決定 state 的來源。因此實機跑 `m5.sh … --case F-INJ-13` 目前一定是 FAIL（inside 回 not_implemented），這是預期結果。
3. **產品缺口**：`status` 降級時有 `StatusView.degraded=true`，但 `doctor` 的唯讀 fallback（`cli.rs` `doctor_view`）沒有任何降級標示，`DoctorView` 也沒有對應欄位。§11.3／F-INJ-13 要求 status 與 doctor 都要標示；新增 pub 欄位屬 WP1 契約，本包不能自行加入。
4. m5.sh 已取得的 `m5_release_id` 沒有傳給 host，host 會自己再 inspect 一次。tag 在兩次 inspect 之間被改的可能性很低；本次沒有修改，是否改由 m5.sh 傳 id 請裁決。

## 未完成項目
- inside 的實際產品檢查與 state 前提（見 spec_gaps 2、3）
- `--fake` 離線模式，以及 INJ-01～10 的情境本體（後續子任務）
- 真 docker 實跑（編排者實機）
