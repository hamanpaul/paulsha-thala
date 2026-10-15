//! monitor 的 M4 狀態欄預切檔（規格 §13.3）。各包只改自己的子檔；`monitor/server.rs` 只保留呼叫行。

pub mod api_budget;
pub mod disk;
pub mod forge;
pub mod gates;
pub mod refresh;
pub mod release;
