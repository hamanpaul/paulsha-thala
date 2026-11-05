//! M5 判斷提供者（規格 §10.3、§10.6）：`JudgmentProviderPort` trait 與 `build_provider_table` 單一註冊點。
//!
//! WP14-2：`JudgmentApiKey` 在 `key`。記憶體歸零 helper 在 `hardening`（編排者 WP14-0 裁決 9）。

mod hardening;
mod key;
