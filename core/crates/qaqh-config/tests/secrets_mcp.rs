
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use qaqh_config::config::{Config, interpolate_secret_placeholders, secret_placeholder_names};
use qaqh_config::secrets::SecretStore;
use qaqh_config::persistent::ConfigStore;

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("qaqh-mcp-secrets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn store_at(dir: &Path) -> SecretStore {
    SecretStore::new(dir.join("secrets.toml"))
}

fn load_config(dir: &Path) -> qaqh_config::ConfigResult<Config> {
    let store = ConfigStore::new(dir.join("config.toml"));
    let secrets = store_at(dir);
    Config::load_from_paths_with(store, secrets)
}

#[test]
fn named_secret_roundtrip_and_isolation() {
    let dir = temp_root("roundtrip");
    let store = store_at(&dir);

    assert!(!store.has_mcp("ctx_key"), "未注册 → has=false");
    assert!(store.load_mcp("ctx_key").is_none());
    assert!(store.list_mcp().is_empty());

    store.set_mcp("ctx_key", "sk-one").expect("set ctx_key");
    store
        .set_mcp("figma_pat", "pat-two")
        .expect("set figma_pat");
    assert_eq!(store.load_mcp("ctx_key").as_deref(), Some("sk-one"));
    assert_eq!(store.load_mcp("figma_pat").as_deref(), Some("pat-two"));
    assert_eq!(
        store.list_mcp(),
        vec!["ctx_key", "figma_pat"],
        "list 排序输出"
    );

    store.set_mcp("ctx_key", "sk-one-2").expect("re-set");
    assert_eq!(store.load_mcp("figma_pat").as_deref(), Some("pat-two"));
    store.delete_mcp("ctx_key").expect("delete");
    assert!(!store.has_mcp("ctx_key"));
    assert!(store.load_mcp("ctx_key").is_none());
    assert_eq!(store.load_mcp("figma_pat").as_deref(), Some("pat-two"));

    store.delete_mcp("ctx_key").expect("idempotent delete");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn named_secret_rejects_invalid_names() {
    let dir = temp_root("badname");
    let store = store_at(&dir);

    for bad in [
        "",
        "UPPER",
        "with space",
        "dot.name",
        "中文",
        &"a".repeat(65),
    ] {
        assert!(store.set_mcp(bad, "v").is_err(), "非法名应被拒绝：{bad:?}");
    }

    assert!(!store.has_mcp("UPPER"));
    assert!(store.load_mcp("UPPER").is_none());

    let edge = format!("a{}", "-_".repeat(31));
    store.set_mcp(&edge, "v").expect("64 字符合法");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn dpapi_roundtrip_named_secret() {
    let dir = temp_root("dpapi");
    let store = store_at(&dir);
    store.set_mcp("win_key", "sk-win-secret").expect("set");
    let raw = std::fs::read_to_string(store.path()).expect("read secrets.toml");
    assert!(
        raw.contains("dpapi:"),
        "windows 下 [secrets.mcp] 值应为 dpapi blob"
    );
    assert!(!raw.contains("sk-win-secret"), "明文绝不能落盘");
    assert_eq!(store.load_mcp("win_key").as_deref(), Some("sk-win-secret"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn placeholder_scan_hits_dedups_and_fails_fast() {
    let names =
        secret_placeholder_names("a=${secret:one} b=${secret:two} c=${secret:one}").unwrap();
    assert_eq!(names, vec!["one", "two"], "出现顺序去重");

    assert_eq!(
        secret_placeholder_names("no placeholder").unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        secret_placeholder_names("Bearer ${secret:k}!").unwrap(),
        vec!["k"]
    );

    assert!(secret_placeholder_names("${secret:").is_err(), "未闭合");
    assert!(secret_placeholder_names("${secret:}").is_err(), "空名");
    assert!(secret_placeholder_names("${secret:Bad}").is_err(), "大写");
    assert!(secret_placeholder_names("${secret:a b}").is_err(), "空格");
    assert!(
        secret_placeholder_names("${secret:${secret:a}}").is_err(),
        "嵌套"
    );
}

#[test]
fn interpolate_replaces_all_and_never_leaks_on_miss() {
    let resolve = |name: &str| match name {
        "k1" => Some("v-1".to_owned()),
        _ => None,
    };

    assert_eq!(
        interpolate_secret_placeholders("${secret:k1}+${secret:k1}", resolve).unwrap(),
        "v-1+v-1",
        "同名多出处全部替换"
    );
    assert_eq!(
        interpolate_secret_placeholders("Bearer ${secret:k1}", resolve).unwrap(),
        "Bearer v-1"
    );

    assert_eq!(
        interpolate_secret_placeholders("plain", resolve).unwrap(),
        "plain"
    );

    let err = interpolate_secret_placeholders("${secret:missing}", resolve).unwrap_err();
    assert!(
        err.to_string().contains("missing"),
        "报错应指明 secret 名：{err}"
    );
    assert!(!err.contains("v-1"), "已解析值不能进报错");
}

const CONFIG_WITH_PLACEHOLDER: &str = r#"
[mcp]
enabled = true
idle_shutdown_secs = 60

[mcp.servers.demo]
command = "npx"
args = ["-y", "@demo/server", "--key=${secret:demo_key}"]
env = { API_KEY = "${secret:demo_key}", MODE = "production" }
headers = { Authorization = "Bearer ${secret:demo_key}" }
"#;

#[test]
fn load_fails_fast_on_missing_secret_ref() {
    let dir = temp_root("failfast");
    std::fs::write(dir.join("config.toml"), CONFIG_WITH_PLACEHOLDER).expect("write config");

    let err = load_config(&dir).expect_err("未注册引用应 fail-fast");
    assert!(
        err.to_string().contains("demo_key"),
        "报错应指明缺失的 secret 名：{err}"
    );
    assert!(
        err.to_string().contains("已注册"),
        "报错应列出已注册名单提示"
    );

    store_at(&dir)
        .set_mcp("demo_key", "sk-demo-0001")
        .expect("register");
    let cfg = load_config(&dir).expect("注册后 load 应成功");
    let server = cfg.mcp.servers.get("demo").expect("demo server");
    assert_eq!(
        server.env.get("API_KEY").map(String::as_str),
        Some("${secret:demo_key}"),
        "Config.mcp 必须保留占位符原值（DTO/save 安全，明文只在连接时进子进程 env）"
    );
    assert_eq!(
        server.env.get("MODE").map(String::as_str),
        Some("production")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_scans_env_args_and_headers() {

    let dir = temp_root("scan-args");
    std::fs::write(
        dir.join("config.toml"),
        r#"
[mcp.servers.a]
command = "npx"
args = ["--token=${secret:tok}"]
"#,
    )
    .expect("write");
    assert!(
        load_config(&dir).is_err(),
        "args 中的未注册引用应 fail-fast"
    );

    let dir = temp_root("scan-headers");
    std::fs::write(
        dir.join("config.toml"),
        r#"
[mcp.servers.h]
url = "https://example.com/mcp"
headers = { Authorization = "Bearer ${secret:pat}" }
"#,
    )
    .expect("write");
    assert!(
        load_config(&dir).is_err(),
        "headers 中的未注册引用应 fail-fast"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_placeholder_fails_load() {
    let dir = temp_root("malformed");
    std::fs::write(
        dir.join("config.toml"),
        r#"
[mcp.servers.bad]
command = "npx"
env = { KEY = "${secret:Bad Name}" }
"#,
    )
    .expect("write");
    let err = load_config(&dir).expect_err("残缺占位符应 fail-fast");
    assert!(
        err.to_string().contains("非法"),
        "应提示占位符名非法：{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_roundtrip_keeps_placeholder_never_plaintext() {
    let dir = temp_root("save-keep");
    std::fs::write(dir.join("config.toml"), CONFIG_WITH_PLACEHOLDER).expect("write");
    store_at(&dir)
        .set_mcp("demo_key", "sk-demo-SAVE-0001")
        .expect("register");

    let cfg = load_config(&dir).expect("load");

    let store = ConfigStore::new(dir.join("config.toml"));
    cfg.save_with(&store, &store_at(&dir)).expect("save");

    let saved = std::fs::read_to_string(dir.join("config.toml")).expect("read back");
    assert!(
        saved.contains("${secret:demo_key}"),
        "save 必须保留占位符（而非解析值）：{saved}"
    );
    assert!(
        !saved.contains("sk-demo-SAVE-0001"),
        "save 绝不能把明文写进 config.toml（审计 P0-1 前车之鉴）"
    );

    assert_eq!(
        store_at(&dir).load_mcp("demo_key").as_deref(),
        Some("sk-demo-SAVE-0001")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
