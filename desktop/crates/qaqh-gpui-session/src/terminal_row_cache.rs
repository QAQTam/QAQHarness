//! 虚拟终端行级 `ShapedLine` 缓存（独立子模块，避免膨胀 `terminal_view.rs`）。
//!
//! 解决高刷终端场景（`cargo build` 进度条、日志滚屏、光标闪烁）的最大 CPU 热点：
//! - 每行单元格按 `(col, c, fg, flags)` 算 64-bit 行指纹（~20 ns/行），命中 `S3FifoCache`
//!   直接 `Arc::clone` 复用已塑形的 `ShapedLine`，零 HarfBuzz/CoreText 调用、零 `String` 分配；
//! - `CachedRowRun` 只存列偏移 `start_col`，绘制时动态加 `draw_ox`/`oy`，因此横/纵滚动亦能命中缓存；
//! - 字号变化或终端 reset 时自动清空；条目帽 256 行（约 5 屏），长程内存严格有界。

use std::sync::Arc;

use alacritty_terminal::term::cell::Flags;
use gpui_kit::{
    Font, FontStyle, FontWeight, Hsla, Pixels, ShapedLine, SharedString, StrikethroughStyle,
    TextRun, UnderlineStyle, Window, px,
};
use qaqh_gpui_render::s3fifo::S3FifoCache;

use crate::terminal::RenderCell;

/// 缓存行数上限（约 5 屏 48 行视口），严格封顶防长程内存滞留。
const MAX_CACHED_ROWS: usize = 256;
/// 缓存逻辑字节预算（按行数折算上限，由条数帽主导）。
const MAX_CACHED_ROW_BYTES: usize = 4 * 1024 * 1024;

/// 行内单段已塑形文本（列锚定，与视口滚动解耦）。
pub(crate) struct CachedRowRun {
    pub start_col: u16,
    pub line: ShapedLine,
}

/// 一帧中某可见行引用的已塑形片段集合。
pub(crate) struct RowRunsAt {
    pub row: u16,
    pub runs: Arc<[CachedRowRun]>,
}

/// 单终端实体的行级塑形缓存。
pub(crate) struct TerminalRowCache {
    font_size_bits: u32,
    cache: S3FifoCache<u64, Arc<[CachedRowRun]>>,
}

impl Default for TerminalRowCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalRowCache {
    pub(crate) fn new() -> Self {
        Self {
            font_size_bits: 0,
            cache: S3FifoCache::new(MAX_CACHED_ROW_BYTES, MAX_CACHED_ROWS),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.font_size_bits = 0;
        self.cache = S3FifoCache::new(MAX_CACHED_ROW_BYTES, MAX_CACHED_ROWS);
    }

    /// 按行聚合可见单元格并命中/填充行级 `ShapedLine` 缓存，同时顺带抽出光标格字符。
    pub(crate) fn shape_viewport(
        &mut self,
        cells: &[RenderCell],
        font_size: Pixels,
        font_size_bits: u32,
        cursor_row_i32: i32,
        cursor_col: usize,
        window: &mut Window,
    ) -> (Vec<RowRunsAt>, Option<(char, Flags)>) {
        if self.font_size_bits != font_size_bits {
            self.clear();
            self.font_size_bits = font_size_bits;
        }

        let mut out = Vec::with_capacity(64);
        let mut cursor_cell: Option<(char, Flags)> = None;
        let mut idx = 0usize;

        while idx < cells.len() {
            let row = cells[idx].row;
            let row_start = idx;
            while idx < cells.len() && cells[idx].row == row {
                let cell = &cells[idx];
                if i32::from(row) == cursor_row_i32 && usize::from(cell.col) == cursor_col {
                    cursor_cell = Some((cell.c, cell.flags));
                }
                idx += 1;
            }
            let row_slice = &cells[row_start..idx];
            let key = row_fingerprint(row_slice);
            if let Some(cached) = self.cache.get(&key).cloned() {
                if !cached.is_empty() {
                    out.push(RowRunsAt { row, runs: cached });
                }
                continue;
            }

            let shaped = shape_single_row(row_slice, font_size, window);
            let approx_bytes = shaped.len().saturating_mul(128).max(64);
            let arc: Arc<[CachedRowRun]> = Arc::from(shaped.into_boxed_slice());
            self.cache.insert(key, Arc::clone(&arc), approx_bytes);
            if !arc.is_empty() {
                out.push(RowRunsAt { row, runs: arc });
            }
        }

        (out, cursor_cell)
    }
}

/// 高速 64-bit 行内容指纹：混合每格列号、字符、前景色位与样式标志（仅依赖文本外观，不含选区/行号）。
#[inline]
pub(crate) fn row_fingerprint(row_cells: &[RenderCell]) -> u64 {
    const K1: u64 = 0x9e37_79b9_7f4a_7c15;
    const K2: u64 = 0xbf58_476d_1ce4_e5b9;
    let mut h = (row_cells.len() as u64).wrapping_mul(K1);
    for cell in row_cells {
        let a = (u64::from(cell.col) << 48)
            | (u64::from(cell.flags.bits()) << 32)
            | u64::from(cell.c as u32);
        let b = (u64::from(cell.fg.h.to_bits()) << 32) | u64::from(cell.fg.s.to_bits());
        let c = (u64::from(cell.fg.l.to_bits()) << 32) | u64::from(cell.fg.a.to_bits());
        h = (h ^ a).wrapping_mul(K1).rotate_left(23);
        h = (h ^ b).wrapping_mul(K2).rotate_left(29);
        h = (h ^ c).wrapping_mul(K1).rotate_left(17);
    }
    h ^ (h >> 31)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RunStyleKey {
    fg_key: (u32, u32, u32, u32),
    bold: bool,
    italic: bool,
    underline: bool,
    undercurl: bool,
    strikeout: bool,
}

impl RunStyleKey {
    #[inline]
    fn from_cell(fg: Hsla, flags: Flags) -> Self {
        Self {
            fg_key: (
                fg.h.to_bits(),
                fg.s.to_bits(),
                fg.l.to_bits(),
                fg.a.to_bits(),
            ),
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            undercurl: flags.contains(Flags::UNDERCURL),
            strikeout: flags.contains(Flags::STRIKEOUT),
        }
    }
}

fn mono_font(weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family: qaqh_gpui_kit::fonts::mono_font_family(),
        features: Default::default(),
        fallbacks: qaqh_gpui_kit::fonts::mono_font_fallbacks(),
        weight,
        style,
    }
}

pub(crate) fn build_text_run(len: usize, fg: Hsla, flags: Flags) -> TextRun {
    let weight = if flags.contains(Flags::BOLD) {
        FontWeight::BOLD
    } else {
        FontWeight::NORMAL
    };
    let style = if flags.contains(Flags::ITALIC) {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    };
    let underline = flags
        .intersects(Flags::ALL_UNDERLINES)
        .then_some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(fg),
            wavy: flags.contains(Flags::UNDERCURL),
        });
    let strikethrough = flags
        .contains(Flags::STRIKEOUT)
        .then_some(StrikethroughStyle {
            thickness: px(1.0),
            color: Some(fg),
        });
    TextRun {
        len,
        font: mono_font(weight, style),
        color: fg,
        background_color: None,
        underline,
        strikethrough,
    }
}

fn shape_single_row(
    row_cells: &[RenderCell],
    font_size: Pixels,
    window: &mut Window,
) -> Vec<CachedRowRun> {
    struct PendingAscii {
        start_col: u16,
        next_col: u16,
        text: String,
        fg: Hsla,
        flags: Flags,
        key: RunStyleKey,
    }

    let mut runs = Vec::new();
    let mut pending: Option<PendingAscii> = None;
    let flush_ascii = |out: &mut Vec<CachedRowRun>,
                       item: Option<PendingAscii>,
                       win: &mut Window| {
        if let Some(p) = item
            && !p.text.is_empty()
        {
            let run = build_text_run(p.text.len(), p.fg, p.flags);
            let shaped =
                win.text_system()
                    .shape_line(SharedString::from(p.text), font_size, &[run], None);
            out.push(CachedRowRun {
                start_col: p.start_col,
                line: shaped,
            });
        }
    };

    for cell in row_cells {
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            flush_ascii(&mut runs, pending.take(), window);
            continue;
        }
        let has_decoration = cell
            .flags
            .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        if cell.c == ' ' && !has_decoration {
            flush_ascii(&mut runs, pending.take(), window);
            continue;
        }
        if cell.c.is_ascii() && !cell.flags.contains(Flags::WIDE_CHAR) {
            let key = RunStyleKey::from_cell(cell.fg, cell.flags);
            match pending.as_mut() {
                Some(p) if p.next_col == cell.col && p.key == key => {
                    p.text.push(cell.c);
                    p.next_col = p.next_col.saturating_add(1);
                }
                _ => {
                    flush_ascii(&mut runs, pending.take(), window);
                    let mut text = String::with_capacity(16);
                    text.push(cell.c);
                    pending = Some(PendingAscii {
                        start_col: cell.col,
                        next_col: cell.col.saturating_add(1),
                        text,
                        fg: cell.fg,
                        flags: cell.flags,
                        key,
                    });
                }
            }
        } else {
            flush_ascii(&mut runs, pending.take(), window);
            let mut text = String::with_capacity(4);
            text.push(cell.c);
            let run = build_text_run(text.len(), cell.fg, cell.flags);
            let shaped =
                window
                    .text_system()
                    .shape_line(SharedString::from(text), font_size, &[run], None);
            runs.push(CachedRowRun {
                start_col: cell.col,
                line: shaped,
            });
        }
    }
    flush_ascii(&mut runs, pending.take(), window);
    runs
}

#[cfg(test)]
mod tests {
    use super::row_fingerprint;
    use crate::terminal::RenderCell;
    use alacritty_terminal::term::cell::Flags;
    use gpui_kit::hsla;

    #[test]
    fn row_fingerprint_is_position_and_style_sensitive_but_row_index_agnostic() {
        let fg = hsla(0.5, 0.5, 0.5, 1.0);
        let r0 = [RenderCell {
            col: 0,
            row: 0,
            c: 'A',
            flags: Flags::empty(),
            selected: false,
            fg,
            bg: None,
        }];
        let r5 = [RenderCell { row: 5, ..r0[0] }];
        let r_bold = [RenderCell {
            flags: Flags::BOLD,
            ..r0[0]
        }];
        assert_eq!(
            row_fingerprint(&r0),
            row_fingerprint(&r5),
            "滚屏换号不破坏行缓存命中"
        );
        assert_ne!(
            row_fingerprint(&r0),
            row_fingerprint(&r_bold),
            "样式变化必须失效"
        );
    }
}
