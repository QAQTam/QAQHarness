//! MCP 服务新增/编辑表单:草稿实体、逐行解析与 `McpServerUpsert` 构造。
//!
//! 密钥一律走 `McpSecretInput`:新填的敏感值送 `SecretPlaintext`(后端转存 `SecretStore`),
//! 原样回填的 `${secret:...}` 占位符送 `KeepSecretRef`(不打断既有引用),明文走 `Plain`。

use gpui_kit::component::Sizable;
use gpui_kit::component::alert::AlertVariant;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Div, Entity, FontWeight, SharedString, Window, div, px};
use qaqh_config_schema::profile::{ConfigDto, McpServerDto};
use qaqh_gpui_kit::kit::{BtnKind, alert_banner, button, card, pill};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    McpRequest, McpSecretEntry, McpSecretInput, McpServerUpsert, McpTransportView,
};

use crate::daemon::DaemonStore;

/// 进行中的服务表单。
pub struct McpDraft {
    /// `Some(原名)` = 编辑既有服务;原名与表单名不同即重命名。
    pub editing: Option<String>,
    pub transport_http: bool,
    pub enabled: bool,
    pub secret_env: bool,
    pub secret_headers: bool,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub cwd: Entity<InputState>,
    pub url: Entity<InputState>,
    pub env: Entity<TextareaState>,
    pub headers: Entity<TextareaState>,
    pub tools: Entity<InputState>,
    pub timeout: Entity<InputState>,
    pub concurrency: Entity<InputState>,
}

fn input(
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    seed: &str,
    placeholder: &'static str,
) -> Entity<InputState> {
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    let seed = seed.to_owned();
    state.update(cx, |state, cx| state.set_value(seed.as_str(), window, cx));
    state
}

fn textarea(
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    seed: &str,
    placeholder: &'static str,
) -> Entity<TextareaState> {
    let state = cx.new(|cx| TextareaState::new(window, cx).placeholder(placeholder));
    let seed = seed.to_owned();
    state.update(cx, |state, cx| state.set_value(seed.as_str(), window, cx));
    state
}

fn entries_text<T: AsRef<str>>(map: &std::collections::BTreeMap<String, T>, sep: char) -> String {
    map.iter()
        .map(|(key, value)| format!("{key}{sep}{}", value.as_ref()))
        .collect::<Vec<_>>()
        .join("\n")
}

impl McpDraft {
    /// 空白草稿(新增)。
    pub fn create(window: &mut Window, cx: &mut Context<DaemonStore>) -> Self {
        Self {
            editing: None,
            transport_http: false,
            enabled: true,
            secret_env: true,
            secret_headers: true,
            name: input(window, cx, "", "服务名(如 docs)"),
            command: input(window, cx, "", "可执行文件(如 node)"),
            args: input(window, cx, "", "参数,空格分隔"),
            cwd: input(window, cx, "", "工作目录(留空继承 daemon)"),
            url: input(window, cx, "", "https://… 或 unix://…"),
            env: textarea(
                window,
                cx,
                "",
                "每行 KEY=VALUE(勾选加密则值转存 SecretStore)",
            ),
            headers: textarea(window, cx, "", "每行 Header: value"),
            tools: input(window, cx, "", "工具白名单,逗号分隔(留空 = 放行全部)"),
            timeout: input(window, cx, "300", "秒(1-3600)"),
            concurrency: input(window, cx, "4", "并发(1-16)"),
        }
    }

    /// 由 `config.load` 的 DTO 回填既有服务。
    pub fn edit(server: &McpServerDto, window: &mut Window, cx: &mut Context<DaemonStore>) -> Self {
        Self {
            editing: Some(server.name.clone()),
            transport_http: server.transport != "stdio",
            enabled: server.enabled,
            secret_env: true,
            secret_headers: true,
            name: input(window, cx, &server.name, "服务名"),
            command: input(window, cx, &server.command, "可执行文件"),
            args: input(window, cx, &server.args.join(" "), "参数,空格分隔"),
            cwd: input(window, cx, &server.cwd, "工作目录"),
            url: input(window, cx, &server.url, "https://…"),
            env: textarea(
                window,
                cx,
                &entries_text(&server.env, '='),
                "每行 KEY=VALUE",
            ),
            headers: textarea(
                window,
                cx,
                &entries_text(&server.headers, ':'),
                "每行 Header: value",
            ),
            tools: input(
                window,
                cx,
                &server
                    .tools
                    .as_ref()
                    .map(|list| list.join(","))
                    .unwrap_or_default(),
                "工具白名单,逗号分隔",
            ),
            timeout: input(window, cx, &server.default_timeout_secs.to_string(), "秒"),
            concurrency: input(window, cx, &server.max_concurrent_calls.to_string(), "并发"),
        }
    }

    /// 构造契约载体(解析失败即拒绝,不做默认值兜底)。
    pub fn to_upsert(&self, cx: &App) -> Result<McpServerUpsert, String> {
        let name = match &self.editing {
            Some(original) => original.clone(),
            None => self.name.read(cx).value().trim().to_string(),
        };
        let transport = if self.transport_http {
            McpTransportView::Http
        } else {
            McpTransportView::Stdio
        };
        let args = self
            .args
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let env = parse_entries(self.env.read(cx).value().as_ref(), '=', self.secret_env)?;
        let headers = parse_entries(
            self.headers.read(cx).value().as_ref(),
            ':',
            self.secret_headers,
        )?;
        let tools_raw = self.tools.read(cx).value().trim().to_string();
        let tools = if tools_raw.is_empty() {
            None
        } else {
            Some(
                tools_raw
                    .split(',')
                    .map(|item| item.trim().to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        Ok(McpServerUpsert {
            name,
            transport,
            command: self.command.read(cx).value().trim().to_string(),
            args,
            cwd: self.cwd.read(cx).value().trim().to_string(),
            env,
            url: self.url.read(cx).value().trim().to_string(),
            headers,
            tools,
            default_timeout_secs: parse_number(&self.timeout, cx, "超时")?,
            max_concurrent_calls: parse_number(&self.concurrency, cx, "并发")?,
            enabled: self.enabled,
        })
    }
}

fn parse_number<T: std::str::FromStr>(
    field: &Entity<InputState>,
    cx: &App,
    label: &str,
) -> Result<T, String> {
    field
        .read(cx)
        .value()
        .trim()
        .parse()
        .map_err(|_| format!("{label}必须是整数"))
}

fn parse_entries(text: &str, sep: char, secret: bool) -> Result<Vec<McpSecretEntry>, String> {
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once(sep)
            .ok_or_else(|| format!("第 {} 行缺少分隔符 {sep:?}:{line}", index + 1))?;
        let key = key.trim();
        if key.is_empty() {
            return Err(format!("第 {} 行的键名为空", index + 1));
        }
        let value = value.trim();
        let value = if value.starts_with("${secret:") {
            McpSecretInput::KeepSecretRef(value.to_owned())
        } else if secret && !value.is_empty() {
            McpSecretInput::SecretPlaintext(value.to_owned())
        } else {
            McpSecretInput::Plain(value.to_owned())
        };
        out.push(McpSecretEntry {
            key: key.to_owned(),
            value,
        });
    }
    Ok(out)
}

/// 打开新增表单。
pub fn open_create(daemon: &mut DaemonStore, window: &mut Window, cx: &mut Context<DaemonStore>) {
    daemon.mcp.form = Some(McpDraft::create(window, cx));
    daemon.last_operation = None;
}

/// 打开编辑表单(找不到配置即拒绝,不凭空造条目)。
pub fn open_edit(
    daemon: &mut DaemonStore,
    config: Option<&ConfigDto>,
    name: &str,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
) -> Result<(), String> {
    let config = config.ok_or_else(|| "尚未读取 config.load,无法回填条目".to_owned())?;
    let server = config
        .mcp
        .servers
        .iter()
        .find(|server| server.name == name)
        .ok_or_else(|| format!("配置里没有服务 {name:?}"))?;
    daemon.mcp.form = Some(McpDraft::edit(server, window, cx));
    daemon.last_operation = None;
    Ok(())
}

/// 提交表单。
pub fn submit(daemon: &mut DaemonStore, cx: &mut Context<DaemonStore>) -> Result<(), String> {
    let server = match daemon.mcp.form.as_ref() {
        Some(draft) => draft.to_upsert(cx)?,
        None => return Err("没有进行中的表单".to_owned()),
    };
    server.validate()?;
    daemon
        .requests
        .unbounded_send(BridgeRequest::Mcp(McpRequest::UpsertServer {
            server: server.clone(),
        }))
        .map_err(|_| "连接已断开".to_owned())?;
    daemon.mcp.form = None;
    Ok(())
}

fn field(t: &Palette, label: &'static str, control: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_xs().text_color(t.dim).child(label))
        .child(control)
}

fn transport_toggle(http: bool, t: &Palette, cx: &mut Context<DaemonStore>) -> AnyElement {
    let stdio = button(
        cx,
        if http {
            BtnKind::Soft
        } else {
            BtnKind::Primary
        },
        "mcp-form-transport-stdio",
        "stdio",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            if let Some(draft) = daemon.mcp.form.as_mut() {
                draft.transport_http = false;
            }
            cx.notify();
        }),
    );
    let http_btn = button(
        cx,
        if http {
            BtnKind::Primary
        } else {
            BtnKind::Soft
        },
        "mcp-form-transport-http",
        "http",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            if let Some(draft) = daemon.mcp.form.as_mut() {
                draft.transport_http = true;
            }
            cx.notify();
        }),
    );
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(stdio)
        .child(http_btn)
        .into_any_element()
}

/// 渲染表单卡。
pub fn render(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Option<AnyElement> {
    let draft = daemon.mcp.form.as_ref()?;
    let title = match &draft.editing {
        Some(name) => format!("编辑 MCP 服务 · {name}"),
        None => "新增 MCP 服务".to_owned(),
    };

    let mut body = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(SharedString::from(title)),
                )
                .child(pill(
                    if draft.transport_http {
                        "http"
                    } else {
                        "stdio"
                    },
                    t.dim,
                    t,
                )),
        )
        .child(match &draft.editing {
            Some(name) => field(
                t,
                "服务名(编辑时不可改名)",
                div()
                    .text_sm()
                    .text_color(t.dim)
                    .child(SharedString::from(name.clone()))
                    .into_any_element(),
            ),
            None => field(
                t,
                "服务名",
                Input::new(&draft.name).small().into_any_element(),
            ),
        })
        .child(field(
            t,
            "传输",
            transport_toggle(draft.transport_http, t, cx),
        ));

    if draft.transport_http {
        body = body.child(field(
            t,
            "endpoint",
            Input::new(&draft.url).small().into_any_element(),
        ));
    } else {
        body = body
            .child(field(
                t,
                "命令",
                Input::new(&draft.command).small().into_any_element(),
            ))
            .child(field(
                t,
                "参数",
                Input::new(&draft.args).small().into_any_element(),
            ))
            .child(field(
                t,
                "工作目录",
                Input::new(&draft.cwd).small().into_any_element(),
            ));
    }

    body = body
        .child(field(
            t,
            "环境变量(每行 KEY=VALUE)",
            Textarea::new(&draft.env).into_any_element(),
        ))
        .child(field(
            t,
            "请求头(每行 Header: value)",
            Textarea::new(&draft.headers).into_any_element(),
        ))
        .child(field(
            t,
            "工具白名单(逗号分隔,留空 = 放行全部)",
            Input::new(&draft.tools).small().into_any_element(),
        ))
        .child(
            div()
                .flex()
                .gap_2()
                .child(div().w(px(160.)).child(field(
                    t,
                    "超时(秒)",
                    Input::new(&draft.timeout).small().into_any_element(),
                )))
                .child(div().w(px(160.)).child(field(
                    t,
                    "并发上限",
                    Input::new(&draft.concurrency).small().into_any_element(),
                ))),
        );

    if let Some(error) = &daemon.last_operation {
        body = body.child(
            alert_banner("mcp-form-error", AlertVariant::Error, None, error.clone())
                .text_xs()
                .on_close(cx.listener(|daemon, _, _, cx| {
                    daemon.last_operation = None;
                    cx.notify();
                })),
        );
    }

    let save = button(
        cx,
        BtnKind::Primary,
        "mcp-form-save",
        "保存",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            let outcome = submit(daemon, cx);
            crate::settings_ui::report(daemon, outcome);
            cx.notify();
        }),
    );
    let cancel = button(
        cx,
        BtnKind::Soft,
        "mcp-form-cancel",
        "取消",
        t,
        cx.listener(|daemon: &mut DaemonStore, _, _, cx| {
            daemon.mcp.form = None;
            daemon.last_operation = None;
            cx.notify();
        }),
    );

    body = body.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(save)
            .child(cancel),
    );

    Some(
        card(t)
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(body)
            .into_any_element(),
    )
}
