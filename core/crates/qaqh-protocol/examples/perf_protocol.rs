use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_protocol::{
    BlockId, BlockKind, BlockView, ContentRef, DeliveryClass, ExecSessionId, ExecSessionSnapshot,
    ExecSessionStateView, FrameMeta, InteractionView, SessionEvent, SessionEventFrame, SessionId,
    ToolCallId, ToolCallStatus, ToolCallView, TurnId, decode_frame, encode_frame,
};

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let out = unsafe { System.realloc(ptr, layout, new_size) };
        if !out.is_null() {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size, Ordering::Relaxed);
            if new_size >= layout.size() {
                let diff = new_size - layout.size();
                let live = LIVE_BYTES.fetch_add(diff, Ordering::Relaxed) + diff;
                PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        out
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[derive(Clone, Copy)]
struct AllocSnap {
    count: usize,
    bytes: usize,
    live: usize,
}

fn snap_reset() -> AllocSnap {
    let live = LIVE_BYTES.load(Ordering::Relaxed);
    PEAK_BYTES.store(live, Ordering::Relaxed);
    AllocSnap {
        count: ALLOC_COUNT.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
        live,
    }
}

fn measure<F: FnMut()>(name: &str, iters: usize, payload_bytes_per_iter: usize, mut f: F) {
    for _ in 0..(iters / 20).max(5) {
        f();
    }
    let before = snap_reset();
    let t0 = Instant::now();
    for _ in 0..iters {
        f();
    }
    let elapsed = t0.elapsed();
    let after_count = ALLOC_COUNT.load(Ordering::Relaxed) - before.count;
    let after_bytes = ALLOC_BYTES.load(Ordering::Relaxed) - before.bytes;
    let peak_delta = PEAK_BYTES.load(Ordering::Relaxed).saturating_sub(before.live);

    let ns_per_op = elapsed.as_nanos() as f64 / iters as f64;
    let allocs_per_op = after_count as f64 / iters as f64;
    let bytes_per_op = after_bytes as f64 / iters as f64;
    if payload_bytes_per_iter > 0 {
        let mb_s = (payload_bytes_per_iter as f64 * iters as f64)
            / (elapsed.as_secs_f64() * 1024.0 * 1024.0);
        println!(
            "{name:<38} | {ns_per_op:>9.1} ns/op | {mb_s:>7.1} MiB/s | {allocs_per_op:>6.2} allocs/op | {bytes_per_op:>8.0} B/op | peak+{peak_delta} B"
        );
    } else {
        println!(
            "{name:<38} | {ns_per_op:>9.1} ns/op |      -       | {allocs_per_op:>6.2} allocs/op | {bytes_per_op:>8.0} B/op | peak+{peak_delta} B"
        );
    }
}

fn main() {
    println!("=== [Core · Protocol] Memory Layout (size_of / align_of) ===");
    println!(
        "  SessionId            : {:>4} B (align {})",
        std::mem::size_of::<SessionId>(),
        std::mem::align_of::<SessionId>()
    );
    println!(
        "  ContentRef           : {:>4} B (align {})",
        std::mem::size_of::<ContentRef>(),
        std::mem::align_of::<ContentRef>()
    );
    println!(
        "  BlockView            : {:>4} B (align {})",
        std::mem::size_of::<BlockView>(),
        std::mem::align_of::<BlockView>()
    );
    println!(
        "  ToolCallView         : {:>4} B (align {})",
        std::mem::size_of::<ToolCallView>(),
        std::mem::align_of::<ToolCallView>()
    );
    println!(
        "  ExecSessionSnapshot  : {:>4} B (align {})",
        std::mem::size_of::<ExecSessionSnapshot>(),
        std::mem::align_of::<ExecSessionSnapshot>()
    );
    println!(
        "  InteractionView      : {:>4} B (align {})",
        std::mem::size_of::<InteractionView>(),
        std::mem::align_of::<InteractionView>()
    );
    println!(
        "  SessionEvent         : {:>4} B (align {})  <-- every AnswerDelta pays this!",
        std::mem::size_of::<SessionEvent>(),
        std::mem::align_of::<SessionEvent>()
    );
    println!(
        "  SessionEventFrame    : {:>4} B (align {})",
        std::mem::size_of::<SessionEventFrame>(),
        std::mem::align_of::<SessionEventFrame>()
    );

    println!("\n=== [Core · Protocol] Hot-Path Microbenchmarks ===");
    let raw_ids: Vec<String> = (0..256)
        .map(|i| format!("SES-01JCQ9X8M2K7P4V6N8R0T2W{i:03}"))
        .collect();
    let parsed_ids: Vec<SessionId> = raw_ids
        .iter()
        .map(|s| SessionId::new(s.as_str()).expect("valid id"))
        .collect();
    let mut id_map: HashMap<SessionId, u32> = HashMap::with_capacity(256);
    for (i, id) in parsed_ids.iter().enumerate() {
        id_map.insert(id.clone(), i as u32);
    }

    let mut idx = 0usize;
    measure("B1: SessionId::new (validate+alloc)", 100_000, 30, || {
        let s = &raw_ids[idx & 255];
        idx = idx.wrapping_add(1);
        let id = SessionId::new(black_box(s.as_str())).expect("id");
        black_box(id);
    });

    idx = 0;
    measure("B2: SessionId::clone + HashMap::get", 200_000, 0, || {
        let id = parsed_ids[idx & 255].clone();
        idx = idx.wrapping_add(1);
        black_box(id_map.get(&id));
    });

    let small_frame = SessionEventFrame {
        meta: FrameMeta {
            seq: 42_001,
            server_ts_ms: 1_764_658_800_000,
            delivery: DeliveryClass::Replaceable,
        },
        event: SessionEvent::AnswerDelta {
            session_id: parsed_ids[0].clone(),
            block_id: BlockId::new("BLK-01JCQ9X8M2K7P4V6N8R0T2W001").expect("blk"),
            text: "正在分析 Rust 内存布局与缓存局部性。".to_string(),
        },
    };
    let small_encoded = encode_frame(&small_frame).expect("encode small");

    measure(
        "B3a: encode_frame (AnswerDelta ~120B)",
        100_000,
        small_encoded.len(),
        || {
            let buf = encode_frame(black_box(&small_frame)).expect("encode");
            black_box(buf);
        },
    );
    measure(
        "B3b: decode_frame (AnswerDelta ~120B)",
        100_000,
        small_encoded.len(),
        || {
            let val: SessionEventFrame = decode_frame(black_box(&small_encoded)).expect("decode");
            black_box(val);
        },
    );

    let medium_text = "fn optimize_hot_path(input: &[u8]) -> u64 { /* Ivy Bridge SSE4.2 */ }\n"
        .repeat(30);
    let medium_frame = SessionEventFrame {
        meta: FrameMeta {
            seq: 42_002,
            server_ts_ms: 1_764_658_800_100,
            delivery: DeliveryClass::Reliable,
        },
        event: SessionEvent::TimelineAppended {
            session_id: parsed_ids[0].clone(),
            block: Box::new(BlockView {
                block_id: BlockId::new("BLK-01JCQ9X8M2K7P4V6N8R0T2W002").expect("blk"),
                turn_id: Some(TurnId::new("TRN-01JCQ9X8M2K7P4V6N8R0T2W001").expect("trn")),
                ord: 120,
                kind: BlockKind::Answer,
                content: ContentRef::Inline { text: medium_text },
                tool_call_id: None,
                created_at_ms: 1_764_658_800_100,
                actor: None,
                purpose: None,
                model: Some("claude-sonnet".to_string()),
                usage: None,
                generated_ms: Some(1250),
                images: Vec::new(),
                attachments: Vec::new(),
                inter_agent: None,
                subagent_terminal: None,
            }),
        },
    };
    let medium_encoded = encode_frame(&medium_frame).expect("encode med");

    measure(
        "B3c: encode_frame (BlockView ~2KiB)",
        30_000,
        medium_encoded.len(),
        || {
            let buf = encode_frame(black_box(&medium_frame)).expect("encode");
            black_box(buf);
        },
    );
    measure(
        "B3d: decode_frame (BlockView ~2KiB)",
        30_000,
        medium_encoded.len(),
        || {
            let val: SessionEventFrame = decode_frame(black_box(&medium_encoded)).expect("decode");
            black_box(val);
        },
    );

    let large_frame = SessionEventFrame {
        meta: FrameMeta {
            seq: 42_003,
            server_ts_ms: 1_764_658_800_200,
            delivery: DeliveryClass::Reliable,
        },
        event: SessionEvent::ToolCallUpdated {
            session_id: parsed_ids[0].clone(),
            call: Box::new(ToolCallView {
                tool_call_id: ToolCallId::new("CALL-01JCQ9X8M2K7P4V6N8R0T2W01").expect("call"),
                turn_id: Some(TurnId::new("TRN-01JCQ9X8M2K7P4V6N8R0T2W001").expect("trn")),
                tool_name: "exec_command".to_string(),
                description: None,
                target_summary: Some("cargo test -p qaqh-session".to_string()),
                status: ToolCallStatus::Succeeded,
                started_at_ms: 1_764_658_799_000,
                finished_at_ms: Some(1_764_658_800_200),
                args: Some(ContentRef::Inline {
                    text: r#"{"command":"cargo test -p qaqh-session"}"#.to_string(),
                }),
                output: Some(ContentRef::Inline {
                    text: "test result: ok. 42 passed; 0 failed; 0 ignored; finished in 0.12s\n"
                        .repeat(240),
                }),
                output_truncated: false,
                diff: None,
                code_delta: None,
                metrics: None,
                exec_session_id: Some(
                    ExecSessionId::new("EX-01JCQ9X8M2K7P4V6N8R0T2W001").expect("ex"),
                ),
                interaction_id: None,
                effects: Vec::new(),
                view: None,
                failure: None,
            }),
        },
    };
    let large_encoded = encode_frame(&large_frame).expect("encode large");

    measure(
        "B3e: encode_frame (ToolCall ~16KiB)",
        5_000,
        large_encoded.len(),
        || {
            let buf = encode_frame(black_box(&large_frame)).expect("encode");
            black_box(buf);
        },
    );
    measure(
        "B3f: decode_frame (ToolCall ~16KiB)",
        5_000,
        large_encoded.len(),
        || {
            let val: SessionEventFrame = decode_frame(black_box(&large_encoded)).expect("decode");
            black_box(val);
        },
    );

    let before = snap_reset();
    let ring: Vec<std::sync::Arc<SessionEventFrame>> = (0..1024)
        .map(|i| {
            std::sync::Arc::new(SessionEventFrame {
                meta: FrameMeta {
                    seq: i,
                    server_ts_ms: 1_764_658_800_000 + i,
                    delivery: DeliveryClass::Replaceable,
                },
                event: SessionEvent::AnswerDelta {
                    session_id: parsed_ids[0].clone(),
                    block_id: BlockId::new("BLK-01JCQ9X8M2K7P4V6N8R0T2W001").expect("blk"),
                    text: "token ".to_string(),
                },
            })
        })
        .collect();
    let live_ring = LIVE_BYTES.load(Ordering::Relaxed).saturating_sub(before.live);
    let ring_allocs = ALLOC_COUNT.load(Ordering::Relaxed) - before.count;
    println!(
        "\nB4: 1024 x AnswerDelta(6B text) in Arc ring: live = {} KiB ({:.0} B/frame), allocs = {} ({:.1}/frame)",
        live_ring / 1024,
        live_ring as f64 / 1024.0,
        ring_allocs,
        ring_allocs as f64 / 1024.0
    );
    black_box(ring);

    let _ = std::mem::size_of::<ExecSessionStateView>();
}
