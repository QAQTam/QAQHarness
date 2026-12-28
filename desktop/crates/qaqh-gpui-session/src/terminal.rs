//! 无头虚拟终端内核(基于 `alacritty_terminal` 0.26,Apache-2.0)。
//!
//! 只使用 `Term<T>` + `vte::ansi::Processor` 做 VT100 / xterm / ConPTY 状态机模拟、
//! 回滚历史与鼠标选区,不创建本地 PTY;所有字节流与 resize 都由上层直接绑定到
//! `RingingV3` 的 WebSocket `ShellStream` 或只读 `exec_sessions` 捕获流。

use std::sync::{Arc, Mutex, OnceLock};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, RenderableCursor, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor};
use gpui_kit::{Hsla, Keystroke, rgba};
use qaqh_gpui_kit::theme::TerminalPalette;

pub const DEFAULT_COLS: usize = 80;
pub const DEFAULT_ROWS: usize = 24;

const MIN_COLS: usize = 20;
const MAX_COLS: usize = 500;
const MIN_ROWS: usize = 4;
const MAX_ROWS: usize = 200;
/// 只读 exec 观察窗回滚行数:只读屏不承载交互历史,压低常驻网格。
pub const SCROLLBACK_HISTORY_READONLY: usize = 1000;
/// 交互 shell 回滚行数。
pub const SCROLLBACK_HISTORY_INTERACTIVE: usize = 2000;

/// 将终端主动应答(`PtyWrite`,如 ConPTY / PSReadLine 发起的 `CSI 6 n` DSR)
/// 与标题变更收集到内存队列,由上层在 `feed` 返回后立刻写回远端 PTY。
#[derive(Clone, Default)]
struct QueueListener {
    pty_writes: Arc<Mutex<Vec<Vec<u8>>>>,
    title: Arc<Mutex<Option<String>>>,
}

impl QueueListener {
    fn drain_writes(&self) -> Vec<Vec<u8>> {
        let mut guard = self
            .pty_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    }

    fn title(&self) -> Option<String> {
        self.title
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn clear(&self) {
        self.pty_writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        *self
            .title
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }
}

impl EventListener for QueueListener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => {
                self.pty_writes
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(text.into_bytes());
            }
            Event::Title(title) => {
                *self
                    .title
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(title);
            }
            Event::ResetTitle => {
                *self
                    .title
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
struct TermDimensions {
    columns: usize,
    screen_lines: usize,
}

impl Dimensions for TermDimensions {
    fn total_lines(&self) -> usize {
        self.screen_lines
    }

    fn screen_lines(&self) -> usize {
        self.screen_lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

/// 视口内单个已解析栅格单元的渲染快照（紧凑 48B 布局，较原 64B 降 25%）。
#[derive(Clone, Copy, Debug)]
pub struct RenderCell {
    pub col: u16,
    pub row: u16,
    pub c: char,
    pub flags: Flags,
    pub selected: bool,
    pub fg: Hsla,
    pub bg: Option<Hsla>,
}

const _: () = assert!(std::mem::size_of::<RenderCell>() <= 48);

/// 一帧可供 GPUI `Element` 直接合批绘制的视口快照。
pub struct TerminalRenderSnapshot {
    pub cols: usize,
    pub rows: usize,
    pub display_offset: usize,
    pub history_size: usize,
    pub extra_history: usize,
    pub cursor: RenderableCursor,
    pub cells: Vec<RenderCell>,
}

impl TerminalRenderSnapshot {
    /// 复用已有 `Vec<RenderCell>` 缓冲区构造空快照。
    pub fn with_cells(cells: Vec<RenderCell>) -> Self {
        Self {
            cols: 0,
            rows: 0,
            display_offset: 0,
            history_size: 0,
            extra_history: 0,
            cursor: RenderableCursor {
                shape: alacritty_terminal::vte::ansi::CursorShape::Block,
                point: Point::default(),
            },
            cells,
        }
    }
}

/// 无头虚拟终端封装:同时服务底坞交互 shell 与右侧只读执行面板。
pub struct TerminalEmulator {
    term: Term<QueueListener>,
    processor: Processor,
    listener: QueueListener,
    cols: usize,
    rows: usize,
    scrolling_history: usize,
    has_output: bool,
}

impl TerminalEmulator {
    pub fn new(cols: usize, rows: usize, scrolling_history: usize) -> Self {
        let (cols, rows) = clamp_size(cols, rows);
        let listener = QueueListener::default();
        let term = build_term(cols, rows, scrolling_history, listener.clone());
        Self {
            term,
            processor: Processor::new(),
            listener,
            cols,
            rows,
            scrolling_history,
            has_output: false,
        }
    }

    /// 喂入 PTY 下行字节流,并返回必须回写远端 PTY 的应答序列(`CSI 6 n` 等)。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        if bytes.is_empty() {
            return Vec::new();
        }
        self.has_output = true;
        self.processor.advance(&mut self.term, bytes);
        self.listener.drain_writes()
    }

    /// 动态调整列数与行数;尺寸确实变化时返回 `true` 以便同步 `ShellResize`。
    pub fn resize(&mut self, cols: usize, rows: usize) -> bool {
        let (cols, rows) = clamp_size(cols, rows);
        if self.cols == cols && self.rows == rows {
            return false;
        }
        self.term.resize(TermDimensions {
            columns: cols,
            screen_lines: rows,
        });
        self.cols = cols;
        self.rows = rows;
        true
    }

    /// 保持当前几何重置屏幕状态(用于清屏重建/切换执行会话)。
    pub fn reset(&mut self) {
        self.listener.clear();
        self.term = build_term(
            self.cols,
            self.rows,
            self.scrolling_history,
            self.listener.clone(),
        );
        self.processor = Processor::new();
        self.has_output = false;
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols as u16, self.rows as u16)
    }

    pub fn has_output(&self) -> bool {
        self.has_output
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    pub fn history_size(&self) -> usize {
        self.term.grid().history_size()
    }

    pub fn title(&self) -> Option<String> {
        self.listener.title()
    }

    pub fn scroll_display(&mut self, delta: i32) {
        if delta != 0 {
            self.term.scroll_display(Scroll::Delta(delta));
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        if self.display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
        }
    }

    pub fn viewport_point(&self, col: usize, row: usize) -> Point {
        self.viewport_point_with_extra(col, row, 0)
    }

    pub fn viewport_point_with_extra(&self, col: usize, row: usize, extra_history: usize) -> Point {
        let col = col.min(self.cols.saturating_sub(1));
        let max_row = self.rows.saturating_add(extra_history).saturating_sub(1);
        let row = row.min(max_row);
        let line = row as i32 - (self.display_offset() + extra_history) as i32;
        Point::new(Line(line), Column(col))
    }

    pub fn start_selection(&mut self, ty: SelectionType, col: usize, row: usize, side: Side) {
        self.start_selection_with_extra(ty, col, row, 0, side);
    }

    pub fn start_selection_with_extra(
        &mut self,
        ty: SelectionType,
        col: usize,
        row: usize,
        extra_history: usize,
        side: Side,
    ) {
        let point = self.viewport_point_with_extra(col, row, extra_history);
        self.term.selection = Some(Selection::new(ty, point, side));
    }

    pub fn update_selection(&mut self, col: usize, row: usize, side: Side) {
        self.update_selection_with_extra(col, row, 0, side);
    }

    pub fn update_selection_with_extra(
        &mut self,
        col: usize,
        row: usize,
        extra_history: usize,
        side: Side,
    ) {
        let point = self.viewport_point_with_extra(col, row, extra_history);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn has_selection(&self) -> bool {
        self.term
            .selection
            .as_ref()
            .is_some_and(|selection| !selection.is_empty())
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// 抽取当前可见视口单元、光标与选区范围（复用调用方 `cells` 缓冲区实现稳态零堆分配）。
    ///
    /// 关键优化（Ivy Bridge 32 KiB L1d 校准）：
    /// 1. 预计算 ANSI-16（栈 256B）+ Xterm-240（静态 3.8 KiB）颜色 LUT，消灭每格浮点 RGB→HSLA；
    /// 2. 直接跳过无背景、无装饰、未选中的空白格（仅保留光标所在格），将遍历与写入量压低 ~75%。
    pub fn render_snapshot_into(
        &self,
        palette: &TerminalPalette,
        out: &mut TerminalRenderSnapshot,
    ) {
        self.render_snapshot_into_viewport(palette, self.rows, out);
    }

    /// 抽取可见视口单元；当 `viewport_rows > self.rows`（如高窗口回放固定 24 行 ConPTY）时，
    /// 保持仿真网格高度不变，只在视口上方回填真实 scrollback 历史行，避免光标定位错位与底部留白。
    pub fn render_snapshot_into_viewport(
        &self,
        palette: &TerminalPalette,
        viewport_rows: usize,
        out: &mut TerminalRenderSnapshot,
    ) {
        let content = self.term.renderable_content();
        let display_offset = content.display_offset;
        let selection = content.selection;
        let cursor = content.cursor;
        let colors = content.colors;
        let ansi16 = build_ansi16_lut(palette);
        let xterm240 = xterm_240_lut();
        let default_bg_overridden = colors[NamedColor::Background].is_some();
        let cursor_row_i32 = cursor.point.line.0;
        let cursor_col = cursor.point.column.0;
        let history_size = self.history_size();
        let extra_history = viewport_rows.saturating_sub(self.rows).min(history_size);

        out.cells.clear();
        if extra_history == 0 {
            for indexed in content.display_iter {
                let viewport_row = indexed.point.line.0 + display_offset as i32;
                if viewport_row < 0 || viewport_row >= self.rows as i32 {
                    continue;
                }
                let selected = selection
                    .is_some_and(|range| range.contains_cell(&indexed, cursor.point, cursor.shape));
                let c = indexed.cell.c;
                let flags = indexed.cell.flags;
                let col = indexed.point.column.0;
                if !selected
                    && c == ' '
                    && flags.is_empty()
                    && !default_bg_overridden
                    && matches!(indexed.cell.bg, Color::Named(NamedColor::Background))
                    && !(viewport_row == cursor_row_i32 && col == cursor_col)
                {
                    continue;
                }
                let (fg, bg) = resolve_cell_colors(
                    indexed.cell.fg,
                    indexed.cell.bg,
                    flags,
                    colors,
                    palette,
                    &ansi16,
                    xterm240,
                );
                out.cells.push(RenderCell {
                    col: col as u16,
                    row: viewport_row as u16,
                    c,
                    flags,
                    selected,
                    fg,
                    bg,
                });
            }
            out.rows = self.rows;
        } else {
            let grid = self.term.grid();
            let start_line = -(display_offset as i32 + extra_history as i32);
            let visible_rows = self.rows + extra_history;
            for vr in 0..visible_rows {
                let line = Line(start_line + vr as i32);
                let row = &grid[line];
                for col in 0..self.cols {
                    let cell = &row[Column(col)];
                    let point = Point::new(line, Column(col));
                    let indexed = alacritty_terminal::grid::Indexed { point, cell };
                    let selected = selection.is_some_and(|range| {
                        range.contains_cell(&indexed, cursor.point, cursor.shape)
                    });
                    let c = cell.c;
                    let flags = cell.flags;
                    if !selected
                        && c == ' '
                        && flags.is_empty()
                        && !default_bg_overridden
                        && matches!(cell.bg, Color::Named(NamedColor::Background))
                        && !(line.0 == cursor_row_i32 && col == cursor_col)
                    {
                        continue;
                    }
                    let (fg, bg) = resolve_cell_colors(
                        cell.fg, cell.bg, flags, colors, palette, &ansi16, xterm240,
                    );
                    out.cells.push(RenderCell {
                        col: col as u16,
                        row: vr as u16,
                        c,
                        flags,
                        selected,
                        fg,
                        bg,
                    });
                }
            }
            out.rows = visible_rows;
        }

        out.cols = self.cols;
        out.display_offset = display_offset;
        out.history_size = history_size;
        out.extra_history = extra_history;
        out.cursor = cursor;
    }

    /// 抽取当前可见视口单元、光标与选区范围。
    pub fn render_snapshot(&self, palette: &TerminalPalette) -> TerminalRenderSnapshot {
        let mut out = TerminalRenderSnapshot::with_cells(Vec::with_capacity(
            (self.cols.saturating_mul(self.rows) / 3).max(256),
        ));
        self.render_snapshot_into(palette, &mut out);
        out
    }
}

fn clamp_size(cols: usize, rows: usize) -> (usize, usize) {
    (
        cols.clamp(MIN_COLS, MAX_COLS),
        rows.clamp(MIN_ROWS, MAX_ROWS),
    )
}

fn build_term(
    cols: usize,
    rows: usize,
    scrolling_history: usize,
    listener: QueueListener,
) -> Term<QueueListener> {
    let config = Config {
        scrolling_history,
        ..Config::default()
    };
    let dimensions = TermDimensions {
        columns: cols,
        screen_lines: rows,
    };
    Term::new(config, &dimensions, listener)
}

fn rgba8_hsla(rgba8: u32) -> Hsla {
    Hsla::from(rgba(rgba8))
}

fn rgb_hsla(r: u8, g: u8, b: u8) -> Hsla {
    rgba8_hsla(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | 0xFF)
}

/// 静态 240 色 Xterm 立方 + 灰度查找表（3.84 KiB，常驻 L1d Cache，零运行时 RGB→HSLA 计算）。
static XTERM_240_LUT: OnceLock<[Hsla; 240]> = OnceLock::new();

fn xterm_240_lut() -> &'static [Hsla; 240] {
    XTERM_240_LUT.get_or_init(|| {
        const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let mut lut = [Hsla::default(); 240];
        let mut i = 0usize;
        while i < 216 {
            let r = CUBE[i / 36];
            let g = CUBE[(i / 6) % 6];
            let b = CUBE[i % 6];
            lut[i] = rgb_hsla(r, g, b);
            i += 1;
        }
        let mut g = 0usize;
        while g < 24 {
            let level = (8 + 10 * g) as u8;
            lut[216 + g] = rgb_hsla(level, level, level);
            g += 1;
        }
        lut
    })
}

#[inline]
fn build_ansi16_lut(palette: &TerminalPalette) -> [Hsla; 16] {
    std::array::from_fn(|i| rgba8_hsla(palette.ansi16[i]))
}

#[inline]
fn xterm_256_hsla(idx: u8, colors: &Colors, ansi16: &[Hsla; 16], xterm240: &[Hsla; 240]) -> Hsla {
    if let Some(rgb) = colors[idx as usize] {
        return rgb_hsla(rgb.r, rgb.g, rgb.b);
    }
    if idx < 16 {
        ansi16[idx as usize]
    } else {
        xterm240[(idx - 16) as usize]
    }
}

#[inline]
fn resolve_named_fg(
    named: NamedColor,
    flags: Flags,
    colors: &Colors,
    palette: &TerminalPalette,
    ansi16: &[Hsla; 16],
) -> Hsla {
    if let Some(rgb) = colors[named] {
        return rgb_hsla(rgb.r, rgb.g, rgb.b);
    }
    let dark_bg = palette.bg.l < 0.5;
    let bright_on_bold = dark_bg && flags.contains(Flags::BOLD);
    let dim_alpha = |mut c: Hsla| {
        c.a *= 0.65;
        c
    };
    match named {
        NamedColor::Black => ansi16[if bright_on_bold { 8 } else { 0 }],
        NamedColor::Red => ansi16[if bright_on_bold { 9 } else { 1 }],
        NamedColor::Green => ansi16[if bright_on_bold { 10 } else { 2 }],
        NamedColor::Yellow => ansi16[if bright_on_bold { 11 } else { 3 }],
        NamedColor::Blue => ansi16[if bright_on_bold { 12 } else { 4 }],
        NamedColor::Magenta => ansi16[if bright_on_bold { 13 } else { 5 }],
        NamedColor::Cyan => ansi16[if bright_on_bold { 14 } else { 6 }],
        NamedColor::White => ansi16[if bright_on_bold { 15 } else { 7 }],
        NamedColor::BrightBlack => ansi16[8],
        NamedColor::BrightRed => ansi16[9],
        NamedColor::BrightGreen => ansi16[10],
        NamedColor::BrightYellow => ansi16[11],
        NamedColor::BrightBlue => ansi16[12],
        NamedColor::BrightMagenta => ansi16[13],
        NamedColor::BrightCyan => ansi16[14],
        NamedColor::BrightWhite => ansi16[15],
        NamedColor::DimBlack => dim_alpha(ansi16[0]),
        NamedColor::DimRed => dim_alpha(ansi16[1]),
        NamedColor::DimGreen => dim_alpha(ansi16[2]),
        NamedColor::DimYellow => dim_alpha(ansi16[3]),
        NamedColor::DimBlue => dim_alpha(ansi16[4]),
        NamedColor::DimMagenta => dim_alpha(ansi16[5]),
        NamedColor::DimCyan => dim_alpha(ansi16[6]),
        NamedColor::DimWhite => dim_alpha(ansi16[7]),
        NamedColor::Foreground | NamedColor::BrightForeground => palette.fg,
        NamedColor::DimForeground => dim_alpha(palette.fg),
        NamedColor::Background => palette.bg,
        NamedColor::Cursor => palette.cursor,
    }
}

#[inline]
fn resolve_bg_color(
    color: Color,
    colors: &Colors,
    palette: &TerminalPalette,
    ansi16: &[Hsla; 16],
    xterm240: &[Hsla; 240],
) -> Option<Hsla> {
    match color {
        Color::Named(NamedColor::Background) => {
            colors[NamedColor::Background].map(|rgb| rgb_hsla(rgb.r, rgb.g, rgb.b))
        }
        Color::Named(named) => Some(resolve_named_fg(
            named,
            Flags::empty(),
            colors,
            palette,
            ansi16,
        )),
        Color::Indexed(idx) => Some(xterm_256_hsla(idx, colors, ansi16, xterm240)),
        Color::Spec(rgb) => Some(rgb_hsla(rgb.r, rgb.g, rgb.b)),
    }
}

#[inline]
fn resolve_cell_colors(
    fg_color: Color,
    bg_color: Color,
    flags: Flags,
    colors: &Colors,
    palette: &TerminalPalette,
    ansi16: &[Hsla; 16],
    xterm240: &[Hsla; 240],
) -> (Hsla, Option<Hsla>) {
    let mut fg = match fg_color {
        Color::Named(named) => resolve_named_fg(named, flags, colors, palette, ansi16),
        Color::Indexed(idx) => xterm_256_hsla(idx, colors, ansi16, xterm240),
        Color::Spec(rgb) => rgb_hsla(rgb.r, rgb.g, rgb.b),
    };
    let mut bg = resolve_bg_color(bg_color, colors, palette, ansi16, xterm240);
    if flags.contains(Flags::INVERSE) {
        let old_fg = fg;
        fg = bg.unwrap_or(palette.bg);
        bg = Some(old_fg);
    }
    if flags.contains(Flags::DIM) {
        fg.a *= 0.65;
    }
    if flags.contains(Flags::HIDDEN) {
        fg = bg.unwrap_or(palette.bg);
    }
    (fg, bg)
}

/// 将 GPUI `Keystroke` 编码为 PTY 控制字节。
///
/// Windows IME 关键规则:普通可打印字符与裸空格一律返回 `None`,交由 Windows
/// `TranslateMessage` → `WM_CHAR` / `WM_IME_COMPOSITION` → `EntityInputHandler::replace_text_in_range`
/// 唯一递交,避免与 `on_key_down` 双重上屏或截断中文输入法组合。
pub fn encode_keystroke(keystroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let key = keystroke.key.as_str();
    let modifiers = &keystroke.modifiers;
    if matches!(
        key,
        "control" | "alt" | "shift" | "platform" | "function" | "meta"
    ) {
        return None;
    }

    if modifiers.control && !modifiers.platform {
        return match key {
            k if k.len() == 1 => {
                let b = k.as_bytes()[0];
                if b.is_ascii_alphabetic() {
                    Some(vec![b.to_ascii_uppercase() - b'A' + 1])
                } else {
                    match b {
                        b'2' | b'@' => Some(vec![0x00]),
                        b'[' | b'3' => Some(vec![0x1b]),
                        b'\\' | b'4' => Some(vec![0x1c]),
                        b']' | b'5' => Some(vec![0x1d]),
                        b'6' | b'^' => Some(vec![0x1e]),
                        b'-' | b'_' | b'/' | b'7' => Some(vec![0x1f]),
                        b'8' => Some(vec![0x7f]),
                        _ => None,
                    }
                }
            }
            "space" => Some(vec![0x00]),
            "backspace" => Some(vec![0x08]),
            _ => encode_special_key(key, modifiers, mode),
        };
    }

    if modifiers.alt && !modifiers.platform {
        if key.len() == 1 {
            let b = key.as_bytes()[0];
            let out = if modifiers.shift && b.is_ascii_lowercase() {
                b.to_ascii_uppercase()
            } else {
                b
            };
            return Some(vec![0x1b, out]);
        }
        return match key {
            "space" => Some(b"\x1b ".to_vec()),
            "backspace" => Some(vec![0x1b, 0x7f]),
            "enter" => Some(b"\x1b\r".to_vec()),
            _ => encode_special_key(key, modifiers, mode),
        };
    }

    encode_special_key(key, modifiers, mode)
}

fn encode_special_key(
    key: &str,
    modifiers: &gpui_kit::Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let mod_param = 1
        + u8::from(modifiers.shift)
        + (u8::from(modifiers.alt) * 2)
        + (u8::from(modifiers.control) * 4);
    let has_mod = mod_param > 1;
    let app_cursor = mode.contains(TermMode::APP_CURSOR);

    let cursor_key = |letter: char| -> Vec<u8> {
        if has_mod {
            format!("\x1b[1;{mod_param}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde_key = |code: u8| -> Vec<u8> {
        if has_mod {
            format!("\x1b[{code};{mod_param}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let ss3_or_mod_f = |letter: char| -> Vec<u8> {
        if has_mod {
            format!("\x1b[1;{mod_param}{letter}").into_bytes()
        } else {
            format!("\x1bO{letter}").into_bytes()
        }
    };

    Some(match key {
        "enter" => b"\r".to_vec(),
        "backspace" => vec![0x7f],
        "tab" => {
            if modifiers.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        "escape" => b"\x1b".to_vec(),
        "insert" => tilde_key(2),
        "delete" => tilde_key(3),
        "up" => cursor_key('A'),
        "down" => cursor_key('B'),
        "right" => cursor_key('C'),
        "left" => cursor_key('D'),
        "home" => cursor_key('H'),
        "end" => cursor_key('F'),
        "pageup" => tilde_key(5),
        "pagedown" => tilde_key(6),
        "f1" => ss3_or_mod_f('P'),
        "f2" => ss3_or_mod_f('Q'),
        "f3" => ss3_or_mod_f('R'),
        "f4" => ss3_or_mod_f('S'),
        "f5" => tilde_key(15),
        "f6" => tilde_key(17),
        "f7" => tilde_key(18),
        "f8" => tilde_key(19),
        "f9" => tilde_key(20),
        "f10" => tilde_key(21),
        "f11" => tilde_key(23),
        "f12" => tilde_key(24),
        _ => return None,
    })
}

/// 将剪贴板文本规范化为 PTY 粘贴字节(开启 `?2004h` 时自动包裹 Bracketed Paste)。
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if mode.contains(TermMode::BRACKETED_PASTE) {
        let mut out = Vec::with_capacity(normalized.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend_from_slice(normalized.as_bytes());
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_palette() -> TerminalPalette {
        TerminalPalette {
            bg: rgba8_hsla(0x121417FF),
            fg: rgba8_hsla(0xE4E6EBFF),
            cursor: rgba8_hsla(0xE4E6EBFF),
            cursor_text: rgba8_hsla(0x121417FF),
            selection_bg: gpui_kit::hsla(0.58, 0.70, 0.60, 0.28),
            ansi16: [
                0x000000FF, 0xCD3131FF, 0x0DBC79FF, 0xE5E510FF, 0x2472C8FF, 0xBC3FBCFF, 0x11A8CDFF,
                0xE5E5E5FF, 0x666666FF, 0xF14C4CFF, 0x23D18BFF, 0xF5F543FF, 0x3B8EEAFF, 0xD670D6FF,
                0x29B8DBFF, 0xFFFFFFFF,
            ],
        }
    }

    #[test]
    fn renders_sgr_cursor_positioning_and_cjk_wide_chars() {
        let mut emu = TerminalEmulator::new(40, 10, SCROLLBACK_HISTORY_INTERACTIVE);
        emu.feed(b"\x1b[2;3H\x1b[31m\xE4\xB8\xAD\x1b[38;2;10;20;30mA");
        let snapshot = emu.render_snapshot(&test_palette());
        assert_eq!(snapshot.cursor.point.line.0, 1);
        assert_eq!(snapshot.cursor.point.column.0, 5);

        let cjk = snapshot
            .cells
            .iter()
            .find(|cell| cell.row == 1 && cell.col == 2)
            .expect("CJK leading cell exists");
        assert_eq!(cjk.c, '中');
        assert!(cjk.flags.contains(Flags::WIDE_CHAR));

        let spacer = snapshot
            .cells
            .iter()
            .find(|cell| cell.row == 1 && cell.col == 3)
            .expect("CJK spacer cell exists");
        assert!(spacer.flags.contains(Flags::WIDE_CHAR_SPACER));

        let ascii = snapshot
            .cells
            .iter()
            .find(|cell| cell.row == 1 && cell.col == 4)
            .expect("following ASCII cell exists");
        assert_eq!(ascii.c, 'A');
    }

    #[test]
    fn drains_dsr_pty_write_response() {
        let mut emu = TerminalEmulator::new(80, 24, SCROLLBACK_HISTORY_INTERACTIVE);
        let writes = emu.feed(b"\x1b[6n");
        assert_eq!(writes, vec![b"\x1b[1;1R".to_vec()]);
        assert!(emu.feed(b"ok").is_empty());
    }

    #[test]
    fn resize_reports_only_on_change() {
        let mut emu = TerminalEmulator::new(80, 24, SCROLLBACK_HISTORY_INTERACTIVE);
        assert!(!emu.resize(80, 24));
        assert!(emu.resize(120, 32));
        assert_eq!(emu.size(), (120, 32));
        assert!(!emu.resize(120, 32));
    }

    #[test]
    fn keystroke_and_paste_respect_ime_and_modes() {
        let plain_a = Keystroke::parse("a").expect("parse a");
        assert_eq!(encode_keystroke(&plain_a, TermMode::empty()), None);

        let ctrl_d = Keystroke::parse("ctrl-d").expect("parse ctrl-d");
        assert_eq!(
            encode_keystroke(&ctrl_d, TermMode::empty()),
            Some(vec![0x04])
        );

        let alt_b = Keystroke::parse("alt-b").expect("parse alt-b");
        assert_eq!(
            encode_keystroke(&alt_b, TermMode::empty()),
            Some(b"\x1bb".to_vec())
        );

        let up = Keystroke::parse("up").expect("parse up");
        assert_eq!(
            encode_keystroke(&up, TermMode::empty()),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_keystroke(&up, TermMode::APP_CURSOR),
            Some(b"\x1bOA".to_vec())
        );

        assert_eq!(
            encode_paste("echo 1\necho 2", TermMode::empty()),
            b"echo 1\recho 2".to_vec()
        );
        assert_eq!(
            encode_paste("ls\r\npwd", TermMode::BRACKETED_PASTE),
            b"\x1b[200~ls\rpwd\x1b[201~".to_vec()
        );
    }

    #[test]
    fn conpty_24_row_insert_line_frames_misorder_when_resized_to_62_rows() {
        let mut stream = Vec::new();
        for i in 1..=23 {
            stream.extend_from_slice(format!("header-{i}\r\n").as_bytes());
        }
        stream.extend_from_slice(b"\x1b[24;1H\x1b[2LDownloaded-304\r\nBuilding 304/626");
        stream.extend_from_slice(b"\x1b[24;1H\x1b[2LCompiling-478\r\nBuilding 478/626");
        stream.extend_from_slice(b"\x1b[24;1H\x1b[2LCompiling-620\r\nBuilding 620/626");

        let palette = test_palette();
        let row_text = |snap: &TerminalRenderSnapshot, row: u16| -> String {
            let mut line = String::new();
            for cell in snap.cells.iter().filter(|c| c.row == row) {
                line.push(cell.c);
            }
            line
        };

        let mut wrong = TerminalEmulator::new(160, 62, SCROLLBACK_HISTORY_READONLY);
        wrong.feed(&stream);
        let wrong_snap = wrong.render_snapshot(&palette);
        let find_row = |snap: &TerminalRenderSnapshot, needle: &str| {
            (0..snap.rows as u16).find(|&r| row_text(snap, r).contains(needle))
        };
        let r620_wrong = find_row(&wrong_snap, "620/626").expect("620");
        let r478_wrong = find_row(&wrong_snap, "478/626").expect("478");
        let r304_wrong = find_row(&wrong_snap, "304/626").expect("304");
        assert!(
            r620_wrong < r478_wrong && r478_wrong < r304_wrong,
            "62-row mismatch reproduces exact screenshot inversion: 620@{r620_wrong}, 478@{r478_wrong}, 304@{r304_wrong}"
        );

        let mut fixed = TerminalEmulator::new(160, 24, SCROLLBACK_HISTORY_READONLY);
        fixed.feed(&stream);
        let mut fixed_snap = TerminalRenderSnapshot::with_cells(Vec::new());
        fixed.render_snapshot_into_viewport(&palette, 62, &mut fixed_snap);
        assert!(
            find_row(&fixed_snap, "620/626").is_some(),
            "24-row grid keeps latest 620/626 frame on screen"
        );
        assert!(
            find_row(&fixed_snap, "478/626").is_none()
                && find_row(&fixed_snap, "304/626").is_none(),
            "24-row grid must not wedge older ConPTY frames below row 24"
        );
        assert!(
            fixed_snap.extra_history > 0 && find_row(&fixed_snap, "header-1").is_some(),
            "tall viewport fills extra rows above active screen with real scrollback"
        );
        assert_eq!(fixed_snap.rows, 24 + fixed_snap.extra_history);
        let r_h1 = find_row(&fixed_snap, "header-1").expect("header-1 in scrollback");
        let r_620 = find_row(&fixed_snap, "620/626").expect("620/626 at bottom");
        assert!(
            r_h1 < r_620,
            "scrollback header-1 ({r_h1}) must precede 620/626 ({r_620})"
        );
        assert_eq!(
            fixed.viewport_point_with_extra(0, 0, fixed_snap.extra_history),
            Point::new(Line(-(fixed_snap.extra_history as i32)), Column(0)),
            "selection hit-testing maps top scrollback row accurately"
        );
    }

    #[test]
    fn pwsh_conpty_stale_24_row_frame_creates_blank_scrollback_while_matched_12_row_does_not() {
        let palette = test_palette();
        let make_pwsh_resize_frame = |rows: usize| {
            let mut buf = Vec::from(
                b"\x1b[?25l\x1b[2m\x1b[HPowerShell-rs 0.1.20\x1b[22m\x1b[K\x1b[36m\x1b[1m\r\nPS \x1b[mC:\\ws\x1b[32m\x1b[1m> \x1b[m\x1b[K".as_slice(),
            );
            for _ in 0..rows.saturating_sub(2) {
                buf.extend_from_slice(b"\r\n\x1b[K");
            }
            buf.extend_from_slice(b"\x1b[2;10H\x1b[?25h");
            buf
        };

        let row_text = |snap: &TerminalRenderSnapshot, row: u16| -> String {
            snap.cells
                .iter()
                .filter(|c| c.row == row)
                .map(|c| c.c)
                .collect()
        };

        // 复现: 12 行终端收到滞后的 24 行 ConPTY 重绘帧，尾部空行会把 banner/prompt 和空行一起顶进 scrollback。
        let mut stale = TerminalEmulator::new(120, 12, SCROLLBACK_HISTORY_INTERACTIVE);
        stale.feed(&make_pwsh_resize_frame(24));
        stale.feed(&make_pwsh_resize_frame(12));
        assert_eq!(stale.history_size(), 12);
        stale.scroll_display(6);
        assert_eq!(stale.display_offset(), 6);
        let stale_snap = stale.render_snapshot(&palette);
        assert!(
            (0..6).all(|r| row_text(&stale_snap, r).trim().is_empty()),
            "rows 0..6 should be blank scrollback lines"
        );
        assert!(row_text(&stale_snap, 6).contains("PowerShell-rs"));

        // 匹配尺寸: 以真实 12 行打开并重绘时，不会新增空行 scrollback。
        // 注: alacritty_terminal 0.26 的 clear_viewport 在全空屏收到 `\x1b[2J` 时会因
        // topmost_line()==0 算出 positions=1，固定多推 1 行空历史（上游已知行为）。
        let mut matched = TerminalEmulator::new(120, 12, SCROLLBACK_HISTORY_INTERACTIVE);
        matched.feed(b"\x1b[?25l\x1b[2J\x1b[m\x1b[2m\x1b[HPowerShell-rs 0.1.20\r\n\x1b[?25h\x1b[22m\x1b[36m\x1b[1mPS \x1b[mC:\\ws\x1b[32m\x1b[1m> \x1b[m\x1b[K");
        let after_startup = matched.history_size();
        assert_eq!(
            after_startup, 1,
            "alacritty_terminal 0.26 ED 2 on empty grid adds 1 line"
        );
        matched.feed(&make_pwsh_resize_frame(12));
        assert_eq!(
            matched.history_size(),
            after_startup,
            "matched 12-row ConPTY resize must not push extra blank scrollback lines"
        );
        let matched_snap = matched.render_snapshot(&palette);
        assert!(row_text(&matched_snap, 0).contains("PowerShell-rs"));

        // 无 `\x1b[2J` 时，匹配 12 行帧完全不产生 scrollback，也无法向上滚到空位置。
        let mut no_ed2 = TerminalEmulator::new(120, 12, SCROLLBACK_HISTORY_INTERACTIVE);
        no_ed2.feed(&make_pwsh_resize_frame(12));
        assert_eq!(no_ed2.history_size(), 0);
        no_ed2.scroll_display(10);
        assert_eq!(no_ed2.display_offset(), 0);
    }
}
