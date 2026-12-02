#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(target_os = "linux")]
fn vm_rss_kib() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|tail| tail.split_whitespace().next())
        .and_then(|value| value.parse::<i64>().ok())
        .expect("VmRSS present in /proc/self/status")
}

#[cfg(target_os = "linux")]
#[test]
fn mimalloc_smoke_and_burst_reclaim() {
    let baseline = vm_rss_kib();
    let mut blocks = Vec::new();
    for index in 0..1024u32 {
        let mut block = Vec::with_capacity(64 * 1024);
        block.resize(64 * 1024, (index % 251) as u8);
        blocks.push(block);
    }
    let peak = vm_rss_kib();
    drop(blocks);
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
    let mut reclaimed = vm_rss_kib();
    for _ in 0..30 {
        if peak - reclaimed >= 8 * 1024 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        reclaimed = vm_rss_kib();
    }
    assert!(
        peak - baseline >= 32 * 1024,
        "64 MiB burst must show up in RSS: {baseline} -> {peak} KiB"
    );
    assert!(
        peak - reclaimed >= 8 * 1024,
        "mimalloc must hand freed segments back to the OS: peak {peak} KiB -> {reclaimed} KiB"
    );
}