#![feature(portable_simd)]

//! qaqh-gpui-session — 会话特性 crate(zed 模式:状态 + Render 同 crate):
//! SessionStore 及其时间线渲染(timeline)、reducer、markdown/code_panel/goal、
//! 会话侧控制条(controls)、内容替换(content)与草稿持久化(persist)。
//! orphan rule:impl Render for SessionStore 必须与类型同 crate,视图随状态走。
//! DaemonStore(shell)是顶层消息泵,向下调用本 crate;本 crate 绝不反向引用 shell。

pub mod a2ui;
pub mod acp_controls;
pub(crate) mod activity_phrase;
pub mod ask_dock;
pub mod attachments;
pub(crate) mod auth_card;
pub mod blob_cache;
pub mod code_panel;
pub mod composer;
pub mod composer_git;
pub mod controls;
pub mod diff_view;
mod drawer_frame;
pub mod git_consent;
pub mod git_state;
pub mod git_sync_ui;
pub mod git_ui;
pub(crate) mod git_worktree_ui;
pub mod github;
pub mod goal;
pub mod handoff;
pub mod handoff_facts;
pub(crate) mod inline_pill;
pub mod inline_todo;
pub mod markdown;
pub(crate) mod markdown_stream;
pub mod nav_projection;
pub(crate) mod optimistic;
pub mod overview_panel;
pub(crate) mod permission_card;
pub mod persist;
pub(crate) mod persist_writer;
pub mod reducer;
pub mod sealed_row;
pub mod selection_quote;
pub(crate) mod session_composer;
pub mod store;
pub(crate) mod stream_pacer;
pub mod telemetry;
pub mod terminal;
pub mod terminal_panel;
pub(crate) mod terminal_panel_state;
pub(crate) mod terminal_row_cache;
pub mod terminal_view;
pub mod timeline;
pub(crate) mod timeline_cache;
pub mod timeline_overlay;
pub(crate) mod timeline_scroll;
pub(crate) mod tool_file_label;
pub(crate) mod tool_jump;
pub(crate) mod tool_row_text;
pub mod turn_rail;
pub(crate) mod window_budget;
pub mod workspace_fs;
pub mod workspace_fs_ui;
#[cfg(test)]
mod ui_tests;
