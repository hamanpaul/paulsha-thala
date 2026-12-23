### Changed
- 受管的同 UID 直接部署採信 `ship_required` gate 的證據（owner 2026-12-23 Q53）：先前這類證據一律 `accepted=false`，直接部署無法合併任何需要 hygiene／integration gate 的 claim。未受管 Local 與開發、測試用的同 UID 執行維持不採信；隔離等級仍記為 `same_uid_opt_in`，doctor 列為 owner 已接受的差異。
