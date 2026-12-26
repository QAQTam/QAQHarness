
fn char_boundary_at(text: &str, target: usize) -> usize {
    text.char_indices()
        .nth(target)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

fn char_boundary_at_reverse(text: &str, target: usize) -> usize {
    let total = text.chars().count();
    char_boundary_at(text, total.saturating_sub(target))
}

pub(crate) fn char_truncate(text: &str, max_chars: u32) -> String {
    let total = text.chars().count() as u32;
    if total <= max_chars {
        return text.to_string();
    }
    let head_chars = (max_chars as f64 * 0.7).max(1.0) as usize;
    let tail_chars = (max_chars as f64 * 0.3).max(1.0) as usize;
    let head_end = char_boundary_at(text, head_chars);
    let tail_start = char_boundary_at_reverse(text, tail_chars);
    if head_end >= tail_start {
        let end = char_boundary_at(text, max_chars as usize);
        format!(
            "{}\n...[TRUNCATED: {max_chars}/{total} chars. Call exec again with a narrower command or a filtering pipeline.]",
            text.get(..end).expect("char boundary is a char boundary"),
        )
    } else {
        let tail = text
            .get(tail_start..)
            .expect("char boundary is a char boundary");
        format!(
            "{}\n\n...[TRUNCATED: {max_chars}/{total} chars, {} lines dropped. Call exec again with a narrower command or a filtering pipeline.]\n\n{}",
            text.get(..head_end)
                .expect("char boundary is a char boundary"),
            text.get(head_end..tail_start)
                .expect("char boundaries are char boundaries")
                .lines()
                .count(),
            tail.trim_start(),
        )
    }
}

pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']' | 'P' | '_' | '^') => {
                while let Some(next) = chars.next() {
                    if next == '\x07' {
                        break;
                    }
                    if next == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn collapse_cr_overwrites(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    if !normalized.contains('\r') {
        return normalized;
    }
    let mut out = String::with_capacity(normalized.len());
    for (idx, segment) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if segment.contains('\r') {
            let final_frame = segment.rsplit('\r').find(|part| !part.is_empty()).unwrap_or("");
            out.push_str(final_frame);
        } else {
            out.push_str(segment);
        }
    }
    out
}

const REFLOW_HOLD_CAP: usize = 32;

pub(crate) fn clean_pty_model_text(raw: &str, cols: u16) -> String {
    let (mut joined, tail) = rejoin_conpty_rows(raw, cols, None);
    joined.push_str(&tail);
    strip_ansi(&joined).replace("\r\n", "\n")
}

pub(crate) struct ConptyReflower {
    cols: u16,
    carry: String,

    last_char: Option<char>,
}

impl ConptyReflower {
    pub(crate) fn new(cols: u16) -> Self {
        Self {
            cols,
            carry: String::new(),
            last_char: None,
        }
    }

    pub(crate) fn feed(&mut self, raw: &str) -> String {
        if raw.is_empty() && self.carry.is_empty() {
            return String::new();
        }
        let combined = std::mem::take(&mut self.carry) + raw;
        let (mut out, hold) = rejoin_conpty_rows(&combined, self.cols, self.last_char);
        if hold.chars().count() > REFLOW_HOLD_CAP {

            out.push_str(&hold);
        } else {
            self.carry = hold;
        }
        if let Some(c) = out.chars().next_back() {
            self.last_char = Some(c);
        }
        out
    }

    pub(crate) fn finish(&mut self) -> String {
        std::mem::take(&mut self.carry)
    }
}

enum ReflowVerdict {

    Plain,

    Crlf { after: usize },

    WrapContinuation { after: usize },

    Hold,
}

fn rejoin_conpty_rows(input: &str, cols: u16, margin_before: Option<char>) -> (String, String) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'\r' {
            match bytes[i..].iter().position(|&b| b == b'\r') {
                Some(k) => {
                    out.push_str(input.get(i..i + k).expect("`i` 恒落在字符边界"));
                    i += k;
                }
                None => {
                    out.push_str(input.get(i..).expect("`i` 恒落在字符边界"));
                    i = bytes.len();
                }
            }
            continue;
        }
        match classify_reflow(input, i, cols, margin_before) {
            ReflowVerdict::Plain => {
                out.push('\r');
                i += 1;
            }
            ReflowVerdict::Crlf { after } => {
                out.push_str("\r\n");
                i = after;
            }
            ReflowVerdict::WrapContinuation { after } => i = after,
            ReflowVerdict::Hold => break,
        }
    }
    let tail = input.get(i..).expect("`i` 恒落在字符边界").to_owned();
    (out, tail)
}

fn classify_reflow(input: &str, p: usize, cols: u16, margin_before: Option<char>) -> ReflowVerdict {
    let bytes = input.as_bytes();
    if p + 1 >= bytes.len() {

        return ReflowVerdict::Hold;
    }
    if bytes[p + 1] != b'\n' {
        return ReflowVerdict::Plain;
    }
    let q = p + 2;
    if q >= bytes.len() {
        return ReflowVerdict::Hold;
    }
    if bytes[q] != 0x1b {
        return ReflowVerdict::Crlf { after: q };
    }
    if q + 1 >= bytes.len() {
        return ReflowVerdict::Hold;
    }
    if bytes[q + 1] != b'[' {
        return ReflowVerdict::Crlf { after: q };
    }

    let mut i = q + 2;
    let mut last_semi = None;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b';' {
            last_semi = Some(i);
            i += 1;
        } else if b.is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    if i >= bytes.len() {
        return ReflowVerdict::Hold;
    }
    if bytes[i] != b'H' {
        return ReflowVerdict::Crlf { after: q };
    }
    let col = match last_semi.and_then(|s| input.get(s + 1..i)) {
        Some(digits) => match digits.parse::<u16>() {
            Ok(v) => v,
            Err(_) => return ReflowVerdict::Crlf { after: q },
        },
        None => return ReflowVerdict::Crlf { after: q },
    };
    if col != cols {
        return ReflowVerdict::Crlf { after: q };
    }
    let h_end = i + 1;

    let dup = match input.get(h_end..).and_then(|s| s.chars().next()) {
        Some(c) => c,
        None => return ReflowVerdict::Hold,
    };

    let margin = if p == 0 {
        margin_before
    } else {

        let mut start = p - 1;
        while start > 0 && !input.is_char_boundary(start) {
            start -= 1;
        }
        input.get(start..p).and_then(|s| s.chars().next_back())
    };
    if margin == Some(dup) {
        ReflowVerdict::WrapContinuation {
            after: h_end + dup.len_utf8(),
        }
    } else {
        ReflowVerdict::Crlf { after: q }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConptyReflower, clean_pty_model_text, collapse_cr_overwrites, strip_ansi};

    #[test]
    fn strip_ansi_removes_conpty_control_frames() {
        let leaked = "\u{1b}[?9001h\u{1b}[?1004h\u{1b}[m\u{1b}]0;C:\\pwsh.exe\u{7}\u{1b}[?25h\
                      \u{1b}[32m\u{1b}[1mMode\u{1b}[m \u{1b}[4;1Htext\u{1b}[7mHILITE\u{1b}[0m\u{1b}[?25l\u{1b}[?9001l\u{1b}[?1004l";
        assert_eq!(strip_ansi(leaked), "Mode textHILITE");
    }

    #[test]
    fn clean_pty_model_text_rejoins_conpty_wrap_signature() {
        let logical = format!("{}M{}", "x".repeat(79), "y".repeat(21));
        let conpty = format!("{}M\r\n\x1b[23;80HM{}", "x".repeat(79), "y".repeat(21));
        let cleaned = clean_pty_model_text(&conpty, 80);
        assert_eq!(cleaned, logical, "逻辑行必须还原: {cleaned:?}");
    }

    #[test]
    fn conpty_reflower_rejoins_across_read_boundaries() {
        let mut rf = ConptyReflower::new(80);
        let a = rf.feed("abcM\r");
        let b = rf.feed("\n\x1b[23;80H");
        let c = rf.feed("Mdef");
        let d = rf.finish();
        assert_eq!(format!("{a}{b}{c}{d}"), "abcMdef");
        assert!(rf.finish().is_empty(), "finish 必须幂等");
    }

    #[test]
    fn clean_pty_model_text_passthrough_and_newline_normalize() {
        assert_eq!(clean_pty_model_text("a\r\nb", 80), "a\nb");

        assert_eq!(clean_pty_model_text("a\r\n\x1b[10;5Hb", 80), "a\nb");

        assert_eq!(clean_pty_model_text("abc\r\n\x1b[23;80HX", 80), "abc\nX");
    }

    #[test]
    fn collapse_cr_overwrites_keeps_final_progress_frame_per_line() {
        let input = "start\r\n10%\r20%\r30%\rDone!\r\nend";
        assert_eq!(collapse_cr_overwrites(input), "start\nDone!\nend");
        assert_eq!(collapse_cr_overwrites("plain\nlines"), "plain\nlines");
    }
}
