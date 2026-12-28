//! 工具页标签条与内容入场。滑块跟位，整页 `page_epoch` 不再因标签切换重播。

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Window, div};
use qaqh_gpui_kit::kit::{segmented_tab, sliding_segmented};
use qaqh_gpui_kit::motion::{TabSlots, TabSwitch, tab_enter};
use qaqh_gpui_kit::theme::Palette;

use crate::daemon::DaemonStore;
use crate::pages::ToolsTab;

#[derive(Default)]
pub struct DeskMotion {
    pub tools: TabSwitch,
    pub shell: TabSlots,
}

fn tools_index(tab: ToolsTab) -> i32 {
    match tab {
        ToolsTab::Skills => 0,
        ToolsTab::Plugins => 1,
        ToolsTab::Mcp => 2,
        ToolsTab::Hooks => 3,
        ToolsTab::Catalog => 4,
    }
}

fn select_tools(daemon: &mut DaemonStore, tab: ToolsTab) -> bool {
    if daemon.tools_tab == tab {
        return false;
    }
    daemon
        .desk_motion
        .tools
        .note(tools_index(daemon.tools_tab), tools_index(tab));
    daemon.tools_tab = tab;
    true
}

pub(crate) fn tools_strip(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> AnyElement {
    let slots = daemon.desk_motion.tools.slots.clone();
    let active = tools_index(daemon.tools_tab) as usize;
    let raised = slots.local(active).is_none();
    let tabs = [
        (ToolsTab::Skills, "tools-tab-skills", "Skills"),
        (ToolsTab::Plugins, "tools-tab-plugins", "插件"),
        (ToolsTab::Mcp, "tools-tab-mcp", "MCP"),
        (ToolsTab::Hooks, "tools-tab-hooks", "Hooks"),
        (ToolsTab::Catalog, "tools-tab-catalog", "工具目录"),
    ];
    let items = tabs
        .into_iter()
        .enumerate()
        .map(|(index, (tab, id, label))| {
            segmented_tab(
                id,
                label,
                daemon.tools_tab == tab,
                raised,
                &slots,
                index,
                t,
                cx.listener(move |daemon, _, _, cx| {
                    if !select_tools(daemon, tab) {
                        return;
                    }
                    match tab {
                        ToolsTab::Plugins => {
                            let tx = daemon.requests.clone();
                            daemon.mcp.refresh_market(&tx);
                        }
                        ToolsTab::Mcp => {
                            daemon.refresh_config();
                            let tx = daemon.requests.clone();
                            daemon.mcp.refresh(&tx);
                        }
                        ToolsTab::Hooks => {
                            let tx = daemon.requests.clone();
                            let ws = daemon.hooks.selected_workspace.clone().or_else(|| {
                                daemon
                                    .workspaces
                                    .iter()
                                    .find(|w| !w.missing_dir)
                                    .map(|w| w.path.clone())
                            });
                            daemon.hooks.refresh(&tx, ws);
                        }
                        ToolsTab::Catalog => daemon.refresh_tool_catalog(cx),
                        ToolsTab::Skills => {}
                    }
                    cx.notify();
                }),
            )
        })
        .collect();
    sliding_segmented("tools-tabs", &slots, active, items, t, window, cx).into_any_element()
}

pub(crate) fn tools_body(
    daemon: &DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Vec<AnyElement> {
    let parts = match daemon.tools_tab {
        ToolsTab::Skills => crate::tools_grid_ui::render_skills(daemon, window, cx, t),
        ToolsTab::Plugins => crate::plugins_ui::render(daemon, window, cx, t),
        ToolsTab::Mcp => crate::mcp_ui::render(daemon, window, cx, t),
        ToolsTab::Hooks => crate::hooks_ui::render(daemon, window, cx, t),
        ToolsTab::Catalog => crate::tools_grid_ui::render_catalog(daemon, window, cx, t),
    };
    let stacked = div().w_full().flex().flex_col().gap_5().children(parts);
    vec![tab_enter(
        format!("tools-body-{}", daemon.desk_motion.tools.epoch),
        daemon.desk_motion.tools.dir,
        false,
        stacked.into_any_element(),
        window,
        cx,
    )]
}
