
use crate::apply_patch_engine::StreamingPatchParser;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ArgLineEstimate {
    pub lines_added: u32,
    pub lines_removed: u32,
}

#[derive(Debug, Default)]
pub struct RawPatchLineEstimator {
    parser: StreamingPatchParser,
    estimate: ArgLineEstimate,
    frozen: bool,
}

impl RawPatchLineEstimator {

    pub fn push_fragment(&mut self, fragment: &str) {
        if self.frozen {
            return;
        }
        if self.parser.push_delta(fragment).is_err() {
            self.frozen = true;
            return;
        }
        let stats = self.parser.stats_including_pending_line();
        self.estimate = ArgLineEstimate {
            lines_added: u32::try_from(stats.lines_added).unwrap_or(u32::MAX),
            lines_removed: u32::try_from(stats.lines_removed).unwrap_or(u32::MAX),
        };
    }

    pub fn estimate(&self) -> ArgLineEstimate {
        self.estimate
    }

    pub fn target_files(&self) -> Vec<String> {
        patch_target_files(&self.parser)
    }
}

fn patch_target_files(parser: &StreamingPatchParser) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for file in parser.stats().files {
        let path = file.path.to_string_lossy().into_owned();
        if !paths.iter().any(|existing| *existing == path) {
            paths.push(path);
        }
    }
    paths
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {

    Added,

    Removed,

    Patch,
}

#[derive(Debug, Default)]
pub struct ArgLineEstimator {

    targets: &'static [(&'static str, Target)],
    scan: Scan,
    added: LineTally,
    removed: LineTally,
    patch: StreamingPatchParser,

    patch_pending: String,
    patch_added: u32,
    patch_removed: u32,

    patch_frozen: bool,
}

#[derive(Debug, Default)]
struct Scan {

    depth: usize,
    in_string: bool,
    string_is_key: bool,

    want_value: bool,
    last_key: String,

    active: Option<Target>,

    escaped: bool,

    in_hex: bool,
    hex_digits: [u8; 4],
    hex_len: u8,
}

#[derive(Debug, Default)]
struct LineTally {
    newlines: u32,
    pending: bool,
}

impl LineTally {
    fn feed(&mut self, ch: char) {
        if ch == '\n' {
            self.newlines = self.newlines.saturating_add(1);
            self.pending = false;
        } else {
            self.pending = true;
        }
    }

    fn lines(&self) -> u32 {
        self.newlines.saturating_add(u32::from(self.pending))
    }
}

fn targets_for(tool_name: &str) -> Option<&'static [(&'static str, Target)]> {
    match tool_name {
        "write" => Some(&[("content", Target::Added)]),

        "edit" => Some(&[
            ("new_str", Target::Added),
            ("new_string", Target::Added),
            ("old_str", Target::Removed),
            ("old_string", Target::Removed),
        ]),

        "apply_patch" => Some(&[("input", Target::Patch), ("patch", Target::Patch)]),

        _ => None,
    }
}

impl ArgLineEstimator {

    pub fn for_tool(tool_name: &str) -> Option<Self> {
        Some(Self {
            targets: targets_for(tool_name)?,
            ..Self::default()
        })
    }

    pub fn push_fragment(&mut self, fragment: &str) {
        for ch in fragment.chars() {
            self.step(ch);
        }
        self.flush_patch();
    }

    pub fn estimate(&self) -> ArgLineEstimate {
        ArgLineEstimate {
            lines_added: self.added.lines().saturating_add(self.patch_added),
            lines_removed: self.removed.lines().saturating_add(self.patch_removed),
        }
    }

    pub fn target_files(&self) -> Vec<String> {
        if !self
            .targets
            .iter()
            .any(|(_, target)| matches!(target, Target::Patch))
        {
            return Vec::new();
        }
        patch_target_files(&self.patch)
    }

    fn step(&mut self, ch: char) {
        if self.scan.in_hex {
            self.consume_hex(ch);
            return;
        }
        if self.scan.escaped {
            self.scan.escaped = false;
            self.consume_escape(ch);
            return;
        }
        if self.scan.in_string {
            match ch {
                '\\' => self.scan.escaped = true,
                '"' => self.close_string(),
                other => self.deliver(other),
            }
            return;
        }
        match ch {
            '{' | '[' => self.scan.depth += 1,
            '}' | ']' => {
                self.scan.depth = self.scan.depth.saturating_sub(1);
                if self.scan.depth <= 1 {
                    self.scan.want_value = false;
                }
            }
            ':' => self.scan.want_value = self.scan.depth == 1,

            ',' if self.scan.depth == 1 => self.scan.want_value = false,
            '"' => self.open_string(),
            _ => {}
        }
    }

    fn open_string(&mut self) {
        self.scan.in_string = true;
        if self.scan.depth != 1 {

            self.scan.string_is_key = false;
            self.scan.active = None;
            return;
        }
        self.scan.string_is_key = !self.scan.want_value;
        if self.scan.string_is_key {
            self.scan.last_key.clear();
            return;
        }
        self.scan.want_value = false;
        self.scan.active = self
            .targets
            .iter()
            .find(|(key, _)| *key == self.scan.last_key.as_str())
            .map(|(_, target)| *target);
    }

    fn close_string(&mut self) {
        self.scan.in_string = false;
        self.scan.active = None;
    }

    fn deliver(&mut self, ch: char) {
        if self.scan.string_is_key {
            self.scan.last_key.push(ch);
            return;
        }
        match self.scan.active {
            Some(Target::Added) => self.added.feed(ch),
            Some(Target::Removed) => self.removed.feed(ch),
            Some(Target::Patch) if !self.patch_frozen => self.patch_pending.push(ch),
            _ => {}
        }
    }

    fn consume_escape(&mut self, ch: char) {
        let decoded = match ch {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'b' => '\u{8}',
            'f' => '\u{c}',
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'u' => {
                self.scan.in_hex = true;
                self.scan.hex_len = 0;
                return;
            }

            other => {
                self.deliver('\\');
                other
            }
        };
        self.deliver(decoded);
    }

    fn consume_hex(&mut self, ch: char) {
        if !(ch.is_ascii_hexdigit() && self.scan.hex_len < 4) {

            self.scan.in_hex = false;
            self.deliver(ch);
            return;
        }
        self.scan.hex_digits[self.scan.hex_len as usize] = ch as u8;
        self.scan.hex_len += 1;
        if self.scan.hex_len < 4 {
            return;
        }
        self.scan.in_hex = false;
        let digits = std::str::from_utf8(&self.scan.hex_digits)
            .unwrap_or("000a")
            .to_owned();
        if let Some(decoded) = u32::from_str_radix(&digits, 16)
            .ok()
            .and_then(char::from_u32)
        {
            self.deliver(decoded);
        }
    }

    fn flush_patch(&mut self) {
        if self.patch_pending.is_empty() || self.patch_frozen {
            return;
        }
        let text = std::mem::take(&mut self.patch_pending);
        if self.patch.push_delta(&text).is_err() {

            self.patch_frozen = true;
            return;
        }
        let stats = self.patch.stats_including_pending_line();
        self.patch_added = stats.lines_added as u32;
        self.patch_removed = stats.lines_removed as u32;
    }
}

/// Streaming depth-1 JSON string preview extractor for all tools.
/// Produces backend single-source `description` and `target_summary` without
/// waiting for the JSON object to close.
#[derive(Debug, Default)]
pub struct ArgPreviewExtractor {
    tool_name: String,
    scan: Scan,
    active_key: Option<String>,
    buf: String,
    values: std::collections::HashMap<String, String>,
}

const PREVIEW_KEYS: &[&str] = &[
    "description",
    "pattern",
    "query",
    "path",
    "file_path",
    "target_file",
    "file",
    "target_path",
    "source_path",
    "glob",
    "cmd",
    "command",
    "url",
    "skill",
    "name",
];

impl ArgPreviewExtractor {
    pub fn new(tool_name: &str) -> Self {
        Self {
            tool_name: tool_name.to_owned(),
            ..Self::default()
        }
    }

    pub fn rebind(&mut self, tool_name: &str) {
        self.tool_name = tool_name.to_owned();
    }

    pub fn push_fragment(&mut self, fragment: &str) {
        for ch in fragment.chars() {
            self.step(ch);
        }
    }

    pub fn description(&self) -> Option<String> {
        self.values
            .get("description")
            .and_then(|raw| qaqh_tool_core::v2::clean_capped(raw, 80))
    }

    pub fn target_summary(&self, target_files: &[String]) -> Option<String> {
        if let Some(summary) = qaqh_tool_core::v2::format_target_files_summary(target_files) {
            return Some(summary);
        }
        qaqh_tool_core::v2::extract_target_summary_from_map(&self.tool_name, |key| {
            self.values.get(key).map(String::as_str)
        })
    }

    fn step(&mut self, ch: char) {
        if self.scan.in_hex {
            self.consume_hex(ch);
            return;
        }
        if self.scan.escaped {
            self.scan.escaped = false;
            self.consume_escape(ch);
            return;
        }
        if self.scan.in_string {
            match ch {
                '\\' => self.scan.escaped = true,
                '"' => self.close_string(),
                other => self.deliver(other),
            }
            return;
        }
        match ch {
            '{' | '[' => self.scan.depth += 1,
            '}' | ']' => {
                self.scan.depth = self.scan.depth.saturating_sub(1);
                if self.scan.depth <= 1 {
                    self.scan.want_value = false;
                }
            }
            ':' => self.scan.want_value = self.scan.depth == 1,
            ',' if self.scan.depth == 1 => self.scan.want_value = false,
            '"' => self.open_string(),
            _ => {}
        }
    }

    fn open_string(&mut self) {
        self.scan.in_string = true;
        if self.scan.depth != 1 {
            self.scan.string_is_key = false;
            self.active_key = None;
            return;
        }
        self.scan.string_is_key = !self.scan.want_value;
        if self.scan.string_is_key {
            self.scan.last_key.clear();
            return;
        }
        self.scan.want_value = false;
        if PREVIEW_KEYS.contains(&self.scan.last_key.as_str()) {
            self.buf.clear();
            self.active_key = Some(self.scan.last_key.clone());
        } else {
            self.active_key = None;
        }
    }

    fn close_string(&mut self) {
        self.scan.in_string = false;
        if let Some(key) = self.active_key.take() {
            let value = std::mem::take(&mut self.buf);
            if !value.trim().is_empty() {
                self.values.insert(key, value);
            }
        }
    }

    fn deliver(&mut self, ch: char) {
        if self.scan.string_is_key {
            self.scan.last_key.push(ch);
            return;
        }
        if self.active_key.is_some() && self.buf.chars().count() < 512 {
            self.buf.push(ch);
        }
    }

    fn consume_escape(&mut self, ch: char) {
        let decoded = match ch {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'b' => '\u{8}',
            'f' => '\u{c}',
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'u' => {
                self.scan.in_hex = true;
                self.scan.hex_len = 0;
                return;
            }
            other => {
                self.deliver('\\');
                other
            }
        };
        self.deliver(decoded);
    }

    fn consume_hex(&mut self, ch: char) {
        if !(ch.is_ascii_hexdigit() && self.scan.hex_len < 4) {
            self.scan.in_hex = false;
            self.deliver(ch);
            return;
        }
        self.scan.hex_digits[self.scan.hex_len as usize] = ch as u8;
        self.scan.hex_len += 1;
        if self.scan.hex_len < 4 {
            return;
        }
        self.scan.in_hex = false;
        let digits = std::str::from_utf8(&self.scan.hex_digits)
            .unwrap_or("000a")
            .to_owned();
        if let Some(decoded) = u32::from_str_radix(&digits, 16)
            .ok()
            .and_then(char::from_u32)
        {
            self.deliver(decoded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn estimate_of(tool: &str, args_json: &str, chunk: usize) -> ArgLineEstimate {
        let mut est = ArgLineEstimator::for_tool(tool).expect("tool is estimable");
        let chars: Vec<char> = args_json.chars().collect();
        for piece in chars.chunks(chunk) {
            est.push_fragment(&piece.iter().collect::<String>());
        }
        est.estimate()
    }

    fn estimate(tool: &str, args_json: &str) -> ArgLineEstimate {
        estimate_of(tool, args_json, usize::MAX)
    }

    const WRITE_ARGS: &str = r#"{"path":"src/a.rs","content":"one\ntwo\nthree\n"}"#;
    const EDIT_ARGS: &str =
        r#"{"file_path":"src/a.rs","old_string":"x\ny","new_string":"X\nY\nZ\n"}"#;
    const PATCH_ARGS: &str = r#"{"patch":"*** Begin Patch\n*** Update File: a.txt\n@@\n-keep\n+KEEP\n context\n+plus\n*** End Patch\n"}"#;

    #[test]
    fn preview_extractor_streams_grep_and_description_across_chunks() {
        let json = r#"{"description":"查找工具视图","pattern":"ToolCallView","path":"core/","glob":"*.rs"}"#;
        let chars: Vec<char> = json.chars().collect();
        for size in [1, 3, 7, usize::MAX] {
            let mut preview = ArgPreviewExtractor::new("grep");
            for chunk in chars.chunks(size) {
                preview.push_fragment(&chunk.iter().collect::<String>());
            }
            assert_eq!(preview.description().as_deref(), Some("查找工具视图"), "chunk {size}");
            assert_eq!(
                preview.target_summary(&[]).as_deref(),
                Some("ToolCallView · core/ (*.rs)"),
                "chunk {size}"
            );
        }
    }

    #[test]
    fn raw_patch_progress_matches_json_estimate_for_unicode_and_fragment_boundaries() {
        let patch = "*** Begin Patch\n*** Update File: 示例.txt\n@@\n-旧 \"x\"\\路径\n+新 \"y\"\\路径\n context\n+额外\n*** End Patch\n";
        let args = serde_json::json!({"patch": patch}).to_string();
        let expected = estimate("apply_patch", &args);
        assert_eq!(
            expected,
            ArgLineEstimate {
                lines_added: 2,
                lines_removed: 1
            }
        );
        let chars: Vec<char> = patch.chars().collect();
        for size in [1, 2, 7, 31, usize::MAX] {
            let mut raw = RawPatchLineEstimator::default();
            for chunk in chars.chunks(size) {
                raw.push_fragment(&chunk.iter().collect::<String>());
            }
            assert_eq!(raw.estimate(), expected, "chunk size {size}");
        }
    }

    #[test]
    fn raw_patch_progress_freezes_on_invalid_input_without_claiming_completion() {
        let mut raw = RawPatchLineEstimator::default();
        raw.push_fragment("*** Begin Patch\n*** Add File: a.txt\n+one\n");
        let before = raw.estimate();
        assert_eq!(before.lines_added, 1);
        raw.push_fragment("invalid line\n");
        raw.push_fragment("+two\n*** End Patch\n");
        assert_eq!(raw.estimate(), before);
    }

    #[test]
    fn raw_patch_counts_partial_line_before_newline() {
        let mut raw = RawPatchLineEstimator::default();
        raw.push_fragment("*** Begin Patch\n*** Add File: a.txt\n+one");
        assert_eq!(
            raw.estimate(),
            ArgLineEstimate {
                lines_added: 1,
                lines_removed: 0
            },
            "the + prefix must advance before the newline"
        );
        raw.push_fragment("\n+two");
        assert_eq!(raw.estimate().lines_added, 2);
        raw.push_fragment("\n*** End Patch\n");
        assert_eq!(
            raw.estimate().lines_added,
            2,
            "committing the pending line must not double-count it"
        );
    }

    #[test]
    fn json_patch_counts_partial_line_before_newline() {
        let mut est = ArgLineEstimator::for_tool("apply_patch").expect("apply_patch");
        est.push_fragment(r#"{"patch":"*** Begin Patch\n*** Add File: a.txt\n+one"#);
        assert_eq!(est.estimate().lines_added, 1);
        est.push_fragment(r#"\n+two"#);
        assert_eq!(est.estimate().lines_added, 2);
    }

    #[test]
    fn edit_counts_partial_line_before_newline() {
        let mut est = ArgLineEstimator::for_tool("edit").expect("edit");
        est.push_fragment(r#"{"old_string":"x","new_string":"one"#);
        assert_eq!(
            est.estimate(),
            ArgLineEstimate {
                lines_added: 1,
                lines_removed: 1
            },
            "edit already counts the current partial line"
        );
        est.push_fragment(r#"\ntwo"#);
        assert_eq!(
            est.estimate(),
            ArgLineEstimate {
                lines_added: 2,
                lines_removed: 1
            }
        );
    }

    #[test]
    fn write_counts_content_lines() {
        assert_eq!(
            estimate("write", WRITE_ARGS),
            ArgLineEstimate {
                lines_added: 3,
                lines_removed: 0
            }
        );
    }

    #[test]
    fn edit_counts_both_sides() {
        assert_eq!(
            estimate("edit", EDIT_ARGS),
            ArgLineEstimate {
                lines_added: 3,
                lines_removed: 2
            }
        );
    }

    #[test]
    fn apply_patch_counts_plus_minus_but_not_context() {
        assert_eq!(
            estimate("apply_patch", PATCH_ARGS),
            ArgLineEstimate {
                lines_added: 2,
                lines_removed: 1
            }
        );
    }

    #[test]
    fn splitting_mid_escape_loses_nothing() {
        for chunk in [1, 2, 3, 5, 7, 11, 40] {
            assert_eq!(
                estimate_of("write", WRITE_ARGS, chunk),
                estimate("write", WRITE_ARGS),
                "chunk={chunk}"
            );
            assert_eq!(
                estimate_of("edit", EDIT_ARGS, chunk),
                estimate("edit", EDIT_ARGS),
                "chunk={chunk}"
            );
            assert_eq!(
                estimate_of("apply_patch", PATCH_ARGS, chunk),
                estimate("apply_patch", PATCH_ARGS),
                "chunk={chunk}"
            );
        }
    }

    #[test]
    fn unicode_escape_newline_counts_as_a_line() {
        let args = r#"{"path":"a","content":"one\u000atwo"}"#;
        assert_eq!(estimate("write", args).lines_added, 2);
        assert_eq!(estimate_of("write", args, 1).lines_added, 2);
    }

    #[test]
    fn unrelated_keys_are_not_counted() {
        let args = r#"{"path":"dir/a\nb\nc","dry_run":true,"content":"single"}"#;
        assert_eq!(
            estimate("write", args),
            ArgLineEstimate {
                lines_added: 1,
                lines_removed: 0
            }
        );
    }

    #[test]
    fn non_string_values_do_not_shift_the_key_pairing() {
        for args in [
            r#"{"dry_run":true,"content":"one\ntwo"}"#,
            r#"{"timeout":30,"content":"one\ntwo"}"#,
            r#"{"extra":{"a":1,"b":[1,2]},"content":"one\ntwo"}"#,
            r#"{"content":"one\ntwo","append":false}"#,
        ] {
            assert_eq!(estimate("write", args).lines_added, 2, "args: {args}");
        }
    }

    #[test]
    fn braces_inside_the_value_are_just_content() {
        let args = r#"{"content":"fn a() {\n}\nsecond"}"#;
        assert_eq!(estimate("write", args).lines_added, 3);
    }

    #[test]
    fn settled_estimate_matches_the_non_streaming_counts() {
        assert_eq!(
            estimate("write", WRITE_ARGS),
            ArgLineEstimate {
                lines_added: 3,
                lines_removed: 0
            }
        );
        assert_eq!(
            estimate("edit", EDIT_ARGS),
            ArgLineEstimate {
                lines_added: 3,
                lines_removed: 2
            }
        );
        let patch = "*** Begin Patch\n*** Update File: a.txt\n@@\n-keep\n+KEEP\n context\n+plus\n*** End Patch\n";
        let stats = crate::apply_patch_engine::patch_stats(patch).expect("patch_stats parses it");
        assert_eq!(
            estimate("apply_patch", PATCH_ARGS),
            ArgLineEstimate {
                lines_added: stats.lines_added as u32,
                lines_removed: stats.lines_removed as u32,
            }
        );
    }

    #[test]
    fn read_only_tools_get_no_estimator() {
        for tool in ["read", "grep", "exec", "journal"] {
            assert!(ArgLineEstimator::for_tool(tool).is_none(), "{tool}");
        }
    }

    #[test]
    fn broken_patch_freezes_the_last_good_number() {
        let mut est = ArgLineEstimator::for_tool("apply_patch").unwrap();
        est.push_fragment(r#"{"patch":"*** Begin Patch\n*** Add File: a.txt\n+one\n"#);
        let good = est.estimate();
        assert_eq!((good.lines_added, good.lines_removed), (1, 0));

        est.push_fragment("garbage line\n");
        assert_eq!(est.estimate(), good, "非法后续不得改写已冻结的读数");
        est.push_fragment("*** End Patch\n\"}");
        assert_eq!(est.estimate(), good);
    }

    #[test]
    fn nothing_arrived_yet_is_zero() {
        assert_eq!(
            estimate("apply_patch", r#"{"pat"#),
            ArgLineEstimate::default()
        );
        assert_eq!(estimate("edit", "{}"), ArgLineEstimate::default());
    }

    #[test]
    fn target_files_come_from_the_patch_grammar_only() {
        fn files_of(tool: &str, args_json: &str, chunk: usize) -> Vec<String> {
            let mut est = ArgLineEstimator::for_tool(tool).expect("tool is estimable");
            let chars: Vec<char> = args_json.chars().collect();
            for piece in chars.chunks(chunk) {
                est.push_fragment(&piece.iter().collect::<String>());
            }
            est.target_files()
        }

        let multi = r#"{"patch":"*** Begin Patch\n*** Update File: crates\\a.rs\n@@\n-x\n+X\n*** Add File: 示例\\新文件.rs\n+new\n*** End Patch\n"}"#;
        assert_eq!(
            files_of("apply_patch", multi, usize::MAX),
            vec![r"crates\a.rs".to_string(), r"示例\新文件.rs".to_string()],
            "多文件补丁逐个报；JSON 转义的双反斜杠要还原成分隔符，非 ASCII 文件名原样保留"
        );
        assert_eq!(
            files_of("apply_patch", multi, 1),
            files_of("apply_patch", multi, usize::MAX),
            "逐片段到达与整段喂必须同一个结论"
        );
        assert_eq!(
            files_of(
                "apply_patch",
                r#"{"patch":"*** Begin Patch\n*** Update File: a.r"#,
                usize::MAX
            ),
            Vec::<String>::new(),
            "header 还在吐（未收尾的行）不得报半截文件名"
        );
        assert_eq!(
            files_of("write", WRITE_ARGS, usize::MAX),
            Vec::<String>::new(),
            "write 的目标文件是参数键，不是补丁文法"
        );

        let mut raw = RawPatchLineEstimator::default();
        for fragment in [
            "*** Begin Patch\n*** Update File: ",
            "crates\\a.rs\n@@\n-x\n+X\n*** End Patch\n",
        ] {
            raw.push_fragment(fragment);
        }
        assert_eq!(raw.target_files(), vec![r"crates\a.rs".to_string()]);
    }
}
