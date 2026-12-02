
use qaqh_tools::workspace::process_registry::{KillOutcome, ProcessRegistry};

fn cleanup_safe_pid() -> u32 {
    u32::MAX - 1
}

static TOMBSTONE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serialize_tombstone_tests() -> std::sync::MutexGuard<'static, ()> {
    TOMBSTONE_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn tombstone_keeps_os_pid_for_orphan_cleanup_after_eviction() {
    let _serial = serialize_tombstone_tests();
    let id = ProcessRegistry::register("tombstone-orphan-cleanup");
    ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());
    ProcessRegistry::mark_exited(id, 0);
    ProcessRegistry::age_registration_for_test(id, 3600);

    let _trigger = ProcessRegistry::register("trigger-eviction");

    assert_eq!(
        ProcessRegistry::kill(id),
        KillOutcome::TombstoneCleaned,
        "驱逐后 process kill 仍须按 os_pid 清理孤儿（BUG-2026-09-13-23 验收标准）"
    );
}

#[test]
fn get_info_reports_evicted_instead_of_not_found() {
    let _serial = serialize_tombstone_tests();
    let id = ProcessRegistry::register("evicted-report");
    ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());
    ProcessRegistry::mark_exited(id, 3);
    ProcessRegistry::age_registration_for_test(id, 3600);
    let _trigger = ProcessRegistry::register("trigger-eviction-report");

    let info = ProcessRegistry::get_info(id).expect("墓碑必须可查询（区分已结束与 id 无效）");
    assert_eq!(
        info["evicted"], true,
        "驱逐后 get_info 必须标记 evicted: {info}"
    );
    assert_eq!(info["status"], "exited", "墓碑保留终态: {info}");
    assert_eq!(info["exit_code"], 3, "墓碑保留原 exit code: {info}");
    assert_eq!(info["id"], id, "墓碑保留 id: {info}");

    assert!(
        ProcessRegistry::get_info(u32::MAX).is_none(),
        "未登记过的 id 必须返回 None"
    );
    assert_eq!(
        ProcessRegistry::kill(u32::MAX),
        KillOutcome::NotFound,
        "未登记过的 id kill 必须 NotFound"
    );
}

#[test]
fn long_running_entry_just_finished_is_not_evicted() {
    let id = ProcessRegistry::register("long-run-then-exit");
    ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());

    ProcessRegistry::age_started_only_for_test(id, 3600);
    ProcessRegistry::mark_exited(id, 0);

    let _trigger = ProcessRegistry::register("trigger-eviction-live");

    let info = ProcessRegistry::get_info(id).expect("刚结束的长跑进程必须仍在册");
    assert_eq!(info["status"], "exited", "{info}");
    assert!(
        info.get("evicted").is_none(),
        "在册条目不得带 evicted: {info}"
    );
    assert!(
        info.get("output").is_some(),
        "在册条目仍保留输出快照: {info}"
    );
}

#[test]
fn tombstones_are_capped() {
    let _serial = serialize_tombstone_tests();
    let cap = ProcessRegistry::tombstone_capacity_for_test();
    assert!(cap > 0, "墓碑容量上限必须 > 0");

    let mut ids = Vec::new();
    for _ in 0..(cap + 8) {
        let id = ProcessRegistry::register("cap-fill");
        ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());
        ProcessRegistry::mark_exited(id, 0);
        ProcessRegistry::age_registration_for_test(id, 3600);
        ids.push(id);
    }
    let _trigger = ProcessRegistry::register("trigger-cap-eviction");

    let live = ProcessRegistry::tombstone_count_for_test();
    assert_eq!(
        live, cap,
        "墓碑数必须被封顶在 TOMBSTONE_CAPACITY={cap}，实际 {live}"
    );

    assert!(
        ProcessRegistry::get_info(ids[0]).is_none(),
        "被容量淘汰的最旧墓碑不得再被报告为 evicted"
    );

    assert!(
        ProcessRegistry::get_info(*ids.last().unwrap()).is_some(),
        "最新墓碑必须仍在表内"
    );
}

#[cfg(unix)]
#[test]
fn dropped_tombstone_is_not_killed_by_pid() {
    let _serial = serialize_tombstone_tests();
    let Some(group) = spawn_detached_sleep_group() else {
        eprintln!("skip: setsid unavailable in this environment");
        return;
    };

    let anchor = ProcessRegistry::register("anchor-victim-group");
    ProcessRegistry::attach_os_pid_for_test(anchor, group.pgid);
    ProcessRegistry::mark_exited(anchor, 0);
    ProcessRegistry::age_registration_for_test(anchor, 3600);
    let _ = ProcessRegistry::register("trigger-anchor-eviction");
    assert!(
        ProcessRegistry::get_info(anchor).is_some_and(|i| i["evicted"] == true),
        "锚点必须先成为墓碑"
    );

    let cap = ProcessRegistry::tombstone_capacity_for_test();
    for _ in 0..(cap + 8) {
        let id = ProcessRegistry::register("cap-flood");
        ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());
        ProcessRegistry::mark_exited(id, 0);
        ProcessRegistry::age_registration_for_test(id, 3600);
    }
    let _ = ProcessRegistry::register("trigger-flood-eviction");
    assert!(
        ProcessRegistry::get_info(anchor).is_none(),
        "锚点墓碑必须已被容量淘汰"
    );

    assert_eq!(
        ProcessRegistry::kill(anchor),
        KillOutcome::NotFound,
        "淘汰后的墓碑不得再按 os_pid 清理（禁止 killpg 复用 pid）"
    );

    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        group.is_alive(),
        "淘汰后的墓碑不得 killpg（pid 可能已被复用，误杀活进程组）"
    );

    group.cleanup();
}

#[test]
fn tombstone_without_os_pid_reports_no_cleanup() {
    let _serial = serialize_tombstone_tests();
    let id = ProcessRegistry::register("subagent-style-no-os-pid");

    ProcessRegistry::mark_exited(id, 0);
    ProcessRegistry::age_registration_for_test(id, 3600);
    let _trigger = ProcessRegistry::register("trigger-eviction-no-os-pid");

    let info = ProcessRegistry::get_info(id).expect("墓碑必须在册");
    assert_eq!(info["evicted"], true, "{info}");

    assert_eq!(
        ProcessRegistry::kill(id),
        KillOutcome::NoOsPid,
        "无 os_pid 的墓碑 kill 必须如实返回「无 os_pid 可清理」，不得谎报成功"
    );
}

#[test]
fn in_place_kill_without_os_pid_still_succeeds() {
    let id = ProcessRegistry::register("in-place-no-os-pid");
    assert_eq!(
        ProcessRegistry::kill(id),
        KillOutcome::Killed,
        "在册条目 kill 应成功"
    );
    assert_eq!(
        ProcessRegistry::get_info(id).expect("仍在册")["status"],
        "killed"
    );
}

#[test]
fn kill_tombstoned_converges_status_to_killed() {
    let _serial = serialize_tombstone_tests();
    let id = ProcessRegistry::register("tombstone-kill-status");
    ProcessRegistry::attach_os_pid_for_test(id, cleanup_safe_pid());
    ProcessRegistry::mark_exited(id, 7);
    ProcessRegistry::age_registration_for_test(id, 3600);
    let _trigger = ProcessRegistry::register("trigger-status-eviction");
    assert_eq!(
        ProcessRegistry::get_info(id).expect("墓碑")["status"],
        "exited",
        "驱逐时保留终态"
    );

    assert_eq!(
        ProcessRegistry::kill(id),
        KillOutcome::TombstoneCleaned,
        "墓碑 kill 应走 os_pid 清理路径"
    );

    let after = ProcessRegistry::get_info(id).expect("墓碑 kill 后仍可查询");
    assert_eq!(
        after["status"], "killed",
        "墓碑 kill 后状态必须收敛为 killed，否则 subagent RegistryRef::killed() 永远读不到: {after}"
    );
    assert_eq!(
        after["exit_code"], 7,
        "墓碑 kill 不得丢失原 exit code: {after}"
    );
    assert_eq!(after["evicted"], true, "仍应标记 evicted: {after}");
}

#[test]
fn in_place_kill_and_tombstone_kill_agree_on_status() {
    let _serial = serialize_tombstone_tests();
    let live = ProcessRegistry::register("live-kill-status");
    ProcessRegistry::attach_os_pid_for_test(live, cleanup_safe_pid());
    ProcessRegistry::mark_exited(live, 5);
    assert_eq!(ProcessRegistry::kill(live), KillOutcome::Killed);
    let live_status = ProcessRegistry::get_info(live).expect("在册")["status"].clone();

    let evicted = ProcessRegistry::register("evicted-kill-status");
    ProcessRegistry::attach_os_pid_for_test(evicted, cleanup_safe_pid());
    ProcessRegistry::mark_exited(evicted, 5);
    ProcessRegistry::age_registration_for_test(evicted, 3600);
    let _trigger = ProcessRegistry::register("trigger-status-parity");
    assert_eq!(
        ProcessRegistry::kill(evicted),
        KillOutcome::TombstoneCleaned
    );
    let evicted_status = ProcessRegistry::get_info(evicted).expect("墓碑")["status"].clone();

    assert_eq!(
        live_status, evicted_status,
        "在册 kill 与墓碑 kill 的状态表述必须一致（均为 killed）"
    );
    assert_eq!(live_status, "killed");
}

#[cfg(unix)]
fn spawn_detached_sleep_group() -> Option<SleepGroup> {
    let probe = std::process::Command::new("setsid")
        .arg("--help")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    match probe {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("skip: setsid probe failed: {e}");
            return None;
        }
    }

    let mut child = std::process::Command::new("setsid")
        .args(["sleep", "120"])
        .spawn()
        .ok()?;
    let pid = child.id();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut pgid = -1;
    while std::time::Instant::now() < deadline {

        pgid = unsafe { libc::getpgid(pid as i32) };
        if pgid > 0 && pgid as u32 == pid {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if pgid < 0 || pgid as u32 != pid {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("skip: setsid did not create a new process group (pgid={pgid}, pid={pid})");
        return None;
    }
    Some(SleepGroup {
        child,
        pid,
        pgid: pid,
    })
}

#[cfg(unix)]
struct SleepGroup {
    child: std::process::Child,
    pid: u32,

    pgid: u32,
}

#[cfg(unix)]
impl SleepGroup {
    fn is_alive(&self) -> bool {

        unsafe { libc::kill(self.pid as i32, 0) == 0 }
    }

    fn cleanup(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
impl Drop for SleepGroup {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
#[test]
fn evicted_tombstone_kill_really_terminates_orphan_group() {
    let _serial = serialize_tombstone_tests();
    let Some(mut group) = spawn_detached_sleep_group() else {
        eprintln!("skip: setsid unavailable in this environment");
        return;
    };

    let id = ProcessRegistry::register("real-orphan-group");

    ProcessRegistry::attach_os_pid_for_test(id, group.pgid);
    ProcessRegistry::mark_exited(id, 0);
    ProcessRegistry::age_registration_for_test(id, 3600);
    let _trigger = ProcessRegistry::register("trigger-eviction-real");

    let info = ProcessRegistry::get_info(id).expect("墓碑必须在册");
    assert_eq!(info["evicted"], true, "{info}");

    assert_eq!(
        ProcessRegistry::kill(id),
        KillOutcome::TombstoneCleaned,
        "驱逐后杀孤儿进程组必须成功（入口不再是 NOT_FOUND）"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut reaped = false;
    while std::time::Instant::now() < deadline {
        if group.child.try_wait().ok().flatten().is_some() {
            reaped = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    group.cleanup();
    assert!(reaped, "墓碑 kill 必须真正终止孤儿进程组");
}
