//! L2 跨平台无头 UI 交互与布局回归套件（ADR-0096 Phase 2）。
//!
//! 基于 `#[gpui_kit::test]` + `TestAppContext` + `TestWindowExt`/`TestQueryExt`，
//! 在真实 `Root` 视图树中执行帧渲染、语义查询、点击、文本输入与按键派发。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::base::Root;
use gpui_kit::component::text::TextView;
use gpui_kit::test::{TestQueryExt as _, TestSupportExt as _, TestWindowExt as _};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Render, Role, SharedString, TestAppContext, Window,
    WindowHandle, div, prelude::*, px, size,
};
use qaqh_gpui_wire::delivery::DeliveryState;
use qaqh_protocol::a2ui::{
    A2uiAction, A2uiButtonVariant, A2uiComponent, A2uiComponentKind, A2uiSurfaceOp, A2uiTabItem,
    A2uiTextVariant, BoundBool, BoundString, DEFAULT_CATALOG_ID, SurfaceRegistry,
};
use qaqh_protocol::{
    BlockActor, BlockId, BlockKind, BlockView, ContentRef, DeliveryClass, FrameMeta, InputPurpose,
    SessionEvent, SessionEventFrame, SessionId,
};

use crate::a2ui::{A2uiEvent, A2uiEventHandler, SurfaceEntityCache, render_surface};
use crate::blob_cache::SharedBlobCache;
use crate::persist::Draft;
use crate::store::{SessionStore, StreamState};
use crate::terminal_view::TerminalView;
use crate::timeline::{TimelineItem, build_timeline_items};
use crate::timeline_overlay::TimelineOverlay;

fn init_test_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        qaqh_gpui_kit::settings::init(cx);
        gpui_kit::init(cx);
        qaqh_gpui_kit::theme::init(cx);
    });
}

fn open_root<V: Render>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (WindowHandle<Root>, Entity<V>) {
    let mut content = None;
    let window = cx.open_window(size(px(1024.), px(768.)), |window, cx| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.expect("root builder executed"))
}

struct ComposerHarness {
    store: Entity<SessionStore>,
}

impl Render for ComposerHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let composer = self.store.update(cx, |store, cx| {
            store.sync_composer_props(cx);
            store.composer.clone()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .child(composer)
    }
}

#[gpui_kit::test]
fn composer_click_send_button_clears_input_and_emits_optimistic_bubble(cx: &mut TestAppContext) {
    crate::persist_writer::isolated_test_run(|| {
        init_test_app(cx);
        cx.update(|cx| {
            qaqh_gpui_kit::settings::update(cx, |s| {
                s.appearance.motion_level = qaqh_gpui_kit::settings::MotionLevel::Off;
            });
        });
        crate::persist::load().expect("seed isolated workbench");
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let seed = SessionId::new("ses_ui_composer").expect("sid");

        let (window, harness) = open_root(cx, |window, cx| {
            let store = cx.new(|cx| {
                let mut store = SessionStore::new(
                    seed,
                    tx,
                    Draft::default(),
                    SharedBlobCache::default(),
                    window,
                    cx,
                );
                store.stream = StreamState::Open;
                store.snapshot_pending = false;
                store
            });
            cx.new(|_| ComposerHarness { store })
        });

        let store = cx.update(|cx| harness.read(cx).store.clone());
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let send = window.find_by_label("发送消息");
            assert!(send.visible());
            assert_eq!(send.role(), Some(Role::Button));
            assert!(send.bounds().size.width > px(0.));

            store.update(cx, |store, cx| {
                store.composer.update(cx, |composer, cx| {
                    composer.focus(window, cx);
                });
            });
            window.render_frame(cx);
            window.input("中文测试消息", cx);
            assert_eq!(store.read(cx).composer_text(cx), "中文测试消息");

            window.click("composer-send", cx);
            assert_eq!(store.read(cx).composer_text(cx), "");
            assert_eq!(
                store.read(cx).outbox.as_ref().map(|o| o.state),
                Some(DeliveryState::Sending)
            );
            let proj = build_timeline_items(store.read(cx));
            assert!(matches!(
                proj.items.last(),
                Some(TimelineItem::Optimistic(text)) if text == "中文测试消息"
            ));
        })
        .expect("update composer window");
    });
}

#[gpui_kit::test]
fn composer_press_enter_submits_without_reentrancy_panic(cx: &mut TestAppContext) {
    crate::persist_writer::isolated_test_run(|| {
        init_test_app(cx);
        cx.update(|cx| {
            qaqh_gpui_kit::settings::update(cx, |s| {
                s.appearance.motion_level = qaqh_gpui_kit::settings::MotionLevel::Off;
            });
        });
        crate::persist::load().expect("seed isolated workbench");
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let seed = SessionId::new("ses_ui_composer_enter").expect("sid");

        let (window, harness) = open_root(cx, |window, cx| {
            let store = cx.new(|cx| {
                let mut store = SessionStore::new(
                    seed,
                    tx,
                    Draft::default(),
                    SharedBlobCache::default(),
                    window,
                    cx,
                );
                store.stream = StreamState::Open;
                store.snapshot_pending = false;
                store
            });
            cx.new(|_| ComposerHarness { store })
        });

        let store = cx.update(|cx| harness.read(cx).store.clone());
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            store.update(cx, |store, cx| {
                store.composer.update(cx, |composer, cx| {
                    composer.focus(window, cx);
                });
            });
            window.render_frame(cx);
            window.input("回车发送测试", cx);
            assert_eq!(store.read(cx).composer_text(cx), "回车发送测试");

            let enter = gpui_kit::Keystroke::parse("enter").expect("parse enter keystroke");
            window.dispatch_keystroke(enter, cx);
        })
        .expect("dispatch enter keystroke");
        cx.run_until_parked();

        cx.update_window(window.into(), |_, _window, cx| {
            assert_eq!(store.read(cx).composer_text(cx), "");
            assert_eq!(
                store.read(cx).outbox.as_ref().map(|o| o.state),
                Some(DeliveryState::Sending)
            );
        })
        .expect("assert enter submit state");
    });
}

#[gpui_kit::test]
fn composer_defer_event_does_not_hold_composer_lease(cx: &mut TestAppContext) {
    init_test_app(cx);
    let slot: Arc<Mutex<Option<Entity<crate::composer::Composer>>>> = Arc::new(Mutex::new(None));
    let slot_in_handler = slot.clone();
    let seen = Arc::new(Mutex::new(0usize));
    let seen_in_handler = seen.clone();

    let (window, _composer) = open_root(cx, |window, cx| {
        let on_event: crate::composer::ComposerHandler = Arc::new(move |event, _window, cx| {
            if matches!(event, crate::composer::ComposerEvent::UploadFile(_)) {
                let composer = slot_in_handler
                    .lock()
                    .expect("slot lock")
                    .clone()
                    .expect("composer stored");
                // Host handlers legitimately update Composer (e.g., sync_props); must not panic.
                composer.update(cx, |_, cx| cx.notify());
                *seen_in_handler.lock().expect("seen lock") += 1;
            }
        });
        let composer = cx.new(|cx| {
            crate::composer::Composer::new(
                SharedBlobCache::default(),
                crate::composer::ComposerProps::session_default(),
                "输入消息…",
                1,
                8,
                on_event,
                window,
                cx,
            )
        });
        *slot.lock().expect("slot lock") = Some(composer.clone());
        composer
    });

    cx.update_window(window.into(), |_, window, cx| {
        let composer = slot.lock().expect("slot lock").clone().expect("composer");
        composer.update(cx, |composer, cx| {
            composer.handle_external_paths(&[std::path::PathBuf::from("demo.png")], window, cx);
        });
    })
    .expect("handle external paths");
    cx.run_until_parked();

    assert_eq!(*seen.lock().expect("seen lock"), 1);
}

#[gpui_kit::test]
fn composer_long_text_a11y_budget_red_green(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut slot = None;
    let (_root, mut vcx) = cx.add_window_view(|window, cx| {
        let composer = cx.new(|cx| {
            crate::composer::Composer::new(
                SharedBlobCache::default(),
                crate::composer::ComposerProps::session_default(),
                "输入消息…",
                1,
                8,
                Arc::new(|_, _, _| {}),
                window,
                cx,
            )
        });
        slot = Some(composer.clone());
        Root::new(composer, window, cx)
    });
    let composer = slot.expect("composer created");
    vcx.simulate_accessibility_activation();

    let snapshot = |vcx: &mut gpui_kit::VisualTestContext, text: &str| -> (serde_json::Value, usize) {
        vcx.update(|window, cx| {
            composer.update(cx, |composer, cx| composer.set_text(text, window, cx));
            window.render_frame(cx);
            let raw = window
                .debug_a11y_tree_json()
                .expect("debug a11y tree after render");
            let tree: serde_json::Value = serde_json::from_str(&raw).expect("a11y json");
            let nodes = tree
                .get("nodes")
                .and_then(|value| value.as_object())
                .expect("a11y nodes map");
            let text_runs = nodes
                .values()
                .filter(|node| {
                    node.get("aria")
                        .and_then(|aria| aria.get("role"))
                        .and_then(|role| role.as_str())
                        == Some("TextRun")
                })
                .count();
            let input_node = nodes
                .values()
                .find(|node| {
                    let aria = node.get("aria");
                    aria.and_then(|a| a.get("role")).and_then(|r| r.as_str())
                        == Some("MultilineTextInput")
                        && aria.and_then(|a| a.get("label")).and_then(|l| l.as_str())
                            == Some("消息输入框")
                })
                .cloned()
                .expect("composer MultilineTextInput node with label");
            (input_node, text_runs)
        })
    };

    let (node_short, runs_short) = snapshot(&mut vcx, "第一行\n第二行");
    assert!(runs_short >= 2, "短文本必须保留逐行 TextRun，实得 {runs_short}");
    assert_eq!(
        node_short
            .get("aria")
            .and_then(|a| a.get("value"))
            .and_then(|v| v.as_str()),
        Some("第一行\n第二行")
    );

    let lines_128 = (0..128)
        .map(|i| format!("行{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (node_128, runs_128) = snapshot(&mut vcx, &lines_128);
    assert!(runs_128 >= 128, "128 行文本应暴露完整 TextRun，实得 {runs_128}");
    assert!(node_128.get("aria").and_then(|a| a.get("value")).is_some());

    let lines_129 = (0..129)
        .map(|i| format!("行{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (node_129, runs_129) = snapshot(&mut vcx, &lines_129);
    assert_eq!(runs_129, 0, "超过行数阈值不得逐行推送 TextRun，实得 {runs_129}");
    assert!(node_129.get("aria").and_then(|a| a.get("value")).is_none());

    let one_long_line = "x".repeat(32 * 1024 + 1);
    let (node_long_line, runs_long_line) = snapshot(&mut vcx, &one_long_line);
    assert_eq!(runs_long_line, 0);
    assert!(node_long_line.get("aria").and_then(|a| a.get("value")).is_none());
}

#[gpui_kit::test]
fn composer_input_surface_enter_and_paste_parity(cx: &mut TestAppContext) {
    init_test_app(cx);
    let submit_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let upload_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (submit_in, upload_in) = (submit_count.clone(), upload_count.clone());
    let on_event: crate::composer::ComposerHandler = Arc::new(move |event, _window, _cx| {
        match event {
            crate::composer::ComposerEvent::SubmitSession => {
                submit_in.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            crate::composer::ComposerEvent::UploadBytes { ref bytes, ref display_name } => {
                assert_eq!(&**bytes, b"\x89PNG\r\n\x1a\n");
                assert_eq!(display_name.as_deref(), Some("clipboard.png"));
                upload_in.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            _ => {}
        }
    });

    let (window, composer) = open_root(cx, |window, cx| {
        cx.new(|cx| {
            crate::composer::Composer::new(
                SharedBlobCache::default(),
                crate::composer::ComposerProps::session_default(),
                "输入消息…",
                1,
                8,
                on_event,
                window,
                cx,
            )
        })
    });

    cx.update_window(window.into(), |_, window, cx| {
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        window.render_frame(cx);
        window.input("你好", cx);
        window.press("shift-enter", cx);
    })
    .expect("type and shift-enter");
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(composer.read(cx).text(cx), "你好\n");
        window.press("enter", cx);
    })
    .expect("plain enter");
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(submit_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(composer.read(cx).text(cx), "你好\n", "plain Enter 不得插入换行");
        composer.update(cx, |composer, cx| composer.set_text("", window, cx));
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("纯文本\n第二行".to_string()));
        window.render_frame(cx);
        window.dispatch_action(Box::new(gpui_kit::base::input::Paste), cx);
    })
    .expect("plain text paste dispatch");
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(composer.read(cx).text(cx), "纯文本\n第二行");
        let image = gpui_kit::Image::from_bytes(
            gpui_kit::ImageFormat::Png,
            b"\x89PNG\r\n\x1a\n".to_vec(),
        );
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image));
        window.render_frame(cx);
        window.dispatch_action(Box::new(gpui_kit::base::input::Paste), cx);
    })
    .expect("image paste dispatch");
    cx.run_until_parked();

    cx.update_window(window.into(), |_, _window, cx| {
        assert_eq!(composer.read(cx).text(cx), "纯文本\n第二行");
    })
    .expect("assert after image paste");

    assert_eq!(upload_count.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn session_optimistic_bubble_resolves_after_authoritative_frame_and_render(
    cx: &mut TestAppContext,
) {
    crate::persist_writer::isolated_test_run(|| {
        init_test_app(cx);
        cx.update(|cx| {
            qaqh_gpui_kit::settings::update(cx, |s| {
                s.appearance.motion_level = qaqh_gpui_kit::settings::MotionLevel::Off;
            });
        });
        crate::persist::load().expect("seed isolated workbench");
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let seed = SessionId::new("ses_ui_optimistic_render").expect("sid");

        let (window, harness) = open_root(cx, |window, cx| {
            let store = cx.new(|cx| {
                let mut store = SessionStore::new(
                    seed,
                    tx,
                    Draft::default(),
                    SharedBlobCache::default(),
                    window,
                    cx,
                );
                store.stream = StreamState::Open;
                store.snapshot_pending = false;
                store
            });
            cx.new(|_| ComposerHarness { store })
        });

        let store = cx.update(|cx| harness.read(cx).store.clone());
        cx.update_window(window.into(), |_, window, cx| {
            store.update(cx, |store, cx| {
                store.set_composer_text("确认回执", window, cx);
                assert_eq!(store.composer_send(window, cx), None);
                if let Some(outbox) = &mut store.outbox {
                    outbox.state = DeliveryState::Accepted;
                }
            });
            window.render_frame(cx);

            store.update(cx, |store, cx| {
                let frame = SessionEventFrame {
                    meta: FrameMeta {
                        seq: 1,
                        server_ts_ms: 1,
                        delivery: DeliveryClass::Reliable,
                    },
                    event: SessionEvent::TimelineAppended {
                        session_id: store.session_id.clone(),
                        block: Box::new(BlockView {
                            block_id: BlockId::new("blk-ui-auth").expect("bid"),
                            ord: 1,
                            turn_id: None,
                            kind: BlockKind::User,
                            content: ContentRef::Inline {
                                text: "确认回执".into(),
                            },
                            tool_call_id: None,
                            created_at_ms: 1,
                            actor: Some(BlockActor::User),
                            purpose: Some(InputPurpose::TriggerTurn),
                            model: None,
                            usage: None,
                            generated_ms: None,
                            images: Vec::new(),
                            attachments: Vec::new(),
                            inter_agent: None,
                            subagent_terminal: None,
                        }),
                    },
                };
                assert!(crate::reducer::apply_frame(store, frame, cx));
            });
            window.render_frame(cx);

            let proj = build_timeline_items(store.read(cx));
            assert!(
                !proj
                    .items
                    .iter()
                    .any(|item| matches!(item, TimelineItem::Optimistic(_)))
            );
            assert_eq!(
                store.read(cx).outbox.as_ref().map(|o| o.state),
                Some(DeliveryState::Succeeded)
            );
        })
        .expect("update optimistic window");
    });
}

struct OverlayHarness {
    store: Entity<SessionStore>,
    overlay: Entity<TimelineOverlay>,
}

impl Render for OverlayHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_state = self.store.read(cx).timeline_list.clone();
        div()
            .relative()
            .size_full()
            .child(
                gpui_kit::list(list_state, |ix, _, _| {
                    div()
                        .h(px(60.))
                        .w_full()
                        .child(SharedString::from(format!("row-{ix}")))
                        .into_any_element()
                })
                .size_full(),
            )
            .child(self.overlay.clone())
    }
}

#[gpui_kit::test]
fn timeline_overlay_jump_bottom_button_exposes_a11y_and_resumes_tail(cx: &mut TestAppContext) {
    crate::persist_writer::isolated_test_run(|| {
        init_test_app(cx);
        cx.update(|cx| {
            qaqh_gpui_kit::settings::update(cx, |s| {
                s.appearance.motion_level = qaqh_gpui_kit::settings::MotionLevel::Off;
            });
        });
        crate::persist::load().expect("seed isolated workbench");
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let seed = SessionId::new("ses_ui_overlay").expect("sid");

        let (window, harness) = open_root(cx, |window, cx| {
            let store = cx.new(|cx| {
                let store = SessionStore::new(
                    seed,
                    tx,
                    Draft::default(),
                    SharedBlobCache::default(),
                    window,
                    cx,
                );
                store.timeline_list.reset(80);
                store.timeline_list.scroll_to_end();
                store
            });
            let overlay = cx.new(|cx| TimelineOverlay::new(store.downgrade(), cx));
            cx.new(|_| OverlayHarness { store, overlay })
        });
        let (store_ent, overlay_ent) = cx.update(|cx| {
            let h = harness.read(cx);
            (h.store.clone(), h.overlay.clone())
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("scroll-to-latest-msg").is_none(),
                "跟随底部时不得显示回底浮标"
            );

            store_ent.update(cx, |store, _| {
                store.timeline_list.scroll_to_reveal_item(0);
            });
            overlay_ent.update(cx, |overlay, cx| {
                overlay.pause_for_navigation(cx);
            });
            window.render_frame(cx);
            let jump = window.find_by_label("回到最新消息");
            assert_eq!(jump.role(), Some(Role::Button));
            assert!(jump.visible());
            assert!(jump.bounds().size.width > px(0.));
            assert!(!overlay_ent.read(cx).is_following_tail(true));

            window.click("scroll-to-latest-msg", cx);
            window.render_frame(cx);
            assert!(overlay_ent.read(cx).is_following_tail(true));
        })
        .expect("update overlay window");
    });
}

struct A2uiHarness {
    registry: SurfaceRegistry,
    cache: SurfaceEntityCache,
    events: Rc<RefCell<Vec<A2uiEvent>>>,
}

impl Render for A2uiHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(doc) = self.registry.get("ui-surf") else {
            return div().into_any_element();
        };
        let events = self.events.clone();
        let handler: A2uiEventHandler = Rc::new(move |ev, _| {
            events.borrow_mut().push(ev);
        });
        div()
            .size_full()
            .p_4()
            .child(render_surface(doc, &self.cache, &handler, cx))
            .into_any_element()
    }
}

#[gpui_kit::test]
fn a2ui_surface_button_click_emits_event_and_delete_surface_gcs_cache(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut registry = SurfaceRegistry::default();
    registry
        .apply_op(A2uiSurfaceOp::CreateSurface {
            surface_id: "ui-surf".into(),
            catalog_id: DEFAULT_CATALOG_ID.into(),
            root_id: "root".into(),
            components: vec![
                A2uiComponent {
                    id: "root".into(),
                    kind: A2uiComponentKind::Column {
                        children: vec!["tabs".into(), "btn".into()],
                        gap: Some(8),
                        align: None,
                    },
                },
                A2uiComponent {
                    id: "tabs".into(),
                    kind: A2uiComponentKind::Tabs {
                        tabs: vec![
                            A2uiTabItem {
                                id: "t1".into(),
                                label: BoundString::literal("概览"),
                                child: "txt".into(),
                            },
                            A2uiTabItem {
                                id: "t2".into(),
                                label: BoundString::literal("详情"),
                                child: "txt".into(),
                            },
                        ],
                        selected_index: None,
                    },
                },
                A2uiComponent {
                    id: "txt".into(),
                    kind: A2uiComponentKind::Text {
                        text: BoundString::literal("原生 A2UI"),
                        variant: A2uiTextVariant::Plain,
                    },
                },
                A2uiComponent {
                    id: "btn".into(),
                    kind: A2uiComponentKind::Button {
                        label: BoundString::literal("执行检查"),
                        variant: A2uiButtonVariant::Primary,
                        disabled: BoundBool::literal(false),
                        action: Some(A2uiAction {
                            name: "run_check".into(),
                            context: Vec::new(),
                        }),
                    },
                },
            ],
            data_model: qaqh_protocol::a2ui::A2uiValue::Object(BTreeMap::new()),
            functions: Vec::new(),
        })
        .expect("create surface");

    let events = Rc::new(RefCell::new(Vec::new()));
    let events_for_sync = events.clone();
    let handler: A2uiEventHandler = Rc::new(move |ev, _| {
        events_for_sync.borrow_mut().push(ev);
    });
    let (window, harness) = open_root(cx, |window, cx| {
        let mut cache = SurfaceEntityCache::default();
        let doc = registry.get("ui-surf").expect("surface exists");
        cache.sync_surface(doc, &handler, window, cx);
        cx.new(|_| A2uiHarness {
            registry,
            cache,
            events: events.clone(),
        })
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let btn = window.find("a2ui-btn-ui-surf-btn");
        assert!(btn.visible());
        assert!(btn.bounds().size.width > px(0.));

        window.click("a2ui-btn-ui-surf-btn", cx);
        let fired = events.borrow();
        assert_eq!(fired.len(), 1);
        assert!(matches!(
            &fired[0],
            A2uiEvent::ButtonClicked {
                surface_id,
                component_id,
                action: Some(act),
            } if surface_id == "ui-surf" && component_id == "btn" && act.name == "run_check"
        ));
        drop(fired);

        harness.update(cx, |h, _| {
            h.registry
                .apply_op(A2uiSurfaceOp::DeleteSurface {
                    surface_id: "ui-surf".into(),
                })
                .expect("delete surface");
            let active: HashSet<&str> = HashSet::new();
            h.cache.retain_surfaces(&active);
            assert!(h.registry.get("ui-surf").is_none());
            assert!(!h.cache.has_surface("ui-surf"));
            assert_eq!(h.cache.cached_input_count(), 0);
            assert_eq!(h.cache.cached_tab_count(), 0);
        });
        window.render_frame(cx);
    })
    .expect("update a2ui window");
}

struct MarkdownHarness {
    source: SharedString,
}

impl Render for MarkdownHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("md-container")
            .test_support()
            .size_full()
            .p_4()
            .child(TextView::markdown("md-ui-test", self.source.clone()).scrollable(true))
    }
}

#[gpui_kit::test]
fn markdown_deep_nesting_table_and_inline_code_render_without_panic(cx: &mut TestAppContext) {
    init_test_app(cx);
    // gpui-kit 1.2.0 (#5237): 超过 32 层嵌套 Markdown 不得导致栈溢出崩溃。
    let deep = "> ".repeat(64) + "deeply nested";
    let md = format!(
        "# 标题\n\n行内代码 `fn main()` 与说明。\n\n| 服务 | 状态 |\n|---|---|\n| core | OK |\n\n```rust\nlet x = 1;\n```\n\n{deep}"
    );
    let (window, _harness) = open_root(cx, |_window, cx| {
        cx.new(|_| MarkdownHarness {
            source: SharedString::from(md),
        })
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let box_snap = window.find("md-container");
        assert!(box_snap.visible());
        assert!(box_snap.bounds().size.height > px(0.));
    })
    .expect("update markdown window");
}

struct TerminalHarness {
    view: Entity<TerminalView>,
}

impl Render for TerminalHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("terminal-host")
            .test_support()
            .size_full()
            .child(self.view.clone())
    }
}

#[gpui_kit::test]
fn terminal_view_renders_measures_focuses_and_encodes_keystrokes(cx: &mut TestAppContext) {
    init_test_app(cx);
    let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
    let captured_in = captured.clone();

    let (window, harness) = open_root(cx, |_window, cx| {
        let focus = cx.focus_handle();
        let view = cx.new(|_| {
            TerminalView::new_interactive(
                "term-ui-test",
                80,
                24,
                focus,
                move |bytes, _| {
                    captured_in.lock().expect("lock").extend_from_slice(&bytes);
                },
                |_, _, _| {},
            )
        });
        cx.new(|_| TerminalHarness { view })
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let host = window.find("terminal-host");
        assert!(host.visible());
        assert!(host.bounds().size.width > px(0.));
        assert!(host.bounds().size.height > px(0.));

        let focus = harness.read(cx).view.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        window.render_frame(cx);
        window.input("ls", cx);
        window.press("enter", cx);

        let bytes = captured.lock().expect("lock").clone();
        assert!(
            bytes.starts_with(b"ls") && (bytes.ends_with(b"\r") || bytes.ends_with(b"\n")),
            "unexpected PTY input bytes: {bytes:?}"
        );
    })
    .expect("update terminal window");
}

struct A11yControlsHarness;

impl Render for A11yControlsHarness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use qaqh_gpui_kit::consent::{ConsentAction, ConsentTone, connected_pill_group};
        use qaqh_gpui_kit::kit::{segmented_tab, sliding_segmented};
        use qaqh_gpui_kit::motion::TabSlots;
        use qaqh_gpui_kit::primitives::{
            nav_pill, segmented_button, segmented_button_disabled, step_button, titlebar_pill,
        };
        use qaqh_gpui_kit::theme::ActiveTheme as _;

        let t = *cx.colors();
        let slots = TabSlots::default();
        let tabs = sliding_segmented(
            "a11y-tabs",
            &slots,
            0,
            vec![
                segmented_tab("ov-tab-git", "Git", true, true, &slots, 0, &t, |_, _, _| {}),
                segmented_tab(
                    "ov-tab-files",
                    "文件",
                    false,
                    true,
                    &slots,
                    1,
                    &t,
                    |_, _, _| {},
                ),
            ],
            &t,
            window,
            cx,
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .child(segmented_button(
                "a11y-seg-std".into(),
                "标准模式",
                true,
                &t,
                |_, _, _| {},
            ))
            .child(segmented_button_disabled(
                "a11y-seg-off".into(),
                "自定义",
                false,
                true,
                &t,
                |_, _, _| {},
            ))
            .child(nav_pill(
                "a11y-nav",
                gpui_kit::assets::IconName::Settings,
                "设置",
                None,
                true,
                &t,
                |_, _, _| {},
            ))
            .child(step_button(
                "a11y-step",
                gpui_kit::assets::IconName::Minus,
                "减小界面字号",
                &t,
                |_, _, _| {},
            ))
            .child(titlebar_pill(
                "a11y-theme",
                gpui_kit::assets::IconName::Moon,
                None,
                None,
                false,
                "切换主题",
                &t,
                |_, _, _| {},
            ))
            .child(tabs)
            .child(connected_pill_group(
                vec![ConsentAction {
                    id: "consent-allow".into(),
                    label: "仅这次允许".into(),
                    icon: None,
                    tone: ConsentTone::Primary,
                    disabled: false,
                    tooltip: None,
                    on_click: Box::new(|_, _, _| {}),
                }],
                false,
                &t,
            ))
    }
}

fn assert_labeled(tree: &serde_json::Value, role: &str, label: &str) {
    let nodes = tree
        .get("nodes")
        .and_then(|value| value.as_object())
        .unwrap_or_else(|| panic!("a11y tree missing nodes: {tree}"));
    let hit = nodes.values().any(|node| {
        let aria = node.get("aria");
        aria.and_then(|aria| aria.get("role"))
            .and_then(|v| v.as_str())
            == Some(role)
            && aria
                .and_then(|aria| aria.get("label"))
                .and_then(|v| v.as_str())
                == Some(label)
    });
    assert!(hit, "a11y tree missing role={role} label={label}\n{tree}");
}

#[gpui_kit::test]
fn core_controls_expose_nonempty_role_and_label(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let inner = cx.new(|_| A11yControlsHarness);
        Root::new(inner, window, cx)
    });
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| {
        window.render_frame(cx);
        let raw = window
            .debug_a11y_tree_json()
            .expect("debug a11y tree after render");
        let tree: serde_json::Value = serde_json::from_str(&raw).expect("a11y json");
        assert_labeled(&tree, "Button", "标准模式");
        assert_labeled(&tree, "Button", "自定义");
        assert_labeled(&tree, "Button", "减小界面字号");
        assert_labeled(&tree, "Button", "设置");
        assert_labeled(&tree, "Button", "切换主题");
        assert_labeled(&tree, "Tab", "Git");
        assert_labeled(&tree, "Tab", "文件");
        assert_labeled(&tree, "Button", "仅这次允许");
        let allow = window.find_by_label("仅这次允许");
        assert!(allow.visible());
        assert!(allow.bounds().size.width > px(0.));
        assert!(allow.bounds().size.height > px(0.));
    });
}
