# T1 coverage R50

cross-validation 依參數展開獨立 review stages，generate/select 展開 generator stages 並接通 selection Decision、派工、選模與 evidence criteria。R50 撤回 R47 的無 ship gate 適用性及結案停點，coverage 補 ship 授權與 integration AC 後走一般 ship／merge 到 Done，僅出貨勝出 candidate。store 恢復原狀，既有 gate、satisfy_until_done 與 Done 契約不變。無凍結、gate 定義、schema／migration 或 M1～M4 期望值變更。

T1 修正包（B～E）：Core 綁定缺漏的 Plan review subject；R53 Plan review 跳過 tier、保留 independent；gate failure findings 限 20 項／2KB 並做 m5 watch 敏感值 scrub，SemanticRepair prompt 依前次 builder candidate 帶入 gate／review findings；建立 UID worktree 時設定 sharedRepository=0640 與 Core group setgid，拒絕 symlink／外部 gitdir，不碰 C6 或量測路徑。

E 補強：明確 0640 模式下 Git 新建 object fanout 會清掉 setgid；Container 租約建立前預建 256 fanout 與 pack／info 的 Core group setgid 目錄，root regression 用 Core 實際解析 commit object。Local ownership 維持原路徑。
