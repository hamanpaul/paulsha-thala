# paulsha-thala

> 取代 `paulsha-cortex` 的全新 AI agent 工作編排核心：Rust＋SQLite、單一狀態權威、Linux 與 Windows 並行、單一 Docker 容器部署並在容器內自我開發。

規範來源：`docs/refactor-plan-v0.3.10.html`（重構計畫 v0.3.10）與 `docs/m1-spec.md`（M1 實作規格）。

## Install

```bash
cargo build --workspace
```

目前為 M1（核心 domain、SQLite、workflow 定義、merge queue 純規則）開發階段，尚無可安裝的 daemon 或 CLI；替換安裝流程見計畫 §19。

## Usage

```bash
cargo test --workspace                                   # Linux 單元／契約測試
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu   # Windows 契約檢查
cargo clippy --workspace --all-targets -- -D warnings
```

**前置（Windows 交叉檢查）**：`rustup target add x86_64-pc-windows-gnu`，並安裝 mingw-w64（Debian／Ubuntu：`sudo apt-get install -y gcc-mingw-w64-x86-64`）。`rusqlite` 的 `bundled` 特性在交叉編譯時需要 mingw 編譯 `sqlite3.c`；linker 與 `CC_x86_64_pc_windows_gnu` 設定已寫在 `.cargo/config.toml`。Windows 原生（MSVC）環境不需要 mingw。

## Version

`VERSION` 是本 repo 版本的唯一來源；release tag 為 `vX.Y.Z`。版本語意依 `.project-policy.yml` 的 `policy_profile: flat`。
