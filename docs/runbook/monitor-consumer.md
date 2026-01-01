# Monitor consumer 部署與查詢

consumer 端點只提供查詢；決策、核准與其他操作仍由主 agent 使用 `thala-ctl` 執行。consumer 不需要 root、docker 群組、主 monitor socket 或 state DB 的存取權。

## 準備與啟用

由 owner 建立專用群組，將授權的 consumer 帳號加入該群組，並確認登入工作階段已取得新群組。記下群組的正整數 GID；容器與主機必須使用相同的數值 GID。確認 consumer 能穿越端點所有祖先目錄。群組建立與成員調整是 owner 動作。

| 部署 | daemon 設定的 endpoint | consumer 使用的端點 |
| --- | --- | --- |
| 容器 | `/run/thala-consumer/sock/monitor.sock` | `${THALA_HOST_ROOT}/monitor-consumer/sock/monitor.sock` |
| 直接部署 UID 模式 | `/run/thala-<instance>/consumer/monitor.sock` | 相同路徑 |
| 直接部署同 UID 模式 | `R/consumer/monitor.sock` | 相同路徑；`R` 是設定的同 UID 暫存根目錄 |

容器的 `up` 建立 `${THALA_HOST_ROOT}/monitor-consumer` 並掛載到 `/run/thala-consumer`。掛載只在建立容器時套用；既有容器需要依部署的升級程序重建，單純重啟不會新增掛載。daemon 建立 socket 父目錄（0750，群組為設定的 GID）及 socket（0660），關閉時移除 socket；若父目錄已存在且權限或擁有者不符，啟動會失敗。不要預先建立寬鬆權限的 `sock` 目錄。

owner 依既有部署參數產生設定，兩個 consumer 旗標必須併用。例如容器部署：

```sh
python3 docker/generate-default-config.py "$HARNESS_DIR" "$OUTPUT_CONFIG" \
  --monitor-consumer-endpoint /run/thala-consumer/sock/monitor.sock \
  --monitor-consumer-gid "$CONSUMER_GID"
```

`HARNESS_DIR`、`OUTPUT_CONFIG` 與其他產生器旗標依部署設定；直接部署改用上表的 endpoint，並保留該部署所需的路徑旗標。將產生的設定交付部署並啟動 daemon。已有設定時應保留原部署設定，不要未經檢查以產生器預設值覆蓋。

## 確認與協定

以已加入群組的 consumer 帳號執行下列指令，將 `CONSUMER_SOCKET` 設為上表的 consumer 使用端點：

```sh
python3 - "$CONSUMER_SOCKET" <<'PY'
import json
import socket
import sys

with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
    conn.connect(sys.argv[1])
    conn.sendall(b'{"protocol":3,"query":{"query":"runtime_status"}}\n')
    with conn.makefile('rb') as stream:
        reply = json.loads(stream.readline())
    print(json.dumps(reply, ensure_ascii=False))
    if 'runtime_status' not in reply:
        raise SystemExit('runtime_status 查詢失敗')
PY
```

請求使用協定 3，每個請求為一行 JSON，回覆也是一行 JSON；成功回覆包含 `runtime_status`，錯誤回覆包含 `error`。consumer 可查詢狀態、decision queue、事件與訂閱等 monitor 資訊，應將通知當作提示並重新查詢持久狀態。端點不提供提交、變更狀態、決策或核准的權限。

斷線重連、cursor 過期或資料庫身分變更時，依 [§5.3 狀態恢復程序](../monitor-consumer.md) 比對身分並恢復；consumer 必須容忍新增的回覆欄位。
