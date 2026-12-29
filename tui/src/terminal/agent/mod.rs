//! V2 fullscreen Agent shell：事件循环、终端生命周期与输入分发。
//!
//! 当前只有一套生产 shell；App 自己持有 transcript 视口、滚动和鼠标命中状态。
//! 屏幕合成在 [`draw`]，键与指针在 [`input`]，composer / 状态栏在 [`chrome`]。

use std::io::stdout;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyEventKind, poll, read,
};
use ratatui::crossterm::execute;
use tokio::sync::mpsc;

use crate::app::{App, AppMsg, StartupIntent};
use crate::runtime::{ConnectTarget, Runtime, RuntimeMsg};
use crate::theme::Theme;
use crate::ui::v2::hit::HitProbe;
use crate::ui::v2::route::{self, ScreenRoute};

mod chrome;
mod draw;
pub(crate) mod fullscreen;
mod input;
mod pointer;

use chrome::{
    AgentLayout, AgentRender, BrandRow, SUBAGENT_STRIP_INDENT, composer_lines,
    composer_visual_rows, session_is_working, shimmer_spans, slash_menu_lines, slash_menu_rows,
    status_line, subagent_strip_line, subagent_strip_width, thinking_line,
    thinking_line_suppressed,
};
use draw::{DrawGate, FramePublisher, draw_and_publish};
use fullscreen::FullscreenView;
use input::{clear_pointer_state, handle_message, reset_pointer_state};
use pointer::PointerEvent;

/// 空闲 tick 周期：无动画时的最低唤醒频率（B2 门控下多数 tick 不绘制）。
const TICK_INTERVAL: Duration = Duration::from_millis(200);
/// 动画期 tick 周期：快于动画帧量子 [`FRAME_MILLIS`](crate::app::anim::FRAME_MILLIS)
/// （120ms），菊花 / shimmer / 余晖不跳帧；只在 [`App::is_animating`] 或侧栏
/// 余晖窗口内生效。
const TICK_ANIM_INTERVAL: Duration = Duration::from_millis(60);

/// 启动真实 fullscreen Agent shell。
///
/// 远端不再由本进程拼 HTTPS 直连：RingingV3 的跨机通路是配对（`PairingRequest`
/// + `iroh` 加密身份），远端机型接入留待 27.0.0 远端切片；本地 IPC 是唯一形态。
pub async fn run(no_spawn: bool, resume: bool) -> Result<()> {
    let (app_tx, mut app_rx) = mpsc::unbounded_channel::<AppMsg>();
    let (rt_tx, mut rt_rx) = mpsc::unbounded_channel::<RuntimeMsg>();
    {
        let bridge_tx = app_tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = rt_rx.recv().await {
                if bridge_tx.send(AppMsg::Runtime(msg)).is_err() {
                    break;
                }
            }
        });
    }

    let target = ConnectTarget::Local {
        launch_daemon_if_missing: !no_spawn,
    };
    let runtime = Runtime::start(rt_tx, target).await.map_err(|error| {
        // 握手拒绝是「两端版本不匹配」而不是网络故障——
        // 统一文案会让用户去查网络/防火墙，方向全错。
        if error.contains("握手被拒") || error.contains("HandshakeRejected") {
            anyhow::anyhow!(
                "协议代差：TUI 与 daemon 的 RingingV3 契约版本不匹配（握手被拒）。\n                 请把两端都更新到同一代 backend（qaqh-tui doctor 可看详细拒绝原因）"
            )
        } else {
            anyhow::anyhow!("连接 daemon 失败: {error}")
        }
    })?;

    let mut app = App::new(runtime.clone(), app_tx.clone());
    app.load_local_settings();
    app.show_workspace = false;
    app.fetch_session_list();
    // 首页信息行要展示当前模型 / BYOK 密钥状态：启动即拉，不等设置页打开。
    app.fetch_config();
    if resume {
        app.startup_intent = StartupIntent::Resume;
        app.session_cwd_filter = app.initial_cwd.clone().map(|cwd| {
            std::fs::canonicalize(&cwd)
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or(cwd)
        });
        app.open_session_list();
    }
    let theme = Theme::current();
    let mut terminal = match TerminalHost::init() {
        Ok(terminal) => terminal,
        Err(error) => {
            runtime.shutdown().await;
            return Err(error);
        }
    };

    let mut input = InputPump::new(app_tx.clone());
    let tick_period = Arc::new(AtomicU64::new(TICK_INTERVAL.as_millis() as u64));
    spawn_tick(app_tx.clone(), tick_period.clone());

    let mut fullscreen_view = FullscreenView::default();
    let result = run_loop(
        &mut terminal,
        &mut input,
        &mut app_rx,
        &mut app,
        &mut fullscreen_view,
        theme,
        &tick_period,
    )
    .await;

    input.suspend().await;
    terminal.disable_capture();
    runtime.shutdown().await;
    ratatui::restore();
    result
}

struct InputPump {
    tx: mpsc::UnboundedSender<AppMsg>,
    stop: Option<Arc<AtomicBool>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl InputPump {
    fn new(tx: mpsc::UnboundedSender<AppMsg>) -> Self {
        let mut pump = Self {
            tx,
            stop: None,
            handle: None,
        };
        pump.resume();
        pump
    }

    fn resume(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let tx = self.tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        self.stop = Some(stop);
        self.handle = Some(thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match poll(Duration::from_millis(10)) {
                    Ok(true) => match read() {
                        Ok(event) => {
                            let msg = match event {
                                Event::Key(key) if key.kind == KeyEventKind::Press => {
                                    AppMsg::Key(key)
                                }
                                Event::Paste(text) => AppMsg::Paste(text),
                                Event::Resize(_, _) => AppMsg::Resize,
                                // Fullscreen shell captures mouse input globally.
                                Event::Mouse(mouse) => AppMsg::Mouse(mouse),
                                // 焦点丢失 = 合成 Leave：hover/pressed/capture 全部作废。
                                Event::FocusLost => AppMsg::FocusLost,
                                _ => continue,
                            };
                            if tx.send(msg).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        }));
    }

    /// 暂停 crossterm 输入读取。
    ///
    /// 读取线程每次只 poll 10ms 后主动释放 crossterm 内部 event reader 锁；
    /// 终端重建时要读取 cursor
    /// position，若输入线程正阻塞在 `read/poll` 会等锁到超时（实测 2s 后 Agent
    /// View 直接退出）。因此所有可能重建终端对象的路径都必须先停止并 join 输入
    /// 线程，确保锁已经释放。
    async fn suspend(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        let Some(handle) = self.handle.take() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || handle.join()).await;
    }
}

fn spawn_tick(tx: mpsc::UnboundedSender<AppMsg>, period: Arc<AtomicU64>) {
    tokio::spawn(async move {
        loop {
            // 周期由 run_loop 每轮按「画面上有没有在动的东西」回写：动画期
            // 60ms（菊花/shimmer/余晖不跳帧），空闲 200ms。sleep 前读最新值，
            // 节奏切换在下一个周期生效，不需要通知机制。
            tokio::time::sleep(Duration::from_millis(period.load(Ordering::Relaxed))).await;
            if tx.send(AppMsg::Tick).is_err() {
                break;
            }
        }
    });
}

async fn run_loop(
    terminal: &mut TerminalHost,
    input: &mut InputPump,
    app_rx: &mut mpsc::UnboundedReceiver<AppMsg>,
    app: &mut App,
    fullscreen_view: &mut FullscreenView,
    theme: &'static Theme,
    tick_period: &AtomicU64,
) -> Result<()> {
    // 已发布帧：只有真正 flush 成功的帧才会进来，鼠标事件只查它。
    let mut frames = FramePublisher::default();
    // `QAQH_HIT_PROBE=1|strict`（spec §8.1）；默认关闭。
    let probe = HitProbe::from_env();
    let mut draw_gate = DrawGate::default();
    loop {
        if app.quit {
            break;
        }
        // 分区节奏：内容区是消息驱动的（消息到即整帧重绘，不进这里）；这里调的
        // 是动画类区域的采样率——菊花 / shimmer 在动就把 tick 提到 60ms，全部
        // 静止则回到 200ms。
        tick_period.store(
            if app.is_animating() {
                TICK_ANIM_INTERVAL.as_millis() as u64
            } else {
                TICK_INTERVAL.as_millis() as u64
            },
            Ordering::Relaxed,
        );
        let route = route::resolve(app);
        if route != ScreenRoute::Agent {
            fullscreen_view.close_menu();
        }
        let size = terminal.terminal.size()?;
        app.terminal_width = size.width;
        if terminal.note_terminal_size(size.width, size.height) {
            draw_gate.dirty = true;
            fullscreen_view.close_menu();
            terminal.terminal.autoresize()?;
            // resize 后旧坐标不再对应屏幕上的任何东西。
            frames.invalidate();
            reset_pointer_state(app, fullscreen_view, PointerEvent::Resized);
        }

        // 普通状态变化只走 ratatui 差分，不能清屏再画（usage/team/compact 会高频到达）。
        // 真正的终端恢复由 resize / run_pager 生命周期路径负责。
        // 首轮必画（冷启动画面），此后按门控判定。
        if draw_gate.should_draw(app.needs_draw()) {
            draw_and_publish(
                &mut terminal.terminal,
                &mut frames,
                app,
                theme,
                &route,
                fullscreen_view,
                probe,
            )?;
            draw_gate.did_draw(app.is_animating());
            app.redraw_requested = false;
        }
        if route == ScreenRoute::Agent {
            fullscreen_view.clamp_scroll(app);
        }

        let Some(msg) = app_rx.recv().await else {
            break;
        };
        draw_gate.dirty |= handle_message(app, msg, &mut frames, fullscreen_view);
        while let Ok(msg) = app_rx.try_recv() {
            draw_gate.dirty |= handle_message(app, msg, &mut frames, fullscreen_view);
            if app.quit {
                break;
            }
        }
        if let Some(text) = app.pending_pager.take() {
            input.suspend().await;
            let result = terminal.run_pager(&text);
            input.resume();
            // pager 销毁并重建了 alternate screen，旧帧不再对应任何画面。
            frames.invalidate();
            clear_pointer_state(app, fullscreen_view);
            draw_gate.dirty = true;
            result?;
        }
    }
    Ok(())
}

struct TerminalHost {
    terminal: DefaultTerminal,
    last_terminal_size: (u16, u16),
    capture_enabled: bool,
}

impl TerminalHost {
    /// alternate-screen fullscreen shell.
    ///
    /// `ratatui::init()` enables raw mode, enters the alternate screen and installs
    /// the panic restore hook. This host is the only owner of mouse / paste /
    /// focus-change capture; every enable has an idempotent disable counterpart.
    fn init() -> Result<Self> {
        let terminal = ratatui::init();
        let terminal_size = ratatui::crossterm::terminal::size().unwrap_or((0, 0));
        let mut host = Self {
            terminal,
            last_terminal_size: terminal_size,
            capture_enabled: false,
        };
        if let Err(error) = host.enable_capture() {
            host.disable_capture();
            ratatui::restore();
            return Err(error).context("启用终端输入");
        }
        Ok(host)
    }

    fn enable_capture(&mut self) -> Result<()> {
        if self.capture_enabled {
            return Ok(());
        }
        if let Err(error) = execute!(
            stdout(),
            EnableMouseCapture,
            EnableBracketedPaste,
            EnableFocusChange
        ) {
            let _ = execute!(
                stdout(),
                DisableFocusChange,
                DisableBracketedPaste,
                DisableMouseCapture
            );
            return Err(error.into());
        }
        self.capture_enabled = true;
        Ok(())
    }

    fn disable_capture(&mut self) {
        if !self.capture_enabled {
            return;
        }
        let _ = execute!(
            stdout(),
            DisableFocusChange,
            DisableBracketedPaste,
            DisableMouseCapture
        );
        self.capture_enabled = false;
    }

    fn note_terminal_size(&mut self, width: u16, height: u16) -> bool {
        let next = (width, height);
        let changed = self.last_terminal_size != next;
        self.last_terminal_size = next;
        changed
    }

    /// Suspend TUI for `$PAGER`, then restore the fullscreen shell.
    ///
    /// 正文先剥离全部转义序列再落盘（审计 F2）：`less -R` 直通 SGR、`sh`
    /// 缺失时的 `cat` 回退原样输出，模型 thinking 里的 OSC/CSI 序列会被
    /// 真实终端解释。临时文件走独占创建（CWE-377），不覆盖既有文件/符号链接。
    fn run_pager(&mut self, text: &str) -> Result<()> {
        let body = crate::app::pager::sanitize_body(text);
        let path = match crate::app::pager::write_temp_file(&std::env::temp_dir(), &body) {
            Ok(path) => path,
            // 与旧实现一致：写不出来就跳过 pager，不中断主循环。
            Err(_) => return Ok(()),
        };

        self.disable_capture();
        ratatui::restore();
        let command = format!(
            "{} {}",
            crate::app::pager::pager_cmd(std::env::var("PAGER").ok().as_deref()),
            crate::app::pager::shell_quote(&path.to_string_lossy()),
        );
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .status();
        if matches!(status.map(|status| status.code()), Ok(Some(127))) {
            let _ = std::process::Command::new("cat").arg(&path).status();
        }

        self.terminal = ratatui::init();
        if let Err(error) = self.enable_capture() {
            ratatui::restore();
            return Err(error).context("恢复终端输入");
        }
        let _ = self.terminal.clear();
        let _ = std::fs::remove_file(&path);
        Ok(())
    }
}

impl Drop for TerminalHost {
    fn drop(&mut self) {
        self.disable_capture();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::session::SessionState;
    use crate::app::v3_fixtures as fx;
    use crate::ui::v2::hit::{FrameId, HitMapBuilder};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    /// 空时间线也能画出一帧（不 panic、不依赖任何后端）：终端壳的最基本契约。
    #[test]
    fn renders_empty_session_without_panic() {
        let (mut app, _rx) = App::new_for_test();
        let session_id = fx::session_id().as_str().to_owned();
        app.sessions
            .insert(session_id.clone(), SessionState::new(session_id.clone()));
        app.tabs.push(session_id);
        let theme = Theme::current();
        let mut hit_map = HitMapBuilder::new(
            FrameId::new(1),
            route::ScreenRoute::Workspace(route::WorkspaceRoute::Sessions {
                selected: 0,
                show_archived: false,
                pick: None,
            }),
            ratatui::layout::Size::new(100, 30),
            0,
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| {
                crate::ui::v2::workspace::draw(
                    frame,
                    &app,
                    &route::WorkspaceRoute::Sessions {
                        selected: 0,
                        show_archived: false,
                        pick: None,
                    },
                    &theme,
                    &mut hit_map,
                )
            })
            .expect("绘制不得失败");
    }
}
