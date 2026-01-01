新增 `thala-installer rehearse --legacy cortex --config <path>` 唯讀演練：只觀察並輸出一行 JSON 報告（authority、writers、disable、removal、git、retire 與 blocking），不取鎖、不簽核、不寫狀態；同時修正 Cortex 匯入探測，避免產生 Python bytecode cache。
