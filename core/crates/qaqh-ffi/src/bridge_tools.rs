use std::sync::Arc;
use std::time::Duration;

use qaqh_tool_core::permission::ToolCategory;
use qaqh_tool_core::tool_api::{Concurrency, OutputBudget, ToolCapabilities, ToolName};
use qaqh_tool_core::v2::artifact::{ContentRef2, ToolArtifact};
use qaqh_tool_core::v2::{
    AsyncTool, BoxToolFuture, ErasedAsyncTool, ErrorDetail, ErrorStage, ResourceScope, ToolDomain,
    ToolErrorCode, ToolFailure, ToolSpec, spawn_blocking_tool,
};
use qaqh_tool_core::{ToolCallContext, ToolRisk};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// UniFFI 回调桥：由 Android Kotlin 侧实现，承接模型主动发起的本机原生工具调用。
#[uniffi::export(callback_interface)]
pub trait MobileToolBridge: Send + Sync + 'static {
    fn invoke_tool(&self, tool_name: String, args_json: String) -> String;
}

const MOBILE_TOOL_CAPS: ToolCapabilities = ToolCapabilities {
    concurrency: Concurrency::Serial,
    streaming: false,
    cancel_grace: Duration::from_secs(1),
    idempotent: false,
    workspace_bound: false,
    interactive: false,
    image_output: false,
};

fn make_spec(name: &'static str, description: &'static str) -> ToolSpec {
    ToolSpec {
        name: ToolName::new(name).expect("static android tool name must be valid"),
        domain: ToolDomain::Mcp,
        description: description.to_owned(),
        category: ToolCategory::Read,
        risk: ToolRisk::ReadOnly,
        capabilities: MOBILE_TOOL_CAPS,
        output_budget: OutputBudget::default(),
        default_timeout: Duration::from_secs(20),
    }
}

fn run_bridge<A: Serialize + Send + 'static>(
    bridge: Arc<dyn MobileToolBridge>,
    tool_name: &'static str,
    args: A,
) -> BoxToolFuture {
    spawn_blocking_tool(move || {
        let args_json = serde_json::to_string(&args).map_err(|e| {
            ToolFailure::new(
                ErrorStage::ArgsDecode,
                ToolErrorCode::io_fault(),
                ErrorDetail::IoFault {
                    reason: format!("serialize args: {e}"),
                },
            )
        })?;
        let raw = bridge.invoke_tool(tool_name.to_owned(), args_json);
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && val.get("kind").and_then(|v| v.as_str()) == Some("image_base64")
            && let (Some(mime), Some(data)) = (
                val.get("mime").and_then(|v| v.as_str()),
                val.get("data").and_then(|v| v.as_str()),
            )
        {
            let source = val
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or(tool_name)
                .to_owned();
            return Ok(ToolArtifact::ImageArtifact {
                source,
                mime: mime.to_owned(),
                image: ContentRef2::Inline {
                    text: data.to_owned(),
                },
            });
        }
        let preview = raw.chars().take(200).collect();
        Ok(ToolArtifact::External {
            server: "android".to_owned(),
            tool: tool_name.to_owned(),
            payload: ContentRef2::Inline { text: raw },
            preview,
            images: Vec::new(),
        })
    })
}

macro_rules! define_android_tool {
    ($struct_name:ident, $tool_name:literal, $desc:literal, $args_ty:ty) => {
        struct $struct_name {
            bridge: Arc<dyn MobileToolBridge>,
        }

        impl AsyncTool for $struct_name {
            type Args = $args_ty;

            fn spec(&self) -> ToolSpec {
                make_spec($tool_name, $desc)
            }

            fn resources(&self, _args: &Self::Args) -> ResourceScope {
                ResourceScope::None
            }

            fn run(&self, _ctx: Arc<ToolCallContext>, args: Self::Args) -> BoxToolFuture {
                run_bridge(Arc::clone(&self.bridge), $tool_name, args)
            }
        }
    };
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
struct EmptyArgs {}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct OpenAppArgs {
    /// 应用中文名、英文名或包名（如“微信”“支付宝”“高德地图”“国家医保”）。
    name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct FindContactArgs {
    /// 联系人姓名、称呼或手机号片段（如“儿子”“张医生”“5678”）；留空返回常用星标联系人。
    #[serde(default)]
    query: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct DialArgs {
    /// 要拨打的电话号码（拉起系统拨号盘并预填号码，由用户亲自点拨打）。
    phone_number: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct SetAlarmArgs {
    /// 小时（0-23）。
    hour: u32,
    /// 分钟（0-59）。
    minute: u32,
    /// 闹钟提醒标签（如“吃药提醒”）。
    #[serde(default)]
    label: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct SetTimerArgs {
    /// 倒计时总秒数（例如 15 分钟传 900）。
    seconds: u32,
    /// 倒计时标签（如“炖汤提醒”）。
    #[serde(default)]
    label: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct OpenMapsArgs {
    /// 目的地名称或地址（如“协和医院”）。
    destination: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct FlashlightArgs {
    /// true 打开手电筒，false 关闭手电筒。
    on: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct OpenSettingsArgs {
    /// 设置页面：main（主设置）、wifi、bluetooth、display（字体与显示）、sound（声音）、accessibility（无障碍）。
    #[serde(default = "default_settings_section")]
    section: String,
}

fn default_settings_section() -> String {
    "main".to_owned()
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct PrintTextArgs {
    /// 打印文档标题（如“吃药注意事项”）。
    title: String,
    /// 要打印的正文内容，将自动排成大字清晰的 A4 版面并拉起系统打印预览。
    content: String,
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
struct ListRecentFilesArgs {
    /// 文件名关键词过滤（如“体检”“合同”“发票”）；留空返回最新文件列表。
    #[serde(default)]
    query: String,
    /// 文件类型：all（全部）、document（PDF/Word/文本）、photo（相册照片）。
    #[serde(default = "default_file_kind")]
    kind: String,
    /// 最多返回条数（默认 12）。
    #[serde(default = "default_file_limit")]
    limit: u32,
}

fn default_file_kind() -> String {
    "all".to_owned()
}

fn default_file_limit() -> u32 {
    12
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct FileIdArgs {
    /// 由 android_list_recent_files 返回的 file_id（例如 "f_1"）。
    file_id: String,
}

define_android_tool!(
    AndroidListAppsTool,
    "android_list_apps",
    "列出当前手机上已安装的可启动应用（返回应用名称与包名）。",
    EmptyArgs
);
define_android_tool!(
    AndroidOpenAppTool,
    "android_open_app",
    "在手机上直接打开指定应用（支持中文名如微信、支付宝、高德地图、医保等）。",
    OpenAppArgs
);
define_android_tool!(
    AndroidFindContactTool,
    "android_find_contact",
    "在本机通讯录中按姓名、称呼或号码片段查找联系人电话。",
    FindContactArgs
);
define_android_tool!(
    AndroidDialTool,
    "android_dial",
    "拉起手机拨号盘并自动填好电话号码，方便用户点一下即可拨出。",
    DialArgs
);
define_android_tool!(
    AndroidSetAlarmTool,
    "android_set_alarm",
    "在手机时钟里设置闹钟提醒。",
    SetAlarmArgs
);
define_android_tool!(
    AndroidSetTimerTool,
    "android_set_timer",
    "在手机时钟里设置倒计时提醒。",
    SetTimerArgs
);
define_android_tool!(
    AndroidOpenMapsTool,
    "android_open_maps",
    "打开手机地图并搜索/导航到指定目的地。",
    OpenMapsArgs
);
define_android_tool!(
    AndroidToggleFlashlightTool,
    "android_toggle_flashlight",
    "一键打开或关闭手机手电筒。",
    FlashlightArgs
);
define_android_tool!(
    AndroidOpenSettingsTool,
    "android_open_settings",
    "打开手机系统设置对应页面（Wi-Fi、字体与显示、声音、蓝牙、无障碍等）。",
    OpenSettingsArgs
);
define_android_tool!(
    AndroidPrintTextTool,
    "android_print_text",
    "将整理好的文字排成大字 A4 文档并拉起家用打印机打印预览，方便长辈一键出纸。",
    PrintTextArgs
);
define_android_tool!(
    AndroidListRecentFilesTool,
    "android_list_recent_files",
    "主动列出手机已授权文档目录与相册中最近的 PDF、Word、文本与照片，返回 file_id、文件名与修改时间。",
    ListRecentFilesArgs
);
define_android_tool!(
    AndroidReadFileTool,
    "android_read_file",
    "按 file_id 主动读取手机里的 Word/文本内容，或将照片/PDF 首页直接渲染为图像交给模型查看。",
    FileIdArgs
);
define_android_tool!(
    AndroidPrintFileTool,
    "android_print_file",
    "按 file_id 直接将手机里的 PDF、Word、文本或照片拉起家用打印机打印预览，长辈点一下即可出纸。",
    FileIdArgs
);

pub(crate) fn build_android_bridge_tools(bridge: Arc<dyn MobileToolBridge>) -> Vec<ErasedAsyncTool> {
    vec![
        ErasedAsyncTool::erase(AndroidListAppsTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidOpenAppTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidFindContactTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidDialTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidSetAlarmTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidSetTimerTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidOpenMapsTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidToggleFlashlightTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidOpenSettingsTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidPrintTextTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidListRecentFilesTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidReadFileTool { bridge: Arc::clone(&bridge) }),
        ErasedAsyncTool::erase(AndroidPrintFileTool { bridge }),
    ]
}
