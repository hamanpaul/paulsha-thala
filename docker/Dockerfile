# M4 容器 image 骨架（規格 §3.2 image flavor）。WP0a 佔位：只提供多階段結構與 flavor 標記，
# 不含 cargo build、harness、gh、帳號與 volume 內容；這些由 WP4a-1／WP4a-2 補上。
#
# 待 WP4a-1 鎖定的項目：
# - base 的 Ubuntu 24.04 以 digest 釘住（目前是 tag，尚未鎖 digest）。
# - builder 內的 `cargo build --release --locked`（鎖版 Rust 1.96.1，見 rust-toolchain.toml）。
#
# 建置範例：docker build --target ci-release --build-arg THALA_FAKE_HARNESSES=1 .

ARG THALA_FAKE_HARNESSES=0

# runtime 基底（Ubuntu 24.04；digest 待 WP4a-1 鎖定）。
FROM ubuntu:24.04 AS base

# builder：WP4a-1 才填入 Rust 工具鏈與 `cargo build --release --locked`。
FROM base AS builder

# prod flavor：真實 harness、無 test-support（WP4a-1 補內容）。
FROM base AS prod
LABEL thala.flavor="prod"

# ci-release flavor：與 prod 同一 builder 產物，外部執行檔換成 fake（§3.2）。
FROM base AS ci-release
ARG THALA_FAKE_HARNESSES
LABEL thala.flavor="ci-release"
ENV THALA_FAKE_HARNESSES=${THALA_FAKE_HARNESSES}
