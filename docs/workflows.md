# 工作流程

每張 claim 依一種流程進行。送件檔的 `workflow` 決定用哪一種，送出後不能改。

| 流程 | `workflow` | 怎麼進行 | 最少 job 數 |
|---|---|---|---|
| 建置加審查 | `satisfy_until_done` | 規劃、建置、審查，未通過就修到通過 | 3 |
| 交叉驗證 | `cross_validation` | 同上，由 2 個不同的審查者各自審查 | 4 |
| 多案擇優 | `generate_select` | 依序做 3 個方案，另一個 agent 推薦，你選定後再獨立審查 | 6 |
| 兩兩比較 | `compare_tournament` | 依序做 2 個方案，比較後你選定，再獨立審查 | 5 |
| 各自產出再整合 | `multi_producer_integrate` | 每個子 claim 各自完成一部分，父 claim 整合後審查 | 3＋每個子 claim 3 |
| 拆成子 claim | `classify_children` | 同上，用在把複雜的 issue 拆開 | 3＋每個子 claim 3 |

- job 數是每一步都一次通過的情形，不含 gate。每次退回修復會多一次建置與一次審查。
- 所有流程都由你做最終核准。多案擇優與兩兩比較另外要回答「選哪一個」：
  - `next-step --claim <ID>` 的 `choices` 列出每個方案的 git ref、做法說明，以及擇優者推薦哪一個。
  - 用 `decide` 回答，檔案內容是 `{"select":{"candidate":"<candidate id>"}}`。可以不採用推薦。
- 選定的方案審查未過時，會從選定的版本接著修，不會重新挑選。

## 列出子 claim

後兩種流程要在送件檔的 `children` 列出至少兩個子 claim。以下搭配[送件授權範本](m7-repo-template.md)使用：

```json
{
  "repo": "alpha",
  "workflow": "classify_children",
  "spec": {
    "goal": "匯出支援 CSV",
    "acceptance_criteria": [
      {"id": "AC-1", "statement": "整合測試涵蓋匯出結果"},
      {"id": "AC-2", "statement": "審查欄位順序與跳脫規則"}
    ]
  },
  "children": [
    {"name": "writer", "spec": {"goal": "實作 CSV 輸出", "acceptance_criteria": [
      {"id": "AC-1", "statement": "特殊字元正確跳脫"}]}},
    {"name": "cli", "spec": {"goal": "新增匯出指令", "acceptance_criteria": [
      {"id": "AC-1", "statement": "說明文字與錯誤訊息完整"}]}}
  ]
}
```

- **同時進行：** 子 claim 在父 claim 的規劃採納後一起開始，不會看到彼此的成果。有先後關係的工作請分成不同的 claim 依序送。
- **驗收：** 子 claim 沒寫 `verification` 時由不同模型審查。子 claim 不合併，所以不能要求合併前的 gate。這類 gate 由父 claim 在整合後執行，父 claim 至少要有一條 `machine_gate` 驗收標準。
- **budget：** 範本的 `budget_limit` 是一張 claim 的額度，父 claim 會按子 claim 數量一起保留。自己指定 `budget` 時，平均分給父 claim 與每個子 claim。
- **授權：** 列在送件檔裡就是核准建立，不會再逐一詢問。授權需要允許 `create_candidate_ref`。
- **失敗：** 子 claim 撤回時，父 claim 會停下來詢問。撤回父 claim 會一併停止所有子 claim。
- 子 claim 只有一層，不能再拆。

先用 `--dry-run` 確認展開後的子 claim、`budget` 與 `child_claim_allowance`，再送出預覽檔。
