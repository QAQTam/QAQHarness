use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use qaqh_protocol::{
    BlockId, DeliveryClass, FrameMeta, SessionEvent, SessionEventFrame, SessionId,
};
use qaqh_transport::{
    FrameBuffer, read_frame, read_frame_buffered, write_frame, write_frame_buffered,
};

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

async fn bench_roundtrip(name: &str, count: usize, payload_text: String) {
    let frame = SessionEventFrame {
        meta: FrameMeta {
            seq: 1,
            server_ts_ms: 1_764_658_800_000,
            delivery: DeliveryClass::Replaceable,
        },
        event: SessionEvent::AnswerDelta {
            session_id: SessionId::new("SES-01JCQ9X8M2K7P4V6N8R0T2W001").expect("ses"),
            block_id: BlockId::new("BLK-01JCQ9X8M2K7P4V6N8R0T2W001").expect("blk"),
            text: payload_text,
        },
    };
    let wire_len = qaqh_protocol::encode_frame(&frame).expect("enc").len();

    let (mut writer, mut reader) = tokio::io::duplex(256 * 1024);

    let warm_frame = frame.clone();
    let w_task = tokio::spawn(async move {
        for _ in 0..64 {
            write_frame(&mut writer, &warm_frame).await.expect("warm w");
        }
        writer
    });
    for _ in 0..64 {
        let got: SessionEventFrame = read_frame(&mut reader).await.expect("warm r");
        black_box(got);
    }
    let mut writer = w_task.await.expect("join warm");

    let alloc0 = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes0 = ALLOC_BYTES.load(Ordering::Relaxed);
    let t0 = Instant::now();

    let send_frame = frame.clone();
    let writer_task = tokio::spawn(async move {
        for _ in 0..count {
            write_frame(&mut writer, &send_frame).await.expect("w");
        }
    });
    for _ in 0..count {
        let got: SessionEventFrame = read_frame(&mut reader).await.expect("r");
        black_box(got);
    }
    writer_task.await.expect("join");

    let elapsed = t0.elapsed();
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - alloc0;
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed) - bytes0;
    let ns_op = elapsed.as_nanos() as f64 / count as f64;
    let mb_s = (wire_len as f64 * count as f64) / (elapsed.as_secs_f64() * 1024.0 * 1024.0);
    println!(
        "{name:<40} | {ns_op:>9.1} ns/frame | {mb_s:>7.1} MiB/s | {:>5.2} allocs/frame | {:>7.0} B/frame",
        allocs as f64 / count as f64,
        bytes as f64 / count as f64
    );
}

async fn bench_roundtrip_buffered(name: &str, count: usize, payload_text: String) {
    let frame = SessionEventFrame {
        meta: FrameMeta {
            seq: 1,
            server_ts_ms: 1_764_658_800_000,
            delivery: DeliveryClass::Replaceable,
        },
        event: SessionEvent::AnswerDelta {
            session_id: SessionId::new("SES-01JCQ9X8M2K7P4V6N8R0T2W001").expect("ses"),
            block_id: BlockId::new("BLK-01JCQ9X8M2K7P4V6N8R0T2W001").expect("blk"),
            text: payload_text,
        },
    };
    let wire_len = qaqh_protocol::encode_frame(&frame).expect("enc").len();

    let (mut writer, mut reader) = tokio::io::duplex(256 * 1024);
    let mut tx_buf = FrameBuffer::new();
    let mut rx_buf = FrameBuffer::new();

    let warm_frame = frame.clone();
    let w_task = tokio::spawn(async move {
        for _ in 0..64 {
            write_frame_buffered(&mut writer, &warm_frame, &mut tx_buf)
                .await
                .expect("warm w");
        }
        (writer, tx_buf)
    });
    for _ in 0..64 {
        let got: SessionEventFrame = read_frame_buffered(&mut reader, &mut rx_buf)
            .await
            .expect("warm r");
        black_box(got);
    }
    let (mut writer, mut tx_buf) = w_task.await.expect("join warm");

    let alloc0 = ALLOC_COUNT.load(Ordering::Relaxed);
    let bytes0 = ALLOC_BYTES.load(Ordering::Relaxed);
    let t0 = Instant::now();

    let send_frame = frame.clone();
    let writer_task = tokio::spawn(async move {
        for _ in 0..count {
            write_frame_buffered(&mut writer, &send_frame, &mut tx_buf)
                .await
                .expect("w");
        }
    });
    for _ in 0..count {
        let got: SessionEventFrame = read_frame_buffered(&mut reader, &mut rx_buf)
            .await
            .expect("r");
        black_box(got);
    }
    writer_task.await.expect("join");

    let elapsed = t0.elapsed();
    let allocs = ALLOC_COUNT.load(Ordering::Relaxed) - alloc0;
    let bytes = ALLOC_BYTES.load(Ordering::Relaxed) - bytes0;
    let ns_op = elapsed.as_nanos() as f64 / count as f64;
    let mb_s = (wire_len as f64 * count as f64) / (elapsed.as_secs_f64() * 1024.0 * 1024.0);
    println!(
        "{name:<40} | {ns_op:>9.1} ns/frame | {mb_s:>7.1} MiB/s | {:>5.2} allocs/frame | {:>7.0} B/frame",
        allocs as f64 / count as f64,
        bytes as f64 / count as f64
    );
}

fn main() {
    println!("=== [Core · Transport] Frame I/O Benchmarks (tokio::io::duplex) ===");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    rt.block_on(async {
        bench_roundtrip(
            "T1a: duplex write+read (Delta 64B)",
            20_000,
            "流式增量文本片段 token delta 1234567890".to_string(),
        )
        .await;
        bench_roundtrip_buffered(
            "T1b: buffered write+read (Delta 64B)",
            20_000,
            "流式增量文本片段 token delta 1234567890".to_string(),
        )
        .await;
        bench_roundtrip(
            "T2a: duplex write+read (Chunk 16KiB)",
            2_000,
            "0123456789abcdef".repeat(1024),
        )
        .await;
        bench_roundtrip_buffered(
            "T2b: buffered write+read (Chunk 16KiB)",
            2_000,
            "0123456789abcdef".repeat(1024),
        )
        .await;
    });
}
