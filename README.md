# paulsha-thala

> 取代 `paulsha-cortex` 的全新 AI agent 工作編排核心：Rust＋SQLite、單一狀態權威、Linux 與 Windows 並行、單一 Docker 容器部署並在容器內自我開發。

規範來源：`docs/refactor-plan-v0.3.10.html`（重構計畫 v0.3.10）與 `docs/m1-spec.md`（M1 實作規格）。

## Install

```bash
cargo build --workspace
```

目前為 M1（核心 domain、SQLite、workflow 定義、merge queue 純規則）開發階段，尚無可安裝的 daemon 或 CLI；替換安裝流程見計畫 §19。

## Usage

目前完成的 M1＋M2 能力包含四個 Rust crate：`thala-domain` 提供 claim／spec／plan／workflow 型別、V1～V8 不變式、下一步推導、candidate surface 與 gate 權威（pinned identity、來源須在 target 歷史、ship_required 以最大 revision 判定）、evidence applicability 機械判定與 worktree ownership 規則；`thala-store` 提供 SQLite migration（0001～0003）、append-only 寫入、gate／worktree／candidate ref 表與 `ClaimFacts` 載入；`thala-testkit` 提供記憶體 Git、fixture builders 與雙路 store 驗證；`thala-git` 以系統 git CLI 提供 candidate identity、touched paths（NFC 正規化）、merge preview 與 archive／resync 等 git 操作。M2 仍是 library，尚未提供使用者 CLI 或 daemon（M3），以下命令用於開發與驗證 workspace。

```bash
cargo fmt --all -- --check                              # formatting gate
cargo test --workspace                                   # Linux 單元／契約測試
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu   # Windows 契約檢查
cargo clippy --workspace --all-targets -- -D warnings
```

**前置（thala-git）**：`thala-git` 以系統 `git` CLI 實作（`merge-tree --write-tree`、patch-id、worktree 等 plumbing），需要 git ≥ 2.38；`GitCli::open` 會檢查版本，低於 2.38 即回錯。若 git 不在 PATH 上，可設環境變數 `THALA_GIT_BIN` 指定 git 執行檔路徑。測試與 fixture 一律使用暫存目錄與空的 global git config，不讀寫使用者的 git 設定。

**前置（Windows 交叉檢查）**：`rustup target add x86_64-pc-windows-gnu`，並安裝 mingw-w64（Debian／Ubuntu：`sudo apt-get install -y gcc-mingw-w64-x86-64`）。`rusqlite` 的 `bundled` 特性在交叉編譯時需要 mingw 編譯 `sqlite3.c`；linker 與 `CC_x86_64_pc_windows_gnu` 設定已寫在 `.cargo/config.toml`。Windows 原生（MSVC）環境不需要 mingw。

## Version

`VERSION` 是本 repo 版本的唯一來源；release tag 為 `vX.Y.Z`。版本語意依 `.project-policy.yml` 的 `policy_profile: flat`。
