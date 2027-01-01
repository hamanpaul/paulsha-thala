# 依 repo 套用送件授權範本

Linux 同 UID 直接部署可以為每個可信任的 repo 準備一份範本。日常送件只填 repo、目標和驗收標準。第一次使用和每次調整權限後，先用 `--dry-run` 核對完整結果。

## 1. 準備第一份範本

以部署帳號在與部署版本相同的 Thala 原始碼根目錄開啟 Bash。沿用[直接部署多個 repo](m7-multi-repo-upgrade.md)的配置，把 `example` 換成實際 instance，確認 `ctl.env` 可信且使用同目錄的 `daemon.json`。以下各步使用同一個 shell。

```bash
set -euo pipefail
umask 077
instance=example
C="$HOME/.config/thala/$instance"
export THALA_HOST_ENV="$C/ctl.env"
ctl="$PWD/scripts/container/thala-ctl"
work="$HOME/thala-submit"
mkdir -p -m 0700 -- "$work"
```

將以下完整範本存成 `$work/alpha.json`。先按實際登記修改 repo 和目標分支，確認模型已安裝，並逐項核對允許的 git 操作、獨立審查規則與 budget。範例允許合併和同 UID 派工。同 UID 的 job 能讀寫部署帳號的檔案，包含其他 repo 的範本。只對可信任的 repo 開啟。

```json
{
  "repo": "alpha",
  "target_branch": "main",
  "budget_limit": 16,
  "spec": {
    "scope": "src",
    "non_goals": [],
    "constraints": [],
    "task_class": "normal_development",
    "touched_areas": ["src", "tests"],
    "uncertainty": "low",
    "candidate_context": "Rust 函式庫"
  },
  "verification_by_id": {
    "AC-1": {"machine_gate": {"gate": "integration"}},
    "AC-2": {"review": {"independence": "different_agent_model"}}
  },
  "authorization": {
    "version": 1,
    "allowed_agent_models": [
      {"harness": "codex", "model": "gpt-6-luna"},
      {"harness": "codex", "model": "gpt-6.1-sol"},
      {"harness": "claude", "model": "claude-sonnet-5-5"}
    ],
    "retry_limit": 2,
    "adversarial_review_limit": 8,
    "allowed_git_operations": [
      "form_ship_candidate", "merge", "create_candidate_ref",
      "recycle_candidate_ref", "delete_branch"
    ],
    "api_fallback": "forbidden",
    "auto_adopt_judgment": {},
    "independence": "different_agent_model",
    "max_concurrent_jobs_global": 2,
    "max_concurrent_jobs_per_subscription": 1,
    "cancel_running_on_tighten": false,
    "require_plan_review_on_risk": true,
    "blocked_ask_after_secs": null,
    "same_uid_opt_in": true
  }
}
```

範本由部署管理者維護，放在設定檔旁的 `submit-templates` 目錄。CLI 依 `--config` 指定的路徑定位設定檔，省略時沿用 `THALA_CONFIG`。範本目錄和子目錄須為 `0700`，一般檔案須為 `0600`，都由部署帳號擁有，不接受連結。核對內容後，在同一目錄以暫存檔更換範本。已有同名範本時，先保留舊檔備份。

```bash
templates="$C/submit-templates"
mkdir -p -m 0700 -- "$templates"
next=$(mktemp "$templates/.alpha.XXXXXXXX")
install -m 0600 -- "$work/alpha.json" "$next"
mv -T -- "$next" "$templates/alpha.json"
```

要加入 Python repo `team/beta`，另建 `0700` 的 `$templates/team` 目錄，將修改過的範本放在 `$templates/team/beta.json`。將檔內 `repo` 改為 `team/beta`，依登記改目標分支，重新選擇模型和 budget，並把 `candidate_context` 改成 Python 專案的背景。兩邊即使都使用 `integration`，Core 仍從各自的目標分支取得 gate 定義和 revision。

## 2. 預覽並保存完整送件

將這次工作的內容存成 `$work/request.json`。

```json
{
  "repo": "alpha",
  "spec": {
    "goal": "避免重複計費",
    "acceptance_criteria": [
      {"id": "AC-1", "statement": "同一請求重送兩次只計費一次"},
      {"id": "AC-2", "statement": "審查並行重送時的交易邊界"}
    ]
  }
}
```

`thala-ctl exec` 的第一行是命令結果。先檢查退出碼和首行，再將剩下的內容解析成純 JSON，存到新檔。失敗時停止，保留此前核對的檔案。

```bash
preview=$("$ctl" exec submit --from-template --file "$work/request.json" --dry-run) || {
  printf '%s\n' "$preview" >&2
  exit 1
}
[[ "$preview" == OK\ *$'\n'* ]]
json=$(printf '%s\n' "$preview" | tail -n +2 | python3 -I -m json.tool --no-ensure-ascii)
reviewed=$(mktemp "$work/reviewed.XXXXXXXX.json")
printf '%s\n' "$json" > "$reviewed"
printf '預覽檔 %s\n' "$reviewed" >&2
cat "$reviewed"
```

檢查 `repo`、`target_branch`、完整的 `authorization`、`budget`、`workflow` 和每條驗收標準的 `verification`。`workflow_preview` 說明為什麼選這種流程，送出時會忽略。直接呼叫 `thala submit --from-template --file "$work/request.json" --dry-run` 時，設定好 `THALA_CONFIG` 即可在標準輸出取得純 JSON。預覽會檢查登記、送件格式及內建 workflow，不建立 claim、不扣 budget。正式送件時仍須通過當下的受理檢查。

直接部署的 `exec submit --dry-run` 視為唯讀，不追加本次送件的稽核紀錄。和其他 `exec` 一樣，若有先前未完成的簽收，`thala-ctl` 仍會先嘗試補簽。

## 3. 送出已核對的內容

確認預覽檔正確後，單獨執行下列指令。一般 `submit --file` 只讀完整送件檔。預覽後即使換過範本，也會送出核對過的版本。日後再換範本不影響已送出的 claim。

```bash
"$ctl" exec submit --file "$reviewed"
```

## 4. 直接套用目前的範本送件

已經熟悉這份範本時，可省略預覽，直接給簡式檔。第 3 節與本節擇一執行。直接送件會讀取送出當下的範本。

```bash
"$ctl" exec submit --from-template --file "$work/request.json" --text
```

成功時除了 claim ID，還會逐行列出範本檔、目標分支、實際允許的 harness／模型、`same_uid_opt_in` 和 budget 上限。省略 `--text` 可讀取含相同資訊的 JSON。若重送相同內容，即使原 claim 已取消或結案，也會拒絕並提示如何指定新 ID。

正式送件取得設定目錄共享鎖後重讀登記，在同一把鎖內展開並寫入 SQLite。若等待逾時，先確認線上登記操作已結束再重試。預覽不取鎖，若其後取消登記，送出預覽檔時也會遭拒。

## 5. 欄位與限制

- 省略 `claim` 時，以 `claim-` 加上原始送件 JSON 內容摘要的前 16 個字元作為識別。摘要包含 repo，不含範本，改範本後重送同一份簡式檔仍會得到原 ID。若要另開一張 claim，在送件檔最外層明寫新 `claim`。
- 僅在新送件明寫 `--from-template` 時讀取範本。舊單 repo 部署須有明確的 `repo_id`。未登記、缺檔、格式或權限錯誤、檔內 repo 不符時會拒絕該次送件。一般完整送件、安裝 smoke 和修訂流程照舊。
- 送件明寫的欄位優先。分支依序取送件、範本、登記值，且必須符合登記。明寫的清單、`verification`、`budget` 和 `authorization` 整段取代預設。空清單、`0` 和 `false` 都會保留。省略整段授權才沿用範本。只寫 `retry_limit` 或提供 `null` 會被拒絕。自己提供完整授權但省略 `same_uid_opt_in` 時，該值為 `false`。
- 範本只接受第 1 版授權，不能預設量測凍結或到期還原。預覽顯示該 claim 的授權。部署上限、模型可用性、審查層級和 API budget 仍然有效。授權允許 8 個並行 job 而部署上限為 2 時，最多派 2 個。
- 送件可以填 `task_class`，依任務類型選用[工作流程](workflows.md)。送件沒填時用範本的 `task_class`。範本另外寫了 `workflow` 時，這種任務類型就固定用那個流程，可以省略。`satisfy_until_done` 需要 `AC-1` 和 `AC-2`。缺少 `verification` 時依驗收標準的 ID 查表，調換陣列順序不會改變 gate。ID 沒有對應項目就要自己寫明驗證方式。`machine_gate` 只填 `gate` 識別。填入 `revision` 等額外欄位會被拒絕。
- `--lane` 和 `--spec-input` 為送件參數。如有需要，正式送件時另行指定，預覽檔不含這兩項。
