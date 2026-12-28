//! Local workbench persistence, deliberately separate from daemon business state.
use qaqh_gpui_wire::delivery::{DeliveryState, Outbox};
use qaqh_protocol::ContentRef;
use qaqh_protocol::ImageRefView;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    pub images: Vec<ImageRefView>,
    pub attachments: Vec<ContentRef>,
    #[serde(default)]
    pub pending_send: Option<crate::store::PendingSend>,
    pub outbox: Option<Outbox>,
    pub local_root: Option<PathBuf>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Workbench {
    #[serde(default = "new_client_instance_id")]
    pub client_instance_id: String,
    pub recent_session: Option<String>,
    pub drafts: BTreeMap<String, Draft>,
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
    pub sidebar_width: Option<f32>,
    #[serde(default)]
    pub overview_ratio: Option<f32>,
    pub collapsed: Vec<String>,
}

fn new_client_instance_id() -> String {
    qaqh_gpui_wire::ids::new_id("wb")
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            client_instance_id: new_client_instance_id(),
            recent_session: None,
            drafts: BTreeMap::new(),
            window: None,
            maximized: false,
            sidebar_width: None,
            overview_ratio: None,
            collapsed: Vec::new(),
        }
    }
}

pub(crate) fn path() -> PathBuf {
    qaqh_gpui_kit::settings::config_path().with_file_name("workbench.json")
}

/// 启动加载（唯一直接读盘入口；读失败即报错，不静默回退默认值）。
pub fn load() -> Result<Workbench, String> {
    match std::fs::read(crate::persist_writer::target_path()) {
        Ok(bytes) => {
            let mut state: Workbench = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            for draft in state.drafts.values_mut() {
                if let Some(outbox) = &mut draft.outbox
                    && outbox.state == DeliveryState::Sending
                {
                    outbox.state = DeliveryState::Uncertain;
                }
            }
            crate::persist_writer::seed(&state)?;
            Ok(state)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let state = Workbench::default();
            crate::persist_writer::seed(&state)?;
            Ok(state)
        }
        Err(e) => Err(e.to_string()),
    }
}

/// 主线程只做内存序列化 + 入队；落盘由后台合并防抖写入器完成（绝不阻塞 UI 帧）。
pub fn save(state: &Workbench) -> Result<(), String> {
    crate::persist_writer::submit_workbench(state)
}

/// 更新单会话草稿（内存合并后防抖落盘），主线程零磁盘读。
pub fn update_draft(session_id: &str, draft: Draft) -> Result<(), String> {
    crate::persist_writer::submit_draft(session_id, draft)
}

/// 关窗/退出兜底：同步刷出待写快照（唯一允许阻塞主线程的持久化时刻）。
pub fn flush() -> Result<(), String> {
    crate::persist_writer::flush()
}
