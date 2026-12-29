#![deny(unsafe_code)]

use crate::init_file_logging;

mod desktop;
mod git_credential;
mod github;
mod marketplace;
mod mcp;
mod ops;
mod oneshot;
mod tool;
mod tui;

pub fn run() {
    let first_arg = std::env::args().nth(1);
    let is_helper = matches!(
        first_arg.as_deref(),
        Some(qaqh_sandbox::HELPER_SUBCOMMAND)
            | Some(qaqh_sandbox::HELPER_PTY_SUBCOMMAND)
            | Some(qaqh_sandbox::HELPER_PROBE_NETWORK_SUBCOMMAND)
            | Some(qaqh_sandbox::fs_worker::FS_WORKER_SUBCOMMAND)
    );
    #[cfg(windows)]
    let is_helper = is_helper
        || first_arg.as_deref() == Some(qaqh_sandbox::win_iso::ISO_PSEC_PTY_SUBCOMMAND);
    if is_helper {
        std::process::exit(qaqh_sandbox::helper_main());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => {
            register_builtin_host_tools();
            serve(&args[1..])
        }
        Some("run") => {
            register_builtin_host_tools();
            std::process::exit(oneshot::run(&args[1..]))
        }
        Some("acp") => {
            register_builtin_host_tools();
            acp()
        }
        Some("status") => ops::status(),
        Some("stop") => ops::stop(),
        Some("todo") => std::process::exit(ops::todo_cli(&args[1..])),
        Some("tool") => std::process::exit(tool::run(&args[1..])),
        Some("mcp") => std::process::exit(mcp::mcp_cli(&args[1..])),
        Some("github") => std::process::exit(github::github_cli(&args[1..])),
        Some("git-credential") => std::process::exit(git_credential::git_credential_cli(&args[1..])),
        Some("marketplace") => std::process::exit(marketplace::marketplace_cli(&args[1..])),
        Some("resume" | "doctor") => std::process::exit(tui::run(&args)),
        Some("--desktop") => std::process::exit(desktop::run(&args[1..])),
        Some("--version" | "-V") => println!("qaqh {}", env!("QAQH_BUILD_VERSION")),
        Some("--help" | "-h") => help(),
        Some(flag) if flag.starts_with('-') => std::process::exit(tui::run(&args)),
        Some(command) => {
            eprintln!("unknown command: {command}");
            eprintln!("expected serve, run, tool, acp, status, stop, todo, mcp, github, marketplace, resume, doctor, --desktop, --version, --help");
            std::process::exit(2);
        }
        None => std::process::exit(tui::run(&args)),
    }
}

fn register_builtin_host_tools() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        qaqh_engine::host_tools::register_host_tool_factory(std::sync::Arc::new(|host| {
            let on_saved = std::sync::Arc::new(github::sync_default_mcp_from_store);
            qaqh_github_tools::build_github_tools(host, Some(on_saved))
        }));
    });
}

fn serve(args: &[String]) {
    init_file_logging();

    qaqh_engine::cache_system_path();
    qaqh_engine::detect_shell();
    qaqh_engine::detect_os_info();
    let capabilities = qaqh_sandbox::configure_from_current_exe();
    log::info!("sandbox capabilities: {capabilities:?}");
    if args.iter().any(|arg| arg == "--acp") {
        match std::env::current_exe() {
            Ok(exe) => match crate::zed_integration::install(&exe) {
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
        let result = crate::server::run().await;

        if tokio::time::timeout(
            std::time::Duration::from_secs(3),
            qaqh_mcp::shutdown_global(),
        )
        .await
        .is_err()
        {
            log::warn!("[core] qaqh_mcp::shutdown_global() timed out (3s)");
        }
        result
    });
    // 绝不让默认 Runtime::drop 无限期阻塞在残留的 spawn_blocking 线程（如 PTY/管道/监听）上。
    runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    if let Err(error) = result {
        eprintln!("qaqh: {error}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

fn acp() {
    init_file_logging();

    let runtime = build_daemon_runtime().expect("tokio runtime");
    let result = runtime.block_on(async {
        let result = crate::acp::run_stdio().await;

        qaqh_mcp::shutdown_global().await;
        result
    });
    if let Err(error) = result {
        eprintln!("qaqh: {error}");
        std::process::exit(1);
    }
}

fn help() {
    println!("qaqh {}", env!("QAQH_BUILD_VERSION"));
    println!();
    println!("Usage:");
    println!("  qaqh [resume|doctor]  Launch the sibling terminal UI (qaqh-tui)");
    println!("  qaqh --desktop        Launch the sibling desktop app (qaqh-gpui)");
    println!("  qaqh serve [--acp]    Run the headless RingingV3 core");
    println!("  qaqh run <prompt|->   Run a non-interactive subagent turn (--help for flags)");
    println!("  qaqh tool list|schema|call");
    println!("                        Invoke sandboxed workspace tools directly (no LLM)");
    println!("  qaqh acp              Run the Agent Client Protocol (stdio) adapter");
    println!("  qaqh status | stop    Inspect or gracefully stop the core");
    println!("  qaqh todo | mcp | marketplace");
    println!("  qaqh --version        Show the unified version");
}

pub(crate) fn build_daemon_runtime() -> std::io::Result<tokio::runtime::Runtime> {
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

pub(crate) fn build_cli_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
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
            "core worker_threads must clamp to 2..=4, got {workers}"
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