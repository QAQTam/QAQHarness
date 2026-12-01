//! 底部输入坞实体:Composer 岛的独立宿主。
//!
//! 打字/粘贴/模式切换只重绘本坞;`SessionStore`(时间线与历史行)不再因输入框
//! 事件复算。Enter 提交经延迟一拍回写会话(避开订阅回调内的同实体借用)。

use gpui_kit::component::input::InputEvent;
use gpui_kit::prelude::*;
use gpui_kit::{Subscription, WeakEntity, Window, div};

use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

pub struct ComposerDock {
    store: WeakEntity<SessionStore>,
    /// 输入事件订阅:随坞实体释放自动解绑。
    _subscriptions: Vec<Subscription>,
}

impl ComposerDock {
    pub fn new(store: WeakEntity<SessionStore>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(store_entity) = store.upgrade() {
            let composer = store_entity.read(cx).composer.clone();
            subscriptions.push(cx.subscribe(&composer, |dock, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    // 延迟一拍回写会话:订阅回调内不能同时借用 SessionStore。
                    let store_weak = dock.store.clone();
                    cx.defer(move |cx| {
                        let Some(store_entity) = store_weak.upgrade() else {
                            return;
                        };
                        store_entity.update(cx, |store, cx| {
                            store.composer_send(cx);
                        });
                    });
                }
                cx.notify();
            }));
        }
        Self {
            store,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for ComposerDock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: Palette = *cx.colors();
        let Some(store) = self.store.upgrade() else {
            return div().into_any_element();
        };
        let island = store.update(cx, |store, cx| crate::composer::render(store, cx, &t));
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(island)
            .into_any_element()
    }
}