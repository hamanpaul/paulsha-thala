# M5 GitHub token 交付與輪替

依 [M5 規格 §11.1、§1.7](../m5-spec.md) 與 m5-owner-33，使用 owner 既有 gh 登入的 token，不另開 fine-grained PAT。下列步驟由 owner／編排者在 host 操作；憑證來源目錄與 Thala host 設定須已備妥。

| 步驟 | 操作 | 成功訊號／失敗回復 |
|---|---|---|
| 取得來源 | 依下方命令將 `gh auth token` 直接寫入 `$THALA_CREDENTIAL_SOURCE/forge/token`，目錄 0700、檔案 0600 | 命令退出 0、檔案非空；失敗先在 host 修復 gh 登入，再重新取得，勿交付空檔 |
| 交付 | `thala-ctl sync-creds --harness forge` | 退出 0 後確認目的地 `$THALA_HOST_ROOT/creds/forge/token` 存在且為 0600，只查權限、不印內容；來源缺檔時 sync-creds 可能略過，不能只憑退出碼認定交付成功 |
| 啟用 | 由編排者在 daemon 設定加入下方 `forge` 記錄，再 `thala-ctl reload` | 容器預設為 `forge: null`，只交付 token 不會啟用；RC 啟用歸 WP18，具體設定交付方式由編排者決定 |
| 驗證 | `thala-ctl exec refresh --forge`，再 `thala-ctl exec doctor` | 等 forge worker 完成刷新後無 `ForgeDegraded`；J13 preflight 第 3 項確認憑證存在，第 10 項核對 `<owner>/<repo>` 的 `m5-cohort` open issue 至少 12 張且與登記清單一致 |
| 輪替 | 必要時先在 host 更新 gh 登入，再重跑下方 `gh auth token` 命令與 `thala-ctl sync-creds --harness forge` | 再次 refresh／doctor；token 失效時會顯示 `ForgeDegraded`，依 [J12 故障排除](j12.md) 查憑證、額度與 backoff |
| 撤銷交付 | `thala-ctl sync-creds --remove forge` | 移除已交付的檔案；此命令不撤銷 GitHub 上的 token，也不刪 host 來源檔。若要撤銷 token 本身，由 owner 在 GitHub 撤銷對應登入授權；停用後若仍啟用 forge，doctor 會顯示 `ForgeDegraded` |

取得或輪替 token 時，先執行下列區塊。`THALA_CREDENTIAL_SOURCE` 指向已設定、由 owner 管理的 host 憑證來源目錄。先設 `umask 077`，並收緊既有檔案權限，再直接重新導向；命令不得改成將 token 放入命令列、shell history 或輸出到終端，也不要開啟 shell trace 或傾印憑證檔。只有整段成功後才執行交付。

```bash
(
  set -eu
  umask 077
  : "${THALA_CREDENTIAL_SOURCE:?請先設定 host 憑證來源目錄}"
  mkdir -p -- "$THALA_CREDENTIAL_SOURCE/forge"
  chmod 0700 -- "$THALA_CREDENTIAL_SOURCE/forge"
  test ! -L "$THALA_CREDENTIAL_SOURCE/forge/token"
  if test -e "$THALA_CREDENTIAL_SOURCE/forge/token"; then
    test -f "$THALA_CREDENTIAL_SOURCE/forge/token"
    chmod 0600 -- "$THALA_CREDENTIAL_SOURCE/forge/token"
  fi
  gh auth token > "$THALA_CREDENTIAL_SOURCE/forge/token"
  chmod 0600 -- "$THALA_CREDENTIAL_SOURCE/forge/token"
  test -s "$THALA_CREDENTIAL_SOURCE/forge/token"
)
```

`sync-creds` 將這一個檔案交付至 host 的受管憑證目錄，供容器唯讀使用。現行名稱是 `--harness forge`；規格殘留的 `--harness github` 待編排者統一。token 只由 daemon 的 forge worker 讀取，再以 `GH_TOKEN` 交給 forge UID 執行的 gh 子程序；不得設為 daemon 或 job 的共用環境變數。job 的環境與檔案系統都拿不到 token，job HOME 也不得有副本（F-GHR1、M4 `x8_token_only_in_forge_subprocess_env`）。這項隔離須由編排者以 root／真容器驗收，留 WP18 執行。

daemon 設定的 `forge` 記錄範例如下，`repo_slug` 換成凍結的 `source_repo`；`token_file` 是相對於 daemon 憑證來源目錄的路徑，不是 host 絕對路徑。

```json
{
  "forge": {
    "repo_slug": "<owner>/<repo>",
    "token_file": "forge/token",
    "hourly_request_limit": 20,
    "periodic_secs": 3600
  }
}
```

此為既有 daemon 設定的片段。`docker/generate-default-config.py` 目前產生 `forge: null`（第 140 行）；WP18 決定 RC 的啟用方式。`hourly_request_limit` 限制 Thala 自己每小時的請求數，`periodic_secs` 是週期刷新間隔；手動刷新也共用 budget。

J13 preflight 第 18 項以該 token 對凍結 `source_repo` 的既有 issue 做 GET，僅看狀態碼以確認 `issues:read` 可讀，**不驗範圍上限**（m5-owner-33），也不把 token 稱為已驗證權限上限的唯讀 PAT。同項還須核對凍結的 `follow_up_issue_authors`、`follow_up_check_max_age_secs` 與 `break_glass_event_gap_secs`；作者白名單不得為空。owner 所需簽核統一批次處理（m5-owner-51）。

forge 只發 GET。`provider:github` 健康檢查使用 `rate_limit`（不計 rate limit，SP4 未驗其 304）；PR 刷新（`pr:` key）使用 `repos/<owner>/<repo>/pulls/<n>`，SP4 已驗會回 304，F-GHR4 驗收即走此路徑（`docker/tests/m5_github_real.py` 以 `--pr-claim` 指定相依既有 PR 的 claim，只觀測 Core 產生的 dependency 請求，不呼叫 `refresh --forge`）；issue 讀回使用 `repos/<owner>/<repo>/issues/<n>`，一律無條件請求。依 §11.1 第 3 點，小量驗證維持 ≤20 次／小時；收到 secondary limit 時遵守 `Retry-After` 與退避，避免立即重試。SP4 於 2026-10-26 的實測顯示：304 不計 GitHub rate limit，但 Thala 的 hourly budget 在發請求前預扣，304 照扣，不能視為免費刷新。證據與實測範圍見 [M5 spikes 的 SP4](../m5-spikes.md#sp4-github-304-與條件請求wp15t1-前完成)；該次小量實測未觸發 secondary limit。

agent 代 owner 帳號在 GitHub 建立 issue／comment／PR 時，內文一律註明 agent（harness）與模型（m5-owner-60），例如 `agent（harness）：<harness>；模型：<model>`。這些建立動作由 host 端依授權執行；forge 的 GET 限制持續適用。

已知觀測缺口：限流事件（`provider_throttle_events`）在 `record_forge_response`／`record_forge_issue_response` 提交之後以第二筆交易寫入（編排者裁決，不新增 store 入口）。兩筆交易之間 daemon 崩潰，或第二筆寫入失敗（daemon 只記 `forge throttle event not recorded` log 並繼續服務同輪其餘請求），該次限流事件即永久遺失；請求本身的結果與 budget 扣款不受影響。因此 secondary limit 的事件數是下限，不可當作完整計數。

實跑紀錄：編排者補（真 token、root／容器隔離與 RC 啟用驗收留 WP18）。
