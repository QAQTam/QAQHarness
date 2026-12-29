//! 工具行文本：真实路径留在字符串里，只在行宽不够时才省略。
//! 含路径的折叠标题从开头省略，保住路径尾部；展开明细在分隔符处换行。

use gpui_kit::prelude::*;
use gpui_kit::{Div, SharedString, div};

pub(crate) fn collapsed_title(title: String) -> Div {
    let path_like = title.contains('\\') || title.contains('/');
    let row = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap();
    let row = if path_like {
        row.text_ellipsis_start()
    } else {
        row.text_ellipsis()
    };
    row.child(SharedString::from(title))
}

pub(crate) fn detail_value(value: String) -> Div {
    if !(value.contains('\\') || value.contains('/')) {
        return div()
            .flex_1()
            .min_w_0()
            .truncate()
            .child(SharedString::from(value));
    }
    div()
        .flex_1()
        .min_w_0()
        .whitespace_normal()
        .child(SharedString::from(break_after_separators(&value)))
}

fn break_after_separators(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + value.len() / 8);
    for ch in value.chars() {
        out.push(ch);
        if ch == '/' || ch == '\\' {
            out.push('\u{200b}');
        }
    }
    out
}
