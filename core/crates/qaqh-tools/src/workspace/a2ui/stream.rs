//! 增量流式 `a2ui` 工具参数扫描器（零新依赖）：
//! 从未闭合的 JSON 参数前缀中逐项提取已闭合的 `components[]`、`dataModel` 顶层键与 `functions[]`，
//! 经 Fail-Closed 单项校验后产出 [`A2uiSurfaceOp::StreamPatch`]，实现“边生成边长出来”。

use std::collections::{BTreeMap, HashSet};

use qaqh_protocol::a2ui::{
    A2uiComponent, A2uiFunctionDecl, A2uiSurfaceOp, A2uiValue, DEFAULT_CATALOG_ID,
    MAX_COMPONENTS_PER_SURFACE, MAX_DATA_MODEL_BYTES,
};
use serde_json::Value;

use super::schema::{json_to_a2ui, parse_component, parse_function};

/// 针对单个流式 `a2ui` 工具调用的增量状态机。
#[derive(Debug, Default)]
pub struct A2uiStreamScanner {
    surface_id: Option<String>,
    op_kind: Option<String>,
    emitted_header: bool,
    emitted_components: usize,
    emitted_functions: usize,
    emitted_data_keys: HashSet<String>,
    aborted: bool,
}

impl A2uiStreamScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回已识别的目标 `surface_id`（用于取消/失败时精准回收临时流式 Surface）。
    pub fn surface_id(&self) -> Option<&str> {
        self.surface_id.as_deref()
    }

    /// 是否已经向前端推送过至少一帧 `StreamPatch`。
    pub fn has_emitted(&self) -> bool {
        self.emitted_header
            || self.emitted_components > 0
            || self.emitted_functions > 0
            || !self.emitted_data_keys.is_empty()
    }

    /// 若为 `CreateSurface` 且已推送过至少一帧 `StreamPatch`，返回目标 `surface_id`（供失败/取消时安全回滚）。
    pub fn provisional_create_surface_id(&self) -> Option<&str> {
        (self.emitted_header && self.op_kind.as_deref() == Some("CreateSurface"))
            .then_some(self.surface_id.as_deref())
            .flatten()
    }

    /// 扫描当前累计的工具参数 JSON 前缀，若有可安全展示的新闭合元素则返回一个 `StreamPatch`。
    pub fn push_snapshot(&mut self, args_so_far: &str) -> Option<A2uiSurfaceOp> {
        if self.aborted || args_so_far.len() > MAX_DATA_MODEL_BYTES * 2 {
            return None;
        }
        let op_slice = find_top_level_object_field(args_so_far, "op")?;
        let fields = scan_object_fields(op_slice);

        let op_type = fields
            .get("type")
            .and_then(|&v| parse_complete_json_string(v))?;
        self.op_kind.get_or_insert_with(|| op_type.clone());
        // 仅对 CreateSurface / UpdateComponents 开启渐进渲染；DeleteSurface 等破坏性操作严守终态。
        if !matches!(op_type.as_str(), "CreateSurface" | "UpdateComponents") {
            self.aborted = true;
            return None;
        }

        let surface_id = fields
            .get("surfaceId")
            .and_then(|&v| parse_complete_json_string(v))
            .filter(|s| !s.trim().is_empty())?;
        self.surface_id = Some(surface_id.clone());

        let is_create = op_type == "CreateSurface";
        let catalog_id = if is_create {
            fields
                .get("catalogId")
                .and_then(|&v| parse_complete_json_string(v))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CATALOG_ID.to_string())
        } else {
            String::new()
        };
        let root_id = if is_create {
            fields
                .get("rootId")
                .and_then(|&v| parse_complete_json_string(v))
                .filter(|s| !s.trim().is_empty())?
        } else {
            String::new()
        };

        // 拒绝含禁用外观覆盖键的载荷（Fail-Closed，避免先闪出一帧后再被终态拒绝）。
        for key in fields.keys() {
            let lower = key.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "theme" | "brand" | "branding" | "palette" | "css" | "html"
            ) {
                self.aborted = true;
                return None;
            }
        }

        let mut new_components: Vec<A2uiComponent> = Vec::new();
        if let Some(&arr_slice) = fields.get("components") {
            let items = scan_complete_array_items(arr_slice);
            for raw_item in items.into_iter().skip(self.emitted_components) {
                if self.emitted_components + new_components.len() >= MAX_COMPONENTS_PER_SURFACE {
                    break;
                }
                let Ok(value) = serde_json::from_str::<Value>(raw_item) else {
                    break;
                };
                let Ok(component) = parse_component(&value) else {
                    // 单个组件不合法：暂停后续流式推进，等待终态校验将完整错误打回模型。
                    self.aborted = true;
                    break;
                };
                new_components.push(component);
            }
        }

        let mut new_data_entries: BTreeMap<String, A2uiValue> = BTreeMap::new();
        if is_create && let Some(&dm_slice) = fields.get("dataModel") {
            for (key, raw_val) in scan_complete_object_entries(dm_slice) {
                if self.emitted_data_keys.contains(&key) {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(raw_val) else {
                    continue;
                };
                if let Ok(a2ui_val) = json_to_a2ui(&value) {
                    new_data_entries.insert(key, a2ui_val);
                }
            }
        }

        let mut new_functions: Vec<A2uiFunctionDecl> = Vec::new();
        if is_create && let Some(&fn_slice) = fields.get("functions") {
            let items = scan_complete_array_items(fn_slice);
            for raw_item in items.into_iter().skip(self.emitted_functions) {
                let Ok(value) = serde_json::from_str::<Value>(raw_item) else {
                    break;
                };
                let Ok(decl) = parse_function(&value) else {
                    self.aborted = true;
                    break;
                };
                new_functions.push(decl);
            }
        }

        let emit_initial_create = is_create && !self.emitted_header;
        let has_delta = !new_components.is_empty()
            || !new_data_entries.is_empty()
            || !new_functions.is_empty();
        if !emit_initial_create && !has_delta {
            return None;
        }

        if is_create {
            self.emitted_header = true;
        }
        self.emitted_components += new_components.len();
        self.emitted_functions += new_functions.len();
        for key in new_data_entries.keys() {
            self.emitted_data_keys.insert(key.clone());
        }

        let data_model = (!new_data_entries.is_empty()).then_some(A2uiValue::Object(new_data_entries));
        Some(A2uiSurfaceOp::StreamPatch {
            surface_id,
            catalog_id,
            root_id,
            components: new_components,
            data_model,
            functions: new_functions,
        })
    }
}

fn find_top_level_object_field<'a>(json: &'a str, target_key: &str) -> Option<&'a str> {
    let fields = scan_object_fields(json);
    fields.get(target_key).copied()
}

/// 扫描 JSON 对象前缀（可未闭合），返回所有已出现的顶层字段名及其起始切片（值可能未闭合）。
fn scan_object_fields(input: &str) -> BTreeMap<String, &str> {
    let mut out = BTreeMap::new();
    let bytes = input.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return out;
    }
    i += 1;

    loop {
        i = skip_ws(bytes, i);
        if i >= bytes.len() || bytes[i] == b'}' {
            break;
        }
        let Some((key_raw, after_key)) = scan_complete_string(bytes, i) else {
            break;
        };
        let Ok(key) = serde_json::from_str::<String>(key_raw) else {
            break;
        };
        let colon = skip_ws(bytes, after_key);
        if bytes.get(colon) != Some(&b':') {
            break;
        }
        let val_start = skip_ws(bytes, colon + 1);
        if val_start >= bytes.len() {
            break;
        }
        if let Some(val_end) = scan_complete_value_end(bytes, val_start) {
            out.insert(key, &input[val_start..val_end]);
            let next = skip_ws(bytes, val_end);
            if bytes.get(next) == Some(&b',') {
                i = next + 1;
                continue;
            }
            break;
        } else {
            // 值尚未闭合：保留从 val_start 到末尾的切片，供外层继续扫描嵌套的已闭合元素。
            out.insert(key, &input[val_start..]);
            break;
        }
    }

    out
}

/// 扫描 JSON 对象前缀，仅返回“值已完整闭合”的顶层键值对。
fn scan_complete_object_entries(input: &str) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return out;
    }
    i += 1;

    loop {
        i = skip_ws(bytes, i);
        if i >= bytes.len() || bytes[i] == b'}' {
            break;
        }
        let Some((key_raw, after_key)) = scan_complete_string(bytes, i) else {
            break;
        };
        let Ok(key) = serde_json::from_str::<String>(key_raw) else {
            break;
        };
        let colon = skip_ws(bytes, after_key);
        if bytes.get(colon) != Some(&b':') {
            break;
        }
        let val_start = skip_ws(bytes, colon + 1);
        let Some(val_end) = scan_complete_value_end(bytes, val_start) else {
            break;
        };
        out.push((key, &input[val_start..val_end]));
        let next = skip_ws(bytes, val_end);
        if bytes.get(next) == Some(&b',') {
            i = next + 1;
            continue;
        }
        break;
    }

    out
}

/// 扫描 JSON 数组前缀，仅返回已完整闭合的顶层元素切片。
fn scan_complete_array_items(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'[') {
        return out;
    }
    i += 1;

    loop {
        i = skip_ws(bytes, i);
        if i >= bytes.len() || bytes[i] == b']' {
            break;
        }
        let Some(val_end) = scan_complete_value_end(bytes, i) else {
            break;
        };
        out.push(&input[i..val_end]);
        let next = skip_ws(bytes, val_end);
        if bytes.get(next) == Some(&b',') {
            i = next + 1;
            continue;
        }
        break;
    }

    out
}

fn parse_complete_json_string(slice: &str) -> Option<String> {
    let bytes = slice.as_bytes();
    let (raw, _) = scan_complete_string(bytes, 0)?;
    serde_json::from_str::<String>(raw).ok()
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn scan_complete_string(bytes: &[u8], start: usize) -> Option<(&str, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => {
                let s = std::str::from_utf8(&bytes[start..=i]).ok()?;
                return Some((s, i + 1));
            }
            _ => i += 1,
        }
    }
    None
}

fn scan_complete_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    match first {
        b'"' => scan_complete_string(bytes, start).map(|(_, end)| end),
        b'{' | b'[' => {
            let mut stack: Vec<u8> = Vec::with_capacity(8);
            stack.push(if first == b'{' { b'}' } else { b']' });
            let mut i = start + 1;
            let mut in_string = false;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if b == b'\\' {
                        escaped = true;
                    } else if b == b'"' {
                        in_string = false;
                    }
                    i += 1;
                    continue;
                }
                match b {
                    b'"' => in_string = true,
                    b'{' => stack.push(b'}'),
                    b'[' => stack.push(b']'),
                    b'}' | b']' => {
                        if stack.last() == Some(&b) {
                            stack.pop();
                            if stack.is_empty() {
                                return Some(i + 1);
                            }
                        } else {
                            return None;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            // 数字 / true / false / null：必须见到明确的分隔符或闭合符才视为完整闭合。
            let mut i = start;
            while i < bytes.len() {
                let b = bytes[i];
                if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                    let token = std::str::from_utf8(&bytes[start..i]).ok()?;
                    return (token == "true"
                        || token == "false"
                        || token == "null"
                        || token
                            .bytes()
                            .all(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E')))
                    .then_some(i);
                }
                i += 1;
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::A2uiStreamScanner;
    use qaqh_protocol::a2ui::{A2uiSurfaceOp, A2uiValue};

    #[test]
    fn incremental_scanner_emits_header_then_each_closed_component_and_data_key() {
        let mut scanner = A2uiStreamScanner::new();

        // 1. 尚无 rootId：不提前发帧。
        let p1 = r#"{"op":{"type":"CreateSurface","surfaceId":"demo","catalogId":"qaqh.a2ui.v1""#;
        assert!(scanner.push_snapshot(p1).is_none());

        // 2. rootId 到达但 components 尚未闭合任何元素：先发骨架帧。
        let p2 = r#"{"op":{"type":"CreateSurface","surfaceId":"demo","catalogId":"qaqh.a2ui.v1","rootId":"root","components":[{"id":"ro"#;
        let op2 = scanner.push_snapshot(p2).expect("must emit initial skeleton");
        match op2 {
            A2uiSurfaceOp::StreamPatch {
                surface_id,
                root_id,
                components,
                data_model,
                ..
            } => {
                assert_eq!(surface_id, "demo");
                assert_eq!(root_id, "root");
                assert!(components.is_empty());
                assert!(data_model.is_none());
            }
            other => panic!("expected StreamPatch, got {other:?}"),
        }

        // 3. 第一个组件闭合（含尚未到达的子节点引用 c1）：立即推出该组件！
        let p3 = r#"{"op":{"type":"CreateSurface","surfaceId":"demo","catalogId":"qaqh.a2ui.v1","rootId":"root","components":[{"id":"root","type":"Column","children":["c1","c2"]},{"id":"c1","type":"Text","text":"ha"#;
        let op3 = scanner.push_snapshot(p3).expect("must emit root component");
        match op3 {
            A2uiSurfaceOp::StreamPatch { components, .. } => {
                assert_eq!(components.len(), 1);
                assert_eq!(components[0].id, "root");
            }
            other => panic!("expected StreamPatch, got {other:?}"),
        }

        // 4. 重复推送相同前缀：幂等不重发。
        assert!(scanner.push_snapshot(p3).is_none());

        // 5. 第二个组件闭合 + dataModel 第一个键闭合（整体 JSON 仍未闭合）。
        let p4 = r#"{"op":{"type":"CreateSurface","surfaceId":"demo","catalogId":"qaqh.a2ui.v1","rootId":"root","components":[{"id":"root","type":"Column","children":["c1","c2"]},{"id":"c1","type":"Text","text":"hello"},{"id":"c2","type":"Badge","text":{"path":"/status"}}],"dataModel":{"status":"green","rows":[{"a":1"#;
        let op4 = scanner.push_snapshot(p4).expect("must emit remaining components and status");
        match op4 {
            A2uiSurfaceOp::StreamPatch {
                components,
                data_model,
                ..
            } => {
                assert_eq!(components.len(), 2);
                assert_eq!(components[0].id, "c1");
                assert_eq!(components[1].id, "c2");
                let dm = data_model.expect("status key must be emitted");
                assert_eq!(
                    dm.as_object().unwrap().get("status"),
                    Some(&A2uiValue::String("green".into()))
                );
            }
            other => panic!("expected StreamPatch, got {other:?}"),
        }
    }

    #[test]
    fn incremental_scanner_handles_escaped_braces_in_strings_and_rejects_forbidden_keys() {
        let mut scanner = A2uiStreamScanner::new();
        let with_braces = r#"{"op":{"type":"CreateSurface","surfaceId":"s","catalogId":"qaqh.a2ui.v1","rootId":"r","components":[{"id":"r","type":"Text","text":"a } \" { b"}]"#;
        let op = scanner.push_snapshot(with_braces).expect("must parse escaped braces");
        match op {
            A2uiSurfaceOp::StreamPatch { components, .. } => assert_eq!(components.len(), 1),
            other => panic!("expected StreamPatch, got {other:?}"),
        }

        let mut bad = A2uiStreamScanner::new();
        let forbidden = r#"{"op":{"type":"CreateSurface","surfaceId":"s","catalogId":"qaqh.a2ui.v1","rootId":"r","theme":"dark","components":[]}}"#;
        assert!(bad.push_snapshot(forbidden).is_none());
    }

    #[test]
    fn incremental_scanner_skips_destructive_delete_surface() {
        let mut scanner = A2uiStreamScanner::new();
        let del = r#"{"op":{"type":"DeleteSurface","surfaceId":"demo"}}"#;
        assert!(scanner.push_snapshot(del).is_none());
        assert!(!scanner.has_emitted());
    }
}
