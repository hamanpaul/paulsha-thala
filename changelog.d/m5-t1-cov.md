# T1 coverage R50

cross-validation 依參數展開獨立 review stages，generate/select 展開 generator stages 並接通 selection Decision、派工、選模與 evidence criteria。R50 撤回 R47 的無 ship gate 適用性及結案停點，coverage 補 ship 授權與 integration AC 後走一般 ship／merge 到 Done，僅出貨勝出 candidate。store 恢復原狀，既有 gate、satisfy_until_done 與 Done 契約不變。無凍結、gate 定義、schema／migration 或 M1～M4 期望值變更。

T1 修正包（B～E）：Core 綁定缺漏的 Plan review subject；R53 Plan review 跳過 tier、保留 independent；gate failure findings 限 20 項／2KB 並做 m5 watch 敏感值 scrub，SemanticRepair prompt 依前次 builder candidate 帶入 gate／review findings；建立 UID worktree 時設定 sharedRepository=0640 與 Core group setgid，拒絕 symlink／外部 gitdir，不碰 C6 或量測路徑。

E 補強：明確 0640 模式下 Git 新建 object fanout 會清掉 setgid；Container 租約建立前預建 256 fanout 與 pack／info 的 Core group setgid 目錄，root regression 用 Core 實際解析 commit object。Local ownership 維持原路徑。

E 真場補強：正式容器無 CAP_FSETID，root 直接 chmod 會靜默清除異 group 目錄的 setgid。建立時以既有隔離子程序的 root UID／目標 gid 設定並讀回驗證模式；不新增 capability，不改父程序 credentials 或量測。root regression 使用與正式相同的六項 capabilities，檢查私有 admin、object fanout、非空 commit、Core 解析與拒絕邊界。

E 範圍窄化：只對私有 Git admin／objects 保留 setgid；普通 checkout 目錄 0750，新增 0700 輸出仍為 0700。補相同 hardened capabilities 下先紅後綠 regression，不改 fixture／安全斷言或原始 cohort。

增量審查修正：PEM 從 BEGIN 到 END 整段遮蔽，未結束時遮蔽餘文，逐行 log 保留區塊狀態；涵蓋實際與跳脫換行，並補 AQ. 憑證。已採信 Resync lineage 的 candidate 與 ship Fail 回饋追溯最近 builder attempt，拒絕跨 claim／stage、較舊 attempt、未採信、斷鏈／循環及 imported 邊。合成資料 regression 同時檢查 findings 與完整 builder prompt。

ship 彩排追補：Core 以 sharedRepository=0640 形成 ship 的新 loose object／fanout 為 0440／2750，integration UID 因 Permission denied 令 F-CHD12 失敗。Container checkout 交付前收斂 approved shared object store 至 layout 0755／0444，不修改 gate、schema／migration 或私有 lease 隔離。以實際 Core UID 寫入與另一 gate UID 讀取的 regression 先紅後綠；同場 C 的下一 builder prompt 已含四個失敗測試名。

selector 真場追補：candidate ID → BuildId（comparison 為 left／right → BuildId）是 manifest 的語意綁定，不能當成 worktree 檔案路徑量測。launch 僅將本 claim／現行 spec 已採信且 digest 相符的 seed 從 filesystem seed map 排除；manifest 完整保留，未知 seed、其他 claim／spec、未採信、錯誤 BuildId 與一般工作輸入仍維持檔案量測／拒收。無 protocol／wire、schema／migration 或 gate 定義變更。

修復 builder 真場追補：CurrentCandidate 的 builder commit 寫入私有 attempt objects，普通 isolated Git 看不到 HEAD tree，令完成結果缺 BuildId 而只列 history。HEAD-tree 量測沿用已存在的 object_context／lstat 驗證與 timeout adapter，僅套 Container Builder；普通 gate、reviewer、Local 與實際 BuildId 計算／admission 不放寬。私有 commit 與 unsafe object tree 拒絕 regression 先紅後綠。
