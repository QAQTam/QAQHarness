use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_llm::{SseEvent, SseParser};

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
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

fn build_sse_stream(events: usize) -> Vec<u8> {
    let mut buf = Vec::with_capacity(events * 180);
    for i in 0..events {
        let line = format!(
            "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"sequence_number\":{i},\"delta\":\"优化 Ivy Bridge SSE4.2 缓存局部性 #{i}\"}}\n\n"
        );
        buf.extend_from_slice(line.as_bytes());
    }
    buf
}

fn run_chunked(name: &str, stream: &[u8], chunk_size: usize, rounds: usize) {
    let mut parser = SseParser::new();
    let mut out: Vec<SseEvent> = Vec::with_capacity(256);

    for chunk in stream.chunks(chunk_size) {
        out.clear();
        parser.push_into(chunk, &mut out).expect("warm sse");
        black_box(&out);
    }
    parser.reset();

    let alloc0 = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes0 = ALLOC_BYTES.load(Ordering::Relaxed);
    let mut total_events = 0usize;
    let t0 = Instant::now();

    for _ in 0..rounds {
        parser.reset();
        for chunk in stream.chunks(chunk_size) {
            out.clear();
            parser
                .push_into(black_box(chunk), &mut out)
                .expect("parse sse");
            total_events += out.len();
            black_box(&out);
        }
    }

    let elapsed = t0.elapsed();
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - alloc0;
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed) - bytes0;
    let total_in = stream.len() * rounds;
    let mb_s = total_in as f64 / (elapsed.as_secs_f64() * 1024.0 * 1024.0);
    let ns_ev = elapsed.as_nanos() as f64 / total_events as f64;
    println!(
        "{name:<40} | {ns_ev:>8.1} ns/ev | {mb_s:>7.1} MiB/s | {:>5.2} allocs/ev | {:>6.0} B/ev",
        allocs as f64 / total_events as f64,
        bytes as f64 / total_events as f64
    );
}

fn main() {
    println!("=== [Core · LLM] SSE Stream Parser Benchmarks ===");
    let stream = build_sse_stream(5_000);
    run_chunked("L1: SseParser (chunk=4KiB, ~5000 ev)", &stream, 4096, 10);
    run_chunked("L2: SseParser (chunk=128B fragmented)", &stream, 128, 10);
}
