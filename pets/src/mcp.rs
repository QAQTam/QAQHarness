use std::sync::{Arc, RwLock};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use crate::state::{BackendCmd, PetEvent, Pose, PublicStatus};

const FALLBACK_PROTOCOL_VERSION: &str = "2025-06-18";

/// 极简回环 Streamable-HTTP MCP Server（与 qaqh-daemon rmcp 同契约），
/// 同时暴露 `/health`、`/state`、`/say`、`/dev/event` 便于命令行秒测。
pub async fn run_mcp_server(
    port: u16,
    token: Option<String>,
    status: Arc<RwLock<PublicStatus>>,
    emit: Arc<dyn Fn(PetEvent) + Send + Sync>,
    backend_tx: mpsc::UnboundedSender<BackendCmd>,
) {
    let addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("[qaqh-pet] MCP/HTTP server bind {addr} failed: {err}");
            return;
        }
    };
    eprintln!("[qaqh-pet] MCP listening on http://{addr}/mcp (dev: /health /state /dev/event)");

    let session_id = Arc::new(RwLock::new(None::<String>));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let token = token.clone();
        let status = Arc::clone(&status);
        let emit = Arc::clone(&emit);
        let backend_tx = backend_tx.clone();
        let session_id = Arc::clone(&session_id);
        tokio::spawn(async move {
            let _ = handle_conn(stream, token, status, emit, backend_tx, session_id).await;
        });
    }
}

async fn handle_conn(
    mut stream: TcpStream,
    token: Option<String>,
    status: Arc<RwLock<PublicStatus>>,
    emit: Arc<dyn Fn(PetEvent) + Send + Sync>,
    backend_tx: mpsc::UnboundedSender<BackendCmd>,
    session_id: Arc<RwLock<Option<String>>>,
) -> std::io::Result<()> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > 1024 * 1024 {
            write_http(&mut stream, 413, "Payload Too Large", &[], b"too large").await?;
            return Ok(());
        }
        if header_end.is_none()
            && let Some(pos) = find_header_end(&raw)
        {
            header_end = Some(pos);
            let head_str = String::from_utf8_lossy(&raw[..pos]);
            for line in head_str.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_len
        {
            break;
        }
    }

    let Some(end) = header_end else {
        return Ok(());
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    let body = &raw[end..(end + content_len).min(raw.len())];

    let mut lines = head.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let mut auth_header = None::<String>;
    let mut req_session_id = None::<String>;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("authorization") {
                auth_header = Some(v.to_string());
            } else if k.eq_ignore_ascii_case("mcp-session-id") {
                req_session_id = Some(v.to_string());
            }
        }
    }

    // 轻量调试与健康检查路由
    if path == "/health" {
        let payload = serde_json::to_vec(
            &json!({ "ok": true, "app": "qaqh-pet", "version": env!("CARGO_PKG_VERSION") }),
        )
        .unwrap();
        write_json(&mut stream, 200, &[], &payload).await?;
        return Ok(());
    }
    if path == "/state" {
        let snap = status.read().unwrap().clone();
        let payload = serde_json::to_vec(&snap).unwrap();
        write_json(&mut stream, 200, &[], &payload).await?;
        return Ok(());
    }
    if path == "/say" {
        let text = query_param(query, "text").unwrap_or_default();
        let secs = query_param(query, "seconds")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(8);
        if !text.is_empty() {
            emit(PetEvent::Say {
                text: text.clone(),
                seconds: secs,
            });
        }
        let payload = serde_json::to_vec(&json!({ "ok": true, "text": text })).unwrap();
        write_json(&mut stream, 200, &[], &payload).await?;
        return Ok(());
    }
    if path == "/dev/event" {
        let kind = query_param(query, "kind").unwrap_or_else(|| "work-start".to_string());
        match kind.as_str() {
            "work-start" => emit(PetEvent::TurnStarted { by_user: true }),
            "thinking" => emit(PetEvent::Activity {
                waiting_user: false,
                running: true,
                label: "思考中…".into(),
            }),
            "answering" => emit(PetEvent::Activity {
                waiting_user: false,
                running: true,
                label: "回答中…".into(),
            }),
            "work-end" => emit(PetEvent::TurnFinished {
                is_error: false,
                summary: None,
            }),
            "work-error" => emit(PetEvent::TurnFinished {
                is_error: true,
                summary: Some("模拟测试报错".into()),
            }),
            "waiting-user" => emit(PetEvent::Activity {
                waiting_user: true,
                running: false,
                label: "待审批!".into(),
            }),
            "handoff" => emit(PetEvent::HandoffSealed {
                summary: Some("完成桌宠开发交接".into()),
            }),
            "refresh" => {
                let _ = backend_tx.send(BackendCmd::RefreshBalance);
            }
            "quit" => emit(PetEvent::Quit),
            _ => {}
        }
        let payload = serde_json::to_vec(&json!({ "ok": true, "kind": kind })).unwrap();
        write_json(&mut stream, 200, &[], &payload).await?;
        return Ok(());
    }

    if path != "/mcp" {
        write_http(&mut stream, 404, "Not Found", &[], b"not found").await?;
        return Ok(());
    }

    // 鉴权（若配置了 token）
    if let Some(expected) = token {
        let want = format!("Bearer {expected}");
        if auth_header.as_deref() != Some(want.as_str()) {
            write_http(&mut stream, 401, "Unauthorized", &[], b"").await?;
            return Ok(());
        }
    }

    match method {
        "GET" => {
            // rmcp 契约：GET /mcp 返回 405 让客户端优雅跳过公共 SSE 流
            write_http(&mut stream, 405, "Method Not Allowed", &[], b"").await?;
            return Ok(());
        }
        "DELETE" => {
            *session_id.write().unwrap() = None;
            write_http(&mut stream, 200, "OK", &[], b"").await?;
            return Ok(());
        }
        "POST" => {}
        _ => {
            write_http(&mut stream, 405, "Method Not Allowed", &[], b"").await?;
            return Ok(());
        }
    }

    let Ok(msg) = serde_json::from_slice::<Value>(body) else {
        let err = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" }
        }))
        .unwrap();
        write_json(&mut stream, 400, &[], &err).await?;
        return Ok(());
    };

    // 通知帧（无 id）
    let id = msg.get("id").cloned();
    if id.is_none() || id.as_ref().is_some_and(Value::is_null) {
        write_http(&mut stream, 202, "Accepted", &[], b"").await?;
        return Ok(());
    }
    let id = id.unwrap();
    let rpc_method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    let mut extra_headers: Vec<(String, String)> = Vec::new();
    if rpc_method == "initialize" {
        let sid = uuid::Uuid::new_v4().to_string();
        *session_id.write().unwrap() = Some(sid.clone());
        extra_headers.push(("mcp-session-id".to_string(), sid));
    } else {
        let current = session_id.read().unwrap().clone();
        if current.is_none() || req_session_id != current {
            write_http(&mut stream, 404, "Not Found", &[], b"").await?;
            return Ok(());
        }
    }

    let response = match rpc_method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(FALLBACK_PROTOCOL_VERSION);
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": requested,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "qaqh-pet", "version": env!("CARGO_PKG_VERSION") }
                }
            })
        }
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "resources/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "resources": [] } }),
        "prompts/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "prompts": [] } }),
        "tools/list" => {
            json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tool_definitions() } })
        }
        "tools/call" => {
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let res = call_tool(tool_name, &args, &status, &*emit, &backend_tx);
            json!({ "jsonrpc": "2.0", "id": id, "result": res })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("方法 {rpc_method} 不支持") }
        }),
    };

    let bytes = serde_json::to_vec(&response).unwrap();
    write_json(&mut stream, 200, &extra_headers, &bytes).await?;
    Ok(())
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "pet_balance",
            "description": "查询桌宠当前从 QAQH daemon 获取到的 DeepSeek 账户余额快照；fresh=true 触发立即刷新。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "fresh": { "type": "boolean", "description": "是否触发立即刷新余额" }
                }
            }
        },
        {
            "name": "pet_control",
            "description": "控制桌面上的 QAQ 原生桌宠：status=查看状态，say=让桌宠弹气泡说话，pose=切换/锁定姿态（auto/idle/gaming/working/doze），refresh=立即刷新余额，quit=软退出。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "say", "pose", "refresh", "quit"],
                        "description": "动作类型"
                    },
                    "text": { "type": "string", "description": "action=say 时的气泡文案（建议 40 字以内）" },
                    "seconds": { "type": "number", "description": "气泡停留秒数（默认 8）" },
                    "pose": { "type": "string", "description": "action=pose 时的目标姿态（auto/idle/gaming/working/doze）" }
                },
                "required": ["action"]
            }
        }
    ])
}

fn call_tool(
    name: &str,
    args: &Value,
    status: &Arc<RwLock<PublicStatus>>,
    emit: &(dyn Fn(PetEvent) + Send + Sync),
    backend_tx: &mpsc::UnboundedSender<BackendCmd>,
) -> Value {
    match name {
        "pet_balance" => {
            if args.get("fresh").and_then(Value::as_bool) == Some(true) {
                let _ = backend_tx.send(BackendCmd::RefreshBalance);
            }
            let guard = status.read().expect("状态锁");
            let snap = guard.balance.clone();
            let daemon_connected = guard.daemon_connected;
            drop(guard);
            let text = if !daemon_connected {
                "桌宠尚未连接到 qaqh-daemon。".to_string()
            } else if !snap.signed_in {
                "DeepSeek 账户尚未登录。".to_string()
            } else {
                format!(
                    "DeepSeek 账户余额：{}（充值 {} / 赠金 {}）{}{}",
                    snap.total_display,
                    snap.recharge_total,
                    snap.bonus_total,
                    if snap.has_usable_balance {
                        ""
                    } else {
                        " · 余额不可用"
                    },
                    if snap.low_balance {
                        " · 低于阈值"
                    } else {
                        ""
                    },
                )
            };
            json!({ "content": [{ "type": "text", "text": text }] })
        }
        "pet_control" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("status");
            match action {
                "say" => {
                    let text = args
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if text.is_empty() {
                        return json!({ "content": [{ "type": "text", "text": "error: action=say 需要 text 参数" }], "isError": true });
                    }
                    let secs = args.get("seconds").and_then(Value::as_u64).unwrap_or(8);
                    emit(PetEvent::Say {
                        text: text.to_string(),
                        seconds: secs,
                    });
                    json!({ "content": [{ "type": "text", "text": format!("已让桌宠说：「{text}」") }] })
                }
                "pose" => {
                    let raw = args.get("pose").and_then(Value::as_str).unwrap_or("auto");
                    if raw.eq_ignore_ascii_case("auto") {
                        emit(PetEvent::SetPose(None));
                        json!({ "content": [{ "type": "text", "text": "已恢复桌宠自动跟随 daemon 状态。" }] })
                    } else if let Some(pose) = Pose::parse(raw) {
                        emit(PetEvent::SetPose(Some(pose)));
                        json!({ "content": [{ "type": "text", "text": format!("已切换桌宠姿态为：{}", pose.label()) }] })
                    } else {
                        json!({ "content": [{ "type": "text", "text": format!("error: 未知姿态 {raw}") }], "isError": true })
                    }
                }
                "refresh" => {
                    let _ = backend_tx.send(BackendCmd::RefreshBalance);
                    json!({ "content": [{ "type": "text", "text": "已触发余额刷新。" }] })
                }
                "quit" => {
                    emit(PetEvent::Quit);
                    json!({ "content": [{ "type": "text", "text": "桌宠正在退出。" }] })
                }
                _ => {
                    let s = status.read().unwrap().clone();
                    let text = format!(
                        "桌宠运行中 | 姿态：{} | daemon：{} | 余额：{} | MCP：127.0.0.1:{}",
                        s.pose.label(),
                        if s.daemon_connected {
                            "已连接"
                        } else {
                            "离线"
                        },
                        if s.balance.total_display.is_empty() {
                            "未知"
                        } else {
                            &s.balance.total_display
                        },
                        s.mcp_port,
                    );
                    json!({ "content": [{ "type": "text", "text": text }] })
                }
            }
        }
        _ => {
            json!({ "content": [{ "type": "text", "text": format!("error: 未知工具 {name}") }], "isError": true })
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn write_json(
    stream: &mut TcpStream,
    code: u16,
    extra: &[(String, String)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/json; charset=utf-8".to_string(),
        ),
        ("Cache-Control".to_string(), "no-store".to_string()),
    ];
    headers.extend(extra.iter().cloned());
    write_http(stream, code, reason(code), &headers, body).await
}

async fn write_http(
    stream: &mut TcpStream,
    code: u16,
    status_text: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {code} {status_text}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}
