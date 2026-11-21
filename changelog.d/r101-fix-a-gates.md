### Fixed

- R101 F3：release promotion 進入 Healthy 時只解除 release 流程自己建立的 Drain（origin `release`）；trial_envelope、upgrade、operator、host-disk、down 等其他來源的 Drain 一律保留，包絡閘門與帶待覆核標記的 gate 只能經 `trial envelope resume` 解除。
- R101 F5：沒有任何包絡閘門可恢復時，`trial envelope resume` 只回 REFUSED，不再新建 IntakeClosed／Drain gate；真正的覆核失敗仍 fail-closed，且 gate detail 寫明是 resume 覆核失敗及其原因。
- R101 F5：`trial envelope status` 的 `fail_closed_count` 同時計入 resume 覆核失敗建立的 gate（detail 前綴「包絡 resume 覆核失敗」）與原有的用量驗證失敗 gate。
