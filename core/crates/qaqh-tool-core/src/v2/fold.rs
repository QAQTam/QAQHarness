use super::artifact::{Continuation, FileOp};

const CONTINUATION_RESERVE_CHARS: usize = 160;
const PREVIEW_DIFF_MAX_CHARS: usize = 4_000;
const MAX_HUNK_HEADERS: usize = 6;

pub(crate) fn fold_text(
    text: &str,
    budget: usize,
    next: impl FnOnce(u64) -> Continuation,
) -> (String, Option<Continuation>) {
    if text.chars().count() <= budget {
        return (text.to_owned(), None);
    }
    let visible: String = text.chars().take(budget).collect();
    let offset_line = visible.matches('\n').count() as u64 + 1;
    (visible, Some(next(offset_line)))
}

pub(crate) fn fold_file_read(
    tool_name: &str,
    path: &str,
    text: &str,
    budget: usize,
    line_count: Option<u64>,
) -> (String, Option<Continuation>) {
    if text.chars().count() <= budget {
        return (text.to_owned(), None);
    }
    let body_budget = budget
        .saturating_sub(CONTINUATION_RESERVE_CHARS)
        .max(budget / 2);
    let cut_byte = text
        .char_indices()
        .nth(body_budget)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    let slice = &text[..cut_byte];
    let visible = match slice.rfind('\n') {
        Some(nl) if nl > 0 => &slice[..nl],
        _ => slice,
    };
    let last_line = parse_last_numbered_line(visible)
        .unwrap_or_else(|| visible.lines().count().max(1) as u64);
    let next_line = last_line.saturating_add(1);
    let notice = match line_count {
        Some(total) => format!(
            "\n[truncated at line {last_line}/{total}; call {tool_name}(path=\"{path}\", start_line={next_line}) to continue]"
        ),
        None => format!(
            "\n[truncated at line {last_line}; call {tool_name}(path=\"{path}\", start_line={next_line}) to continue]"
        ),
    };
    (
        format!("{visible}{notice}"),
        Some(Continuation::ReadPath {
            path: path.to_owned(),
            offset_line: next_line,
        }),
    )
}

fn parse_last_numbered_line(text: &str) -> Option<u64> {
    let last = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let rest = last.strip_prefix('L')?;
    let (digits, _) = rest.split_once(':')?;
    digits.parse::<u64>().ok()
}

pub(crate) fn project_mutation_diff(
    op: FileOp,
    path: &str,
    diff: &str,
    budget: usize,
) -> (String, Option<Continuation>) {
    if op != FileOp::Preview && is_unified_diff(diff) {
        return (summarize_unified_diff_hunks(diff), None);
    }
    let effective_budget = if op == FileOp::Preview {
        budget.min(PREVIEW_DIFF_MAX_CHARS)
    } else {
        budget
    };
    fold_text(diff, effective_budget, |_| Continuation::ReadPath {
        path: path.to_owned(),
        offset_line: 1,
    })
}

fn is_unified_diff(text: &str) -> bool {
    text.starts_with("--- ") || text.contains("\n@@ ")
}

fn summarize_unified_diff_hunks(diff: &str) -> String {
    let all_hunks: Vec<String> = diff
        .lines()
        .filter(|line| line.starts_with("@@ "))
        .map(|line| {
            if let Some(end) = line[3..].find(" @@") {
                line[..3 + end + 3].to_string()
            } else {
                line.chars().take(48).collect()
            }
        })
        .collect();
    if all_hunks.is_empty() {
        return String::new();
    }
    if all_hunks.len() <= MAX_HUNK_HEADERS {
        format!("hunks: {}", all_hunks.join(", "))
    } else {
        let head = all_hunks[..MAX_HUNK_HEADERS].join(", ");
        let extra = all_hunks.len() - MAX_HUNK_HEADERS;
        format!("hunks: {head} (+{extra} more)")
    }
}

fn is_spill_gate_notice(text: &str) -> bool {
    text.starts_with("[exec 模型面泄洪") || text.starts_with("[exec 模型面抑制")
}

fn peel_upstream_truncated_header(text: &str) -> (Option<&str>, &str) {
    if !text.starts_with("[truncated: ") {
        return (None, text);
    }
    let Some((first, rest)) = text.split_once('\n') else {
        return (None, text);
    };
    let Some(inner) = first
        .strip_prefix("[truncated: ")
        .and_then(|s| s.strip_suffix(']'))
    else {
        return (None, text);
    };
    let cleaned = inner
        .strip_suffix(" omitted earlier")
        .or_else(|| inner.strip_suffix(" omitted"))
        .unwrap_or(inner);
    (Some(cleaned), rest)
}

fn slice_head_lines(text: &str, max_chars: usize) -> &str {
    let Some((cut_byte, next_ch)) = text.char_indices().nth(max_chars) else {
        return text;
    };
    if next_ch == '\n' {
        return &text[..cut_byte];
    }
    let slice = &text[..cut_byte];
    if let Some(nl) = slice.rfind('\n') {
        if slice[..nl].chars().count() >= max_chars / 2 {
            return &slice[..nl];
        }
    }
    slice
}

fn slice_tail_lines(text: &str, max_chars: usize) -> &str {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text;
    }
    let skip = total_chars - max_chars;
    let start_byte = text
        .char_indices()
        .nth(skip)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let starts_on_boundary = start_byte == 0 || text.as_bytes()[start_byte - 1] == b'\n';
    let slice = &text[start_byte..];
    if starts_on_boundary {
        return slice;
    }
    if let Some(nl) = slice.find('\n') {
        let after = &slice[nl + 1..];
        if after.chars().count() >= max_chars / 2 {
            return after;
        }
    }
    slice
}

pub(crate) fn fold_exec_output(
    text: &str,
    exit_code: Option<i32>,
    yielded: bool,
    budget: usize,
    log_path: Option<&str>,
) -> (String, Option<Continuation>) {
    const EXEC_YIELDED_MAX_CHARS: usize = 2_000;
    const EXEC_OK_MAX_CHARS: usize = 4_000;
    const EXEC_FAIL_MAX_CHARS: usize = 6_000;

    let continuation = log_path.map(|path| Continuation::ReadPath {
        path: path.to_owned(),
        offset_line: 1,
    });
    if is_spill_gate_notice(text) {
        return (text.to_owned(), continuation);
    }

    let (cap, tail_only) = if yielded {
        (budget.min(EXEC_YIELDED_MAX_CHARS), true)
    } else if exit_code == Some(0) {
        (budget.min(EXEC_OK_MAX_CHARS), true)
    } else {
        (budget.min(EXEC_FAIL_MAX_CHARS), false)
    };

    let total_chars = text.chars().count();
    if total_chars <= cap {
        return (text.to_owned(), None);
    }

    if cap == 0 {
        return (String::new(), continuation);
    }

    let (upstream_note, body_text) = peel_upstream_truncated_header(text);
    let earlier_suffix = match upstream_note {
        Some(note) => format!(" + {note} earlier"),
        None => String::new(),
    };
    let log_suffix = match log_path {
        Some(path) => format!("; full log: {path} — use grep/read to inspect"),
        None => String::new(),
    };
    let body_total_chars = body_text.chars().count();
    let body_total_lines = body_text.lines().count();

    if tail_only {
        let probe = format!(
            "[truncated: {body_total_chars} chars{earlier_suffix} / {body_total_lines} lines omitted; showing tail{log_suffix}]\n"
        );
        let probe_chars = probe.chars().count();
        let tail_budget = cap.saturating_sub(probe_chars);
        let tail = slice_tail_lines(body_text, tail_budget);
        let kept_chars = tail.chars().count();
        let omitted_chars = body_total_chars.saturating_sub(kept_chars);
        let omitted_end = body_text.len().saturating_sub(tail.len());
        let omitted_lines = body_text
            .get(..omitted_end)
            .map(|omitted| omitted.matches('\n').count())
            .unwrap_or(0);
        let header = format!(
            "[truncated: {omitted_chars} chars{earlier_suffix} / {omitted_lines} lines omitted; showing tail{log_suffix}]\n"
        );
        return (format!("{header}{tail}"), continuation);
    }

    let probe = format!(
        "\n\n[truncated: {body_total_chars} chars{earlier_suffix} / {body_total_lines} lines omitted; showing head+tail{log_suffix}]\n\n"
    );
    let probe_chars = probe.chars().count();
    if cap <= probe_chars + 8 {
        let tail = slice_tail_lines(body_text, cap);
        return (tail.to_owned(), continuation);
    }
    let available = cap - probe_chars;
    let head_budget = available * 3 / 10;
    let tail_budget = available - head_budget;
    let head = slice_head_lines(body_text, head_budget);
    let tail = slice_tail_lines(body_text, tail_budget);
    let omitted_chars =
        body_total_chars.saturating_sub(head.chars().count() + tail.chars().count());
    let omitted_start = head.len();
    let omitted_end = body_text.len().saturating_sub(tail.len());
    let omitted_lines = if omitted_end > omitted_start {
        body_text
            .get(omitted_start..omitted_end)
            .map(|mid| mid.matches('\n').count())
            .unwrap_or(0)
    } else {
        0
    };
    let marker = format!(
        "\n\n[truncated: {omitted_chars} chars{earlier_suffix} / {omitted_lines} lines omitted; showing head+tail{log_suffix}]\n\n"
    );
    (format!("{head}{marker}{tail}"), continuation)
}
