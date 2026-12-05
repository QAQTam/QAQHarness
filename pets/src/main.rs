#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod canvas;
mod mcp;
mod pack;
mod ringing;
mod state;
mod win_layered;

use std::sync::{Arc, RwLock};

use tokio::sync::mpsc;

use crate::state::{PetConfig, PetEvent, PetState};
use crate::win_layered::WindowWake;

fn main() {
    let mut config = PetConfig::load();
    let mut mcp_token: Option<String> = None;

    // 轻量 CLI 覆盖参数（便于设置页拉起与开发调试）
    let mut shell_updated = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp-port" => {
                if let Some(p) = args.next().and_then(|v| v.parse::<u16>().ok()) {
                    config.mcp_port = p;
                }
            }
            "--mcp-token" => {
                mcp_token = args.next();
            }
            "--pack" => {
                if let Some(p) = args.next() {
                    config.pack_id = p;
                }
            }
            "--scale" => {
                if let Some(s) = args.next().and_then(|v| v.parse::<f32>().ok()) {
                    config.scale = s.clamp(0.6, 2.0);
                }
            }
            "--shell-exe" => {
                if let Some(exe) = args.next()
                    && !exe.trim().is_empty()
                {
                    config.shell_exe = Some(exe);
                    config.shell_arg = None;
                    shell_updated = true;
                }
            }
            "--shell-arg" => {
                if let Some(a) = args.next()
                    && !a.trim().is_empty()
                {
                    config.shell_arg = Some(a);
                    shell_updated = true;
                }
            }
            _ => {}
        }
    }
    if shell_updated {
        config.save();
    }

    let wake = WindowWake::new();
    let initial_status = PetState::new(config.clone()).to_public_status();
    let public_status = Arc::new(RwLock::new(initial_status));
    let (backend_tx, backend_rx) = mpsc::unbounded_channel();

    // 后台轻量 tokio 运行时：跑 RingingV2 客户端 + 回环 Streamable-HTTP MCP
    let wake_bg = wake.clone();
    let emit: Arc<dyn Fn(PetEvent) + Send + Sync> = Arc::new(move |ev| {
        wake_bg.push(ev);
    });
    let low_balance = config.low_balance;
    let mcp_port = config.mcp_port;
    let status_bg = Arc::clone(&public_status);
    let backend_tx_mcp = backend_tx.clone();

    std::thread::Builder::new()
        .name("qaqh-pet-runtime".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("build tokio runtime");
            rt.block_on(async move {
                let ringing_task = ringing::run_ringing_loop(low_balance, Arc::clone(&emit), backend_rx);
                let mcp_task = mcp::run_mcp_server(mcp_port, mcp_token, status_bg, emit, backend_tx_mcp);
                tokio::join!(ringing_task, mcp_task);
            });
        })
        .expect("spawn runtime thread");

    // 主线程运行纯原生 Win32 分层透明窗消息循环
    win_layered::run_window_loop(config, wake, public_status, backend_tx);
}
