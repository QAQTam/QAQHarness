//! 桌面宠物（`qaqh-pet`）本地进程启停控制器与设置页开关。
//!
//! 刻意不走 daemon 协议与 `protocol_rev`：桌宠本身通过 `qaqh-client::v3` 直连本机 daemon，
//! 桌面端只需要一个纯本地的启停开关，细项调节（皮肤、缩放、层级、退出）留在桌宠右键菜单。

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use gpui_kit::component::Sizable;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, SharedString, div};
use qaqh_gpui_kit::theme::Palette;

use crate::daemon::DaemonStore;

#[derive(Default)]
pub struct PetController {
    child: Mutex<Option<Child>>,
    pub last_error: Mutex<Option<String>>,
}

impl PetController {
    /// 探测子进程是否仍在运行；若用户从桌宠右键菜单退出，会自动回收句柄并把开关同步回关闭。
    pub fn refresh(&self) -> bool {
        let mut guard = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let Some(child) = guard.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => {
                *guard = None;
                false
            }
            Err(err) => {
                *guard = None;
                *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(format!("读取桌宠进程状态失败：{err}"));
                false
            }
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled {
            if self.refresh() {
                return;
            }
            let Some(bin) = resolve_pet_binary() else {
                *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = Some(
                    "未找到 qaqh-pet 可执行文件（可先构建 pets/ 或与主程序放在同目录）".into(),
                );
                return;
            };
            let mut cmd = Command::new(&bin);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(exe) = std::env::current_exe() {
                cmd.arg("--shell-exe").arg(exe);
            }
            match cmd.spawn() {
                Ok(child) => {
                    *self.child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
                    *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = None;
                }
                Err(err) => {
                    *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(format!("启动 qaqh-pet 失败（{}）：{err}", bin.display()));
                }
            }
        } else {
            if let Some(mut child) = self.child.lock().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            *self.last_error.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
    }
}

fn pet_exe_name() -> &'static str {
    if cfg!(windows) {
        "qaqh-pet.exe"
    } else {
        "qaqh-pet"
    }
}

fn resolve_pet_binary() -> Option<PathBuf> {
    let name = pet_exe_name();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for rel in [
            format!("pets/target/release/{name}"),
            format!("pets/target/debug/{name}"),
            format!("../../pets/target/release/{name}"),
            format!("../../pets/target/debug/{name}"),
        ] {
            let candidate = cwd.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 设置页「桌面宠物」卡片内的开关行。
pub(crate) fn settings_row(
    daemon: &DaemonStore,
    cx: &mut Context<DaemonStore>,
    t: &Palette,
) -> Div {
    let running = daemon.pet.refresh();
    let error = daemon.pet.last_error();
    let desc = error.as_deref().unwrap_or(
        "独立进程运行的桌面宠物（通过 RingingV3 直连本机 daemon）；皮肤与缩放可在桌宠右键菜单调整",
    );
    let desc_color = if error.is_some() { t.bad } else { t.dim };
    let entity = cx.entity();
    let control =
        gpui_kit::component::switch::Switch::new(SharedString::from("settings-pet-enabled"))
            .checked(running)
            .small()
            .on_change(move |next: &bool, _, cx: &mut App| {
                let next = *next;
                entity.update(cx, |daemon, cx| {
                    daemon.pet.set_enabled(next);
                    cx.notify();
                });
            })
            .into_any_element();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1p5()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_sm().text_color(t.text).child("启用桌面宠物"))
                .child(
                    div()
                        .text_xs()
                        .text_color(desc_color)
                        .child(desc.to_owned()),
                ),
        )
        .child(control)
}
