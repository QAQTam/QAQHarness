//! 设置页「运行监控」面板（`SettingsEditor::Monitor`，`ADR-0102`）。
//!
//! - 仅在面板前台可见且未暂停时每 1s 发送只读 `SystemRequest::ResourceSnapshot { since_seq }`；
//!   离开页面、关闭设置或点击暂停即刻停拉（零后台轮询、零定时器）。
//! - 全图采用 `gpui_kit::component::chart` 原生 GPU 图表与 `Palette` 语义槽，零原始 hex/rgb。

use std::collections::VecDeque;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{AreaChart, BarChart, LineChart, PieChart};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Corners, Div, FontWeight, Hsla, SharedString, div, px,
};
use qaqh_gpui_kit::kit::{BtnKind, RADIUS_CARD, RADIUS_CHIP, button, card, pill, soft};
use qaqh_gpui_kit::motion::live_dot;
use qaqh_gpui_kit::theme::Palette;
use qaqh_gpui_wire::bridge::BridgeRequest;
use qaqh_protocol::{
    ResourceGauge, ResourceGaugeKind, ResourceSample, ResourceSampleSource, ResourceSnapshotView,
    SystemRequest,
};

use crate::daemon::DaemonStore;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const BAR_WINDOW: usize = 24;

#[derive(Default)]
pub struct ResourceMonitorState {
    pub latest: Option<ResourceSnapshotView>,
    pub history: VecDeque<ResourceSample>,
    pub paused: bool,
    pub loading: bool,
    pub error: Option<String>,
    poll_epoch: u64,
    refresh_ticket: u64,
}

impl ResourceMonitorState {
    pub fn open(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        self.paused = false;
        self.error = None;
        self.poll_epoch = self.poll_epoch.wrapping_add(1);
        self.request_snapshot(tx, None);
    }

    pub fn toggle_pause(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        self.paused = !self.paused;
        self.poll_epoch = self.poll_epoch.wrapping_add(1);
        if !self.paused {
            let cursor = self.latest.as_ref().map(|v| v.latest_seq);
            self.request_snapshot(tx, cursor);
        } else {
            self.loading = false;
        }
    }

    pub fn refresh_now(&mut self, tx: &UnboundedSender<BridgeRequest>) {
        let cursor = self.latest.as_ref().map(|v| v.latest_seq);
        self.request_snapshot(tx, cursor);
    }

    fn request_snapshot(&mut self, tx: &UnboundedSender<BridgeRequest>, since_seq: Option<u64>) {
        self.loading = true;
        if tx
            .unbounded_send(BridgeRequest::System(SystemRequest::ResourceSnapshot {
                since_seq,
            }))
            .is_err()
        {
            self.loading = false;
            self.error = Some("连接已断开，无法拉取资源快照".into());
        }
    }

    pub fn apply_snapshot(
        &mut self,
        snap: ResourceSnapshotView,
        tx: UnboundedSender<BridgeRequest>,
        cx: &mut Context<DaemonStore>,
    ) {
        let cap = usize::from(snap.ring_capacity).max(1);
        if snap.gap || self.history.is_empty() {
            self.history.clear();
            for sample in &snap.history {
                self.history.push_back(*sample);
            }
        } else {
            for sample in &snap.history {
                if self
                    .history
                    .back()
                    .is_none_or(|last| sample.seq > last.seq)
                {
                    self.history.push_back(*sample);
                }
            }
        }
        while self.history.len() > cap {
            self.history.pop_front();
        }

        self.latest = Some(snap);
        self.loading = false;
        self.error = None;
        if !self.paused {
            self.schedule_poll(tx, cx);
        }
    }

    pub fn handle_response(
        &mut self,
        result: Result<qaqh_protocol::SystemResponse, String>,
        tx: UnboundedSender<BridgeRequest>,
        cx: &mut Context<DaemonStore>,
    ) -> bool {
        match result {
            Ok(qaqh_protocol::SystemResponse::ResourceSnapshot(snapshot)) => {
                self.apply_snapshot(snapshot, tx, cx);
                true
            }
            Ok(_) => false,
            Err(error) => self.apply_error(error),
        }
    }

    pub fn apply_error(&mut self, error: String) -> bool {
        if !self.loading {
            return false;
        }
        self.loading = false;
        self.error = Some(error);
        true
    }

    fn schedule_poll(
        &mut self,
        tx: UnboundedSender<BridgeRequest>,
        cx: &mut Context<DaemonStore>,
    ) {
        self.refresh_ticket = self.refresh_ticket.wrapping_add(1);
        let ticket = self.refresh_ticket;
        let epoch = self.poll_epoch;
        cx.spawn(async move |daemon, cx| {
            cx.background_executor().timer(POLL_INTERVAL).await;
            let _ = daemon.update(cx, |daemon, _| {
                if !daemon.resource_monitor_visible()
                    || daemon.monitor.paused
                    || daemon.monitor.poll_epoch != epoch
                    || daemon.monitor.refresh_ticket != ticket
                {
                    return;
                }
                let cursor = daemon.monitor.latest.as_ref().map(|v| v.latest_seq);
                daemon.monitor.request_snapshot(&tx, cursor);
            });
        })
        .detach();
    }
}

#[derive(Clone)]
struct MemPoint {
    label: SharedString,
    rss_mib: f64,
    commit_mib: f64,
}

#[derive(Clone)]
struct CpuPoint {
    label: SharedString,
    total_pct: f64,
    sys_pct: f64,
}

#[derive(Clone)]
struct TaskPoint {
    label: SharedString,
    alive: f64,
}

#[derive(Clone)]
struct BarPoint {
    label: SharedString,
    value: f64,
}

#[derive(Clone)]
struct SlicePoint {
    label: SharedString,
    value: f32,
    color: Hsla,
}

fn bytes_to_mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m {secs:02}s")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}.{:01}s", (ms % 1000) / 100)
    }
}

fn gauge_label(kind: ResourceGaugeKind) -> &'static str {
    match kind {
        ResourceGaugeKind::Peers => "客户端",
        ResourceGaugeKind::ActiveSessions => "活跃会话",
        ResourceGaugeKind::LoadedSessions => "驻留会话",
        ResourceGaugeKind::RunningToolCalls => "运行工具",
        ResourceGaugeKind::ShellHandles => "Shell PTY",
        ResourceGaugeKind::BlobEntries => "Blob 条目",
        ResourceGaugeKind::BlobBytes => "Blob 字节",
        ResourceGaugeKind::ImageCacheEntries => "图片缓存",
        ResourceGaugeKind::McpConnections => "MCP 连接",
    }
}

fn gauge_value(gauges: &[ResourceGauge], kind: ResourceGaugeKind) -> u64 {
    gauges
        .iter()
        .find(|g| g.kind == kind)
        .map(|g| g.value)
        .unwrap_or(0)
}

fn cpu_delta_pct(prev: &ResourceSample, curr: &ResourceSample, cpu_cores: u16) -> (f64, f64) {
    let wall_ms = curr.elapsed_ms.saturating_sub(prev.elapsed_ms);
    if wall_ms == 0 {
        return (0.0, 0.0);
    }
    let denom = (wall_ms as f64) * f64::from(cpu_cores.max(1));
    let d_user = curr.user_cpu_ms.saturating_sub(prev.user_cpu_ms) as f64;
    let d_sys = curr.sys_cpu_ms.saturating_sub(prev.sys_cpu_ms) as f64;
    let total = ((d_user + d_sys) / denom * 100.0).clamp(0.0, 100.0);
    let sys = (d_sys / denom * 100.0).clamp(0.0, total);
    (total, sys)
}

fn build_series(
    history: &VecDeque<ResourceSample>,
    cpu_cores: u16,
) -> (
    Vec<MemPoint>,
    Vec<CpuPoint>,
    Vec<TaskPoint>,
    Vec<BarPoint>,
    Vec<BarPoint>,
) {
    let mut mem = Vec::with_capacity(history.len());
    let mut cpu = Vec::with_capacity(history.len());
    let mut tasks = Vec::with_capacity(history.len());
    let mut queues = Vec::with_capacity(history.len());
    let mut faults = Vec::with_capacity(history.len());

    let mut prev: Option<&ResourceSample> = None;
    for sample in history {
        let label = SharedString::from(format!("#{}", sample.seq));
        mem.push(MemPoint {
            label: label.clone(),
            rss_mib: sample.rss_bytes.map(bytes_to_mib).unwrap_or(0.0),
            commit_mib: sample.commit_bytes.map(bytes_to_mib).unwrap_or(0.0),
        });
        let (total_pct, sys_pct) = prev
            .map(|p| cpu_delta_pct(p, sample, cpu_cores))
            .unwrap_or((0.0, 0.0));
        cpu.push(CpuPoint {
            label: label.clone(),
            total_pct,
            sys_pct,
        });
        tasks.push(TaskPoint {
            label: label.clone(),
            alive: sample.tokio_alive_tasks.unwrap_or(0) as f64,
        });
        queues.push(BarPoint {
            label: label.clone(),
            value: sample.tokio_queue_depth.unwrap_or(0) as f64,
        });
        let d_faults = match (prev.and_then(|p| p.page_faults), sample.page_faults) {
            (Some(a), Some(b)) => b.saturating_sub(a) as f64,
            _ => 0.0,
        };
        faults.push(BarPoint {
            label,
            value: d_faults,
        });
        prev = Some(sample);
    }

    let trim_tail = |mut v: Vec<BarPoint>| -> Vec<BarPoint> {
        if v.len() > BAR_WINDOW {
            let drop_n = v.len() - BAR_WINDOW;
            v.drain(..drop_n);
        }
        v
    };
    (mem, cpu, tasks, trim_tail(queues), trim_tail(faults))
}

fn format_report(state: &ResourceMonitorState) -> String {
    let Some(snap) = &state.latest else {
        return "暂无资源监控样本".to_owned();
    };
    let cur = &snap.current;
    let mut out = format!(
        "QAQHarness 资源监控快照\nseq: {} (缓冲 {}/{})\nsource: {:?}\ncpu_cores: {}\nelapsed: {}\ncpu_user_ms: {}\ncpu_sys_ms: {}\nrss: {}\npeak_rss: {}\ncommit: {}\npeak_commit: {}\npage_faults: {}\ntokio_workers: {:?}\ntokio_alive_tasks: {:?}\ntokio_queue_depth: {:?}\n",
        snap.latest_seq,
        state.history.len(),
        snap.ring_capacity,
        cur.source,
        snap.cpu_cores,
        format_duration_ms(cur.elapsed_ms),
        cur.user_cpu_ms,
        cur.sys_cpu_ms,
        cur.rss_bytes.map(format_bytes).unwrap_or_else(|| "—".into()),
        cur.peak_rss_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "—".into()),
        cur.commit_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "—".into()),
        cur.peak_commit_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "—".into()),
        cur.page_faults
            .map(|n| n.to_string())
            .unwrap_or_else(|| "—".into()),
        cur.tokio_workers,
        cur.tokio_alive_tasks,
        cur.tokio_queue_depth,
    );
    out.push_str("gauges:\n");
    for gauge in &snap.gauges {
        let formatted = if gauge.kind == ResourceGaugeKind::BlobBytes {
            format_bytes(gauge.value)
        } else {
            gauge.value.to_string()
        };
        out.push_str(&format!("  {}: {}\n", gauge_label(gauge.kind), formatted));
    }
    out
}

fn kpi_tile(
    label: &'static str,
    value: String,
    meta: String,
    accent: Hsla,
    t: &Palette,
) -> AnyElement {
    card(t)
        .flex_1()
        .min_w(px(140.))
        .p_3()
        .rounded(px(RADIUS_CARD))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_xs().text_color(t.dim).child(label))
                .child(div().size(px(6.)).rounded_full().bg(accent)),
        )
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .truncate()
                .child(value),
        )
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .text_color(t.faint)
                .truncate()
                .child(meta),
        )
        .into_any_element()
}

fn chart_card(
    title: &'static str,
    subtitle: String,
    legend: Vec<(&'static str, Hsla)>,
    height: f32,
    chart: AnyElement,
    t: &Palette,
) -> AnyElement {
    card(t)
        .flex_1()
        .min_w(px(0.))
        .p_3p5()
        .rounded(px(RADIUS_CARD))
        .flex()
        .flex_col()
        .gap_2p5()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child(title),
                        )
                        .child(div().text_xs().text_color(t.faint).truncate().child(subtitle)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2p5()
                        .flex_shrink_0()
                        .children(legend.into_iter().map(|(name, color)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().size(px(7.)).rounded_full().bg(color))
                                .child(div().text_xs().text_color(t.dim).child(name))
                        })),
                ),
        )
        .child(div().w_full().h(px(height)).child(chart))
        .into_any_element()
}

fn donut_card(
    id: &'static str,
    title: &'static str,
    subtitle: String,
    slices: Vec<SlicePoint>,
    empty_hint: &'static str,
    t: &Palette,
) -> AnyElement {
    let total: f32 = slices.iter().map(|s| s.value.max(0.0)).sum();
    let content: AnyElement = if total <= 0.0001 {
        div()
            .w_full()
            .h(px(160.))
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(t.faint)
            .child(empty_hint)
            .into_any_element()
    } else {
        let legend = slices.iter().map(|slice| {
            let pct = (slice.value.max(0.0) / total) * 100.0;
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
                        .child(div().size(px(7.)).rounded_full().bg(slice.color))
                        .child(
                            div()
                                .text_xs()
                                .text_color(t.dim)
                                .truncate()
                                .child(slice.label.clone()),
                        ),
                )
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.text)
                        .child(format!("{pct:.1}%")),
                )
        });
        div()
            .w_full()
            .h(px(160.))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div().w(px(150.)).h(px(150.)).flex_shrink_0().child(
                    PieChart::new(slices.clone())
                        .id(id)
                        .appear(false)
                        .inner_radius_ratio(0.62)
                        .pad_angle(0.03)
                        .value(|d| d.value)
                        .color(|d| d.color)
                        .tooltip_name(|d| d.label.clone())
                        .tooltip_value(|_, v, ratio| {
                            format!("{v:.1} ({:.1}%)", ratio * 100.0).into()
                        }),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(legend),
            )
            .into_any_element()
    };

    card(t)
        .flex_1()
        .min_w(px(0.))
        .p_3p5()
        .rounded(px(RADIUS_CARD))
        .flex()
        .flex_col()
        .gap_2p5()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text)
                        .child(title),
                )
                .child(div().text_xs().text_color(t.faint).truncate().child(subtitle)),
        )
        .child(content)
        .into_any_element()
}

fn icon_action(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    t: &Palette,
    on_click: impl Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .size(px(28.))
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .border_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(t.hover))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(Icon::new(icon).with_size(Size::XSmall).text_color(t.text))
        .into_any_element()
}

pub fn render(daemon: &DaemonStore, cx: &mut Context<DaemonStore>, t: &Palette) -> Div {
    let state = &daemon.monitor;
    let live_color = if state.error.is_some() {
        t.bad
    } else if state.paused {
        t.warn
    } else {
        t.ok
    };
    let status_label = if state.error.is_some() {
        "采样异常"
    } else if state.paused {
        "已暂停"
    } else {
        "实时 1Hz"
    };

    let pause_icon = if state.paused {
        IconName::Play
    } else {
        IconName::Pause
    };
    let pause_tip = if state.paused {
        "恢复每秒采样"
    } else {
        "暂停采样"
    };
    let pause_btn = {
        let weak = cx.entity().downgrade();
        icon_action("monitor-pause", pause_icon, pause_tip, t, move |_, cx| {
            let _ = weak.update(cx, |daemon, cx| {
                let tx = daemon.requests.clone();
                daemon.monitor.toggle_pause(&tx);
                cx.notify();
            });
        })
    };
    let refresh_btn = {
        let weak = cx.entity().downgrade();
        icon_action(
            "monitor-refresh",
            IconName::RefreshCw,
            "立即采样一次",
            t,
            move |_, cx| {
                let _ = weak.update(cx, |daemon, cx| {
                    let tx = daemon.requests.clone();
                    daemon.monitor.refresh_now(&tx);
                    cx.notify();
                });
            },
        )
    };
    let copy_btn = {
        let weak = cx.entity().downgrade();
        icon_action(
            "monitor-copy",
            IconName::Copy,
            "复制监控快照",
            t,
            move |window, cx| {
                let report = weak
                    .read_with(cx, |daemon, _| format_report(&daemon.monitor))
                    .unwrap_or_default();
                cx.write_to_clipboard(ClipboardItem::new_string(report));
                window.push_notification(
                    gpui_kit::component::notification::Notification::success("监控快照已复制"),
                    cx,
                );
            },
        )
    };

    let source_text = state
        .latest
        .as_ref()
        .map(|s| match s.current.source {
            ResourceSampleSource::Mimalloc => "mimalloc",
            ResourceSampleSource::Unavailable => "无分配器数据",
        })
        .unwrap_or("等待首帧");
    let window_meta = state
        .latest
        .as_ref()
        .map(|s| format!("{} 核 · {}/{} 点", s.cpu_cores, state.history.len(), s.ring_capacity))
        .unwrap_or_else(|| "按需采样".to_owned());

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(live_dot(live_color, !state.paused && state.error.is_none()))
                .child(pill(status_label, live_color, t))
                .child(pill(source_text, t.dim, t))
                .child(
                    div()
                        .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                        .text_xs()
                        .text_color(t.faint)
                        .truncate()
                        .child(window_meta),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(pause_btn)
                .child(refresh_btn)
                .child(copy_btn),
        );

    if let Some(error) = &state.error {
        return div()
            .flex()
            .flex_col()
            .gap_4()
            .child(header)
            .child(
                card(t)
                    .p_4()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.bad)
                            .child(format!("无法读取资源监控快照：{error}")),
                    )
                    .child(button(
                        cx,
                        BtnKind::Soft,
                        "monitor-retry",
                        "重试",
                        t,
                        cx.listener(|daemon, _, _, cx| {
                            let tx = daemon.requests.clone();
                            daemon.monitor.open(&tx);
                            cx.notify();
                        }),
                    )),
            );
    }

    let Some(snap) = &state.latest else {
        return div()
            .flex()
            .flex_col()
            .gap_4()
            .child(header)
            .child(
                card(t)
                    .p_6()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Gauge)
                            .with_size(Size::Small)
                            .text_color(t.faint),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.dim)
                            .child("正在采集首帧内存、CPU 与运行时指标…"),
                    ),
            );
    };

    let cur = &snap.current;
    let (mem_pts, cpu_pts, task_pts, queue_bars, fault_bars) =
        build_series(&state.history, snap.cpu_cores);

    let last_cpu_pct = cpu_pts.last().map(|p| p.total_pct).unwrap_or(0.0);
    let peak_rss_mib = cur.peak_rss_bytes.map(bytes_to_mib).unwrap_or(0.0);
    let blob_bytes = gauge_value(&snap.gauges, ResourceGaugeKind::BlobBytes);

    let kpi_row = div()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(kpi_tile(
            "RSS 常驻内存",
            cur.rss_bytes.map(format_bytes).unwrap_or_else(|| "—".into()),
            format!(
                "峰值 {}",
                cur.peak_rss_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "—".into())
            ),
            t.accent,
            t,
        ))
        .child(kpi_tile(
            "Commit 提交内存",
            cur.commit_bytes
                .map(format_bytes)
                .unwrap_or_else(|| "—".into()),
            format!(
                "峰值 {}",
                cur.peak_commit_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "—".into())
            ),
            t.dim,
            t,
        ))
        .child(kpi_tile(
            "进程 CPU",
            format!("{last_cpu_pct:.1}%"),
            format!("U {}ms · S {}ms", cur.user_cpu_ms, cur.sys_cpu_ms),
            t.ok,
            t,
        ))
        .child(kpi_tile(
            "Tokio 存活任务",
            cur.tokio_alive_tasks
                .map(|n| n.to_string())
                .unwrap_or_else(|| "—".into()),
            format!(
                "队列 {} · Worker {}",
                cur.tokio_queue_depth.unwrap_or(0),
                cur.tokio_workers.unwrap_or(0)
            ),
            t.warn,
            t,
        ));

    // Chart 1: RSS vs Commit AreaChart
    let mut mem_chart = AreaChart::new(mem_pts)
        .id("monitor-chart-memory")
        .appear(false)
        .x(|d| d.label.clone())
        .y(|d| d.commit_mib)
        .name("Commit")
        .stroke(t.dim)
        .fill(soft(t.dim, 0.14))
        .natural()
        .y(|d| d.rss_mib)
        .name("RSS")
        .stroke(t.accent)
        .fill(soft(t.accent, 0.22))
        .natural()
        .y_axis(true)
        .y_tick_count(4)
        .y_tick_format(|v| format!("{v:.0}M"))
        .x_tick_count(5)
        .grid(true)
        .tooltip_value(|_, _, v| format!("{v:.1} MiB").into());
    if peak_rss_mib > 0.0 {
        mem_chart = mem_chart.reference_line(peak_rss_mib);
    }
    let mem_card = chart_card(
        "内存占用趋势（RSS vs Commit）",
        format!("虚线为生命周期峰值 RSS {:.1} MiB", peak_rss_mib),
        vec![("RSS", t.accent), ("Commit", t.dim)],
        196.0,
        mem_chart.into_any_element(),
        t,
    );

    // Chart 2: CPU Total% vs System% AreaChart
    let cpu_chart = AreaChart::new(cpu_pts)
        .id("monitor-chart-cpu")
        .appear(false)
        .x(|d| d.label.clone())
        .y(|d| d.total_pct)
        .name("总 CPU")
        .stroke(t.ok)
        .fill(soft(t.ok, 0.22))
        .natural()
        .y(|d| d.sys_pct)
        .name("内核态")
        .stroke(t.warn)
        .fill(soft(t.warn, 0.24))
        .natural()
        .y_domain(0.0, 100.0)
        .y_axis(true)
        .y_tick_count(5)
        .y_tick_format(|v| format!("{v:.0}%"))
        .x_tick_count(5)
        .grid(true)
        .tooltip_value(|_, _, v| format!("{v:.1}%").into());
    let cpu_card = chart_card(
        "进程 CPU 利用率",
        format!(
            "累计运行 {} · 按相邻采样差分除以 {} 核",
            format_duration_ms(cur.elapsed_ms),
            snap.cpu_cores
        ),
        vec![("总 CPU", t.ok), ("内核态", t.warn)],
        176.0,
        cpu_chart.into_any_element(),
        t,
    );

    // Chart 3 & 4: Tokio Alive Tasks LineChart + Tokio Queue Depth BarChart
    let task_chart = LineChart::new(task_pts)
        .id("monitor-chart-tasks")
        .appear(false)
        .x(|d| d.label.clone())
        .y(|d| d.alive)
        .name("存活任务")
        .stroke(t.accent)
        .dot()
        .natural()
        .y_axis(true)
        .y_tick_count(4)
        .x_tick_count(4)
        .grid(true)
        .tooltip_value(|_, v| format!("{v:.0}").into());
    let queue_accent = t.warn;
    let queue_chart = BarChart::new(queue_bars)
        .id("monitor-chart-queue")
        .appear(false)
        .band(|d| d.label.clone())
        .value(|d| d.value)
        .name("全局队列")
        .fill(move |_, _, _, _| soft(queue_accent, 0.78))
        .corner_radii(Corners::all(px(3.)))
        .value_axis(true)
        .value_tick_count(4)
        .band_tick_count(4)
        .grid(true)
        .tooltip_value(|_, v| format!("{v:.0}").into());
    let runtime_row = div()
        .flex()
        .gap_3()
        .child(chart_card(
            "Tokio 存活任务",
            format!("Worker 线程数 {}", cur.tokio_workers.unwrap_or(0)),
            vec![("任务", t.accent)],
            156.0,
            task_chart.into_any_element(),
            t,
        ))
        .child(chart_card(
            "Tokio 全局队列深度",
            format!("最近 {BAR_WINDOW} 次采样"),
            vec![("排队", t.warn)],
            156.0,
            queue_chart.into_any_element(),
            t,
        ));

    // Chart 5 & 6: Page faults BarChart + Domain gauge BarChart
    let fault_accent = t.tonal_fg;
    let fault_chart = BarChart::new(fault_bars)
        .id("monitor-chart-faults")
        .appear(false)
        .band(|d| d.label.clone())
        .value(|d| d.value)
        .name("Δ缺页中断")
        .fill(move |_, _, _, _| soft(fault_accent, 0.70))
        .corner_radii(Corners::all(px(3.)))
        .value_axis(true)
        .value_tick_count(4)
        .band_tick_count(4)
        .grid(true)
        .tooltip_value(|_, v| format!("{v:.0}").into());

    let gauge_bars: Vec<BarPoint> = snap
        .gauges
        .iter()
        .filter(|g| g.kind != ResourceGaugeKind::BlobBytes)
        .map(|g| BarPoint {
            label: SharedString::from(gauge_label(g.kind)),
            value: g.value as f64,
        })
        .collect();
    let gauge_accent = t.accent;
    let gauge_chart = BarChart::new(gauge_bars)
        .id("monitor-chart-gauges")
        .appear(false)
        .band(|d| d.label.clone())
        .value(|d| d.value)
        .name("数量")
        .fill(move |_, _, _, _| soft(gauge_accent, 0.80))
        .corner_radii(Corners::all(px(4.)))
        .value_axis(true)
        .value_tick_count(4)
        .grid(true)
        .tooltip_value(|_, v| format!("{v:.0}").into());

    let fault_gauge_row = div()
        .flex()
        .gap_3()
        .child(chart_card(
            "缺页中断增量（ΔPage Faults）",
            format!("累计 {} 次", cur.page_faults.unwrap_or(0)),
            vec![("缺页", t.tonal_fg)],
            160.0,
            fault_chart.into_any_element(),
            t,
        ))
        .child(chart_card(
            "运行域对象计数",
            format!("Blob 占用 {}", format_bytes(blob_bytes)),
            vec![("对象", t.accent)],
            160.0,
            gauge_chart.into_any_element(),
            t,
        ));

    // Chart 7 & 8: Memory Breakdown Donut + CPU User/Sys Donut
    let rss_f = cur.rss_bytes.unwrap_or(0) as f32;
    let commit_only_f = cur
        .commit_bytes
        .unwrap_or(0)
        .saturating_sub(cur.rss_bytes.unwrap_or(0)) as f32;
    let blob_f = blob_bytes as f32;
    let rss_ex_blob_f = (rss_f - blob_f).max(0.0);
    let mem_slices = vec![
        SlicePoint {
            label: "常驻（非 Blob）".into(),
            value: rss_ex_blob_f,
            color: t.accent,
        },
        SlicePoint {
            label: "Blob 缓存".into(),
            value: blob_f,
            color: t.ok,
        },
        SlicePoint {
            label: "未驻留 Commit".into(),
            value: commit_only_f,
            color: t.dim,
        },
    ];
    let cpu_slices = vec![
        SlicePoint {
            label: "用户态 (User)".into(),
            value: cur.user_cpu_ms as f32,
            color: t.ok,
        },
        SlicePoint {
            label: "内核态 (System)".into(),
            value: cur.sys_cpu_ms as f32,
            color: t.warn,
        },
    ];
    let donut_row = div()
        .flex()
        .gap_3()
        .child(donut_card(
            "monitor-pie-memory",
            "内存构成占比",
            "RSS / Blob 缓存 / 未驻留 Commit".to_owned(),
            mem_slices,
            "当前构建未提供进程内存统计",
            t,
        ))
        .child(donut_card(
            "monitor-pie-cpu",
            "CPU 累计时间占比",
            format!("总计 {} ms", cur.user_cpu_ms.saturating_add(cur.sys_cpu_ms)),
            cpu_slices,
            "累计 CPU 时间尚未产生",
            t,
        ));

    // Exact numeric summary grid
    let gauge_cells = snap.gauges.iter().map(|g| {
        let formatted = if g.kind == ResourceGaugeKind::BlobBytes {
            format_bytes(g.value)
        } else {
            g.value.to_string()
        };
        div()
            .min_w(px(136.))
            .flex_1()
            .px_2p5()
            .py_1p5()
            .rounded(px(RADIUS_CHIP))
            .bg(t.surface_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().text_xs().text_color(t.dim).child(gauge_label(g.kind)))
            .child(
                div()
                    .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text)
                    .child(formatted),
            )
    });
    let detail_card = card(t)
        .p_3p5()
        .rounded(px(RADIUS_CARD))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child("精确域读数明细"),
        )
        .child(div().flex().flex_wrap().gap_2().children(gauge_cells));

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(header)
        .child(kpi_row)
        .child(mem_card)
        .child(cpu_card)
        .child(runtime_row)
        .child(fault_gauge_row)
        .child(donut_row)
        .child(detail_card)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seq: u64, elapsed_ms: u64, user_cpu_ms: u64, sys_cpu_ms: u64) -> ResourceSample {
        ResourceSample {
            seq,
            ts_ms: seq * 1000,
            source: ResourceSampleSource::Mimalloc,
            elapsed_ms,
            user_cpu_ms,
            sys_cpu_ms,
            rss_bytes: Some(100 * 1024 * 1024),
            peak_rss_bytes: Some(120 * 1024 * 1024),
            commit_bytes: Some(150 * 1024 * 1024),
            peak_commit_bytes: Some(160 * 1024 * 1024),
            page_faults: Some(seq * 10),
            tokio_workers: Some(4),
            tokio_alive_tasks: Some(12),
            tokio_queue_depth: Some(1),
        }
    }

    #[test]
    fn cpu_delta_pct_normalizes_by_cores_and_clamps() {
        let a = sample(1, 1000, 100, 50);
        let b = sample(2, 2000, 500, 150);
        let (total, sys) = cpu_delta_pct(&a, &b, 4);
        assert!((total - 12.5).abs() < 0.01);
        assert!((sys - 2.5).abs() < 0.01);
    }

    #[test]
    fn format_bytes_scales_cleanly() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GiB");
    }

    #[test]
    fn build_series_computes_fault_deltas_and_trims_bar_window() {
        let mut hist = VecDeque::new();
        for seq in 1..=30 {
            hist.push_back(sample(seq, seq * 1000, seq * 10, seq * 5));
        }
        let (mem, cpu, tasks, queues, faults) = build_series(&hist, 4);
        assert_eq!(mem.len(), 30);
        assert_eq!(cpu.len(), 30);
        assert_eq!(tasks.len(), 30);
        assert_eq!(queues.len(), BAR_WINDOW);
        assert_eq!(faults.len(), BAR_WINDOW);
        assert!((faults[0].value - 10.0).abs() < 0.01);
    }
}
