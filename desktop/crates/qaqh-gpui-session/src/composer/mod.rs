//! 独立 Composer 实体（主页草稿态 + 工作会话态唯一实现，零宿主耦合）。
//!
//! - 不持有 `SessionStore` 或 `DaemonStore`；下行只收纯值投影 `ComposerProps`，上行只发 `ComposerEvent`。
//! - 自身作为独立 GPUI `Entity` 订阅 `TextareaState`，打字只重绘自身，天然替代原 `ComposerDock`。
//! - 统一处理 `+` 文件选择器、外部拖放与剪贴板粘贴：会话态直传桥，草稿态本地校验并暂存，
//!   提交建会话后无缝上传并投递首条消息。

mod chrome;
mod draft_pickers;
mod input_surface;
mod model_params;
mod pickers;
mod view;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardEntry, ClipboardItem, Context, Entity, ExternalPaths, Subscription,
    Window,
};
use qaqh_config_schema::profile::ProfilesDocument;
use qaqh_gpui_kit::theme::{ActiveTheme, Palette};
use qaqh_gpui_wire::delivery::DeliveryState;
use qaqh_protocol::{
    AcpAgentView, AcpConfigValue, AcpSessionOptionsView, ContentHash, ContentRef, ImageRefView,
    MemberBackend, ModelSelection, ToolMode,
};

use crate::blob_cache::SharedBlobCache;
use crate::store::{HandoffSeal, SessionTelemetry};

pub use model_params::{ModelParamsState, model_params_modal, open_model_params};

/// 主页草稿态已通过本地 4 MiB / MIME 校验、待建会话后上传的附件载荷。
#[derive(Clone, Debug)]
pub struct LocalUpload {
    pub hash: ContentHash,
    pub bytes: Arc<[u8]>,
    pub mime: String,
    pub display_name: Option<String>,
}

impl LocalUpload {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }

    pub fn image_ref(&self) -> ImageRefView {
        ImageRefView {
            hash: self.hash,
            len: self.bytes.len() as u64,
            mime_type: self.mime.clone(),
        }
    }
}

/// 草稿态工作区选项投影。
#[derive(Clone, Debug)]
pub struct WorkspaceOption {
    pub title: String,
    pub path: String,
}

/// 会话态附加工具栏槽位（如 Git 分支 / Worktree 胶囊），保持 `Composer` 对 `SessionStore` 零依赖。
pub type ToolbarSlot = Arc<dyn Fn(&Palette, &mut App) -> Option<AnyElement>>;

/// Composer 运行模式：主页草稿态 vs 活跃会话态。
#[derive(Clone)]
pub enum ComposerMode {
    Draft {
        workspaces: Vec<WorkspaceOption>,
        active_workspace: usize,
        creating: bool,
        acp_agents: Vec<AcpAgentView>,
    },
    Session {
        running: bool,
        handoff_seal: Option<HandoffSeal>,
        block_reason: Option<&'static str>,
        outbox_state: Option<DeliveryState>,
        operation_error: Option<String>,
        acp_options: Option<AcpSessionOptionsView>,
        tool_mode_locked: bool,
        telemetry: Option<SessionTelemetry>,
        git_slot: Option<ToolbarSlot>,
    },
}

/// 宿主下推的只读投影快照。
#[derive(Clone)]
pub struct ComposerProps {
    pub mode: ComposerMode,
    pub backend: MemberBackend,
    pub catalog: Option<Arc<ProfilesDocument>>,
    pub effective_model: Option<ModelSelection>,
    pub explicit_model: Option<ModelSelection>,
    pub tool_mode: ToolMode,
    pub siwc_ready: bool,
    pub dsaccount_signed_in: bool,
    pub workspace_root: Option<PathBuf>,
    pub images: Vec<ImageRefView>,
    pub attachments: Vec<ContentRef>,
    pub attachment_names: HashMap<ContentHash, String>,
    pub upload_pending: bool,
    pub max_width_px: Option<f32>,
    pub outer_padding: bool,
}

impl ComposerProps {
    pub fn draft_default() -> Self {
        Self {
            mode: ComposerMode::Draft {
                workspaces: Vec::new(),
                active_workspace: 0,
                creating: false,
                acp_agents: Vec::new(),
            },
            backend: MemberBackend::NativeSession,
            catalog: None,
            effective_model: None,
            explicit_model: None,
            tool_mode: ToolMode::Standard,
            siwc_ready: false,
            dsaccount_signed_in: false,
            workspace_root: None,
            images: Vec::new(),
            attachments: Vec::new(),
            attachment_names: HashMap::new(),
            upload_pending: false,
            max_width_px: None,
            outer_padding: false,
        }
    }

    pub fn session_default() -> Self {
        Self {
            mode: ComposerMode::Session {
                running: false,
                handoff_seal: None,
                block_reason: None,
                outbox_state: None,
                operation_error: None,
                acp_options: None,
                tool_mode_locked: false,
                telemetry: None,
                git_slot: None,
            },
            backend: MemberBackend::NativeSession,
            catalog: None,
            effective_model: None,
            explicit_model: None,
            tool_mode: ToolMode::Standard,
            siwc_ready: false,
            dsaccount_signed_in: false,
            workspace_root: None,
            images: Vec::new(),
            attachments: Vec::new(),
            attachment_names: HashMap::new(),
            upload_pending: false,
            max_width_px: Some(qaqh_gpui_kit::settings::MESSAGE_MAX_WIDTH_PX),
            outer_padding: true,
        }
    }
}

/// Composer 上抛给宿主的强类型意图事件。
#[derive(Clone, Debug)]
pub enum ComposerEvent {
    SubmitSession,
    SubmitDraft {
        text: String,
        local_uploads: Vec<LocalUpload>,
    },
    UploadFile(PathBuf),
    UploadBytes {
        bytes: Arc<[u8]>,
        display_name: Option<String>,
    },
    RemoveSessionImage(usize),
    RemoveSessionAttachment(usize),
    OpenLightbox {
        image: ImageRefView,
        display_name: Option<String>,
    },
    CancelTurn,
    RestoreOutbox,
    RetryOutbox,
    ClearError,
    SelectModel(Option<ModelSelection>),
    SelectEffort(Option<String>),
    SelectToolMode(ToolMode),
    OpenModelParams,
    OpenAccess,
    OpenCatalogSettings,
    SelectWorkspace(usize),
    OpenWorkspacesSettings,
    CreateBlankSession,
    SelectBackend(MemberBackend),
    OpenAcpSettings,
    SetAcpMode(String),
    SetAcpConfigOption {
        config_id: String,
        value: AcpConfigValue,
    },
    OpenHandoffSuccessor,
}

/// 宿主注入的强类型事件回调（同帧同步派发，避免 GPUI `cx.emit` 延迟到帧尾）。
pub type ComposerHandler = Arc<dyn Fn(ComposerEvent, &mut Window, &mut App)>;

pub struct Composer {
    input: Entity<TextareaState>,
    pub(crate) props: ComposerProps,
    pub(crate) blobs: SharedBlobCache,
    pub(crate) on_event: ComposerHandler,
    pub(crate) local_uploads: Vec<LocalUpload>,
    pub(crate) local_staging_count: usize,
    pub(crate) local_error: Option<String>,
    _input_sub: Subscription,
}

impl Composer {
    pub fn new(
        blobs: SharedBlobCache,
        props: ComposerProps,
        placeholder: &'static str,
        min_rows: usize,
        max_rows: usize,
        on_event: ComposerHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(min_rows, max_rows)
                .submit_on_enter(true)
                .placeholder(placeholder)
        });
        let on_enter = on_event.clone();
        let input_sub = cx.subscribe_in(
            &input,
            window,
            move |_composer, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    // Use window.defer so Composer is unleased during prepare_submit and host handling.
                    let weak = cx.weak_entity();
                    let handler = on_enter.clone();
                    window.defer(cx, move |window, cx| {
                        let ev = weak
                            .update(cx, |composer, cx| composer.prepare_submit(cx))
                            .ok()
                            .flatten();
                        if let Some(ev) = ev {
                            handler(ev, window, cx);
                        }
                    });
                }
                cx.notify();
            },
        );
        Self {
            input,
            props,
            blobs,
            on_event,
            local_uploads: Vec::new(),
            local_staging_count: 0,
            local_error: None,
            _input_sub: input_sub,
        }
    }

    /// 在父视图 `render` 内静默同步最新投影（不调用 `cx.notify()`，避免渲染期二次写脏）。
    pub fn sync_props(&mut self, props: ComposerProps) {
        self.props = props;
    }

    /// 渲染期外同步最新投影并重绘本组件（如遥测帧 `ContextUsageObserved`）。
    pub fn update_props(&mut self, props: ComposerProps, cx: &mut Context<Self>) {
        self.props = props;
        cx.notify();
    }

    pub fn input(&self) -> &Entity<TextareaState> {
        &self.input
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |field, cx| field.set_value(text, window, cx));
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |field, cx| field.focus(window, cx));
    }

    pub fn clear_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.local_uploads.clear();
        self.local_error = None;
        self.input
            .update(cx, |field, cx| field.set_value("", window, cx));
        cx.notify();
    }

    pub fn local_uploads(&self) -> &[LocalUpload] {
        &self.local_uploads
    }

    pub fn remove_local_upload(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.local_uploads.len() {
            self.local_uploads.remove(index);
            cx.notify();
        }
    }

    pub(crate) fn is_draft(&self) -> bool {
        matches!(self.props.mode, ComposerMode::Draft { .. })
    }

    pub(crate) fn is_acp(&self) -> bool {
        matches!(self.props.backend, MemberBackend::Acp { .. })
    }

    pub(crate) fn is_uploading(&self) -> bool {
        self.props.upload_pending || self.local_staging_count > 0
    }

    pub(crate) fn provider_account_unauthenticated(&self, provider_id: &str) -> bool {
        self.props
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.providers.get(provider_id))
            .is_some_and(|provider| {
                match qaqh_gpui_wire::profile_vocab::credential_kind(provider) {
                    qaqh_protocol::CredentialSource::ApiKey => false,
                    qaqh_protocol::CredentialSource::ChatgptPlan => !self.props.siwc_ready,
                    qaqh_protocol::CredentialSource::DeepseekAccount => {
                        !self.props.dsaccount_signed_in
                    }
                }
            })
    }

    fn reject_acp_attachment(&mut self, cx: &mut Context<Self>) {
        self.local_error = Some("外部 ACP 引擎暂不支持图片或文件附件，请改用 @路径引用".into());
        cx.notify();
    }

    /// 草稿态本地校验并暂存字节（同时写入共享 BlobCache 以立即可见缩略图与灯箱）。
    pub fn stage_local_bytes(
        &mut self,
        bytes: Vec<u8>,
        display_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.is_acp() {
            self.reject_acp_attachment(cx);
            return;
        }
        let mime = match qaqh_gpui_wire::bridge::validate_attachment_bytes(&bytes) {
            Ok(mime) => mime,
            Err(error) => {
                self.local_error = Some(error);
                cx.notify();
                return;
            }
        };
        let digest = qaqh_config_schema::sha256_bytes(&bytes);
        let hash = ContentHash::from_bytes(digest);
        let arc: Arc<[u8]> = Arc::from(bytes.into_boxed_slice());
        if mime.starts_with("image/") {
            self.blobs.put_arc(hash, arc.clone());
        }
        self.local_error = None;
        self.local_uploads.push(LocalUpload {
            hash,
            bytes: arc,
            mime,
            display_name,
        });
        cx.notify();
    }

    /// 草稿态后台读取本地文件并校验暂存（绝不阻塞 UI 线程）。
    pub fn stage_local_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.is_acp() {
            self.reject_acp_attachment(cx);
            return;
        }
        self.local_staging_count = self.local_staging_count.saturating_add(1);
        self.local_error = None;
        cx.notify();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            let outcome = bg
                .spawn(async move {
                    let (bytes, mime, display_name) =
                        qaqh_gpui_wire::bridge::read_attachment_file(&path)?;
                    let digest = qaqh_config_schema::sha256_bytes(&bytes);
                    let hash = ContentHash::from_bytes(digest);
                    let arc: Arc<[u8]> = Arc::from(bytes.into_boxed_slice());
                    Ok::<LocalUpload, String>(LocalUpload {
                        hash,
                        bytes: arc,
                        mime,
                        display_name,
                    })
                })
                .await;
            let _ = entity.update(cx, |composer, cx| {
                composer.local_staging_count = composer.local_staging_count.saturating_sub(1);
                match outcome {
                    Ok(upload) => {
                        if upload.is_image() {
                            composer.blobs.put_arc(upload.hash, upload.bytes.clone());
                        }
                        composer.local_uploads.push(upload);
                    }
                    Err(error) => {
                        composer.local_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn defer_event(&self, event: ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        let handler = self.on_event.clone();
        // Use window.defer so host callbacks may re-read or update Composer without double-leasing.
        window.defer(cx, move |window, cx| {
            handler(event, window, cx);
        });
    }

    /// `+` 文件选择器回调：图片或 UTF-8 文本文件统一走附件通道（返回待同步派发的事件）。
    pub fn handle_file_picker_paths(
        &mut self,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Vec<ComposerEvent> {
        let mut events = Vec::new();
        if paths.is_empty() {
            return events;
        }
        if self.is_acp() {
            self.reject_acp_attachment(cx);
            return events;
        }
        for path in paths {
            if self.is_draft() {
                self.stage_local_file(path, cx);
            } else {
                events.push(ComposerEvent::UploadFile(path));
            }
        }
        cx.notify();
        events
    }

    /// 外部拖入/复制文件统一分流：图片走附件通道，文本与目录插入 `@rel/path` 引用。
    pub fn handle_external_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.props.workspace_root.clone();
        let mut path_tokens = Vec::new();
        for path in paths {
            if !path.is_dir() && crate::attachments::is_image_path(path) {
                if self.is_acp() {
                    self.reject_acp_attachment(cx);
                } else if self.is_draft() {
                    self.stage_local_file(path.clone(), cx);
                } else {
                    self.defer_event(ComposerEvent::UploadFile(path.clone()), window, cx);
                }
            } else {
                path_tokens.push(crate::attachments::format_dropped_path(
                    path,
                    root.as_deref(),
                ));
            }
        }
        if !path_tokens.is_empty() {
            let current = self.input.read(cx).value().to_string();
            let next = crate::attachments::append_paths_with_spacing(&current, &path_tokens);
            self.input
                .update(cx, |field, cx| field.set_value(&next, window, cx));
        }
        cx.notify();
    }

    /// 拦截粘贴：图片直传字节 / 复制文件复用拖入分流 / 纯文本放行默认粘贴。
    pub fn handle_paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut handled = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let ext = crate::attachments::image_ext(image.format());
                    let name = format!("clipboard.{ext}");
                    if self.is_acp() {
                        self.reject_acp_attachment(cx);
                    } else if self.is_draft() {
                        self.stage_local_bytes(image.bytes().to_vec(), Some(name), cx);
                    } else {
                        self.defer_event(
                            ComposerEvent::UploadBytes {
                                bytes: Arc::from(image.bytes()),
                                display_name: Some(name),
                            },
                            window,
                            cx,
                        );
                    }
                    handled = true;
                }
                ClipboardEntry::ExternalPaths(ExternalPaths(paths)) if !paths.is_empty() => {
                    self.handle_external_paths(paths, window, cx);
                    handled = true;
                }
                _ => {}
            }
        }
        if handled {
            cx.notify();
        }
        handled
    }

    /// 组装提交事件（不持有借用后由调用方同步派发给宿主）。
    pub(crate) fn prepare_submit(&mut self, cx: &mut Context<Self>) -> Option<ComposerEvent> {
        let event = match &self.props.mode {
            ComposerMode::Session { .. } => Some(ComposerEvent::SubmitSession),
            ComposerMode::Draft { creating, .. } => {
                if *creating || self.local_staging_count > 0 {
                    None
                } else {
                    let text = self.input.read(cx).value().trim().to_string();
                    if text.is_empty() && self.local_uploads.is_empty() {
                        None
                    } else {
                        Some(ComposerEvent::SubmitDraft {
                            text,
                            local_uploads: self.local_uploads.clone(),
                        })
                    }
                }
            }
        };
        cx.notify();
        event
    }
}

impl Render for Composer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: Palette = *cx.colors();
        view::render_composer(self, cx, &t)
    }
}
