#![cfg_attr(not(test), forbid(unsafe_code))]

mod server;
mod marketplace;
mod ringing_state;
mod v3_bridge;

mod v3_server;
mod zed_integration;

#[cfg(test)]
mod hard_standard;

use qaqh_client::discovery::data_dir;
use qaqh_client::v3::{ClientError, V3Client};
use qaqh_protocol::{
    ControlRequest, ControlResponse, SessionRequest, SessionResponse, SystemRequest, SystemResponse,
};

use std::io::Write as _;

#[cfg(not(test))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn build_daemon_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(
            std::thread::available_parallelism()
                .map(|count| count.get().clamp(2, 4))
                .unwrap_or(2),
        )
        .max_blocking_threads(16)
        .thread_keep_alive(std::time::Duration::from_secs(15))
        .thread_name("qaqh-rt")
        .enable_all()
        .build()
}

fn build_cli_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn init_file_logging() {
    struct SplitFileLogger {
        daemon: std::sync::Mutex<std::fs::File>,
        llm: Option<std::sync::Mutex<std::fs::File>>,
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
                .llm
                .as_ref()
                .filter(|_| record.target().starts_with("qaqh_llm"))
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

    let data_dir = match qaqh_config::platform::ensure_data_root() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("qaqh-daemon: failed to prepare data directory for logging: {error}");
            return;
        }
    };
    let open = |name: &str| {
        let path = data_dir.join(name);
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(file) => Some(file),
            Err(error) => {
                eprintln!(
                    "qaqh-daemon: failed to open log file {}: {error}",
                    path.display()
                );
                None
            }
        }
    };
    let Some(daemon) = open("qaqh-daemon.log") else {
        return;
    };
    let llm = open("qaqh-llm.log");
    let _ = log::set_boxed_logger(Box::new(SplitFileLogger {
        daemon: std::sync::Mutex::new(daemon),
        llm: llm.map(std::sync::Mutex::new),
    }));
    log::set_max_level(log::LevelFilter::Info);
}

fn main() {

    if matches!(
        std::env::args().nth(1).as_deref(),
        Some(qaqh_sandbox::HELPER_SUBCOMMAND) | Some(qaqh_sandbox::HELPER_PTY_SUBCOMMAND)
    ) {
        std::process::exit(qaqh_sandbox::helper_main());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("status") => status(),
        Some("stop") => stop(),
        Some("acp") => {
            init_file_logging();

            let runtime = build_daemon_runtime().expect("tokio runtime");
            let result = runtime.block_on(async {
                let result = qaqh_acp::run_stdio().await;

                qaqh_mcp::shutdown_global().await;
                result
            });
            if let Err(error) = result {
                eprintln!("qaqh-daemon: {error}");
                std::process::exit(1);
            }
        }
        Some("run") | Some("--acp") | None => {
            init_file_logging();

            qaqh_engine::cache_system_path();
            qaqh_engine::detect_shell();
            qaqh_engine::detect_os_info();
            let capabilities = qaqh_sandbox::configure_from_current_exe();
            log::info!("sandbox capabilities: {capabilities:?}");
            if args.iter().any(|arg| arg == "--acp") {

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
            let runtime = build_daemon_runtime().expect("tokio runtime");
            let result = runtime.block_on(async {
                let result = server::run().await;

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
                "unknown command: {command}; expected run [--acp], acp, status, stop, todo, mcp, or marketplace"
            );
            std::process::exit(2);
        }
    }
}

fn status() {
    let outcome = build_cli_runtime()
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
    let outcome = build_cli_runtime()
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
    let outcome = build_cli_runtime()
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
                let session_id = qaqh_protocol::SessionId::new(session_id.as_str())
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

fn print_todos(snapshot: &qaqh_protocol::TodoListSnapshot) {
    if snapshot.items.is_empty() {
        println!("(no todos)");
        return;
    }
    for item in &snapshot.items {
        let marker = match item.status {
            qaqh_protocol::TodoStatus::InProgress => "~",
            qaqh_protocol::TodoStatus::Completed => "x",
            qaqh_protocol::TodoStatus::Cancelled => "-",
            qaqh_protocol::TodoStatus::Pending => " ",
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

fn mcp_cli(args: &[String]) -> i32 {
    use qaqh_config::mcp_import::{ExternalServer, ExternalSource};
    use qaqh_config::ConfigStore;
    use std::path::Path;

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

    let confirm = |server: &ExternalServer| -> bool {
        if source != ExternalSource::ClaudeProject && source != ExternalSource::Generic {
            return true;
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

fn marketplace_cli(args: &[String]) -> i32 {
    use crate::marketplace::installer::{self, HostTarget};
    use crate::marketplace::manifest;
    use crate::marketplace::registry;

    fn home_dir() -> Option<std::path::PathBuf> {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
    }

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

            let secrets = qaqh_config::secrets::SecretStore::default_location();
            let report = if target == HostTarget::Qaqh {
                use qaqh_config::ConfigStore;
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
                use qaqh_config::ConfigStore;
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod runtime_limits {
    #[test]
    fn daemon_runtime_builder_enforces_bounded_workers() {
        let runtime = super::build_daemon_runtime().expect("daemon runtime");
        let workers = runtime.metrics().num_workers();
        assert!(
            (2..=4).contains(&workers),
            "qaqh-daemon worker_threads must clamp to 2..=4, got {workers}"
        );
    }

    #[test]
    fn cli_runtime_builder_stays_on_the_current_thread() {
        let runtime = super::build_cli_runtime().expect("cli runtime");
        assert_eq!(
            runtime.metrics().num_workers(),
            1,
            "status/stop style CLI commands must not spin up a multi-thread runtime"
        );
    }
}
