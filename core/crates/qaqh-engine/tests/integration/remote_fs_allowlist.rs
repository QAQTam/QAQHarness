
use std::sync::OnceLock;

static SERVICE: OnceLock<qaqh_engine::QaqhService> = OnceLock::new();
static WORKSPACE: OnceLock<std::path::PathBuf> = OnceLock::new();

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

fn service() -> &'static qaqh_engine::QaqhService {
    SERVICE.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("qaqh-fs-allowlist-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("mkdir data root");

        unsafe {
            std::env::set_var("QAQH_DATA_DIR", root.join("data"));
        }
        let service = qaqh_engine::QaqhService::init(qaqh_config_schema::platform::data_dir());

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
                            backend_kind: "native".into(),
                            acp_agent_id: None,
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

fn read(path: &str) -> qaqh_engine::QaqhResult<qaqh_engine::service::fs_allowlist::FsReadResult> {
    service().read_remote_file(path, MAX_BYTES, None)
}

fn list(path: &str) -> qaqh_engine::QaqhResult<Vec<qaqh_engine::service::fs_allowlist::FsEntry>> {
    service().list_remote_directory(path, None)
}

fn read_scoped(
    path: &str,
    session_id: &str,
) -> qaqh_engine::QaqhResult<qaqh_engine::service::fs_allowlist::FsReadResult> {
    service().read_remote_file(path, MAX_BYTES, Some(session_id))
}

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

#[test]
fn fs_read_allows_workspace_file() {
    let file = workspace().join("hello.txt");
    let value = read(file.to_str().expect("utf8 file")).expect("workspace file must stay readable");
    assert_eq!(value.content, "hi\n");
}

#[test]
fn fs_read_rejects_dotdot_escape() {
    let escaped = workspace().join("..").join("etc").join("passwd");
    let error =
        read(escaped.to_str().expect("utf8 escape")).expect_err("dotdot escape must be rejected");
    assert!(error.is_forbidden(), "{error}");
}

#[test]
fn fs_read_rejects_arbitrary_absolute_path() {
    let error = read("/etc/hostname").expect_err("/etc/hostname must be rejected");
    assert!(error.is_forbidden(), "{error}");
}

#[test]
fn fs_read_scope_allows_only_active_session_workspace() {
    let file = workspace().join("hello.txt");
    let value =
        read_scoped(file.to_str().expect("utf8 file"), seed()).expect("active seed file must read");
    assert_eq!(value.content, "hi\n");
}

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
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )
        })
        .expect("other business row");

    let error = read_scoped(other_file.to_str().expect("utf8 other file"), seed())
        .expect_err("cross-seed workspace read must be rejected");
    assert!(error.is_forbidden(), "{error}");
}
