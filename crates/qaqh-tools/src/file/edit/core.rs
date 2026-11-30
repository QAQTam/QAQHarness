
use crate::file::file_shared::LineIndex;
pub(crate) use crate::file::match_diag::{
    MIN_DIAGNOSTIC_SIMILARITY, NearestMatch, nearest_match_in_text, render_diff_block,
};

#[derive(Debug)]
pub(crate) struct ReplaceOutcome {
    pub(crate) edited: String,

    pub(crate) replaced: usize,

    pub(crate) lines: Vec<usize>,

    pub(crate) shifts: Vec<(usize, i64)>,

    pub(crate) matches: Vec<(usize, usize)>,
}

#[derive(Debug)]
pub(crate) enum ReplaceError {
    NotFound {
        nearest: Option<NearestMatch>,
    },
    Ambiguous {
        total: usize,
        occurrences: Vec<Occurrence>,
    },
}

#[derive(Debug)]
pub(crate) struct Occurrence {
    pub(crate) line: usize,
    pub(crate) context: String,
}

pub(crate) fn find_occurrences(haystack: &str, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    while from <= haystack.len() {
        let Some(rel) = haystack.get(from..).and_then(|rest| rest.find(needle)) else {
            break;
        };
        let pos = from + rel;
        out.push(pos);
        let Some(ch) = haystack.get(pos..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        from = pos + ch.len_utf8();
    }
    out
}

pub(crate) fn run_replace(
    content: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<ReplaceOutcome, ReplaceError> {
    let positions = find_occurrences(content, old);
    if positions.is_empty() {
        return Err(ReplaceError::NotFound {
            nearest: nearest_match(content, old),
        });
    }
    if positions.len() > 1 && !replace_all {
        return Err(ReplaceError::Ambiguous {
            total: positions.len(),
            occurrences: positions
                .iter()
                .take(3)
                .map(|&pos| occurrence(content, pos, old))
                .collect(),
        });
    }

    let (old, new) =
        if new.is_empty() && !old.ends_with('\n') && content.contains(&format!("{old}\n")) {
            (&*format!("{old}\n"), new)
        } else {
            (old, new)
        };
    let targets = if replace_all {
        non_overlapping_occurrences(content, old)
    } else {
        vec![positions[0]]
    };
    Ok(apply_all(content, old, new, &targets))
}

fn non_overlapping_occurrences(haystack: &str, needle: &str) -> Vec<usize> {
    haystack.match_indices(needle).map(|(i, _)| i).collect()
}

fn apply_all(content: &str, old: &str, new: &str, positions: &[usize]) -> ReplaceOutcome {
    let index = LineIndex::new(content);
    let extra = new.len().saturating_sub(old.len());
    let mut edited = String::with_capacity(content.len() + extra * positions.len());
    let mut cursor = 0usize;
    let mut lines = Vec::with_capacity(positions.len());
    let mut shifts = Vec::with_capacity(positions.len());
    let mut matches = Vec::with_capacity(positions.len());
    let removed_lf = count_lf(old) as i64;
    let added_lf = count_lf(new) as i64;
    for &start in positions {
        let end = start + old.len();
        edited.push_str(content.get(cursor..start).unwrap_or_default());
        edited.push_str(new);
        cursor = end;
        matches.push((start, end));
        let line = index.line_of_byte(start);
        lines.push(line);
        shifts.push((line, added_lf - removed_lf));
    }
    edited.push_str(content.get(cursor..).unwrap_or_default());
    ReplaceOutcome {
        edited,
        replaced: positions.len(),
        lines,
        shifts,
        matches,
    }
}

pub(crate) fn count_lf(text: &str) -> usize {
    text.bytes().filter(|&b| b == b'\n').count()
}

fn occurrence(content: &str, pos: usize, old: &str) -> Occurrence {
    let index = LineIndex::new(content);
    let line = index.line_of_byte(pos);
    let lines = index.lines();
    let matched_lines = count_lf(old) + 1;
    let start_idx = (line - 1).saturating_sub(2);
    let end_idx = ((line - 1) + matched_lines + 2).min(lines.len());
    let context = lines[start_idx..end_idx]
        .iter()
        .enumerate()
        .map(|(i, l)| format!("L{}: {l}", start_idx + i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    Occurrence { line, context }
}

pub(crate) fn nearest_match(content: &str, old: &str) -> Option<NearestMatch> {
    nearest_match_in_text(content, old, MIN_DIAGNOSTIC_SIMILARITY)
}

pub(crate) fn render_not_found(path: &str, old: &str, nearest: Option<&NearestMatch>) -> String {
    let mut out =
        format!("[ERROR] edit {path}\n  not_found: old_string was not found in the file.\n");
    if let Some(n) = nearest {
        out.push_str(&render_diff_block("old_string", old, n, "  "));
    } else {
        out.push_str("  no similar region found; re-read the file with read.\n");
    }
    out
}

pub(crate) fn render_ambiguous(path: &str, total: usize, occurrences: &[Occurrence]) -> String {
    let mut out = format!(
        "[ERROR] edit {path}\n  AMBIGUOUS_MATCH: old_string matches {total} locations. To replace only one occurrence, extend 'old_string' with surrounding lines so it matches exactly one; to replace all, set replace_all=true.\n"
    );
    for (i, occ) in occurrences.iter().enumerate() {
        out.push_str(&format!("  occurrence #{} at L{}:\n", i + 1, occ.line));
        for line in occ.context.lines() {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
    if total > occurrences.len() {
        out.push_str(&format!(
            "  ... and {} more occurrence(s)\n",
            total - occurrences.len()
        ));
    }
    out
}

pub(crate) const SNIPPET_RADIUS: usize = 3;

pub(crate) fn render_success_snippet(edited: &str, start_line: usize, new_lf: &str) -> String {
    let index = LineIndex::new(edited);
    let lines = index.lines();
    if lines.is_empty() {
        return String::new();
    }
    let start0 = start_line.saturating_sub(1).min(lines.len() - 1);
    let inserted = count_lf(new_lf) + 1;
    let lo = start0.saturating_sub(SNIPPET_RADIUS);
    let hi = (start0 + inserted + SNIPPET_RADIUS)
        .min(lines.len())
        .max(lo + 1);
    (lo..hi)
        .map(|i| format!("L{}: {}", i + 1, lines[i]))
        .collect::<Vec<_>>()
        .join("\n")
}
