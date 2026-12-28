//! 设置页「外部 ACP」内联状态（表单草稿、正在编辑的 agent、正在探测的 agent 与提示）。

use gpui_kit::component::input::InputState;
use gpui_kit::{Entity, Window};
use qaqh_protocol::{AcpAgentView, AcpProbeResultView};

/// 「外部 ACP」表单里的五个文本输入框。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormField {
    Id,
    Name,
    Command,
    Args,
    Env,
}

/// 「外部 ACP」设置页的轻量状态（挂在 `DaemonStore` 上）。
#[derive(Debug, Clone, Default)]
pub struct AcpSettingsState {
    /// 当前正在编辑的 agent id（`None` = 未打开表单）。
    pub editing_id: Option<String>,
    /// 是否正在新增自定义 agent（`editing_id` 同时为 `None` 时生效）。
    pub creating: bool,
    /// 表单草稿：展示名称。
    pub display_name: String,
    /// 表单草稿：Agent ID（新增时可编辑，编辑时只读）。
    pub id: String,
    /// 表单草稿：可执行文件路径或命令名。
    pub command: String,
    /// 表单草稿：启动参数（空白/换行分隔）。
    pub args: String,
    /// 表单草稿：环境变量（每行 `KEY=VALUE`）。
    pub env: String,
    /// 表单草稿：是否启用。
    pub enabled: bool,
    /// 正在等待探测结果返回的 agent id。
    pub probing_id: Option<String>,
    /// 最近一次页面级提示（探测/保存结果）。
    pub notice: Option<String>,
    pub id_input: Option<Entity<InputState>>,
    pub name_input: Option<Entity<InputState>>,
    pub command_input: Option<Entity<InputState>>,
    pub args_input: Option<Entity<InputState>>,
    pub env_input: Option<Entity<InputState>>,
}

impl AcpSettingsState {
    /// 打开「新增自定义 ACP」表单。
    pub fn begin_create(&mut self) {
        self.editing_id = None;
        self.creating = true;
        self.display_name.clear();
        self.id.clear();
        self.command.clear();
        self.args.clear();
        self.env.clear();
        self.enabled = true;
        self.notice = None;
    }

    /// 打开某个已有 agent 的编辑表单。
    pub fn begin_edit(&mut self, agent: &AcpAgentView) {
        self.editing_id = Some(agent.id.clone());
        self.creating = false;
        self.display_name = agent.display_name.clone();
        self.id = agent.id.clone();
        self.command = agent.command.clone();
        self.args = agent.args.join(" ");
        self.env = agent
            .env
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("\n");
        self.enabled = agent.enabled;
        self.notice = None;
    }

    /// 把状态字段同步到输入框（打开/切换编辑对象时调用）。
    pub fn sync_inputs<C: gpui_kit::AppContext>(&self, window: &mut Window, cx: &mut C) {
        if let Some(input) = &self.id_input {
            input.update(cx, |input, cx| input.set_value(&self.id, window, cx));
        }
        if let Some(input) = &self.name_input {
            input.update(cx, |input, cx| {
                input.set_value(&self.display_name, window, cx)
            });
        }
        if let Some(input) = &self.command_input {
            input.update(cx, |input, cx| input.set_value(&self.command, window, cx));
        }
        if let Some(input) = &self.args_input {
            input.update(cx, |input, cx| input.set_value(&self.args, window, cx));
        }
        if let Some(input) = &self.env_input {
            input.update(cx, |input, cx| input.set_value(&self.env, window, cx));
        }
    }

    /// 关闭表单。
    pub fn cancel(&mut self) {
        self.editing_id = None;
        self.creating = false;
    }

    /// 是否正在显示表单。
    pub fn form_open(&self) -> bool {
        self.creating || self.editing_id.is_some()
    }

    /// 按字段取（或懒创建）对应输入框实体。
    pub fn input<C: gpui_kit::AppContext>(
        &mut self,
        field: FormField,
        window: &mut Window,
        cx: &mut C,
    ) -> Entity<InputState> {
        let entity = match field {
            FormField::Id => self.id_input.get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("my-acp"))
            }),
            FormField::Name => self.name_input.get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("My ACP CLI"))
            }),
            FormField::Command => self
                .command_input
                .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("agy"))),
            FormField::Args => self
                .args_input
                .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx).placeholder("acp"))),
            FormField::Env => self.env_input.get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("KEY=VALUE"))
            }),
        };
        entity.clone()
    }

    /// 解析参数列表（按空白/换行拆分）。
    pub fn parsed_args(&self) -> Vec<String> {
        self.args
            .split_whitespace()
            .map(ToString::to_string)
            .collect()
    }

    /// 解析环境变量行；非法行 Fail-Closed 返回错误。
    pub fn parsed_env(&self) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        for (index, line) in self.env.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("环境变量第 {} 行缺少 `=`", index + 1));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(format!("环境变量第 {} 行为空键名", index + 1));
            }
            out.push((key.to_string(), value.trim().to_string()));
        }
        Ok(out)
    }

    /// 构造提交用草稿；表单字段非法时返回错误。
    pub fn draft(&self) -> Result<qaqh_protocol::AcpAgentDraft, String> {
        let id = if self.creating {
            self.id.trim().to_string()
        } else {
            self.editing_id.clone().unwrap_or_default()
        };
        if id.is_empty() {
            return Err("请填写 Agent ID".to_string());
        }
        if self.display_name.trim().is_empty() {
            return Err("请填写展示名称".to_string());
        }
        if self.command.trim().is_empty() {
            return Err("请填写可执行文件路径或命令名".to_string());
        }
        let env = self.parsed_env()?;
        Ok(qaqh_protocol::AcpAgentDraft {
            id,
            display_name: self.display_name.trim().to_string(),
            command: self.command.trim().to_string(),
            args: self.parsed_args(),
            env,
            enabled: self.enabled,
        })
    }

    /// 标记开始探测某 agent。
    pub fn pending_probe(&mut self, agent_id: String) {
        self.probing_id = Some(agent_id);
        self.notice = None;
    }

    /// 应用探测完成结果，返回展示用提示。
    pub fn apply_probe(&mut self, agent_id: &str, result: &Result<AcpProbeResultView, String>) {
        if self.probing_id.as_deref() == Some(agent_id) {
            self.probing_id = None;
        }
        self.notice = Some(match result {
            Ok(probe) => {
                let name = probe.agent_name.as_deref().unwrap_or(agent_id);
                let version = probe
                    .agent_version
                    .as_deref()
                    .map(|v| format!(" v{v}"))
                    .unwrap_or_default();
                format!(
                    "握手成功：{name}{version}（协议 v{}，{}）",
                    probe.protocol_version,
                    if probe.supports_load_session {
                        "支持 session/load"
                    } else {
                        "不支持 session/load"
                    }
                )
            }
            Err(error) => format!("握手失败：{error}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{AcpAgentOrigin, AcpAvailability};

    fn view() -> AcpAgentView {
        AcpAgentView {
            id: "agy".into(),
            display_name: "Antigravity CLI (ACP)".into(),
            command: "agy".into(),
            args: vec!["acp".into()],
            env: vec![("KEY".into(), "VALUE".into())],
            enabled: true,
            origin: AcpAgentOrigin::Preset,
            availability: AcpAvailability::Ready {
                resolved_path: "/usr/bin/agy".into(),
            },
            last_probe: None,
        }
    }

    #[test]
    fn edit_form_round_trips_args_and_env() {
        let mut state = AcpSettingsState::default();
        state.begin_edit(&view());
        assert!(state.form_open());
        assert_eq!(state.parsed_args(), vec!["acp".to_string()]);
        assert_eq!(
            state.parsed_env().expect("env"),
            vec![("KEY".to_string(), "VALUE".to_string())]
        );
        state.args = "acp --verbose\n--no-color".into();
        state.env = "A=1\n# comment\nB=two=3".into();
        assert_eq!(
            state.parsed_args(),
            vec![
                "acp".to_string(),
                "--verbose".to_string(),
                "--no-color".to_string()
            ]
        );
        assert_eq!(
            state.parsed_env().expect("env"),
            vec![("A".into(), "1".into()), ("B".into(), "two=3".into())]
        );
        let draft = state.draft().expect("draft");
        assert_eq!(draft.id, "agy");
        assert_eq!(draft.display_name, "Antigravity CLI (ACP)");
    }

    #[test]
    fn invalid_env_and_empty_fields_fail_closed() {
        let mut state = AcpSettingsState::default();
        state.begin_create();
        assert!(state.draft().is_err());
        state.id = "custom".into();
        state.display_name = "Custom".into();
        state.command = "/usr/bin/custom".into();
        state.env = "NO_EQUALS".into();
        assert!(state.draft().is_err());
        state.env = "".into();
        assert!(state.draft().is_ok());
    }

    #[test]
    fn probe_notice_reports_success_and_failure() {
        let mut state = AcpSettingsState::default();
        state.pending_probe("agy".into());
        assert_eq!(state.probing_id.as_deref(), Some("agy"));
        state.apply_probe(
            "agy",
            &Ok(AcpProbeResultView {
                agent_id: "agy".into(),
                protocol_version: "1".into(),
                agent_name: Some("Antigravity".into()),
                agent_version: Some("1.5.0".into()),
                supports_load_session: true,
                auth_methods: vec!["oauth".into()],
            }),
        );
        assert_eq!(state.probing_id, None);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("协议 v1") && notice.contains("session/load"))
        );
        state.apply_probe("agy", &Err("未找到 agy".into()));
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("握手失败"))
        );
    }

    #[test]
    fn cancel_closes_form() {
        let mut state = AcpSettingsState::default();
        state.begin_edit(&view());
        state.cancel();
        assert!(!state.form_open());
        assert_eq!(state.editing_id, None);
        assert!(!state.creating);
    }
}
