### Added

- **重試用完後由主 agent 決定下一步。** claim 改為待處理並立刻列入 `decision-queue`，可[再給幾次、換授權名單內的其他模型或撤回](docs/m7-blocked-resume.md#重試用完後的選擇)，不必修訂授權。等待期間讓出合併位置，已完成的 candidate 與 evidence 都保留。
