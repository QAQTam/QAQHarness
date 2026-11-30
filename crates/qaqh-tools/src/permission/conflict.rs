
use std::collections::{HashMap, HashSet};

pub fn file_write_paths(tool_name: &str, args: &serde_json::Value) -> Vec<String> {
    let mut paths = Vec::new();
    let action = if tool_name == "file" {
        args.get("action").and_then(|v| v.as_str()).unwrap_or("")
    } else {
        tool_name
    };

    match action {
        "patch" | "write" | "edit_file" | "edit" | "edit_diff" | "delete" => {
            paths.extend(paths_from_args(args));
        }
        "move" | "copy" => {

            if let Some(p) = args.get("dest").and_then(|v| v.as_str()) {
                paths.push(p.to_string());
            }
            if let Some(p) = args.get("source").and_then(|v| v.as_str()) {
                paths.push(p.to_string());
            }
        }
        "todo_list" | "todo_update" | "todo_write" => {

            paths.push("__qaqh_todo__".to_string());
        }
        "copy_range" => {

            if let Some(p) = args.get("target_path").and_then(|v| v.as_str()) {
                paths.push(p.to_string());
            }
        }
        "apply_patch" => {

            if let Some(patch) = args
                .get("input")
                .or_else(|| args.get("patch"))
                .and_then(|v| v.as_str())
            {
                for target in crate::permission::permission::patch_target_paths(patch) {
                    paths.push(target);
                }
            }
        }
        _ => {}
    }
    paths
}

pub fn paths_from_args(args: &serde_json::Value) -> Vec<String> {
    let mut paths = Vec::new();

    for key in ["path", "file_path", "file"] {
        if let Some(path) = args.get(key).and_then(|value| value.as_str()) {
            push_unique(&mut paths, path);
        }
    }

    if let Some(arr) = args.get("paths").and_then(|value| value.as_array()) {
        for value in arr {
            if let Some(path) = value.as_str() {
                push_unique(&mut paths, path);
            }
        }
    }
    paths
}

fn push_unique(paths: &mut Vec<String>, path: &str) {
    if path.is_empty() || paths.iter().any(|existing| existing == path) {
        return;
    }
    paths.push(path.to_string());
}

pub fn resolve_write_conflicts(
    pending: &[(String, serde_json::Value)],
) -> (Vec<Vec<usize>>, HashSet<usize>) {
    let mut file_writers: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (name, args)) in pending.iter().enumerate() {
        for path in file_write_paths(name, args) {
            file_writers.entry(path).or_default().push(i);
        }
    }
    let mut serial_groups: Vec<Vec<usize>> = Vec::new();
    {
        let mut visited = vec![false; pending.len()];
        for indices in file_writers.values() {
            if indices.is_empty() {
                continue;
            }
            let rep = indices[0];
            if visited[rep] {
                continue;
            }
            let mut group_set: HashSet<usize> = HashSet::new();
            let mut stack: Vec<usize> = indices.clone();
            while let Some(idx) = stack.pop() {
                if !group_set.insert(idx) {
                    continue;
                }
                visited[idx] = true;
                for other in file_writers.values() {
                    if other.contains(&idx) {
                        for &oi in other {
                            if !group_set.contains(&oi) {
                                stack.push(oi);
                            }
                        }
                    }
                }
            }
            let mut group: Vec<usize> = group_set.into_iter().collect();
            group.sort();
            if group.len() > 1 {
                serial_groups.push(group);
            }
        }
    }
    let mut serial_after: HashSet<usize> = HashSet::new();
    for group in &serial_groups {
        for &idx in &group[1..] {
            serial_after.insert(idx);
        }
    }
    (serial_groups, serial_after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, path: &str) -> (String, serde_json::Value) {
        (name.to_string(), serde_json::json!({"path": path}))
    }

    #[test]
    fn flat_file_mutations_on_same_path_are_serialized() {
        let pending = vec![
            tool("write", "src/lib.rs"),
            tool("edit_file", "src/lib.rs"),
            tool("delete", "src/other.rs"),
        ];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(serial_after, HashSet::from([1]));
    }

    #[test]
    fn same_file_double_apply_patch_serialized() {
        let mk = |target: &str| {
            (
                "apply_patch".to_string(),
                serde_json::json!({
                    "patch": format!(
                        "*** Begin Patch\n*** Update File: {target}\n@@\n-old\n+new\n*** End Patch"
                    )
                }),
            )
        };
        let pending = vec![mk("src/a.rs"), mk("src/a.rs")];
        let (groups, serial_after) = resolve_write_conflicts(&pending);
        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(serial_after, HashSet::from([1]));
    }

    #[test]
    fn copy_range_write_targets_are_grouped() {
        let pending = vec![
            (
                "copy_range".to_string(),
                serde_json::json!({"source_path":"a.txt","target_path":"out/b.txt"}),
            ),
            (
                "copy_range".to_string(),
                serde_json::json!({"source_path":"c.txt","target_path":"out/b.txt"}),
            ),
        ];
        let (groups, serial_after) = resolve_write_conflicts(&pending);
        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(serial_after, HashSet::from([1]));
    }

    #[test]
    fn independent_file_mutations_remain_parallel() {
        let pending = vec![tool("write", "src/a.rs"), tool("edit_file", "src/b.rs")];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert!(groups.is_empty());
        assert!(serial_after.is_empty());
    }

    #[test]
    fn todo_mutations_are_serialized_in_model_order() {
        let pending = vec![
            tool("todo_write", ""),
            tool("todo_update", ""),
            tool("read", ""),
            tool("todo_write", ""),
        ];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert_eq!(groups, vec![vec![0, 1, 3]]);
        assert_eq!(serial_after, HashSet::from([1, 3]));
    }

    #[test]
    fn edit_file_path_spelling_is_serialized() {
        let pending = vec![
            (
                "edit".to_string(),
                serde_json::json!({"file_path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
            ),
            (
                "edit".to_string(),
                serde_json::json!({"file_path": "src/lib.rs", "old_string": "c", "new_string": "d"}),
            ),
        ];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(serial_after, HashSet::from([1]));
    }

    #[test]
    fn mixed_path_spellings_still_conflict() {
        let pending = vec![
            (
                "edit".to_string(),
                serde_json::json!({"path": "src/lib.rs"}),
            ),
            (
                "edit".to_string(),
                serde_json::json!({"file_path": "src/lib.rs"}),
            ),
        ];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert_eq!(groups, vec![vec![0, 1]]);
        assert_eq!(serial_after, HashSet::from([1]));
    }

    #[test]
    fn distinct_file_path_targets_stay_parallel() {
        let pending = vec![
            (
                "edit".to_string(),
                serde_json::json!({"file_path": "src/a.rs"}),
            ),
            (
                "edit".to_string(),
                serde_json::json!({"file_path": "src/b.rs"}),
            ),
        ];

        let (groups, serial_after) = resolve_write_conflicts(&pending);

        assert!(groups.is_empty());
        assert!(serial_after.is_empty());
    }

    #[test]
    fn paths_from_args_collects_alias_spellings_without_duplicates() {
        let args = serde_json::json!({
            "path": "b.rs",
            "file_path": "a.rs",
            "paths": ["c.rs", "b.rs"],
        });

        assert_eq!(
            paths_from_args(&args),
            vec!["b.rs".to_string(), "a.rs".to_string(), "c.rs".to_string()]
        );
    }
}
