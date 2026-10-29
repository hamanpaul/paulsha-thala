# m5-trial-gate r79 雲端報告（WP4 review7 #4：preflight 證據綁定凍結）

## 結論：停工（未提交、未推送 `wt/m5-core/m5-trial-gate`）

- 起點：`git rev-parse HEAD` = `07a09c55cb63cd58cd0833bacca79cd4dc553cf2`，與任務書相符。
- 觸發裁決本身寫明的停工條件：「若 preflight 檔如何進入容器（install 在容器內執行）在現有 thala-ctl 流程中無法取得，停工回報並提出最小方案」。查核結果是取不到（見原因 1）。另外還有兩個契約缺口（原因 2、3），都需要編排者裁決。
- 沒有改任何程式或測試，工作樹乾淨；本報告分支只多 `cloud-report.md`。

## 停工原因（逐條）

### 1. 現有 thala-ctl 流程沒有把 host `docs/m5-exit/` 送進容器的路徑（裁決明列的停工條件）

- 容器只掛 4 個 volume（`/state`、`/git`、`/claim`、`/releases`），另外唯讀 bind 三個 host 目錄：`$THALA_HOST_ROOT/{skills,creds,config}` → `/skills`、`/run/thala-cred-src`、`/etc/thala`（`scripts/container/thala-ctl.d/common.sh:87` `thala_ctl_mount_args`）。`m5-evidence` checkout 沒有掛進容器。
- `thala-ctl exec trial freeze install --file docs/m5-exit/freeze.json`（J14 原文）的呼叫路徑是 `exec.sh` → `thala_ctl_exec_mapped` → `thala_ctl_exec_user`（`common.sh:130` 的 `docker exec`，沒有 `-w`）。參數原樣交給容器內的 `thala`。runtime 各 stage 都沒有 `WORKDIR`（`docker/Dockerfile:47`、`:206` 起），所以相對路徑會解析成容器內的 `/docs/m5-exit/...`，而那裡不存在。
- `trial freeze install` 只有 `--file` 一個參數（`cli_m5/trial.rs:55`、`:213`），沒有 stdin 形式；`scripts/` 內也找不到 `docker cp` 或任何轉送 `--file` 的機制。
- `thala-ctl m5 preflight` 把證據寫在 host cwd 的 `docs/m5-exit/preflight-<ts>.json`（`m5.sh:656`～`:657`），容器內一樣讀不到。
- 後果：(i) 在 daemon 端「讀凍結檔同目錄最新的 `preflight-*.json`」本身做得出來，但實機上這個目錄根本不在容器裡（freeze.json、price-table.json、issues.json、signoffs.json 也有同樣的既有問題）。(ii) host hook 看到的 `--file` 是 host 路徑，容器 install 讀的是容器路徑，兩端無法保證讀到同一份 preflight 檔，digest 綁定就不成立。

### 2. preflight 證據檔沒有可比對的 build-id（「build-id 等於凍結 rc_build_id」無從判定）

- 證據檔就是 `ReadinessView` 的 JSON（`m5.sh` 的 `thala_ctl_m5_store_view`）。`ReadinessView` 只有 `checks` 與 `ready` 兩欄，且帶 `deny_unknown_fields`（`crates/thala-domain/src/trial.rs:166`～`:171`）。
- J13 在 J14 之前執行，當時還沒有 active 凍結。這時 `RcBuildId` 項固定是 `Note`，說明只帶 12 字元前綴（`尚未凍結 source_tree=<12> build_id=<12>`），不和草稿的 `rc_build_id` 比對（`crates/thala-daemon/src/cli_m5/trial_preflight.rs:191`～`:217`，用的是 `freeze` 而不是 `planned`）。
- 因此凍結前的證據檔沒有完整 build-id。只能去解析人讀的說明字串，那不是契約。要能比對，就得在 `ReadinessView` 加欄位，或為證據檔另訂格式。兩者都屬「新欄位／檔案格式」，依凍結規則應停工請裁決。

### 3. (ii) 需要改的檔超出本項列出的兩個檔，且裁決指定的宣告位置與規格現況不符

- ops.jsonl 的實際寫入者是 WP5 的 `scripts/container/thala-ctl.d/ops-log.sh`（payload 在 `:490`～`:498`），不是 `m5.sh`。
- 容器端驗鏈的 `cli_m5/ops.rs:177` `ops_action_hash` 把 payload 的鍵寫死。新增欄位時，必須「有值才放進 hash 的 JSON」，否則有值的那一列會判成 `ChainBroken`。
- 還要動 domain 的 `crates/thala-domain/src/intervention.rs:176`～`:188`，以及各處 `OperatorActionRecord` struct literal（`intervention.rs:1332`、`ops.rs:621`／`:632`，以及 tests）。
- `OperatorActionRecord` 的 code block 在 `docs/m5-spec.md` §4.4（約 L1393），不是裁決寫的 §4.3a（§4.3a 是子 claim）。
- hook 對 install 記的 command 是 `exec trial freeze`（`ops-log.sh:395`），不是 `exec trial freeze install`；只能靠旗標 `--file` 和 supersede（`--reason`）區分。

## 最小方案（供裁決）

1. **傳送（建議 A）**：沿用既有的唯讀 bind `$THALA_HOST_ROOT/config` → `/etc/thala`，不加 mount、不加 CLI 旗標。
   - J14 改成：owner 先把 `freeze.json`、`price-table.json`、`issues.json`、`signoffs.json` 放到 `$THALA_HOST_ROOT/config/m5-exit/`，再執行 `thala-ctl exec trial freeze install --file /etc/thala/m5-exit/freeze.json`。
   - `thala-ctl m5 preflight` 在 `THALA_HOST_ROOT` 有設定時，把同一份 `preflight-<ts>.json` 另寫一份到 `$THALA_HOST_ROOT/config/m5-exit/`（evidence 正本仍在 `docs/m5-exit/`）。
   - ops hook 只接受 `/etc/thala/` 開頭的 `--file`，並以固定對應換成 `$THALA_HOST_ROOT/config/`，在 host 讀到與容器同一份 bytes。
   - 兩個替代方案：B 加 `--bundle-stdin`，由 host 把整個目錄經 stdin 交付（新 CLI 旗標）；C 新增 evidence 目錄唯讀 mount（要改 `common.sh`、重建容器）。兩者改動都比 A 大。
2. **build-id 載體（建議）**：`ReadinessView` additive 加 `build_id: Option<BuildId>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`）。
   - preflight 從 HostFacts 的 `build_id` 填入（WP1 契約，§4.8 宣告）。
   - install 要求最新證據 `ready=true` 且 `build_id == Some(freeze.rc_build_id)`，否則 `REFUSED`，訊息指向 J13 `thala-ctl m5 preflight`。
   - 替代方案：preflight 凍結前改以草稿 `rc_build_id` 判 Pass／Fail。但這樣 install 端仍看不到實際 id，不建議。
3. **「最新」的判定**：兩端都用檔名 `preflight-YYYYMMDDTHHMMSSZ.json` 的字典序最大者，不用 mtime（複製會改 mtime）。
4. **ops 列**：
   - `OperatorActionRecord.preflight_digest: Option<String>`，加 serde default，None 時不序列化。
   - `ops.rs::ops_action_hash` 只在 Some 時放入該鍵（Python 端 `sort_keys` 同步）。
   - `ops-log.sh` 只在 `exec trial freeze` 且 pos[3]=`install`、`--file` 可對應時，計算該證據檔的 sha256；不記旗標值。
   - 舊列與 hash 鏈不受影響。
   - 要授權改 `ops-log.sh`、`ops.rs`、`intervention.rs`（WP5／WP1 檔）與 §4.4 code block。
5. **fixture（暫名，待列入 §12）**：
   - `m5_frz_install_requires_ready_preflight_matching_build`：無證據、`ready=false`、build-id 不符 → REFUSED，不寫列；正常 → OK。
   - `m5_ops_hook_freeze_install_records_preflight_digest`：install 列帶正確 sha256；supersede 與其他列不帶；hash 鏈驗證通過。

## spec_gaps

1. J14 的 `--file docs/m5-exit/freeze.json` 在現有容器流程讀不到 host 檔（含 price-table／issues／signoffs／preflight）。需要裁決傳送載體（建議方案 1-A）。
2. `ReadinessView` 沒有 build-id 欄位，凍結前 `RcBuildId` 只輸出 Note 加 12 字元前綴，無法支持「證據 build-id＝rc_build_id」。需要 WP1 additive 欄位，或另訂證據格式。
3. 裁決 (ii) 指的 §4.3a 應為 §4.4（`OperatorActionRecord` 的 code block）。
4. (ii) 需要授權改 `ops-log.sh`、`cli_m5/ops.rs`（hash 計算）、`thala-domain/src/intervention.rs`，以及各處 struct literal。這些不在本項列出的兩個檔內。
5. hook 的 command 粒度是 `exec trial freeze`（install 與 supersede 共用），digest 的掛載條件要以位置參數 `install` 判定，規格 §6.4 未寫明。
6. 裁決 (iii) 依指示不擴充報表／exit-gate 讀 ops.jsonl 的位置；需另記：報表目前不驗 `preflight_digest`。

## 驗收命令

- 全部**未執行**：本輪停工、沒有任何程式改動，所以沒有跑 fmt、clippy（含 test-support／Windows target）或測試 filter；也沒有建立非 root 使用者或安裝 mingw。
- 起點 commit 的 gate 狀態沿用 r78。

## 已完成／未完成

- 已完成：
  - 核對 HEAD；
  - 讀取規格 §1.6 J13／J14、§4.4、§4.8、§5.1、§5.2、§6.4 與相關程式；
  - 逐條查證上列事實，提出最小方案。
- 未完成：
  - 裁決 (i)（install 要求 ready preflight）；
  - 裁決 (ii)（ops 列帶 `preflight_digest`）；
  - 對應 fixture（先紅後綠）。
  - 這些都等上列 spec_gaps 1～4 裁決後再做。
