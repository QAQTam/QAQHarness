//! AST 代码高亮(M5):tree-sitter-highlight 单发高亮路径。
//!
//! 借鉴 zed 的设计(不搬 GPL 代码):`highlight_text_resolved` 的
//! 「直接 parse→query→runs,不进 buffer/syntax_map」思想,以及
//! `TextHighlightCache` 的「内容寻址缓存,未变代码块跨解析复用」思想。
//! query 文件取自 nvim-treesitter(Apache-2.0,见 assets/queries/README)。
//! 无语言 / 未注册语言的代码块走纯样式 fallback(markdown.rs 侧)。

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use gpui_kit::FontStyle;
use gpui_kit::HighlightStyle;
use gpui_kit::StyledText;
use gpui_kit::px;
use tree_sitter_highlight::HighlightConfiguration;
use tree_sitter_highlight::HighlightEvent;
use tree_sitter_highlight::Highlighter;

use qaqh_gpui_kit::theme::Palette;

/// 捕获名表(与 configure 对齐;查询里未列出的捕获渲染为无样式)。
const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "boolean",
    "comment",
    "constant",
    "constant.builtin",
    "constant.macro",
    "constructor",
    "embedded",
    "error",
    "function",
    "function.builtin",
    "function.call",
    "function.macro",
    "include",
    "keyword",
    "keyword.command",
    "keyword.function",
    "keyword.import",
    "keyword.iterator",
    "keyword.modifier",
    "keyword.operator",
    "keyword.return",
    "keyword.type",
    "label",
    "method",
    "module",
    "number",
    "operator",
    "parameter",
    "property",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "repeat",
    "spell",
    "string",
    "string.escape",
    "string.special",
    "tag",
    "tag.attribute",
    "type",
    "type.builtin",
    "type.definition",
    "type.qualifier",
    "variable",
    "variable.builtin",
    "variable.member",
    "variable.parameter",
];

/// info string → 引擎语言键。
fn canonical(lang: &str) -> Option<&'static str> {
    match lang.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Some("rust"),
        "python" | "py" | "pyw" => Some("python"),
        "javascript" | "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "typescript" | "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "go" | "golang" => Some("go"),
        "json" | "jsonc" => Some("json"),
        "bash" | "sh" | "shell" | "zsh" => Some("bash"),
        _ => None,
    }
}

/// 引擎 + 内容寻址缓存:(语言, 源哈希) → runs。
/// 流式时只有内容变化的块重算,已完成块跨帧复用同一 Arc。
/// 高亮缓存字节帽(4 MiB):任何时刻驻留 runs 表体恒不超此值。
pub const HIGHLIGHT_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;
/// 条目帽(字节帽之外的兜底)。
const HIGHLIGHT_CACHE_MAX_ENTRIES: usize = 256;

type Runs = Arc<Vec<(Range<usize>, usize)>>;
type CacheKey = (&'static str, u64);

/// 单个 grammar 的惰性构造器:首次命中该语言时才编译 query 与 grammar。
type GrammarLoader = fn() -> Option<HighlightConfiguration>;

macro_rules! loader {
    ($name:ident, $key:literal, $query:literal, $language:expr) => {
        fn $name() -> Option<HighlightConfiguration> {
            let mut config = HighlightConfiguration::new(
                $language.into(),
                $key,
                include_str!($query),
                "",
                "",
            )
            .ok()?;
            config.configure(HIGHLIGHT_NAMES);
            Some(config)
        }
    };
}

// query 路径相对本源文件:crates/<crate>/src → 仓库根 assets(三层上溯)。
loader!(load_rust, "rust", "../../../assets/queries/rust.scm", tree_sitter_rust::LANGUAGE);
loader!(load_python, "python", "../../../assets/queries/python.scm", tree_sitter_python::LANGUAGE);
loader!(load_javascript, "javascript", "../../../assets/queries/javascript.scm", tree_sitter_javascript::LANGUAGE);
loader!(load_typescript, "typescript", "../../../assets/queries/typescript.scm", tree_sitter_typescript::LANGUAGE_TYPESCRIPT);
loader!(load_go, "go", "../../../assets/queries/go.scm", tree_sitter_go::LANGUAGE);
loader!(load_json, "json", "../../../assets/queries/json.scm", tree_sitter_json::LANGUAGE);
loader!(load_bash, "bash", "../../../assets/queries/bash.scm", tree_sitter_bash::LANGUAGE);

/// 7 种语言的惰性 grammar 表:未使用的语言零初始化内存。
const GRAMMARS: &[(&str, GrammarLoader)] = &[
    ("rust", load_rust),
    ("python", load_python),
    ("javascript", load_javascript),
    ("typescript", load_typescript),
    ("go", load_go),
    ("json", load_json),
    ("bash", load_bash),
];

/// 引擎 + 内容寻址缓存:(语言, 源哈希) → runs。
/// 流式时只有内容变化的块重算,已完成块跨帧复用同一 Arc;缓存按字节 LRU 淘汰。
struct Engine {
    configs: HashMap<&'static str, HighlightConfiguration>,
    cache: HashMap<CacheKey, Runs>,
    /// 访问序 LRU:命中/写入压入 `(key, stamp)`,淘汰时跳过过期 stamp。
    order: VecDeque<(CacheKey, u64)>,
    stamp: HashMap<CacheKey, u64>,
    seq: u64,
    bytes: usize,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            configs: HashMap::new(),
            cache: HashMap::new(),
            order: VecDeque::new(),
            stamp: HashMap::new(),
            seq: 0,
            bytes: 0,
        }
    }
}

impl Engine {
    fn new() -> Self {
        Self::default()
    }

    /// 首次命中该语言时编译配置(未命中返回 `None`,不登记)。
    fn config(&mut self, lang: &'static str) -> Option<&HighlightConfiguration> {
        if !self.configs.contains_key(lang) {
            let loader = GRAMMARS
                .iter()
                .find(|(key, _)| *key == lang)
                .map(|(_, loader)| *loader)?;
            self.configs.insert(lang, loader()?);
        }
        self.configs.get(lang)
    }

    fn highlight(&mut self, lang: &'static str, code: &str) -> Option<Runs> {
        let key: CacheKey = (lang, fnv1a(code));
        if let Some(runs) = self.cache.get(&key).cloned() {
            self.touch(key);
            return Some(runs);
        }
        let runs = {
            let config = self.config(lang)?;
            let mut highlighter = Highlighter::new();
            let events = highlighter
                .highlight(config, code.as_bytes(), None, |_| None)
                .ok()?;
            let mut runs = Vec::new();
            let mut current: Option<usize> = None;
            for event in events.flatten() {
                match event {
                    HighlightEvent::HighlightStart(index) => current = Some(index.0),
                    HighlightEvent::HighlightEnd => current = None,
                    HighlightEvent::Source { start, end } => {
                        if let Some(index) = current {
                            runs.push((start..end, index));
                        }
                    }
                }
            }
            Arc::new(runs)
        };
        self.insert(key, runs.clone());
        Some(runs)
    }

    fn insert(&mut self, key: CacheKey, runs: Runs) {
        let added = runs_bytes(&runs);
        if let Some(old) = self.cache.insert(key, runs) {
            self.bytes = self.bytes.saturating_sub(runs_bytes(&old));
        }
        self.bytes += added;
        self.touch(key);
        self.enforce_cache_budget();
    }

    fn touch(&mut self, key: CacheKey) {
        self.seq += 1;
        self.stamp.insert(key, self.seq);
        self.order.push_back((key, self.seq));
        let cap = self.cache.len().saturating_mul(4) + 64;
        if self.order.len() > cap {
            let stamp = &self.stamp;
            self.order
                .retain(|(k, seq)| stamp.get(k).copied() == Some(*seq));
            if self.order.capacity() > cap * 2 {
                self.order.shrink_to(cap);
            }
        }
    }

    /// 超字节/超条数即逐出最旧项(单条超帽的巨条目最终会被自己逐出,帽恒成立)。
    fn enforce_cache_budget(&mut self) {
        while self.bytes > HIGHLIGHT_CACHE_MAX_BYTES
            || self.cache.len() > HIGHLIGHT_CACHE_MAX_ENTRIES
        {
            let Some((key, stamp)) = self.order.pop_front() else {
                break;
            };
            if self.stamp.get(&key).copied() != Some(stamp) {
                continue;
            }
            self.stamp.remove(&key);
            if let Some(runs) = self.cache.remove(&key) {
                self.bytes = self.bytes.saturating_sub(runs_bytes(&runs));
            }
        }
    }

    #[cfg(test)]
    /// 已初始化 grammar 数(惰性初始化口径)。
    fn loaded_grammars(&self) -> usize {
        self.configs.len()
    }

    #[cfg(test)]
    /// 缓存驻留字节数。
    fn cache_bytes(&self) -> usize {
        self.bytes
    }

    #[cfg(test)]
    /// 直接写入缓存条目(字节帽/淘汰策略单测用,与 `highlight` 走同一淘汰路径)。
    fn insert_runs(&mut self, lang: &'static str, salt: u64, runs: Runs) {
        self.insert((lang, salt), runs);
    }
}

fn runs_bytes(runs: &[(Range<usize>, usize)]) -> usize {
    runs.len() * std::mem::size_of::<(Range<usize>, usize)>()
}

/// FNV-1a 64 位内容哈希(markdown 缓存与本模块共用)。
pub fn fnv1a(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();

/// 捕获名 → 样式(主题色板驱动,亮暗自适应)。
fn name_style(name: &str, t: &Palette) -> HighlightStyle {
    if name.starts_with("comment") || name == "spell" {
        return HighlightStyle {
            color: Some(t.syn_comment),
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        };
    }
    match name {
        "string" | "string.escape" | "string.special" | "embedded" => HighlightStyle {
            color: Some(t.syn_string),
            ..Default::default()
        },
        "number" | "boolean" | "constant" | "constant.builtin" | "constant.macro" | "label" => {
            HighlightStyle {
                color: Some(t.syn_number),
                ..Default::default()
            }
        }
        "function" | "function.builtin" | "function.call" | "function.macro" | "method"
        | "attribute" => HighlightStyle {
            color: Some(t.syn_function),
            ..Default::default()
        },
        "type" | "type.builtin" | "type.definition" | "type.qualifier" | "constructor" | "module"
        | "tag" | "variable.builtin" => HighlightStyle {
            color: Some(t.syn_type),
            ..Default::default()
        },
        "keyword" | "keyword.command" | "keyword.function" | "keyword.import"
        | "keyword.iterator" | "keyword.modifier" | "keyword.operator" | "keyword.return"
        | "keyword.type" | "repeat" | "include" | "operator" => HighlightStyle {
            color: Some(t.syn_keyword),
            ..Default::default()
        },
        "punctuation.bracket" | "punctuation.delimiter" | "punctuation.special" | "tag.attribute" => {
            HighlightStyle {
                color: Some(t.faint),
                ..Default::default()
            }
        }
        "error" => HighlightStyle {
            color: Some(t.bad),
            underline: Some(gpui_kit::UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: true,
            }),
            ..Default::default()
        },
        _ => HighlightStyle::default(),
    }
}

/// 计算代码文本的 AST 语法高亮区间;未知语言或解析失败返回空 Vec。
pub fn highlight_spans(
    code: &str,
    lang: Option<&str>,
    t: &Palette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(runs) = lang.and_then(canonical).and_then(|lang| {
        let engine = ENGINE.get_or_init(|| Mutex::new(Engine::new()));
        let mut guard = engine.lock().expect("highlight engine mutex poisoned");
        guard.highlight(lang, code)
    }) else {
        return Vec::new();
    };
    runs.iter()
        .map(|(range, index)| (range.clone(), name_style(HIGHLIGHT_NAMES[*index], t)))
        .collect()
}

/// 整段多行代码统一做 AST 高亮后再切分回每行局部偏移,保留跨行注释/字符串上下文。
pub fn highlight_lines(
    lines: &[&str],
    lang: Option<&str>,
    t: &Palette,
) -> Vec<Vec<(Range<usize>, HighlightStyle)>> {
    let mut per_line = vec![Vec::new(); lines.len()];
    if lines.is_empty() {
        return per_line;
    }
    let joined = lines.join("\n");
    let spans = highlight_spans(&joined, lang, t);
    if spans.is_empty() {
        return per_line;
    }

    let mut line_bounds = Vec::with_capacity(lines.len());
    let mut offset = 0usize;
    for line in lines {
        let end = offset + line.len();
        line_bounds.push(offset..end);
        offset = end + 1;
    }

    for (span, style) in spans {
        if span.start >= span.end {
            continue;
        }
        let first_line = line_bounds.partition_point(|bound| bound.end <= span.start);
        for (line_idx, bound) in line_bounds.iter().enumerate().skip(first_line) {
            if bound.start >= span.end {
                break;
            }
            let local_start = span.start.saturating_sub(bound.start);
            let local_end = span.end.min(bound.end).saturating_sub(bound.start);
            if local_start < local_end {
                per_line[line_idx].push((local_start..local_end, style));
            }
        }
    }
    per_line
}

/// 代码块文本:已知语言走 AST 高亮,否则纯样式 fallback。
pub fn code_text(code: &str, lang: Option<&str>, t: &Palette) -> StyledText {
    let spans = highlight_spans(code, lang, t);
    if spans.is_empty() {
        StyledText::new(code.to_owned())
    } else {
        StyledText::new(code.to_owned()).with_highlights(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::{Engine, HIGHLIGHT_CACHE_MAX_BYTES, highlight_lines};
    use qaqh_gpui_kit::theme::{Appearance, Palette, ThemePreset};

    /// 宪法 #12 反证:grammar 必须按首次命中惰性初始化,缓存按 4 MiB 字节帽淘汰。
    #[test]
    fn highlight_cache_caps_bytes_and_lazy_loads_grammars() {
        let mut engine = Engine::new();
        assert_eq!(
            engine.loaded_grammars(),
            0,
            "启动即预载 grammar(应为首次命中才初始化)"
        );
        let runs = engine
            .highlight("rust", "fn main() { let x = 1; }")
            .expect("rust 高亮失败");
        assert!(!runs.is_empty(), "rust 无高亮 runs");
        assert_eq!(
            engine.loaded_grammars(),
            1,
            "未使用语言也被初始化"
        );

        let run = 32;
        let per_entry = run * 40_000;
        for salt in 0..6u64 {
            engine.insert_runs(
                "rust",
                salt,
                std::sync::Arc::new(vec![(0..0, 0usize); 40_000]),
            );
            engine.enforce_cache_budget();
        }
        assert!(
            engine.cache_bytes() <= HIGHLIGHT_CACHE_MAX_BYTES,
            "高亮缓存字节超帽:{} (单条目 {per_entry})",
            engine.cache_bytes()
        );
    }

    /// 宪法 #12 反证:热点代码块连续命中 10,000 次时,LRU `order` 队列不得无界增长。
    #[test]
    fn highlight_cache_compacts_lru_order_on_repeated_hits() {
        let mut engine = Engine::new();
        let code = "fn hot() -> usize { 42 }";
        for _ in 0..10_000 {
            assert!(engine.highlight("rust", code).is_some());
        }
        let cap = engine.cache.len().saturating_mul(4) + 64;
        assert!(
            engine.order.len() <= cap,
            "highlight LRU order 随命中无界增长:len={} > cap={}",
            engine.order.len(),
            cap
        );
    }

    /// 资产集成冒烟:7 个 query 全部能随 grammar 编译加载(Apache query +
    /// MIT grammar 与 highlight 运行时 ABI 兼容),并产出非空 runs。
    /// 这是唯一能验证 assets/queries 与 grammar ABI 的路径,编译期查不出。
    #[test]
    fn engine_loads_all_queries_and_highlights() {
        let mut engine = Engine::new();
        let langs = ["rust", "python", "javascript", "typescript", "go", "json", "bash"];
        for lang in langs {
            assert!(
                engine.config(lang).is_some(),
                "{lang} query 加载失败(assets/queries/{lang}.scm 与 grammar 不兼容)"
            );
            let code = match lang {
                "rust" => "fn main() { let x = 1; }",
                "python" => "def f(x):\n    return x + 1",
                "javascript" | "typescript" => "function f(x) { return x ?? 1; }",
                "go" => "func f(x int) int { return x }",
                "json" => "{\"a\": 1}",
                "bash" => "echo hi",
                _ => continue,
            };
            let runs = engine
                .highlight(lang, code)
                .unwrap_or_else(|| panic!("{lang} 高亮产出为空"));
            assert!(!runs.is_empty(), "{lang} 无高亮 runs");
        }
    }

    #[test]
    fn highlight_lines_preserves_multiline_comments_across_lines() {
        let palette = Palette::for_appearance(Appearance::Dark, ThemePreset::WarmPaper);
        let lines = ["/* block comment", "still comment */ let x = 1;"];
        let per_line = highlight_lines(&lines, Some("rust"), &palette);
        assert_eq!(per_line.len(), 2);
        assert!(
            per_line[0]
                .iter()
                .any(|(range, style)| *range == (0..16) && style.color == Some(palette.syn_comment))
        );
        assert!(
            per_line[1]
                .iter()
                .any(|(range, style)| *range == (0..16) && style.color == Some(palette.syn_comment))
        );
        assert!(
            per_line[1]
                .iter()
                .any(|(_, style)| style.color == Some(palette.syn_keyword))
        );
    }
}
