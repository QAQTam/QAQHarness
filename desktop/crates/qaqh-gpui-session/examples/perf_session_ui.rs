//! 本机校准基准（Desktop · Terminal Emulator & SharedBlobCache）：
//! 1. 测量 160x48 虚拟终端（7,680 格）在 ANSI 彩色构建日志下的 `feed` + `render_snapshot` 耗时与分配；
//! 2. 测量 `SharedBlobCache` 热点命中与突增淘汰（暴露双 HashMap + stamp VecDeque + Mutex 写放大）。

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_gpui_kit::settings::TerminalScheme;
use qaqh_gpui_kit::theme::{Appearance, Palette, ThemePreset, terminal_palette};
use qaqh_gpui_session::blob_cache::SharedBlobCache;
use qaqh_gpui_session::terminal::{RenderCell, TerminalEmulator};
use qaqh_protocol::ContentHash;

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 仅透传 `std::alloc::System` 并记录原子计数，不改变分配语义。
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 遵守 `GlobalAlloc::alloc` 契约。
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 指针与布局由 `System::alloc` 返回。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: 遵守 `GlobalAlloc::realloc` 契约。
        let out = unsafe { System.realloc(ptr, layout, new_size) };
        if !out.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
        }
        out
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn measure<F: FnMut()>(name: &str, iters: usize, mut f: F) {
    for _ in 0..(iters / 20).max(5) {
        f();
    }
    let a0 = ALLOC_COUNT.load(Ordering::Relaxed);
    let b0 = ALLOC_BYTES.load(Ordering::Relaxed);
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    let elapsed = t0.elapsed();
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - a0;
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed) - b0;
    let ns_op = elapsed.as_nanos() as f64 / iters as f64;
    let us_op = ns_op / 1000.0;
    println!(
        "{name:<42} | {us_op:>9.2} us/op | {:>6.2} allocs/op | {:>9.0} B/op",
        allocs as f64 / iters as f64,
        bytes as f64 / iters as f64
    );
}

fn make_hash(i: usize) -> ContentHash {
    let mut raw = [0u8; 32];
    raw[..8].copy_from_slice(&(i as u64).to_le_bytes());
    raw[8..16].copy_from_slice(&((i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)).to_le_bytes());
    ContentHash::from_bytes(raw)
}

fn main() {
    println!("=== [Desktop · Session UI] Terminal Snapshot & BlobCache Baseline ===");
    println!(
        "  size_of::<RenderCell>() = {} B (160x48 = {} KiB per snapshot)",
        std::mem::size_of::<RenderCell>(),
        std::mem::size_of::<RenderCell>() * 160 * 48 / 1024
    );

    let palette = Palette::for_appearance(Appearance::Dark, ThemePreset::WarmPaper);
    let term_palette = terminal_palette(TerminalScheme::TokyoNight, &palette);

    let mut emu = TerminalEmulator::new(160, 48, 2000);
    // 填满 60 行含 ANSI 256色 + TrueColor 的真实 cargo build / grep 输出
    let mut ansi_stream = String::with_capacity(16 * 1024);
    for i in 0..60 {
        ansi_stream.push_str(&format!(
            "\x1b[1;32m   Compiling\x1b[0m \x1b[38;5;{}mqaqh-crate-{i:02}\x1b[0m v27.0.0 (/home/qaqtam/项目/QAQHarness/core/crates/qaqh-{i:02}) \x1b[38;2;180;200;255m[elapsed 0.{i:02}s]\x1b[0m\r\n",
            (i * 7 + 33) % 216 + 16
        ));
    }
    let _ = emu.feed(ansi_stream.as_bytes());

    // D1a: 终端全屏快照提取（新建缓冲，验证 LUT + 空白格快路径）
    measure("D1a: Terminal render_snapshot (160x48)", 1_000, || {
        let snap = emu.render_snapshot(black_box(&term_palette));
        black_box(snap);
    });

    // D1b: 复用快照缓冲（稳态零堆分配）
    let mut reusable = emu.render_snapshot(&term_palette);
    measure("D1b: Terminal snapshot_into (reused)", 2_000, || {
        emu.render_snapshot_into(black_box(&term_palette), &mut reusable);
        black_box(&reusable.cells);
    });

    // D2: 单行进度刷新 + 复用快照（典型 cargo build 进度条场景）
    let mut tick = 0usize;
    measure("D2: Terminal 1-line feed + reused snap", 1_000, || {
        tick += 1;
        let line = format!(
            "\r\x1b[1;36m    Building\x1b[0m [=========>     ] {tick:04}/1000: qaqh-session(lib)"
        );
        let _ = emu.feed(line.as_bytes());
        emu.render_snapshot_into(black_box(&term_palette), &mut reusable);
        black_box(&reusable.cells);
    });

    // D3: SharedBlobCache 热点命中（暴露 Mutex + SipHash + VecDeque tombstone 周期压缩）
    let cache = SharedBlobCache::default();
    let hashes: Vec<ContentHash> = (0..64).map(make_hash).collect();
    for h in &hashes {
        cache.put(*h, vec![0xAB; 4096]);
    }
    let mut idx = 0usize;
    measure("D3: SharedBlobCache::get (64-item hot)", 100_000, || {
        let got = cache.get(&hashes[idx & 63]);
        idx = idx.wrapping_add(1);
        black_box(got);
    });
}
