//! 设置页「运行监控」总览面板（`SettingsEditor::Monitor`，`ADR-0102` + 前端本地探针）。
//!
//! - 仅在面板前台可见且未暂停时每 1s 采集：
//!   - 后端 `qaqh`：只读 `SystemRequest::ResourceSnapshot { since_seq }`；
//!   - 前端 `qaqh-gpui`：本地 `frontend_probe::capture`（mimalloc + qaqh-client Tokio + 缓存 + DXGI 显存）。
//! - 默认直接展示「后端 + 前端 + GPU」统一总览（零切换标签，标题明确区分来源）。
//! - 离开页面、关闭设置或点击暂停即刻停采（零后台轮询线程）。

use std::collections::VecDeque;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use gpui_kit::assets::IconName;
use gpui_kit::component::chart::{AreaChart, BarChart, LineChart, PieChart};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable, Size, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Corners, Div, FontWeight, GpuSpecs, Hsla, SharedString,
    Window, div, px,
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
use crate::frontend_probe::{
    self, FRONTEND_RING_CAPACITY, FrontendGpuInfo, FrontendSample,
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const BAR_WINDOW: usize = 24;

#[derive(Default)]
pub struct ResourceMonitorState {
    pub latest: Option<ResourceSnapshotView>,
    pub history: VecDeque<ResourceSample>,
    pub frontend_history: VecDeque<FrontendSample>,
    pub gpu_info: FrontendGpuInfo,
    gpui_specs: Option<GpuSpecs>,
    frontend_seq: u64,
    pub paused: bool,
    pub loading: bool,
    pub error: Option<String>,
    poll_epoch: u64,
    refresh_ticket: u64,
}

impl ResourceMonitorState {
    pub fn set_gpui_specs(&mut self, specs: Option<GpuSpecs>) {
        if specs.is_some() {
            self.gpui_specs = specs;
        }
    }

    pub fn gpui_specs(&self) -> Option<&GpuSpecs> {
        self.gpui_specs.as_ref()
    }

    pub fn next_frontend_seq(&mut self) -> u64 {
        self.frontend_seq = self.frontend_seq.saturating_add(1);
        self.frontend_seq
    }

    pub fn push_frontend(&mut self, sample: FrontendSample, gpu_info: FrontendGpuInfo) {
        self.frontend_history.push_back(sample);
        while self.frontend_history.len() > FRONTEND_RING_CAPACITY {
            self.frontend_history.pop_front();
        }
        self.gpu_info = gpu_info;
    }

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
            self.error = Some("连接已断开，无法拉取后端资源快照".into());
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
            Err(error) => {
                let changed = self.apply_error(error);
                if changed && !self.paused {
                    self.schedule_poll(tx, cx);
                }
                changed
            }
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
            let _ = daemon.update(cx, |daemon, cx| {
                if !daemon.resource_monitor_visible()
                    || daemon.monitor.paused
                    || daemon.monitor.poll_epoch != epoch
                    || daemon.monitor.refresh_ticket != ticket
                {
                    return;
                }
                let cursor = daemon.monitor.latest.as_ref().map(|v| v.latest_seq);
                daemon.monitor.request_snapshot(&tx, cursor);
                if daemon.monitor.error.is_some() {
                    daemon.capture_frontend_sample();
                    daemon.monitor.schedule_poll(tx, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[derive(Clone)]
struct CombinedMemPoint {
    label: SharedString,
    total_mib: f64,
    backend_mib: f64,
    frontend_mib: f64,
}

#[derive(Clone)]
struct CombinedCpuPoint {
    label: SharedString,
    backend_pct: f64,
    frontend_pct: f64,
}

#[derive(Clone)]
struct VramPoint {
    label: SharedString,
    local_mib: f64,
    shared_mib: f64,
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

fn frontend_cpu_delta_pct(
    prev: &FrontendSample,
    curr: &FrontendSample,
    cpu_cores: u16,
) -> (f64, f64) {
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

fn build_backend_series(
    history: &VecDeque<ResourceSample>,
    cpu_cores: u16,
) -> (Vec<f64>, Vec<f64>, Vec<TaskPoint>, Vec<BarPoint>, Vec<BarPoint>) {
    let mut rss = Vec::with_capacity(history.len());
    let mut cpu = Vec::with_capacity(history.len());
    let mut tasks = Vec::with_capacity(history.len());
    let mut queues = Vec::with_capacity(history.len());
    let mut faults = Vec::with_capacity(history.len());

    let mut prev: Option<&ResourceSample> = None;
    for sample in history {
        let label = SharedString::from(format!("#{}", sample.seq));
        rss.push(sample.rss_bytes.map(bytes_to_mib).unwrap_or(0.0));
        let (total_pct, _) = prev
            .map(|p| cpu_delta_pct(p, sample, cpu_cores))
            .unwrap_or((0.0, 0.0));
        cpu.push(total_pct);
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

    (rss, cpu, tasks, trim_tail(queues), trim_tail(faults))
}

fn build_frontend_series(
    history: &VecDeque<FrontendSample>,
    cpu_cores: u16,
) -> (
    Vec<f64>,
    Vec<f64>,
    Vec<VramPoint>,
    Vec<TaskPoint>,
    Vec<BarPoint>,
) {
    let mut rss = Vec::with_capacity(history.len());
    let mut cpu = Vec::with_capacity(history.len());
    let mut vram = Vec::with_capacity(history.len());
    let mut tasks = Vec::with_capacity(history.len());
    let mut queues = Vec::with_capacity(history.len());

    let mut prev: Option<&FrontendSample> = None;
    for sample in history {
        let label = SharedString::from(format!("#{}", sample.seq));
        rss.push(bytes_to_mib(sample.rss_bytes));
        let (total_pct, _) = prev
            .map(|p| frontend_cpu_delta_pct(p, sample, cpu_cores))
            .unwrap_or((0.0, 0.0));
        cpu.push(total_pct);
        if let Some(v) = sample.vram {
            vram.push(VramPoint {
                label: label.clone(),
                local_mib: bytes_to_mib(v.local_used_bytes),
                shared_mib: bytes_to_mib(v.shared_used_bytes),
            });
        }
        tasks.push(TaskPoint {
            label: label.clone(),
            alive: sample.tokio_alive_tasks as f64,
        });
        queues.push(BarPoint {
            label,
            value: sample.tokio_queue_depth as f64,
        });
        prev = Some(sample);
    }

    (rss, cpu, vram, tasks, trim_tail(queues))
}

fn align_combined_mem(backend: &[f64], frontend: &[f64]) -> Vec<CombinedMemPoint> {
    let len = backend.len().max(frontend.len());
    let b_pad = len.saturating_sub(backend.len());
    let f_pad = len.saturating_sub(frontend.len());
    (0..len)
        .map(|i| {
            let b = if i >= b_pad { backend[i - b_pad] } else { 0.0 };
            let f = if i >= f_pad { frontend[i - f_pad] } else { 0.0 };
            CombinedMemPoint {
                label: SharedString::from(format!("#{}", i + 1)),
                total_mib: b + f,
                backend_mib: b,
                frontend_mib: f,
            }
        })
        .collect()
}

fn align_combined_cpu(backend: &[f64], frontend: &[f64]) -> Vec<CombinedCpuPoint> {
    let len = backend.len().max(frontend.len());
    let b_pad = len.saturating_sub(backend.len());
    let f_pad = len.saturating_sub(frontend.len());
    (0..len)
        .map(|i| {
            let b = if i >= b_pad { backend[i - b_pad] } else { 0.0 };
            let f = if i >= f_pad { frontend[i - f_pad] } else { 0.0 };
            CombinedCpuPoint {
                label: SharedString::from(format!("#{}", i + 1)),
                backend_pct: b,
                frontend_pct: f,
            }
        })
        .collect()
}

fn trim_tail(mut v: Vec<BarPoint>) -> Vec<BarPoint> {
    if v.len() > BAR_WINDOW {
        let drop_n = v.len() - BAR_WINDOW;
        v.drain(..drop_n);
    }
    v
}

fn format_report(state: &ResourceMonitorState) -> String {
    let mut out = String::from("QAQHarness 运行监控快照（总览）\n");
    out.push_str("\n[后端 Daemon / qaqh]\n");
    if let Some(snap) = &state.latest {
        let cur = &snap.current;
        out.push_str(&format!(
            "seq: {} (缓冲 {}/{})\nsource: {:?}\ncpu_cores: {}\nelapsed: {}\ncpu_user_ms: {}\ncpu_sys_ms: {}\nrss: {}\npeak_rss: {}\ncommit: {}\npeak_commit: {}\npage_faults: {}\ntokio_workers: {:?}\ntokio_alive_tasks: {:?}\ntokio_queue_depth: {:?}\n",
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
        ));
        out.push_str("gauges:\n");
        for gauge in &snap.gauges {
            let formatted = if gauge.kind == ResourceGaugeKind::BlobBytes {
                format_bytes(gauge.value)
            } else {
                gauge.value.to_string()
            };
            out.push_str(&format!("  {}: {}\n", gauge_label(gauge.kind), formatted));
        }
    } else {
        out.push_str("暂无后端样本\n");
    }

    out.push_str("\n[前端 Desktop / qaqh-gpui]\n");
    out.push_str(&format!(
        "renderer_backend: {}\ngpu_adapter: {}\ngpu_driver: {} {}\nsoftware_emulated: {}\n",
        frontend_probe::renderer_backend_label(),
        if state.gpu_info.adapter_name.is_empty() {
            "—"
        } else {
            &state.gpu_info.adapter_name
        },
        state.gpu_info.driver_name,
        state.gpu_info.driver_info,
        state.gpu_info.is_software_emulated,
    ));
    if let Some(fe) = state.frontend_history.back() {
        out.push_str(&format!(
            "seq: {} (缓冲 {}/{})\nelapsed: {}\ncpu_user_ms: {}\ncpu_sys_ms: {}\nrss: {}\npeak_rss: {}\ncommit: {}\npeak_commit: {}\npage_faults: {}\ntokio_workers: {}\ntokio_alive_tasks: {}\ntokio_queue_depth: {}\n",
            fe.seq,
            state.frontend_history.len(),
            FRONTEND_RING_CAPACITY,
            format_duration_ms(fe.elapsed_ms),
            fe.user_cpu_ms,
            fe.sys_cpu_ms,
            format_bytes(fe.rss_bytes),
            format_bytes(fe.peak_rss_bytes),
            format_bytes(fe.commit_bytes),
            format_bytes(fe.peak_commit_bytes),
            fe.page_faults,
            fe.tokio_workers,
            fe.tokio_alive_tasks,
            fe.tokio_queue_depth,
        ));
        if let Some(v) = fe.vram {
            out.push_str(&format!(
                "vram_local: {} / budget {} (total {})\nvram_shared: {} / budget {} (total {})\n",
                format_bytes(v.local_used_bytes),
                format_bytes(v.local_budget_bytes),
                format_bytes(v.dedicated_total_bytes),
                format_bytes(v.shared_used_bytes),
                format_bytes(v.shared_budget_bytes),
                format_bytes(v.shared_total_bytes),
            ));
        } else {
            out.push_str("vram: 不可用（仅 Windows DXGI 提供）\n");
        }
        let c = fe.caches;
        out.push_str(&format!(
            "caches:\n  blob: {}/{} ({}/{})\n  image: {}/{} ({}/{})\n  highlight: {}/{} ({}/{})\n  markdown_split: {}/{} ({}/{})\n  backdrop: {}/{}\n  stores: {}\n  shell_tabs: {}\n  session_subs: {}\n",
            c.blob_entries,
            qaqh_gpui_session::blob_cache::MAX_BLOB_CACHE_ENTRIES,
            format_bytes(c.blob_bytes as u64),
            format_bytes(qaqh_gpui_session::blob_cache::MAX_BLOB_CACHE_BYTES as u64),
            c.image_entries,
            qaqh_gpui_render::media::MAX_IMAGE_CACHE_ENTRIES,
            format_bytes(c.image_bytes as u64),
            format_bytes(qaqh_gpui_render::media::MAX_IMAGE_CACHE_BYTES as u64),
            c.highlight_entries,
            qaqh_gpui_render::highlight::HIGHLIGHT_CACHE_MAX_ENTRIES,
            format_bytes(c.highlight_bytes as u64),
            format_bytes(qaqh_gpui_render::highlight::HIGHLIGHT_CACHE_MAX_BYTES as u64),
            c.split_entries,
            qaqh_gpui_session::sealed_row::SEALED_SPLIT_CACHE_MAX_ENTRIES,
            format_bytes(c.split_bytes as u64),
            format_bytes(qaqh_gpui_session::sealed_row::SEALED_SPLIT_CACHE_MAX_BYTES as u64),
            c.backdrop_entries,
            qaqh_gpui_kit::backdrop::MAX_CACHE_ENTRIES,
            c.stores_count,
            c.shell_tabs_count,
            c.session_subs_count,
        ));
    } else {
        out.push_str("暂无前端样本\n");
    }
    out
}

fn section_title(title: &'static str, meta: String, t: &Palette) -> AnyElement {
    div()
        .pt_2()
        .pb_1()
        .border_b_1()
        .border_color(t.border_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text)
                .child(title),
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

fn kpi_tile(
    label: &'static str,
    value: String,
    meta: String,
    accent: Hsla,
    t: &Palette,
) -> AnyElement {
    card(t)
        .flex_1()
        .min_w(px(160.))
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
            .h(px(164.))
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
            .h(px(164.))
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
                            format!("{v:.1} MiB ({:.1}%)", ratio * 100.0).into()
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

fn kv_chip(label: &'static str, value: String, t: &Palette) -> AnyElement {
    div()
        .min_w(px(152.))
        .flex_1()
        .px_2p5()
        .py_1p5()
        .rounded(px(RADIUS_CHIP))
        .bg(t.surface_subtle)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().text_xs().text_color(t.dim).child(label))
        .child(
            div()
                .font_family(qaqh_gpui_kit::fonts::mono_font_family())
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text)
                .truncate()
                .child(value),
        )
        .into_any_element()
}

fn icon_action(
    id: &'static str,
    icon: IconName,
    tip: &'static str,
    t: &Palette,
    on_click: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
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

pub fn render(
    daemon: &mut DaemonStore,
    window: &mut Window,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let specs = window.gpu_specs();
    daemon.monitor.set_gpui_specs(specs);
    if daemon.monitor.frontend_history.is_empty() {
        daemon.capture_frontend_sample();
    }

    let state = &daemon.monitor;
    let fe_cores = frontend_probe::cpu_cores();
    let be_cores = state.latest.as_ref().map(|s| s.cpu_cores).unwrap_or(fe_cores);

    let live_color = if state.error.is_some() {
        t.warn
    } else if state.paused {
        t.dim
    } else {
        t.ok
    };
    let status_label = if state.error.is_some() {
        "后端异常"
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
                if !daemon.monitor.paused {
                    daemon.capture_frontend_sample();
                }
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
                    daemon.capture_frontend_sample();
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
            "复制总览监控快照",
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
            ResourceSampleSource::Unavailable => "后端无分配器",
        })
        .unwrap_or("mimalloc");
    let be_cap = state.latest.as_ref().map(|s| s.ring_capacity).unwrap_or(120);
    let window_meta = format!(
        "{} 核 · 后端 {}/{} · 前端 {}/{}",
        fe_cores,
        state.history.len(),
        be_cap,
        state.frontend_history.len(),
        FRONTEND_RING_CAPACITY
    );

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
                .child(pill(frontend_probe::renderer_backend_short(), t.accent, t))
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

    let error_banner = state.error.as_ref().map(|error| {
        card(t)
            .p_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .text_xs()
                    .text_color(t.warn)
                    .child(format!("后端快照暂不可用（前端与 GPU 仍在本地采样）：{error}")),
            )
            .child(button(
                cx,
                BtnKind::Soft,
                "monitor-retry",
                "重试后端",
                t,
                cx.listener(|daemon, _, _, cx| {
                    let tx = daemon.requests.clone();
                    daemon.monitor.open(&tx);
                    daemon.capture_frontend_sample();
                    cx.notify();
                }),
            ))
    });

    let (be_rss_vec, be_cpu_vec, be_task_pts, be_queue_bars, be_fault_bars) =
        build_backend_series(&state.history, be_cores);
    let (fe_rss_vec, fe_cpu_vec, fe_vram_pts, fe_task_pts, fe_queue_bars) =
        build_frontend_series(&state.frontend_history, fe_cores);

    let be_cur = state.latest.as_ref().map(|s| &s.current);
    let fe_cur = state.frontend_history.back();

    let be_rss = be_cur.and_then(|c| c.rss_bytes).unwrap_or(0);
    let fe_rss = fe_cur.map(|c| c.rss_bytes).unwrap_or(0);
    let total_rss = be_rss.saturating_add(fe_rss);

    let be_commit = be_cur.and_then(|c| c.commit_bytes).unwrap_or(0);
    let fe_commit = fe_cur.map(|c| c.commit_bytes).unwrap_or(0);
    let total_commit = be_commit.saturating_add(fe_commit);

    let be_cpu_pct = be_cpu_vec.last().copied().unwrap_or(0.0);
    let fe_cpu_pct = fe_cpu_vec.last().copied().unwrap_or(0.0);
    let total_cpu_pct = (be_cpu_pct + fe_cpu_pct).clamp(0.0, 100.0);

    let vram_cur = fe_cur.and_then(|c| c.vram);
    let (vram_value, vram_meta) = match vram_cur {
        Some(v) => (
            format_bytes(v.local_used_bytes),
            format!(
                "预算 {} · 共享 {}",
                format_bytes(v.local_budget_bytes),
                format_bytes(v.shared_used_bytes)
            ),
        ),
        None => ("—".to_owned(), "非 Windows DXGI 不可用".to_owned()),
    };

    // Row 1: Combined Overview KPI Strip
    let kpi_row = div()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(kpi_tile(
            "总 RSS 常驻内存",
            format_bytes(total_rss),
            format!("后端 {} · 前端 {}", format_bytes(be_rss), format_bytes(fe_rss)),
            t.accent,
            t,
        ))
        .child(kpi_tile(
            "总 Commit 提交内存",
            format_bytes(total_commit),
            format!(
                "后端 {} · 前端 {}",
                format_bytes(be_commit),
                format_bytes(fe_commit)
            ),
            t.dim,
            t,
        ))
        .child(kpi_tile(
            "总进程 CPU",
            format!("{total_cpu_pct:.1}%"),
            format!("后端 {be_cpu_pct:.1}% · 前端 {fe_cpu_pct:.1}%"),
            t.ok,
            t,
        ))
        .child(kpi_tile(
            "前端 GPU 显存",
            vram_value,
            vram_meta,
            t.warn,
            t,
        ));

    // Row 2: Combined RSS Trend AreaChart
    let mem_pts = align_combined_mem(&be_rss_vec, &fe_rss_vec);
    let mem_chart = AreaChart::new(mem_pts)
        .id("monitor-chart-memory")
        .appear(false)
        .x(|d| d.label.clone())
        .y(|d| d.total_mib)
        .name("总 RSS")
        .stroke(t.accent)
        .fill(soft(t.accent, 0.14))
        .natural()
        .y(|d| d.backend_mib)
        .name("后端 RSS")
        .stroke(t.ok)
        .fill(soft(t.ok, 0.18))
        .natural()
        .y(|d| d.frontend_mib)
        .name("前端 RSS")
        .stroke(t.warn)
        .fill(soft(t.warn, 0.22))
        .natural()
        .y_axis(true)
        .y_tick_count(4)
        .y_tick_format(|v| format!("{v:.0}M"))
        .x_tick_count(5)
        .grid(true)
        .tooltip_value(|_, _, v| format!("{v:.1} MiB").into());
    let mem_card = chart_card(
        "内存占用趋势（后端 vs 前端 RSS）",
        format!(
            "当前合计 {} · 后端峰值 {} · 前端峰值 {}",
            format_bytes(total_rss),
            be_cur
                .and_then(|c| c.peak_rss_bytes)
                .map(format_bytes)
                .unwrap_or_else(|| "—".into()),
            fe_cur
                .map(|c| format_bytes(c.peak_rss_bytes))
                .unwrap_or_else(|| "—".into())
        ),
        vec![("总 RSS", t.accent), ("后端 RSS", t.ok), ("前端 RSS", t.warn)],
        200.0,
        mem_chart.into_any_element(),
        t,
    );

    // Row 3: Combined CPU Trend AreaChart
    let cpu_pts = align_combined_cpu(&be_cpu_vec, &fe_cpu_vec);
    let cpu_chart = AreaChart::new(cpu_pts)
        .id("monitor-chart-cpu")
        .appear(false)
        .x(|d| d.label.clone())
        .y(|d| d.backend_pct)
        .name("后端 CPU")
        .stroke(t.ok)
        .fill(soft(t.ok, 0.20))
        .natural()
        .y(|d| d.frontend_pct)
        .name("前端 CPU")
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
        "进程 CPU 利用率（后端 vs 前端）",
        format!("按相邻采样差分除以 {} 逻辑核", fe_cores),
        vec![("后端 CPU", t.ok), ("前端 CPU", t.warn)],
        176.0,
        cpu_chart.into_any_element(),
        t,
    );

    // Row 4: GPU VRAM Trend + Combined Memory Donut
    let vram_card = if !fe_vram_pts.is_empty() {
        let vram_sub = match vram_cur {
            Some(v) => format!(
                "{} · 专用总量 {} · 共享预算 {}",
                if state.gpu_info.adapter_name.is_empty() {
                    "当前适配器"
                } else {
                    &state.gpu_info.adapter_name
                },
                format_bytes(v.dedicated_total_bytes),
                format_bytes(v.shared_budget_bytes),
            ),
            None => "DXGI 进程显存".to_owned(),
        };
        let vram_chart = AreaChart::new(fe_vram_pts)
            .id("monitor-chart-vram")
            .appear(false)
            .x(|d| d.label.clone())
            .y(|d| d.local_mib)
            .name("Dedicated")
            .stroke(t.warn)
            .fill(soft(t.warn, 0.24))
            .natural()
            .y(|d| d.shared_mib)
            .name("Shared")
            .stroke(t.dim)
            .fill(soft(t.dim, 0.16))
            .natural()
            .y_axis(true)
            .y_tick_count(4)
            .y_tick_format(|v| format!("{v:.0}M"))
            .x_tick_count(4)
            .grid(true)
            .tooltip_value(|_, _, v| format!("{v:.1} MiB").into());
        chart_card(
            "前端 GPU 显存趋势（Local vs Shared）",
            vram_sub,
            vec![("Dedicated", t.warn), ("Shared", t.dim)],
            164.0,
            vram_chart.into_any_element(),
            t,
        )
    } else {
        card(t)
            .flex_1()
            .min_w(px(0.))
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
                    .child("前端 GPU 显存趋势（Local vs Shared）"),
            )
            .child(
                div()
                    .flex_1()
                    .h(px(164.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(t.faint)
                    .child("当前平台暂未提供 DXGI 进程级显存读数"),
            )
            .into_any_element()
    };

    let mem_slices = vec![
        SlicePoint {
            label: "后端 Daemon RSS".into(),
            value: bytes_to_mib(be_rss) as f32,
            color: t.ok,
        },
        SlicePoint {
            label: "前端 Desktop RSS".into(),
            value: bytes_to_mib(fe_rss) as f32,
            color: t.accent,
        },
        SlicePoint {
            label: "前端 Dedicated 显存".into(),
            value: vram_cur
                .map(|v| bytes_to_mib(v.local_used_bytes) as f32)
                .unwrap_or(0.0),
            color: t.warn,
        },
    ];
    let mem_donut = donut_card(
        "monitor-pie-overview",
        "总内存构成占比",
        "后端 RSS / 前端 RSS / 前端 Dedicated 显存".to_owned(),
        mem_slices,
        "等待采集首帧内存样本",
        t,
    );
    let gpu_overview_row = div().flex().gap_3().child(vram_card).child(mem_donut);

    let mut root = div()
        .flex()
        .flex_col()
        .gap_4()
        .child(header)
        .children(error_banner)
        .child(kpi_row)
        .child(mem_card)
        .child(cpu_card)
        .child(gpu_overview_row);

    // Section: Backend Daemon (qaqh)
    if let Some(snap) = &state.latest {
        let cur = &snap.current;
        let blob_bytes = gauge_value(&snap.gauges, ResourceGaugeKind::BlobBytes);
        root = root.child(section_title(
            "后端 Daemon（qaqh）",
            format!(
                "RSS {} · Commit {} · 运行 {}",
                cur.rss_bytes.map(format_bytes).unwrap_or_else(|| "—".into()),
                cur.commit_bytes
                    .map(format_bytes)
                    .unwrap_or_else(|| "—".into()),
                format_duration_ms(cur.elapsed_ms)
            ),
            t,
        ));

        let be_task_chart = LineChart::new(be_task_pts)
            .id("monitor-chart-be-tasks")
            .appear(false)
            .x(|d| d.label.clone())
            .y(|d| d.alive)
            .name("存活任务")
            .stroke(t.ok)
            .dot()
            .natural()
            .y_axis(true)
            .y_tick_count(4)
            .x_tick_count(4)
            .grid(true)
            .tooltip_value(|_, v| format!("{v:.0}").into());
        let be_queue_accent = t.warn;
        let be_queue_chart = BarChart::new(be_queue_bars)
            .id("monitor-chart-be-queue")
            .appear(false)
            .band(|d| d.label.clone())
            .value(|d| d.value)
            .name("全局队列")
            .fill(move |_, _, _, _| soft(be_queue_accent, 0.78))
            .corner_radii(Corners::all(px(3.)))
            .value_axis(true)
            .value_tick_count(4)
            .band_tick_count(4)
            .grid(true)
            .tooltip_value(|_, v| format!("{v:.0}").into());
        root = root.child(
            div()
                .flex()
                .gap_3()
                .child(chart_card(
                    "后端 Tokio 存活任务",
                    format!("Worker 线程数 {}", cur.tokio_workers.unwrap_or(0)),
                    vec![("任务", t.ok)],
                    150.0,
                    be_task_chart.into_any_element(),
                    t,
                ))
                .child(chart_card(
                    "后端 Tokio 全局队列深度",
                    format!("最近 {BAR_WINDOW} 次采样"),
                    vec![("排队", t.warn)],
                    150.0,
                    be_queue_chart.into_any_element(),
                    t,
                )),
        );

        let fault_accent = t.tonal_fg;
        let fault_chart = BarChart::new(be_fault_bars)
            .id("monitor-chart-be-faults")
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
            .id("monitor-chart-be-gauges")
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

        root = root.child(
            div()
                .flex()
                .gap_3()
                .child(chart_card(
                    "后端缺页中断增量（ΔPage Faults）",
                    format!("累计 {} 次", cur.page_faults.unwrap_or(0)),
                    vec![("缺页", t.tonal_fg)],
                    150.0,
                    fault_chart.into_any_element(),
                    t,
                ))
                .child(chart_card(
                    "后端运行域对象计数",
                    format!("Blob 占用 {}", format_bytes(blob_bytes)),
                    vec![("对象", t.accent)],
                    150.0,
                    gauge_chart.into_any_element(),
                    t,
                )),
        );

        let gauge_cells = snap.gauges.iter().map(|g| {
            let formatted = if g.kind == ResourceGaugeKind::BlobBytes {
                format_bytes(g.value)
            } else {
                g.value.to_string()
            };
            kv_chip(gauge_label(g.kind), formatted, t)
        });
        root = root.child(
            card(t)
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
                        .child("后端精确域读数明细"),
                )
                .child(div().flex().flex_wrap().gap_2().children(gauge_cells)),
        );
    }

    // Section: Frontend Desktop (qaqh-gpui)
    if let Some(fe) = fe_cur {
        root = root.child(section_title(
            "前端 Desktop（qaqh-gpui）",
            format!(
                "RSS {} · Commit {} · 运行 {}",
                format_bytes(fe.rss_bytes),
                format_bytes(fe.commit_bytes),
                format_duration_ms(fe.elapsed_ms)
            ),
            t,
        ));

        let gpu = &state.gpu_info;
        let mode_label = if gpu.is_software_emulated {
            "软件模拟（WARP/CPU）"
        } else {
            "硬件加速"
        };
        let driver_text = if gpu.driver_info.is_empty() {
            gpu.driver_name.clone()
        } else {
            format!("{} · {}", gpu.driver_name, gpu.driver_info)
        };
        let gpu_chips = vec![
            kv_chip(
                "渲染后端",
                frontend_probe::renderer_backend_label().to_owned(),
                t,
            ),
            kv_chip(
                "显卡设备",
                if gpu.adapter_name.is_empty() {
                    "—".to_owned()
                } else {
                    gpu.adapter_name.clone()
                },
                t,
            ),
            kv_chip(
                "驱动信息",
                if driver_text.trim().is_empty() {
                    "—".to_owned()
                } else {
                    driver_text
                },
                t,
            ),
            kv_chip("加速模式", mode_label.to_owned(), t),
            kv_chip(
                "专用显存（进程/预算）",
                fe.vram
                    .map(|v| {
                        format!(
                            "{} / {}",
                            format_bytes(v.local_used_bytes),
                            format_bytes(v.local_budget_bytes)
                        )
                    })
                    .unwrap_or_else(|| "—".into()),
                t,
            ),
            kv_chip(
                "专用显存总量",
                fe.vram
                    .map(|v| format_bytes(v.dedicated_total_bytes))
                    .unwrap_or_else(|| "—".into()),
                t,
            ),
            kv_chip(
                "共享显存（进程/预算）",
                fe.vram
                    .map(|v| {
                        format!(
                            "{} / {}",
                            format_bytes(v.shared_used_bytes),
                            format_bytes(v.shared_budget_bytes)
                        )
                    })
                    .unwrap_or_else(|| "—".into()),
                t,
            ),
            kv_chip(
                "前端累计缺页",
                fe.page_faults.to_string(),
                t,
            ),
        ];
        root = root.child(
            card(t)
                .p_3p5()
                .rounded(px(RADIUS_CARD))
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text)
                                .child("前端渲染管线与 GPU"),
                        )
                        .child(pill(
                            mode_label,
                            if gpu.is_software_emulated {
                                t.warn
                            } else {
                                t.ok
                            },
                            t,
                        )),
                )
                .child(div().flex().flex_wrap().gap_2().children(gpu_chips)),
        );

        let fe_task_chart = LineChart::new(fe_task_pts)
            .id("monitor-chart-fe-tasks")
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
        let fe_queue_accent = t.warn;
        let fe_queue_chart = BarChart::new(fe_queue_bars)
            .id("monitor-chart-fe-queue")
            .appear(false)
            .band(|d| d.label.clone())
            .value(|d| d.value)
            .name("全局队列")
            .fill(move |_, _, _, _| soft(fe_queue_accent, 0.78))
            .corner_radii(Corners::all(px(3.)))
            .value_axis(true)
            .value_tick_count(4)
            .band_tick_count(4)
            .grid(true)
            .tooltip_value(|_, v| format!("{v:.0}").into());
        root = root.child(
            div()
                .flex()
                .gap_3()
                .child(chart_card(
                    "前端 Tokio 存活任务（qaqh-client）",
                    format!("Worker 线程数 {}", fe.tokio_workers),
                    vec![("任务", t.accent)],
                    148.0,
                    fe_task_chart.into_any_element(),
                    t,
                ))
                .child(chart_card(
                    "前端 Tokio 全局队列深度",
                    format!("最近 {BAR_WINDOW} 次采样"),
                    vec![("排队", t.warn)],
                    148.0,
                    fe_queue_chart.into_any_element(),
                    t,
                )),
        );

        let c = fe.caches;
        let cache_chips = vec![
            kv_chip(
                "Blob 缓存",
                format!(
                    "{}/{} · {}",
                    c.blob_entries,
                    qaqh_gpui_session::blob_cache::MAX_BLOB_CACHE_ENTRIES,
                    format_bytes(c.blob_bytes as u64)
                ),
                t,
            ),
            kv_chip(
                "图片解码缓存",
                format!(
                    "{}/{} · {}",
                    c.image_entries,
                    qaqh_gpui_render::media::MAX_IMAGE_CACHE_ENTRIES,
                    format_bytes(c.image_bytes as u64)
                ),
                t,
            ),
            kv_chip(
                "代码高亮缓存",
                format!(
                    "{}/{} · {}",
                    c.highlight_entries,
                    qaqh_gpui_render::highlight::HIGHLIGHT_CACHE_MAX_ENTRIES,
                    format_bytes(c.highlight_bytes as u64)
                ),
                t,
            ),
            kv_chip(
                "Markdown 切分缓存",
                format!(
                    "{}/{} · {}",
                    c.split_entries,
                    qaqh_gpui_session::sealed_row::SEALED_SPLIT_CACHE_MAX_ENTRIES,
                    format_bytes(c.split_bytes as u64)
                ),
                t,
            ),
            kv_chip(
                "背景贴图缓存",
                format!(
                    "{}/{}",
                    c.backdrop_entries,
                    qaqh_gpui_kit::backdrop::MAX_CACHE_ENTRIES
                ),
                t,
            ),
            kv_chip("驻留会话 Store", c.stores_count.to_string(), t),
            kv_chip("Shell 标签", c.shell_tabs_count.to_string(), t),
            kv_chip("事件订阅", c.session_subs_count.to_string(), t),
        ];
        root = root.child(
            card(t)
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
                        .child("前端缓存与对象占用"),
                )
                .child(div().flex().flex_wrap().gap_2().children(cache_chips)),
        );
    }

    root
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
    fn build_backend_series_computes_fault_deltas_and_trims_bar_window() {
        let mut hist = VecDeque::new();
        for seq in 1..=30 {
            hist.push_back(sample(seq, seq * 1000, seq * 10, seq * 5));
        }
        let (rss, cpu, tasks, queues, faults) = build_backend_series(&hist, 4);
        assert_eq!(rss.len(), 30);
        assert_eq!(cpu.len(), 30);
        assert_eq!(tasks.len(), 30);
        assert_eq!(queues.len(), BAR_WINDOW);
        assert_eq!(faults.len(), BAR_WINDOW);
        assert!((faults[0].value - 10.0).abs() < 0.01);
    }

    #[test]
    fn align_combined_mem_right_aligns_shorter_series() {
        let aligned = align_combined_mem(&[10.0, 20.0], &[1.0, 2.0, 3.0]);
        assert_eq!(aligned.len(), 3);
        assert!((aligned[0].total_mib - 1.0).abs() < 0.001);
        assert!((aligned[1].backend_mib - 10.0).abs() < 0.001);
        assert!((aligned[2].total_mib - 23.0).abs() < 0.001);
    }
}
