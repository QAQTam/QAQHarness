use std::hint::black_box;
use std::time::Instant;

use qaqh_session::db::Db;
use qaqh_session::db::sessions::{NewSession, create_session};
use qaqh_session::db::timeline::{NewBlock, append_block, read_transcript_page};

fn read_proc_status_kb(field: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok());
        }
    }
    None
}

fn main() {
    println!("=== [Core · Session SQLite] Storage & KPTI/fsync Baseline ===");
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("bench_qaqh.db");
    let db = Db::open(&db_path).expect("open db");

    let session_id = "SES-01JCQ9X8M2K7P4V6N8R0T2W001".to_string();
    db.write_blocking({
        let session_id = session_id.clone();
        move |conn| {
            create_session(
                conn,
                &NewSession {
                    session_id,
                    parent_session_id: None,
                    title: "Perf Bench Session".to_string(),
                    title_source: None,
                    cwd: Some("/tmp".to_string()),
                    model: None,
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )
        }
    })
    .expect("create session");

    let sample_text = "优化长程会话的 SQLite 写入与读取延迟，避免重复 SQL 编译。".repeat(8);
    let sample_payload = format!(r#"{{"text":"{sample_text}"}}"#);

    let n_writes = 100usize;
    let t0 = Instant::now();
    for i in 0..n_writes {
        let block = NewBlock {
            block_id: format!("BLK-SINGLE-{i:06}"),
            session_id: session_id.clone(),
            turn_id: None,
            kind: "answer".to_string(),
            text: Some(sample_text.clone()),
            call_id: None,
            payload_json: sample_payload.clone(),
        };
        db.write_blocking(move |conn| append_block(conn, &block))
            .expect("append single");
    }
    let single_elapsed = t0.elapsed();
    println!(
        "S1: append_block (per-op commit, FULL)   | {:>9.1} us/op | {:>6.0} ops/s ({n_writes} ops in {:.1} ms)",
        single_elapsed.as_micros() as f64 / n_writes as f64,
        n_writes as f64 / single_elapsed.as_secs_f64(),
        single_elapsed.as_secs_f64() * 1000.0
    );

    let t0 = Instant::now();
    {
        let sid = session_id.clone();
        let st = sample_text.clone();
        let sp = sample_payload.clone();
        db.write_blocking(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut next_ord: i64 = tx.query_row(
                "SELECT COALESCE(MAX(ord), 0) + 1 FROM blocks WHERE session_id = ?1",
                [&sid],
                |row| row.get(0),
            )?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT INTO blocks (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
                     VALUES (?1, ?2, NULL, ?3, 'answer', ?4, NULL, ?5, 1764658800000)",
                )?;
                for i in 0..n_writes {
                    stmt.execute(rusqlite::params![
                        format!("BLK-BATCH-{i:06}"),
                        &sid,
                        next_ord,
                        &st,
                        &sp
                    ])?;
                    next_ord += 1;
                }
            }
            tx.commit()?;
            Ok::<_, rusqlite::Error>(())
        })
        .expect("append batched");
    }
    let batch_elapsed = t0.elapsed();
    println!(
        "S2: append_block (100-op Group Commit)   | {:>9.1} us/op | {:>6.0} ops/s (speedup {:.1}x)",
        batch_elapsed.as_micros() as f64 / n_writes as f64,
        n_writes as f64 / batch_elapsed.as_secs_f64(),
        single_elapsed.as_secs_f64() / batch_elapsed.as_secs_f64()
    );

    {
        let sid = session_id.clone();
        let st = sample_text.clone();
        let sp = sample_payload.clone();
        db.write_blocking(move |conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT INTO blocks (block_id, session_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms)
                     VALUES (?1, ?2, NULL, ?3, 'answer', ?4, NULL, ?5, 1764658800000)",
                )?;
                for i in 0..1000i64 {
                    stmt.execute(rusqlite::params![
                        format!("BLK-FILL-{i:06}"),
                        &sid,
                        500 + i,
                        &st,
                        &sp
                    ])?;
                }
            }
            tx.commit()?;
            Ok::<_, rusqlite::Error>(())
        })
        .expect("fill");
    }

    let n_reads = 500usize;
    let t0 = Instant::now();
    for _ in 0..n_reads {
        let sid = session_id.clone();
        let rows = db
            .read_blocking(|conn| read_transcript_page(conn, &sid, None, 50))
            .expect("read page");
        black_box(rows);
    }
    let read_uncached = t0.elapsed();
    println!(
        "S3: read_transcript_page (current .prep) | {:>9.1} us/op | {:>6.0} ops/s",
        read_uncached.as_micros() as f64 / n_reads as f64,
        n_reads as f64 / read_uncached.as_secs_f64()
    );

    let t0 = Instant::now();
    for _ in 0..n_reads {
        let sid = session_id.clone();
        let rows = db
            .read_blocking(|conn| {
                let mut stmt = conn.prepare_cached(
                    "SELECT block_id, turn_id, ord, kind, text, call_id, payload_json, created_at_ms
                     FROM blocks
                     WHERE session_id = ?1 AND (?2 IS NULL OR ord < ?2)
                     ORDER BY ord DESC
                     LIMIT ?3",
                )?;
                let mut out: Vec<(String, i64, String)> = stmt
                    .query_map(rusqlite::params![sid, Option::<i64>::None, 50u32], |row| {
                        Ok((row.get(0)?, row.get(2)?, row.get(6)?))
                    })?
                    .collect::<Result<_, _>>()?;
                out.reverse();
                Ok::<_, rusqlite::Error>(out)
            })
            .expect("read cached");
        black_box(rows);
    }
    let read_cached = t0.elapsed();
    println!(
        "S4: read_transcript_page (prep_cached)   | {:>9.1} us/op | {:>6.0} ops/s (speedup {:.2}x)",
        read_cached.as_micros() as f64 / n_reads as f64,
        n_reads as f64 / read_cached.as_secs_f64(),
        read_uncached.as_secs_f64() / read_cached.as_secs_f64()
    );

    let n_point = 5_000usize;
    let t0 = Instant::now();
    db.read_blocking(|conn| {
        for _ in 0..n_point {
            let mut stmt =
                conn.prepare("SELECT COALESCE(MAX(ord), 0) + 1 FROM blocks WHERE session_id = ?1")?;
            let ord: i64 = stmt.query_row([&session_id], |r| r.get(0))?;
            black_box(ord);
        }
        Ok::<_, rusqlite::Error>(())
    })
    .expect("point uncached");
    let pt_uncached = t0.elapsed();

    let t0 = Instant::now();
    db.read_blocking(|conn| {
        for _ in 0..n_point {
            let mut stmt = conn.prepare_cached(
                "SELECT COALESCE(MAX(ord), 0) + 1 FROM blocks WHERE session_id = ?1",
            )?;
            let ord: i64 = stmt.query_row([&session_id], |r| r.get(0))?;
            black_box(ord);
        }
        Ok::<_, rusqlite::Error>(())
    })
    .expect("point cached");
    let pt_cached = t0.elapsed();
    println!(
        "S5a: next_block_ord (.prepare)           | {:>9.1} us/op | {:>6.0} ops/s",
        pt_uncached.as_micros() as f64 / n_point as f64,
        n_point as f64 / pt_uncached.as_secs_f64()
    );
    println!(
        "S5b: next_block_ord (.prepare_cached)    | {:>9.1} us/op | {:>6.0} ops/s (speedup {:.2}x)",
        pt_cached.as_micros() as f64 / n_point as f64,
        n_point as f64 / pt_cached.as_secs_f64(),
        pt_uncached.as_secs_f64() / pt_cached.as_secs_f64()
    );

    let big_log = "   Compiling qaqh-session v27.0.0 (/home/qaqtam/项目/QAQHarness/core/crates/qaqh-session)\n"
        .repeat(360);
    let raw_len = big_log.len();
    let t0 = Instant::now();
    let sid_c = session_id.clone();
    let log_bytes = big_log.as_bytes().to_vec();
    db.write_blocking(move |conn| {
        qaqh_session::db::put_session_content(
            conn,
            &sid_c,
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "text/plain",
            &log_bytes,
            false,
        )
    })
    .expect("put content");
    let put_us = t0.elapsed().as_micros();
    let sid_r = session_id.clone();
    let stored_len: usize = db
        .read_blocking(move |conn| {
            conn.query_row(
                "SELECT length(bytes) FROM session_contents WHERE session_id = ?1 LIMIT 1",
                [&sid_r],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| usize::try_from(n).unwrap_or(0))
        })
        .expect("stored len");
    let t0 = Instant::now();
    let sid_g = session_id.clone();
    let (_, got, _) = db
        .read_blocking(move |conn| {
            qaqh_session::db::get_session_content(
                conn,
                &sid_g,
                "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            )
        })
        .expect("get content")
        .expect("present");
    let get_us = t0.elapsed().as_micros();
    assert_eq!(got.len(), raw_len);
    println!(
        "S6: session_contents transparent deflate | {raw_len} B -> {stored_len} B ({:.1}x smaller) | put={put_us} us, get={get_us} us",
        raw_len as f64 / stored_len as f64
    );

    if let (Some(rss), Some(hwm)) = (read_proc_status_kb("VmRSS:"), read_proc_status_kb("VmHWM:")) {
        println!("\nProcess Memory: VmRSS = {rss} KiB, VmHWM = {hwm} KiB");
    }
}
