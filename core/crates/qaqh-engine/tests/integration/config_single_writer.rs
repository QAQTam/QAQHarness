
use std::path::PathBuf;

use qaqh_engine::QaqhService;
use serde_json::json;

fn temp_root() -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("qaqh-config-single-writer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp root");
    root
}

#[tokio::test]
async fn daemon_config_actions_share_one_write_port() {
    let root = temp_root();

    unsafe { std::env::set_var("QAQH_DATA_DIR", &root) };
    let service = QaqhService::init(qaqh_config_schema::platform::data_dir());

    let patch: qaqh_config_schema::profile::ConfigPatch = serde_json::from_value(json!({
        "sessionIdleUnloadSecs": 240,
    }))
    .expect("valid config patch");
    service
        .save_config_patch(patch)
        .await
        .expect("config.save");

    service
        .set_permission_level(2)
        .await
        .expect("permission update");

    let cfg = qaqh_config::Config::load().expect("reload config");
    assert_eq!(cfg.permission_level, 2);
    assert_eq!(
        cfg.session_idle_unload_secs, 240,
        "permission write must not drop session_idle_unload_secs"
    );

    let _ = std::fs::remove_dir_all(root);
}
