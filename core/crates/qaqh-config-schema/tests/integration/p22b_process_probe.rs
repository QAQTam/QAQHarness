
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use qaqh_config_schema::platform::process_is_running;

fn spawn_sleeper() -> Child {
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("cmd");
        c.args(["/C", "ping", "-n", "2", "127.0.0.1", ">nul"]);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "sleep 1"]);
        c
    };
    command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleeper child")
}

#[test]
fn self_process_is_running() {
    assert!(
        process_is_running(std::process::id()),
        "当前进程必须判活；判死说明探测实现失效"
    );
}

#[test]
fn pid_zero_and_out_of_range_are_false() {
    assert!(!process_is_running(0), "pid 0 恒非普通进程");

    assert!(!process_is_running(u32::MAX));
    assert!(!process_is_running(i32::MAX as u32 + 7));
}

#[test]
fn live_child_true_then_reaped_child_false() {
    let mut child = spawn_sleeper();
    assert!(process_is_running(child.id()), "存活子进程必须判活");
    let _ = child.wait();
    assert!(
        !process_is_running(child.id()),
        "已 wait 回收的子进程必须判死"
    );
}

#[test]
fn probe_is_subprocess_free_fast() {
    let pid = std::process::id();

    assert!(process_is_running(pid));
    let start = Instant::now();
    let rounds = 100u32;
    for _ in 0..rounds {
        assert!(process_is_running(pid));
    }
    let mean_micros = start.elapsed().as_nanos() as f64 / 1000.0 / rounds as f64;
    assert!(
        mean_micros < 50.0,
        "process_is_running 100 次均值 {mean_micros:.1}µs ≥ 50µs：疑似仍派生子进程（kill/tasklist fork+exec 毫秒级）"
    );
}
