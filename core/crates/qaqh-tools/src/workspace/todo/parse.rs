
use crate::workspace::json_err_string;

use super::model::{TodoItem, TodoStatus, TodoStore};

pub(crate) const MAX_LIST_ITEMS: usize = 20;

fn status_of_marker(marker: &str) -> Option<TodoStatus> {
    match marker {
        " " => Some(TodoStatus::Pending),
        "~" => Some(TodoStatus::InProgress),
        "x" | "X" => Some(TodoStatus::Completed),
        "-" => Some(TodoStatus::Cancelled),
        _ => None,
    }
}

fn status_name(status: &TodoStatus) -> &'static str {
    match status {
        TodoStatus::Pending => "[ ]",
        TodoStatus::InProgress => "[~]",
        TodoStatus::Completed => "[x]",
        TodoStatus::Cancelled => "[-]",
    }
}

fn parse_line(line: &str, line_no: usize, id: String) -> Result<TodoItem, String> {
    let invalid = |reason: String| {
        Err(json_err_string(
            "invalid_input",
            format!("todo list line {line_no}: {reason}"),
            "Expected `- [ ]|~|x|- title [| description [| evidence]]`.",
        ))
    };

    let body = line.trim_start();
    let body = match body.strip_prefix("- ") {
        Some(rest) => rest.trim_start(),
        None => body,
    };

    let inner = match body.strip_prefix('[') {
        Some(inner) => inner,
        None => return invalid("missing status marker `[ ]`".into()),
    };
    let (marker, rest) = match inner.split_once(']') {
        Some((marker, rest)) => (marker, rest),
        None => return invalid("missing status marker `]`".into()),
    };
    let Some(status) = status_of_marker(marker) else {
        return invalid(format!(
            "unknown status marker `[{marker}]` (use [ ] [~] [x] [-])"
        ));
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return invalid("title is required".into());
    }
    let mut fields = rest.split('|');
    let title = fields.next().unwrap_or_default().trim().to_string();
    if title.is_empty() {
        return invalid("title is required".into());
    }
    if title.chars().count() > 100 {
        return invalid("title max 100 chars".into());
    }
    let description = fields.next().map(str::trim).unwrap_or_default().to_string();
    if description.chars().count() > 200 {
        return invalid("description max 200 chars".into());
    }
    let evidence = fields
        .next()
        .map(str::trim)
        .filter(|evidence| !evidence.is_empty())
        .map(str::to_string);
    if fields.next().is_some() {
        return invalid("too many `|` fields (title | description | evidence)".into());
    }
    Ok(TodoItem {
        id,
        title,
        description,
        status,
        evidence,
    })
}

pub(crate) fn format_todo_id(id: u8) -> String {
    format!("{id:02}")
}

pub(crate) fn parse_todo_text(text: &str) -> Result<Vec<TodoItem>, String> {
    let mut items = Vec::new();
    for (offset, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if items.len() >= MAX_LIST_ITEMS {
            return Err(json_err_string(
                "invalid_input",
                format!("todo list max {MAX_LIST_ITEMS} entries per call"),
                "Reduce the plan to its essential steps.",
            ));
        }
        let id = format_todo_id((items.len() + 1) as u8);
        let item = parse_line(line, offset + 1, id)?;
        items.push(item);
    }
    Ok(items)
}

pub(crate) fn render_todo_with_ids(store: &TodoStore) -> String {
    store
        .items
        .iter()
        .map(|item| {
            let mut line = format!("- {} {} {}", item.id, status_name(&item.status), item.title);
            if !item.description.is_empty() {
                line.push_str(&format!(" | {}", item.description));
            }
            if let Some(evidence) = &item.evidence {
                line.push_str(&format!(" | evidence: {evidence}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
pub(crate) fn render_todo_text(store: &TodoStore) -> String {
    store
        .items
        .iter()
        .map(|item| {
            let mut line = format!("- {} {}", status_name(&item.status), item.title);
            if !item.description.is_empty() || item.evidence.is_some() {
                line.push_str(&format!(" | {}", item.description));
            }
            if let Some(evidence) = &item.evidence {
                line.push_str(&format!(" | {evidence}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_markers_with_optional_fields() {
        let items =
            parse_todo_text("- [ ] a | desc a\n- [~] b\n- [x] c | | verified\n[-] d | gone")
                .unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].status, TodoStatus::Pending);
        assert_eq!(items[0].description, "desc a");
        assert_eq!(items[1].status, TodoStatus::InProgress);
        assert_eq!(items[2].status, TodoStatus::Completed);
        assert_eq!(items[2].evidence.as_deref(), Some("verified"));
        assert_eq!(items[2].description, "");
        assert_eq!(items[3].status, TodoStatus::Cancelled);

        assert_eq!(items[0].id, "01");
        assert_eq!(items[1].id, "02");
        assert_eq!(items[2].id, "03");
        assert_eq!(items[3].id, "04");
    }

    #[test]
    fn duplicate_titles_receive_distinct_sequential_ids() {
        let items = parse_todo_text("- [ ] same\n- [x] same").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "01");
        assert_eq!(items[1].id, "02");
        assert_eq!(items[0].title, "same");
        assert_eq!(items[1].title, "same");
    }

    #[test]
    fn empty_text_is_an_empty_list() {
        assert!(parse_todo_text("").unwrap().is_empty());
        assert!(parse_todo_text("  \n \n").unwrap().is_empty());
    }

    #[test]
    fn render_roundtrips_through_parse() {
        let mut store = TodoStore::default();
        store.items = parse_todo_text("- [~] working | note\n- [x] done | | ok").unwrap();
        let rendered = render_todo_text(&store);
        let reparsed = parse_todo_text(&rendered).unwrap();
        assert_eq!(reparsed.len(), 2);
        assert_eq!(reparsed[0].title, "working");
        assert_eq!(reparsed[0].status, TodoStatus::InProgress);
        assert_eq!(reparsed[0].description, "note");
        assert_eq!(reparsed[1].evidence.as_deref(), Some("ok"));
    }
}
