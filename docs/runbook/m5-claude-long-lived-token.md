# 容器內 claude 改用長期 token（避免 OAuth 輪替衝突）

thala 的容器部署要長時間運作時（例如 M5 T1～T4 的兩週試跑），claude harness 的憑證**不要**直接複製 host 的登入檔。請改用 owner 以 `claude setup-token` 取得的長期 token，組成容器專用的憑證檔。

## 為什麼

- host 的 `~/.claude/.credentials.json` 是 OAuth 憑證，access token 幾個小時就過期，refresh token 每次使用後也會輪替。
- 把它複製進容器，會遇到三個問題：
  1. **副本很快過期**：容器裡的 claude CLI 呼叫前就失敗，結果的 `resolved_agent_model` 為 `<synthetic>`，token 用量 0、`terminal_exit=1`，planner 連續失敗會變成 `RetryExhausted`。discovery 只檢查憑證檔是否存在，仍顯示 `logged_in`，所以從 discovery 看不出問題。
  2. **容器自己 refresh 會讓兩邊都壞**：job 內的 refresh 結果不會寫回來源，`cred_grant` 只記 `CredentialRefreshedInAttempt`，並刪掉授予檔。但 refresh token 已經被輪替，host 的登入（包括 host 上的 Claude Code）在下次 refresh 時就會失效。
  3. **從 host 定期同步會被計入介入**：每次 `sync-creds` 都依規格記成 `DataSupplement`（計入，見 `docs/m5-spec.md` 的介入映射）。兩週下來會有幾十筆，量測會失真。
- 長期 token 約一年有效，沒有 refresh token，容器內就不會 refresh，也和 host 的登入完全無關。整段試跑只需要一次 `sync-creds`，也就只計入一筆。

## 步驟

1. **owner 取得 token**：在**另一個終端機**執行，不要經由 agent 的 `!`，避免 token 進入對話紀錄：

   ```bash
   claude setup-token
   ```

   依提示在瀏覽器登入，畫面會印出 token。

2. **以隱藏輸入存檔**：沿用同一個終端機，空字串時拒絕寫入：

   ```bash
   umask 077; read -rsp 'paste token: ' T; echo
   if [ -n "$T" ]; then printf '%s' "$T" > "$HOME/.thala-cred-src/claude/long-lived-token" && echo "saved ${#T} chars"; else echo "empty, not saved"; fi
   unset T
   ```

   看到 `saved 1xx chars` 才算成功。`read -rs` 如果在貼上前就收到 Enter，會寫出 0 byte 的檔案。

3. **組出容器專用的憑證檔**：寫入 `$HOME/.thala-cred-src/claude/.credentials.json`，權限 0600。
   - `claudeAiOauth.accessToken` 填長期 token。
   - `refreshToken` 填空字串。
   - `expiresAt` 與 `refreshTokenExpiresAt` 設為 360 天後的毫秒時間戳。
   - `scopes` 填 `["user:inference"]`。
   - `subscriptionType`、`subscriptionTypeSource`、`rateLimitTier` 照抄 host 登入檔的同名欄位，這三個不是秘密。

   以程式讀寫，任何值都不輸出到 stdout 或 log。

4. **交付給容器**：

   ```bash
   thala-ctl sync-creds --harness claude
   ```

   daemon 每 `credential_poll_secs`（預設 30 秒）會重新讀取來源。這次操作會出現在 `exec intervene unclassified`，請照實歸類為 `data_supplement`，並掛在當時 active 的 claim。

5. **驗證**：送出一張由 claude 擔任 planner 的 claim，確認下列三點都成立：
   - inspect 的 `resolved_agent_model` 是實際模型名稱，不是 `<synthetic>`。
   - token 用量大於 0。
   - discovery 的 claude signals 出現 `real_job_result`。

## 維護

- **不要**再執行任何會用 host 登入檔覆寫 `.thala-cred-src/claude/.credentials.json` 的腳本。存在 `long-lived-token` 時，必須跳過 claude。
- token 到期前（約一年），重做步驟 1～5。
- token 外洩時，到 claude.ai 的帳號設定撤銷，再重做步驟 1～5。
- 故障判讀：`<synthetic>`、0 token，加上 egress capture 看到連往 `platform.claude.com`，幾乎可以確定是認證失效。
