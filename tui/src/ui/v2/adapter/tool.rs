//! 工具卡 → 渲染块。富卡片只投影 `ToolArtifactView`。

use super::*;

pub(super) fn from_tool(tool: &ToolCard) -> ToolBlock {
    // 富卡片的**唯一**事实源是后端的结构化产出视图（`ADR-0046`）：本仓不再
    // 维护第二套「display header/body」投影，也就没有「两层投影各自漂移」这条路。
    let artifact = tool.view.as_ref();
    let header = artifact_header(artifact, tool);
    let body = artifact_body(artifact, tool);

    let typed_has_content = body.has_content();
    let (raw_output, streams) = if typed_has_content {
        (body.output.clone(), body.streams.clone())
    } else {
        (non_empty(tool.output.as_deref().unwrap_or_default()), None)
    };
    // 退出码优先级：结构化视图 → 顶层槽。同一事实的两个投影，取先到者。
    let exit_code = body.exit_code.or(tool.exit_code);
    let truncated = body.truncated || tool.progress_truncated;
    let output = raw_output.map(|text| normalize_cr(&text));
    let streams = streams.map(|streams| ToolStreams {
        stdout: normalize_cr(&streams.stdout),
        stderr: normalize_cr(&streams.stderr),
    });
    let diff = body
        .diff
        .or_else(|| tool.diff.clone().filter(|diff| !diff.is_empty()))
        .map(|diff| normalize_cr(&diff));
    // 进度的 `\r` 覆盖折叠放宽到所有工具：bash 家族在 ToolCard 已归一（幂等），
    // 其余工具（MCP / 自定义）在此处得到同样的终屏语义。
    let progress = (!tool.progress.is_empty()).then(|| normalize_cr(&tool.progress));

    let state = tool_state(tool.state);
    let summary = if header.is_some() {
        // 头部已有命令/路径真相字段：摘要会与头部、状态行三处重复——结论收敛到
        // 状态行，头部只说「做了什么」。
        None
    } else {
        tool.summary.clone().filter(|summary| !summary.is_empty())
    };

    // 失败标签的证据判断用**解析后的正文**：正文非空 → 状态行只放分类 code，
    // 理由留给正文，不重复。
    let has_terminal_body = diff.is_some()
        || streams.is_some()
        || output.as_deref().is_some_and(|out| !out.trim().is_empty());

    // 行差数字（渲染唯一出口）：结构化视图的权威值优先；运行中退到参数流式估算。
    let line_stats = body
        .line_stats
        .filter(|(add, del)| *add > 0 || *del > 0)
        .map(|(add, del)| LineStats {
            add,
            del,
            estimating: false,
        })
        .or_else(|| {
            tool.stream_estimate.map(|estimate| LineStats {
                add: estimate.add,
                del: estimate.del,
                estimating: true,
            })
        });

    let mut block = ToolBlock {
        name: tool.name.clone(),
        summary,
        todo: todo_block(&tool.name, tool.args_json.as_deref()),
        state,
        output,
        diff,
        progress,
        failure: failure_label(tool, state, exit_code, has_terminal_body),
        duration: tool
            .metrics
            .map(|metrics| Duration::from_millis(metrics.elapsed_ms))
            .filter(|duration| !duration.is_zero()),
        bytes: tool
            .metrics
            .map(|metrics| metrics.output_bytes)
            .filter(|bytes| *bytes > 0)
            .or_else(|| (tool.progress_bytes_total > 0).then_some(tool.progress_bytes_total)),
        expanded: false,
        header,
        streams,
        exit_code,
        truncated,
        line_stats,
        outcome: artifact_outcome(artifact),
    };
    // ADR-0087：运行中且 exec 支撑的卡收敛为**单行指针**——输出的唯一出口是
    // 底部尾窗面板，卡内再画 progress/output 就是同一份输出两处渲染。终态卡
    // 不受影响（上面各槽照常赋值）。
    if state == ToolState::Running && tool.exec_session_id.is_some() {
        block.output = None;
        block.progress = None;
        block.streams = None;
        block.diff = None;
        block.line_stats = None;
        block.bytes = None;
        block.todo = None;
    }
    block
}

/// 结构化产出视图 → 卡片头部（文件路径 / shell 命令 / 检索词 / 其它标签）。
///
/// `Path` 的 `op` **必须保留**：它是文件改动族动词的唯一事实源（新建/改写/
/// 补丁/删除/预览语义各异，折并成一种说法就是产品说谎）。
fn artifact_header(artifact: Option<&ToolArtifactView>, tool: &ToolCard) -> Option<ToolHeader> {
    let artifact = artifact?;
    match artifact {
        ToolArtifactView::FileRead { path, .. } => Some(ToolHeader::Path {
            path: path.clone(),
            op: PathOp::Read,
        }),
        ToolArtifactView::FileMutation { path, op, .. } => Some(ToolHeader::Path {
            path: path.clone(),
            op: match op {
                ToolFileOp::Created => PathOp::Write,
                ToolFileOp::Updated => PathOp::Edit,
                ToolFileOp::Patched => PathOp::Patch,
                ToolFileOp::Deleted => PathOp::Delete,
                ToolFileOp::RangeCopy => PathOp::Edit,
            },
        }),
        ToolArtifactView::ExecOutput { yielded, .. } => Some(ToolHeader::Shell {
            command: tool
                .summary
                .clone()
                .filter(|summary| !summary.is_empty())
                .unwrap_or_else(|| {
                    if *yielded {
                        format!("{}（已交还控制权）", tool.name)
                    } else {
                        tool.name.clone()
                    }
                }),
        }),
        ToolArtifactView::SearchHits {
            query,
            scope_path,
            glob,
            ..
        } => {
            let scope = match (
                scope_path.as_deref().filter(|s| !s.is_empty()),
                glob.as_deref().filter(|s| !s.is_empty()),
            ) {
                (Some(path), Some(pattern)) => Some(format!("{path} ({pattern})")),
                (Some(path), None) => Some(path.to_owned()),
                (None, Some(pattern)) => Some(pattern.to_owned()),
                (None, None) => None,
            };
            Some(ToolHeader::Query {
                query: query.clone(),
                scope,
            })
        }
        ToolArtifactView::WebDocument { url, .. } => Some(ToolHeader::Other { label: url.clone() }),
        ToolArtifactView::SubagentOp {
            op,
            name,
            session_id,
            ..
        } => Some(ToolHeader::Other {
            label: match name {
                Some(name) => format!("{op:?} {name} · {session_id}"),
                None => format!("{op:?} · {session_id}"),
            },
        }),
        ToolArtifactView::TaskBoardOp { task_id, .. } => Some(ToolHeader::Other {
            label: format!("task {task_id}"),
        }),
        ToolArtifactView::WorktreeOp {
            worktree_id,
            branch,
            ..
        } => Some(ToolHeader::Other {
            label: match (branch, worktree_id) {
                (Some(branch), Some(id)) => format!("worktree {id} · {branch}"),
                (Some(branch), None) => format!("worktree {branch}"),
                (None, Some(id)) => format!("worktree {id}"),
                (None, None) => "worktree".to_string(),
            },
        }),
        ToolArtifactView::ImageArtifact { source, mime, .. } => Some(ToolHeader::Other {
            label: format!("{source} · {mime}"),
        }),
        ToolArtifactView::GoalState { status, .. } => Some(ToolHeader::Other {
            label: format!("goal · {status}"),
        }),
        ToolArtifactView::TodoSnapshot { items } => Some(ToolHeader::Other {
            label: format!("todo · {} 项", items.len()),
        }),
        ToolArtifactView::AskCard { question_count, .. } => Some(ToolHeader::Other {
            label: format!("ask · {question_count} 题"),
        }),
        ToolArtifactView::SkillListing { names, .. } => Some(ToolHeader::Other {
            label: format!("skills · {}", names.len()),
        }),
        ToolArtifactView::SurfaceAck { surface_id, .. } => Some(ToolHeader::Other {
            label: format!("surface {surface_id}"),
        }),
        ToolArtifactView::McpCatalog { servers } => Some(ToolHeader::Other {
            label: format!("mcp · {} 服务", servers.len()),
        }),
        ToolArtifactView::ControlAck { tool, .. } => Some(ToolHeader::Other {
            label: tool.clone(),
        }),
        ToolArtifactView::ExploreMap { root, query, .. } => {
            let label = match query.as_deref().filter(|q| !q.is_empty()) {
                Some(q) => format!("explore {root} · {q}"),
                None => format!("explore {root}"),
            };
            Some(ToolHeader::Other { label })
        }
        ToolArtifactView::External { server, tool, .. } => Some(ToolHeader::Other {
            label: format!("{server}/{tool}"),
        }),
    }
}

/// 结构化产出视图 → 结论徽标（折叠态先扫的「产出了什么」）。
///
/// 只投影后端已给的权威计数，不数正文、不拼凑：read 的行数、search 的命中总数
/// （截断时附带可见条数）。这些事实从前被拼进正文首/末行——会被 3 行预览截掉、
/// 还要逐字去重特殊处理；现在收敛到头部徽标，正文只留纯证据。未知计数（如
/// read 无 `line_count`）返回 `None`，绝不编一个数字（fail-closed）。
fn artifact_outcome(artifact: Option<&ToolArtifactView>) -> Option<String> {
    match artifact? {
        ToolArtifactView::FileRead {
            line_count: Some(lines),
            ..
        } => Some(format!("{lines} 行")),
        ToolArtifactView::SearchHits {
            hits,
            total_matches,
            file_count,
            files_scanned,
            files_searched,
            truncated,
            ..
        } => {
            let total = total_matches.unwrap_or(hits.len() as u64);
            let mut badge = if total > hits.len() as u64 {
                format!("{total} 处命中 · 显示前 {} 条", hits.len())
            } else {
                format!("{total} 处命中")
            };
            if let Some(files) = file_count {
                badge.push_str(&format!(" · {files} 文件"));
            }
            if *truncated {
                badge.push_str(" · 截断");
            }
            if total == 0 {
                if let (Some(scanned), Some(searched)) = (files_scanned, files_searched) {
                    if *scanned == 0 {
                        badge.push_str(" · 未扫描到文件");
                    } else if *searched == 0 {
                        badge.push_str(&format!(" · 0/{scanned} 文件匹配过滤"));
                    }
                }
            }
            Some(badge)
        }
        ToolArtifactView::ExecOutput {
            line_count,
            output_bytes,
            ..
        } => {
            let mut parts = Vec::new();
            if let Some(lines) = line_count {
                parts.push(format!("{lines} 行"));
            }
            if let Some(bytes) = output_bytes {
                parts.push(format!("{bytes} B"));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        ToolArtifactView::ExploreMap {
            files_scanned,
            files_parsed,
            truncated,
            ..
        } => {
            let suffix = if *truncated { " · 截断" } else { "" };
            Some(format!(
                "{files_scanned} 文件 · {files_parsed} 解析{suffix}"
            ))
        }
        _ => None,
    }
}

/// 结构化产出视图 → 卡片正文（输出/分离流/diff/退出码/行差）。
#[derive(Clone, Default)]
struct ArtifactBody {
    output: Option<String>,
    streams: Option<ToolStreams>,
    diff: Option<String>,
    exit_code: Option<i32>,
    truncated: bool,
    line_stats: Option<(u32, u32)>,
}

impl ArtifactBody {
    fn has_content(&self) -> bool {
        self.diff.is_some()
            || self.streams.is_some()
            || self
                .output
                .as_deref()
                .is_some_and(|output| !output.is_empty())
    }
}

fn artifact_body(artifact: Option<&ToolArtifactView>, _tool: &ToolCard) -> ArtifactBody {
    let Some(artifact) = artifact else {
        return ArtifactBody::default();
    };
    match artifact {
        ToolArtifactView::FileRead { content, .. } => ArtifactBody {
            output: Some(content_text(content)),
            ..ArtifactBody::default()
        },
        ToolArtifactView::FileMutation {
            diff,
            lines_added,
            lines_removed,
            ..
        } => ArtifactBody {
            diff: Some(content_text(diff)),
            line_stats: Some((
                u32::try_from(*lines_added).unwrap_or(u32::MAX),
                u32::try_from(*lines_removed).unwrap_or(u32::MAX),
            )),
            ..ArtifactBody::default()
        },
        ToolArtifactView::ExecOutput {
            exit_code, output, ..
        } => ArtifactBody {
            output: Some(content_text(output)),
            exit_code: *exit_code,
            ..ArtifactBody::default()
        },
        ToolArtifactView::SearchHits { hits, .. } => {
            let mut text = String::new();
            for hit in hits {
                match hit.line {
                    Some(line) => text.push_str(&format!("{}:{line}  {}\n", hit.path, hit.excerpt)),
                    None => text.push_str(&format!("{}  {}\n", hit.path, hit.excerpt)),
                }
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::WebDocument { content, .. } => ArtifactBody {
            output: Some(content_text(content)),
            ..ArtifactBody::default()
        },
        ToolArtifactView::External {
            preview, payload, ..
        } => ArtifactBody {
            output: Some(if preview.is_empty() {
                content_text(payload)
            } else {
                preview.clone()
            }),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SubagentOp {
            summary, task_text, ..
        } => {
            let mut text = summary.clone();
            if let Some(task) = task_text
                && !task.is_empty()
            {
                text.push_str("\n");
                text.push_str(task);
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::ExploreMap {
            languages,
            manifests,
            hotspots,
            ..
        } => {
            let mut text = String::new();
            if !languages.is_empty() {
                let langs = languages
                    .iter()
                    .map(|l| format!("{}:{}", l.label, l.count))
                    .collect::<Vec<_>>()
                    .join(" ");
                text.push_str(&format!("langs: {langs}\n"));
            }
            for entry in manifests.iter().take(6) {
                text.push_str(&format!("manifest {} — {}\n", entry.path, entry.summary));
            }
            for entry in hotspots.iter().take(10) {
                let refs = if entry.refs > 0 {
                    format!(" refs={}", entry.refs)
                } else {
                    String::new()
                };
                text.push_str(&format!("{} ({}L{refs})\n", entry.path, entry.lines));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::TaskBoardOp { summary, .. }
        | ToolArtifactView::WorktreeOp { summary, .. }
        | ToolArtifactView::GoalState { summary, .. }
        | ToolArtifactView::ControlAck {
            message: summary, ..
        } => ArtifactBody {
            output: non_empty(summary),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SurfaceAck {
            surface_id,
            revision,
        } => ArtifactBody {
            output: non_empty(&format!("surface {surface_id} rev {revision}")),
            ..ArtifactBody::default()
        },
        ToolArtifactView::TodoSnapshot { items } => {
            let mut text = String::new();
            for item in items {
                text.push_str(&format!("[{:?}] {} {}\n", item.status, item.id, item.title));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::AskCard {
            document_preview, ..
        } => ArtifactBody {
            output: non_empty(document_preview),
            ..ArtifactBody::default()
        },
        ToolArtifactView::SkillListing {
            names,
            resources,
            entries,
        } => {
            let text = format!(
                "技能：{}\n资源：{}\n条目：{}",
                names.join(", "),
                resources.join(", "),
                entries.join(", ")
            );
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::McpCatalog { servers } => {
            let mut text = String::new();
            for server in servers {
                text.push_str(&format!(
                    "{} · {} 个工具\n",
                    server.server,
                    server.tools.len()
                ));
            }
            ArtifactBody {
                output: non_empty(&text),
                ..ArtifactBody::default()
            }
        }
        ToolArtifactView::ImageArtifact { image, .. } => ArtifactBody {
            output: Some(content_text(image)),
            ..ArtifactBody::default()
        },
    }
}

/// 失败标签的状态行上界：状态行只放「为什么失败」的一句话，整段证据在
/// 正文——超界就不再是摘要，是复制。
const FAILURE_LABEL_MAX_CHARS: usize = 80;

/// 失败标签（状态行）：分工是**状态行说分类（结果如何）、正文说证据**，
/// 两者不互相复制。
///
/// 优先级：非零退出码 → `exit N`；正文（output/diff）已有证据 → 裸 code
/// （理由就在正文里，拼进标签必是重复）；正文缺席时理由没有别的落点，
/// 状态行承担 `code: 首行理由`（单行有界，不让多行文本挤进单行 Span）。
fn failure_label(
    tool: &ToolCard,
    state: ToolState,
    exit_code: Option<i32>,
    body_has_evidence: bool,
) -> Option<String> {
    if state != ToolState::Failed {
        return None;
    }
    if let Some(code) = exit_code.filter(|code| *code != 0) {
        return Some(format!("exit {code}"));
    }
    let failure = tool.failure.as_ref()?;
    let code = {
        let code = failure.code.trim();
        if code.is_empty() {
            "tool_execution_failed"
        } else {
            code
        }
    };
    if body_has_evidence {
        return Some(code.to_owned());
    }
    let message = first_line_bounded(&failure.message, FAILURE_LABEL_MAX_CHARS);
    if message.is_empty() || message.eq_ignore_ascii_case(code) {
        return Some(code.to_owned());
    }
    Some(format!("{code}: {message}"))
}

/// 首个非空行压平为单行并按字符数有界（UTF-8 边界安全）。与后端
/// `qaqh_domain::timeline::one_line_bounded` 同语义，是旧数据回放的防御副本
/// （新数据在后端已收敛，此函数只在 TUI 侧兜底）。
fn first_line_bounded(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .map(|ch| if ch == '\r' || ch == '\t' { ' ' } else { ch })
        .collect::<String>();
    let trimmed = line.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut bounded: String = trimmed.chars().take(max_chars).collect();
    bounded.push('…');
    bounded
}

/// 终屏归一（与后端 exec display 的 `normalize_carriage_returns` 同语义）：
/// CRLF → LF；行内 `\r` 覆盖只留最后一个非空段（apt/spinner 进度行）；
/// 纯 `\r` 行丢弃。对已归一的文本幂等。
fn normalize_cr(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut lines: Vec<&str> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(segment) = line.rsplit('\r').find(|segment| !segment.is_empty()) {
            lines.push(segment);
        } else if !line.contains('\r') {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

pub(super) const fn tool_state(state: TimelineToolState) -> ToolState {
    match state {
        TimelineToolState::Prepared => ToolState::Prepared,
        TimelineToolState::Running => ToolState::Running,
        TimelineToolState::Succeeded => ToolState::Success,
        TimelineToolState::Failed => ToolState::Failed,
        TimelineToolState::Cancelled => ToolState::Cancelled,
        TimelineToolState::Backgrounded => ToolState::Backgrounded,
    }
}
