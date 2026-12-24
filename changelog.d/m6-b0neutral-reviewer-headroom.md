### Fixed

- builder 已預留、尚未啟動的 job 不再因自己的預留被取代：選模要求「較高 tier 的 reviewer 仍有額度」時，原本會把該 builder 自己的預留（預設 5%）算進 reviewer 的額度，builder 與 reviewer 同屬一個訂閱且週剩餘接近預留下限（無策略約 15～17%，另一張 claim 也預留時約 20～22%）時，builder 因「無更高 tier 的可用 reviewer」被排除並取代，預留釋放後又派回同一個模型，每分鐘可產生十幾個被取代的 attempt。修正後這項檢查不計入本 claim 在同一個 stage 已預留的 Ready job 自己的預留，與該 stage 自己的額度判斷一致；其他 claim、同 claim 其他 stage 與執行中 job 的預留照舊計入，還沒有預留時的選模結果不變。
- 退回後改派並已預留的 job，在改派模型自己的額度掉到預留下限或守門線以下、原模型恢復時，沿用既有的凍結判定保留，不再改指回原模型而取代已預留或啟動中的 job。
