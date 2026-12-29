//! 独立 GitHub 抽屉。复用 Overview 的弹簧框与宽度，不进入 Git / 文件 / 预览 / 后台。

use gpui_kit::Context;

use crate::overview_panel::DrawerFace;
use crate::store::SessionStore;

pub fn open(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    if store.github.drawer_open {
        return;
    }
    let overview_was = store.code_panel.is_open();
    store.code_panel.force_closed();
    store.github.drawer_open = true;
    store.overview.face = DrawerFace::GitHub;
    if store.git_state.status.is_none() && !store.git_state.status_loading {
        store
            .git_state
            .refresh_status(&store.session_id, &store.requests);
    }
    store.on_github_surface_opened(cx);
    if !overview_was {
        cx.emit(crate::store::SessionNavEvent::SidePanelOpenChanged { open: true });
    }
    cx.notify();
}

pub fn close(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    if !store.github.drawer_open {
        return;
    }
    store.github.drawer_open = false;
    if !store.code_panel.is_open() {
        cx.emit(crate::store::SessionNavEvent::SidePanelOpenChanged { open: false });
    }
    cx.notify();
}

pub fn toggle(store: &mut SessionStore, cx: &mut Context<SessionStore>) {
    if store.github.drawer_open {
        close(store, cx);
    } else {
        open(store, cx);
    }
}
