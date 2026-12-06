use super::*;
use qaqh_client::discovery::data_dir;
use qaqh_client::v3::{ClientError, V3Client};
use qaqh_protocol::{
    ControlRequest, ControlResponse, SessionRequest, SessionResponse, SystemRequest,
    SystemResponse,
};


pub(super) fn status() {
    let outcome = build_cli_runtime()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &crate::server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                match client
                    .call(ControlRequest::System(SystemRequest::Health))
                    .await
                    .map_err(|error| error.to_string())?
                {
                    ControlResponse::System(SystemResponse::Health { uptime_ms, peers }) => {
                        Ok(format!("running uptime_ms={uptime_ms} peers={peers}"))
                    }
                    other => Err(format!("unexpected health reply: {other:?}")),
                }
            })
        });
    match outcome {
        Ok(message) => println!("{message}"),
        Err(error) => {
            println!("stopped ({error})");
            std::process::exit(1);
        }
    }
}

pub(super) fn stop() {
    let outcome = build_cli_runtime()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &crate::server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;

                match client
                    .call(ControlRequest::System(SystemRequest::Stop {
                        graceful: true,
                    }))
                    .await
                {
                    Ok(ControlResponse::System(SystemResponse::StopAck {
                        accepted,
                        reason,
                    })) => {
                        if accepted {
                            Ok("daemon stopping".to_string())
                        } else {
                            Err(format!(
                                "daemon rejected stop request: {}",
                                reason.unwrap_or_default()
                            ))
                        }
                    }
                    Err(ClientError::Transport(_) | ClientError::Frame(_)) => {
                        Ok("core stopping".to_string())
                    }
                    Err(error) => Err(error.to_string()),
                    other => Err(format!("unexpected stop reply: {other:?}")),
                }
            })
        });
    match outcome {
        Ok(message) => println!("{message}"),
        Err(error) => eprintln!("{error}"),
    }
}

pub(super) fn todo_cli(args: &[String]) -> i32 {
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!("usage: qaqh todo list [--seed S]");
        eprintln!("       (`todo set` 已随 V2 栈退役;todo 写入走会话内 TodoWrite 工具)");
        return 2;
    };
    let mut seed: Option<String> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("todo: --seed requires a value");
                    return 2;
                };
                seed = Some(value.clone());
                index += 2;
            }
            other => {
                eprintln!("todo: unexpected argument {other}");
                return 2;
            }
        }
    }
    match action {
        "list" => todo_list(seed),
        "set" => {
            eprintln!("todo: `todo set` 已随 RingingV2 栈退役;todo 写入请走会话内 TodoWrite 工具");
            2
        }
        other => {
            eprintln!("todo: unknown action {other}; expected list");
            2
        }
    }
}

pub(super) fn todo_list(seed: Option<String>) -> i32 {
    let outcome = build_cli_runtime()
        .map_err(|error| error.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let client = V3Client::connect_local(
                    &data_dir(),
                    None,
                    &crate::server::daemon_channel(),
                    &cli_instance_id(),
                    false,
                )
                .await
                .map_err(|error| error.to_string())?;
                let session_id = match seed {
                    Some(seed) => seed,
                    None => {
                        let sessions = match client
                            .call(ControlRequest::Session(SessionRequest::List {
                                include_archived: false,
                            }))
                            .await
                            .map_err(|error| error.to_string())?
                        {
                            ControlResponse::Session(SessionResponse::Sessions(list)) => list,
                            other => {
                                return Err(format!("unexpected session list reply: {other:?}"));
                            }
                        };
                        match sessions.as_slice() {
                            [only] => only.session_id.to_string(),
                            [] => return Err("no sessions exist yet".to_string()),
                            many => {
                                let candidates = many
                                    .iter()
                                    .take(8)
                                    .map(|session| session.session_id.to_string())
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                return Err(format!(
                                    "multiple sessions running; specify --seed (candidates: {candidates})"
                                ));
                            }
                        }
                    }
                };
                let session_id = qaqh_protocol::SessionId::new(session_id.as_str())
                    .map_err(|error| error.to_string())?;
                let todos = match client
                    .call(ControlRequest::Session(SessionRequest::GetTodos { session_id }))
                    .await
                    .map_err(|error| error.to_string())?
                {
                    ControlResponse::Session(SessionResponse::Todos(snapshot)) => snapshot,
                    other => return Err(format!("unexpected todos reply: {other:?}")),
                };
                print_todos(&todos);
                Ok(())
            })
        });
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("todo: {error}");
            1
        }
    }
}

pub(super) fn print_todos(snapshot: &qaqh_protocol::TodoListSnapshot) {
    if snapshot.items.is_empty() {
        println!("(no todos)");
        return;
    }
    for item in &snapshot.items {
        let marker = match item.status {
            qaqh_protocol::TodoStatus::InProgress => "~",
            qaqh_protocol::TodoStatus::Completed => "x",
            qaqh_protocol::TodoStatus::Cancelled => "-",
            qaqh_protocol::TodoStatus::Pending => " ",
        };
        println!("- [{marker}] {} {}", item.id, item.title);
        if let Some(evidence) = &item.evidence {
            println!("      evidence: {evidence}");
        }
    }
    if let Some(current) = &snapshot.current_id {
        println!("current: {current}");
    }
    let counts = &snapshot.counts;
    println!(
        "total={} pending={} in_progress={} completed={} cancelled={}",
        counts.total, counts.pending, counts.in_progress, counts.completed, counts.cancelled
    );
}

pub(super) fn cli_instance_id() -> String {
    format!(
        "cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    )
}
