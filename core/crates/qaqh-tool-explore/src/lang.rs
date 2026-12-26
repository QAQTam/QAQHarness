use std::path::Path;
use std::time::{Duration, Instant};

use tree_sitter::{Language, Node, ParseOptions, Parser, ParseState};

use qaqh_tool_core::walk_limit::WalkLimit;

const PER_FILE_PARSE_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_SIGS_PER_FILE: usize = 20;
const MAX_IMPORTS_PER_FILE: usize = 16;
const MAX_SIG_CHARS: usize = 100;
const MAX_IMPORT_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Lang {
    Rust,
    C,
    Cpp,
    TypeScript,
    Tsx,
    JavaScript,
    Java,
    Kotlin,
}

impl Lang {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "c" => Some(Self::C),
            "h" | "hh" | "hpp" | "hxx" | "cc" | "cpp" | "cxx" => Some(Self::Cpp),
            "ts" | "mts" | "cts" | "ets" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "java" => Some(Self::Java),
            "kt" | "kts" => Some(Self::Kotlin),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::C => "C",
            Self::Cpp => "C/C++",
            Self::TypeScript => "TS",
            Self::Tsx => "TSX",
            Self::JavaScript => "JS",
            Self::Java => "Java",
            Self::Kotlin => "Kotlin",
        }
    }

    fn ts_language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ExtractedSymbols {
    pub(crate) symbols: Vec<String>,
    pub(crate) imports: Vec<String>,
    pub(crate) timed_out: bool,
}

pub(crate) fn extract_ast(
    lang: Lang,
    source: &str,
    limit: &WalkLimit,
) -> ExtractedSymbols {
    let mut parser = Parser::new();
    if parser.set_language(&lang.ts_language()).is_err() {
        return ExtractedSymbols::default();
    }

    let deadline = Instant::now() + PER_FILE_PARSE_TIMEOUT;
    let mut timed_out = false;
    let mut progress = |_state: &ParseState| {
        if limit.stopped().is_some() || Instant::now() >= deadline {
            timed_out = true;
            true
        } else {
            false
        }
    };
    let bytes = source.as_bytes();
    let mut read_chunk = |byte_offset: usize, _position: tree_sitter::Point| {
        bytes.get(byte_offset..).unwrap_or(&[])
    };
    let options = ParseOptions::new().progress_callback(&mut progress);
    let Some(tree) = parser.parse_with_options(&mut read_chunk, None, Some(options))
    else {
        return ExtractedSymbols {
            timed_out,
            ..ExtractedSymbols::default()
        };
    };

    let mut out = ExtractedSymbols {
        timed_out,
        ..ExtractedSymbols::default()
    };
    let root = tree.root_node();
    collect_children(lang, root, source, 0, &mut out);
    out
}

fn collect_children(
    lang: Lang,
    node: Node<'_>,
    source: &str,
    depth: usize,
    out: &mut ExtractedSymbols,
) {
    if depth > 2 {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.symbols.len() >= MAX_SIGS_PER_FILE && out.imports.len() >= MAX_IMPORTS_PER_FILE {
            break;
        }
        visit_node(lang, child, source, depth, out);
    }
}

fn visit_node(
    lang: Lang,
    node: Node<'_>,
    source: &str,
    depth: usize,
    out: &mut ExtractedSymbols,
) {
    let kind = node.kind();
    match lang {
        Lang::Rust => match kind {
            "use_declaration" => push_import(node, source, out),
            "function_item" | "struct_item" | "enum_item" | "trait_item" | "type_item"
            | "const_item" | "static_item" | "mod_item" => {
                push_sig(node, source, depth, out);
            }
            "impl_item" => {
                push_sig(node, source, depth, out);
                if let Some(body) = node.child_by_field_name("body") {
                    collect_children(lang, body, source, depth + 1, out);
                }
            }
            _ => {}
        },
        Lang::C | Lang::Cpp => match kind {
            "preproc_include" => push_import(node, source, out),
            "function_definition" | "type_definition" | "enum_specifier" => {
                push_sig(node, source, depth, out);
            }
            "struct_specifier" | "class_specifier" => {
                push_sig(node, source, depth, out);
                if let Some(body) = node.child_by_field_name("body") {
                    collect_children(lang, body, source, depth + 1, out);
                }
            }
            "namespace_definition" => {
                push_sig(node, source, depth, out);
                if let Some(body) = node.child_by_field_name("body") {
                    collect_children(lang, body, source, depth + 1, out);
                }
            }
            "field_declaration_list" | "declaration_list" => {
                collect_children(lang, node, source, depth, out);
            }
            "declaration" => {
                if depth == 0 {
                    let sig = first_header_line(node, source, MAX_SIG_CHARS);
                    if sig.contains('(') && !sig.contains('=') {
                        push_raw_sig(&sig, depth, out);
                    }
                }
            }
            _ => {}
        },
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => match kind {
            "import_statement" => push_import(node, source, out),
            "export_statement" => {
                if let Some(decl) = node.child_by_field_name("declaration") {
                    visit_node(lang, decl, source, depth, out);
                } else {
                    push_sig(node, source, depth, out);
                }
            }
            "function_declaration" | "type_alias_declaration" | "enum_declaration" => {
                push_sig(node, source, depth, out);
            }
            "class_declaration" | "interface_declaration" => {
                push_sig(node, source, depth, out);
                if let Some(body) = node.child_by_field_name("body") {
                    collect_children(lang, body, source, depth + 1, out);
                }
            }
            "method_definition" | "method_signature" => {
                if depth > 0 {
                    push_sig(node, source, depth, out);
                }
            }
            "lexical_declaration" if depth == 0 => {
                let sig = first_header_line(node, source, MAX_SIG_CHARS);
                if sig.contains("=>") || sig.contains("function") || sig.contains("require(") {
                    push_raw_sig(&sig, depth, out);
                }
            }
            _ => {}
        },
        Lang::Java => match kind {
            "import_declaration" => push_import(node, source, out),
            "package_declaration" => push_sig(node, source, depth, out),
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                push_sig(node, source, depth, out);
                if let Some(body) = node.child_by_field_name("body") {
                    collect_children(lang, body, source, depth + 1, out);
                }
            }
            "method_declaration" | "constructor_declaration" => {
                push_sig(node, source, depth, out);
            }
            _ => {}
        },
        Lang::Kotlin => match kind {
            "import_header" | "import" => push_import(node, source, out),
            "import_list" => collect_children(lang, node, source, depth, out),
            "package_header" => push_sig(node, source, depth, out),
            "class_declaration" | "object_declaration" => {
                push_sig(node, source, depth, out);
                let mut cursor = node.walk();
                for child in node.children(&mut cursor) {
                    if child.kind() == "class_body" {
                        collect_children(lang, child, source, depth + 1, out);
                    }
                }
            }
            "function_declaration" => push_sig(node, source, depth, out),
            _ => {}
        },
    }
}

fn push_import(node: Node<'_>, source: &str, out: &mut ExtractedSymbols) {
    if out.imports.len() >= MAX_IMPORTS_PER_FILE {
        return;
    }
    let Some(raw) = source.get(node.start_byte()..node.end_byte()) else {
        return;
    };
    let collapsed = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let cleaned = collapsed.trim().trim_end_matches(';').trim();
    let text = truncate_chars(cleaned, MAX_IMPORT_CHARS);
    if !text.is_empty() && !out.imports.contains(&text) {
        out.imports.push(text);
    }
}

fn push_sig(node: Node<'_>, source: &str, depth: usize, out: &mut ExtractedSymbols) {
    let text = first_header_line(node, source, MAX_SIG_CHARS);
    push_raw_sig(&text, depth, out);
}

fn push_raw_sig(text: &str, depth: usize, out: &mut ExtractedSymbols) {
    if text.is_empty() || out.symbols.len() >= MAX_SIGS_PER_FILE {
        return;
    }
    let formatted = if depth > 0 {
        format!("  {text}")
    } else {
        text.to_owned()
    };
    out.symbols.push(formatted);
}

fn first_header_line(node: Node<'_>, source: &str, max_chars: usize) -> String {
    let Some(raw) = source.get(node.start_byte()..node.end_byte()) else {
        return String::new();
    };
    let head = raw
        .split(['{', '\n', '\r'])
        .next()
        .unwrap_or(raw)
        .trim()
        .trim_end_matches(';')
        .trim();
    truncate_chars(head, max_chars)
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let cut = text
        .char_indices()
        .nth(max_chars.saturating_sub(1))
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    format!("{}…", text.get(..cut).unwrap_or_default())
}

pub(crate) fn import_stems(import_line: &str) -> Vec<String> {
    let mut stems = Vec::new();
    let trimmed = import_line.trim();
    if let Some(rest) = trimmed.strip_prefix("#include") {
        let cleaned = rest
            .trim()
            .trim_matches(['"', '<', '>']);
        if let Some(stem) = Path::new(cleaned).file_stem().and_then(|s| s.to_str()) {
            stems.push(stem.to_ascii_lowercase());
        }
        return stems;
    }
    let tokens = trimmed.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    for token in tokens {
        if token.len() >= 3
            && !matches!(
                token,
                "use" | "crate" | "super" | "self" | "pub" | "import" | "from" | "export"
                    | "require" | "type" | "static" | "const" | "std" | "core" | "alloc"
                    | "tokio" | "serde" | "java" | "javax" | "kotlin" | "android" | "androidx"
            )
        {
            stems.push(token.to_ascii_lowercase());
        }
    }
    stems
}
