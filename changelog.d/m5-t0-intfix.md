修正 T0 upgrade Docker transport：與 T0-04 共用 argv 白名單、資源登記及 run／owner 核對，拒絕以命令尾端的本 run 名稱繞過實際目標檢查；未知目標、未核可的建立／掛載操作一律拒絕。
補上正式／未登記／他 run 容器、完整與短 ID、volume／mount source、owner 變更及 preflight transport 的離線反例。
Git 環境隔離 regression 改在暫存來源 repo 建立合法 rehearsal 分支，驗證兩種 checkout 分支名稱下 bundle 成功且外部 refs 不變，不依賴目前工作分支。
