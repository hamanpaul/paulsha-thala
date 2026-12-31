### Added

- **主 agent 可以附說明裁定審查意見。** 用 `ruling` 回答時，說明會交給之後的 builder 與 reviewer，不會再為同一個衝突來回，見[回覆 builder 回報的阻礙](../docs/m7-blocked-resume.md#回覆-builder-回報的阻礙)。

### Changed

- [開發順序](../docs/m7-roadmap.md)縮小 M7 的範圍，只留會卡住 claim 或一直耗用額度的項目。

### Fixed

- 修訂 spec 後不再停在反覆規劃。新版隨第一個以它為準的 plan 生效，接著重新建置與審查，高風險的 plan 仍會先送審。
- 審查意見只能靠改 commit 訊息滿足時，直接請主 agent 決定，不再重試到用完。reviewer 也不再對 commit 訊息、作者與 trailer 提出意見，除非驗收標準明確要求。
- 修訂 spec 後，builder 產出與舊 candidate 相同的內容時，沿用該 candidate 並依新版重新審查。
- 答案檔有不認得的欄位時會拒絕並指出是哪一個，不再默默捨棄。
- 修訂 spec 的版本必須高於已提交的最高版本，較低的版本以前會被收下但不生效。
