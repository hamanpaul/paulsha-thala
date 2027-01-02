# 工作流程統計

`thala workflow stats` 列出六種[工作流程](workflows.md)各用了幾次、成效如何，以及用在哪些 issue。只讀資料庫，不影響執行中的服務。

```bash
thala-ctl exec workflow stats --text
thala-ctl exec workflow stats --repo <ID> --since 2027-01-01 --until 2027-01-31
```

- 期間以送件日期計算，包含頭尾兩天。時區預設 `+08:00`，用 `--utc-offset` 調整。
- 預設輸出 JSON，`--text` 改為易讀文字。文字輸出在樣本少於 10 時只列數字，不算比例。

## 各欄的算法

**次數**：所有送件的 claim，子 claim 與撤回的也算，修訂 spec 不重複計算。六種流程加總等於總數。

| 欄位 | 意思 |
|---|---|
| `claims` | 使用這種流程的 claim 數，除以總數就是觸發率 |
| `missed` | 應用未用：依目前 spec 的任務類型應該用這種，實際用了別種 |
| `by_task_class` | 和任務類型的預設相同 |
| `by_reason` | 主 agent 附理由指定，理由列在該張 claim |
| `from_split` | 由其他 claim 拆分產生 |
| `unrecorded` | 和任務類型的預設不同，也沒有留下理由，或沒有填任務類型 |

**成效**：只計已結案（完成或撤回）的 claim。

| 欄位 | 意思 |
|---|---|
| `first_review_pass` | 每個審查 stage 的第一次審查都通過的 claim。`missing` 是還沒審查就結案的。plan 審查與兩兩比較不算 |
| `rework` | 同一個 build stage 第二次以後的有效產出。逾時、當機的重試，以及兩兩比較的第二個方案不算 |
| `interventions` | 主 agent 回答受阻問題、裁定審查意見與修訂 spec 的次數，加上用 `thala intervene` 登記的介入。最終核准、擇優、子 claim 授權、修訂授權與撤回不算 |
| `median_tokens` | 每張 claim 輸入、輸出與快取 token 總和的中位數，讀不到用量的 job 不計入 |
| `median_elapsed_secs` | 從送件到最後一筆決定或 job 結束的中位數，包含等待核准與暫停的時間 |

**同案比較**（`same_issue`）：同一個 issue 第二張以後、已結案的 claim，依有沒有附上[同案經驗](same-issue-experience.md)分開列出首次審查通過與重工，子 claim 不算。`usage` 是 agent 回報每筆經驗的使用情形。

## 提醒

- `same_workflow`：最近 20 張 claim 都用同一種流程，請確認任務類型有照實填寫。子 claim 不列入。
- `issues[].consider_split`：同一個 issue 已經用了 3 張以上的一般 claim，請評估改用拆分流程。子 claim 與撤回的不列入。
