# CI root-mode 步驟安裝同次建置隔離探針

- 根因與證據：
  - `crates/thala-daemon/src/isolation_run.rs` 第 38 行將 `PROBE_BINARY` 固定為容器內路徑 `/opt/thala/bin/thala-isolation-probe`，`configured_probe_binary()`（第 359–365 行）在未設測試覆寫時一律回傳 `(PathBuf::from(PROBE_BINARY), true)` 並降權執行。
  - `docker/Dockerfile` 第 253、281、310 行將 `thala-isolation-probe` 安裝到三種容器映像的 `/opt/thala/bin/thala-isolation-probe`（`root:root` `0555`），因此容器內 root-mode 測試可正常執行探針；但 `.github/workflows/tests.yml` 的 `root-mode uid tests` 步驟（第 101–225 行）雖在同一次 `cargo test -p thala-daemon --features test-support --no-run --message-format=json` 建出 `thala-isolation-probe`，卻未將其安裝至 `/opt/thala/bin/thala-isolation-probe`，使 12 個 `m4_wp8::*` 與 `isolation_run::tests::m5_iso10_root_peer_launch_and_release_keep_checkpoint_comparable` 在 GitHub runner 上因 `No such file or directory (os error 2)` 觸發 doctor `IsolationLeak`。
- 修法與理由：
  - 僅調整 `.github/workflows/tests.yml` 的 `root-mode uid tests` 步驟：自同一份 `/tmp/thala-test-artifacts.jsonl` 篩出 `target.name == "thala-isolation-probe"`、`target.kind` 含 `"bin"` 且 `profile.test == false` 的非測試二進位，驗證存在且可執行後，在執行任何 root-mode 測試前以 `sudo install -d -o root -g root -m 0755 /opt/thala /opt/thala/bin` 與 `sudo install -o root -g root -m 0555 "$probe_exe" /opt/thala/bin/thala-isolation-probe` 安裝，並檢查安裝退出碼。
  - 不更動 `crates/thala-daemon/src/isolation_run.rs`、不新增環境變數覆寫、不放寬任何隔離斷言，使 runner 驗證與容器內完全一致的固定探針路徑、權限與降權行為。
- 容器內產品路徑與既有 pin 證據：
  - `crates/thala-daemon/src/isolation_run.rs` 與 `docker/Dockerfile` 皆無變動，容器內產品路徑維持 `/opt/thala/bin/thala-isolation-probe`；`.github/workflows/tests.yml` 維持既有的 `ubuntu-24.04`、checkout SHA 與 Rust 1.96.1 pin，`.github/workflows/policy-check.yml` 與 `.project-policy.yml` 的 `policy_version: 1.0.19` 與引擎 pin 維持不變。
- 本機自動化檢查：
  - 新增 `crates/thala-daemon/tests/ci_root_probe_workflow.rs`（含負例變異測試、bash 語法檢查、policy pin 檢查與探針空輸入煙霧測試），在 `cargo test` 中持久驗證。
