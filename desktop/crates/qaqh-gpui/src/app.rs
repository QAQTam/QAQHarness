//! GPUI 壳(M1):窗口根 = DaemonStore 实体;桥线程 + 前台消息泵 + 系统托盘生命周期。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui_kit::AnyWindowHandle;
use gpui_kit::App;
use gpui_kit::AppContext as _;
use gpui_kit::Bounds;
use gpui_kit::Entity;
use gpui_kit::QuitMode;
use gpui_kit::Render;
use gpui_kit::Window;
use gpui_kit::WindowBackgroundAppearance;
use gpui_kit::WindowBounds;
#[cfg(target_os = "linux")]
use gpui_kit::component::WindowExt as _;
use gpui_kit::div;
use gpui_kit::prelude::*;
use gpui_kit::px;
use gpui_kit::size;

use qaqh_gpui_shell::daemon::DaemonStore;
use qaqh_gpui_wire::bridge;
use qaqh_gpui_wire::bridge::BridgeMsg;
use qaqh_gpui_wire::bridge::BridgeRequest;

use crate::tray::{self, ExitDecision, TrayCommand, TrayHandle};

struct RootShell {
    daemon: Entity<DaemonStore>,
    /// 上次写入的窗口几何 + 最大化态:只在真正变化时才写脏 `DaemonStore`。
    window_state: Option<([f32; 4], bool)>,
}

impl Render for RootShell {
    fn render(&mut self, window: &mut Window, cx: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        let bounds = window.bounds();
        let state = (
            [
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            ],
            matches!(window.window_bounds(), WindowBounds::Maximized(_)),
        );
        if self.window_state != Some(state) {
            self.window_state = Some(state);
            self.daemon.update(cx, |daemon, _| {
                daemon.workbench.window = Some(state.0);
                daemon.workbench.maximized = state.1;
            });
        }
        div().size_full().child(self.daemon.clone())
    }
}

#[derive(Clone)]
struct MainWindow {
    window: AnyWindowHandle,
    daemon: Entity<DaemonStore>,
}

#[derive(Clone, Default)]
enum MainWindowState {
    #[default]
    Empty,
    Opening,
    Open(MainWindow),
}

type MainWindowSlot = Rc<RefCell<MainWindowState>>;

fn capture_window_state(daemon: &mut DaemonStore, window: &Window, cx: &App) {
    let bounds = window.bounds();
    daemon.workbench.window = Some([
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    ]);
    daemon.workbench.maximized = matches!(window.window_bounds(), WindowBounds::Maximized(_));
    daemon.persist(cx);
}

fn persist_main_window(slot: &MainWindowSlot, cx: &mut App) {
    let current = match &*slot.borrow() {
        MainWindowState::Open(main) => Some(main.clone()),
        _ => None,
    };
    if let Some(main) = current {
        let _ = main.window.update(cx, |_, window, cx| {
            main.daemon.update(cx, |daemon, cx| {
                capture_window_state(daemon, window, cx);
            });
        });
    }
}

fn open_or_focus_main_window(
    slot: &MainWindowSlot,
    cx: &mut App,
    on_ready: impl FnOnce(MainWindow, &mut App) + 'static,
) {
    let existing = match &*slot.borrow() {
        MainWindowState::Open(main) => Some(main.clone()),
        // 已有开窗任务在途时直接丢弃重复触发，防止连击或双消息拉起双窗口。
        MainWindowState::Opening => return,
        MainWindowState::Empty => None,
    };
    if let Some(existing) = existing
        && existing
            .window
            .update(cx, |_, window, _cx| {
                window.activate_window();
            })
            .is_ok()
    {
        cx.activate(true);
        on_ready(existing, cx);
        return;
    }

    *slot.borrow_mut() = MainWindowState::Opening;
    let slot = Rc::clone(slot);
    let open_task = spawn_main_window(cx);
    cx.spawn(async move |cx| {
        let created = open_task.await;
        cx.update(|cx| {
            *slot.borrow_mut() = MainWindowState::Open(created.clone());
            cx.activate(true);
            on_ready(created, cx);
        });
    })
    .detach();
}

fn spawn_main_window(cx: &mut App) -> gpui_kit::Task<MainWindow> {
    let (to_ui, mut from_bridge) = futures::channel::mpsc::unbounded::<BridgeMsg>();
    let (request_tx, request_rx) = futures::channel::mpsc::unbounded::<BridgeRequest>();
    // 窗口先行:InputState/TextareaState 只能在窗口上下文构造,DaemonStore
    // 随窗口诞生;持久化的窗口几何在开窗前读一次,开窗回调只消费。
    let (workbench, load_error) = match qaqh_gpui_session::persist::load() {
        Ok(state) => (state, None),
        Err(error) => (Default::default(), Some(format!("工作状态读取失败：{error}"))),
    };
    let bounds = workbench
        .window
        .map(|b| Bounds {
            origin: gpui_kit::point(px(b[0]), px(b[1])),
            size: size(px(b[2]), px(b[3])),
        })
        .unwrap_or_else(|| Bounds::centered(None, size(px(1240.), px(780.)), cx));
    let maximized = workbench.maximized;
    let mut window_options = gpui_kit::component::TitleBar::window_options();
    window_options.window_bounds = Some(if maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    });
    window_options.window_min_size = Some(size(px(860.), px(560.)));
    window_options.window_background = WindowBackgroundAppearance::MicaBackdrop;
    // 在 Wayland 首次 commit 前声明 app_id，确保任务栏匹配 .desktop 图标；
    // 回调内仍调用 window.set_app_id，覆盖仅在该处设置 WM_CLASS 的 X11 后端。
    window_options.app_id = Some("io.github.QAQTam.QAQHarness".into());
    if let Some(titlebar) = window_options.titlebar.as_mut() {
        titlebar.title = Some("QAQ Harness".into());
    }
    let daemon_slot: Rc<RefCell<Option<Entity<DaemonStore>>>> = Rc::new(RefCell::new(None));
    let daemon_slot_init = Rc::clone(&daemon_slot);
    let open_task = cx.open_window(window_options, move |window, cx| {
        window.set_app_id("io.github.QAQTam.QAQHarness");
        let daemon =
            cx.new(|cx| DaemonStore::new(request_tx, workbench, load_error, window, cx));
        window.on_window_should_close(cx, {
            let closing = daemon.clone();
            move |window, cx| {
                closing.update(cx, |daemon, cx| {
                    capture_window_state(daemon, window, cx);
                });
                true
            }
        });
        *daemon_slot_init.borrow_mut() = Some(daemon.clone());
        cx.new(|cx| {
            // 系统亮/暗切换 → 重选色板并刷新窗口(M1)。
            cx.observe_window_appearance(window, |_, window, cx| {
                qaqh_gpui_kit::theme::system_appearance_changed(window.appearance(), cx);
            })
            .detach();
            // Root(gpui-base)承载组件库的 popover/menu/notification 窗口级层;
            // RootShell 作为内容视图,保留原有的窗口几何记账。
            let shell: Entity<RootShell> = cx.new(|_cx| RootShell {
                daemon: daemon.clone(),
                window_state: None,
            });
            gpui_kit::base::Root::new(shell, window, cx)
        })
    });

    cx.spawn(async move |cx| {
        let window_handle = open_task.await.expect("open window");
        let daemon = daemon_slot
            .borrow_mut()
            .take()
            .expect("开窗回调必已构造 DaemonStore");
        let any_window: AnyWindowHandle = window_handle.into();

        cx.update(|cx| {
            let saving = daemon.clone();
            let save_window = any_window;
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    // 验收驱动(acceptance::poll 写 composer)与持久化在窗口上下文内执行;
                    // 窗口已关 = 应用退出或收起到托盘,循环收尾。
                    if save_window
                        .update(cx, |_, _window, cx| {
                            saving.update(cx, |daemon, cx| {
                                #[cfg(feature = "acceptance")]
                                crate::acceptance::poll(daemon, _window, cx);
                                // 浏览器登录流程:2s 轮询 sign_in.status 至终态。
                                daemon.poll_sign_in();
                                for store in &daemon.stores {
                                    let store = store.read(cx);
                                    if store.snapshot_pending
                                        && matches!(
                                            store.stream,
                                            qaqh_gpui_session::store::StreamState::Open
                                        )
                                    {
                                        let _ = store.requests().unbounded_send(
                                            BridgeRequest::Refill(store.session_id.clone()),
                                        );
                                    }
                                }
                            });
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();

            // 常驻呼吸动效(状态光点)不再靠无限 `Animation::repeat()` 自驱:这里以 8Hz
            // 低频脉冲喂相位,且只在"确实有活体状态"时 `notify` —— 静止态零帧请求
            // (DESIGN-LAW §0.4)。旧实现让整窗跟着合成器节奏无休止重绘,空载即
            // 192~204 presents/s / 58~61% 单核,正文一长就把 240Hz 预算挤成 60fps。
            let pulsing = daemon.clone();
            let pulse_window = any_window;
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(125))
                        .await;
                    let alive = pulse_window
                        .update(cx, |_, _window, cx| {
                            let animate = qaqh_gpui_kit::motion::effective_motion(cx)
                                != qaqh_gpui_kit::settings::MotionLevel::Off;
                            pulsing.update(cx, |daemon, cx| {
                                if animate && daemon.wants_pulse(cx) {
                                    cx.notify();
                                }
                            });
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            })
            .detach();

            let client_instance_id = daemon.read(cx).workbench.client_instance_id.clone();
            std::thread::Builder::new()
                .name("qaqh-bridge".into())
                .spawn(move || bridge::run(to_ui, request_rx, client_instance_id))
                .expect("spawn bridge thread");

            let pumping = daemon.clone();
            let pump_window = any_window;
            cx.spawn(async move |cx| {
                // 桥消息泵:立即处理 + 4ms 预算内合并已排队消息,预算耗尽才让出一拍。
                // 旧实现在每条消息前固定睡 16ms,把内容更新率钉死在 62.5Hz、每条 +16ms 延迟,
                // 与显示器刷新率无关地制造了一个"假 60 帧"。
                const PUMP_BUDGET: Duration = Duration::from_millis(4);
                while let Some(message) = from_bridge.next().await {
                    // 桥消息在窗口上下文内处理:新会话实体/输入框/ask 草稿都要窗口。
                    let started = Instant::now();
                    let alive = pump_window
                        .update(cx, |_, window, cx| {
                            pumping.update(cx, |store, cx| {
                                store.handle(message, window, cx);
                                while started.elapsed() < PUMP_BUDGET {
                                    let Ok(message) = from_bridge.try_recv() else {
                                        break;
                                    };
                                    store.handle(message, window, cx);
                                }
                            });
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                    // 洪峰期预算已用尽:让出一拍,保证输入与绘制不被消息泵饿死。
                    if started.elapsed() >= PUMP_BUDGET {
                        cx.background_executor()
                            .timer(Duration::from_millis(1))
                            .await;
                    }
                }
                // 通道关闭 = 桥线程已退出(panic/崩溃):把连接态标为失败,
                // 界面立刻显示原因,不再停在「正在连接」的假等待。
                pumping.update(cx, |daemon, cx| {
                    daemon.connection = qaqh_gpui_wire::bridge::ConnectionState::Failed {
                        detail: "桥线程已退出".into(),
                    };
                    cx.notify();
                });
            })
            .detach();
        });

        MainWindow {
            window: any_window,
            daemon,
        }
    })
}

pub fn launch(tray_enabled: bool) {
    let app = gpui_kit::application()
        // Assets 仅含组件库最小子集(约 60 个),会导致业务侧图标静默空白;
        // AppAssets 优先内嵌彩色语言/工具品牌 SVG,其余全部回退完整 Lucide AllAssets。
        .with_assets(qaqh_gpui_kit::icons::AppAssets);
    let app = if tray_enabled {
        // 托盘模式下关闭主窗只收起到托盘,仅由托盘菜单退出。
        app.with_quit_mode(QuitMode::Explicit)
    } else {
        app
    };

    app.run(move |cx: &mut App| {
        cx.set_app_identity("io.github.QAQTam.QAQHarness", "QAQHarness");
        // 顺序:settings 先于 theme(theme::init 读设置的主题模式);
        // gpui_kit::init 建组件库全局(Theme/输入法/弹出层),随后显式切 zh-CN
        // (gpui-component 默认 fallback 为 en 且不自动读取系统 locale,语言包无裸 "zh" 键),
        // theme::init 再映射品牌色。
        qaqh_gpui_kit::settings::init(cx);
        gpui_kit::init(cx);
        gpui_kit::component::set_locale("zh-CN");
        qaqh_gpui_kit::theme::init(cx);

        let main_window: MainWindowSlot = Rc::new(RefCell::new(MainWindowState::Empty));
        cx.on_window_closed({
            let main_window = Rc::clone(&main_window);
            move |cx, closed_id| {
                let main = {
                    let mut slot = main_window.borrow_mut();
                    if matches!(&*slot, MainWindowState::Open(m) if m.window.window_id() == closed_id)
                    {
                        match std::mem::replace(&mut *slot, MainWindowState::Empty) {
                            MainWindowState::Open(m) => Some(m),
                            _ => None,
                        }
                    } else {
                        None
                    }
                };
                if let Some(main) = main {
                    // 关窗兜底：落定窗口几何 + 同步刷出工作台待写快照（唯一主线程持久化时刻）。
                    main.daemon.update(cx, |daemon, cx| {
                        daemon.persist(cx);
                    });
                    if let Err(error) = qaqh_gpui_session::persist::flush() {
                        eprintln!("[qaqh-gpui] 工作台退出冲刷失败：{error}");
                    }
                }
            }
        })
        .detach();

        open_or_focus_main_window(&main_window, cx, |_, _| {});

        // 系统通知点击 → 唤醒主窗并定位会话:select 要建会话实体,经窗口上下文路由。
        let notify_slot = Rc::clone(&main_window);
        cx.on_system_notification_response(move |response, cx| {
            if let Some(seed) = response.tag.strip_prefix("qaqh-") {
                let Ok(seed) = qaqh_protocol::SessionId::new(seed) else {
                    return;
                };
                open_or_focus_main_window(&notify_slot, cx, move |target, cx| {
                    let _ = target.window.update(cx, |_, window, cx| {
                        target.daemon.update(cx, |daemon, cx| {
                            daemon.section = qaqh_gpui_shell::daemon::PrimarySection::Home;
                            daemon.settings_open = false;
                            daemon.new_session_open = false;
                            daemon.select(seed, window, cx);
                        });
                        window.activate_window();
                        cx.activate(true);
                    });
                });
            }
        });

        if tray_enabled {
            let (tray_tx, mut tray_rx) = futures::channel::mpsc::unbounded::<TrayCommand>();
            let tray_slot: Rc<RefCell<Option<TrayHandle>>> =
                Rc::new(RefCell::new(tray::start(tray_tx)));
            if tray_slot.borrow().is_none() {
                // 若无桌面托盘宿主（如无头环境），回退到随最后窗口关闭退出，避免残留无界面进程。
                cx.set_quit_mode(QuitMode::LastWindowClosed);
            } else {
                cx.on_app_quit({
                    let tray_slot = Rc::clone(&tray_slot);
                    move |_cx| {
                        let _ = tray_slot.borrow_mut().take();
                        std::future::ready(())
                    }
                })
                .detach();

                let tray_window = Rc::clone(&main_window);
                let prompt_active = Rc::new(Cell::new(false));
                cx.spawn(async move |cx| {
                    while let Some(command) = tray_rx.next().await {
                        match command {
                            TrayCommand::ShowWindow => {
                                cx.update(|cx| {
                                    open_or_focus_main_window(&tray_window, cx, |_, _| {});
                                });
                            }
                            TrayCommand::QuitPrompt => {
                                if prompt_active.replace(true) {
                                    continue;
                                }
                                let prompt_active = Rc::clone(&prompt_active);
                                let tray_window = Rc::clone(&tray_window);
                                let tray_slot = Rc::clone(&tray_slot);
                                cx.spawn(async move |cx| {
                                    let decision = cx
                                        .background_executor()
                                        .spawn(async { tray::prompt_exit_choice() })
                                        .await;
                                    match decision {
                                        ExitDecision::Cancel => {
                                            prompt_active.set(false);
                                        }
                                        // 组件缺失不是"用户取消":托盘点了没反应最差,
                                        // 主窗必须给出可操作的提示(kdialog/zenity/yad)。
                                        #[cfg(target_os = "linux")]
                                        ExitDecision::DialogUnavailable => {
                                            prompt_active.set(false);
                                            let main = tray_window.borrow().clone();
                                            if let MainWindowState::Open(main) = main {
                                                let _ = main.window.update(cx, |_, window, cx| {
                                                    window.push_notification(
                                                        gpui_kit::component::notification::Notification::error(
                                                            crate::tray::DIALOG_UNAVAILABLE_HINT,
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            }
                                        }
                                        ExitDecision::KeepBackend => {
                                            cx.update(|cx| {
                                                persist_main_window(&tray_window, cx);
                                                let _ = tray_slot.borrow_mut().take();
                                                cx.quit();
                                            });
                                        }
                                        ExitDecision::StopAll => {
                                            bridge::begin_shutdown();
                                            cx.update(|cx| {
                                                persist_main_window(&tray_window, cx);
                                            });
                                            if let Err(error) = cx
                                                .background_executor()
                                                .spawn(async { bridge::stop_daemon() })
                                                .await
                                            {
                                                eprintln!("[qaqh-gpui] stop daemon failed: {error}");
                                            }
                                            cx.update(|cx| {
                                                let _ = tray_slot.borrow_mut().take();
                                                cx.quit();
                                            });
                                        }
                                    }
                                })
                                .detach();
                            }
                        }
                    }
                })
                .detach();
            }
        }
    });
}
