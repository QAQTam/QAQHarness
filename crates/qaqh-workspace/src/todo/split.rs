//! todo::split — 旧 v1 注册入口（已退役）。
//!
//! 模型侧只有两个工具:`todo_write` 与 `todo_update`（参数形态锁在
//! `typed.rs` 的 args 上，`deny_unknown_fields`）。v4.9 P4-4 起 v1 注册面
//! 处决：v2 面由 `crate::v2` 的 `AsyncTool` 契约单源声明，宿主由注册期
//! 显式注入。`actions::todo_set_for`/`todo_list_for` 保留全量能力，
//! HTTP service 面与 CLI 直访不受模型工具形态约束。
