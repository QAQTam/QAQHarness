#![allow(clippy::unwrap_used)]

#[cfg(unix)]
mod unix_only {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use qaqh_config::config::{McpConfig, McpServerConfig, McpTransportKind};
    use qaqh_mcp::adapter::{STDERR_RING_BYTES, stderr_tail};
    use qaqh_mcp::connection::LifecycleSettings;
    use qaqh_mcp::McpManager;

    const SECRET: &str = "sk-stderr-ring-7f4a2b";

    fn failing_server_cfg(tag: &str) -> McpConfig {
        let script = format!(
            "i=0; while [ $i -lt 900 ]; do echo \"noise-$i-xxxxxxxxxxxxxxxxxxxxxxxxxx\" >&2; i=$((i+1)); done; echo \"fatal: $API_TOKEN\" >&2; exit 7",
        );
        let server = McpServerConfig {
            transport: McpTransportKind::Stdio,
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script],
            env: BTreeMap::from([("API_TOKEN".to_owned(), SECRET.to_owned())]),
            url: String::new(),
            headers: BTreeMap::new(),
            tools: None,
            resources_enabled: false,
            default_timeout_secs: 10,
            max_concurrent_calls: 1,
            cwd: String::new(),
            enabled: true,
            origin: qaqh_config::config::McpServerOrigin::Local,
        };
        McpConfig {
            enabled: None,
            idle_shutdown_secs: 0,
            servers: BTreeMap::from([(tag.to_owned(), server)]),
            import_external: false,
            inject_resource_env_block: false,
        }
    }

    fn settings() -> LifecycleSettings {
        LifecycleSettings {
            connect_timeout: Duration::from_secs(5),
            reconnect_cooldown: Duration::from_millis(50),
            close_timeout: Duration::from_millis(500),
            idle_tick: Duration::from_millis(20),
            stderr_grace: Duration::from_millis(400),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stdio_probe_failure_surfaces_bounded_redacted_stderr_tail() {
        let tag = format!("stderr-ring-{}", std::process::id());
        let manager = McpManager::with_settings(failing_server_cfg(&tag), settings());
        let error = match manager.get_or_connect(&tag).await {
            Ok(_) => panic!("a server that exits 7 must not connect"),
            Err(error) => error,
        };

        let message = error.message.clone();
        assert!(
            message.contains("stderr:"),
            "失败原因必须携带 stderr 诊断: {message}"
        );
        assert!(
            message.contains("fatal:"),
            "stderr 尾部必须包含进程最后的报错行: {message}"
        );
        assert!(
            !message.contains(SECRET),
            "stderr 诊断不得泄露环境变量明文: {message}"
        );

        let tail = stderr_tail(&tag);
        assert!(!tail.is_empty(), "环形缓冲必须有内容");
        assert!(
            tail.len() <= STDERR_RING_BYTES,
            "环形缓冲必须严格有界（{} > {STDERR_RING_BYTES}）",
            tail.len()
        );
        assert!(
            tail.contains("fatal:"),
            "保留的必须是尾部而不是头部: {tail}"
        );
        assert!(
            !tail.contains("noise-0-"),
            "超过 4 KiB 的头部内容必须已被丢弃: {tail}"
        );
        assert!(
            tail.contains("[redacted]"),
            "命中密钥值的片段必须脱敏: {tail}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stderr_ring_is_scoped_per_server() {
        let tag_a = format!("stderr-scope-a-{}", std::process::id());
        let tag_b = format!("stderr-scope-b-{}", std::process::id());
        let mut cfg = failing_server_cfg(&tag_a);
        let mut second = cfg.servers.get(&tag_a).unwrap().clone();
        second.env.clear();
        cfg.servers.insert(tag_b.clone(), second);
        let manager = McpManager::with_settings(cfg, settings());

        let _ = manager.get_or_connect(&tag_a).await;
        assert!(
            stderr_tail(&tag_b).is_empty(),
            "未启动的 server 不得读到别的 server 的 stderr"
        );
    }
}