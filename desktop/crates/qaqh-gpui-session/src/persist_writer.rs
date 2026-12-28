//! 工作台持久化后台写入器：150ms 合并防抖 + 单写线程 + 退出 `flush` 兜底。
//!
//! 主线程只做内存序列化并入队，绝不执行磁盘 `fsync`。

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::persist::{Draft, Workbench};

/// 合并防抖窗口：连续编辑只落盘最后一次快照。
const DEBOUNCE: Duration = Duration::from_millis(150);
/// 退出兜底等待上限。
const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);

struct State {
    shadow: Option<Workbench>,
    pending: Option<Vec<u8>>,
    deadline: Option<Instant>,
    writing: bool,
    last_error: Option<String>,
}

struct Writer {
    shared: Mutex<State>,
    cond: Condvar,
}

fn writer() -> &'static Arc<Writer> {
    static WRITER: OnceLock<Arc<Writer>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let writer = Arc::new(Writer {
            shared: Mutex::new(State {
                shadow: None,
                pending: None,
                deadline: None,
                writing: false,
                last_error: None,
            }),
            cond: Condvar::new(),
        });
        let worker = Arc::clone(&writer);
        std::thread::Builder::new()
            .name("qaqh-workbench-writer".into())
            .spawn(move || writer_loop(worker))
            .expect("spawn qaqh-workbench-writer thread");
        writer
    })
}

fn lock(writer: &Writer) -> std::sync::MutexGuard<'_, State> {
    writer
        .shared
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// 启动加载后登记权威影子状态，并安排首次防抖落盘（磁盘无文件时补建）。
pub(super) fn seed(state: &Workbench) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|error| error.to_string())?;
    let writer = writer();
    let mut shared = lock(writer);
    shared.shadow = Some(state.clone());
    shared.pending = Some(bytes);
    shared.deadline = Some(Instant::now() + DEBOUNCE);
    writer.cond.notify_all();
    Ok(())
}

/// 整份工作台快照入队（覆盖影子状态）。
pub(super) fn submit_workbench(state: &Workbench) -> Result<(), String> {
    let bytes = serde_json::to_vec(state).map_err(|error| error.to_string())?;
    let writer = writer();
    let mut shared = lock(writer);
    shared.shadow = Some(state.clone());
    enqueue(writer, &mut shared, bytes);
    Ok(())
}

/// 单会话草稿合并进影子状态后入队。
pub(super) fn submit_draft(session_id: &str, draft: Draft) -> Result<(), String> {
    let writer = writer();
    let mut shared = lock(writer);
    let Some(shadow) = shared.shadow.as_mut() else {
        return Err("工作台尚未加载，拒绝写入草稿".to_string());
    };
    shadow.drafts.insert(session_id.to_owned(), draft);
    let bytes = serde_json::to_vec(shadow).map_err(|error| error.to_string())?;
    enqueue(writer, &mut shared, bytes);
    Ok(())
}

/// 退出/关窗兜底：等待后台把最新快照真正落盘（唯一允许阻塞主线程的持久化时刻）。
pub(super) fn flush() -> Result<(), String> {
    let writer = writer();
    let mut shared = lock(writer);
    let deadline = Instant::now() + FLUSH_TIMEOUT;
    while shared.pending.is_some() || shared.writing {
        if let Some(sequence) = shared.deadline.as_mut() {
            // 退出时不等待防抖窗口：立刻到点。
            *sequence = Instant::now();
        }
        writer.cond.notify_all();
        let now = Instant::now();
        if now >= deadline {
            return Err("工作台持久化冲刷超时".to_string());
        }
        shared = writer
            .cond
            .wait_timeout(shared, deadline - now)
            .unwrap_or_else(|error| error.into_inner())
            .0;
    }
    match shared.last_error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn enqueue(writer: &Writer, shared: &mut State, bytes: Vec<u8>) {
    shared.pending = Some(bytes);
    shared.deadline = Some(Instant::now() + DEBOUNCE);
    writer.cond.notify_all();
}

fn writer_loop(writer: Arc<Writer>) {
    loop {
        let bytes = {
            let mut shared = lock(&writer);
            loop {
                if shared.writing {
                    shared = writer
                        .cond
                        .wait(shared)
                        .unwrap_or_else(|error| error.into_inner());
                    continue;
                }
                match shared.deadline {
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        shared = writer
                            .cond
                            .wait_timeout(shared, deadline - now)
                            .unwrap_or_else(|error| error.into_inner())
                            .0;
                    }
                    None => {
                        shared = writer
                            .cond
                            .wait(shared)
                            .unwrap_or_else(|error| error.into_inner());
                    }
                }
            }
            match shared.pending.take() {
                Some(bytes) => {
                    shared.deadline = None;
                    shared.writing = true;
                    bytes
                }
                None => continue,
            }
        };
        let result = write_bytes(&bytes);
        let mut shared = lock(&writer);
        shared.writing = false;
        if let Err(error) = result {
            eprintln!("[qaqh-persist] 工作台落盘失败：{error}");
            shared.last_error = Some(error);
        }
        writer.cond.notify_all();
    }
}

/// 实际落盘路径：生产恒为 `persist::path()`，测试可重定向到隔离临时目录。
pub(crate) fn target_path() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = test_path() {
        return path;
    }
    super::persist::path()
}

#[cfg(test)]
static TEST_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
#[cfg(test)]
static TEST_SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn test_path() -> Option<PathBuf> {
    TEST_PATH
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

/// 测试隔离执行：串行化所有触碰持久化写入器的测试，并把读写重定向到独立临时文件。
#[cfg(test)]
pub(crate) fn isolated_test_run<T>(run: impl FnOnce() -> T) -> T {
    let _serial = TEST_SERIAL
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _ = flush();
    let dir = std::env::temp_dir().join(qaqh_gpui_wire::ids::new_id("qaqh-persist-test"));
    std::fs::create_dir_all(&dir).expect("create isolated persist test dir");
    *TEST_PATH.lock().unwrap_or_else(|error| error.into_inner()) = Some(dir.join("workbench.json"));
    let result = run();
    let _ = flush();
    *TEST_PATH.lock().unwrap_or_else(|error| error.into_inner()) = None;
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// 原子写：临时文件 + `fsync` + rename（权限 0600）；内容未变时跳过落盘。
fn write_bytes(text: &[u8]) -> Result<(), String> {
    let path: PathBuf = target_path();
    std::fs::create_dir_all(path.parent().expect("workbench parent"))
        .map_err(|error| error.to_string())?;
    if std::fs::read(&path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    let temp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|error| error.to_string())?;
    write_all_and_sync(&mut file, text)?;
    std::fs::rename(temp, path).map_err(|error| error.to_string())
}

fn write_all_and_sync(file: &mut std::fs::File, text: &[u8]) -> Result<(), String> {
    use std::io::Write;
    file.write_all(text)
        .and_then(|_| file.sync_all())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_coalesces_rapid_saves_into_final_snapshot() {
        isolated_test_run(|| {
            let mut state = Workbench {
                recent_session: Some("ses_first".into()),
                ..Workbench::default()
            };
            submit_workbench(&state).expect("seed shadow");
            state.recent_session = Some("ses_second".into());
            state.collapsed = vec!["ws-a".into()];
            submit_workbench(&state).expect("second save");
            state.recent_session = Some("ses_final".into());
            submit_workbench(&state).expect("third save");

            // 150ms 防抖窗口内绝不能已落盘首个快照。
            assert!(!target_path().exists(), "防抖窗口内后台写入器不应提前落盘");
            flush().expect("flush drains pending snapshot to disk");
            let bytes = std::fs::read(target_path()).expect("workbench file written");
            let disk: Workbench = serde_json::from_slice(&bytes).expect("valid workbench json");
            assert_eq!(disk.recent_session.as_deref(), Some("ses_final"));
            assert_eq!(disk.collapsed, vec!["ws-a".to_string()]);
        });
    }

    #[test]
    fn draft_updates_merge_into_shadow_and_survive_reload() {
        isolated_test_run(|| {
            submit_workbench(&Workbench::default()).expect("seed shadow");
            let draft = Draft {
                text: "你好，草稿".into(),
                ..Draft::default()
            };
            submit_draft("SES-01", draft.clone()).expect("submit draft");
            let updated = Draft {
                text: "修改后的草稿".into(),
                ..Draft::default()
            };
            submit_draft("SES-01", updated.clone()).expect("update draft");
            let other = Draft {
                text: "另一个会话".into(),
                ..Draft::default()
            };
            submit_draft("SES-02", other.clone()).expect("second session draft");
            flush().expect("flush drafts");

            let bytes = std::fs::read(target_path()).expect("workbench file written");
            let disk: Workbench = serde_json::from_slice(&bytes).expect("valid workbench json");
            assert_eq!(
                disk.drafts.get("SES-01").map(|d| d.text.as_str()),
                Some("修改后的草稿")
            );
            assert_eq!(
                disk.drafts.get("SES-02").map(|d| d.text.as_str()),
                Some("另一个会话")
            );
        });
    }

    #[test]
    fn load_seeds_missing_file_and_flushes_default() {
        // 独立进程首次调用前影子状态为空：拒绝写入(不静默丢草稿)。
        isolated_test_run(|| {
            // 通过 flush 已清空在飞写入，但影子状态仍可能是上一条测试残留；
            // 这里只验证空文件场景下 load 缺失文件的种子路径落盘成功。
            let missing_dir =
                std::env::temp_dir().join(qaqh_gpui_wire::ids::new_id("qaqh-persist-load"));
            *TEST_PATH.lock().unwrap_or_else(|error| error.into_inner()) =
                Some(missing_dir.join("workbench.json"));
            let state = super::super::persist::load().expect("missing file seeds defaults");
            assert!(state.drafts.is_empty());
            flush().expect("seed write completes");
            assert!(target_path().exists(), "NotFound 启动加载后必须补建落盘");
            let _ = std::fs::remove_dir_all(&missing_dir);
        });
    }

    #[test]
    fn flush_propagates_last_disk_error() {
        isolated_test_run(|| {
            submit_workbench(&Workbench::default()).expect("seed shadow");
            // 把目标重定向到已存在目录同名路径的父级文件(让 create_dir_all 失败)：
            // 用一个普通文件占据父目录位置，落盘必然失败并留痕 last_error。
            let blocker =
                std::env::temp_dir().join(qaqh_gpui_wire::ids::new_id("qaqh-persist-block"));
            std::fs::write(&blocker, b"x").expect("write blocker file");
            *TEST_PATH.lock().unwrap_or_else(|error| error.into_inner()) =
                Some(blocker.join("workbench.json"));
            let result = flush();
            assert!(result.is_err(), "落盘失败必须经 flush 上抛而非吞错");
            let _ = std::fs::remove_file(&blocker);
        });
    }
}
