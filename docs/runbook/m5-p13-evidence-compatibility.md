# M5 v7 證據相容基準（P13）

新 freeze 使用 `control_group_schema_revision=m5-control-2`；歷史 v1 仍可讀，不能冒充新 v7 的完整 reviewer 證據。兩臂 builder／reviewer 的實際 raw、digest 與候選綁定已由 G5（c0d7bb7）交付。

升級及回滾候選都須具備 `thala.control-evidence=m5-control-2` image label 與對應 reader。SQLite schema 相同不代表證據相容；8ca66d9 不具此契約，不能直接列為 v7 的回滾候選。P13 不修改 SQLite schema、daemon protocol 或 monitor wire。

升級遇既有其他來源 Drain 時拒絕；只有本次新建的 Drain 才可由本次流程解除。capture container／IP 身分改變時持續關閘，保存失效收據，不透明接續。

G6（fc6611d）已交付：升級後保持排空，doctor＋rc-subset PASS 才開派；正常 rollback-image 保留最新量測 DB、只換 image，restore-backup 僅供災難恢復。正式 v7 仍須等完整彩排完成。

正式定稿前正常停止 capture；封存同一固定證據集中的 JSONL、兩份來源 stderr 與 `.integrity.json`，不得只取非空 JSONL。任何 invalid、時間缺口、hash 不符或身分漂移都保留並拒絕；舊 JSONL 不補造收據。

watch heartbeat 週期為 30 秒；包絡取樣完成後在下一個 30 秒 tick 重啟，單次外部呼叫 deadline 10 秒。低磁碟成功關閘後繼續監看；完整 J13 僅供安裝，watch 採運行期 judgment-status。

## 第二批入口與完整彩排準備

正式配套必須在新 freeze 前完成；不改既有凍結。先準備支援 `m5-control-2` 的初始 RC、相容回滾 RC 及對應 test image，保留不可變 image ID 與 build/source tree。`8ca66d9` 不自動合格。

pair-run：設定 `THALA_M5_EVIDENCE_DIR`、`THALA_M5_FROZEN_IMAGE=sha256:...`，以及同單位的 `THALA_M5_ENVELOPE_REMAINING`、`THALA_M5_THALA_RESERVE`、`THALA_M5_CONTROL_RESERVE`（後者含 reviewer）。透過最新 envelope status 核對；一次一臂，不與 X4 重疊。使用 `m5 pair-run --issue N --pair-of M --harness claude --model claude-haiku-5-5 --reviewer claude/claude-sonnet-5-5`；不得傳預填品質結果。依事前配對執行全部嘗試，至少五對有效。

升級／回滾的 subset：`THALA_M5_RC_RELEASE`、`THALA_M5_RC_TEST`、`THALA_M5_RC_BUILD` 必須指向當次候選；`THALA_M5_FAULT_DRIVER` 指向候選版本的 `docker/tests/m5_fault_gate.py`，`THALA_M5_EVIDENCE_DIR` 為結果目錄。`m5 rc-subset` 呼叫既有 driver 的 `rc-subset --release ... --test ... --release-id ... --test-id ... --build ...`；不可只提供前一 build 的成功檔。需要的 root／容器權限與 driver 原本相同。

定稿：`THALA_M5_EVIDENCE_DIR` 指向 evidence branch checkout 內的 evidence 目錄（可為子目錄），owner 簽註檔為 `signoffs.json`。私有 raw 必須在同層 `<evidence>.private-raw/`，host audit 下有 ops 與已正常停止的完整 capture。設定尚不存在的 `THALA_M5_FINAL_OUT`，執行 `m5 finalize`。wrapper 保留作者歷史、不新增 owner commit，完整掃描及 manifest 讀回成功後才建立交付目錄。需要 Docker cp／exec，這次沙箱未實跑。

新 v7 `command_map` 明列 `rollback-image` → `manual_git_fix`、`exec refresh`（不帶旗標的後備列）→ `manual_retry`、`exec refresh --forge` → 空 kinds（follow-up 讀回與限流探測的營運動作；最具體的旗標匹配優先）、`m5 finalize`／`m5 rc-subset` → 空 kinds（唯讀量測及輸出）；`exec trial envelope resume` → `manual_retry`、`upgrade-image` → `manual_git_fix`、內部 `up` → `manual_retry` 維持。旗標需依實際 argv 記錄。不可拿更新配套重新解讀舊 freeze 的 op。
