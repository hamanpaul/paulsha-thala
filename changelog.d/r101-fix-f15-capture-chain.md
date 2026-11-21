### Fixed

- R101-F15：凍結期間的 `upgrade-image`／`rollback-image` 不再讓外連擷取證據斷掉。排空（Drain 生效、active job＝0）且容器替換前，對 active capture session 做正常停止（不標 invalid）並寫 `.chain-pending.json`；新容器 `doctor --strict` 與 `m5 rc-subset` 都通過後，為新容器身分啟動新 session，寫串接紀錄 `<session>.jsonl.chain.json`（前一 session、結束時間、新 session 開始時間、Drain 依據），之後才走原本的 Drain 解除。任何一步失敗都保持 Drain 並指向 `thala-ctl m5 egress-capture chain-resume`；沒有 active capture 時行為不變；凍結期間仍有 active job 時（含 `--force`）拒絕封存。
- 定稿與證據（`report --evidence-draft`／`--finalize`、`trial egress-verdict`）接受同一凍結內由串接紀錄連起來的多段 session：每段 valid 且正常結束、紀錄與兩份收據逐值相符、同一 boot，且空檔 `[前段結束, 後段開始]` 由 DB 證明（單一 `drain` gate 涵蓋整段空檔，通知時間取自 `dispatch_gate_changed`；沒有任何 job 區間與空檔重疊，含未終止或起點未知者）。證不出來、有 job、Drain 中斷、任一段 invalid、缺串接紀錄或 `.chain-pending.json` 殘留一律照舊拒絕；單一 session 與舊 JSONL 的行為不變。
- `m5-finalize.py` 的 `--finalize` 補上 `--host-egress`（原本只有 `--evidence-draft` 帶入，正式定稿會固定報 `(t) host egress missing`），並在封存後未接續或串接紀錄非一般檔時拒絕。
