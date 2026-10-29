# m5-workflow-samples-children r16 雲端報告（子任務 2/15：GS1）

結論：**完成並推送**。wt 分支 `wt/m5-core/m5-workflow-samples-children` 新 commit `80859b5`（父為 `0406d22`，起點 HEAD 已核對一致）。

## 做了什麼

### 1. harvest：selector／comparison job 組出 evidence（`crates/thala-daemon/src/harvest.rs`）

依編排者 10-29 的輸出契約實作。先查既有慣例：M2 §6.4、§6.9、reviewer 輸出、`agents/*` 都沒有推薦欄位的既有命名，因此照裁決用 `recommended`／`preferred`。`agents/*` 只會剝除 skill 回報鍵，payload 會原樣傳到 harvest，所以 `agents/` 不必改。

- **辨識 selector job**（`selector_selection`）：workflow 為 GenerateSelect，job stage 是 `SelectionContract.selector`，且沒有 candidate／ship candidate 輸入（以 `StageInput::Spec` 派出）。這同時是 m2-adv-24 要求的「harvest 以 stage 契約把關」。
- **辨識 comparison job**（`comparison_seed_pair`）：workflow 為 CompareTournament，job stage 是 plan 中第一個輸出 Review 的 reviewer stage（與 domain `comparison_stage` 同規則），且沒有 candidate／ship 輸入。
- **selector 的 evidence**：payload 的 `recommended` 必須是 seed_inputs 的鍵，而且 candidate 的 BuildId 要相符（與 `evidence_admissible` 的 selector 路徑同一比對）。
  - subject：被推薦的 candidate。
  - required_surfaces：該 candidate 的現行 surfaces。
  - verdict：Pass。
  - criteria：`SelectionContract.criteria` 中對得到 spec 驗收標準者；對不到的略過。
  - candidate_origin：被推薦 candidate 的 origin。
- **comparison 的 evidence**：seed 的 `left`／`right` 是 BuildId，要還原成 candidate。條件是本 claim、現行 spec、已採信、BuildId 相符，且必須唯一。payload 的 `preferred` 必須是這兩端之一。
  - subject：`CandidatePair{left,right}`（升冪）。
  - verdict：`Preferred{winner}`。
  - required_surfaces：與 next_step 的 pair surfaces 同形（Spec，加上兩端皆為 Git 時的 WorkDiff）。
  - criteria：沿用 reviewer 既有的「對到本 stage 的 Review AC」。Preferred evidence 在 criteria 評估中會被排除，所以不影響推導。
- **OutputInvalid**：`invalidate_selection_output` 在 production 的 `build_evidence` 之前呼叫。以下情形判 `Failed(OutputInvalid)`，且不留 evidence：
  - 缺推薦欄位，或欄位不是字串；
  - selector 推薦的不在 seed_inputs；
  - comparison 的 winner 不在 pair 內，或 pair 無法還原。
- 一般 review job（帶 candidate 輸入）完全走原路徑。`build_evidence` 簽名不變，既有測試不動。

### 2. launch：把候選交給 job（`crates/thala-daemon/src/launch.rs` prompt 段）

確認現況：launch 沒有把候選交給 selector／comparison job。prompt 不含候選，worktree 只 checkout target tip。

已補最小 materialize：`selection_prompt_section` 接在 `build_prompt` 之後（不改 `build_prompt` 簽名與 WP13 的 hook），加一段 `# Candidates`：
- selector：列出每個 seed 的 candidate id 與 commit；
- comparison：列出 left／right 的 candidate id 與 commit；
- 指明輸出檔頂層要加的 `"recommended"` 或 `"preferred"` 欄位。

commit 以 domain 的 `GitHistoryPort::commit_of_candidate` 解析（Core 組 ship candidate 時也用它），解析不到就寫「commit 不明」。

### 3. 測試（先紅後綠）

harvest 單元測試 5 條：
- `gs1_selector_recommendation_in_seed_inputs_builds_admissible_selection_evidence`：除了逐欄斷言，也呼叫 domain 的 `evidence_admissible` 與 `evidence_applicability`。
- `gs1_selector_recommendation_outside_seed_inputs_or_missing_is_output_invalid`：5 個反例，含不在 seed、不是 candidate、缺欄位、非字串、payload 非物件。
- `gs1_comparison_preferred_in_pair_builds_preferred_evidence_counted_by_domain`：以 domain 的 `workflow_progress` 確認 Comparisons.done 由 0 變 1，也就是 `preferred_winner` 接受這份 evidence。
- `gs1_comparison_preferred_outside_pair_or_missing_is_output_invalid`：4 個反例。
- `gs1_candidate_review_jobs_keep_the_findings_contract`：守住一般 review job 不被誤判。

launch 單元測試 3 條：
- `gs1_selector_prompt_lists_seed_candidates_with_commits_and_recommended_field`
- `gs1_comparison_prompt_lists_left_and_right_with_commits_and_preferred_field`
- `gs1_candidate_review_prompt_has_no_selection_section`

先紅的紀錄（只有 stub）：6 條失敗，訊息如下。2 條守門測試在 stub 下本來就該綠，實作後仍綠。
- 「selector job（StageInput::Spec、seed_inputs 列出候選）的推薦必須組出 selection evidence」
- 「comparison job（seed_inputs 為 left／right）的 preferred 必須組出 Preferred evidence」
- 「recommended candidate not listed in seed_inputs: selector 輸出不合契約必須判 OutputInvalid」
- 「preferred candidate outside the pair: comparison 輸出不合契約必須判 OutputInvalid」
- 兩條 prompt 測試：「…的 prompt 必須列出…candidate」

實作後 8/8 綠。

## 驗收命令結果

測試以非 root 使用者 `builder` 執行（CARGO_HOME 放在 /tmp）。mingw 已用 apt 安裝。

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-daemon --lib gs1_` | 8 passed |
| `cargo test -p thala-daemon --lib` | 553 passed，1 failed（環境因素，見下） |
| `cargo test -p thala-daemon --features test-support --lib` | 601 passed，1 failed（同一條環境失敗） |
| `cargo test -p thala-daemon --features test-support --test harvest --test harvest_1302 --test launch --no-fail-fast` | 全數通過（38＋21＋43，另有子程序單測） |

唯一的失敗是 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`。原因是 `sync-skills.sh` 呼叫 `rsync`，但雲端容器沒有安裝 rsync（「rsync: command not found」）。這與本項無關，屬環境因素；依規定只能 apt 安裝 mingw，所以未安裝 rsync。

以下依 4b **沒有跑**，由編排者本機重跑：
- 整包 `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast` 全量

## spec_gaps

1. **（重要，本項外的新缺陷）selector／comparison job 在真實 wrapper 下必判 InputMutation。**
   - 機制：launch 把 `job.input.seed_inputs` 原樣寫進 `LaunchRecord.seed_digests`（launch.rs 兩處 LaunchRecord 建構）。wrapper 的 `measure_seed_digests` 把每個鍵當成 worktree 內的檔案路徑量 digest（M3 §6.9.4／§10.4 的檔案語意）。
   - M2 §6.4 的 selection seed 鍵是 candidate id 或 `left`／`right`，值是 BuildId，worktree 裡不存在對應檔案，因此量得空 map。
   - reviewer 一律有 worktree，所以 `workspace_violation` 回 `InputMutation`，job 永遠拿不到 Completed。本項 harvest 修正後，這是 production 剩下的阻擋點。
   - r14 的 e2e 直接建 HarvestRecord、沒有經過 wrapper，所以沒有發現。
   - 建議修法（未做：本項授權只到 launch.rs 的 prompt 段）：
     - 方案一：launch 的 `seed_digests` 排除 selection seed，可用 `harvest::selector_selection`／`comparison_seed_pair` 判定；
     - 方案二：裁決 seed_inputs 兩種語意如何分流。
   - 需編排者裁決並指派。
2. **M3 §2798 文字需更新。**
   - 原文寫「subject 由 InputManifest 機械決定；payload 中任何自報的 subject 一律忽略」。
   - 本裁決改為由 payload 的 `recommended`／`preferred` 在 seed_inputs／pair 的範圍內決定 subject。
   - 待 WP19 在 M2／M3 規格與 §14.6 補登（含 `recommended`／`preferred` 輸出契約與 prompt 段）。
3. **comparison seed 以 BuildId（只取 tree）還原 candidate，可能不唯一。**
   - 同一 tree、不同 base 的兩個 candidate 會有相同 BuildId。
   - 目前限定本 claim、現行 spec、已採信，且要求唯一，否則判 OutputInvalid。
   - 若要根除，seed 需要改帶 candidate id，屬 domain 變更，需裁決。
4. **selection／comparison evidence 也會寫 review_quality 列。**
   - 這符合 §10.4「每份 reviewer evidence 一列」。
   - comparison 的 builder 為 None；selector 的 builder 取被推薦 candidate 的 builder。若不想要，需裁決。
5. **`decision_for_answer` 的 selection_evidence 在 GenerateSelect 下仍為空**（r14 第 4 點，未變）。
   - decision.rs 只收 pair／Preferred evidence，不收 selector 的 Candidate evidence。
6. **commit 解析成本。**
   - `GitHistoryPort::commit_of_candidate` 會掃 `rev-list --all`，只在 selector／comparison job launch 時呼叫。
   - 若要改用 candidate ref 快速路徑，需另行指派。

## 未完成項目

- 本項無未完成項目。
- production 收取路徑（`harvest_job_with_throttle_fence` 只多一行呼叫）沒有用重型夾具單測，交由後續 F-WF6／F-WF9 daemon e2e 子任務覆蓋；但 spec_gaps 第 1 點不解決，e2e 經過 wrapper 時會先撞到 InputMutation。
