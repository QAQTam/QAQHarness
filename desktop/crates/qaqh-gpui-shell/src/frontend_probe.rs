//! 前端 `qaqh-gpui` 进程、Tokio 运行时、缓存与 GPU/VRAM 观察探针。
//!
//! - 纯本地采集：零后台轮询线程、零协议变更（不修改 `PROTOCOL_FINGERPRINT`）。
//! - 进程指标与后端 `qaqh-core` 同口径，直接调用 `libmimalloc_sys::mi_process_info`。
//! - GPU 显存占用在 Windows 下经 DXGI `IDXGIAdapter3::QueryVideoMemoryInfo` 读取当前进程
//!   Dedicated (Local) 与 Shared (Non-Local) 用量及系统预算；其他平台如实返回 `None`。
//! - 必须在 UI 线程调用 `capture()`（`qaqh-gpui-render::media` 图片缓存为 `thread_local!`）。

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::GpuSpecs;

use crate::daemon::DaemonStore;

pub const FRONTEND_RING_CAPACITY: usize = 120;

/// 当前编译目标的 GPUI 图形渲染后端口径。
pub const fn renderer_backend_label() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Direct3D 11 (DX11) + DirectComposition"
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        "wgpu (Vulkan / GLES)"
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        "Metal"
    }
    #[cfg(target_family = "wasm")]
    {
        "WebGL / WebGPU"
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "macos",
        target_os = "ios",
        target_family = "wasm"
    )))]
    {
        "Unknown"
    }
}

/// 精简标签（用于监控页头部 badge）。
pub const fn renderer_backend_short() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "DX11"
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        "wgpu"
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        "Metal"
    }
    #[cfg(target_family = "wasm")]
    {
        "Web"
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "macos",
        target_os = "ios",
        target_family = "wasm"
    )))]
    {
        "GPU"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VramSnapshot {
    pub local_used_bytes: u64,
    pub local_budget_bytes: u64,
    pub shared_used_bytes: u64,
    pub shared_budget_bytes: u64,
    pub dedicated_total_bytes: u64,
    pub shared_total_bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FrontendGpuInfo {
    pub adapter_name: String,
    pub driver_name: String,
    pub driver_info: String,
    pub is_software_emulated: bool,
    pub from_gpui: bool,
    pub vram: Option<VramSnapshot>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrontendCacheStats {
    pub blob_entries: usize,
    pub blob_bytes: usize,
    pub image_entries: usize,
    pub image_bytes: usize,
    pub highlight_entries: usize,
    pub highlight_bytes: usize,
    pub split_entries: usize,
    pub split_bytes: usize,
    pub backdrop_entries: usize,
    pub stores_count: usize,
    pub shell_tabs_count: usize,
    pub session_subs_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrontendSample {
    pub seq: u64,
    pub ts_ms: u64,
    pub elapsed_ms: u64,
    pub user_cpu_ms: u64,
    pub sys_cpu_ms: u64,
    pub rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub commit_bytes: u64,
    pub peak_commit_bytes: u64,
    pub page_faults: u64,
    pub tokio_workers: u32,
    pub tokio_alive_tasks: u64,
    pub tokio_queue_depth: u64,
    pub vram: Option<VramSnapshot>,
    pub caches: FrontendCacheStats,
}

pub fn cpu_cores() -> u16 {
    std::thread::available_parallelism()
        .map(|n| u16::try_from(n.get()).unwrap_or(u16::MAX))
        .unwrap_or(1)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

pub fn capture(
    seq: u64,
    daemon: &DaemonStore,
    gpui_specs: Option<&GpuSpecs>,
) -> (FrontendSample, FrontendGpuInfo) {
    let (
        elapsed_ms,
        user_cpu_ms,
        sys_cpu_ms,
        rss_bytes,
        peak_rss_bytes,
        commit_bytes,
        peak_commit_bytes,
        page_faults,
    ) = capture_process_metrics();
    let (tokio_workers, tokio_alive_tasks, tokio_queue_depth) = capture_tokio_metrics();

    let (image_entries, image_bytes) = qaqh_gpui_render::media::image_cache_stats();
    let (highlight_entries, highlight_bytes) = qaqh_gpui_render::highlight::highlight_cache_stats();
    let (split_entries, split_bytes) = qaqh_gpui_session::sealed_row::split_cache_stats();
    let backdrop_entries = qaqh_gpui_kit::backdrop::cache_len();

    let caches = FrontendCacheStats {
        blob_entries: daemon.blobs.len(),
        blob_bytes: daemon.blobs.resident_bytes(),
        image_entries,
        image_bytes,
        highlight_entries,
        highlight_bytes,
        split_entries,
        split_bytes,
        backdrop_entries,
        stores_count: daemon.stores.len(),
        shell_tabs_count: daemon.shell_tabs.len(),
        session_subs_count: daemon.session_subs.len(),
    };

    let mut gpu_info = capture_gpu_info(gpui_specs);
    let vram = gpu_info.vram;
    if let Some(specs) = gpui_specs {
        gpu_info.adapter_name = specs.device_name.clone();
        gpu_info.driver_name = specs.driver_name.clone();
        gpu_info.driver_info = specs.driver_info.clone();
        gpu_info.is_software_emulated = specs.is_software_emulated;
        gpu_info.from_gpui = true;
    }

    let sample = FrontendSample {
        seq,
        ts_ms: now_ms(),
        elapsed_ms,
        user_cpu_ms,
        sys_cpu_ms,
        rss_bytes,
        peak_rss_bytes,
        commit_bytes,
        peak_commit_bytes,
        page_faults,
        tokio_workers,
        tokio_alive_tasks,
        tokio_queue_depth,
        vram,
        caches,
    };
    (sample, gpu_info)
}

#[allow(unsafe_code)]
fn capture_process_metrics() -> (u64, u64, u64, u64, u64, u64, u64, u64) {
    let mut elapsed_msecs: usize = 0;
    let mut user_msecs: usize = 0;
    let mut system_msecs: usize = 0;
    let mut current_rss: usize = 0;
    let mut peak_rss: usize = 0;
    let mut current_commit: usize = 0;
    let mut peak_commit: usize = 0;
    let mut page_faults: usize = 0;
    // SAFETY: all out-pointers refer to initialized local `usize` variables valid for the call.
    unsafe {
        libmimalloc_sys::mi_process_info(
            &mut elapsed_msecs,
            &mut user_msecs,
            &mut system_msecs,
            &mut current_rss,
            &mut peak_rss,
            &mut current_commit,
            &mut peak_commit,
            &mut page_faults,
        );
    }
    (
        elapsed_msecs as u64,
        user_msecs as u64,
        system_msecs as u64,
        current_rss as u64,
        peak_rss as u64,
        current_commit as u64,
        peak_commit as u64,
        page_faults as u64,
    )
}

fn capture_tokio_metrics() -> (u32, u64, u64) {
    let metrics = qaqh_client::runtime_handle().metrics();
    (
        u32::try_from(metrics.num_workers()).unwrap_or(u32::MAX),
        metrics.num_alive_tasks() as u64,
        metrics.global_queue_depth() as u64,
    )
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn capture_gpu_info(gpui_specs: Option<&GpuSpecs>) -> FrontendGpuInfo {
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
        DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter1,
        IDXGIAdapter3, IDXGIFactory1,
    };
    use windows::core::Interface;

    let preferred_name = gpui_specs.map(|s| s.device_name.trim()).filter(|s| !s.is_empty());

    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return FrontendGpuInfo::default();
    };

    let mut fallback: Option<(IDXGIAdapter1, windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1, String)> =
        None;
    let mut chosen: Option<(IDXGIAdapter1, windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1, String)> =
        None;

    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index = index.saturating_add(1);
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        let name = String::from_utf16_lossy(&desc.Description)
            .trim_matches('\0')
            .to_owned();
        if let Some(target) = preferred_name
            && name.eq_ignore_ascii_case(target)
        {
            chosen = Some((adapter, desc, name));
            break;
        }
        let is_sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
        if fallback.is_none() || (!is_sw && fallback.as_ref().is_some_and(|(_, d, _)| (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0)) {
            fallback = Some((adapter, desc, name));
        }
    }

    let Some((adapter, desc, name)) = chosen.or(fallback) else {
        return FrontendGpuInfo::default();
    };

    let is_sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
    let vram = adapter.cast::<IDXGIAdapter3>().ok().and_then(|adapter3| {
        let mut local = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: `local` and `shared` are valid initialized out-structs for node 0.
        let local_ok = unsafe {
            adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut local)
        }
        .is_ok();
        let shared_ok = unsafe {
            adapter3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
        }
        .is_ok();
        if !local_ok && !shared_ok {
            return None;
        }
        Some(VramSnapshot {
            local_used_bytes: if local_ok { local.CurrentUsage } else { 0 },
            local_budget_bytes: if local_ok { local.Budget } else { 0 },
            shared_used_bytes: if shared_ok { shared.CurrentUsage } else { 0 },
            shared_budget_bytes: if shared_ok { shared.Budget } else { 0 },
            dedicated_total_bytes: desc.DedicatedVideoMemory as u64,
            shared_total_bytes: desc.SharedSystemMemory as u64,
        })
    });

    FrontendGpuInfo {
        adapter_name: name,
        driver_name: match desc.VendorId {
            0x10DE => "NVIDIA Corporation".to_owned(),
            0x1002 => "AMD Corporation".to_owned(),
            0x8086 => "Intel Corporation".to_owned(),
            id => format!("Vendor {id:#X}"),
        },
        driver_info: String::new(),
        is_software_emulated: is_sw,
        from_gpui: false,
        vram,
    }
}

#[cfg(not(target_os = "windows"))]
fn capture_gpu_info(_gpui_specs: Option<&GpuSpecs>) -> FrontendGpuInfo {
    FrontendGpuInfo::default()
}
