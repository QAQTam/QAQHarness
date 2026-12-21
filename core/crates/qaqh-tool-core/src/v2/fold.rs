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
            "\n[truncated at line {last_line}/{total}; call read(path=\"{path}\", start_line={next_line}) to continue]"
        ),
        None => format!(
            "\n[truncated at line {last_line}; call read(path=\"{path}\", start_line={next_line}) to continue]"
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

    let continuation = log_path.map(|path| Continuation::ReadPath {
        path: path.to_owned(),
        offset_line: 1,
    });
    if cap == 0 {
        return (String::new(), continuation);
    }

    let log_suffix = match log_path {
        Some(path) => format!("; full log: {path} — use grep/read to inspect"),
        None => String::new(),
    };
    let total_lines = text.lines().count();

    if tail_only {
        let probe = format!(
            "[truncated: {total_chars} chars / {total_lines} lines omitted; showing tail{log_suffix}]\n"
        );
        let probe_chars = probe.chars().count();
        let tail_budget = cap.saturating_sub(probe_chars);
        let raw_tail: String = text
            .chars()
            .skip(total_chars.saturating_sub(tail_budget))
            .collect();
        let kept_chars = raw_tail.chars().count();
        let omitted_chars = total_chars.saturating_sub(kept_chars);
        let omitted_lines = text
            .get(..text.len().saturating_sub(raw_tail.len()))
            .map(|head| head.matches('\n').count())
            .unwrap_or(0);
        let header = format!(
            "[truncated: {omitted_chars} chars / {omitted_lines} lines omitted; showing tail{log_suffix}]\n"
        );
        return (format!("{header}{raw_tail}"), continuation);
    }

    let probe = format!(
        "\n\n[truncated: {total_chars} chars / {total_lines} lines omitted; showing head+tail{log_suffix}]\n\n"
    );
    let probe_chars = probe.chars().count();
    if cap <= probe_chars + 8 {
        let tail: String = text.chars().skip(total_chars.saturating_sub(cap)).collect();
        return (tail, continuation);
    }
    let available = cap - probe_chars;
    let head_chars = available * 3 / 10;
    let tail_chars = available - head_chars;
    let omitted_chars = total_chars.saturating_sub(head_chars + tail_chars);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text.chars().skip(total_chars - tail_chars).collect();
    let omitted_lines = total_lines
        .saturating_sub(head.lines().count())
        .saturating_sub(tail.lines().count());
    let marker = format!(
        "\n\n[truncated: {omitted_chars} chars / {omitted_lines} lines omitted; showing head+tail{log_suffix}]\n\n"
    );
    (format!("{head}{marker}{tail}"), continuation)
}
