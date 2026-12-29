//! Agent chrome 绘制：思考行、composer、状态栏、slash 菜单与子代理条。
//!
//! 几何类型给 fullscreen 拼帧；本模块不碰事件循环。

use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::session::{STREAM_ANTI_FLASH, SessionState};
use crate::app::transcript_view::TimelineBlockKind;
use crate::app::{App, ConnPhase, NoticeLevel};
use crate::protocol::GoalStatus;
use crate::theme::Theme;

const MAX_SLASH_ROWS: usize = 4;

pub(super) struct AgentRender {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) cursor: Option<Position>,
    pub(super) subagent_strip: Option<Rect>,
    pub(super) a2ui_dock: Option<(u16, crate::ui::v2::chrome::A2uiDockOutput)>,
    pub(super) home_rows: Vec<BrandRow>,
}

#[derive(Debug)]
pub(super) struct BrandRow {
    pub(super) row: usize,
    pub(super) session_id: String,
    pub(super) anchor_x: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AgentLayout {
    pub(super) live_rows: usize,
    pub(super) slash_rows: usize,
    pub(super) stream_rows: usize,
    pub(super) thinking_rows: usize,
    pub(super) composer_rows: usize,
    pub(super) status_rows: usize,
    pub(super) subagent_rows: usize,
    pub(super) todo_rows: usize,
    pub(super) a2ui_rows: usize,
}

impl AgentLayout {
    pub(super) fn height(self) -> usize {
        self.live_rows
            .saturating_add(self.slash_rows)
            .saturating_add(self.stream_rows)
            .saturating_add(self.thinking_rows)
            .saturating_add(self.composer_rows)
            .saturating_add(self.status_rows)
            .saturating_add(self.subagent_rows)
            .saturating_add(self.todo_rows)
            .saturating_add(self.a2ui_rows)
    }
}

/// 稳定行数：未封口时最后一行始终留在 live tail；封口时才允许提交最后一行。
pub(super) fn session_is_working(session: &SessionState) -> bool {
    session.streaming.is_some() || session.timeline.running_turn_id().is_some()
}

/// live transcript 是否需要占位。
///
/// 当前只有**运行中的工具**需要多行可变正文：进度、输出、状态会持续变化。
/// reasoning 走 thinking 行；assistant open block 的稳定行走流式提交，未完成
/// 尾行走单独的 stream 行，不再把整段 assistant 塞进 live transcript。
pub(super) fn composer_visual_rows(
    session: &crate::app::session::SessionState,
    width: u16,
    theme: &Theme,
) -> usize {
    let prefix = format!("{} ", theme.glyph.user);
    let text_width = usize::from(width).saturating_sub(prefix.width()).max(1);
    build_composer_rows(&session.composer.input, session.composer.cursor, text_width)
        .0
        .len()
}

/// composer 上方的单行 thinking 状态。
///
/// - 始终保留 spinner：只要 turn/stream 仍在工作，即使当前没有 reasoning
///   正文，也不能把“正在工作”信号关掉。
/// - 文本只取 reasoning 当前行的尾部窗口；换行后只显示新行。
/// - 正文走 Codex 式节律扫光（见 [`shimmer_spans`]），不是每帧全亮。
pub(super) fn thinking_line(
    app: &App,
    session: &SessionState,
    width: u16,
    theme: &Theme,
) -> Line<'static> {
    let frame = crate::app::anim::frame_now();
    let (spinner, spinner_style) = crate::app::anim::working_indicator(
        app.local_config.performance_mode,
        app.local_dot_dim,
        frame,
        theme.accent.thinking,
    );
    let prefix = format!("{spinner} ");
    let prefix_width = spinner.width() + 1;
    let budget = usize::from(width).saturating_sub(prefix_width).max(1);

    let text = latest_reasoning_line(session).unwrap_or_else(|| {
        session
            .streaming
            .as_ref()
            .map(|state| format!("{}…", state.phase.label()))
            .unwrap_or_else(|| "working…".to_string())
    });
    let shown = tail_cols(&text, budget);

    let mut spans = vec![Span::styled(prefix, spinner_style)];
    if crate::app::anim::enabled() && !app.local_config.performance_mode {
        spans.extend(shimmer_spans(&shown, frame, theme));
    } else {
        spans.push(Span::styled(shown, Style::new().fg(theme.text.dim)));
    }
    Line::from(spans)
}

/// 反闪烁窗口：流式刚 armed 且正文一个字都没有时，不显示思考行。
///
/// 快问快答的回合（<400ms 结束）菊花闪一下就消失，比不出现更扎眼——
/// opencode `startup-loading` 的同款哲学（延迟 500ms 才显示）。「在干活」
/// 仍由状态行活动文案与侧栏菊花表达；reasoning 正文一到立即恢复。
pub(super) fn thinking_line_suppressed(session: &SessionState) -> bool {
    session
        .streaming
        .as_ref()
        .is_some_and(|stream| stream.armed_at.elapsed() < STREAM_ANTI_FLASH)
        && latest_reasoning_line(session).is_none()
}

/// 当前 running turn 中最后一个 reasoning block 的当前行。
///
/// 使用 `rsplit('\n')` 而不是 `lines().last()`：如果模型刚输出换行，
/// 新行即使暂时为空也必须立刻替换旧行，不能继续显示旧内容。
fn latest_reasoning_line(session: &SessionState) -> Option<String> {
    let turn_id = session.timeline.running_turn_id()?;
    let turn = session
        .timeline
        .turns
        .iter()
        .find(|turn| turn.turn_id == turn_id)?;
    for round in turn.rounds.iter().rev() {
        for block in round.blocks.iter().rev() {
            if block.kind == TimelineBlockKind::Reasoning {
                return Some(
                    block
                        .text
                        .rsplit('\n')
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
    }
    None
}

/// 取文本尾部、保证最右侧（最新字符）可见；宽字符要么完整保留、要么整体舍弃。
fn tail_cols(line: &str, max_width: usize) -> String {
    let max_width = max_width.max(1);
    let mut used = 0usize;
    let mut chars = Vec::new();
    for ch in line.chars().rev() {
        let width = ch.width().unwrap_or(0);
        if used + width > max_width {
            break;
        }
        used += width;
        chars.push(ch);
    }
    chars.reverse();
    chars.into_iter().collect()
}

/// shimmer 节律（对齐 Codex `summary_shimmer`）：600ms 起始延迟，每 4s 扫
/// 一次、单次 1s；其余时间文本停在「半沉入背景」的静止亮度——扫光是**事件**
/// 而非常亮状态，"活着"的信号由前缀菊花承担。
const SHIMMER_START_DELAY_MS: f64 = 600.0;
const SHIMMER_SWEEP_MS: f64 = 1000.0;
const SHIMMER_INTERVAL_MS: f64 = 4000.0;

/// thinking 行 shimmer：Codex 式的节律扫光带。
///
/// 旧版不对劲的根因：光带中心 = `frame % (文本长度 + 8)`。reasoning 尾窗在
/// 流式期间**每个 delta 都在变长/变短**，周期跟着漂移，光带中心逐帧乱跳，
/// 加上 3 档硬编码阶梯取色，读出来就是"字符随机闪"而不是"光带在扫"。
/// 现在按 Codex 的语义重来：
/// - 相位只由墙钟驱动（`frame_now × FRAME_MILLIS`），与文本长度**完全解耦**；
/// - 亮度用 fg↔bg 余弦混合成一条 ≥6 列的连续渐变带（`half_width = max(宽度
///   的 10%, 3)`），不再有阶梯跳变；
/// - 色深不足（token 解析成非 Rgb）时整行退成静态 dim——与 Codex 的
///   fallback 同款，光带的动态对比本来就依赖真彩混合。
pub(super) fn shimmer_spans(text: &str, frame: u64, theme: &Theme) -> Vec<Span<'static>> {
    if text.is_empty() {
        return Vec::new();
    }
    let width = text.width() as f64;
    let half_width = (width * 0.1).max(3.0);
    let elapsed = frame.saturating_mul(crate::app::anim::FRAME_MILLIS) as f64;
    // 静止期 sweep 被钳在 SWEEP_MS：位置停在文本右缘之外，全体落在基准亮度。
    let sweep =
        ((elapsed - SHIMMER_START_DELAY_MS).max(0.0) % SHIMMER_INTERVAL_MS).min(SHIMMER_SWEEP_MS);
    let position = sweep / SHIMMER_SWEEP_MS * (width + 2.0 * half_width) - half_width;

    let mut column = 0.0;
    text.chars()
        .map(|ch| {
            let glyph_width = ch.width().unwrap_or(0) as f64;
            let center = column + glyph_width / 2.0;
            column += glyph_width;
            let distance = ((center - position).abs() / half_width).min(1.0);
            let intensity = 0.5 * (1.0 + (std::f64::consts::PI * distance).cos());
            let alpha = (0.5 + 0.5 * intensity) as f32;
            Span::styled(ch.to_string(), shimmer_style(theme, alpha))
        })
        .collect()
}

/// 带峰亮度 = 主题前景，基准亮度 = 前景向背景混合一半；token 不是真彩 Rgb
/// 时整体退成静态 dim。
fn shimmer_style(theme: &Theme, alpha: f32) -> Style {
    let mix = |fg: u8, bg: u8| (f32::from(bg) + (f32::from(fg) - f32::from(bg)) * alpha) as u8;
    match (theme.text.primary, theme.surface.base) {
        (Color::Rgb(fr, fgc, fb), Color::Rgb(br, bgc, bb)) => {
            Style::new().fg(Color::Rgb(mix(fr, br), mix(fgc, bgc), mix(fb, bb)))
        }
        _ => Style::new().fg(theme.text.dim),
    }
}

pub(super) struct ComposerRender {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) cursor_row: usize,
    pub(super) cursor_x: u16,
}

pub(super) fn composer_lines(
    input: &[char],
    cursor: usize,
    width: u16,
    theme: &Theme,
    max_rows: usize,
) -> ComposerRender {
    let prefix = format!("{} ", theme.glyph.user);
    let continuation = " ".repeat(prefix.width());
    let prefix_width = prefix.width();
    let text_width = usize::from(width).saturating_sub(prefix_width).max(1);
    let (rows, cursor_row, cursor_col) = build_composer_rows(input, cursor, text_width);
    let max_rows = max_rows.max(1);
    let start = if rows.len() <= max_rows {
        0
    } else {
        cursor_row
            .saturating_sub(max_rows - 1)
            .min(rows.len().saturating_sub(max_rows))
    };
    let end = start.saturating_add(max_rows).min(rows.len());
    let mut lines = Vec::with_capacity(end.saturating_sub(start));
    for (visible_idx, row) in rows[start..end].iter().enumerate() {
        let actual_idx = start + visible_idx;
        let row_prefix = if actual_idx == 0 {
            prefix.clone()
        } else {
            continuation.clone()
        };
        lines.push(Line::from(vec![
            Span::styled(row_prefix, Style::new().fg(theme.accent.user)),
            Span::styled(
                row.iter().collect::<String>(),
                Style::new().fg(theme.text.primary),
            ),
        ]));
    }
    let cursor_row = cursor_row
        .saturating_sub(start)
        .min(lines.len().saturating_sub(1));
    let cursor_x = prefix_width
        .saturating_add(cursor_col)
        .min(usize::from(width).saturating_sub(1)) as u16;
    ComposerRender {
        lines,
        cursor_row,
        cursor_x,
    }
}

/// 把 composer 字符流切成可视行，同时记录光标在其中的位置。
///
/// 这里不依赖终端写入光标；返回值只用于 `Frame::set_cursor_position`，因此
/// 中文、emoji 等宽字符可以按 `unicode-width` 正确计算列号。
fn build_composer_rows(
    input: &[char],
    cursor: usize,
    width: usize,
) -> (Vec<Vec<char>>, usize, usize) {
    let width = width.max(1);
    let cursor = cursor.min(input.len());
    let mut rows = vec![Vec::new()];
    let mut row_width = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;

    for (idx, ch) in input.iter().enumerate() {
        if idx == cursor {
            cursor_row = rows.len() - 1;
            cursor_col = row_width;
        }
        let ch = match ch {
            '\n' | '\r' => {
                rows.push(Vec::new());
                row_width = 0;
                continue;
            }
            value if value.is_control() => '�',
            value => *value,
        };
        let char_width = ch.width().unwrap_or(0);
        if char_width > 0 && row_width > 0 && row_width + char_width > width {
            rows.push(Vec::new());
            row_width = 0;
        }
        rows.last_mut().expect("composer row").push(ch);
        row_width = row_width.saturating_add(char_width);
    }
    if cursor == input.len() {
        cursor_row = rows.len() - 1;
        cursor_col = row_width;
    }
    (rows, cursor_row, cursor_col)
}

pub(super) fn slash_menu_rows(app: &App) -> usize {
    if !app.overlays.is_empty() || app.inspecting() {
        return 0;
    }
    app.slash_candidates().len().min(MAX_SLASH_ROWS)
}

pub(super) fn slash_menu_lines(
    app: &App,
    width: u16,
    theme: &Theme,
    capacity: usize,
) -> Vec<Line<'static>> {
    if capacity == 0 {
        return Vec::new();
    }
    let candidates = app.slash_candidates();
    if candidates.is_empty() {
        return Vec::new();
    }
    let selected = app.slash_selected.min(candidates.len().saturating_sub(1));
    let start = selected
        .saturating_sub(capacity.saturating_sub(1))
        .min(candidates.len().saturating_sub(capacity));
    candidates[start..start + capacity]
        .iter()
        .enumerate()
        .map(|(offset, candidate)| {
            let idx = start + offset;
            let marker = if idx == selected { "▸" } else { " " };
            let style = if idx == selected {
                Style::new().fg(theme.accent.assistant)
            } else {
                Style::new().fg(theme.text.dim)
            };
            let mut spans = vec![Span::styled(
                format!(" {marker} /{:<9}", candidate.name),
                style,
            )];
            if width >= 50 {
                spans.push(Span::styled(
                    candidate.desc.to_string(),
                    Style::new().fg(theme.text.dim),
                ));
            }
            Line::from(spans)
        })
        .collect()
}

pub(super) fn status_line(app: &App, width: u16, theme: &Theme) -> Line<'static> {
    let (mark, label, color) = match app.conn_phase {
        ConnPhase::Opening => ("○", "opening", theme.semantic.warning),
        ConnPhase::Ready => ("●", "ready", theme.accent.success),
        ConnPhase::ReadyWithIssue => ("●", "degraded", theme.semantic.warning),
        ConnPhase::Lost => ("✗", "lost", theme.accent.error),
    };
    let mut spans = vec![Span::styled(
        format!(" {mark} {label}"),
        Style::new().fg(color),
    )];
    // V2 fullscreen 需要在底部状态区提供 toast 面。
    // status_line 只画连接相位与常驻信息，于是命令失败 / 应答超时 / 上传失败
    // 这类反馈在 Agent View 里**完全不可见**（后端 issue #41 第 2 项正是靠
    // `permission-hang` 把这个洞暴露出来的）。
    // 这里给 toast 最高优先级：有 toast 时让位掉 model / cwd / usage 这些常驻项，
    // 保证瞬时的错误提示一定画得出来。
    let toast = app.toasts.back();
    // 常驻可选项：**放得下才画**（额度在末尾统一分配）。底部两行合并成一行之后，
    // 这些项和快捷键提示抢同一行的空间，所以不再按终端宽度拍几个固定门槛——
    // 门槛看不出 `cwd` 比 `model` 长多少，合并行又没有第二行可以溢出。
    let mut optional: Vec<Span<'static>> = Vec::new();
    if let Some(session) = app.active_session() {
        spans.push(Span::styled(
            format!(" · {}", session.activity_label()),
            Style::new().fg(theme.text.secondary),
        ));
        if toast.is_none() {
            if let Some(model) = session.display_model() {
                optional.push(Span::styled(
                    format!(" · {model}"),
                    Style::new().fg(theme.text.dim),
                ));
            }
            optional.push(Span::styled(
                format!(" · {}", session.tool_mode.as_str()),
                Style::new().fg(crate::ui::v2::chrome::mode_color(&session.tool_mode, theme)),
            ));
            for span in usage_segments(session, app.context_limit(), theme) {
                optional.push(span);
            }
            // goal（ADR-0015）排在使用量之后、cwd 之前：目标比「我在哪个目录」
            // 更需要看见。放不下时按可选段统一丢弃，不单独截半。
            if let Some(goal) = &session.goal {
                let status = match goal.status {
                    GoalStatus::Active => "进行中",
                    GoalStatus::Paused => "已暂停",
                    GoalStatus::Blocked => "受阻",
                    GoalStatus::UsageLimited => "用量限额",
                    GoalStatus::BudgetLimited => "预算限额",
                    GoalStatus::Complete => "已完成",
                };
                let objective = crate::app::truncate_str(&goal.objective, 20);
                optional.push(Span::styled(
                    format!(" · ◎{status} {objective}"),
                    Style::new().fg(theme.accent.assistant),
                ));
            }
            // cwd 排在使用量之后：三项指标比"我在哪个目录"更需要看见（目录在
            // workspace 面板里另有出处）。
            if let Some(cwd) = app.effective_cwd(None) {
                optional.push(Span::styled(
                    format!(" · {}", crate::app::truncate_str(&cwd, 28)),
                    Style::new().fg(theme.text.dim),
                ));
            }
            if !session.composer.attachments.is_empty() {
                optional.push(Span::styled(
                    format!(" · ✎{}", session.composer.attachments.len()),
                    Style::new().fg(theme.semantic.warning),
                ));
            }
        }
    }
    // 组装：必需项（连接相位 + 活动状态）与行尾时钟是底线，快捷键提示先占额度
    // （最多吃半行），剩下的才轮到 model / mode / cwd / usage 这些常驻项——放不下
    // 就整块丢弃，不截半个词。连接诊断 / toast 出现时提示整块让路：它们比提示
    // 重要，而且各自都有按剩余宽度算的截断额度。
    let clock = Span::styled(
        format!(" {}", chrono::Local::now().format("%H:%M")),
        Style::new().fg(theme.text.dim),
    );
    let used =
        |spans: &[Span<'static>]| -> usize { spans.iter().map(|span| span.content.width()).sum() };
    let urgent = toast.is_some() || app.conn_error.is_some();
    let room = (width as usize).saturating_sub(used(&spans) + clock.content.width());
    let hint = (!urgent)
        .then(|| crate::ui::v2::chrome::shortcuts_hint(app, room))
        .flatten();
    let mut budget = room.saturating_sub(hint.map_or(0, |hint| hint.width() + 1));
    for span in optional {
        let span_width = span.content.width();
        if span_width <= budget {
            budget -= span_width;
            spans.push(span);
        }
    }
    if width >= 70
        && let Some(error) = app.conn_error.as_deref()
    {
        // 连接诊断（含 `reconnect_message` 的 lagged/终止流文案）此前写死
        // 截断 28 列，恰好把**原因**切掉：实测
        // `timeline[0ea0909d]服务端终止流（l…`——连 "lagged" 都看不到，
        // U-07 的 e2e 因此断言不到。改为按剩余宽度给额度（至少 28 列，
        // 保住原来窄屏时的下限）。
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let budget = rest.saturating_sub(8).max(28);
        spans.push(Span::styled(
            format!(" · {}", crate::app::truncate_str(error, budget)),
            Style::new().fg(theme.semantic.warning),
        ));
    }
    if let Some(toast) = toast {
        let color = match toast.level {
            NoticeLevel::Info => theme.text.secondary,
            NoticeLevel::Warn => theme.semantic.warning,
            NoticeLevel::Error => theme.accent.error,
        };
        // 宽度感知的截断（理由同诊断）：至少给 24 列，避免窄屏时把提示压成一个词。
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let budget = rest.saturating_sub(8).max(24);
        spans.push(Span::styled(
            format!(" · {}", crate::app::truncate_str(&toast.text, budget)),
            Style::new().fg(color),
        ));
    }
    // 提示右对齐到时钟**之前**：时钟保持行尾锚点。
    if let Some(hint) = hint {
        let rest = (width as usize).saturating_sub(used(&spans) + clock.content.width());
        let gap = rest.saturating_sub(hint.width());
        if gap > 0 {
            spans.push(Span::styled(" ".repeat(gap), Style::new()));
            spans.push(Span::styled(hint, Style::new().fg(theme.text.dim)));
        }
    }
    spans.push(clock);
    Line::from(spans)
}

/// 用量三件套（v1 回归）：`↑12k ↓3k (6%) · 41 tok/s · cache 87%`。
///
/// 每一项都**只在数据存在时**出现——三个来源的可得性各不相同：
/// - **上下文占比**要 `context_limit`（provider 目录里当前生效模型的
///   `context_window`，
///   daemon 没给就不猜比例；v2 投影上的该字段已随后端 Info 面板一起删除）；
/// - **输出速率**要两端权威墙钟（`TurnStarted` / `TurnFinished` 的信封时间）；
/// - **缓存命中率**要 `cache_usage_reported == Some(true)`：真 0% 与「没上报」
///   必须可区分（协议里专门留了这个字段），不能把不上报画成 0%。
fn usage_segments(
    session: &SessionState,
    context_limit: Option<u32>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let dim = Style::new().fg(theme.text.dim);
    let Some(usage) = session.usage.as_ref() else {
        return Vec::new();
    };
    let mut spans = vec![Span::styled(
        format!(
            " · ↑{}k ↓{}k",
            usage.input_tokens / 1000,
            usage.output_tokens / 1000
        ),
        dim,
    )];
    // 上下文占用：`input_tokens` 是本次请求的输入（≈ 当前上下文），除以 daemon
    // 给的窗口上限。分母缺席时整段不画——不猜比例。
    if let Some(limit) = context_limit.filter(|limit| *limit > 0) {
        let pct = (usage.input_tokens * 100 / u64::from(limit)).min(999);
        spans.push(Span::styled(format!(" ({pct}%)"), dim));
    }
    if let Some(rate) = token_rate(session) {
        spans.push(Span::styled(format!(" · {rate:.0} tok/s"), dim));
    }
    // 缓存命中率取**会话累计**（`usage_totals`）：单次请求的命中率抖动过大。
    //
    // RingingV3 的 `UsageInfo` 只报 `cached_input_tokens`（命中数）而没有分母
    // 字段，分母就是同一笔 `input_tokens`：命中率 = 命中 / 输入。真实 0 与「没上报」
    // 靠 `Option` 区分——`None` 时整段不画，绝不把不上报画成 0%。
    if let Some(totals) = session.usage_totals.as_ref()
        && let Some(hit) = totals.cached_input_tokens
        && totals.input_tokens > 0
    {
        let pct = hit.saturating_mul(100) / totals.input_tokens;
        spans.push(Span::styled(format!(" · cache {pct}%"), dim));
    }
    spans
}

/// 输出速率（tok/s）= 本次请求的 `completion_tokens` / 回合墙钟时长。
///
/// 只在**回合已结束**时给数：流式途中 `usage` 还是上一轮请求的结果，拿它配本轮
/// 已用时长会得到一个虚高且随时间衰减的假数。两端都取信封 `ts_ms`（同源），不用
/// 本地时钟兜底——本仓对「猜出来的时间」一贯是这个纪律。
///
/// 多轮回合（中间夹工具调用）分母含工具执行时间，所以这是**端到端**速率：只会
/// 比模型瞬时生成速度低，不会虚高。
fn token_rate(session: &SessionState) -> Option<f64> {
    if session.streaming.is_some() {
        return None;
    }
    let (turn_id, finished_at_ms) = session.last_turn_finished.as_ref()?;
    let usage = session.usage.as_ref()?;
    if usage.output_tokens == 0 {
        return None;
    }
    let started_at_ms = session.timeline.turn_started_at_ms(turn_id)?;
    let elapsed_ms = finished_at_ms.saturating_sub(started_at_ms);
    // 亚秒回合除出来全是噪声。
    if elapsed_ms < 500 {
        return None;
    }
    Some(usage.output_tokens as f64 * 1000.0 / elapsed_ms as f64)
}

/// 子代理预览条的左缩进（与转录区正文同一档）。
pub(super) const SUBAGENT_STRIP_INDENT: usize = 2;
/// 方框总宽（含左右竖边）。
///
/// 「大概 15 列」：`子代理 N ›` 加两侧内边距正好收在这个宽度里，再宽就是空白。
const SUBAGENT_STRIP_WIDTH: u16 = 14;

/// 子代理预览条：一个固定宽度的单行方框，**只画运行中的子代理**。
///
/// 子代理是会话内部的协作方，不是顶层会话——`session.list` 不区分父子（daemon
/// 侧 `list_sessions` 原样列出所有会话），所以它此前会作为一条独立会话混进侧栏
/// 对话列表。过滤在前端做（见 `sidebar_rows`），而它的存在感收敛到这一格：
/// 跑着的时候在，done 之后自然消失（数据源就是 roster 的 `Running` 状态，不需要
/// 额外的清理时机）。点它 = `Ctrl+↑`（进入 / 循环子代理视图）。
///
/// 单行方框只画左右两条竖边：上下边在单行里没有位置，画了反而像坏掉的框（与
/// `render_brand` 的多行框不同，那是真的占了三行）。
pub(super) fn subagent_strip_line(app: &App, width: u16, theme: &Theme) -> Option<Line<'static>> {
    let running = app.running_child_agent_ids();
    if running.is_empty() {
        return None;
    }
    let total = usize::from(SUBAGENT_STRIP_WIDTH);
    if usize::from(width) < SUBAGENT_STRIP_INDENT + total {
        return None;
    }
    let label = format!("子代理 {} ›", running.len());
    let inner = total.saturating_sub(2);
    let label = crate::app::truncate_str(&label, inner.saturating_sub(1).max(1));
    let pad = inner.saturating_sub(1 + label.width());
    Some(Line::from(vec![
        Span::styled(" ".repeat(SUBAGENT_STRIP_INDENT), Style::new()),
        Span::styled("│".to_string(), Style::new().fg(theme.chrome.border)),
        Span::styled(format!(" {label}"), Style::new().fg(theme.text.secondary)),
        Span::styled(" ".repeat(pad), Style::new()),
        Span::styled("│".to_string(), Style::new().fg(theme.chrome.border)),
    ]))
}

/// 子代理预览条的命中宽度（与 [`subagent_strip_line`] 画的框同宽）。
pub(super) fn subagent_strip_width() -> u16 {
    SUBAGENT_STRIP_WIDTH
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 状态栏用量段：V3 `UsageInfo` 的字段口径（input/output），上下文占比只在
    /// 有分母时出现，缓存命中率只在 `cached_input_tokens` 上报时出现。
    ///
    /// 反证：把 `input_tokens` 换成 `output_tokens`，第一条断言变红；把
    /// `cached_input_tokens` 的 `Option` 判断改成 0 兜底，第三条变红。
    #[test]
    fn usage_segments_render_v3_usage_fields() {
        let mut session = SessionState::new("s1".into());
        session.usage = Some(crate::protocol::UsageInfo {
            input_tokens: 12_000,
            output_tokens: 3_000,
            cached_input_tokens: None,
            reasoning_tokens: None,
        });
        let theme = Theme::current();
        let spans = usage_segments(&session, Some(200_000), &theme);
        let text: String = spans.iter().map(|span| span.content.to_string()).collect();
        assert!(text.contains("↑12k ↓3k"), "{text}");
        assert!(text.contains("(6%)"), "上下文占比必须按输入算：{text}");
        assert!(
            !text.contains("cache"),
            "未上报缓存时不得显示命中率：{text}"
        );

        session.usage_totals = Some(crate::protocol::UsageInfo {
            input_tokens: 1_000,
            output_tokens: 100,
            cached_input_tokens: Some(250),
            reasoning_tokens: None,
        });
        let spans = usage_segments(&session, None, &theme);
        let text: String = spans.iter().map(|span| span.content.to_string()).collect();
        assert!(text.contains("cache 25%"), "{text}");
    }
}
