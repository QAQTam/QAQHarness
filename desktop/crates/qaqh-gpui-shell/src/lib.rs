//! qaqh-gpui-shell — 工作台壳特性 crate:DaemonStore(顶层消息泵)及其根渲染
//! (sidebar)、设置编辑(settings_ui)、工作台视图(views)、桌面壳侧(desktop:
//! 连接/欢迎/系统通知/关于)。orphan rule:impl Render for DaemonStore 随类型走。
//! 向下调用 session/wire/kit;session 绝不反向引用本 crate。

pub mod acp_settings_ui;
pub mod acp_state;
mod backend_picker;
pub mod command_palette;
mod config_optimistic;
pub mod daemon;
mod daemon_sync;
pub mod desktop;
pub mod frontend_probe;
pub mod github_workbench;
pub mod hooks_state;
pub mod hooks_ui;
pub mod mcp_form;
pub mod mcp_panel;
pub mod mcp_state;
pub mod mcp_ui;
pub mod model_probe_ui;
pub mod pages;
pub mod pet_panel;
pub mod plugins_ui;
pub mod resource_monitor_ui;
pub mod sandbox_ui;
mod session_preview;
pub mod settings_ui;
pub mod shell_panel;
pub mod sidebar;
#[cfg(test)]
mod sidebar_ctx_menu_tests;
pub mod splash_ui;
mod startup_composer;
mod store_cache;
mod tab_motion;
pub mod team_roster;
pub mod titlebar;
pub mod tools_grid_ui;
pub mod views;
