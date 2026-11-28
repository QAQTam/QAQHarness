//! TS 前置解析与擦除流水线（ADR-0049 §决策六·11）：`oxc_parser` 解析 →
//! `oxc_semantic` Scoping → `oxc_transformer` 剥除 TS 类型 → `oxc_codegen` 产 JS。
//!
//! 模型提交的 `code` 是 **FunctionBody**（`async function __qaq_main__` 的函数体），
//! 由本模块自动包裹、解析、剥类型后回传纯 JS 包装函数。
//!
//! 两条硬性产出契约：
//! 1. **语法错行号还原**：解析诊断的 span 位于包装坐标，必须减去包装头偏移
//!    （`WRAPPER_HEAD_LINES`）换算回用户代码原始行号，再映射为
//!    `ToolFailure { stage: ArgsDecode, code: field_violation }`（红→绿反证：
//!    不减偏移则模型看到的行号系统性 +1，自纠必失败）；
//! 2. **单函数体守卫**：剥除后的顶层 AST 必须恰好是 1 个函数声明。用户代码里
//!    `};` 早闭合后夹带的任何顶层语句（如 `require("fs")`）都会使顶层语句数 >1，
//!    直接拒绝——不允许绕过 `tools` 注入面在顶层执行任何东西。

use std::path::PathBuf;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Program, Statement};
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::Span;
use oxc_transformer::{TransformOptions, Transformer};
use qaqh_tool_core::v2::{ErrorDetail, ErrorStage, ToolErrorCode, ToolFailure};

/// 包装头：用户代码作为此 async 函数的函数体注入。
/// 行数变化时必须同步 [`WRAPPER_HEAD_LINES`]（行号还原契约）。
pub const WRAPPER_HEAD: &str = "async function __qaq_main__(tools, state, console) {\n";

/// 包装尾：函数体后闭合。
pub const WRAPPER_TAIL: &str = "\n}\n";

/// 包装头行数（行号还原用）。
pub const WRAPPER_HEAD_LINES: u32 = 1;

/// TS 语法/流水线失败：携带还原后的用户坐标，直接映射 `ToolFailure`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsSyntaxFailure {
    /// 还原后的用户代码行号（1 基；`None` = 无法定位，如单函数体守卫触发）。
    pub user_line: Option<u32>,
    /// 还原后的用户代码列号（1 基；列不还原，保持包装列即可）。
    pub user_column: Option<u32>,
    /// 包装坐标系原始行号（审计面保留）。
    pub wrapper_line: Option<u32>,
    /// 诊断主消息。
    pub message: String,
    /// 诊断建议（oxc help）。
    pub help: Option<String>,
}

impl TsSyntaxFailure {
    /// 映射为冻结契约 `ToolFailure`（ADR：语法错 → `ArgsDecode / FieldViolation`）。
    pub fn into_tool_failure(self) -> ToolFailure {
        let location = match (self.user_line, self.user_column) {
            (Some(line), Some(col)) => format!("line {line}, column {col}"),
            (Some(line), None) => format!("line {line}"),
            _ => "unknown location".to_string(),
        };
        let message = format!("typescript syntax error at {location}: {}", self.message);
        ToolFailure::new(
            ErrorStage::ArgsDecode,
            ToolErrorCode::field_violation(),
            ErrorDetail::FieldViolation {
                field: "code".to_string(),
                reason: message,
            },
        )
        .with_hint(format!(
            "Fix the TypeScript at user line {} and resend run_code.",
            self.user_line.map_or_else(|| "unknown".to_string(), |l| l.to_string())
        ))
        .with_cause(format!(
            "wrapper_line={wrapper_line:?} help={help:?}",
            wrapper_line = self.wrapper_line,
            help = self.help,
        ))
    }
}

/// 单函数体守卫触发（顶层语句数 != 1 或首语句非函数声明）。
pub const GUARD_MESSAGE: &str =
    "code must be a single function body; top-level statements outside the wrapped function are rejected";

/// 把用户 FunctionBody 包裹为完整 TS 模块文本。
pub fn wrap_function_body(user_code: &str) -> String {
    format!("{WRAPPER_HEAD}{user_code}{WRAPPER_TAIL}")
}

/// 从包装诊断的 span 还原用户坐标（剥除流水线失败路径的唯一入口）。
fn restore_user_position(wrapper_text: &str, span: Span) -> (Option<u32>, Option<u32>, Option<u32>) {
    let offset = span.start as usize;
    let before = wrapper_text.get(..offset).unwrap_or_default();
    let wrapper_line = before.matches('\n').count() as u32 + 1;
    // 列号：span 起点在本行的偏移 + 1。包装头单行，行首对齐后列不变。
    let line_start = before.rfind('\n').map_or(0, |pos| pos + 1);
    let column = (offset - line_start + 1) as u32;
    // 用户坐标 = 包装坐标 - 头偏移；跨不出头（span 落在包装头里）时不再还原。
    let user_line = wrapper_line.checked_sub(WRAPPER_HEAD_LINES).filter(|l| *l >= 1);
    let user_column = if user_line.is_some() { Some(column) } else { None };
    let user_line = user_line.map(|l| l.max(1));
    (user_line, user_column, Some(wrapper_line))
}

fn first_error_span_and_text(
    diagnostics: &oxc_diagnostics::Diagnostics,
) -> Option<(Span, String, Option<String>)> {
    let error = diagnostics
        .clone()
        .into_vec()
        .into_iter()
        .find(|d| d.severity == oxc_diagnostics::Severity::Error)?;
    let span = error.labels.first().map_or(Span::new(0, 0), |label| label.span());
    Some((span, error.message.to_string(), error.help.as_ref().map(|h| h.to_string())))
}

/// TS 剥除流水线：用户 FunctionBody → 纯 JS `async function __qaq_main__` 文本。
///
/// 失败形态：语法/语义诊断 → [`TsSyntaxFailure`]；单函数体守卫触发 →
/// `TsSyntaxFailure { user_line: None, .. GUARD_MESSAGE }`。
pub fn strip_function_body_ts(user_code: &str) -> Result<String, TsSyntaxFailure> {
    let wrapper = wrap_function_body(user_code);
    let guard = TsSyntaxFailure {
        user_line: None,
        user_column: None,
        wrapper_line: None,
        message: GUARD_MESSAGE.to_string(),
        help: Some("submit only the body of an async function (erasable TypeScript)".to_string()),
    };

    let allocator = Allocator::default();
    // TS 模块形态解析（import/export 在函数体内本就不合法，仅取 TS 剥除路径）。
    let source_type = oxc_span::SourceType::default().with_typescript(true);
    let parsed = Parser::new(&allocator, wrapper.as_str(), source_type).parse();
    if parsed.diagnostics.has_errors() {
        let (span, message, help) = first_error_span_and_text(&parsed.diagnostics)
            .unwrap_or((Span::new(0, 0), "typescript parse failed".to_string(), None));
        let (user_line, user_column, wrapper_line) = restore_user_position(&wrapper, span);
        return Err(TsSyntaxFailure { user_line, user_column, wrapper_line, message, help });
    }

    let mut program: Program<'_> = parsed.program;

    // 语义分析：transformer API 形态要求 Scoping；同时启用语法错误检查与
    // enum 降级求值（oxc 0.160：enum 变换强制要求 with_enum_eval(true)）。
    let semantic =
        SemanticBuilder::new().with_check_syntax_error(true).with_enum_eval(true).build(&program);
    if semantic.diagnostics.has_errors() {
        let (span, message, help) = first_error_span_and_text(&semantic.diagnostics)
            .unwrap_or((Span::new(0, 0), "semantic analysis failed".to_string(), None));
        let (user_line, user_column, wrapper_line) = restore_user_position(&wrapper, span);
        return Err(TsSyntaxFailure { user_line, user_column, wrapper_line, message, help });
    }
    let scoping = semantic.semantic.into_scoping();

    // TS 类型剥除（默认 TypeScriptOptions：剥注释外的类型语法 + enum 降级）。
    let transformer =
        Transformer::new(&allocator, &PathBuf::from("ptc_inline.ts"), &TransformOptions::default());
    let transformed = transformer.build_with_scoping(scoping, &mut program);
    if transformed.diagnostics.has_errors() {
        let (span, message, help) = first_error_span_and_text(&transformed.diagnostics)
            .unwrap_or((Span::new(0, 0), "typescript strip failed".to_string(), None));
        let (user_line, user_column, wrapper_line) = restore_user_position(&wrapper, span);
        return Err(TsSyntaxFailure { user_line, user_column, wrapper_line, message, help });
    }

    // ── 单函数体守卫（快路径在 AST 上做，不依赖 codegen 文本猜测）──────
    let is_single_function = program.body.len() == 1
        && matches!(program.body.first(), Some(Statement::FunctionDeclaration(_)));
    if !is_single_function {
        return Err(guard);
    }

    let generated = Codegen::new().build(&program);
    Ok(generated.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 红场景（守卫缺失）：不减包装头偏移 → 用户第 3 行会被报成第 4 行。
    /// 绿场景：还原 user_line == 3，且映射为 ArgsDecode / field_violation。
    #[test]
    fn syntax_error_restores_user_line_and_maps_to_argsdecode() {
        let user_code = "let a: number = 1;\nconst s: string = \"ok\";\nconst broken = {;\n";
        let failure = strip_function_body_ts(user_code).expect_err("syntax error must fail strip");
        assert_eq!(failure.user_line, Some(3), "must restore user line 3 (wrapper line 4 minus header offset 1)");
        assert_eq!(failure.wrapper_line, Some(4));
        let tool_failure = failure.clone().into_tool_failure();
        assert_eq!(tool_failure.stage, ErrorStage::ArgsDecode);
        assert_eq!(tool_failure.code.as_str(), "field_violation");
        assert!(matches!(tool_failure.detail, ErrorDetail::FieldViolation { .. }));
        let rendered = tool_failure.audit_text();
        assert!(rendered.contains("line 3"), "model face must carry restored line: {rendered}");
    }

    /// 类型剥除：注解消失、enum 降级为运行期对象（ADR「评估开启 enum 降级」）。
    #[test]
    fn strip_erases_annotations_and_downlevels_enum() {
        let user_code = "type Kind = \"a\" | \"b\";\ninterface Shape { w: number }\n\
            enum Color { Red = 1, Green }\nconst w: number = (1 as number) + Color.Red;\n\
            return { w, green: Color.Green };";
        let js = strip_function_body_ts(user_code).expect("erasable TS + enum must strip");
        assert!(!js.contains("number"), "type annotations must be erased: {js}");
        assert!(!js.contains("interface"), "interfaces must vanish: {js}");
        assert!(js.contains("Green"), "enum members must be downleveled to runtime objects: {js}");
        // 剥除后必须仍是单函数体（守卫自检）。
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, js.as_str(), oxc_span::SourceType::default()).parse();
        assert!(
            !parsed.diagnostics.has_errors(),
            "stripped JS must re-parse clean: {:?}",
            parsed.diagnostics.into_vec()
        );
    }

    /// 顶层走私：`};` 早闭合后夹带顶层语句必然产生语法错（包装尾括号失衡），
    /// strip 拒绝并映射 ArgsDecode；AST 层单函数体守卫作为纵深防御存在。
    /// 错误 span 落在孤儿化的包装尾括号上（用户 3 行 → 包装第 5 行），
    /// 行号还原契约保持 包装行 − 头偏移 的一致性。
    #[test]
    fn guard_rejects_top_level_statements_after_early_close() {
        let smuggled = "return 1;\n};\nrequire(\"fs\");";
        let failure = strip_function_body_ts(smuggled).expect_err("top-level smuggle must fail");
        assert_ne!(failure.message, GUARD_MESSAGE, "parse must fail before AST guard here");
        assert_eq!(failure.wrapper_line, Some(5), "orphaned wrapper tail brace");
        assert_eq!(failure.user_line, Some(4), "restored consistently: 5 - 1");
        let tool_failure = failure.into_tool_failure();
        assert_eq!(tool_failure.stage, ErrorStage::ArgsDecode);
    }
}
