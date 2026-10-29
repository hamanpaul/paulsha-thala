# SP2：image lock 的 pi 1.3.0 離線複核（2026-10-26）

來源是 `docker/harness/package-lock.json` 鎖定的 npm tarball，從既有 npm cache
唯讀取得；擷取前以 lock 的完整 SHA-512 integrity 驗證。未執行 pi CLI，未呼叫模型、
未使用真憑證，未讀寫使用者設定。這是 WP9 fixture 證據；已同步的
[SP2 結論](../../../../../docs/m5-spikes.md#sp2-pi-130-vertex-provider-值與金鑰變數wp9-首步)
由編排者維護，WP9 遵守 `docs/**` 凍結。

| 套件 | 鎖定版本 | tarball SHA-256 |
|---|---|---|
| `@earendil-works/pi-ai` | 1.3.0 | `5343e1639bf343bdc3344df3ad6c31c05a50b68bad07ac6bce10890d4b6b8a61` |
| `@earendil-works/pi-coding-agent` | 1.3.0 | `ae2785e870b81a8c8e1d44510a57b5ee0bfc9e974679ac2faaada4aabee3d3c0` |
| `@google/genai` | 2.21.0 | `859e07d3fee1453ced3d60c2d48ce1b88894d2785b23f3cbd850c062bca1dfc6` |

複核結果：

- `dist/providers/data/google-vertex.json` 含 provider `google-vertex` 與
  `chat:gemini-4-argon`，model id 為 `gemini-4-argon`。
- `dist/cli/args.js` 的 `parseArgs` 接受 `--provider google-vertex --model gemini-4-argon`；
  同版 `docs/cli.md` 與 `dist/main.js` 規定 `--provider` 必須搭配 `--model`。
- `dist/env-api-keys.js` 以 `GOOGLE_CLOUD_API_KEY` 提供 express API key；
  `dist/api/google-vertex.js` 的 `createClientWithApiKey` 傳 `vertexai: true`、
  `apiKey`、`apiVersion: v1` 給 SDK，不需 project／location。
- 服務帳號走 `GOOGLE_APPLICATION_CREDENTIALS` → `googleAuthOptions.keyFilename`，
  並需 `GOOGLE_CLOUD_PROJECT`（或 `GCLOUD_PROJECT`）與 `GOOGLE_CLOUD_LOCATION`。
  owner 自訂的非 secret 欄位仍只允許 project／location，key 與檔案路徑由 wrapper 供應。
- 同版 `resolveCustomBaseUrl` 遇到 `{location}` 樣板回 `undefined`，由 SDK 使用預設端點；
  未將樣板當成實際 URL，也沒有用連網測試假冒端點／權限驗收。

本目錄五個上游 `.js`／`.json` 檔均逐 byte 保留（平鋪檔名），SHA-256 寫在
`../m5_pi_sp2.rs`。兩份 `*-package.json` 保留來源套件資訊與 MIT 授權宣告。
`probe.mjs` 是本專案的離線測試載入器：在隔離 VM 載入實際上游函式，僅將私有
認證 helper 匯出供測試，不改寫其邏輯；GoogleGenAI constructor 以記錄參數的物件
替換。未使用的依賴若被呼叫立即失敗，VM 不提供外部環境、檔案存取或網路。

F-VTX1 對照實際目錄、Thala provider 展開與上游 argv parser。
F-VTX5 將真 wrapper 的輸出交給上游認證函式，驗證兩種認證與預設端點處理。
lock 的套件版本／integrity 改動、快照缺失／改寫、provider／model 不相容或環境鍵錯誤
都會失敗，不會改成跳過。

重跑：

```sh
cargo test -p thala-daemon --test m5_pi_vertex
```

從 cache 重核來源（只讀 cache；不執行 npm 或 agent）：

```python
import base64, hashlib, json, pathlib, tarfile
lock = json.loads(pathlib.Path("docker/harness/package-lock.json").read_text())
cache = pathlib.Path.home() / ".npm/_cacache/content-v2/sha512"
files = {
    "@earendil-works/pi-ai": ["dist/api/google-vertex.js", "dist/env-api-keys.js",
        "dist/utils/provider-env.js", "dist/providers/data/google-vertex.json"],
    "@earendil-works/pi-coding-agent": ["dist/cli/args.js"],
    "@google/genai": [],
}
fixture = pathlib.Path("crates/thala-daemon/tests/fixtures/pi-1.3.0")
for name, members in files.items():
    entry = lock["packages"]["node_modules/" + name]
    digest = base64.b64decode(entry["integrity"].removeprefix("sha512-")).hex()
    archive = cache / digest[:2] / digest[2:4] / digest[4:]
    assert hashlib.sha512(archive.read_bytes()).hexdigest() == digest
    with tarfile.open(archive) as tar:
        for member in members:
            assert tar.extractfile("package/" + member).read() == (
                fixture / pathlib.Path(member).name).read_bytes()
    print(name, entry["version"], "LOCK_INTEGRITY_AND_SNAPSHOT_OK")
```

真 Vertex 模型呼叫、SDK 實際連線端點、IAM／配額與容器驗收仍由 WP18 執行。
