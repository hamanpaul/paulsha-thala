### Added

- M4 WP0a 骨架：`docs/m4-spec.md`（規格 r2 暫定版）納入 naming lint；`EXACT_WHITELIST` 重生為 m1～m4 規格 code block 型別的聯集。
- `rust-toolchain.toml` 鎖 `1.96.1`（含 rustfmt、clippy、windows target）；CI 新增 container job 骨架（只 `docker build` ci-release，不 run、不 push）與 `docker/Dockerfile` 佔位；Linux root-mode 步驟加入 M4 池帳號；`.project-policy.yml` 的 `code_paths` 加 `docker/**`、`scripts/container/**`。
