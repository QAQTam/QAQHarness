//! qaqh-tui：QAQ-Harness 的终端前端（Fullscreen；RingingV3）。

// Windows/MSVC：链接测试二进制时，个别以 /MT 编译的原生依赖与主程序的 /MD
// 动态 CRT 混链，link.exe 会输出 LNK4098（默认库 LIBCMT 冲突）。这是 Rust 在
// Windows 上挂预编译 C 库时的常见**非致命告警**：链接器仍会正常选定动态 CRT，
// release 构建甚至不产生它。rustc 用 `linker_messages` lint 转发这类链接器
// stdout 告警，这里只屏蔽转发；不动 /NODEFAULTLIB（可能造成未解析符号）。
// 真正的链接错误（非零退出）仍会让构建失败，不受影响。
#![cfg_attr(windows, allow(linker_messages))]

mod app;
mod local_config;
mod protocol;
mod runtime;
mod terminal;
mod theme;
mod ui;

use anyhow::{Context, Result, bail};

/// 极简文件 logger：设了 `QAQH_TUI_LOG=<path>` 才安装。
///
/// **为什么需要**：TUI 自身不记日志，而 `qaqh-client` 的诊断（timeline 重连原因、
/// 快照恢复失败、非法 cursor 告警……）全部走 `log` 门面。没有 logger 时这些**全被
/// 丢掉**——真机排查只剩 UI 上那句「timeline[….] 断开，1000ms 后重连」，而
/// `ReconnectReason` 只覆盖「服务端主动终止流」，普通 HTTP 错误（401 等）不带
/// reason，等于**没有原因**。这个缺口直接卡住过故障钩子的接线排查。
///
/// 默认关闭：不安装 logger 时 `log` 门面是空操作，行为与之前完全一致。
struct FileLogger;

impl log::Log for FileLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let Ok(path) = std::env::var("QAQH_TUI_LOG") else {
            return;
        };
        // 每条记录开关一次文件：这是**诊断开关**，不在热路径上，不值得为它引入
        // 全局文件句柄与锁。
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write as _;
            let _ = writeln!(file, "[{}] {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

fn init_logging() {
    if std::env::var_os("QAQH_TUI_LOG").is_none() {
        return;
    }
    static LOGGER: FileLogger = FileLogger;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Debug);
}

fn main() -> Result<()> {
    init_logging();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("doctor") => return doctor(),
        Some("--version") | Some("-V") | Some("version") => {
            println!("qaqh-tui {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help") | Some("-h") | Some("help") => {
            println!(
                "qaqh-tui {} — QAQ-Harness 终端客户端 (RingingV3)",
                env!("CARGO_PKG_VERSION"),
            );
            println!();
            println!("用法:");
            println!("  qaqh-tui            连接本地 daemon 并进入全屏 TUI");
            println!("  qaqh-tui resume     直接浏览当前工作区下的会话");
            println!("  qaqh-tui --no-spawn 不自动拉起 daemon（仅连接已有实例）");
            println!("  qaqh-tui doctor     自检：daemon.endpoint 发现 + V3 握手 + 版本探针");
            println!("  qaqh-tui --version  打印版本");
            println!();
            println!(
                "环境: QAQH_DATA_DIR（数据目录覆盖）、QAQH_BACKEND_ROOT（daemon 拉起候选）、QAQH_DEFAULT_CWD（新建会话默认工作区，支持 ~/ 展开）、QAQH_THEME=night|day|terminal|auto"
            );
            println!(
                "     QAQH_CHANNEL（发布渠道，须与 daemon 一致；缺省 dev/stable 按构建档）、\
                 QAQH_TUI_LOG=<path>（诊断日志）"
            );
            println!();
            return Ok(());
        }
        _ => {}
    }

    if args.iter().any(|arg| arg == "--v1") {
        bail!("v1 全屏兼容路径已删除；当前仅支持 fullscreen");
    }
    if args.iter().any(|arg| arg == "--v2-inline") || std::env::var_os("QAQH_V2_INLINE").is_some() {
        bail!("inline 旧版设计已删除；当前仅支持 fullscreen");
    }

    let resume = args.iter().any(|arg| arg == "resume");
    let no_spawn = args.iter().any(|arg| arg == "--no-spawn");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("构建 tokio runtime")?;
    runtime.block_on(terminal::agent::run(no_spawn, resume))
}

// ───────────────────────── doctor 自检 ─────────────────────────

fn doctor() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(doctor_async())
}

async fn doctor_async() -> Result<()> {
    println!("== qaqh-tui doctor ==");

    // 1) 端点发现：`daemon.endpoint` 是 postcard 编码的无版本契约，渠道/构建 id
    //    不匹配一律 Fail-Closed（硬连的后果是把旧形状按新形状解码）。
    let root = qaqh_client::data_dir();
    let channel = std::env::var("QAQH_CHANNEL").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "dev".into()
        } else {
            "stable".into()
        }
    });
    println!("[1] 数据目录: {}", root.display());
    match qaqh_client::v3::resolve_daemon_endpoint(&root, &channel, None) {
        Ok(endpoint) => println!(
            "[2] daemon.endpoint: build_id={} channel={} ipc={:?} rev={} written_at={}",
            endpoint.build_id,
            endpoint.channel.0,
            endpoint.local_ipc,
            endpoint.protocol_rev,
            endpoint.written_at_ms
        ),
        Err(error) => {
            println!("[2] daemon.endpoint 不可用（渠道 {channel}）：{error}");
            println!("    运行 qaqh-tui（不带 --no-spawn）时会尝试拉起 daemon");
        }
    }

    // 2) 握手 + 版本探针。协议代差、渠道失配、凭据问题都在这一步暴露。
    let instance = uuid::Uuid::new_v4().to_string();
    let client = qaqh_client::v3::V3Client::connect_local(&root, None, &channel, &instance, true)
        .await
        .map_err(|error| anyhow::anyhow!("[3] V3 握手失败：{error} —— 请更新客户端或重启 daemon"))?;
    match client
        .call(qaqh_protocol::ControlRequest::System(
            qaqh_protocol::SystemRequest::Version,
        ))
        .await
        .map_err(|error| anyhow::anyhow!("[3] 版本探针失败：{error}"))?
    {
        qaqh_protocol::ControlResponse::System(qaqh_protocol::SystemResponse::Version {
            build_id,
            protocol_rev,
        }) => println!("[3] 握手成功：build_id={build_id} protocol_rev={protocol_rev}"),
        other => bail!("[3] 版本探针回执形状不符：{other:?}"),
    }
    match client
        .call(qaqh_protocol::ControlRequest::System(
            qaqh_protocol::SystemRequest::Health,
        ))
        .await
        .map_err(|error| anyhow::anyhow!("[4] 存活探针失败：{error}"))?
    {
        qaqh_protocol::ControlResponse::System(qaqh_protocol::SystemResponse::Health {
            uptime_ms,
            peers,
        }) => println!("[4] 存活：uptime={uptime_ms}ms peers={peers}"),
        other => bail!("[4] 存活探针回执形状不符：{other:?}"),
    }
    println!("[5] OK —— 可以运行 qaqh-tui");
    Ok(())
}
