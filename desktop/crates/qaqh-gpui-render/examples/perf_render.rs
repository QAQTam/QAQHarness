//! 本机校准基准（Desktop · Render / Highlight / Hash）：
//! 1. 对比当前逐字节 `fnv1a` 与本机硬件 `AES-NI`（无 AVX2 的 Xeon E3-1230 v2 原生支持 `aes`）哈希吞吐；
//! 2. 测量 `highlight_spans` 冷未命中（暴露 `Highlighter::new()` C 解析器重建）与热命中（暴露 `name_style` 串匹配 + `Vec` 重建）开销。

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_gpui_kit::theme::{Appearance, Palette, ThemePreset};
use qaqh_gpui_render::highlight::{fast_hash64, highlight_spans};

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 仅透传 `std::alloc::System` 并记录原子计数，不改变分配器语义。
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

/// 本机硬件 AES-NI 原型哈希（16 字节/步，双路流水隐藏 7-cycle AESENC 延迟；零 AVX2 依赖）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "aes,sse4.1")]
unsafe fn aesni_hash64(bytes: &[u8]) -> u64 {
    use std::arch::x86_64::*;

    let seed = _mm_set_epi64x(
        0x9e37_79b9_7f4a_7c15u64 as i64,
        bytes.len() as i64 ^ 0x517c_c1b7_2722_0a95u64 as i64,
    );
    let mut s0 = seed;
    let mut s1 = _mm_aesenc_si128(seed, _mm_set1_epi32(0x27d4_eb2f));

    let mut chunks = bytes.chunks_exact(32);
    for chunk in &mut chunks {
        // SAFETY: `chunks_exact(32)` 保证至少 32 字节可读；`_mm_loadu_si128` 允许任意对齐。
        unsafe {
            let v0 = _mm_loadu_si128(chunk.as_ptr().cast::<__m128i>());
            let v1 = _mm_loadu_si128(chunk.as_ptr().add(16).cast::<__m128i>());
            s0 = _mm_aesenc_si128(s0, v0);
            s1 = _mm_aesenc_si128(s1, v1);
        }
    }
    let rem = chunks.remainder();
    let mut rem_chunks = rem.chunks_exact(16);
    for chunk in &mut rem_chunks {
        // SAFETY: `chunks_exact(16)` 保证 16 字节可读。
        unsafe {
            let v = _mm_loadu_si128(chunk.as_ptr().cast::<__m128i>());
            s0 = _mm_aesenc_si128(s0, v);
        }
    }
    let tail = rem_chunks.remainder();
    if !tail.is_empty() {
        let mut pad = [0u8; 16];
        pad[..tail.len()].copy_from_slice(tail);
        // SAFETY: `pad` 为 16 字节栈数组。
        let v = unsafe { _mm_loadu_si128(pad.as_ptr().cast::<__m128i>()) };
        s1 = _mm_aesenc_si128(s1, v);
    }

    let mix = _mm_aesenc_si128(s0, s1);
    let fin = _mm_aesenc_si128(mix, seed);
    _mm_cvtsi128_si64(fin) as u64
}

fn measure<F: FnMut()>(name: &str, iters: usize, bytes_per_iter: usize, mut f: F) {
    for _ in 0..(iters / 20).max(3) {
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
    if bytes_per_iter > 0 {
        let mb_s = (bytes_per_iter as f64 * iters as f64)
            / (elapsed.as_secs_f64() * 1024.0 * 1024.0);
        println!(
            "{name:<40} | {ns_op:>9.1} ns/op | {mb_s:>8.1} MiB/s | {:>5.2} allocs/op | {:>7.0} B/op",
            allocs as f64 / iters as f64,
            bytes as f64 / iters as f64
        );
    } else {
        println!(
            "{name:<40} | {ns_op:>9.1} ns/op |       -       | {:>5.2} allocs/op | {:>7.0} B/op",
            allocs as f64 / iters as f64,
            bytes as f64 / iters as f64
        );
    }
}

fn main() {
    println!("=== [Desktop · Render] Hashing (FNV-1a vs Ivy Bridge AES-NI) & Tree-sitter Highlight ===");
    let doc_16k = "pub fn compute_hot_loop(items: &[u64], seed: u64) -> u64 { items.iter().fold(seed, |a, b| a.wrapping_mul(31) ^ b) }\n"
        .repeat(140);

    measure("R1a: fast_hash64 (prod AES-NI/SWAR)", 200_000, doc_16k.len(), || {
        black_box(fast_hash64(black_box(&doc_16k)));
    });

    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("aes") && std::is_x86_feature_detected!("sse4.1") {
        measure(
            "R1b: AES-NI 2-lane hash (16KiB, host)",
            200_000,
            doc_16k.len(),
            || {
                // SAFETY: 已通过 `is_x86_feature_detected!("aes")` 与 `"sse4.1"` 检测。
                let h = unsafe { aesni_hash64(black_box(doc_16k.as_bytes())) };
                black_box(h);
            },
        );
    }

    let palette = Palette::for_appearance(Appearance::Dark, ThemePreset::WarmPaper);
    let sample_rs = r#"use std::collections::HashMap;
use std::sync::Arc;

/// Simulate a realistic Rust snippet rendered inside a Markdown code block.
pub struct RingBuffer<T> {
    slots: Vec<Option<T>>,
    head: usize,
    tail: usize,
}

impl<T> RingBuffer<T> {
    pub fn with_capacity(cap: usize) -> Self {
        let mut slots = Vec::with_capacity(cap);
        for _ in 0..cap {
            slots.push(None);
        }
        Self { slots, head: 0, tail: 0 }
    }

    pub fn push(&mut self, value: T) -> Option<T> {
        let prev = self.slots[self.tail].replace(value);
        self.tail = (self.tail + 1) % self.slots.len();
        prev
    }
}
"#
    .repeat(4);

    // 预热 grammar 编译（排除一次性 grammar 加载）
    let warm_spans = highlight_spans(&sample_rs, Some("rust"), &palette);
    println!(
        "  sample_rs = {} B, tokens = {}, size_of::<(Range<usize>, usize)> = {} B (vs PackedRun = 8 B)",
        sample_rs.len(),
        warm_spans.len(),
        std::mem::size_of::<(std::ops::Range<usize>, usize)>()
    );

    // R2: 热缓存命中（每帧渲染都会触发：fnv1a + Mutex + LRU touch + name_style 串匹配 + Vec 分配）
    measure("R2: highlight_spans (cache HIT)", 5_000, sample_rs.len(), || {
        let spans = highlight_spans(black_box(&sample_rs), Some("rust"), &palette);
        black_box(spans);
    });

    // R3: 流式代码增长（每帧末尾追加新行 -> cache MISS，触发 Highlighter::new() 重建 C Parser）
    let mut variants: Vec<String> = (0..60)
        .map(|i| format!("{sample_rs}\n// streaming line {i}\nlet v_{i}: usize = {i} * 2;\n"))
        .collect();
    let mut v_idx = 0usize;
    measure("R3: highlight_spans (cache MISS)", 60, sample_rs.len(), || {
        let code = &variants[v_idx % variants.len()];
        v_idx += 1;
        let spans = highlight_spans(black_box(code), Some("rust"), &palette);
        black_box(spans);
    });
    // 清除 variants 避免 lint
    variants.clear();
}
