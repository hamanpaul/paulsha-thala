# 把成果送進上游

`thala-ctl deliver` 把受管分支上已完成的 claim 經 GitHub PR 送進 `main`。它在主機上以目前帳號的 `git` 與 `gh` 登入執行，不經過 daemon，也不把 GitHub 的寫入權限交給 job。限直接部署與單一帳號容器。

## 步驟

依序執行，任一步不通過就停止並說明原因：

1. 併入最新的上游分支。有衝突就停止，不留下半套合併。
2. 執行設定的 preflight。
3. push 並開 PR。已有 PR 就沿用，不會 force push。
4. 等指定的 CI 與審查，沒有未解決的意見才算通過。
5. 有設定時，核對 PR 是否符合 issue 原意。
6. 合併，確認上游包含這個提交，再刪除交付用的分支。

**中斷後直接重跑同一個命令。** 進度都向 git 與 GitHub 查詢，只有「通過 preflight 的提交與 PR 內容」記在本機。有新的提交，或改了標題與內文時，會從 preflight 重新開始。

## 設定

在 `daemon.json` 旁邊建立 `deliver.json`：

```json
{
  "repos": {
    "team/alpha": {
      "github": "team/alpha",
      "base": "main",
      "preflight": ["/path/to/preflight.sh", "--pr-title", "{title}", "--pr-body-file", "{body}", "--head", "{branch}", "--base", "{base}"],
      "checks": ["linux", "windows"],
      "reviewers": ["copilot-pull-request-reviewer"],
      "request_review": ["@copilot"],
      "labels": [],
      "auto_merge": false
    }
  }
}
```

| 欄位 | 說明 |
|---|---|
| `github` | GitHub 上的 `OWNER/REPO` |
| `remote` | 上游的 git 位址，預設使用 `github` 的 HTTPS 位址 |
| `base` | 目標分支，預設 `main` |
| `preflight` | 命令與參數，必填。可用 `{title}`、`{body}`（檔案路徑）、`{branch}`、`{base}`、`{labels}` |
| `checks` | 必須成功的 CI 名稱，必填。列出來是為了避免 CI 還沒開始就被當成通過。不同 workflow 有同名的工作時，全部都要成功。沒有列出的檢查失敗時也會停止。最新一次被取消時要重跑，不沿用更早的成功 |
| `reviewers` | 必須審查過目前提交的帳號，用 PR 上顯示的名稱。有人要求修改時會停止，由對方重新審查或撤銷後才繼續，推新的提交不會自動解除 |
| `request_review` | 缺少審查時要請求的對象 |
| `auto_merge` | 條件都符合時是否直接合併，預設 `false` |
| `intent` | 合併前[核對 PR 是否符合 issue 原意](intent-check.md)，作為額外的煞車，預設不核對 |

## 使用

```bash
"$ctl" deliver --repo team/alpha --branch feature/short-name \
  --title "feat: 說明" --body /path/to/body.md
```

- 預設停在「可以合併」。確認後加上 `--merge` 重跑。
- `--branch` 要用新的名稱。上游已有同名分支、又不是由這裡建立時會拒絕，也不會刪除它。
- PR 內文會附上這次收錄的 claim。在 GitHub 上改過標題或內文後，就以 GitHub 的內容為準。**要關閉的 issue 請自己在內文寫 `Closes #N`**，同一個 issue 可能還有其他 claim 沒完成，所以不會自動加上。
- 來源預設是登記的 checkout 與受管分支。repo 沒有固定受管分支時用 `--ref` 指定，要送其他 checkout 的分支時加上 `--from <路徑>`。
- `--timeout` 是等待 CI 與審查的秒數，預設 7200。`--preflight-timeout` 是 preflight 的上限，預設 14400。
- 合併後用 [`sync-target`](m7-multi-repo-upgrade.md#sync-target) 把受管分支快轉到上游。

結果在第一行：`OK` 表示已合併或可以合併，`REFUSED` 表示需要人處理（退出碼 3），`FAILED` 是逾時（5）或其他失敗（4）。

## 停止時怎麼處理

| 訊息 | 處理 |
|---|---|
| 併入時衝突 | 在來源分支解決並提交，再重跑 |
| preflight 未通過 | 看訊息中的紀錄檔，修正後重跑 |
| 未解決的審查意見、CI 未通過 | 在來源分支修正，或在 PR 上回覆並結案，再重跑 |
| 上游已有新的提交 | 直接重跑，會併入並重新檢查 |
| push 被拒絕、分支分岔 | 有人改過交付分支。確認內容後再決定，不會自動覆寫 |
| 已用 squash 或 rebase 合併 | 先同步來源分支，剩下的內容用新的分支名稱交付 |

preflight 會以目前帳號執行 repo 裡的程式，請只用在信任的 repo。交付用的 checkout 放在 `~/.cache/thala/<instance>/deliver`，每次執行都會清掉其中未提交的修改，請不要在裡面工作。沒有進行中的交付時可以整個刪除。
