//! 发送乐观投影:点发送后同帧在时间线尾部显示待确认气泡,权威用户块或轮次到达即消散。
//!
//! 判定与缓存指纹集中在本模块，时间线投影与渲染只做薄接线。

use gpui_kit::{Context, Window};
use qaqh_gpui_wire::delivery::{DeliveryState, Outbox};
use qaqh_protocol::{BlockKind, InputId};

use crate::store::{PendingSend, SessionStore};
use crate::timeline::TimelineItem;

/// 发送 composer 内容:同帧清空输入框并登记 pending_send/outbox 供乐观气泡与草稿恢复。
///
/// 发送前持久化失败时原样回填草稿并撤销 outbox,绝不让用户输入丢失。
pub(crate) fn composer_send(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Option<&'static str> {
    if let Some(reason) = store.send_block_reason() {
        return Some(reason);
    }
    let text = store.composer.read(cx).value().trim().to_string();
    if text.is_empty() && store.images.is_empty() && store.attachments.is_empty() {
        return None;
    }
    let command_id = qaqh_gpui_wire::ids::new_id("cmd");
    let input_id = match InputId::new(qaqh_gpui_wire::ids::new_id("inp")) {
        Ok(input_id) => input_id,
        Err(error) => {
            store.operation_error = Some(format!("输入 id 生成失败：{error}"));
            return Some("消息未能发送");
        }
    };
    store.pending_send = Some(PendingSend {
        input_id,
        text,
        attachments: std::mem::take(&mut store.attachments),
        images: std::mem::take(&mut store.images),
    });
    store.outbox = Some(Outbox::new(command_id));
    store
        .composer
        .update(cx, |composer, cx| composer.set_value("", window, cx));
    if let Err(error) = store.persist_draft(cx) {
        store.operation_error = Some(format!("发送前保存失败：{error}"));
        store.outbox = None;
        if let Some(pending) = store.pending_send.take() {
            store.composer.update(cx, |composer, cx| {
                composer.set_value(pending.text.as_str(), window, cx)
            });
            store.images = pending.images;
            store.attachments = pending.attachments;
        }
        return Some("草稿未能保存，消息尚未发送");
    }
    store.retry_message();
    store
        .overlay
        .update(cx, |overlay, cx| overlay.resume_tail(cx));
    None
}

/// 当前处于「待确认」阶段(仍在投递,尚无权威用户块/轮次)的消息。
pub(crate) fn pending_optimistic(store: &SessionStore) -> Option<&PendingSend> {
    let outbox = store.outbox.as_ref()?;
    if !matches!(
        outbox.state,
        DeliveryState::Sending | DeliveryState::Accepted | DeliveryState::Uncertain
    ) {
        return None;
    }
    let pending = store.pending_send.as_ref()?;
    if store
        .turns
        .iter()
        .any(|turn| turn.input_id.as_ref() == Some(&pending.input_id))
    {
        return None;
    }
    let text = pending.text.trim();
    if !text.is_empty()
        && store.entries.iter().any(|entry| {
            entry.kind == BlockKind::User
                && crate::timeline::content_text(store, &entry.content).trim() == text
        })
    {
        return None;
    }
    Some(pending)
}

/// 「待确认」乐观项以 (输入 id, 投递状态) 作为时间线投影缓存指纹的组成部分。
pub(crate) fn key_fingerprint(store: &SessionStore) -> Option<(InputId, DeliveryState)> {
    let pending = pending_optimistic(store)?;
    let state = store.outbox.as_ref()?.state;
    Some((pending.input_id.clone(), state))
}

/// 时间线投影尾部追加乐观用户气泡(仅在有未确认发送时出现)。
pub(crate) fn push_item(store: &SessionStore, items: &mut Vec<TimelineItem>) {
    if let Some(pending) = pending_optimistic(store) {
        items.push(TimelineItem::Optimistic(pending.text.clone()));
    }
}

// gpui_platform_macos::headless() requires the main thread and CFRunLoopRun does not exit on cx.quit().
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use gpui_kit::{AppContext as _, WindowOptions};
    use qaqh_gpui_wire::delivery::DeliveryState;
    use qaqh_protocol::{
        BlockActor, BlockId, BlockKind, BlockView, ContentRef, DeliveryClass, FrameMeta,
        InputPurpose, SessionEvent, SessionEventFrame, SessionId,
    };

    use crate::persist::Draft;
    use crate::store::{SessionStore, StreamState};
    use crate::timeline::{TimelineItem, build_timeline_items};

    fn user_block(text: &str) -> BlockView {
        BlockView {
            block_id: BlockId::new("blk-user-optimistic").expect("bid"),
            ord: 1,
            turn_id: None,
            kind: BlockKind::User,
            content: ContentRef::Inline {
                text: text.to_string(),
            },
            tool_call_id: None,
            created_at_ms: 0,
            actor: Some(BlockActor::User),
            purpose: Some(InputPurpose::TriggerTurn),
            model: None,
            usage: None,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        }
    }

    fn frame(seq: u64, event: SessionEvent) -> SessionEventFrame {
        SessionEventFrame {
            meta: FrameMeta {
                seq,
                server_ts_ms: 1,
                delivery: DeliveryClass::Reliable,
            },
            event,
        }
    }

    fn with_store(
        run: impl FnOnce(&mut SessionStore, &mut gpui_kit::Window, &mut gpui_kit::Context<SessionStore>)
        + 'static,
    ) {
        crate::persist_writer::isolated_test_run(|| {
            let passed = Arc::new(AtomicBool::new(false));
            let passed_flag = passed.clone();
            gpui_kit::platform::headless().run(move |cx| {
                qaqh_gpui_kit::settings::init(cx);
                gpui_kit::init(cx);
                qaqh_gpui_kit::theme::init(cx);
                crate::persist::load().expect("seed isolated workbench");
                let (tx, rx) = futures::channel::mpsc::unbounded();
                let seed = SessionId::new("ses_optimistic_send").expect("sid");
                let open_task = cx.open_window(WindowOptions::default(), move |window, cx| {
                    cx.new(|cx| {
                        SessionStore::new(
                            seed,
                            tx,
                            Draft::default(),
                            crate::blob_cache::SharedBlobCache::default(),
                            window,
                            cx,
                        )
                    })
                });
                let flag = passed_flag.clone();
                cx.spawn(async move |cx| {
                    let _keep_channel_open = rx;
                    let window = open_task.await.expect("headless open_window");
                    cx.update_window(window.into(), |root_view, window, cx| {
                        let store = root_view
                            .downcast::<SessionStore>()
                            .expect("root is SessionStore");
                        store.update(cx, |store, cx| {
                            store.stream = StreamState::Open;
                            store.snapshot_pending = false;
                            run(store, window, cx);
                        });
                        flag.store(true, Ordering::SeqCst);
                    });
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
            assert!(
                passed.load(Ordering::SeqCst),
                "headless store scenario must run"
            );
        });
    }

    /// 宪法 #12 红→绿：发送同帧清空输入框，并在两条投影路径末尾追加乐观用户气泡。
    #[test]
    fn send_clears_composer_same_frame_and_shows_optimistic_bubble() {
        with_store(|store, window, cx| {
            store.composer.update(cx, |composer, cx| {
                composer.set_value("检查一下", window, cx)
            });
            assert_eq!(store.composer_send(window, cx), None);
            assert_eq!(
                store.composer.read(cx).value(),
                "",
                "发送同帧输入框必须清空"
            );
            let pending = store.pending_send.clone().expect("pending send recorded");
            assert_eq!(pending.text, "检查一下");
            assert_eq!(
                store.outbox.as_ref().map(|outbox| outbox.state),
                Some(DeliveryState::Sending),
                "发送即进入 Sending 投递态"
            );
            for collapse in [false, true] {
                let projection = build_timeline_items(store, collapse);
                assert!(
                    matches!(
                        projection.items.last(),
                        Some(TimelineItem::Optimistic(text)) if text == "检查一下"
                    ),
                    "collapse={collapse} 投影末尾必须是乐观用户气泡"
                );
            }
        });
    }

    /// 宪法 #12 红→绿：权威用户块到达后乐观气泡消散且 pending_send 结清。
    #[test]
    fn authoritative_user_block_clears_optimistic_bubble() {
        with_store(|store, window, cx| {
            store.composer.update(cx, |composer, cx| {
                composer.set_value("检查一下", window, cx)
            });
            assert_eq!(store.composer_send(window, cx), None);
            if let Some(outbox) = &mut store.outbox {
                outbox.state = DeliveryState::Accepted;
            }
            let applied = crate::reducer::apply_frame(
                store,
                frame(
                    1,
                    SessionEvent::TimelineAppended {
                        session_id: store.session_id.clone(),
                        block: Box::new(user_block("检查一下")),
                    },
                ),
                cx,
            );
            assert!(applied);
            assert!(
                store.pending_send.is_none(),
                "权威用户块到达必须结清 pending_send"
            );
            assert_eq!(
                store.outbox.as_ref().map(|outbox| outbox.state),
                Some(DeliveryState::Succeeded)
            );
            for collapse in [false, true] {
                let projection = build_timeline_items(store, collapse);
                assert!(
                    !projection
                        .items
                        .iter()
                        .any(|item| matches!(item, TimelineItem::Optimistic(_))),
                    "权威用户块到达后不得残留乐观气泡"
                );
            }
        });
    }

    /// 宪法 #12 红→绿：被拒命令经 restore_outbox 原样回填草稿且乐观气泡消失。
    #[test]
    fn rejected_command_restores_draft_and_drops_optimistic_bubble() {
        with_store(|store, window, cx| {
            store.attachments.push(ContentRef::Inline {
                text: "附件".into(),
            });
            store.composer.update(cx, |composer, cx| {
                composer.set_value("检查一下", window, cx)
            });
            assert_eq!(store.composer_send(window, cx), None);
            assert!(
                store.attachments.is_empty(),
                "发送时附件已移交 pending_send"
            );
            if let Some(outbox) = &mut store.outbox {
                outbox.state = DeliveryState::Rejected;
                outbox.detail = "PermissionDenied: 被拒绝".into();
            }
            store.restore_outbox(window, cx);
            assert!(store.outbox.is_none());
            assert!(store.pending_send.is_none());
            assert_eq!(
                store.composer.read(cx).value(),
                "检查一下",
                "被拒后必须恢复草稿文本"
            );
            assert_eq!(store.attachments.len(), 1, "被拒后必须恢复附件");
            let projection = build_timeline_items(store, false);
            assert!(
                !projection
                    .items
                    .iter()
                    .any(|item| matches!(item, TimelineItem::Optimistic(_))),
                "恢复草稿后不得残留乐观气泡"
            );
        });
    }
}
