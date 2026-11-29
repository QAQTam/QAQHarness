//! T-2-1 回归：远端文件浏览的路径白名单（安全审查 P0-1）。
//!
//! v4.12 P6-2：V2 `handle("fs.list"/"fs.read")` 字符串分发面已物理拆除，
//! 白名单保留为 `QaqhService::{list_remote_directory, read_remote_file}` 两个
//! 强类型方法——本测试直连它们，覆盖的仍是真实服务路径而不是私有函数。
//!
//! 隔离：整个用例把 `QAQH_DATA_DIR` 指向临时目录（`SessionManager::init`
//! 与 `data_dir()` 同源），绝不触达用户真实 `~/.qaqh`。二进制内测试按
//! `.cargo/config.toml` 单线程执行，`set_var` 不会与其它用例竞争。

use std::sync::OnceLock;

static SERVICE: OnceLock<qaqh_runtime::QaqhService> = OnceLock::new();
static WORKSPACE: OnceLock<std::path::PathBuf> = OnceLock::new();
/// 会话 id 现在是 canonical UUID（目录名 == SessionId == seed）。
static SEED: OnceLock<String> = OnceLock::new();

fn seed() -> &'static str {
    SEED.get().expect("session created in service()")
}

fn workspace() -> &'static std::path::Path {
    WORKSPACE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("qaqh-fs-allowlist-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir workspace");
        dir
    })
}

fn service() -> &'static qaqh_runtime::QaqhService {
    SERVICE.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("qaqh-fs-allowlist-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("mkdir data root");
        // SAFETY: 测试独占进程环境；本用例前后成对设置/恢复，测试二进制内串行执行。
        unsafe {
            std::env::set_var("QAQH_DATA_DIR", root.join("data"));
        }
        let service = qaqh_runtime::QaqhService::init(qaqh_types::platform::data_dir());
        // 业务行:cwd 落 SQLite —— 白名单(`allowed_roots`)与 scope 判定的
        // 唯一读取源就是 `sessions.cwd`。
        let workspace_text = workspace().to_str().expect("utf8 workspace").to_string();
        let session_id = service.owners().allocate_session();
        service
            .owners()
            .db()
            .write_blocking({
                let session_id = session_id.clone();
                move |conn| {
                    qaqh_session::db::sessions::create_session(
                        conn,
                        &qaqh_session::db::sessions::NewSession {
                            session_id,
                            parent_session_id: None,
                            title: "fs allowlist".into(),
                            title_source: Some("user".into()),
                            cwd: Some(workspace_text),
                            model: Some("test-model".into()),
                            tool_mode: None,
                            model_selection: None,
                            custom_tools: None,
                            frozen_annotation: None,
                            ephemeral: false,
                        },
                    )
                }
            })
            .expect("business row");
        let _ = SEED.set(session_id);
        service
    })
}

const MAX_BYTES: u64 = 256 * 1024;

fn read(path: &str) -> qaqh_runtime::QaqhResult<qaqh_runtime::service::fs_allowlist::FsReadResult> {
    service().read_remote_file(path, MAX_BYTES, None)
}

fn list(path: &str) -> qaqh_runtime::QaqhResult<Vec<qaqh_runtime::service::fs_allowlist::FsEntry>> {
    service().list_remote_directory(path, None)
}

fn read_scoped(
    path: &str,
    session_id: &str,
) -> qaqh_runtime::QaqhResult<qaqh_runtime::service::fs_allowlist::FsReadResult> {
    service().read_remote_file(path, MAX_BYTES, Some(session_id))
}

/// 反向：会话工作区（允许根之一）必须仍可浏览，白名单不能收得过窄。
#[test]
fn fs_list_allows_session_workspace() {
    std::fs::write(workspace().join("hello.txt"), "hi\n").expect("seed file");
    let entries = list(workspace().to_str().expect("utf8 workspace"))
        .expect("session workspace must stay listable");
    assert!(
        entries.iter().any(|entry| entry.name == "hello.txt"),
        "seeded file must be listed"
    );
}

/// 反向：工作区内的普通文件必须仍可读。
#[test]
fn fs_read_allows_workspace_file() {
    let file = workspace().join("hello.txt");
    let value = read(file.to_str().expect("utf8 file")).expect("workspace file must stay readable");
    assert_eq!(value.content, "hi\n");
}

/// `..` 逃逸不得借允许根前缀混过去。
#[test]
fn fs_read_rejects_dotdot_escape() {
    let escaped = workspace().join("..").join("etc").join("passwd");
    let error =
        read(escaped.to_str().expect("utf8 escape")).expect_err("dotdot escape must be rejected");
    assert!(error.is_forbidden(), "{error}");
}

/// 任意绝对路径（非允许根）必须被拒。
#[test]
fn fs_read_rejects_arbitrary_absolute_path() {
    let error = read("/etc/hostname").expect_err("/etc/hostname must be rejected");
    assert!(error.is_forbidden(), "{error}");
}

/// WebUI 网关注入 `scope_session_id` 后，读取必须同时落在该会话的 cwd 内。
#[test]
fn fs_read_scope_allows_only_active_session_workspace() {
    let file = workspace().join("hello.txt");
    let value =
        read_scoped(file.to_str().expect("utf8 file"), seed()).expect("active seed file must read");
    assert_eq!(value.content, "hi\n");
}

/// 其它会话的 cwd 即使存在于全局 allowed_roots，也不能越过 active session scope。
#[test]
fn fs_read_scope_rejects_other_session_workspace() {
    let other_workspace =
        std::env::temp_dir().join(format!("qaqh-fs-allowlist-other-{}", std::process::id()));
    std::fs::create_dir_all(&other_workspace).expect("mkdir other workspace");
    let other_file = other_workspace.join("secret.txt");
    std::fs::write(&other_file, "other\n").expect("seed other file");
    let other_session = "fs-other-seed";
    let other_cwd = other_workspace
        .to_str()
        .expect("utf8 other workspace")
        .to_string();
    service()
        .owners()
        .db()
        .write_blocking(move |conn| {
            qaqh_session::db::sessions::create_session(
                conn,
                &qaqh_session::db::sessions::NewSession {
                    session_id: other_session.to_string(),
                    parent_session_id: None,
                    title: "fs allowlist other".into(),
                    title_source: Some("user".into()),
                    cwd: Some(other_cwd),
                    model: Some("test-model".into()),
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                },
            )
        })
        .expect("other business row");

    let error = read_scoped(other_file.to_str().expect("utf8 other file"), seed())
        .expect_err("cross-seed workspace read must be rejected");
    assert!(error.is_forbidden(), "{error}");
}
