//! `SessionStore` 与独立 `Entity<Composer>` 之间的薄接线（Props 组装与 Event 路由）。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, Entity, WeakEntity, Window};
use qaqh_protocol::{ActivityState, SessionId};

use crate::blob_cache::SharedBlobCache;
use crate::composer::{
    Composer, ComposerEvent, ComposerHandler, ComposerMode, ComposerProps, LocalUpload, ToolbarSlot,
};
use crate::store::SessionStore;

/// 新建会话后等待快照、事件流与首条附件全部就绪后再投递的首条消息。
#[derive(Debug, Clone)]
pub enum PendingFirstMessage {
    /// 启动页用户输入：支持纯文本、纯图片或图文混排，建会话后先上传暂存附件再走普通 `inp_*` 投递。
    UserPrompt {
        text: String,
        local_uploads: Vec<LocalUpload>,
    },
    /// 手动交接分叉文档:直发权威指纹 `handoff-doc:<来源会话>:manual`,绝不经过用户输入框。
    HandoffDoc {
        from_session_id: SessionId,
        doc: String,
    },
}

impl PendingFirstMessage {
    pub fn user_prompt(text: String) -> Self {
        Self::UserPrompt {
            text,
            local_uploads: Vec::new(),
        }
    }
}

pub(crate) fn new_composer(
    blobs: &SharedBlobCache,
    initial_text: &str,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) -> Entity<Composer> {
    let weak = cx.weak_entity();
    let on_event: ComposerHandler = Arc::new(move |event, window, cx| {
        let _ = weak.update(cx, |store, cx| {
            handle_event(store, &event, window, cx);
        });
    });
    let composer = cx.new(|composer_cx| {
        Composer::new(
            blobs.clone(),
            ComposerProps::session_default(),
            "输入消息…",
            1,
            8,
            on_event,
            window,
            composer_cx,
        )
    });
    if !initial_text.is_empty() {
        composer.update(cx, |composer, cx| {
            composer.set_text(initial_text, window, cx)
        });
    }
    composer
}

fn workspace_root(store: &SessionStore) -> Option<PathBuf> {
    store
        .settings
        .as_ref()
        .and_then(|s| s.cwd.as_deref())
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from)
        .or_else(|| store.code_panel.local_root())
}

pub(crate) fn build_props(store: &SessionStore, weak: WeakEntity<SessionStore>) -> ComposerProps {
    let running = store.activity == ActivityState::Running;
    let block_reason = (!running).then(|| store.send_block_reason()).flatten();
    let git_slot: ToolbarSlot = Arc::new(move |t, cx| {
        weak.update(cx, |store, cx| crate::composer_git::render(store, cx, t))
            .ok()
            .flatten()
    });
    ComposerProps {
        mode: ComposerMode::Session {
            running,
            handoff_seal: store.handoff_seal.clone(),
            block_reason,
            outbox_state: store.outbox.as_ref().map(|o| o.state),
            operation_error: store.operation_error.clone(),
            acp_options: store.acp_options.clone(),
            tool_mode_locked: store.is_tool_mode_locked(),
            telemetry: store.telemetry(),
            git_slot: Some(git_slot),
        },
        backend: store.backend.clone(),
        catalog: store.catalog.clone(),
        effective_model: store.effective_model_selection(),
        explicit_model: store
            .settings
            .as_ref()
            .and_then(|s| s.model_selection.clone()),
        tool_mode: store.tool_mode,
        siwc_ready: store.siwc_ready,
        dsaccount_signed_in: store.dsaccount_signed_in,
        workspace_root: workspace_root(store),
        images: store.images.clone(),
        attachments: store.attachments.clone(),
        attachment_names: store.attachment_state.draft_names().clone(),
        upload_pending: store.attachment_state.is_pending(),
        max_width_px: Some(qaqh_gpui_kit::settings::MESSAGE_MAX_WIDTH_PX),
        outer_padding: true,
    }
}

/// 渲染期静默同步最新投影到 `Composer`（不触发额外 `cx.notify()`）。
pub(crate) fn sync_props(store: &SessionStore, cx: &mut Context<SessionStore>) {
    let props = build_props(store, cx.weak_entity());
    store.composer.update(cx, |composer, _| {
        composer.sync_props(props);
    });
}

/// 渲染期外同步最新投影并仅重绘 `Composer`（如遥测帧到达，不连坐时间线）。
pub(crate) fn notify_props(store: &SessionStore, cx: &mut Context<SessionStore>) {
    let props = build_props(store, cx.weak_entity());
    store.composer.update(cx, |composer, cx| {
        composer.update_props(props, cx);
    });
}

pub(crate) fn handle_event(
    store: &mut SessionStore,
    event: &ComposerEvent,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    match event {
        ComposerEvent::SubmitSession => {
            store.composer_send(window, cx);
            cx.notify();
        }
        ComposerEvent::UploadFile(path) => {
            crate::attachments::enqueue_file_upload(store, path.clone());
            cx.notify();
        }
        ComposerEvent::UploadBytes {
            bytes,
            display_name,
        } => {
            crate::attachments::enqueue_bytes_upload(store, bytes.clone(), display_name.clone());
            cx.notify();
        }
        ComposerEvent::RemoveSessionImage(index) => {
            if *index < store.images.len() {
                store.images.remove(*index);
                cx.notify();
            }
        }
        ComposerEvent::RemoveSessionAttachment(index) => {
            if *index < store.attachments.len() {
                store.attachments.remove(*index);
                cx.notify();
            }
        }
        ComposerEvent::OpenLightbox {
            image,
            display_name,
        } => {
            if let Some(name) = display_name {
                store.attachment_state.record_name(image.hash, name.clone());
            }
            store.attachment_state.open_lightbox(image.clone());
            cx.notify();
        }
        ComposerEvent::CancelTurn => {
            store.cancel_turn();
            store.arm_cancel_watchdog(5000);
            cx.notify();
        }
        ComposerEvent::RestoreOutbox => {
            store.restore_outbox(window, cx);
            cx.notify();
        }
        ComposerEvent::RetryOutbox => {
            store.retry_message();
            cx.notify();
        }
        ComposerEvent::ClearError => {
            store.operation_error = None;
            cx.notify();
        }
        ComposerEvent::SelectModel(Some(sel)) => {
            store.patch_model(sel.clone());
            cx.notify();
        }
        ComposerEvent::SelectEffort(val) => {
            store.patch_effort(val.clone());
            cx.notify();
        }
        ComposerEvent::SelectToolMode(mode) => {
            store.patch_tool_mode(*mode);
            cx.notify();
        }
        ComposerEvent::OpenModelParams => {
            store.open_model_params(window, cx);
        }
        ComposerEvent::OpenAccess => {
            store.open_access(cx);
        }
        ComposerEvent::SetAcpMode(mode_id) => {
            store.send_set_acp_mode(mode_id.clone());
            cx.notify();
        }
        ComposerEvent::SetAcpConfigOption { config_id, value } => {
            store.send_set_acp_config_option(config_id.clone(), value.clone());
            cx.notify();
        }
        ComposerEvent::OpenHandoffSuccessor => {
            store.open_handoff_successor(cx);
        }
        // 草稿模式专属事件在会话态静默忽略。
        ComposerEvent::SubmitDraft { .. }
        | ComposerEvent::SelectModel(None)
        | ComposerEvent::OpenCatalogSettings
        | ComposerEvent::SelectWorkspace(_)
        | ComposerEvent::OpenWorkspacesSettings
        | ComposerEvent::CreateBlankSession
        | ComposerEvent::SelectBackend(_)
        | ComposerEvent::OpenAcpSettings => {}
    }
}

// gpui_platform_macos::headless() requires the main thread and CFRunLoopRun does not exit on cx.quit().
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use qaqh_protocol::SessionId;

    use crate::blob_cache::SharedBlobCache;
    use crate::persist::Draft;
    use crate::store::SessionStore;

    /// 宪法 #12 红→绿反证：`SessionStore::new` 构造期间（实体槽位已 reserve 但尚未 insert）
    /// 嵌套构造独立 `Composer` 绝不能反向读取 `SessionStore` 触发双重借用 panic。
    #[gpui_kit::test]
    fn session_store_construction_does_not_reenter_entity_map(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);
        });

        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let seed = SessionId::new("ses_reentrancy_guard").expect("valid session id");
        let constructed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = constructed.clone();
        let _window = cx.add_window(move |window, cx| {
            let store = SessionStore::new(
                seed,
                tx,
                Draft::default(),
                SharedBlobCache::default(),
                window,
                cx,
            );
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            store
        });

        assert!(
            constructed.load(std::sync::atomic::Ordering::SeqCst),
            "SessionStore::new 应完成构造而不 panic"
        );
    }
}
