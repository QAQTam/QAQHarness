use std::sync::Arc;

use qaqh_tui::port::CoreLink;

use crate::link::{InProcessCoreLink, IpcCoreLink};
use crate::runtime::probe::{self, ProbeOutcome};
use crate::runtime::{BootOptions, CoreRuntime};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    Auto,
    ForceInProcess,
    ForceAttached,
}

pub fn run(args: &[String]) -> i32 {
    let mut mode = AttachMode::Auto;
    let mut session = None;
    let mut cwd = None;
    let mut model = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--in-process" => mode = AttachMode::ForceInProcess,
            "--attach" => mode = AttachMode::ForceAttached,
            "--session" => match args.get(index + 1) {
                Some(value) => {
                    session = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("qaqh: --session requires a session id");
                    return 2;
                }
            },
            "--cwd" => match args.get(index + 1) {
                Some(value) => {
                    cwd = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("qaqh: --cwd requires a directory");
                    return 2;
                }
            },
            "--model" => match args.get(index + 1) {
                Some(value) => {
                    model = Some(value.clone());
                    index += 1;
                }
                None => {
                    eprintln!("qaqh: --model requires provider/model");
                    return 2;
                }
            },
            other => {
                eprintln!("qaqh: unexpected argument {other} (try `qaqh --help`)");
                return 2;
            }
        }
        index += 1;
    }
    match launch(mode, session, cwd, model) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("qaqh: {error}");
            1
        }
    }
}

fn launch(
    mode: AttachMode,
    session: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
) -> Result<i32, String> {
    let data_root = qaqh_config::platform::ensure_data_root().map_err(|error| error.to_string())?;
    let channel = crate::runtime::daemon_channel();
    let options = qaqh_tui::TuiOptions {
        session,
        cwd,
        model,
    };
    match mode {
        AttachMode::ForceAttached => {
            let runtime = crate::cli::build_daemon_runtime().map_err(|error| error.to_string())?;
            let client = runtime
                .block_on(probe::attach(&data_root, &channel, "tui-attach"))
                .map_err(|error| format!("--attach requested but {error}"))?;
            let link: Arc<dyn CoreLink> = Arc::new(IpcCoreLink::new(client));
            qaqh_tui::run(runtime.handle().clone(), link, options)
                .map_err(|error| error.to_string())?;
            Ok(0)
        }
        AttachMode::ForceInProcess => embedded(AttachMode::ForceInProcess, &options),
        AttachMode::Auto => {
            let runtime = crate::cli::build_daemon_runtime().map_err(|error| error.to_string())?;
            match runtime.block_on(probe::probe(&data_root, &channel, "tui-probe")) {
                ProbeOutcome::Attached(client) => {
                    let link: Arc<dyn CoreLink> = Arc::new(IpcCoreLink::new(client));
                    qaqh_tui::run(runtime.handle().clone(), link, options)
                        .map_err(|error| error.to_string())?;
                    Ok(0)
                }
                ProbeOutcome::NoCore(detail) => {
                    log::info!("[tui] no running core ({detail}); booting in-process");
                    embedded(AttachMode::ForceInProcess, &options)
                }
            }
        }
    }
}

fn embedded(_mode: AttachMode, options: &qaqh_tui::TuiOptions) -> Result<i32, String> {
    let runtime = crate::cli::build_daemon_runtime().map_err(|error| error.to_string())?;
    let core = runtime
        .block_on(CoreRuntime::boot(BootOptions::embedded()))
        .map_err(|error| format!("boot in-process core: {error}"))?;
    let link = Arc::new(InProcessCoreLink::new(Arc::clone(&core)));
    let result = qaqh_tui::run(
        runtime.handle().clone(),
        link.clone(),
        options.clone(),
    )
    .map_err(|error| error.to_string());
    runtime.block_on(async {
        link.shutdown().await;
        qaqh_mcp::shutdown_global().await;
    });
    result.map(|()| 0)
}