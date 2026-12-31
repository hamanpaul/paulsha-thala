# 在同 UID 直接部署加入第二個 repo

這份手冊適用於已完成安裝的 Linux 受管直接部署。原有 Rust repo 稱為 `alpha`，新增的 Python repo 稱為 `team/beta`。兩者沿用同一個 Core、SQLite、agent 與全域額度。各自有獨立的 checkout、gate 和依目標分支排序的 merge queue。只想更新程式而維持單 repo 時，保留原設定即可。

**先確認適用範圍。** 直接部署和[單一帳號容器](runbook/container-shared.md)都可管理多個 repo，多 UID 容器仍維持單 repo。設定須為 `deployment=local`、`managed_release=true`、`same_uid_execution_enabled=true`。同帳號的 job 能讀取部署憑證和修改另一個 repo 的檔案，只納入可信任的專案。要以同 UID 派工，每張 claim 仍須有 `authorization.same_uid_opt_in=true`，最終核准前依 [M6 Q53](m6-spec.md) 在另一份 checkout 獨立重跑檢查。

## 在服務執行中新增 repo

主機的 `thala-ctl`、daemon 和 Core 都須支援 `repo`。用相同版本的原始碼，替換下方 instance 與來源。第 2 節說明如何先在來源提交 gate。來源可以是本機 checkout、含 HEAD 和目標分支的完整 bundle 或 Git URL。不要把憑證寫進 URL。

**首次轉換前先決定是否需要退版。** 指令會在設定目錄以 `0600` 另存原始 `daemon.json`，不覆寫舊備份。換檔本身不寫 SQLite。原 repo 在下一輪就可能寫入新版 gate 鍵，即使 beta 尚無 claim。從第一筆多 repo 寫入起，退回舊版須用轉換前同一時間點的完整備份。若要保留退版能力，先做第 3 節的離線備份並依原狀恢復服務。

```bash
set -euo pipefail
instance=example
export THALA_HOST_ENV="$HOME/.config/thala/$instance/ctl.env"
ctl="$PWD/scripts/container/thala-ctl"
src=/srv/projects/beta
"$ctl" repo list
"$ctl" repo add --repo team/beta --target-branch main "$src"
"$ctl" repo list
"$ctl" exec admin check-config
"$ctl" exec doctor --strict
```

省略 `--target-branch` 時按各 claim 的分支處理。若已備妥該 repo 的 forge 設定，可附 `--forge-config FILE`，檔案只含第 4 節說明的 `forge` 物件。指令不推斷 forge 或複製其他 repo 的憑證。原識別為空時，須有唯一可核對的歷史 repo，否則依第 3 節先釐清。

`已登記` 表示 checkout 已種入且設定已換檔。`repo list` 顯示「待載入」時，等下一輪再查。待 daemon 與 Core 都已載入，確認新 repo 的分支及「可派工=是」後再送件。既有派工閘門不會自動解除，實際派工仍看 slot、quota 和 budget。若個別 checkout 損壞，依該列原因修復後再查，其他 repo 繼續執行。

若有未套用的全域變更，先還原該變更或另排重啟。種入失敗時可先用 `git ls-remote "$src"` 檢查來源、存取權、HEAD 與分支。請勿貼出含憑證的輸出。

### 中斷後從保留的 checkout 接續

等鎖逾時或操作中斷時，先查 `repo list`。已登記就等兩個程序載入。尚未登記時用原參數重跑，指令會核對保留的 checkout 與來源的 HEAD、各分支 refs 和物件完整性。

若 checkout 已放妥而上游又有新提交，重跑會列出兩端差異。先核對錯誤訊息裡的受管路徑、repo 身分及分支。確認要保留這份 checkout 時，**用它本身當來源重新登記**，再以原上游為來源[快轉受管分支](#sync-target)。以下接續上面的例子，請依實際路徑調整。

```bash
kept="$HOME/.local/share/thala/$instance/data/git/team/beta"
git -C "$kept" show-ref --heads
"$ctl" repo add --repo team/beta --target-branch main "$kept"
"$ctl" repo list
# 等待登記已載入
"$ctl" sync-target --repo team/beta --branch main "$src"
```

若分支已分岔，保留受管提交，依同步章節核對差異，勿刪除或覆寫 checkout。強制結束也可能留下與目的目錄同層的 `.thala-add-*` 私有暫存目錄。確認沒有 `repo add` 正在執行、該目錄確屬中斷的種入且未被登記後，才逐一清除。不要用萬用字元批次刪除。

<a id="pause"></a>
## 暫停與恢復

主機端用同一份 `THALA_HOST_ENV` 選定部署。第一次使用前先依第 3 節備份並升級到支援 schema 8 的版本。直接部署和容器都能用這兩個指令，容器仍只有一個 repo。以下接續前面的 `ctl` 設定。將 `claim-a` 換成未結案的 claim ID。

```bash
"$ctl" pause --claim claim-a --reason "等需求確認"
"$ctl" exec next-step --claim claim-a
"$ctl" exec status --text
"$ctl" resume --claim claim-a
```

若要暫停整個 repo，範圍改為 `--repo`。同一筆請求也會涵蓋暫停期間的新收件，無須逐張操作。只想先看是否已受理時可以省略 `--wait`。

```bash
"$ctl" pause --repo team/beta --reason "核對上游設定" --wait --timeout 120
"$ctl" repo list
# 確認維護結束後再排入恢復
"$ctl" resume --repo team/beta
"$ctl" repo list
```

| 顯示 | 操作時機 |
| --- | --- |
| 排隊中 | CLI 回覆「已排入」。Core 每輪收取結果後按序套用，下一輪起生效。Core 停止時請求保留，恢復排隊期間原暫停仍有效。 |
| 等待目前步驟完成 | 已停止新派工和合併，釋放未啟動的預留，讓出合併位置。已啟動的 job、需要的 candidate ref 與未完成的 git 操作仍會處理。 |
| 已暫停 | 目前步驟已完成。可以進行需要先停派的操作。退役 worktree、分支與到期 ref 的清理繼續執行。 |

`pause --wait` 預設等 120 秒。`--timeout 0` 只核對一次，逾時退出碼為 5，請求仍有效。用 `status --text`、`next-step --claim ID` 或直接部署的 `repo list` 查狀態、理由、`opened_by`、`opened_unix` 和在途項目。時間為 Unix 秒。身分是執行 CLI 的 UID 或 SID，共用帳號無法區分個人。理由限 1 至 256 個字且不含控制字元，會存入資料庫並提供給 monitor，請勿填入機密。

- 重複請求會回覆 `changed=false`，保留原理由。若在套用前已排入恢復，同一批處理後會保留原預留和合併順位。要避免解除較新的暫停，可用 `resume --claim claim-a --expect-seq N`，其中 N 取自原暫停的 `opened_seq`。
- 單張和 repo 可同時暫停。恢復其中一層時留意回覆列出的其他範圍。暫停父 claim 可暫緩整組結案，已建立的子 claim 仍可獨立派工。若要一起停派，請暫停 repo。父 claim 完成時仍會一併結案子 claim，結案也會結束該張的暫停請求。
- 暫停跨重啟保留。可取消或先回答問題，恢復後才重新核對回答、授權、目標分支及 gate，從下一步繼續。暫停本身不扣重試，也不延長授權、逾時或保留期限。
- 暫停不降低健康狀態。`intake`、`drain`、ReleaseSwitch、隔離事故和同步上游各自生效。維護切換期間不接受新的暫停或恢復，恢復也不會打開其他派工閘門。

## 在服務執行中移除或重新加入 repo

先停止向要移除的 repo 送件。其餘 repo 不必排空。以下接續上方的 instance 設定。

```bash
"$ctl" repo list
"$ctl" repo remove --repo team/beta
"$ctl" repo list
"$ctl" exec admin check-config
"$ctl" exec doctor --strict
"$ctl" exec status --json
```

移除只取消登記，保留原 checkout 和 SQLite 歷史。仍可用 `status --claim` 查詢已結案 claim，重新送件前須先加入該 repo。清單只剩一筆時仍用清單格式，最後一筆不能移除。出現「取消登記待載入」時等下一輪再查。確認該 ID 不再列出後，其他 repo 的派工與合併會照原有閘門繼續。

| 拒絕原因 | 下一步 |
| --- | --- |
| repo 暫停或請求排隊中 | 排入恢復，等 Core 套用後再用 `repo list` 核對。 |
| 未結案 claim、執行中 job 或未完成的 git 操作 | 依印出的識別查詢進度，待工作正常結束及收取後重試。 |
| 存留 worktree | 核對列出的路徑、SQLite 登記與 `git worktree list`，先讓原有回收流程完成。勿手刪工作目錄或 Git 管理資料。 |
| 正在同步或同步驗證中斷 | 等同步結束，或重跑原 `sync-target` 完成驗證後再移除。 |
| 等鎖逾時、全域變更尚未生效 | 依提示稍後重試，或先還原全域變更、另排重啟。其他 repo 保持原狀。 |

記下移除時印出的 checkout 路徑。指令會在設定目錄以 `0600` 保存 `repo-checkout-*.json`，只記錄保留路徑，供原單 repo 或自訂目錄重加時定位。請與設定一同備份。再次加入時請重新指定目標分支及需要的 `--forge-config`。若受管分支有 Thala 自己的合併提交而上游沒有，直接使用上游會列出差異並拒絕。核對保留的版本後以原 checkout 本身登記。

```bash
kept="$HOME/.local/share/thala/$instance/data/git/team/beta"  # 依移除時印出的路徑調整
git -C "$kept" show-ref --heads
"$ctl" repo add --repo team/beta --target-branch main "$kept"
"$ctl" repo list
```

重加會沿用原目錄和歷史。候選 ref 恢復按原保留規則回收，仍有 evidence 引用的 ref 繼續保留。上游是否可快轉另依[日常同步上游](#sync-target)判斷。

日常維護請參閱[受阻原因、隔離事故裁決與多 repo 指令範圍](m7-blocked-resume.md)。

## 1. 記下原部署與目標

以該部署的非 root 帳號在現役版本的 Thala 原始碼根目錄操作。以下用 Bash，先依[直接部署布局](m6-design/wp-a0-direct-deploy.md)替換實際 instance 與路徑。將 `m7_src` 設為與目標映像同一提交的完整原始碼根目錄。若現役版本已是該提交，可用 `m7_src="$PWD"`。`B` 要在這三個部署目錄之外，空間足夠且僅部署帳號能讀取。使用既有、可信任的 `ctl.env`，`thala-ctl` 會以 shell 載入它。

```bash
set -euo pipefail
umask 077
instance=example
C="$HOME/.config/thala/$instance"
S="$HOME/.local/share/thala/$instance/data"
P="$HOME/.local/share/thala/$instance/runtimes"
B="$(mktemp -d "$HOME/thala-before-repos.XXXXXXXX")"
export THALA_HOST_ENV="$C/ctl.env"
ctl_before="$PWD/scripts/container/thala-ctl"
ctl="$ctl_before"
m7_src=/srv/src/thala-m7
ctl_m7="$m7_src/scripts/container/thala-ctl"
"$ctl_m7" seed-repo --help | grep -F -- '--repo ID'
python3 -I scripts/direct/ctl-env.py check --instance "$instance" \
  --config "$C/daemon.json" --runtimes-dir "$P"
"$ctl" preflight
"$ctl" volume-key
"$ctl" exec status --runtime
"$ctl" exec admin claims
"$ctl" exec doctor --strict
```

每個 `thala-ctl` 命令都要看退出碼與首行 `OK`、`REFUSED` 或 `FAILED`。內層 JSON 在首行之後。記下 volume key 與派工狀態。暫停外部同步與送件，保存現役 runtime、原 repo 的 HEAD 與各受管分支 tip。以下示範原 `repo_dir` 為 `$S/git/repo`、目標為 `main`。實際目標不一定等於 HEAD，請按原值逐支確認。

```bash
alpha="$S/git/repo"
readlink "$P/current" > "$B/runtime"
git -C "$alpha" rev-parse HEAD refs/heads/main | tee "$B/alpha.before-drain.refs"
git -C "$alpha" fsck --full --no-dangling
git -C "$alpha" diff --name-status --
git -C "$alpha" ls-files --others
git -C "$alpha" diff --cached --name-status HEAD --
```

**以受管 repo 的物件和 refs 核對合併結果。** 將上面的 tip 與種入紀錄及後續核准的分支更新比對。Thala 合併時以舊 tip 為條件更新目標 ref（CAS），保留 index 和工作檔。若 HEAD 指向該分支，最後一行可能顯示看似要撤銷合併的差異。這是正常現象，不能只憑 `git status --porcelain` 有輸出就認定有人改檔。要看合併後的內容，請用 `git -C "$alpha" show refs/heads/main:路徑`。

另查有沒有人直接修改受管目錄。`diff` 不加 `--cached` 會列出工作檔與 index 的差異，`ls-files --others` 會列出未追蹤的檔案（含被忽略的檔案）。若 index 與 HEAD 不同，將 `checkout_base` 設為種入或上次實際檢出時已核對的提交，再用 `git -C "$alpha" diff --cached --name-status "$checkout_base" --` 確認 index 是否仍與當時一致。不要假設基準一定是 HEAD 的上一個提交。

若 refs 無法對上紀錄、`fsck` 失敗、檔案或 index 有來歷不明的變更、正在換版或仍有不明的派工閘門，先釐清。不要重設 HEAD、覆寫工作檔、重種原 repo 或修改資料庫來通過檢查。

## 2. 在來源 repo 準備 gate

Core 從每個 claim 的目標分支 tip 讀取 `.thala/gates/<id>.json`，檔名須與 `id` 相同。定義、入口與測試都要先提交到來源 repo 的目標分支。只修改受管目錄的工作檔不會生效。兩邊可以各有 `integration` 第 1 版。若原 repo 已有 gate，保留既有定義，修改內容時提高該 repo 的 `revision`。plan 要釘選正確版本，並讓出貨必跑的 gate 對應到驗收標準。

### Rust 的 alpha

適用於有 `Cargo.lock`、函式庫和測試的 Rust 專案。受管直接部署的 [wrapper](../crates/thala-daemon/src/wrapper.rs) 會為 job 設定離線 Cargo，使用 `paths.program_root/cargo-vendor`。先確認該目錄可讀且已涵蓋鎖定的相依套件。缺少套件時要先準備相容的 runtime。`.thala/gates/integration.json` 可寫成以下內容。

```json
{
  "id": "integration",
  "revision": 1,
  "how_to_execute": "cargo test --locked --lib --tests --jobs 4",
  "required_environment": "runner=cargo-test",
  "evidence_surfaces": ["base", "spec", "integration_tree"],
  "ship_required": true,
  "implementation_paths": [".thala/gates/integration.json"]
}
```

`cargo-test` 需要明列測試目標。先在乾淨 checkout 執行相同命令，確認確實有測試。不要在命令裡串接 shell 指令。

### Python 的 team/beta

假設 repo 根目錄有 `sample_math.py`，`tests/test_math.py` 透過 `import sample_math` 使用它。將 `sample_math` 換成實際測試會載入的模組名稱。`.thala/gates/integration.json` 如下。

```json
{
  "id": "integration",
  "revision": 1,
  "how_to_execute": ".thala/gates/integration/run.py",
  "required_environment": "runner=worktree-exec\npackage=sample_math",
  "evidence_surfaces": ["base", "spec", "integration_tree"],
  "ship_required": true,
  "implementation_paths": [".thala/gates/integration.json", ".thala/gates/integration/"]
}
```

在 `.thala/gates/integration/run.py` 放入入口。

```python
from pathlib import Path
import sys
import unittest

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root))
suite = unittest.defaultTestLoader.discover(str(root / "tests"))
if not suite.countTestCases():
    raise SystemExit("沒有找到測試")
result = unittest.TextTestRunner(verbosity=2).run(suite)
raise SystemExit(0 if result.wasSuccessful() else 1)
```

先在來源 checkout 執行 `python3 -B .thala/gates/integration/run.py`。確認 `toolchain_executables.python3` 指向可用的 Python 3.8 以上版本。實際的 [worktree-exec runner](../crates/thala-daemon/src/gate_runner.rs) 會啟動 Python，故 `how_to_execute` 第一項直接填相對入口路徑。測試要在同一程序載入每個 `package=` 指定的模組，模組檔必須在此次 worktree 內。另開 Python 子程序、載入系統安裝版或執行後入口內容改變都無法通過驗證。單獨執行入口只能先檢查測試，正式 evidence 仍由 runner 產生。

在 beta 的來源 checkout 確認 HEAD 就是已審核的 `main`，再製作包含 HEAD 與目標分支的完整 bundle。若需要其他分支，另列出對應 ref。

```bash
src=/srv/projects/beta
test "$(git -C "$src" symbolic-ref HEAD)" = refs/heads/main
test -z "$(git -C "$src" status --porcelain)"
git -C "$src" show HEAD:.thala/gates/integration.json
git -C "$src" rev-parse HEAD refs/heads/main > "$B/beta.refs"
git -C "$src" bundle create "$B/beta.bundle" HEAD refs/heads/main
git -C "$src" bundle verify "$B/beta.bundle"
git bundle list-heads "$B/beta.bundle" HEAD refs/heads/main
```

## 3. 備援操作，排空並建立可退回的離線備份

繼續暫停送件、外部同步與其他維運作業。`drain` 停止新派工，並等待執行中的 job 與未完成 git 操作歸零。若部署已停機，確認 user unit 與其所有程序都已停止，略過排空與停止指令，直接做離線備份。保留原先停機及派工狀態，未獲准啟動時也略過換版、啟動及送件步驟。

```bash
"$ctl" exec drain --wait --timeout 600
"$ctl" exec drain status --json
```

記下這次的 `opened=true` 及 `opened_seq`。若為 `opened=false`，原閘門屬於先前操作，先確認原因，不可自行重開。若逾時，保留閘門並查看剩餘項目。確認 `active_jobs` 與 `pending_git_operations` 都為 0，且沒有其他程式寫入後才繼續。

```bash
"$ctl" down
```

服務停止後再次記下原 repo 的狀態。與步驟 1 的 `alpha.before-drain.refs` 比對，若有差異，先核對排空期間完成的合併。以停機時的 refs 核對備份。

```bash
git -C "$alpha" rev-parse HEAD refs/heads/main | tee "$B/alpha.refs"
```

確認兩次記錄之間的變化都有依據後，複製並檢查備份。

```bash
cp -a --reflink=auto -- "$C" "$B/config"
cp -a --reflink=auto -- "$S" "$B/data"
cp -a --reflink=auto -- "$P" "$B/runtimes"
git -C "$B/data/git/repo" rev-parse HEAD refs/heads/main | cmp "$B/alpha.refs" -
git -C "$B/data/git/repo" fsck --full --no-dangling
```

保留整份設定、稽核、SQLite 與其附屬檔、Git 物件和 refs、claim、release 與 runtime。若有自訂目錄在上述路徑之外，另做同一時間點的離線備份。備份含憑證，須限制存取，暫存的 user unit run 目錄不需備份。下例依產生器預設 `paths.state_db` 查詢備份，若實際檔名不同請調整。

```bash
python3 -I - "$B/data/state/state.db" <<'PY'
from pathlib import Path
import sqlite3
import sys

db = sqlite3.connect(Path(sys.argv[1]).resolve().as_uri() + "?mode=ro", uri=True)
if db.execute("PRAGMA quick_check").fetchall() != [("ok",)]:
    raise SystemExit("備份資料庫檢查失敗")
for row in db.execute("""
    SELECT repo, target_branch, closure_kind, count(*) FROM claims
    GROUP BY repo, target_branch, closure_kind ORDER BY repo, target_branch
"""):
    print(row)
for row in db.execute("SELECT path FROM worktrees WHERE deleted_seq IS NULL"):
    print("仍有登記的 worktree", row[0])
PY
```

核對所有歷史 claim，包含已結案的資料。清單模式新建的 worktree 與隔離目錄分別使用 `worktree_root/.repos/<repo_id>/` 及 `isolation_root/.repos/<repo_id>/`。既有 worktree 留在原路徑，沿用原規則清理。舊的未登記實體 worktree 仍由原隔離目錄處理。不要搬目錄或改寫登記。worktree 清理不受 candidate ref 保留期控制。

- 原 `repo_id` 非空時，沿用其精確大小寫、原 `repo_dir` 及原來的目標分支。歷史資料若與設定不符，先停止轉換。
- 原 `repo_id` 為空或省略時，只有歷史 claim 唯一指向同一非空 repo，且已與原 checkout 核對，才能沿用這個識別。若沒有歷史 claim，由管理者明確指定原 repo 的識別。若歷史有空值、不同識別或來源不明的舊 gate，保留單 repo 設定，先釐清來源。不要猜測名稱或改寫歷史。

若目前仍使用舊程式，先保留單 repo 設定及本次排空閘門，用既有的 `"$ctl" up --resume-fresh` 和 `"$ctl" upgrade-runtime "$M7_IMAGE"` 切到經驗收的多 repo 版本。`M7_IMAGE` 是已備妥的本機映像。核對 runtime、release、原派工閘門與 `doctor --strict` 後再次 `"$ctl" down`。已使用多 repo 版本則略過這次換版。

## 4. 備援操作，離線轉換設定並只種入 beta

先切換主機端的 `thala-ctl`，沿用原 instance 的 `THALA_HOST_ENV`。`upgrade-runtime` 不會更新步驟 1 的原始碼目錄。若仍用 0.0.2 或 0.0.3 的腳本，種入時會遇到 `seed-repo 未知參數 --repo`。

```bash
ctl="$ctl_m7"
```

保留 `daemon.json` 所有其他欄位，將頂層 `repo_id`、`repo_dir` 和可選的 `forge` 移到第一筆。加入非空的 `repos` 清單。以下為變動部分，範例路徑需換成實際的絕對路徑，JSON 不會展開環境變數。

```json
{
  "repos": [
    {"repo_id": "alpha", "repo_dir": "/srv/thala/data/git/repo"},
    {"repo_id": "team/beta", "repo_dir": "/srv/thala/data/git/team/beta", "target_branch": "main"}
  ]
}
```

原 repo 省略 `target_branch` 可讓 claim 照原本的分支提交。beta 明定只接受 `main`。識別可以是單段或 `owner/name`，各段限 ASCII 英數、底線、連字號與點，不可以點結尾或使用 `.git`。識別和目錄各自都不能重複、僅大小寫不同或互相包含。不可經過符號連結、使用 `..`、共用 Git 物件庫，或與受管資料重疊。checkout 及其父子目錄都要避開 SQLite、state、runtime、release、憑證快取、worktree 和隔離目錄等受管路徑。新 repo 使用獨立目錄，首次種入前須不存在或為空。

若原本設定了 `forge`，完整保留在原 repo 下。另一筆有需要時另設其 `repo_slug` 與存取設定。Linux 上的 [實際 forge 呼叫](../crates/thala-daemon/src/github.rs) 仍要求獨立的 `forge_uid`，同 UID 產生器預設不提供。

同 UID 直接部署沒有獨立的 `forge_uid` 時，`doctor --text` 會為已設定 forge 的 repo 顯示「forge 查詢不適用」，`doctor --json` 對應的 `kind` 為 `forge_not_applicable`。PR 與 issue 的 snapshot 不會更新，派工、gate 與合併仍可照常進行。不要以部署帳號填補獨立 UID。

以下範例將完整新設定寫入同目錄下尚不存在的 `daemon.next.json`。請先把 `alpha_id` 換成步驟 3 確認過的原識別，原本為空也必須先核對歷史。這個範例只為 beta 啟用本機 Git。

```bash
alpha_id=alpha
python3 -I - "$C" "$alpha_id" "$alpha" "$S/git/team/beta" <<'PYTHON'
from pathlib import Path
import json
import sys

directory = Path(sys.argv[1])
old_id, old_dir, new_dir = sys.argv[2:]
config = json.loads((directory / "daemon.json").read_text(encoding="utf-8"))
if "repos" in config or config.get("repo_dir") != old_dir:
    raise SystemExit("設定不是預期的原單 repo")
if not old_id or config.pop("repo_id", "") not in ("", old_id):
    raise SystemExit("請核對原 repo 識別")
first = {"repo_id": old_id, "repo_dir": config.pop("repo_dir")}
forge = config.pop("forge", None)
if forge is not None:
    first["forge"] = forge
config["repos"] = [first, {"repo_id": "team/beta", "repo_dir": new_dir, "target_branch": "main"}]
with (directory / "daemon.next.json").open("x", encoding="utf-8") as output:
    json.dump(config, output, ensure_ascii=False, indent=2)
    output.write("\n")
PYTHON
```

在本機核對差異與原檔擁有者。以下先用新版本的 CLI 檢查暫存檔，看到 `repo=alpha` 與 `repo=team/beta` 且無錯誤才換檔。

```bash
chmod 0600 "$C/daemon.next.json"
"$P/current/thala/bin/thala" --config "$C/daemon.next.json" admin check-config
mv -T -- "$C/daemon.next.json" "$C/daemon.json"
"$ctl" seed-repo --repo team/beta "$B/beta.bundle"
beta="$S/git/team/beta"
git -C "$beta" rev-parse HEAD refs/heads/main | cmp "$B/beta.refs" -
git -C "$alpha" rev-parse HEAD refs/heads/main | cmp "$B/alpha.refs" -
git -C "$beta" show refs/heads/main:.thala/gates/integration.json
"$ctl" exec admin check-config
"$ctl" preflight
```

核對兩個 checkout 的擁有者。若舊版種入的根目錄權限為 `0755`，確認它由部署帳號擁有後收緊為 `0700`。不要遞迴更改專案檔案的權限。

第一次種入應顯示 `CLONED`。必須重試時可加 `--if-same`，僅在目的 HEAD 和來源相同時回報 `SAME`。它不會更新分支或核對所有檔案，仍要比對 refs。缺少識別、識別未登記、來源缺 HEAD 或目的 HEAD 不同時，先停下查明，不可刪除原 checkout。

## 5. 備援操作，檢查後恢復原有服務狀態

```bash
"$ctl" up --resume-fresh
"$ctl" volume-key
"$ctl" exec drain status --json
"$ctl" exec status --text
"$ctl" exec status --runtime
"$ctl" exec doctor --json
"$ctl" exec doctor --strict
"$ctl" exec decision-queue --text
```

確認 volume key 不變，歷史 claim 仍屬原 repo。`doctor` 的 `repos` 應各有一筆，沒有 `error`。有錯時查看 `entries` 的 repo、claim 和說明。`status --runtime` 的並行數量按 repo 顯示，閒置時可為 0。決策佇列可以是空的。清單模式的預設 JSON 每項含 `repo`、`claim`、`question`，舊單 repo 格式仍為 `[claim, question]`。

只有在原本已開放派工、確認本次持有 Drain 且已獲准恢復時，將 `seq` 設為步驟 3 記錄的 `opened_seq`，執行 `"$ctl" exec drain --reopen --expect-seq "$seq"`，再執行 `"$ctl" health`。保留原本的停工、停止送件或其他閘門。Drain 尚開啟時 health 可能顯示降級。

同 UID 直接部署沒有獨立的 `forge_uid` 時，`health` 略過 forge 刷新，`status --runtime` 的 `refresh` 也不列出 `forge_refresh`。`docker_api_probe` 等其他刷新仍照常檢查。單有「forge 查詢不適用」這項診斷時，`doctor --strict` 會通過。

forge 查詢適用且啟用定期刷新時，`health` 會按每個 repo 的週期檢查。某個 repo 刷新逾期超過三個週期，其他 repo 的成功紀錄不會清除這項降級。請檢查該 repo 的憑證與待處理請求。

恢復送件後才用兩份已核准的完整 `SubmitRecord` 驗證。兩個 `claim` 必須全域唯一。第一份填原 `repo` 及 `target_branch`，第二份填 `team/beta` 與 `main`，分別附上該 claim 的 spec、授權、budget 和 workflow。多 repo 不使用未指定 repo 的 `--smoke`。

```bash
"$ctl" exec submit --file "$alpha_submit"
"$ctl" exec submit --file "$beta_submit"
"$ctl" exec status --json
"$ctl" exec decision-queue --json
"$ctl" exec next-step --claim "$beta_claim"
```

上例的 `alpha_submit`、`beta_submit` 是完整檔案的絕對路徑，`beta_claim` 是第二份的 claim 識別。核對兩個 plan 各自使用來源 repo 的 gate、佇列問題歸屬正確，且合併只改變對應目標分支。共用 slot 或額度不足時可能依全域順序等待。送件前的設定檢查不會執行 gate，請另核對兩邊實際回收的 evidence。

## 6. 備援操作，退回舊版或離線移除

- 設定檢查失敗且尚未換檔時，保留舊設定。已換檔但新程式尚未寫入任何多 repo 狀態時，停機後可將備份的 `daemon.json` 以原權限放回，保留 beta checkout 供排查，再以原單 repo 設定檢查。
- 通常直接使用上方 `repo remove`。若受限於舊版工具而只能離線處理，先備份並記下原路徑。確認 beta 無未結案 claim、未完成 git 操作及存留 worktree，排空停機後從 `repos` 移除 beta，保留原 checkout、歷史與 alpha 的清單形式，重做設定和啟動檢查。手動移除沒有路徑紀錄，若原先使用自訂目錄，應以原登記離線還原。
- 0.0.4 與更早的程式會拒絕開啟 schema 8。0.0.3 也無法解讀按 repo 區分的 gate 儲存鍵。先停止送件、排空停機，另存目前完整部署與操作紀錄，核對換版後發生的提交、合併和外部操作。還原會放棄備份以後的狀態，須取得資料損失的明確同意。將現有目錄移到保留位置，再將同一時間點的 `$B/config`、`$B/data`、`$B/runtimes` 與自訂備份各自還原到原絕對路徑，保留權限、連結和擁有者。只切回程式、只還原 SQLite 或刪除 beta 設定都不足以退版。若備份來自新版，另需有與目標舊版對應的完整備份才可退回。
- 還原步驟 3 的完整備份後，以 `ctl="$ctl_before"` 切回與備份對應的主機端工具。核對 `P/current`、原 HEAD、各目標分支、volume key、歷史 claim 與 `doctor --strict`。依原來服務狀態決定是否使用 `up --resume-fresh`，既有部署不可使用 `up --fresh` 重新初始化。未確認完整性或沒有可用備份時保持停機。

<a id="sync-target"></a>

## 7. 日常同步上游

第一次植入用 `seed-repo`。之後上游前進時，用 `thala-ctl sync-target [--repo ID] [--branch BRANCH] [--timeout SECS] [來源]` 快轉一個已存在的本機分支。限 Linux 同 UID 直接部署，須有獨立的 `.git` 目錄。先確認運作中的 Core、daemon 和操作用的 CLI 都已更新到支援同步的版本，舊版不會避開正在同步的 repo。

沿用第 1 節的部署帳號、`THALA_HOST_ENV`、`ctl`、`alpha`。依來源選一行執行。

```bash
"$ctl" sync-target --repo alpha                         # 既有 origin
"$ctl" sync-target --repo alpha --branch main /srv/projects/alpha
"$ctl" sync-target --repo alpha ./alpha.bundle
"$ctl" sync-target --repo alpha https://example.invalid/alpha.git
"$ctl" sync-target --branch main ./alpha.bundle        # 舊單 repo 設定
```

- `repos` 清單即使只有一筆也要指定完全相符的 `--repo`。預設用已登記的 `target_branch`，未指定目標時取 HEAD 所在分支。若 HEAD 已分離，請提供分支短名。不能覆寫登記的目標或同步 job 的 `thala/` 分支。
- 來源須提供同名的 `refs/heads/<分支>`。可用 `git -C "$src" bundle create "$PWD/alpha.bundle" refs/heads/main` 製作，只有 HEAD 的 bundle 不適用。相對路徑從執行命令的目錄算起。也可指定既有 remote。若初次種入的 bundle 已搬走，請明列新來源。
- 遠端沿用操作人的 Git 設定、credential helper 或 SSH agent。請先確認該帳號可免互動讀取上游。不要把憑證放進 URL。同步不新增 remote、憑證檔或暫存 ref，也不改動追蹤分支、標籤與 `FETCH_HEAD`。

### 排空、確認與重試

同步取得指定 repo 的排他鎖，暫停該 repo 的派工和合併，讓已啟動的 job 完成收取。其他 repo 可繼續派工和合併，原本的全域 Drain 也會保留。`--timeout` 只限制等鎖和排空的時間，預設 600 秒。`0` 表示只試一次，服務運作中很容易撞上短暫的共享鎖。若正在切換 release，或該 repo 尚有未完成的 git 操作、非空的 merge queue（含等待最終核准的隊首），命令會拒絕。用 `"$ctl" exec status --json` 與 `"$ctl" exec decision-queue --text` 確認進度，依原流程處理完再重試，不要手動清空佇列。

建立同步標記與抓取物件前，命令會唯讀檢查 `.git/objects`。若目錄權限為 `0775`，命令會拒絕同步（結束碼 3），並建議設為 `0755`。訊息會列出異常總數，依路徑排序，最多顯示前 20 項。此時分支、物件與既有權限都不變，不會新增或移除同步標記。請核對擁有者與群組，修正列出的項目後重試。若仍有異常，重試會列出剩餘項目中的前 20 項。Git 產生的 `2750` 目錄與 `0440` 物件可以保留，命令會在同步後修正。

同步取得上游物件，確認能快轉，重查佇列和 git 操作，再以舊 tip 為條件執行 CAS。接著跑 `git fsck --full --no-dangling`，將可安全修正的物件目錄與檔案權限還原為 `0755` 和 `0444`，最後才恢復該 repo。成功時核對輸出的 `old`、`new` 與 `git -C "$alpha" rev-parse refs/heads/main`。命令只推進分支，不重設工作檔或 index。要檢查新內容，使用 `git -C "$alpha" show refs/heads/main:.thala/gates/integration.json`。

| 狀況 | 操作 |
| --- | --- |
| 分岔或上游落後 | 查看兩端 tip 和各自獨有的提交數。在來源整合本地提交，待上游包含目前 tip 後重跑。 |
| CAS 時分支已變動 | 保留並行更新。重新核對本地與來源的 tip，再執行同步。 |
| 連線或抓取失敗 | 核對權限、來源與同名分支後重試。即使只匯入部分物件，也會檢查物件庫和權限。 |
| 程序中斷、fsck 或抓取後的物件權限檢查失敗 | 分支可能已前進。先查明物件完整性、連結、擁有者或權限異常，再重跑同一命令。即使兩端 tip 相同也會重驗。保留 `.git/thala-sync-target.pending`，驗證成功才由命令移除。標記存在時該 repo 繼續暫停。不要強制回退分支或遞迴放寬權限。 |

### 未結案的 claim 與 gate revision

快轉不會結案、改寫既有 plan 或刪除 evidence。尚未入列或已離列的 claim 可在同步後繼續。原有 ship candidate 的目標若已移動，Core 在出貨時依 `TargetMoved` 重新組合，按新 ship candidate 核對必跑的 gate 與最終核准。[整合測試](../crates/thala-daemon/tests/m7_repo_upgrade/sync.rs)中，同一份 candidate 的 build 和 unit gate 各跑一次，integration gate 在新的 ship candidate 上再跑一次，重新核准後才合併。

同步命令和 `submit` 都不會自行登記 gate。Core 下一輪處理該 repo、該目標分支的未結案 claim 時，從新 tip 讀取 `.thala/gates/*.json`，把新 revision 和來源 commit 寫入 `gates`。沒有這類 claim 就不會登記，也不會單獨要求核准。修改定義時須提高 revision，舊版和原 plan 的釘選仍保留。若新版為 `ship_required`，舊釘選未明示允許降版時，測試確認會重新規劃。受管同 UID 部署仍須依 [M6 Q53](m6-spec.md) 在另一份 checkout 獨立重驗。

### 多 UID 容器的手動程序

多 UID 容器的 Core 與 job 使用不同 UID，`sync-target` 會拒絕。已獲授權的容器維運請依原手動程序操作。

1. 暫停外部寫入，執行 `thala-ctl exec drain --wait --timeout 600`，記下 `opened` 與 `opened_seq`。確認執行中的 job、未完成的 git 操作和 merge queue 都已清空。
2. 以 Core UID 在受管 checkout 內記下目標舊值，將上游同名分支 fetch 到本次專用的暫存 ref。確認 `git merge-base --is-ancestor "$old" "$new"` 回傳 0。回傳 1 表示不能快轉，其他錯誤須先排查。
3. 核對分支後執行 `git update-ref "refs/heads/$branch" "$new" "$old"`，再執行 `git fsck --full` 並清除本次暫存 ref。任一步失敗就保留 Drain，先核對實際 tip 和物件庫。
4. **手動 fetch 後必須執行 `thala-ctl reload`**。`core.sharedRepository=0640` 可能讓新目錄為 `2750`、檔案為 `0440`，導致 job UID 讀不到物件。daemon 啟動時會修正權限。確認服務、物件權限與 `thala-ctl exec doctor --strict`，只在本次開啟 Drain 且獲准恢復時用 `thala-ctl exec drain --reopen --expect-seq "$seq"` 重開，最後執行 `thala-ctl health`。
