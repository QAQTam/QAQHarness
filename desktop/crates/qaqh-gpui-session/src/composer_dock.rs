//! 底部输入坞实体:Composer 岛的独立宿主。
//!
//! 打字/粘贴/模式切换只重绘本坞;`SessionStore`(时间线与历史行)不再因输入框
//! 事件复算。Enter 提交经延迟一拍回写会话(避开订阅回调内的同实体借用)。

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, Subscription, WeakEntity, Window, div};

use qaqh_gpui_kit::theme::{ActiveTheme, Palette};

use crate::store::SessionStore;

pub struct ComposerDock {
    store: WeakEntity<SessionStore>,
    /// 输入事件订阅:随坞实体释放自动解绑。
    _subscriptions: Vec<Subscription>,
}

impl ComposerDock {
    pub fn new(
        store: WeakEntity<SessionStore>,
        composer: &Entity<TextareaState>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.subscribe_in(
            composer,
            window,
            |dock, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    // 延迟一拍回写会话并携带窗口:同帧清空输入框(订阅回调内不能同时借用 SessionStore)。
                    let store_weak = dock.store.clone();
                    cx.defer_in(window, move |_, window, cx| {
                        let Some(store_entity) = store_weak.upgrade() else {
                            return;
                        };
                        store_entity.update(cx, |store, cx| {
                            store.composer_send(window, cx);
                            cx.notify();
                        });
                    });
                }
                cx.notify();
            },
        );
        Self {
            store,
            _subscriptions: vec![sub],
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

// gpui_platform_macos::headless() requires the main thread and CFRunLoopRun does not exit on cx.quit().
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use gpui_kit::{AppContext as _, WindowOptions};
    use qaqh_protocol::SessionId;

    use crate::blob_cache::SharedBlobCache;
    use crate::persist::Draft;
    use crate::store::SessionStore;

    /// 宪法 #12 红→绿反证：`SessionStore::new` 构造期间（实体槽位已 reserve 但尚未 insert）
    /// 嵌套构造 `ComposerDock` 绝不能反向 `upgrade().read(cx)` 触发双重借用 panic。
    #[test]
    fn session_store_construction_does_not_reenter_entity_map() {
        let constructed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let constructed_flag = constructed.clone();

        gpui_kit::platform::headless().run(move |cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);

            let (tx, _rx) = futures::channel::mpsc::unbounded();
            let seed = SessionId::new("ses_reentrancy_guard").expect("valid session id");
            let flag = constructed_flag.clone();
            let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                let store = cx.new(|cx| {
                    SessionStore::new(
                        seed,
                        tx,
                        Draft::default(),
                        SharedBlobCache::default(),
                        window,
                        cx,
                    )
                });
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                store
            });
            cx.spawn(async move |cx| {
                let result = open_task.await;
                assert!(
                    result.is_ok(),
                    "headless open_window failed: {:?}",
                    result.err()
                );
                cx.update(|cx| cx.quit());
            })
            .detach();
        });

        assert!(
            constructed.load(std::sync::atomic::Ordering::SeqCst),
            "SessionStore::new 应完成构造而不 panic"
        );
    }
}
