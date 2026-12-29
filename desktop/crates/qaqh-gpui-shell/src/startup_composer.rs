//! 主页（`StartupView`）与独立 `Entity<Composer>` 之间的薄接线 + 首条带附件投递闭环。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, Entity, Window};
use qaqh_gpui_session::blob_cache::SharedBlobCache;
use qaqh_gpui_session::composer::{
    Composer, ComposerEvent, ComposerHandler, ComposerMode, ComposerProps, LocalUpload,
    WorkspaceOption,
};
use qaqh_gpui_session::store::{
    PendingFirstMessage, SessionStore, SettingsEditor, selection_from_profile,
};
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{ModelSelection, ToolMode};

use crate::daemon::{DaemonStore, PrimarySection};

pub(crate) fn new_composer(
    blobs: &SharedBlobCache,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
) -> Entity<Composer> {
    let weak = cx.weak_entity();
    let on_event: ComposerHandler = Arc::new(move |event, window, cx| {
        let _ = weak.update(cx, |daemon, cx| {
            handle_event(daemon, &event, window, cx);
        });
    });
    cx.new(|composer_cx| {
        Composer::new(
            blobs.clone(),
            ComposerProps::draft_default(),
            "输入你的任务需求，或直接提问…",
            2,
            7,
            on_event,
            window,
            composer_cx,
        )
    })
}

fn effective_draft_model(daemon: &DaemonStore) -> Option<ModelSelection> {
    daemon.new_model.clone().or_else(|| {
        daemon
            .providers
            .as_deref()
            .and_then(|catalog| catalog.default_model_selection.as_ref())
            .map(selection_from_profile)
    })
}

pub(crate) fn build_props(daemon: &DaemonStore) -> ComposerProps {
    let workspaces: Vec<WorkspaceOption> = daemon
        .workspaces
        .iter()
        .map(|w| WorkspaceOption {
            title: w.title.clone(),
            path: w.path.clone(),
        })
        .collect();
    let workspace_root = daemon
        .workspaces
        .get(daemon.new_workspace)
        .map(|w| PathBuf::from(&w.path));
    ComposerProps {
        mode: ComposerMode::Draft {
            workspaces,
            active_workspace: daemon.new_workspace,
            creating: daemon.creating_session,
            acp_agents: daemon.acp_agents.clone(),
        },
        backend: daemon.selected_backend.clone(),
        catalog: daemon.providers.clone(),
        effective_model: effective_draft_model(daemon),
        explicit_model: daemon.new_model.clone(),
        tool_mode: daemon.startup_tool_mode.unwrap_or(ToolMode::Standard),
        siwc_ready: daemon.siwc_ready(),
        dsaccount_signed_in: daemon.dsaccount_signed_in(),
        workspace_root,
        images: Vec::new(),
        attachments: Vec::new(),
        attachment_names: HashMap::new(),
        upload_pending: false,
        max_width_px: None,
        outer_padding: false,
    }
}

pub(crate) fn sync_props(daemon: &DaemonStore, cx: &mut Context<DaemonStore>) {
    let props = build_props(daemon);
    daemon.startup_composer.update(cx, |composer, _| {
        composer.sync_props(props);
    });
}

pub(crate) fn handle_event(
    daemon: &mut DaemonStore,
    event: &ComposerEvent,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
) {
    match event {
        ComposerEvent::SubmitDraft {
            text,
            local_uploads,
        } => {
            submit_draft(daemon, text.clone(), local_uploads.clone(), cx);
        }
        ComposerEvent::SelectWorkspace(idx) => {
            daemon.new_workspace = *idx;
            cx.notify();
        }
        ComposerEvent::OpenWorkspacesSettings => {
            daemon.open_settings(SettingsEditor::Workspaces, window, cx);
        }
        ComposerEvent::CreateBlankSession => {
            daemon.create_session();
            cx.notify();
        }
        ComposerEvent::SelectBackend(backend) => {
            daemon.selected_backend = backend.clone();
            cx.notify();
        }
        ComposerEvent::OpenAcpSettings => {
            daemon.open_settings(SettingsEditor::Acp, window, cx);
        }
        ComposerEvent::SelectModel(sel) => {
            daemon.new_model = sel.clone();
            cx.notify();
        }
        ComposerEvent::SelectEffort(effort) => {
            if let Some(model) = &mut daemon.new_model {
                model.options.reasoning_effort = effort.clone();
                cx.notify();
            } else if let Some(mut model) = effective_draft_model(daemon) {
                model.options.reasoning_effort = effort.clone();
                daemon.new_model = Some(model);
                cx.notify();
            }
        }
        ComposerEvent::SelectToolMode(mode) => {
            daemon.startup_tool_mode = if *mode == ToolMode::Standard {
                None
            } else {
                Some(*mode)
            };
            cx.notify();
        }
        ComposerEvent::OpenCatalogSettings => {
            daemon.open_settings(SettingsEditor::Catalog, window, cx);
        }
        ComposerEvent::OpenAccess => {
            daemon.navigate(PrimarySection::Access, window, cx);
        }
        ComposerEvent::OpenLightbox {
            image,
            display_name,
        } => {
            daemon.startup_lightbox = Some((image.clone(), display_name.clone()));
            cx.notify();
        }
        // 会话态专属事件在主页静默忽略。
        ComposerEvent::SubmitSession
        | ComposerEvent::UploadFile(_)
        | ComposerEvent::UploadBytes { .. }
        | ComposerEvent::RemoveSessionImage(_)
        | ComposerEvent::RemoveSessionAttachment(_)
        | ComposerEvent::CancelTurn
        | ComposerEvent::RestoreOutbox
        | ComposerEvent::RetryOutbox
        | ComposerEvent::ClearError
        | ComposerEvent::OpenModelParams
        | ComposerEvent::SetAcpMode(_)
        | ComposerEvent::SetAcpConfigOption { .. }
        | ComposerEvent::OpenHandoffSuccessor => {}
    }
}

pub(crate) fn submit_draft(
    daemon: &mut DaemonStore,
    text: String,
    local_uploads: Vec<LocalUpload>,
    cx: &mut Context<DaemonStore>,
) {
    let trimmed = text.trim().to_string();
    if (trimmed.is_empty() && local_uploads.is_empty()) || daemon.creating_session {
        return;
    }
    daemon.create_session_with_first_message(Some(PendingFirstMessage::UserPrompt {
        text: trimmed,
        local_uploads,
    }));
    cx.notify();
}

/// 会话创建完成后，把主页暂存的本地附件立即并发推给桥上传；
/// 若任意一条入队失败则立即 fail-closed 回填草稿并报错，绝不丢图静默发文本。
pub(crate) fn dispatch_staged_first_uploads(
    store: &mut SessionStore,
    blobs: &SharedBlobCache,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    let Some(PendingFirstMessage::UserPrompt { local_uploads, .. }) =
        store.pending_first_message.as_mut()
    else {
        return;
    };
    if local_uploads.is_empty() {
        return;
    }
    let uploads = std::mem::take(local_uploads);
    for upload in uploads {
        if upload.is_image() {
            blobs.put_arc(upload.hash, upload.bytes.clone());
        }
        if let Some(name) = &upload.display_name {
            store.attachment_state.record_name(upload.hash, name.clone());
        }
        store.attachment_state.begin_upload();
        if store
            .requests()
            .unbounded_send(BridgeRequest::AttachBytes {
                session_id: store.session_id.clone(),
                bytes: upload.bytes,
                display_name: upload.display_name,
            })
            .is_err()
        {
            store.attachment_state.finish_upload();
            abort_first_message_on_upload_error(store, "连接已关闭".into(), window, cx);
            return;
        }
    }
}

/// 会话附件上传回执统一落点：写入 `images`/`attachments`，若首条消息正在等上传则尝试刷出；
/// 失败时 fail-closed 保留首条草稿与报错。
pub(crate) fn on_attachment(
    daemon: &mut DaemonStore,
    session_id: qaqh_protocol::SessionId,
    result: Result<qaqh_gpui_wire::bridge::PreparedAttachment, String>,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
) {
    let Some(store) = daemon
        .stores
        .iter()
        .find(|store| store.read(cx).session_id == session_id)
        .cloned()
    else {
        return;
    };
    store.update(cx, |store, cx| {
        store.attachment_state.finish_upload();
        match result {
            Ok(prepared) => {
                if let Some(name) = prepared.display_name {
                    store.attachment_state.record_name(prepared.hash, name);
                }
                if prepared.mime.starts_with("image/") {
                    store.images.push(qaqh_protocol::ImageRefView {
                        hash: prepared.hash,
                        len: prepared.len,
                        mime_type: prepared.mime,
                    });
                } else {
                    store.attachments.push(qaqh_protocol::ContentRef::Blob {
                        hash: prepared.hash,
                        len: prepared.len,
                    });
                }
                store.prefetch_blobs();
                crate::store_cache::flush_pending_first_message(store, window, cx);
            }
            Err(error) => {
                abort_first_message_on_upload_error(store, error, window, cx);
            }
        }
        cx.notify();
    });
}

/// 首条消息任一暂存附件上传失败时 fail-closed：撤销自动投递，把原文本保留回草稿并提示错误。
pub(crate) fn abort_first_message_on_upload_error(
    store: &mut SessionStore,
    error: String,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    if let Some(PendingFirstMessage::UserPrompt { text, .. }) = store.pending_first_message.take() {
        if !text.is_empty() {
            store.set_composer_text(&text, window, cx);
        }
        store.operation_error = Some(format!("首条附件上传失败：{error}（已保留草稿）"));
    } else {
        store.operation_error = Some(error);
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use std::path::PathBuf;

    use gpui_kit::AppContext as _;
    use qaqh_gpui_session::persist::Workbench;
    use qaqh_gpui_wire::bridge::{BridgeMsg, BridgeRequest, PreparedAttachment, StreamProgress};
    use qaqh_protocol::{
        ActivityState, CommandRequest, ContentHash, MemberBackend, SessionId, SessionRequest,
        SessionResponse, SessionSnapshot, SessionSummary, ToolMode, WorkspaceEntry, WorkspaceId,
    };

    use crate::daemon::DaemonStore;

    const FAKE_PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-payload";

    fn init_app(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            qaqh_gpui_kit::settings::init(cx);
            gpui_kit::init(cx);
            qaqh_gpui_kit::theme::init(cx);
        });
    }

    fn summary(sid: &SessionId) -> SessionSummary {
        SessionSummary {
            session_id: sid.clone(),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            model_selection: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            settings_revision: 0,
            handoff_from: None,
            backend: MemberBackend::NativeSession,
            activity: ActivityState::Idle,
            created_at_ms: 1,
            updated_at_ms: 1,
            roster: None,
        }
    }

    fn snapshot(sid: &SessionId) -> SessionSnapshot {
        SessionSnapshot {
            session_id: sid.clone(),
            title: None,
            workspace_id: None,
            cwd: None,
            archived: false,
            settings_revision: 0,
            model_selection: None,
            activity: ActivityState::Idle,
            timeline_epoch: 0,
            seq: 0,
            turns: Vec::new(),
            tail_blocks: Vec::new(),
            tool_calls: Vec::new(),
            pending_interactions: Vec::new(),
            exec_sessions: Vec::new(),
            subagents: Vec::new(),
            goal: None,
            pinned_compaction: None,
            tool_mode: ToolMode::Standard,
            custom_tools: Vec::new(),
            handoff_from: None,
            created_at_ms: 1,
            surfaces: Vec::new(),
            backend: MemberBackend::NativeSession,
            acp_options: None,
        }
    }

    #[gpui_kit::test]
    fn startup_composer_stages_image_and_delivers_with_first_prompt_after_created(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        init_app(cx);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let window = cx.add_window(move |window, cx| {
            DaemonStore::new(tx, Workbench::default(), None, window, cx)
        });

        cx.update_window(window.into(), |root_view, window, cx| {
            let daemon = root_view
                .downcast::<DaemonStore>()
                .expect("root is DaemonStore");
            let expected_hash = ContentHash::from_bytes(qaqh_config_schema::sha256_bytes(FAKE_PNG));

            daemon.update(cx, |daemon, cx| {
                super::sync_props(daemon, cx);
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.set_text("看下这张截图", window, cx);
                    composer.stage_local_bytes(FAKE_PNG.to_vec(), Some("shot.png".into()), cx);
                    assert_eq!(composer.local_uploads().len(), 1);
                });
                assert!(
                    daemon.blobs.get(&expected_hash).is_some(),
                    "本地暂存图片必须立即入共享缓存供缩略图与灯箱预览"
                );
                daemon.submit_startup(cx);

                let sid = SessionId::new("ses_startup_img_1").expect("sid");
                daemon.handle(
                    BridgeMsg::Session(Ok(SessionResponse::Created(summary(&sid)))),
                    window,
                    cx,
                );
                assert!(
                    daemon.startup_composer.read(cx).local_uploads().is_empty(),
                    "建会话成功后主页草稿附件必须清空"
                );

                // Snapshot 和 Stream(Open) 先到，但图片尚未上传完成：绝不能提前发纯文本！
                daemon.handle(BridgeMsg::Snapshot(Box::new(snapshot(&sid))), window, cx);
                daemon.handle(
                    BridgeMsg::Stream(
                        sid.clone(),
                        StreamProgress {
                            ended: false,
                            ..StreamProgress::default()
                        },
                    ),
                    window,
                    cx,
                );
                let store = daemon.current.clone().expect("current store");
                assert!(
                    store.read(cx).outbox.is_none(),
                    "附件尚在上传时禁止提前发送残缺首条消息"
                );

                // 附件上传回执到达后立即一并投递文本 + 图片！
                daemon.handle(
                    BridgeMsg::Attachment {
                        session_id: sid.clone(),
                        result: Ok(PreparedAttachment {
                            hash: expected_hash,
                            len: FAKE_PNG.len() as u64,
                            mime: "image/png".into(),
                            display_name: Some("shot.png".into()),
                        }),
                    },
                    window,
                    cx,
                );
                let store_read = store.read(cx);
                assert!(store_read.pending_first_message.is_none());
                assert!(store_read.outbox.is_some());
                let pending = store_read.pending_send.as_ref().expect("pending_send");
                assert_eq!(pending.text, "看下这张截图");
                assert_eq!(pending.images.len(), 1);
                assert_eq!(pending.images[0].hash, expected_hash);
            });

            let mut saw_create = false;
            let mut saw_attach = false;
            let mut saw_send_with_image = false;
            while let Ok(req) = rx.try_recv() {
                match req {
                    BridgeRequest::Session(SessionRequest::Create { .. }) => saw_create = true,
                    BridgeRequest::AttachBytes { bytes, .. } if bytes.as_ref() == FAKE_PNG => {
                        saw_attach = true;
                    }
                    BridgeRequest::Command {
                        request: CommandRequest::SendPrompt { text, images, .. },
                        ..
                    } if text == "看下这张截图"
                        && images.len() == 1
                        && images[0].hash == expected_hash =>
                    {
                        saw_send_with_image = true;
                    }
                    _ => {}
                }
            }
            assert!(saw_create, "必须先发 SessionRequest::Create");
            assert!(saw_attach, "建会话后必须发 AttachBytes 上传暂存图片");
            assert!(saw_send_with_image, "必须发出携带原图的首条 SendPrompt");
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    fn startup_composer_image_only_and_fail_closed_upload_failure(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        init_app(cx);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let window = cx.add_window(move |window, cx| {
            DaemonStore::new(tx, Workbench::default(), None, window, cx)
        });

        cx.update_window(window.into(), |root_view, window, cx| {
            let daemon = root_view
                .downcast::<DaemonStore>()
                .expect("root is DaemonStore");
            let expected_hash = ContentHash::from_bytes(qaqh_config_schema::sha256_bytes(FAKE_PNG));

            // 1) 纯图片无文本也能从主页建会话并直发
            daemon.update(cx, |daemon, cx| {
                super::sync_props(daemon, cx);
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.stage_local_bytes(FAKE_PNG.to_vec(), Some("only.png".into()), cx);
                });
                daemon.submit_startup(cx);
                let sid = SessionId::new("ses_img_only").expect("sid");
                daemon.handle(
                    BridgeMsg::Session(Ok(SessionResponse::Created(summary(&sid)))),
                    window,
                    cx,
                );
                daemon.handle(BridgeMsg::Snapshot(Box::new(snapshot(&sid))), window, cx);
                daemon.handle(
                    BridgeMsg::Stream(
                        sid.clone(),
                        StreamProgress {
                            ended: false,
                            ..StreamProgress::default()
                        },
                    ),
                    window,
                    cx,
                );
                daemon.handle(
                    BridgeMsg::Attachment {
                        session_id: sid,
                        result: Ok(PreparedAttachment {
                            hash: expected_hash,
                            len: FAKE_PNG.len() as u64,
                            mime: "image/png".into(),
                            display_name: Some("only.png".into()),
                        }),
                    },
                    window,
                    cx,
                );
            });
            let mut sent_image_only = false;
            while let Ok(req) = rx.try_recv() {
                if let BridgeRequest::Command {
                    request: CommandRequest::SendPrompt { text, images, .. },
                    ..
                } = req
                    && text.is_empty()
                    && images.len() == 1
                {
                    sent_image_only = true;
                }
            }
            assert!(sent_image_only, "主页纯图片消息必须成功发送");

            // 2) 首条附件上传失败必须 fail-closed：不发残缺文本，恢复草稿并报错
            daemon.update(cx, |daemon, cx| {
                super::sync_props(daemon, cx);
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.set_text("带图提问", window, cx);
                    composer.stage_local_bytes(FAKE_PNG.to_vec(), Some("bad.png".into()), cx);
                });
                daemon.submit_startup(cx);
                let sid = SessionId::new("ses_img_fail").expect("sid");
                daemon.handle(
                    BridgeMsg::Session(Ok(SessionResponse::Created(summary(&sid)))),
                    window,
                    cx,
                );
                daemon.handle(BridgeMsg::Snapshot(Box::new(snapshot(&sid))), window, cx);
                daemon.handle(
                    BridgeMsg::Stream(
                        sid.clone(),
                        StreamProgress {
                            ended: false,
                            ..StreamProgress::default()
                        },
                    ),
                    window,
                    cx,
                );
                daemon.handle(
                    BridgeMsg::Attachment {
                        session_id: sid,
                        result: Err("上传超时".into()),
                    },
                    window,
                    cx,
                );
                let store = daemon.current.clone().expect("store");
                let s = store.read(cx);
                assert!(s.pending_first_message.is_none());
                assert!(s.outbox.is_none(), "上传失败绝不能自动发送无图文本");
                assert_eq!(s.composer_text(cx), "带图提问", "原文本必须回填新会话草稿");
                assert!(
                    s.operation_error
                        .as_deref()
                        .is_some_and(|e| e.contains("上传超时")),
                    "必须暴露明确上传失败提示"
                );
            });
            while let Ok(req) = rx.try_recv() {
                assert!(
                    !matches!(
                        req,
                        BridgeRequest::Command {
                            request: CommandRequest::SendPrompt { .. },
                            ..
                        }
                    ),
                    "附件上传失败后禁止发出 SendPrompt"
                );
            }
        })
        .expect("update window");
    }

    #[gpui_kit::test]
    fn startup_composer_drop_path_and_acp_attachment_guard(cx: &mut gpui_kit::TestAppContext) {
        init_app(cx);
        let (tx, _rx) = futures::channel::mpsc::unbounded();
        let window = cx.add_window(move |window, cx| {
            DaemonStore::new(tx, Workbench::default(), None, window, cx)
        });

        cx.update_window(window.into(), |root_view, window, cx| {
            let daemon = root_view
                .downcast::<DaemonStore>()
                .expect("root is DaemonStore");
            daemon.update(cx, |daemon, cx| {
                daemon.workspaces.push(WorkspaceEntry {
                    id: WorkspaceId::new("ws_demo").expect("wid"),
                    title: "demo".into(),
                    path: "/repo/demo".into(),
                    order: 0,
                    missing_dir: false,
                    session_ids: Vec::new(),
                });
                daemon.new_workspace = 0;
                super::sync_props(daemon, cx);

                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.handle_external_paths(
                        &[PathBuf::from("/repo/demo/src/main.rs")],
                        window,
                        cx,
                    );
                    assert_eq!(composer.text(cx), "@src/main.rs ");
                });

                // 切到外部 ACP 后端时，图片附件必须 fail-closed 拦截
                daemon.selected_backend = MemberBackend::Acp {
                    agent_id: "agy".into(),
                };
                super::sync_props(daemon, cx);
                daemon.startup_composer.update(cx, |composer, cx| {
                    composer.stage_local_bytes(FAKE_PNG.to_vec(), Some("a.png".into()), cx);
                    assert!(
                        composer.local_uploads().is_empty(),
                        "ACP 后端禁止静默收下不支持的图片附件"
                    );
                });
            });
        })
        .expect("update window");
    }
}
