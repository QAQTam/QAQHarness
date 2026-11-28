#![cfg_attr(not(test), forbid(unsafe_code))]

mod axum_server;
mod server;
mod tls;
mod v3_bridge;
// v4.6 P3-4：RingingV3 服务端（物理隔离目录，ADR-0042 铁律 3）。
mod v3_server;
mod zed_integration;

use qaqh_client::discovery::data_dir;
use qaqh_client::v3::{ClientError, V3Client};
use qaqh_ringing_v3::{
    ControlRequest, ControlResponse, SessionRequest, SessionResponse, SystemRequest, SystemResponse,
};
// SplitFileLogger 的 `writeln!(file, ...)`(MutexGuard<File>)需要 Write trait。
use std::io::Write as _;

/// 诊断日志 sink：daemon 此前无任何 logger 初始化，agent loop（前 msgloop crate，现
/// runtime/agent）的 [COMPACT]/[TURN] 等 log::error/warn 全部丢弃，压缩失败等原因无从追查。
/// 追加写入 `<数据目录>/qaqh-daemon.log`（Windows: `%USERPROFILE%\.qaqh`）。
///
/// gate 诊断拆分：`qaqh_gate::*` 目标（wire 级参数/身份埋点）与 daemon.log 里
/// file_cache 之类的高频日志彻底分流到 `<数据目录>/qaqh-gate.log`——主日志
/// 被 CACHE invalidated 刷屏后，wire 排查只能靠翻页。路由键是 log target 前缀，
/// 格式与主日志一致；gate 文件打开失败时全部回退主日志（诊断可丢，日志不能丢）。
fn init_file_logging() {
    struct SplitFileLogger {
        daemon: std::sync::Mutex<std::fs::File>,
        gate: Option<std::sync::Mutex<std::fs::File>>,
    }
    impl log::Log for SplitFileLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }
        fn log(&self, record: &log::Record) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let routed = self
                .gate
                .as_ref()
                .filter(|_| record.target().starts_with("qaqh_gate"))
                .unwrap_or(&self.daemon);
            let Ok(mut file) = routed.lock() else {
                return;
            };
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let _ = writeln!(
                file,
                "[{secs}] {:<5} {}: {}",
                record.level(),
                record.target(),
                record.args()
            );
        }
        fn flush(&self) {}
    }
    // 与 platform::data_dir() 同根：多实例（QAQH_DATA_DIR）时日志必须落在
    // 各自数据根，否则两个 daemon 混写同一文件（冒烟测试实证）。
    let open = |name: &str| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(qaqh_types::platform::data_dir().join(name))
            .ok()
    };
    let Some(daemon) = open("qaqh-daemon.log") else {
        return;
    };
    let gate = open("qaqh-gate.log");
    let _ = log::set_boxed_logger(Box::new(SplitFileLogger {
        daemon: std::sync::Mutex::new(daemon),
        gate: gate.map(std::sync::Mutex::new),
    }));
    log::set_max_level(log::LevelFilter::Info);
}

fn main() {
    // helper 子命令（stdin 协议与 PTY 模式共用 helper_main 的 argv 分发）。
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some(qaqh_sandbox::HELPER_SUBCOMMAND) | Some(qaqh_sandbox::HELPER_PTY_SUBCOMMAND)
    ) {
        std::process::exit(qaqh_sandbox::helper_main());
    }
    init_file_logging();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("status") => status(),
        Some("stop") => stop(),
        Some("server") => {
            // 审计 H3：默认 loopback + 固定端口；跨端（LAN）必须显式 `--bind`
            // 且强制显式 `--token`（明文 HTTP 上 Bearer token 可被嗅探）。
            qaqh_runtime::cache_system_path();
            qaqh_runtime::detect_os_info();
            let capabilities = qaqh_sandbox::configure_from_current_exe();
            log::info!("sandbox capabilities: {capabilities:?}");
            let config = match server::ServerNetworkConfig::parse(&args[1..]) {
                Ok(config) => config,
                Err(error) => {
                    eprintln!("qaqh-daemon: {error}");
                    std::process::exit(2);
                }
            };
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            let result = runtime.block_on(async {
                let result = server::run_with(config).await;
                // P1-1：收尾必须在**宿主 runtime 还在被驱动**时 await。mcp/lsp
                // 的 transport actor 现在就挂在宿主上，`block_on` 返回后再找它们
                // 收尾等于自己等自己（旧实现靠各自的专属 runtime 才能那样写）。
                // MCP 优雅收尾（PR-M1-5）：置闸 + 逐连接 cancel → transport close
                // → 子进程组杀兜底；必须显式调用——进程 exit 路径不跑 Drop，
                // 跳过则 MCP server 子进程成孤儿。
                qaqh_mcp::shutdown_global().await;
                result
            });
            if let Err(error) = result {
                eprintln!("qaqh-daemon: {error}");
                std::process::exit(1);
            }
        }
        Some("acp") => {
            // Zed 等 ACP 宿主拉起的 stdio 桥:stdout 是 JSON-RPC 协议通道,
            // 诊断一律走 stderr/文件日志,不得污染 stdout。
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            let result = runtime.block_on(async {
                let result = qaqh_acp::run_stdio().await;
                // P1-1 后与 server/run 分支同形：在宿主 runtime 内 await。
                qaqh_mcp::shutdown_global().await;
                result
            });
            if let Err(error) = result {
                eprintln!("qaqh-daemon: {error}");
                std::process::exit(1);
            }
        }
        Some("run") | Some("--acp") | None => {
            // Preserve the complete interactive PATH for workers; OS/toolchain
            // probing runs once here at daemon startup (populates prompt.rs
            // OS_INFO/TOOLS_INFO for {{OS}}/{{TOOLS}} in the system prompt).
            qaqh_runtime::cache_system_path();
            qaqh_runtime::detect_shell();
            qaqh_runtime::detect_os_info();
            let capabilities = qaqh_sandbox::configure_from_current_exe();
            log::info!("sandbox capabilities: {capabilities:?}");
            if args.iter().any(|arg| arg == "--acp") {
                // 本地一次性接线:把 agent_servers 条目写进 Zed 设置(若 Zed
                // 在装)。失败只报告,daemon 照常启动。
                match std::env::current_exe() {
                    Ok(exe) => match zed_integration::install(&exe) {
                        Ok(report) => {
                            println!("Zed 接入:{report}");
                            log::info!("[zed] {report}");
                        }
                        Err(message) => {
                            println!("Zed 接入未完成:{message}");
                            log::warn!("[zed] {message}");
                        }
                    },
                    Err(error) => println!("Zed 接入未完成:无法定位本二进制: {error}"),
                }
            }
            let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
            let result = runtime.block_on(async {
                let result = server::run().await;
                // MCP 优雅收尾（同上）：显式 shutdown_all 防子进程孤儿，
                // 且必须在宿主 runtime 仍被驱动时 await（P1-1）。
                qaqh_mcp::shutdown_global().await;
                result
            });
            if let Err(error) = result {
                eprintln!("qaqh-daemon: {error}");
                std::process::exit(1);
            }
        }
        Some("todo") => std::process::exit(todo_cli(&args[1..])),
        Some("mcp") => std::process::exit(mcp_cli(&args[1..])),
        Some("marketplace") => std::process::exit(marketplace_cli(&args[1..])),
        Some(command) => {
            eprintln!(
                "unknown command: {command}; expected run [--acp], acp, server, status, stop, todo, mcp, or marketplace"
            );
            std::process::exit(2);
        }
    }
}

/// CLI 一次性 V3 连接口径:本地 IPC(`daemon.endpoint`),不拉起 daemon。
/// V2 HTTP 控制面(daemon.json + /control/v1/*)随 v4.8 物理退役。
fn status() {
    let outcome = tokio::runtime::Runtime::new()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                match client
                    .call(ControlRequest::System(SystemRequest::Health))
                    .await
                    .map_err(|error| error.to_string())?
                {
                    ControlResponse::System(SystemResponse::Health { uptime_ms, peers }) => {
                        Ok(format!("running uptime_ms={uptime_ms} peers={peers}"))
                    }
                    other => Err(format!("unexpected health reply: {other:?}")),
                }
            })
        });
    match outcome {
        Ok(message) => println!("{message}"),
        Err(error) => {
            println!("stopped ({error})");
            std::process::exit(1);
        }
    }
}

fn stop() {
    let outcome = tokio::runtime::Runtime::new()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                // daemon 回完 StopAck 即进入停机流程,连接可能抢先关闭:
                // Transport 级失败在 stop 语义里等价于"请求已送达"。
                match client
                    .call(ControlRequest::System(SystemRequest::Stop {
                        graceful: true,
                    }))
                    .await
                {
                    Ok(ControlResponse::System(SystemResponse::StopAck {
                        accepted,
                        reason,
                    })) => {
                        if accepted {
                            Ok("daemon stopping".to_string())
                        } else {
                            Err(format!(
                                "daemon rejected stop request: {}",
                                reason.unwrap_or_default()
                            ))
                        }
                    }
                    Err(ClientError::Transport(_)) => Ok("daemon stopping".to_string()),
                    Err(error) => Err(error.to_string()),
                    other => Err(format!("unexpected stop reply: {other:?}")),
                }
            })
        });
    match outcome {
        Ok(message) => println!("{message}"),
        Err(error) => eprintln!("{error}"),
    }
}

// ───────────────────────── todo CLI(V3 单栈:查询走 Session 域) ─────────────────────────
//
// 路线:`connect_local` → `SessionRequest::List`(缺省 seed 时仅一个活跃会话
// 自动取用)→ `GetTodos` 快照。`todo set` 已随 RingingV2 命令面退役——todo
// 写入统一走会话内 TodoWrite 工具(进程内互斥/推送链路不受 CLI 直写破坏)。

fn todo_cli(args: &[String]) -> i32 {
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!("usage: qaqh-daemon todo list [--seed S]");
        eprintln!("       (`todo set` 已随 V2 栈退役;todo 写入走会话内 TodoWrite 工具)");
        return 2;
    };
    let mut seed: Option<String> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("todo: --seed requires a value");
                    return 2;
                };
                seed = Some(value.clone());
                index += 2;
            }
            other => {
                eprintln!("todo: unexpected argument {other}");
                return 2;
            }
        }
    }
    match action {
        "list" => todo_list(seed),
        "set" => {
            eprintln!("todo: `todo set` 已随 RingingV2 栈退役;todo 写入请走会话内 TodoWrite 工具");
            2
        }
        other => {
            eprintln!("todo: unknown action {other}; expected list");
            2
        }
    }
}

fn todo_list(seed: Option<String>) -> i32 {
    let outcome = tokio::runtime::Runtime::new()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                let session_id = match seed {
                    Some(seed) => seed,
                    None => {
                        let sessions = match client
                            .call(ControlRequest::Session(SessionRequest::List {
                                include_archived: false,
                            }))
                            .await
                            .map_err(|error| error.to_string())?
                        {
                            ControlResponse::Session(SessionResponse::Sessions(list)) => list,
                            other => {
                                return Err(format!("unexpected session list reply: {other:?}"));
                            }
                        };
                        match sessions.as_slice() {
                            [only] => only.session_id.to_string(),
                            [] => return Err("no sessions exist yet".to_string()),
                            many => {
                                let candidates = many
                                    .iter()
                                    .take(8)
                                    .map(|session| session.session_id.to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                return Err(format!(
                                    "multiple sessions running; specify --seed (candidates: {candidates})"
                                ));
                            }
                        }
                    }
                };
                let session_id = qaqh_core_vocab::SessionId::new(session_id.as_str())
                    .map_err(|error| error.to_string())?;
                let todos = match client
                    .call(ControlRequest::Session(SessionRequest::GetTodos { session_id }))
                    .await
                    .map_err(|error| error.to_string())?
                {
                    ControlResponse::Session(SessionResponse::Todos(snapshot)) => snapshot,
                    other => return Err(format!("unexpected todos reply: {other:?}")),
                };
                print_todos(&todos);
                Ok(())
            })
        });
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("todo: {error}");
            1
        }
    }
}

fn print_todos(snapshot: &qaqh_ringing_v3::TodoListSnapshot) {
    if snapshot.items.is_empty() {
        println!("(no todos)");
        return;
    }
    for item in &snapshot.items {
        let marker = match item.status.as_str() {
            "in_progress" => "~",
            "completed" => "x",
            "cancelled" => "-",
            _ => " ",
        };
        println!("- [{marker}] {} {}", item.id, item.title);
        if let Some(evidence) = &item.evidence {
            println!("      evidence: {evidence}");
        }
    }
    if let Some(current) = &snapshot.current_id {
        println!("current: {current}");
    }
    let counts = &snapshot.counts;
    println!(
        "total={} pending={} in_progress={} completed={} cancelled={}",
        counts.total, counts.pending, counts.in_progress, counts.completed, counts.cancelled
    );
}


fn cli_instance_id() -> String {
    format!(
        "cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    )
}

// ───────────────────────── mcp CLI（PR-M3-2 路线 B：显式导入） ─────────────────────────
//
// 路线：扫描外部 MCP 配置（Codex `~/.codex/config.toml` / Claude Code 用户级
// `~/.claude.json` / opencode `~/.config/opencode/opencode.json` /
// 项目级 `.mcp.json`）→ 默认 dry-run 列出候选 → `--exec`
// 写入 QAQH config.toml [mcp.servers] + secrets.toml [secrets.mcp]
// （env 占位符化，D4 信任边界不扩）。项目级源是仓库内他人提交的文件——
// 每个 server 必须逐个确认（供应链面，设计见 mcp_import.rs 头注）。
//
// 用法：
//   qaqh-daemon mcp import --from codex|claude|opencode|claude-project|generic [--root DIR] [--exec]

fn mcp_cli(args: &[String]) -> i32 {
    use qaqh_config::mcp_import::{ExternalServer, ExternalSource};
    use qaqh_types::ConfigStore;
    use std::path::Path;

    // args[0] = 子命令（import）；未来可扩 list/remove 等。
    let args = match args.first().map(String::as_str) {
        Some("import") => &args[1..],
        Some(other) => {
            eprintln!("mcp: unknown subcommand {other:?}; expected import");
            return 2;
        }
        None => {
            eprintln!(
                "usage: qaqh-daemon mcp import --from codex|claude|opencode|claude-project|generic [--root DIR] [--exec]"
            );
            return 2;
        }
    };

    let mut from: Option<ExternalSource> = None;
    let mut root: Option<String> = None;
    let mut exec = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--from" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!(
                        "mcp import: --from requires a value (codex|claude|opencode|claude-project|generic)"
                    );
                    return 2;
                };
                from = Some(match value.as_str() {
                    "codex" => ExternalSource::Codex,
                    "claude" => ExternalSource::ClaudeUser,
                    "opencode" => ExternalSource::Opencode,
                    "claude-project" => ExternalSource::ClaudeProject,
                    "generic" => ExternalSource::Generic,
                    other => {
                        eprintln!("mcp import: unknown source {other:?}");
                        return 2;
                    }
                });
                i += 2;
            }
            "--root" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!("mcp import: --root requires a directory");
                    return 2;
                };
                root = Some(value.clone());
                i += 2;
            }
            "--exec" => {
                exec = true;
                i += 1;
            }
            other => {
                eprintln!("mcp import: unexpected argument {other}");
                return 2;
            }
        }
    }
    let Some(source) = from else {
        eprintln!(
            "usage: qaqh-daemon mcp import --from codex|claude|opencode|claude-project|generic [--root DIR] [--exec]"
        );
        return 2;
    };
    if source == ExternalSource::ClaudeProject && root.is_none() {
        eprintln!("mcp import: claude-project requires --root DIR (project directory)");
        return 2;
    }
    if source == ExternalSource::Generic && root.is_none() {
        eprintln!("mcp import: generic requires --root <path-to-json> (IDE MCP config file)");
        return 2;
    }

    // 扫描候选。
    let servers: Vec<ExternalServer> = match source {
        ExternalSource::Codex => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_codex(&paths.codex)
        }
        ExternalSource::ClaudeUser => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_claude(&paths.claude, ExternalSource::ClaudeUser)
        }
        ExternalSource::Opencode => {
            let paths = qaqh_config::mcp_import::default_user_paths();
            qaqh_config::mcp_import::scan_opencode(&paths.opencode)
        }
        ExternalSource::ClaudeProject => {
            let path = Path::new(root.as_deref().unwrap_or(".")).join(".mcp.json");
            qaqh_config::mcp_import::scan_claude(&path, ExternalSource::ClaudeProject)
        }
        ExternalSource::Generic => {
            // ADR-0025：任意 IDE 的 JSON 配置（mcpServers/mcp/context_servers/
            // servers 四键自动识别），走 B 路线显式导入 + 逐 server 审批。
            let path = Path::new(root.as_deref().unwrap_or("."));
            qaqh_config::mcp_import::scan_generic_json(path, ExternalSource::Generic)
        }
        ExternalSource::Marketplace => {
            eprintln!("mcp import: marketplace 源走 `qaqh-daemon marketplace install`");
            return 2;
        }
    };
    if servers.is_empty() {
        println!("no MCP servers found for source {}", source.from_flag());
        return 0;
    }

    // 候选展示 + 审批面。
    println!(
        "found {} MCP server(s) from {}:",
        servers.len(),
        source.from_flag()
    );
    for server in &servers {
        let endpoint = if server.command.is_empty() {
            format!("url={}", server.url)
        } else {
            format!("command={:?} args={:?}", server.command, server.args)
        };
        println!(
            "  - {} [{endpoint}] env-keys={:?}",
            server.name,
            server.env.keys().collect::<Vec<_>>()
        );
    }
    if !exec {
        println!("(dry-run; re-run with --exec to import)");
        return 0;
    }

    // --exec：审批回调 + 写入。
    let confirm = |server: &ExternalServer| -> bool {
        if source != ExternalSource::ClaudeProject && source != ExternalSource::Generic {
            return true; // 用户级源：文件本就属于当前用户，不重复确认。
        }
        print!(
            "import {} from external config ({}) (may contain third-party commands)? [y/N] ",
            server.name,
            source.from_flag()
        );
        use std::io::Write as _;
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("y") {
            true
        } else {
            println!("  -> rejected");
            false
        }
    };

    let store = ConfigStore::default_location();
    let secrets = qaqh_config::secrets::SecretStore::default_location();
    let mut config = match qaqh_config::Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("mcp import: config load failed: {error}");
            return 1;
        }
    };
    let report = match qaqh_config::mcp_import::import_servers(
        &servers,
        &confirm,
        &mut config.mcp,
        &secrets,
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("mcp import: {error}");
            return 1;
        }
    };
    if let Err(error) = config.save_with(&store, &secrets) {
        eprintln!("mcp import: config save failed: {error}");
        return 1;
    }
    println!("imported: {:?}", report.imported);
    if !report.skipped_existing.is_empty() {
        println!(
            "skipped (already configured): {:?}",
            report.skipped_existing
        );
    }
    if !report.rejected.is_empty() {
        println!("rejected (not confirmed): {:?}", report.rejected);
    }
    println!("(config saved; restart daemon or wait for config reload to take effect)");
    0
}

// ───────────────────────── marketplace CLI（ADR-0022） ─────────────────────────
//
// 市场注册/安装的用户面。正典清单 = `.agents/plugins/marketplace.json`（中立
// 命名空间，Codex 原生读、occ 配套补丁读）；安装投影面见 qaqh-marketplace
// installer 模块注。
//
// 用法：
//   qaqh-daemon marketplace add --name <n> (--url <git-url> | --local <dir>)
//   qaqh-daemon marketplace list
//   qaqh-daemon marketplace remove --name <n>
//   qaqh-daemon marketplace update --name <n>
//   qaqh-daemon marketplace install --marketplace <m> --plugin <p>
//       --target qaqh|codex|claude [--exec]
//   qaqh-daemon marketplace installed [--target qaqh|codex|claude]
//   qaqh-daemon marketplace uninstall --plugin <p> --target qaqh|codex|claude [--exec]

fn marketplace_cli(args: &[String]) -> i32 {
    use qaqh_marketplace::installer::{self, HostTarget};
    use qaqh_marketplace::manifest;
    use qaqh_marketplace::registry;

    fn home_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
    }

    /// `--flag value` 提取。
    fn flag(args: &[String], name: &str) -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    }

    fn has(args: &[String], name: &str) -> bool {
        args.iter().any(|a| a == name)
    }

    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("usage: qaqh-daemon marketplace add|list|remove|update|install ...（见模块注）");
        return 2;
    };
    let Some(home) = home_dir() else {
        eprintln!("marketplace: 无法定位用户主目录（USERPROFILE/HOME）");
        return 1;
    };
    let rest = &args[1..];

    match sub {
        "add" => {
            let (Some(name), url, local) = (
                flag(rest, "--name"),
                flag(rest, "--url"),
                flag(rest, "--local"),
            ) else {
                eprintln!("marketplace add: --name 必填，--url/--local 二选一");
                return 2;
            };
            match registry::add(
                &home,
                &name,
                &url.unwrap_or_default(),
                &local.unwrap_or_default(),
            ) {
                Ok(entry) => {
                    println!("marketplace {:?} 已注册", entry.name);
                    0
                }
                Err(error) => {
                    eprintln!("marketplace add: {error}");
                    1
                }
            }
        }
        "list" => {
            let rows = registry::list_with_manifests(&home);
            if rows.is_empty() {
                println!("(no marketplaces; add one first)");
                return 0;
            }
            for (entry, manifest) in &rows {
                match manifest {
                    Ok(m) => {
                        println!(
                            "{} [{}]",
                            entry.name,
                            if entry.local.is_empty() {
                                "url"
                            } else {
                                "local"
                            }
                        );
                        for plugin in &m.plugins {
                            println!(
                                "  - {:?} v={} [{}] {}",
                                plugin.name,
                                if plugin.version.is_empty() {
                                    "-"
                                } else {
                                    &plugin.version
                                },
                                if plugin.category.is_empty() {
                                    "-"
                                } else {
                                    &plugin.category
                                },
                                plugin.description,
                            );
                        }
                    }
                    Err(error) => println!("{} [清单不可读: {error}]", entry.name),
                }
            }
            0
        }
        "remove" => {
            let Some(name) = flag(rest, "--name") else {
                eprintln!("marketplace remove: --name 必填");
                return 2;
            };
            match registry::remove(&home, &name) {
                Ok(()) => {
                    println!("marketplace {name:?} 已注销（缓存已删）");
                    0
                }
                Err(error) => {
                    eprintln!("marketplace remove: {error}");
                    1
                }
            }
        }
        "update" => {
            let Some(name) = flag(rest, "--name") else {
                eprintln!("marketplace update: --name 必填");
                return 2;
            };
            match registry::update(&home, &name) {
                Ok(()) => {
                    println!("marketplace {name:?} 已更新");
                    0
                }
                Err(error) => {
                    eprintln!("marketplace update: {error}");
                    1
                }
            }
        }
        "install" => {
            let (Some(marketplace_name), Some(plugin_name), Some(target_flag)) = (
                flag(rest, "--marketplace"),
                flag(rest, "--plugin"),
                flag(rest, "--target"),
            ) else {
                eprintln!("marketplace install: --marketplace/--plugin/--target 必填");
                return 2;
            };
            let exec = has(rest, "--exec");
            let Ok(target) = HostTarget::from_flag(&target_flag) else {
                eprintln!("marketplace install: {target_flag}");
                return 2;
            };
            let market_root = match registry::resolve_root(&home, &marketplace_name) {
                Ok(root) => root,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            let manifest = match manifest::load_manifest(&market_root) {
                Ok(manifest) => manifest,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            let Some(entry) = manifest.plugins.iter().find(|p| p.name == plugin_name) else {
                eprintln!(
                    "marketplace install: 插件 {plugin_name:?} 不在市场 {marketplace_name:?} 清单中"
                );
                return 1;
            };
            let plan = match installer::plan(entry, &market_root, target, &home, &marketplace_name)
            {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("marketplace install: {error}");
                    return 1;
                }
            };
            if !exec {
                println!("install plan ({} -> {}):", entry.name, target.flag());
                for line in plan.describe() {
                    println!("  {line}");
                }
                println!("(dry-run; re-run with --exec)");
                return 0;
            }

            // --exec。市场内容 = 第三方供应链面：MCP server 逐个确认；
            // skill 拷贝随 --exec 直接执行（计划已在上一步 dry-run 呈现）。
            let secrets = qaqh_config::secrets::SecretStore::default_location();
            let report = if target == HostTarget::Qaqh {
                use qaqh_types::ConfigStore;
                let store = ConfigStore::default_location();
                let mut config = match qaqh_config::Config::load() {
                    Ok(config) => config,
                    Err(error) => {
                        eprintln!("marketplace install: config load failed: {error}");
                        return 1;
                    }
                };
                let report = match installer::execute(
                    &plan,
                    &|server| {
                        print!(
                            "import MCP server {:?} from marketplace (third-party content)? [y/N] ",
                            server.name
                        );
                        use std::io::Write as _;
                        let _ = std::io::stdout().flush();
                        let mut line = String::new();
                        std::io::stdin().read_line(&mut line).is_ok()
                            && line.trim().eq_ignore_ascii_case("y")
                    },
                    &mut config.mcp,
                    &secrets,
                    &home,
                ) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace install: {error}");
                        return 1;
                    }
                };
                if let Err(error) = config.save_with(&store, &secrets) {
                    eprintln!("marketplace install: config save failed: {error}");
                    return 1;
                }
                report
            } else {
                // codex/claude 目标无 MCP 导入（plan 阶段已拒），config 参数不触达。
                let mut unused = qaqh_config::config::McpConfig::default();
                match installer::execute(&plan, &|_| true, &mut unused, &secrets, &home) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace install: {error}");
                        return 1;
                    }
                }
            };
            if !report.copied_skills.is_empty() {
                println!("installed skills: {:?}", report.copied_skills);
            }
            if !report.imported_servers.is_empty() {
                println!("imported MCP servers: {:?}", report.imported_servers);
            }
            if !report.skipped_existing.is_empty() {
                println!(
                    "skipped (already configured): {:?}",
                    report.skipped_existing
                );
            }
            if !report.rejected.is_empty() {
                println!("rejected (not confirmed): {:?}", report.rejected);
            }
            println!("(restart daemon / re-open host session to take effect)");
            0
        }
        "installed" => {
            let records = match installer::installed_list(&home) {
                Ok(records) => records,
                Err(error) => {
                    eprintln!("marketplace installed: {error}");
                    return 1;
                }
            };
            let filter = flag(rest, "--target");
            let mut shown = 0;
            for record in &records {
                if let Some(target) = &filter
                    && record.target != *target
                {
                    continue;
                }
                shown += 1;
                println!(
                    "{} [{}] marketplace={} skills={:?} mcp={:?}",
                    record.plugin,
                    record.target,
                    record.marketplace,
                    record.skills,
                    record.mcp_servers
                );
            }
            if shown == 0 {
                println!("(no installed plugins)");
            }
            0
        }
        "uninstall" => {
            let (Some(plugin_name), Some(target_flag)) =
                (flag(rest, "--plugin"), flag(rest, "--target"))
            else {
                eprintln!("marketplace uninstall: --plugin/--target 必填");
                return 2;
            };
            let exec = has(rest, "--exec");
            let Ok(target) = HostTarget::from_flag(&target_flag) else {
                eprintln!("marketplace uninstall: {target_flag}");
                return 2;
            };
            let plan = match installer::uninstall_plan(&home, &plugin_name, target, &home) {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("marketplace uninstall: {error}");
                    return 1;
                }
            };
            if !exec {
                println!("uninstall plan ({} -> {}):", plugin_name, target.flag());
                for line in plan.describe() {
                    println!("  {line}");
                }
                println!("(dry-run; re-run with --exec)");
                return 0;
            }
            let secrets = qaqh_config::secrets::SecretStore::default_location();
            let report = if target == HostTarget::Qaqh {
                use qaqh_types::ConfigStore;
                let store = ConfigStore::default_location();
                let mut config = match qaqh_config::Config::load() {
                    Ok(config) => config,
                    Err(error) => {
                        eprintln!("marketplace uninstall: config load failed: {error}");
                        return 1;
                    }
                };
                let report =
                    match installer::uninstall_execute(&plan, &mut config.mcp, &secrets, &home) {
                        Ok(report) => report,
                        Err(error) => {
                            eprintln!("marketplace uninstall: {error}");
                            return 1;
                        }
                    };
                if let Err(error) = config.save_with(&store, &secrets) {
                    eprintln!("marketplace uninstall: config save failed: {error}");
                    return 1;
                }
                report
            } else {
                let mut unused = qaqh_config::config::McpConfig::default();
                match installer::uninstall_execute(&plan, &mut unused, &secrets, &home) {
                    Ok(report) => report,
                    Err(error) => {
                        eprintln!("marketplace uninstall: {error}");
                        return 1;
                    }
                }
            };
            if !report.removed_skills.is_empty() {
                println!("removed skills: {:?}", report.removed_skills);
            }
            if !report.removed_servers.is_empty() {
                println!("removed MCP servers: {:?}", report.removed_servers);
            }
            if !report.removed_secrets.is_empty() {
                println!("removed secrets: {:?}", report.removed_secrets);
            }
            println!("(restart daemon / re-open host session to take effect)");
            0
        }
        other => {
            eprintln!("marketplace: unknown subcommand {other:?}");
            2
        }
    }
}
