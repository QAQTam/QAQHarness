//! 「工具 → Hooks」前端状态、校验与请求构造。
//!
//! - 可编辑源：`config.toml`（通过 `ConfigSection::Hooks` 读写，保留 `unknown_events` 不丢弃）；
//! - 三来源审计与信任审批：通过 `ConfigRequest::InspectHooks` / `SetProjectHooksTrust` 强类型回执驱动。

use std::collections::{BTreeMap, HashSet};

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::AppContext as _;
use gpui_kit::component::input::InputState;
use gpui_kit::{App, Entity, Window};
use qaqh_config::hooks::event::{GateKind, MatcherPolicy, RESERVED_ENV_KEYS};
use qaqh_config::hooks::{FailurePolicy, HookEventName, HookEventsConfig, HookHandler, MatcherGroup};
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{ConfigRequest, ConfigSection, HooksOverviewView, JsonText};

/// 单条事件的展示元数据（权威来源：`HookEventName::traits` + 引擎接线盘点）。
pub struct EventMeta {
    pub event: HookEventName,
    pub label: &'static str,
    pub summary: &'static str,
    pub wired: bool,
    pub gate: GateKind,
    pub matcher_policy: MatcherPolicy,
}

impl EventMeta {
    pub fn is_gate(&self) -> bool {
        !matches!(self.gate, GateKind::Observe)
    }
}

pub fn event_meta(event: HookEventName) -> EventMeta {
    let traits = event.traits();
    let (label, summary, wired) = match event {
        HookEventName::UserPromptSubmit => (
            "提交提示前",
            "在建回合入库前拦截或追加上下文（自动唤醒仅观察）",
            true,
        ),
        HookEventName::PreToolUse => (
            "工具调用前",
            "可 deny / ask / 改写 toolInput（对象）",
            true,
        ),
        HookEventName::PermissionRequest => (
            "权限询问前",
            "可预答 allow / deny，跳过或收紧人工审批",
            true,
        ),
        HookEventName::PostToolUse => (
            "工具调用后",
            "可替换 toolOutput（first-wins）或追加上下文",
            true,
        ),
        HookEventName::Stop => (
            "回合停止前",
            "block 可续跑一次（stopHookActive 防死循环）",
            true,
        ),
        HookEventName::SessionStart => ("会话启动", "只读观察会话装配完成", true),
        HookEventName::SessionEnd => ("会话结束", "只读观察会话收尾", true),
        HookEventName::PostToolUseFailure => ("工具失败后", "只读观察工具执行失败", true),
        HookEventName::StopFailure => ("异常停止", "只读观察回合因错误停止", true),
        HookEventName::StopCancelled => ("停止取消", "只读观察回合被取消", true),
        HookEventName::Interrupt => ("中断", "只读观察用户/系统中断", true),
        HookEventName::PermissionDenied => ("权限被拒", "只读观察工具调用被拒绝", true),
        HookEventName::SubagentStart => ("子代理启动", "预留枚举，引擎尚未接线触发", false),
        HookEventName::SubagentStop => ("子代理停止", "预留枚举，引擎尚未接线触发", false),
        HookEventName::PreCompact => ("压缩前", "预留枚举，引擎尚未接线触发", false),
        HookEventName::PostCompact => ("压缩后", "预留枚举，引擎尚未接线触发", false),
        HookEventName::Notification => ("通知", "预留枚举，引擎尚未接线触发", false),
    };
    EventMeta {
        event,
        label,
        summary,
        wired,
        gate: traits.gate,
        matcher_policy: traits.matcher,
    }
}

pub const GATE_EVENTS: &[HookEventName] = &[
    HookEventName::UserPromptSubmit,
    HookEventName::PreToolUse,
    HookEventName::PermissionRequest,
    HookEventName::PostToolUse,
    HookEventName::Stop,
];

pub const OBSERVE_WIRED_EVENTS: &[HookEventName] = &[
    HookEventName::SessionStart,
    HookEventName::SessionEnd,
    HookEventName::PostToolUseFailure,
    HookEventName::StopFailure,
    HookEventName::StopCancelled,
    HookEventName::Interrupt,
    HookEventName::PermissionDenied,
];

pub const RESERVED_EVENTS: &[HookEventName] = &[
    HookEventName::SubagentStart,
    HookEventName::SubagentStop,
    HookEventName::PreCompact,
    HookEventName::PostCompact,
    HookEventName::Notification,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftKind {
    Command,
    Http,
}

/// 行内新增/编辑表单草稿。
pub struct HookDraft {
    pub event: HookEventName,
    /// `Some((group_idx, handler_idx))` 表示编辑既有条目；`None` 表示新增。
    pub editing: Option<(usize, usize)>,
    pub matcher: Entity<InputState>,
    pub kind: DraftKind,
    pub target: Entity<InputState>,
    pub timeout: Entity<InputState>,
    pub env_text: Entity<InputState>,
    pub async_run: bool,
    pub block_on_failure: bool,
    pub form_error: Option<String>,
}

/// 「工具 → Hooks」全部前端状态。
pub struct HooksWorkbench {
    /// 原始 JSON 对象（用于保存时无损保留 `unknown_events`）。
    pub config_raw: serde_json::Map<String, serde_json::Value>,
    /// 解析后的 `config.toml` Hooks 结构。
    pub config: HookEventsConfig,
    /// 三来源只读总览 + 告警 + 项目信任状态。
    pub overview: Option<HooksOverviewView>,
    /// 当前选中检查项目级 Hooks 的工作区根路径。
    pub selected_workspace: Option<String>,
    /// 请求在途标记。
    pub loading: bool,
    pub saving: bool,
    /// 最近一次失败（Fail-Closed，原样展示）。
    pub error: Option<String>,
    /// 最近一次成功提示。
    pub notice: Option<String>,
    /// 展开的事件卡。
    pub expanded_events: HashSet<HookEventName>,
    /// 预留（未接线）事件区是否展开。
    pub show_reserved: bool,
    /// 进行中的行内新增/编辑表单。
    pub draft: Option<HookDraft>,
    /// 待二次确认删除的位置 `(event, group_idx, handler_idx)`。
    pub pending_delete: Option<(HookEventName, usize, usize)>,
}

impl Default for HooksWorkbench {
    fn default() -> Self {
        let mut expanded_events = HashSet::new();
        for event in GATE_EVENTS {
            expanded_events.insert(*event);
        }
        Self {
            config_raw: serde_json::Map::new(),
            config: HookEventsConfig::default(),
            overview: None,
            selected_workspace: None,
            loading: false,
            saving: false,
            error: None,
            notice: None,
            expanded_events,
            show_reserved: false,
            draft: None,
            pending_delete: None,
        }
    }
}

impl HooksWorkbench {
    /// 拉取 `config.toml` Hooks 与三来源发现总览。
    pub fn refresh(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        workspace_root: Option<String>,
    ) {
        self.loading = true;
        self.error = None;
        if workspace_root.is_some() {
            self.selected_workspace = workspace_root.clone();
        }
        let ws = workspace_root.or_else(|| self.selected_workspace.clone());
        let _ = tx.unbounded_send(BridgeRequest::Config(ConfigRequest::Get {
            section: ConfigSection::Hooks,
        }));
        let _ = tx.unbounded_send(BridgeRequest::Config(ConfigRequest::InspectHooks {
            workspace_root: ws,
        }));
    }

    /// 接收 `ConfigResponse::Value { section: Hooks, value }`。
    pub fn apply_config_json(&mut self, raw: &str) {
        match parse_hooks_section(raw) {
            Ok((map, parsed)) => {
                self.config_raw = map;
                for event in HookEventName::ALL {
                    if !parsed.groups_for(*event).is_empty() {
                        self.expanded_events.insert(*event);
                    }
                }
                self.config = parsed;
                self.loading = false;
                self.saving = false;
            }
            Err(error) => {
                self.loading = false;
                self.saving = false;
                self.error = Some(format!("Hooks 配置解析失败：{error}"));
            }
        }
    }

    /// 接收 `ConfigResponse::HooksOverview(overview)`。
    pub fn apply_overview(&mut self, overview: HooksOverviewView) {
        self.overview = Some(overview);
        self.loading = false;
    }

    /// 开始新增表单。
    pub fn open_add(&mut self, event: HookEventName, window: &mut Window, cx: &mut App) {
        self.expanded_events.insert(event);
        self.pending_delete = None;
        self.error = None;
        self.notice = None;
        self.draft = Some(build_draft(event, None, None, None, window, cx));
    }

    /// 开始编辑表单。
    pub fn open_edit(
        &mut self,
        event: HookEventName,
        group_idx: usize,
        handler_idx: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(group) = self.config.groups_for(event).get(group_idx) else {
            return;
        };
        let Some(handler) = group.hooks.get(handler_idx) else {
            return;
        };
        self.expanded_events.insert(event);
        self.pending_delete = None;
        self.error = None;
        self.notice = None;
        self.draft = Some(build_draft(
            event,
            Some((group_idx, handler_idx)),
            group.matcher.as_deref(),
            Some(handler),
            window,
            cx,
        ));
    }

    /// 校验并提交当前草稿到 `ConfigSection::Hooks`。
    pub fn save_draft(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        cx: &App,
    ) -> bool {
        let Some(draft) = self.draft.as_mut() else {
            return false;
        };
        let matcher_raw = draft.matcher.read(cx).value().trim().to_string();
        let target_raw = draft.target.read(cx).value().trim().to_string();
        let timeout_raw = draft.timeout.read(cx).value().trim().to_string();
        let env_raw = draft.env_text.read(cx).value().trim().to_string();

        let meta = event_meta(draft.event);
        let matcher = if meta.matcher_policy == MatcherPolicy::Tested && !matcher_raw.is_empty() {
            Some(matcher_raw)
        } else {
            None
        };

        let timeout = if timeout_raw.is_empty() {
            None
        } else {
            match timeout_raw.parse::<u64>() {
                Ok(secs) if secs > 0 => Some(secs),
                _ => {
                    draft.form_error = Some("超时必须是大于 0 的整数秒".to_string());
                    return false;
                }
            }
        };

        let env = match parse_env_pairs(&env_raw) {
            Ok(map) => map,
            Err(error) => {
                draft.form_error = Some(error);
                return false;
            }
        };

        let (kind_str, command, url) = match draft.kind {
            DraftKind::Command => ("command".to_string(), Some(target_raw), None),
            DraftKind::Http => ("http".to_string(), None, Some(target_raw)),
        };

        let handler = HookHandler {
            kind: kind_str,
            command,
            url,
            timeout,
            async_run: draft.async_run,
            env,
            on_failure: if draft.block_on_failure {
                FailurePolicy::Block
            } else {
                FailurePolicy::Continue
            },
        };

        if let Err(error) = handler.validate() {
            draft.form_error = Some(error);
            return false;
        }

        let event = draft.event;
        let editing = draft.editing;
        let mut next = self.config.clone();
        let groups = next.groups_for_mut(event);

        match editing {
            Some((group_idx, handler_idx)) => {
                if let Some(group) = groups.get_mut(group_idx) {
                    if group.hooks.len() == 1 {
                        group.matcher = matcher;
                        group.hooks[0] = handler;
                    } else if handler_idx < group.hooks.len() {
                        if group.matcher == matcher {
                            group.hooks[handler_idx] = handler;
                        } else {
                            group.hooks.remove(handler_idx);
                            groups.push(MatcherGroup {
                                matcher,
                                hooks: vec![handler],
                            });
                        }
                    }
                }
            }
            None => groups.push(MatcherGroup {
                matcher,
                hooks: vec![handler],
            }),
        }

        self.send_config(tx, next, "已保存（对新建会话生效）")
    }

    /// 二次点击确认删除单条 handler（清理空 group）。
    pub fn delete_handler(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        event: HookEventName,
        group_idx: usize,
        handler_idx: usize,
    ) {
        if self.pending_delete != Some((event, group_idx, handler_idx)) {
            self.pending_delete = Some((event, group_idx, handler_idx));
            return;
        }
        self.pending_delete = None;
        let mut next = self.config.clone();
        let groups = next.groups_for_mut(event);
        if let Some(group) = groups.get_mut(group_idx) {
            if handler_idx < group.hooks.len() {
                group.hooks.remove(handler_idx);
            }
            if group.hooks.is_empty() {
                groups.remove(group_idx);
            }
        }
        self.send_config(tx, next, "已删除（对新建会话生效）");
    }

    /// 批准或撤销当前工作区项目级 Hooks 信任。
    pub fn set_project_trust(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        workspace_root: String,
        trusted: bool,
        expected_digest: String,
    ) {
        self.saving = true;
        self.error = None;
        self.notice = Some(if trusted {
            "正在写入项目 Hooks 信任…".to_string()
        } else {
            "正在撤销项目 Hooks 信任…".to_string()
        });
        let _ = tx.unbounded_send(BridgeRequest::Config(ConfigRequest::SetProjectHooksTrust {
            workspace_root,
            trusted,
            expected_digest,
        }));
    }

    fn send_config(
        &mut self,
        tx: &UnboundedSender<BridgeRequest>,
        next: HookEventsConfig,
        notice: &str,
    ) -> bool {
        let value = match merge_config_json(&self.config_raw, &next) {
            Ok(text) => text,
            Err(error) => {
                self.error = Some(format!("序列化 Hooks 配置失败：{error}"));
                return false;
            }
        };
        self.saving = true;
        self.error = None;
        self.notice = Some(notice.to_string());
        self.draft = None;
        let _ = tx.unbounded_send(BridgeRequest::Config(ConfigRequest::Set {
            section: ConfigSection::Hooks,
            value: JsonText::new(value),
        }));
        true
    }
}

fn build_draft(
    event: HookEventName,
    editing: Option<(usize, usize)>,
    matcher: Option<&str>,
    handler: Option<&HookHandler>,
    window: &mut Window,
    cx: &mut App,
) -> HookDraft {
    let kind = match handler.map(|h| h.kind.as_str()) {
        Some("http") => DraftKind::Http,
        _ => DraftKind::Command,
    };
    let target_val = match (kind, handler) {
        (DraftKind::Command, Some(h)) => h.command.clone().unwrap_or_default(),
        (DraftKind::Http, Some(h)) => h.url.clone().unwrap_or_default(),
        _ => String::new(),
    };
    let timeout_val = handler
        .and_then(|h| h.timeout)
        .map(|v| v.to_string())
        .unwrap_or_default();
    let env_val = handler
        .map(|h| {
            h.env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();

    let matcher_entity = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("工具/通知正则，留空=全部");
        if let Some(m) = matcher {
            s.set_value(m, window, cx);
        }
        s
    });
    let target_entity = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder(match kind {
            DraftKind::Command => "如 python3 guard.py",
            DraftKind::Http => "如 http://127.0.0.1:8787/hook",
        });
        if !target_val.is_empty() {
            s.set_value(&target_val, window, cx);
        }
        s
    });
    let timeout_entity = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("默认（门 60s / 观察 10s）");
        if !timeout_val.is_empty() {
            s.set_value(&timeout_val, window, cx);
        }
        s
    });
    let env_entity = cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder("可选：KEY=VAL; KEY2=VAL2");
        if !env_val.is_empty() {
            s.set_value(&env_val, window, cx);
        }
        s
    });

    HookDraft {
        event,
        editing,
        matcher: matcher_entity,
        kind,
        target: target_entity,
        timeout: timeout_entity,
        env_text: env_entity,
        async_run: handler.is_some_and(|h| h.async_run),
        block_on_failure: handler.is_some_and(|h| h.on_failure == FailurePolicy::Block),
        form_error: None,
    }
}

pub fn parse_hooks_section(
    raw: &str,
) -> Result<(serde_json::Map<String, serde_json::Value>, HookEventsConfig), String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| error.to_string())?;
    let map = value
        .as_object()
        .cloned()
        .ok_or_else(|| "hooks section must be a JSON object".to_string())?;
    let parsed: HookEventsConfig =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    Ok((map, parsed))
}

pub fn merge_config_json(
    base_raw: &serde_json::Map<String, serde_json::Value>,
    config: &HookEventsConfig,
) -> Result<String, String> {
    let serialized = serde_json::to_value(config).map_err(|error| error.to_string())?;
    let Some(serialized_map) = serialized.as_object() else {
        return Err("serialized hooks must be an object".to_string());
    };
    let mut merged = base_raw.clone();
    for event in HookEventName::ALL {
        let key = event.key();
        if config.groups_for(*event).is_empty() {
            merged.remove(key);
        } else if let Some(val) = serialized_map.get(key) {
            merged.insert(key.to_string(), val.clone());
        }
    }
    serde_json::to_string(&merged).map_err(|error| error.to_string())
}

pub fn parse_env_pairs(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(out);
    }
    for part in trimmed.split(';') {
        let item = part.trim();
        if item.is_empty() {
            continue;
        }
        let Some((key, value)) = item.split_once('=') else {
            return Err(format!("环境变量格式错误：`{item}`（应为 KEY=VALUE）"));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("环境变量键名为空：`{item}`"));
        }
        if RESERVED_ENV_KEYS.contains(&key) {
            return Err(format!("禁止覆盖保留环境变量：`{key}`"));
        }
        out.insert(key.to_string(), value.trim().to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_config_json_preserves_unknown_events() {
        let raw = r#"{"FutureEvent":[{"hooks":[{"type":"command","command":"x"}]}],"PreToolUse":[]}"#;
        let (map, mut cfg) = parse_hooks_section(raw).unwrap();
        cfg.stop.push(MatcherGroup {
            matcher: None,
            hooks: vec![HookHandler {
                kind: "command".into(),
                command: Some("notify.sh".into()),
                url: None,
                timeout: Some(5),
                async_run: false,
                env: BTreeMap::new(),
                on_failure: FailurePolicy::Continue,
            }],
        });
        let merged = merge_config_json(&map, &cfg).unwrap();
        let value: serde_json::Value = serde_json::from_str(&merged).unwrap();
        assert!(value.get("FutureEvent").is_some());
        assert!(value.get("PreToolUse").is_none());
        assert_eq!(value["Stop"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn parse_env_pairs_rejects_reserved_and_malformed() {
        let ok = parse_env_pairs("FOO=bar; BAZ=1=2; ").unwrap();
        assert_eq!(ok.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(ok.get("BAZ").map(String::as_str), Some("1=2"));
        assert!(parse_env_pairs("NO_EQUALS").is_err());
        assert!(parse_env_pairs("QQH_SESSION_ID=spoof").is_err());
        assert!(parse_env_pairs("CLAUDE_PROJECT_DIR=/tmp").is_err());
    }
}
