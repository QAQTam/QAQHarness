use std::collections::HashSet;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use qaqh_tools::workspace::execution::AuditCausalSeed;
use qaqh_tools::workspace::registration::build_tool_manager;
use qaqh_tools::workspace::todo::MemoryTodoHost;
use qaqh_tools::workspace::tool_api::{
    CancellationToken, SandboxMode, SandboxSpec, ToolCallContext, ToolCallSource,
};
use qaqh_tools::workspace::{
    Admission, PermissionLevel, ToolCategory, ToolInvocation, ToolManager, ToolRisk,
    admit_with_context,
};

use crate::cli::oneshot::{EXIT_BLOCKED, EXIT_FAILURE, EXIT_OK, EXIT_USAGE, PermissionPolicy};

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("list") => list_cmd(&args[1..]),
        Some("schema") => schema_cmd(&args[1..]),
        Some("call") => call_cmd(&args[1..]),
        Some("--help" | "-h") | None => {
            print_usage();
            EXIT_OK
        }
        Some(other) => {
            eprintln!("qaqh tool: unknown subcommand {other}");
            print_usage();
            EXIT_USAGE
        }
    }
}

fn print_usage() {
    println!(
        "usage:\n\
         \x20 qaqh tool list [--json]\n\
         \x20 qaqh tool schema <name>\n\
         \x20 qaqh tool call <name> [<json> | -] [--cwd <dir>]\n\
         \x20                [--permission <read-only|workspace-write|full-auto>] [--json]"
    );
}

fn build_manager() -> Arc<std::sync::Mutex<ToolManager>> {
    build_tool_manager(Arc::new(MemoryTodoHost::default()))
}

fn risk_label(risk: &ToolRisk) -> &'static str {
    match risk {
        ToolRisk::ReadOnly => "read_only",
        ToolRisk::Write => "write",
        ToolRisk::Destructive => "destructive",
        ToolRisk::Administrative => "administrative",
    }
}

fn list_cmd(args: &[String]) -> i32 {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--help" | "-h" => {
                print_usage();
                return EXIT_OK;
            }
            other => {
                eprintln!("qaqh tool list: unknown flag {other}");
                return EXIT_USAGE;
            }
        }
    }
    let manager = build_manager();
    let guard = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let defs = guard.all_defs();
    if json {
        let entries: Vec<serde_json::Value> = defs
            .into_iter()
            .map(|def| {
                let descriptor = guard.lookup(&def.function.name);
                let category = descriptor
                    .map(|d| d.category.as_str())
                    .unwrap_or("unknown");
                let risk = descriptor
                    .map(|d| risk_label(&d.risk))
                    .unwrap_or("unknown");
                serde_json::json!({
                    "name": def.function.name,
                    "category": category,
                    "risk": risk,
                    "description": def.function.description,
                })
            })
            .collect();
        match serde_json::to_string_pretty(&entries) {
            Ok(text) => println!("{text}"),
            Err(error) => {
                eprintln!("qaqh tool list: serialize failed: {error}");
                return EXIT_FAILURE;
            }
        }
    } else {
        for def in defs {
            let descriptor = guard.lookup(&def.function.name);
            let category = descriptor
                .map(|d| d.category.as_str())
                .unwrap_or("unknown");
            let risk = descriptor
                .map(|d| risk_label(&d.risk))
                .unwrap_or("unknown");
            let first_line = def.function.description.lines().next().unwrap_or("");
            println!("{}\t{}\t{}\t{}", def.function.name, category, risk, first_line);
        }
    }
    EXIT_OK
}

fn schema_cmd(args: &[String]) -> i32 {
    let Some(name) = args.first().map(String::as_str) else {
        eprintln!("qaqh tool schema: tool name is required");
        print_usage();
        return EXIT_USAGE;
    };
    if matches!(name, "--help" | "-h") {
        print_usage();
        return EXIT_OK;
    }
    if args.len() > 1 {
        eprintln!("qaqh tool schema: unexpected argument {}", args[1]);
        return EXIT_USAGE;
    }
    let manager = build_manager();
    let guard = manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(def) = guard
        .all_defs()
        .into_iter()
        .find(|def| def.function.name == name)
    else {
        eprintln!("qaqh tool schema: unknown tool {name:?}");
        return EXIT_USAGE;
    };
    let payload = serde_json::json!({
        "name": def.function.name,
        "description": def.function.description,
        "parameters": def.function.parameters,
    });
    match serde_json::to_string_pretty(&payload) {
        Ok(text) => {
            println!("{text}");
            EXIT_OK
        }
        Err(error) => {
            eprintln!("qaqh tool schema: serialize failed: {error}");
            EXIT_FAILURE
        }
    }
}

struct CallOptions {
    tool_name: String,
    args_json: serde_json::Value,
    cwd: Option<PathBuf>,
    permission: PermissionPolicy,
    json: bool,
}

fn call_cmd(args: &[String]) -> i32 {
    let stdin_is_tty = std::io::stdin().is_terminal();
    let parsed = parse_call_args(args, stdin_is_tty, || {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map(|_| buf)
            .map_err(|error| format!("read stdin: {error}"))
    });
    let options = match parsed {
        Ok(Some(options)) => options,
        Ok(None) => {
            print_usage();
            return EXIT_OK;
        }
        Err(error) => {
            eprintln!("qaqh tool call: {error}");
            return EXIT_USAGE;
        }
    };
    execute_call(options)
}

fn parse_call_args<F>(
    args: &[String],
    stdin_is_tty: bool,
    read_stdin: F,
) -> Result<Option<CallOptions>, String>
where
    F: FnOnce() -> Result<String, String>,
{
    let mut tool_name: Option<String> = None;
    let mut raw_args: Option<String> = None;
    let mut read_args_from_stdin = false;
    let mut cwd: Option<PathBuf> = None;
    let mut permission = PermissionPolicy::ReadOnly;
    let mut json = false;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => return Ok(None),
            "--json" => json = true,
            "--cwd" => {
                let Some(value) = args.get(index + 1) else {
                    return Err("--cwd requires a directory".to_string());
                };
                cwd = Some(PathBuf::from(value));
                index += 1;
            }
            "--permission" => {
                let Some(value) = args.get(index + 1) else {
                    return Err("--permission requires a value".to_string());
                };
                permission = match value.as_str() {
                    "read-only" => PermissionPolicy::ReadOnly,
                    "workspace-write" => PermissionPolicy::WorkspaceWrite,
                    "full-auto" => PermissionPolicy::FullAuto,
                    other => {
                        return Err(format!(
                            "invalid --permission {other:?}: expected read-only, workspace-write, or full-auto"
                        ));
                    }
                };
                index += 1;
            }
            "-" => {
                if tool_name.is_none() {
                    return Err("tool name must come before -".to_string());
                }
                if raw_args.is_some() || read_args_from_stdin {
                    return Err("unexpected extra argument -".to_string());
                }
                read_args_from_stdin = true;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            other => {
                if tool_name.is_none() {
                    tool_name = Some(other.to_string());
                } else if raw_args.is_none() && !read_args_from_stdin {
                    raw_args = Some(other.to_string());
                } else {
                    return Err(format!("unexpected extra argument {other}"));
                }
            }
        }
        index += 1;
    }

    let Some(tool_name) = tool_name else {
        return Err("tool name is required".to_string());
    };

    let json_text = if read_args_from_stdin {
        let content = read_stdin()?;
        if content.trim().is_empty() {
            return Err("stdin JSON arguments are empty".to_string());
        }
        content
    } else if let Some(text) = raw_args {
        text
    } else if !stdin_is_tty {
        let content = read_stdin()?;
        if content.trim().is_empty() {
            "{}".to_string()
        } else {
            content
        }
    } else {
        "{}".to_string()
    };

    let args_json: serde_json::Value = serde_json::from_str(&json_text)
        .map_err(|error| format!("invalid JSON arguments: {error}"))?;
    if !args_json.is_object() {
        return Err("tool arguments must be a JSON object".to_string());
    }

    Ok(Some(CallOptions {
        tool_name,
        args_json,
        cwd,
        permission,
        json,
    }))
}

fn execute_call(options: CallOptions) -> i32 {
    if let Err(error) = qaqh_config_schema::platform::ensure_data_root() {
        eprintln!("qaqh tool call: {error}");
        return EXIT_FAILURE;
    }
    let _ = qaqh_sandbox::configure_from_current_exe();

    let workspace_root = match options.cwd {
        Some(dir) => match std::fs::canonicalize(&dir) {
            Ok(resolved) if resolved.is_dir() => resolved,
            Ok(resolved) => {
                eprintln!(
                    "qaqh tool call: --cwd is not a directory: {}",
                    resolved.display()
                );
                return EXIT_USAGE;
            }
            Err(error) => {
                eprintln!("qaqh tool call: invalid --cwd {}: {error}", dir.display());
                return EXIT_USAGE;
            }
        },
        None => match std::env::current_dir() {
            Ok(dir) => dir,
            Err(error) => {
                eprintln!("qaqh tool call: resolve current dir: {error}");
                return EXIT_FAILURE;
            }
        },
    };

    let manager = build_manager();
    let category = {
        let guard = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.category_of(&options.tool_name)
    };
    let Some(category) = category else {
        eprintln!("qaqh tool call: unknown tool {:?}", options.tool_name);
        return EXIT_USAGE;
    };

    let permission_level = match options.permission {
        PermissionPolicy::ReadOnly => PermissionLevel::ReadOnly,
        PermissionPolicy::WorkspaceWrite => PermissionLevel::WorkspaceWrite,
        PermissionPolicy::FullAuto => PermissionLevel::SkipPermissions,
    };
    let sandbox_spec =
        SandboxSpec::for_permission(workspace_root.clone(), permission_level, true);
    let call_id = format!("CLI-{}", crate::server::random_hex());
    let session_id = "CLI-TOOL".to_string();

    let context = ToolCallContext {
        call_id: call_id.clone(),
        session_id: session_id.clone(),
        workspace_root,
        permission_level,
        sandbox: SandboxMode::Main,
        sandbox_spec,
        exec_default_shell: None,
        exec_max_output_chars: None,
        timeout: Duration::ZERO,
        cancellation: CancellationToken::new(),
        exec_progress: None,
        exec_host: None,
        official_web: None,
        source: ToolCallSource::Model,
    };
    let invocation = ToolInvocation {
        session_id,
        call_id,
        tool_name: options.tool_name.clone(),
        args: options.args_json,
        category,
    };

    let trusted_dirs = HashSet::new();
    let authorized = match admit_with_context(invocation, &context, &trusted_dirs) {
        Admission::Authorized(call) => call,
        Admission::Denied(reason) => {
            emit_denied(&options.tool_name, options.json, &reason);
            return EXIT_BLOCKED;
        }
        Admission::ApprovalRequired(challenge) => {
            let allow = match options.permission {
                PermissionPolicy::ReadOnly => false,
                PermissionPolicy::WorkspaceWrite => {
                    matches!(challenge.category(), ToolCategory::Read | ToolCategory::Write)
                }
                PermissionPolicy::FullAuto => true,
            };
            if !allow {
                let reason = format!(
                    "permission denied under {:?} policy: {}",
                    options.permission,
                    challenge.reason()
                );
                emit_denied(&options.tool_name, options.json, &reason);
                return EXIT_BLOCKED;
            }
            match challenge.approve(true) {
                Ok(call) => call,
                Err(error) => {
                    emit_denied(
                        &options.tool_name,
                        options.json,
                        &format!("approval rejected: {error:?}"),
                    );
                    return EXIT_BLOCKED;
                }
            }
        }
    };

    let runtime = match crate::cli::build_cli_runtime() {
        Ok(rt) => rt,
        Err(error) => {
            eprintln!("qaqh tool call: build runtime: {error}");
            return EXIT_FAILURE;
        }
    };
    let causal = AuditCausalSeed {
        turn_id: None,
        frozen_surface_hash: None,
        policy_hash: None,
    };
    let Some(result) = runtime.block_on(
        qaqh_tools::workspace::execution::dispatch_authorized_v2_with_causal(
            authorized, context, &manager, causal,
        ),
    ) else {
        eprintln!("qaqh tool call: unknown tool {:?}", options.tool_name);
        return EXIT_USAGE;
    };

    if options.json {
        let payload = serde_json::json!({
            "ok": result.success,
            "tool": options.tool_name,
            "content": result.content,
            "view": result.view,
            "failure": result.failure,
        });
        println!("{payload}");
    } else {
        print!("{}", result.content);
        if !result.content.ends_with('\n') {
            println!();
        }
    }

    if result.success {
        EXIT_OK
    } else {
        EXIT_FAILURE
    }
}

fn emit_denied(tool_name: &str, json: bool, reason: &str) {
    if json {
        let payload = serde_json::json!({
            "ok": false,
            "tool": tool_name,
            "content": reason,
            "failure": {
                "stage": "permission",
                "code": "permission_denied",
                "retryable": false,
                "summary": reason,
            }
        });
        println!("{payload}");
    }
    eprintln!("qaqh tool call: {reason}");
}
