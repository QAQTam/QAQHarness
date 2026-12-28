//! 设置页「全局策略 → 沙箱环境自检」状态与卡片渲染。
//!
//! - 复用 `qaqh-core` 既有的 `qaqh_sandbox::preflight` 内核探针；
//! - 进入全局策略页发送非强制的 `ConfigRequest::StartSandboxPreflight`：
//!   空闲时启动首轮自检，运行中或已有终态时复用当前快照；
//! - 运行中每 250ms 轮询一次直至终态（带上限防止无限轮询）；终态后只要页面仍打开，
//!   每 2s 轻量查询一次，运行期证明失效后的 `Failed` 也会反映到界面，离开页面即停止续约。

use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, Div, FontWeight, SharedString, div, px, relative};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CHIP, RADIUS_CONTROL, button, card, pill, soft};
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    ConfigRequest, SandboxBackendView, SandboxPreflightReportView, SandboxPreflightStateView,
    SandboxPreflightStepStatusView, SandboxPreflightStepView,
};

use crate::daemon::DaemonStore;

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_POLLS: u32 = 80;
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct SandboxPreflightState {
    pub report: Option<SandboxPreflightReportView>,
    pub loading: bool,
    pub error: Option<String>,
    pub last_copied_step: Option<String>,
    poll_epoch: u64,
    poll_count: u32,
    refresh_ticket: u64,
}

impl SandboxPreflightState {
    fn request_start(&mut self, tx: &UnboundedSender<BridgeRequest>, force: bool) {
        self.loading = true;
        self.error = None;
        self.poll_count = 0;
        self.poll_epoch = self.poll_epoch.wrapping_add(1);
        if tx
            .unbounded_send(BridgeRequest::Config(
                ConfigRequest::StartSandboxPreflight { force },
            ))
            .is_err()
        {
            self.loading = false;
            self.error = Some("连接已断开，无法启动沙箱自检".into());
        }
    }

    /// 进入全局策略页时调用：`force=false` 在 `Idle` 启动首轮自检，
    /// 在 `Running` 或已有终态时只返回当前快照，不会覆盖用户已看到的报告。
    pub fn open(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        self.last_copied_step = None;
        self.request_start(tx, false);
    }

    pub fn start(&mut self, tx: &UnboundedSender<BridgeRequest>, force: bool) {
        self.last_copied_step = None;
        self.request_start(tx, force);
    }

    pub fn apply_report(
        &mut self,
        report: SandboxPreflightReportView,
        tx: UnboundedSender<BridgeRequest>,
        cx: &mut Context<DaemonStore>,
    ) {
        let running = report.state == SandboxPreflightStateView::Running;
        let delay = refresh_delay(report.state, self.poll_count);
        if running {
            if delay.is_some() {
                self.poll_count += 1;
            }
        } else {
            self.poll_count = 0;
        }
        self.report = Some(report);
        self.loading = false;
        self.error = None;
        if let Some(delay) = delay {
            self.schedule_refresh(delay, running, tx, cx);
        }
    }

    fn schedule_refresh(
        &mut self,
        delay: Duration,
        running_only: bool,
        tx: UnboundedSender<BridgeRequest>,
        cx: &mut Context<DaemonStore>,
    ) {
        self.refresh_ticket = self.refresh_ticket.wrapping_add(1);
        let refresh_ticket = self.refresh_ticket;
        let epoch = self.poll_epoch;
        cx.spawn(async move |daemon, cx| {
            cx.background_executor().timer(delay).await;
            let _ = daemon.update(cx, |daemon, _| {
                if !daemon.sandbox_preflight_visible()
                    || daemon.sandbox.poll_epoch != epoch
                    || daemon.sandbox.refresh_ticket != refresh_ticket
                {
                    return;
                }
                if running_only
                    && !daemon
                        .sandbox
                        .report
                        .as_ref()
                        .is_some_and(|report| report.state == SandboxPreflightStateView::Running)
                {
                    return;
                }
                let _ =
                    tx.unbounded_send(BridgeRequest::Config(ConfigRequest::SandboxPreflightStatus));
            });
        })
        .detach();
    }

    pub fn apply_error(&mut self, error: String) -> bool {
        if !self.loading {
            return false;
        }
        self.loading = false;
        self.error = Some(error);
        true
    }
}

fn refresh_delay(state: SandboxPreflightStateView, poll_count: u32) -> Option<Duration> {
    match state {
        SandboxPreflightStateView::Running if poll_count < MAX_POLLS => Some(POLL_INTERVAL),
        SandboxPreflightStateView::Running => None,
        _ => Some(WATCH_INTERVAL),
    }
}

pub fn backend_label(backend: SandboxBackendView) -> &'static str {
    match backend {
        SandboxBackendView::Auto => "自动选择",
        SandboxBackendView::LinuxBubblewrap => "Bubblewrap 命名空间",
        SandboxBackendView::LinuxLandlockSeccomp => "Landlock + Seccomp",
        SandboxBackendView::ProcessHardening => "基础进程加固",
        SandboxBackendView::WindowsProcessContainer => "MXC ProcessContainer（Windows 单层隔离）",
        SandboxBackendView::WindowsLayeredIsolationPsec => "双层隔离（IsolationSession × PSEC）",
        SandboxBackendView::MacosSeatbelt => "macOS Seatbelt（sandbox-exec）",
        SandboxBackendView::None => "无内核隔离",
    }
}

/// 若修复建议中包含常见可复制命令（如 `sudo ...`、`sysctl ...`），提取命令本体供一键复制。
pub fn extract_remediation_command(text: &str) -> Option<&str> {
    for marker in ["sudo ", "sysctl "] {
        if let Some(pos) = text.find(marker) {
            let cmd = text[pos..].trim();
            if !cmd.is_empty() {
                return Some(cmd);
            }
        }
    }
    None
}

fn card_subtitle(report: Option<&SandboxPreflightReportView>) -> String {
    match report {
        Some(report) => format!(
            "{} · {}",
            backend_label(report.effective_backend),
            report.platform
        ),
        None => "检测当前平台沙箱的读隔离、写隔离、网络隔离与受保护路径边界".to_string(),
    }
}

fn write_isolation_chip(report: &SandboxPreflightReportView) -> (&'static str, bool) {
    if report.state == SandboxPreflightStateView::Completed && report.filesystem_write_enforced {
        ("写隔离：已实测", true)
    } else {
        ("写隔离：未生效", false)
    }
}

fn network_isolation_chip(report: &SandboxPreflightReportView) -> (&'static str, bool) {
    if report.state == SandboxPreflightStateView::Completed && report.network_isolation_enforced {
        ("网络隔离：已实测", true)
    } else {
        ("网络隔离：未实测", false)
    }
}

fn pty_isolation_chip(report: &SandboxPreflightReportView) -> (&'static str, bool) {
    if report.state == SandboxPreflightStateView::Completed && report.pty_supported {
        ("沙箱 PTY：已实测", true)
    } else {
        ("沙箱 PTY：未启用", false)
    }
}

fn has_warning(report: &SandboxPreflightReportView) -> bool {
    report
        .steps
        .iter()
        .any(|s| s.status == SandboxPreflightStepStatusView::Warning)
}

fn top_level_remediations(report: &SandboxPreflightReportView) -> Vec<&str> {
    report
        .remediations
        .iter()
        .map(String::as_str)
        .filter(|remediation| {
            !report
                .steps
                .iter()
                .any(|step| step.remediation.as_deref() == Some(*remediation))
        })
        .collect()
}

pub fn render_card(daemon: &DaemonStore, cx: &mut Context<DaemonStore>, t: &Palette) -> Div {
    let state = &daemon.sandbox;
    let tx = daemon.requests.clone();

    let (status_label, status_color) = match &state.report {
        None if state.loading => ("检测中…".to_string(), t.accent),
        None => ("待检测".to_string(), t.dim),
        Some(r) => match r.state {
            SandboxPreflightStateView::Idle => ("待检测".to_string(), t.dim),
            SandboxPreflightStateView::Running => {
                (format!("检测中 {}%", r.progress_percent), t.accent)
            }
            SandboxPreflightStateView::Completed if has_warning(r) => {
                ("已就绪（含提示）".to_string(), t.warn)
            }
            SandboxPreflightStateView::Completed => ("已就绪".to_string(), t.ok),
            SandboxPreflightStateView::Failed => ("检测未通过".to_string(), t.bad),
        },
    };

    let subtitle = card_subtitle(state.report.as_ref());

    let is_running = state.loading
        || state
            .report
            .as_ref()
            .is_some_and(|r| r.state == SandboxPreflightStateView::Running);

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_4()
        .py_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .child(
                    div()
                        .size(px(32.))
                        .flex_none()
                        .rounded(px(RADIUS_CONTROL))
                        .bg(soft(status_color, 0.14))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Shield)
                                .with_size(Size::Small)
                                .text_color(status_color),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child("沙箱环境自检"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .truncate()
                                .child(SharedString::from(subtitle)),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_none()
                .child(pill(&status_label, status_color, t))
                .child(button(
                    cx,
                    BtnKind::Soft,
                    "sandbox-preflight-rerun",
                    if is_running {
                        "检测中…"
                    } else {
                        "重新检测"
                    },
                    t,
                    cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                        daemon.sandbox.start(&tx, true);
                        cx.notify();
                    }),
                )),
        );

    let mut body = card(t).overflow_hidden().flex().flex_col().child(header);

    // 进度条（运行中或完成后显示 3px 细条）
    if let Some(report) = &state.report {
        let pct = (f32::from(report.progress_percent.min(100)) / 100.0).clamp(0.0, 1.0);
        body = body.child(
            div()
                .w_full()
                .h(px(3.))
                .bg(soft(t.border_subtle, 0.8))
                .child(div().h_full().w(relative(pct)).bg(status_color)),
        );

        // 能力摘要胶囊行：只投影 preflight 报告的 state 与 bool，
        // 自检未完成或未取得证明时绝不显示“已实测”。
        let (write_label, write_proven) = write_isolation_chip(report);
        let (network_label, network_proven) = network_isolation_chip(report);
        let (pty_label, pty_proven) = pty_isolation_chip(report);
        let mut caps_row = div()
            .px_4()
            .py_2p5()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(t.border_subtle)
            .child(pill(
                write_label,
                if write_proven { t.ok } else { t.bad },
                t,
            ))
            .child(pill(
                network_label,
                if network_proven { t.ok } else { t.dim },
                t,
            ))
            .child(pill(pty_label, if pty_proven { t.ok } else { t.dim }, t));
        if report.elevated {
            caps_row = caps_row.child(pill("管理员提权运行", t.warn, t));
        }
        body = body.child(caps_row);
    }

    if let Some(err) = &state.error {
        body = body.child(
            div()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(t.border_subtle)
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleX)
                        .with_size(Size::XSmall)
                        .text_color(t.bad),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(t.bad)
                        .child(SharedString::from(err.clone())),
                ),
        );
    }

    // 运行期证明失效只写入报告级 remediations，不归属某个已完成步骤；必须单独
    // 展示，否则页面会显示“检测未通过”但所有步骤仍为通过且没有任何原因。
    if let Some(report) = &state.report {
        for remediation in top_level_remediations(report) {
            body = body.child(
                div()
                    .px_4()
                    .py_2p5()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div().pt(px(2.)).flex_none().child(
                            Icon::new(IconName::TriangleAlert)
                                .with_size(Size::XSmall)
                                .text_color(t.bad),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text)
                            .child(SharedString::from(remediation.to_owned())),
                    ),
            );
        }
    }

    match &state.report {
        Some(report) => {
            for (idx, step) in report.steps.iter().enumerate() {
                body = body.child(step_row(
                    idx,
                    step,
                    state.last_copied_step.as_deref() == Some(step.id.as_str()),
                    cx,
                    t,
                ));
            }
        }
        None if state.error.is_none() => {
            body = body.child(
                div()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .text_xs()
                    .text_color(t.dim)
                    .child(if state.loading {
                        "正在向 daemon 请求沙箱环境自检报告…"
                    } else {
                        "点击右上角「重新检测」启动本机沙箱内核探针。"
                    }),
            );
        }
        None => {}
    }

    body
}

fn step_row(
    idx: usize,
    step: &SandboxPreflightStepView,
    copied: bool,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let (icon, color) = match step.status {
        SandboxPreflightStepStatusView::Pending => (IconName::Circle, t.dim),
        SandboxPreflightStepStatusView::Running => (IconName::LoaderCircle, t.accent),
        SandboxPreflightStepStatusView::Passed => (IconName::CircleCheck, t.ok),
        SandboxPreflightStepStatusView::Warning => (IconName::TriangleAlert, t.warn),
        SandboxPreflightStepStatusView::Failed => (IconName::CircleX, t.bad),
        SandboxPreflightStepStatusView::Skipped => (IconName::Circle, t.dim),
    };

    let mut content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text)
                                .truncate()
                                .child(SharedString::from(step.label.clone())),
                        )
                        .when(step.required, |d| {
                            d.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(RADIUS_CHIP))
                                    .bg(soft(t.dim, 0.12))
                                    .text_xs()
                                    .text_color(t.dim)
                                    .child("必选"),
                            )
                        }),
                )
                .when_some(step.duration_ms, |d, ms| {
                    d.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(t.dim)
                            .child(format!("{ms} ms")),
                    )
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(t.dim)
                .child(SharedString::from(step.detail.clone())),
        );

    if let Some(remediation) = &step.remediation {
        let copy_cmd = extract_remediation_command(remediation).map(str::to_owned);
        let step_id = step.id.clone();
        let mut rem_box = div()
            .mt_0p5()
            .px_2p5()
            .py_1p5()
            .rounded(px(RADIUS_CHIP))
            .bg(soft(color, 0.08))
            .flex()
            .items_start()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap_1p5()
                    .child(
                        div().pt(px(2.)).flex_none().child(
                            Icon::new(IconName::Info)
                                .with_size(Size::XSmall)
                                .text_color(color),
                        ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text)
                            .child(SharedString::from(remediation.clone())),
                    ),
            );
        if let Some(cmd) = copy_cmd {
            rem_box = rem_box.child(button(
                cx,
                BtnKind::Ghost,
                format!("sandbox-copy-cmd-{idx}"),
                if copied { "已复制" } else { "复制命令" },
                t,
                cx.listener(move |daemon: &mut DaemonStore, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    daemon.sandbox.last_copied_step = Some(step_id.clone());
                    cx.notify();
                }),
            ));
        }
        content = content.child(rem_box);
    }

    let mut row = div().px_4().py_2p5().flex().items_start().gap_2p5();
    if idx > 0 {
        row = row.border_t_1().border_color(t.border_subtle);
    }
    row.child(
        div()
            .pt(px(2.))
            .flex_none()
            .child(Icon::new(icon).with_size(Size::Small).text_color(color)),
    )
    .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(
        state: SandboxPreflightStateView,
        effective_backend: SandboxBackendView,
        filesystem_write_enforced: bool,
        network_isolation_enforced: bool,
    ) -> SandboxPreflightReportView {
        SandboxPreflightReportView {
            run_id: "preflight_test".into(),
            state,
            platform: "Windows".into(),
            effective_backend,
            filesystem_write_enforced,
            network_isolation_enforced,
            pty_supported: matches!(
                effective_backend,
                SandboxBackendView::WindowsLayeredIsolationPsec
                    | SandboxBackendView::LinuxBubblewrap
                    | SandboxBackendView::MacosSeatbelt
            ),
            elevated: false,
            progress_percent: 100,
            current_step_id: None,
            steps: vec![],
            remediations: vec![],
            started_at_ms: 1,
            finished_at_ms: Some(2),
        }
    }

    #[test]
    fn extract_remediation_command_finds_shell_command_and_ignores_plain_prose() {
        let hint =
            "确认内核已启用 Landlock 后可运行：sudo sysctl -w kernel.unprivileged_userns_clone=1";
        assert_eq!(
            extract_remediation_command(hint),
            Some("sudo sysctl -w kernel.unprivileged_userns_clone=1")
        );
        assert_eq!(
            extract_remediation_command("请检查系统 TEMP 与用户目录的读写权限及剩余磁盘空间。"),
            None
        );
    }

    #[test]
    fn backend_label_returns_readable_names() {
        assert_eq!(
            backend_label(SandboxBackendView::WindowsProcessContainer),
            "MXC ProcessContainer（Windows 单层隔离）"
        );
        assert_eq!(
            backend_label(SandboxBackendView::WindowsLayeredIsolationPsec),
            "双层隔离（IsolationSession × PSEC）"
        );
        assert_eq!(backend_label(SandboxBackendView::None), "无内核隔离");
        assert_eq!(backend_label(SandboxBackendView::Auto), "自动选择");
    }

    #[test]
    fn subtitle_describes_platform_read_write_network_and_protected_paths() {
        assert_eq!(
            card_subtitle(None),
            "检测当前平台沙箱的读隔离、写隔离、网络隔离与受保护路径边界"
        );
        let completed = report(
            SandboxPreflightStateView::Completed,
            SandboxBackendView::WindowsProcessContainer,
            true,
            false,
        );
        assert_eq!(
            card_subtitle(Some(&completed)),
            "MXC ProcessContainer（Windows 单层隔离） · Windows"
        );
        let layered = report(
            SandboxPreflightStateView::Completed,
            SandboxBackendView::WindowsLayeredIsolationPsec,
            true,
            true,
        );
        assert_eq!(
            card_subtitle(Some(&layered)),
            "双层隔离（IsolationSession × PSEC） · Windows"
        );
        assert_eq!(pty_isolation_chip(&layered), ("沙箱 PTY：已实测", true));
        assert_eq!(pty_isolation_chip(&completed), ("沙箱 PTY：未启用", false));
    }

    #[test]
    fn capability_chips_only_report_verified_outcomes_from_completed_preflight() {
        let completed = report(
            SandboxPreflightStateView::Completed,
            SandboxBackendView::WindowsProcessContainer,
            true,
            true,
        );
        assert_eq!(write_isolation_chip(&completed), ("写隔离：已实测", true));
        assert_eq!(
            network_isolation_chip(&completed),
            ("网络隔离：已实测", true)
        );

        let network_unverified = report(
            SandboxPreflightStateView::Completed,
            SandboxBackendView::WindowsProcessContainer,
            true,
            false,
        );
        assert_eq!(
            write_isolation_chip(&network_unverified),
            ("写隔离：已实测", true)
        );
        assert_eq!(
            network_isolation_chip(&network_unverified),
            ("网络隔离：未实测", false)
        );

        for state in [
            SandboxPreflightStateView::Idle,
            SandboxPreflightStateView::Running,
            SandboxPreflightStateView::Failed,
        ] {
            let not_completed = report(
                state,
                SandboxBackendView::WindowsProcessContainer,
                true,
                true,
            );
            assert_eq!(
                write_isolation_chip(&not_completed),
                ("写隔离：未生效", false)
            );
            assert_eq!(
                network_isolation_chip(&not_completed),
                ("网络隔离：未实测", false)
            );
        }
    }

    #[test]
    fn opening_config_page_requests_non_forced_first_preflight() {
        let mut state = SandboxPreflightState::default();
        state.error = Some("stale error".into());
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        state.open(&tx);
        assert!(state.loading);
        assert!(state.error.is_none());
        match rx.try_recv().expect("preflight request send") {
            BridgeRequest::Config(ConfigRequest::StartSandboxPreflight { force }) => {
                assert!(!force, "opening the page must not force a rerun");
            }
            _ => panic!("opening the page must request a non-forced preflight start"),
        }
    }

    #[test]
    fn refresh_cadence_switches_from_fast_poll_to_terminal_watch() {
        assert_eq!(
            refresh_delay(SandboxPreflightStateView::Running, 0),
            Some(POLL_INTERVAL)
        );
        assert_eq!(
            refresh_delay(SandboxPreflightStateView::Running, MAX_POLLS - 1),
            Some(POLL_INTERVAL)
        );
        assert_eq!(
            refresh_delay(SandboxPreflightStateView::Running, MAX_POLLS),
            None
        );
        for state in [
            SandboxPreflightStateView::Idle,
            SandboxPreflightStateView::Completed,
            SandboxPreflightStateView::Failed,
        ] {
            assert_eq!(refresh_delay(state, 0), Some(WATCH_INTERVAL));
        }
    }

    #[test]
    fn runtime_invalidation_remediation_is_not_hidden_by_passed_steps() {
        let mut report = report(
            SandboxPreflightStateView::Failed,
            SandboxBackendView::WindowsProcessContainer,
            false,
            false,
        );
        report.steps.push(SandboxPreflightStepView {
            id: "mxc_write_isolation".into(),
            label: "写隔离".into(),
            status: SandboxPreflightStepStatusView::Passed,
            detail: "此前已通过".into(),
            remediation: Some("步骤级修复建议".into()),
            required: true,
            duration_ms: Some(1),
        });
        report.remediations = vec![
            "步骤级修复建议".into(),
            "运行期隔离证明已撤销；请重新运行 preflight。".into(),
        ];
        assert_eq!(
            top_level_remediations(&report),
            vec!["运行期隔离证明已撤销；请重新运行 preflight。"]
        );
    }
}
