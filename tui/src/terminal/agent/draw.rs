//! 帧发布与屏幕合成。
//!
//! 只有 flush 成功的帧进入 `FramePublisher`；鼠标路由只读那一帧。

use anyhow::Result;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Color, Modifier, Style};

use crate::app::App;
use crate::theme::Theme;
use crate::ui::v2::hit::{FrameHitMap, FrameId, HitMapBuilder, HitProbe, ProbeFailure};
use crate::ui::v2::modal;
use crate::ui::v2::route::{self, ModalRoute, ScreenRoute};
use crate::ui::v2::workspace;

use super::fullscreen::{FullscreenView, draw_fullscreen_agent};

/// 首帧必画；消息批次只累积 dirty。动画停止后补一帧，避免滚动/渐显停在半途。
pub(super) struct DrawGate {
    pub(super) dirty: bool,
    was_animating: bool,
}

impl Default for DrawGate {
    fn default() -> Self {
        Self {
            dirty: true,
            was_animating: false,
        }
    }
}

impl DrawGate {
    pub(super) fn should_draw(&self, requested: bool) -> bool {
        self.dirty || requested || self.was_animating
    }

    pub(super) fn did_draw(&mut self, animating: bool) {
        self.dirty = false;
        self.was_animating = animating;
    }
}

/// 已发布帧的持有者。
///
/// 只有**真正 flush 成功**的帧才会出现在 `current` 里；鼠标事件只查它。
/// 任何会让画面与 `current` 不一致的操作都必须 `invalidate()`，让后续鼠标
/// 等到下一次成功绘制（spec §3.3）。
#[derive(Debug, Default)]
pub(super) struct FramePublisher {
    current: Option<FrameHitMap>,
    next_frame_id: FrameId,
}

impl FramePublisher {
    /// 开始收集下一帧。帧序号只在 `publish` 成功后才推进。
    fn begin(
        &self,
        route: ScreenRoute,
        terminal_size: Size,
        scroll_offset: usize,
    ) -> HitMapBuilder {
        HitMapBuilder::new(self.next_frame_id, route, terminal_size, scroll_offset)
    }

    /// 发布一帧；几何不自洽或探针失败的帧**不发布**（鼠标等下一帧重绘）。
    ///
    /// `probe` 关闭时只跑 `validate` 几何门禁；`Warn`/`Strict` 时对真实渲染
    /// buffer 跑 spec §8.2 的全套自检。
    fn publish(
        &mut self,
        map: FrameHitMap,
        buffer: &Buffer,
        probe: HitProbe,
        expected_route: &ScreenRoute,
    ) -> Result<(), Vec<ProbeFailure>> {
        let failures = if probe.enabled() {
            map.probe(buffer, self.next_frame_id, expected_route).err()
        } else {
            map.validate().err().map(|_| Vec::new())
        };
        if let Some(failures) = failures {
            self.current = None;
            return Err(failures);
        }
        self.next_frame_id = map.frame_id.next();
        self.current = Some(map);
        Ok(())
    }

    pub(super) fn invalidate(&mut self) {
        self.current = None;
    }

    pub(super) fn route(&self) -> Option<&ScreenRoute> {
        self.current.as_ref().map(|frame| &frame.route)
    }

    /// 当前已发布帧；指针状态机只读它，不重算布局。
    pub(super) fn current(&self) -> Option<&FrameHitMap> {
        self.current.as_ref()
    }
}

pub(super) fn draw_and_publish<B>(
    terminal: &mut ratatui::Terminal<B>,
    frames: &mut FramePublisher,
    app: &App,
    theme: &Theme,
    route: &ScreenRoute,
    fullscreen_view: &mut FullscreenView,
    probe: HitProbe,
) -> Result<()>
where
    B: ratatui::backend::Backend,
    B::Error: Send + Sync + 'static,
{
    let size = terminal.size()?;
    let mut hit_map = frames.begin(
        route.clone(),
        Size::new(size.width, size.height),
        frame_scroll_offset(app, route),
    );
    let completed =
        terminal.draw(|frame| draw(frame, app, theme, route, fullscreen_view, &mut hit_map))?;
    match frames.publish(hit_map.finish(), completed.buffer, probe, route) {
        Ok(()) => Ok(()),
        Err(failures) => {
            let report = failures
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            if probe == HitProbe::Strict {
                return Err(anyhow::anyhow!(
                    "QAQH_HIT_PROBE=strict 失败（本帧不发布）：\n{report}"
                ));
            }
            // `Warn`：写结构化诊断，但不打断 TUI；本帧不发布，鼠标等下一帧。
            eprintln!("{report}");
            Ok(())
        }
    }
}

/// 这一帧对应的滚动量；用于 stale 判定与诊断。命中图必须描述**屏幕上
/// 实际画出的**内容，所以取视觉偏移（平滑滚动进行中与正文同步滑行）。
fn frame_scroll_offset(app: &App, route: &ScreenRoute) -> usize {
    match route {
        ScreenRoute::Agent => app
            .active_session()
            .map_or(0, |session| session.scroll.visual_offset()),
        ScreenRoute::Modal(ModalRoute::Ask) => app
            .active_session()
            .and_then(|session| session.pending_ask.as_ref())
            .map_or(0, |panel| usize::from(panel.scroll)),
        _ => 0,
    }
}

fn draw(
    frame: &mut Frame,
    app: &App,
    theme: &Theme,
    route: &ScreenRoute,
    fullscreen_view: &mut FullscreenView,
    hit_map: &mut HitMapBuilder,
) {
    let area = frame.area();
    match route {
        ScreenRoute::Agent => draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map),
        // 阻塞弹窗与设置卡片不再整屏清空：agent 视图继续做背景（Codex/Grok 的
        // 「对话始终可见」），上面压一层 DIM 遮罩，卡片居中悬浮。
        // 背景层不登记任何命中区（被卡片覆盖的锚点过不了 strict probe），
        // 所以背景绘制期间 builder 挂起，画完再解除、由卡片自己登记。
        ScreenRoute::Modal(modal_route) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            modal::draw(frame, app, area, theme, *modal_route, hit_map);
        }
        ScreenRoute::Workspace(route::WorkspaceRoute::Settings) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            workspace::draw_settings_card(frame, app, area, theme, hit_map);
        }
        ScreenRoute::Workspace(route::WorkspaceRoute::Account) => {
            draw_fullscreen_agent(frame, app, theme, fullscreen_view, hit_map.suspended());
            hit_map.set_suspended(false);
            dim_screen(frame, area, theme);
            workspace::draw_account_card(frame, app, area, theme, hit_map);
        }
        ScreenRoute::Workspace(workspace_route) => {
            clear_screen(frame, theme);
            workspace::draw(frame, app, workspace_route, theme, hit_map);
        }
    }
}

/// 阻塞卡片下的整屏压暗层：前景统一压到 muted 并加 DIM，`Reset` 背景保持
/// 原样（`terminal` 主题没有底色，塞 `Color::Reset` 会把颜色信息整个抹掉）。
/// `Frame` 的光标状态不在这里碰——背景绘制已跳过 `set_cursor_position`，
/// 前景卡片自己决定光标。
fn dim_screen(frame: &mut Frame, area: Rect, theme: &Theme) {
    for x in area.x..area.right() {
        for y in area.y..area.bottom() {
            let cell = &mut frame.buffer_mut()[(x, y)];
            if cell.fg != Color::Reset {
                cell.fg = theme.text.muted;
            }
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

fn clear_screen(frame: &mut Frame, theme: &Theme) {
    let area = frame.area();
    frame.render_widget(ratatui::widgets::Clear, area);
    frame.render_widget(
        ratatui::widgets::Block::default()
            .style(Style::new().bg(theme.surface.base).fg(theme.text.primary)),
        area,
    );
}
