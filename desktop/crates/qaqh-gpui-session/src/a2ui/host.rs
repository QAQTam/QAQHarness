//! GPUI A2UI 宿主接线：
//! - 时间线槽位锚定（`<latest_tool_result>` → `<A2ui>` → `<assistant_final_chat>`，独立于 `WorkTrace` 折叠）；
//! - 跨帧 `SurfaceEntityCache` 同步与清理；
//! - 交互事件本地 DataModel 即时响应 + `CommandRequest::InvokeSurfaceAction` 上行回传。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, WeakEntity, Window, div};
use qaqh_gpui_kit::kit::card_padded;
use qaqh_gpui_kit::theme::Palette;
use qaqh_protocol::a2ui::A2uiComponentKind;
use qaqh_protocol::{
    BlockActor, BlockKind, BlockView, InputPurpose, ToolArtifactView, ToolCallView,
};

use super::{A2uiEvent, A2uiEventHandler, apply_ui_event};
use crate::store::SessionStore;
use crate::timeline::TimelineItem;

/// 应用后端权威 `A2uiSurfaceOp` 到 `SessionStore` 的 `surfaces` 与实体缓存。
pub(crate) fn apply_surface_op(store: &mut SessionStore, op: qaqh_protocol::a2ui::A2uiSurfaceOp) {
    use qaqh_protocol::a2ui::A2uiSurfaceOp;
    match op {
        A2uiSurfaceOp::CreateSurface {
            surface_id,
            catalog_id,
            root_id,
            components,
            data_model,
            functions,
        } => {
            store.streaming_surfaces.remove(&surface_id);
            if let Ok(doc) = qaqh_protocol::a2ui::SurfaceDocument::from_create(
                surface_id.clone(),
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            ) {
                store.surfaces.retain(|d| d.surface_id != surface_id);
                store.surfaces.push(doc);
            }
        }
        A2uiSurfaceOp::UpdateComponents {
            surface_id,
            components,
        } => {
            store.streaming_surfaces.remove(&surface_id);
            if let Some(doc) = store
                .surfaces
                .iter_mut()
                .find(|d| d.surface_id == surface_id)
            {
                let _ = doc.update_components(components);
            }
        }
        A2uiSurfaceOp::UpdateDataModel {
            surface_id,
            path,
            value,
        } => {
            store.streaming_surfaces.remove(&surface_id);
            if let Some(doc) = store
                .surfaces
                .iter_mut()
                .find(|d| d.surface_id == surface_id)
            {
                let _ = doc.update_data_model(&path, value);
            }
        }
        A2uiSurfaceOp::DeleteSurface { surface_id } => {
            store.streaming_surfaces.remove(&surface_id);
            store.surfaces.retain(|d| d.surface_id != surface_id);
            store.a2ui_cache.remove_surface(&surface_id);
        }
        A2uiSurfaceOp::StreamPatch {
            surface_id,
            catalog_id,
            root_id,
            components,
            data_model,
            functions,
        } => {
            if let Some(doc) = store
                .surfaces
                .iter_mut()
                .find(|d| d.surface_id == surface_id)
            {
                if !catalog_id.trim().is_empty() {
                    doc.catalog_id = catalog_id;
                }
                if !root_id.trim().is_empty() {
                    doc.root_id = root_id;
                }
                if doc
                    .apply_stream_patch(components, data_model, functions)
                    .is_ok()
                {
                    store.streaming_surfaces.insert(surface_id);
                }
            } else if let Ok(doc) = qaqh_protocol::a2ui::SurfaceDocument::from_stream_patch(
                surface_id.clone(),
                catalog_id,
                root_id,
                components,
                data_model,
                functions,
            ) {
                store.streaming_surfaces.insert(surface_id);
                store.surfaces.push(doc);
            }
        }
    }
}

/// 渲染前同步所有活跃 surface 的 GPUI 实体缓存（Input / Textarea / Tabs），并清理已删除 surface。
pub(crate) fn sync_surfaces(
    store: &mut SessionStore,
    window: &mut Window,
    cx: &mut Context<SessionStore>,
) {
    if store.surfaces.is_empty() {
        if store.a2ui_cache.cached_input_count() > 0 || store.a2ui_cache.cached_tab_count() > 0 {
            store.a2ui_cache.retain_surfaces(&HashSet::new());
        }
        return;
    }

    let active_ids: HashSet<&str> = store
        .surfaces
        .iter()
        .map(|doc| doc.surface_id.as_str())
        .collect();
    store.a2ui_cache.retain_surfaces(&active_ids);

    let on_event = event_handler(cx.weak_entity());
    let surfaces = &store.surfaces;
    let cache = &mut store.a2ui_cache;
    for doc in surfaces {
        cache.sync_surface(doc, &on_event, window, cx);
    }
}

/// 渲染单个独立的 A2UI 时间线槽位。
///
/// 若根节点本身已是 `Card`，或其顶层布局容器直接包含 `Card`，不再在外层强套第二层黑框；
/// 否则自动包一层 `card_padded` 保持视觉边界统一。
pub(crate) fn render_surface_item(
    cx: &App,
    entity: &Entity<SessionStore>,
    surface_id: &str,
    t: &Palette,
) -> Option<AnyElement> {
    let store = entity.read(cx);
    let doc = store.surfaces.iter().find(|d| d.surface_id == surface_id)?;
    let framed = has_own_card_framing(doc);
    let streaming = store.streaming_surfaces.contains(surface_id);
    let on_event = event_handler(entity.downgrade());
    let rendered =
        super::render::render_surface_with_mode(doc, &store.a2ui_cache, &on_event, streaming, cx);
    let body = if framed {
        div().w_full().min_w_0().child(rendered).into_any_element()
    } else {
        card_padded(t)
            .w_full()
            .min_w_0()
            .child(rendered)
            .into_any_element()
    };
    Some(body)
}

fn has_own_card_framing(doc: &qaqh_protocol::a2ui::SurfaceDocument) -> bool {
    let Some(root) = doc.component(&doc.root_id) else {
        return false;
    };
    match &root.kind {
        A2uiComponentKind::Card { .. } => true,
        A2uiComponentKind::Column { children, .. } | A2uiComponentKind::Row { children, .. } => {
            children.iter().any(|cid| {
                doc.component(cid)
                    .is_some_and(|c| matches!(c.kind, A2uiComponentKind::Card { .. }))
            })
        }
        _ => false,
    }
}

fn event_handler(entity: WeakEntity<SessionStore>) -> A2uiEventHandler {
    Rc::new(move |event: A2uiEvent, cx: &mut App| {
        let Some(strong) = entity.upgrade() else {
            return;
        };
        strong.update(cx, |store, cx| {
            let sid = event_surface_id(&event).to_owned();
            let Some(doc) = store.surfaces.iter_mut().find(|d| d.surface_id == sid) else {
                return;
            };
            match apply_ui_event(doc, &mut store.a2ui_cache, &event) {
                Ok(invocation) => {
                    if let Some(inv) = invocation {
                        store.invoke_surface_action(inv);
                    }
                    cx.notify();
                }
                Err(error) => {
                    store.operation_error = Some(format!("A2UI 交互失败：{error}"));
                    cx.notify();
                }
            }
        });
    })
}

fn event_surface_id(event: &A2uiEvent) -> &str {
    match event {
        A2uiEvent::TextChanged { surface_id, .. }
        | A2uiEvent::TextSubmitted { surface_id, .. }
        | A2uiEvent::CheckBoxToggled { surface_id, .. }
        | A2uiEvent::ChoiceSelected { surface_id, .. }
        | A2uiEvent::TabSelected { surface_id, .. }
        | A2uiEvent::ButtonClicked { surface_id, .. } => surface_id.as_str(),
    }
}

/// 将活跃 A2UI surface 注入时间线投影：
///
/// 每个 surface 作为独立的一等条目（绝不进 `WorkTrace` 折叠），锚定在其最近一次产出工具所属回合的
/// `<latest_tool_result>` 之后、最终 `<assistant_final_chat>` 之前；若该回合尚无最终回复，则紧跟在
/// `<latest_tool_result>` 下方（`TurnOutcome` 之前）。
pub(crate) fn inject_surface_items(store: &SessionStore, items: &mut Vec<TimelineItem>) {
    let anchored = super::anchor::collect_anchored_surface_ids(&store.entries);
    let active_ids: Vec<String> = store
        .surfaces
        .iter()
        .map(|doc| doc.surface_id.clone())
        .filter(|sid| !anchored.contains(sid))
        .collect();
    inject_surface_items_from_slices(&store.entries, &store.tools, &active_ids, items);
}

pub(crate) fn inject_surface_items_from_slices(
    entries: &[BlockView],
    tools: &[ToolCallView],
    active_surface_ids: &[String],
    items: &mut Vec<TimelineItem>,
) {
    if active_surface_ids.is_empty() {
        return;
    }

    let active_set: HashSet<&str> = active_surface_ids.iter().map(String::as_str).collect();
    let mut latest_entry_for_surface: HashMap<&str, usize> = HashMap::new();
    for (entry_idx, entry) in entries.iter().enumerate() {
        if entry.kind != BlockKind::ToolCall {
            continue;
        }
        let Some(call_id) = entry.tool_call_id.as_ref() else {
            continue;
        };
        let Some(tool) = tools.iter().find(|t| &t.tool_call_id == call_id) else {
            continue;
        };
        if let Some(ToolArtifactView::SurfaceAck { surface_id, .. }) = tool.view.as_ref()
            && active_set.contains(surface_id.as_str())
        {
            latest_entry_for_surface.insert(surface_id.as_str(), entry_idx);
        }
    }

    // 计算时间线中每个用户轮次段的边界 [seg_start, seg_end)。
    let segments = turn_segments(entries, items);
    let mut insertions: HashMap<usize, Vec<String>> = HashMap::new();

    for sid in active_surface_ids {
        let pos = if let Some(&entry_idx) = latest_entry_for_surface.get(sid.as_str()) {
            if let Some(anchor_item_idx) = item_index_for_entry(items, entry_idx) {
                let (seg_start, seg_end) =
                    segment_containing(&segments, anchor_item_idx, items.len());
                insertion_index_in_segment(entries, items, anchor_item_idx + 1, seg_start, seg_end)
            } else {
                fallback_insertion_index(entries, items, &segments)
            }
        } else {
            fallback_insertion_index(entries, items, &segments)
        };
        insertions.entry(pos).or_default().push(sid.clone());
    }

    if insertions.is_empty() {
        return;
    }

    let old = std::mem::take(items);
    let old_len = old.len();
    items.reserve(old_len + active_surface_ids.len());
    for (idx, item) in old.into_iter().enumerate() {
        if let Some(sids) = insertions.remove(&idx) {
            for sid in sids {
                items.push(TimelineItem::Surface(sid));
            }
        }
        items.push(item);
    }
    if let Some(sids) = insertions.remove(&old_len) {
        for sid in sids {
            items.push(TimelineItem::Surface(sid));
        }
    }
}

fn is_user_trigger(entry: &BlockView) -> bool {
    entry.kind == BlockKind::User
        && entry.actor == Some(BlockActor::User)
        && entry.purpose == Some(InputPurpose::TriggerTurn)
}

fn turn_segments(entries: &[BlockView], items: &[TimelineItem]) -> Vec<(usize, usize)> {
    let mut starts: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| match item {
            TimelineItem::Single(entry_idx)
                if entries.get(*entry_idx).is_some_and(is_user_trigger) =>
            {
                Some(idx)
            }
            _ => None,
        })
        .collect();
    if starts.first().copied() != Some(0) && !items.is_empty() {
        starts.insert(0, 0);
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let end = starts.get(i + 1).copied().unwrap_or(items.len());
            (start, end)
        })
        .collect()
}

fn segment_containing(
    segments: &[(usize, usize)],
    item_idx: usize,
    total_len: usize,
) -> (usize, usize) {
    segments
        .iter()
        .copied()
        .find(|&(start, end)| item_idx >= start && item_idx < end)
        .unwrap_or((0, total_len))
}

fn item_index_for_entry(items: &[TimelineItem], entry_idx: usize) -> Option<usize> {
    items.iter().position(|item| match item {
        TimelineItem::Single(idx) => *idx == entry_idx,
        TimelineItem::ToolBurst { indices, .. } | TimelineItem::WorkTrace { indices, .. } => {
            indices.contains(&entry_idx)
        }
        TimelineItem::TurnOutcome(_) | TimelineItem::Surface(_) | TimelineItem::Optimistic(_) => {
            false
        }
    })
}

/// 在轮次段内选定 `<A2ui>` 插入点：
/// 优先压在该段 `min_pos..seg_end` 范围内最后一条最终 `Answer` 之前；
/// 若该段尚无最终 `Answer`，则落在该段所有工作项之后、`TurnOutcome` 之前。
fn insertion_index_in_segment(
    entries: &[BlockView],
    items: &[TimelineItem],
    min_pos: usize,
    _seg_start: usize,
    seg_end: usize,
) -> usize {
    let search_start = min_pos.min(seg_end);
    if let Some(last_answer_pos) = (search_start..seg_end).rev().find(|&idx| {
        matches!(
            items.get(idx),
            Some(TimelineItem::Single(entry_idx))
                if entries.get(*entry_idx).is_some_and(|b| b.kind == BlockKind::Answer)
        )
    }) {
        return last_answer_pos;
    }

    let mut pos = seg_end;
    while pos > search_start && matches!(items.get(pos - 1), Some(TimelineItem::TurnOutcome(_))) {
        pos -= 1;
    }
    pos
}

fn fallback_insertion_index(
    entries: &[BlockView],
    items: &[TimelineItem],
    segments: &[(usize, usize)],
) -> usize {
    let Some(&(seg_start, seg_end)) = segments.last() else {
        return items.len();
    };
    insertion_index_in_segment(entries, items, seg_start, seg_start, seg_end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use qaqh_protocol::{BlockId, ContentRef, ToolCallId, ToolCallStatus, TurnId};

    fn mk_block(id: &str, ord: u64, kind: BlockKind, call: Option<&str>) -> BlockView {
        BlockView {
            block_id: BlockId::new(id).expect("bid"),
            ord,
            turn_id: Some(TurnId::new("turn-1").expect("tid")),
            kind,
            actor: (kind == BlockKind::User).then_some(BlockActor::User),
            purpose: (kind == BlockKind::User).then_some(InputPurpose::TriggerTurn),
            content: ContentRef::Inline {
                text: id.to_string(),
            },
            tool_call_id: call.map(|c| ToolCallId::new(c).expect("cid")),
            images: Vec::new(),
            attachments: Vec::new(),
            model: None,
            generated_ms: None,
            created_at_ms: 0,
            usage: None,
            inter_agent: None,
            subagent_terminal: None,
        }
    }

    fn mk_surface_tool(call_id: &str, surface_id: &str, rev: u64) -> ToolCallView {
        ToolCallView {
            tool_call_id: ToolCallId::new(call_id).expect("cid"),
            turn_id: Some(TurnId::new("turn-1").expect("tid")),
            tool_name: "a2ui".to_string(),
            description: Some("render surface".to_string()),
            status: ToolCallStatus::Succeeded,
            args: None,
            output: None,
            output_truncated: false,
            diff: None,
            code_delta: None,
            metrics: None,
            effects: Vec::new(),
            view: Some(ToolArtifactView::SurfaceAck {
                surface_id: surface_id.to_string(),
                revision: rev,
            }),
            failure: None,
            exec_session_id: None,
            interaction_id: None,
            started_at_ms: 0,
            finished_at_ms: Some(1),
        }
    }

    #[test]
    fn collapsed_work_trace_places_a2ui_between_latest_tool_and_final_answer() {
        let entries = vec![
            mk_block("b0", 0, BlockKind::User, None),
            mk_block("b1", 1, BlockKind::Answer, None), // 中途发言
            mk_block("b2", 2, BlockKind::ToolCall, Some("c-a2ui")),
            mk_block("b3", 3, BlockKind::Reasoning, None),
            mk_block("b4", 4, BlockKind::Answer, None), // 最终作答
        ];
        let tools = vec![mk_surface_tool("c-a2ui", "demo-dashboard", 1)];
        let mut items = vec![
            TimelineItem::Single(0),
            TimelineItem::Single(1),
            TimelineItem::WorkTrace {
                trace_key: "trace-2".into(),
                turn_id: Some(TurnId::new("turn-1").unwrap()),
                indices: vec![2, 3],
                attach_live_tail: false,
            },
            TimelineItem::Single(4),
        ];

        inject_surface_items_from_slices(
            &entries,
            &tools,
            &["demo-dashboard".to_string()],
            &mut items,
        );

        assert_eq!(items.len(), 5);
        assert!(matches!(items[0], TimelineItem::Single(0)));
        assert!(matches!(items[1], TimelineItem::Single(1)));
        assert!(matches!(items[2], TimelineItem::WorkTrace { .. }));
        assert!(
            matches!(&items[3], TimelineItem::Surface(sid) if sid == "demo-dashboard"),
            "A2UI 必须独立于 WorkTrace，紧接在工具轨迹之后、最终回复之前"
        );
        assert!(matches!(items[4], TimelineItem::Single(4)));
    }

    #[test]
    fn expanded_mode_also_places_a2ui_right_above_final_answer() {
        let entries = vec![
            mk_block("b0", 0, BlockKind::User, None),
            mk_block("b1", 1, BlockKind::ToolCall, Some("c-a2ui")),
            mk_block("b2", 2, BlockKind::Reasoning, None),
            mk_block("b3", 3, BlockKind::Answer, None),
        ];
        let tools = vec![mk_surface_tool("c-a2ui", "demo-dashboard", 1)];
        let mut items = vec![
            TimelineItem::Single(0),
            TimelineItem::Single(1),
            TimelineItem::Single(2),
            TimelineItem::Single(3),
        ];

        inject_surface_items_from_slices(
            &entries,
            &tools,
            &["demo-dashboard".to_string()],
            &mut items,
        );

        assert_eq!(items.len(), 5);
        assert!(matches!(items[2], TimelineItem::Single(2)));
        assert!(matches!(&items[3], TimelineItem::Surface(sid) if sid == "demo-dashboard"));
        assert!(matches!(items[4], TimelineItem::Single(3)));
    }

    #[test]
    fn turn_without_final_answer_places_a2ui_after_work_trace_and_before_outcome() {
        let tid = TurnId::new("turn-1").unwrap();
        let entries = vec![
            mk_block("b0", 0, BlockKind::User, None),
            mk_block("b1", 1, BlockKind::ToolCall, Some("c-a2ui")),
        ];
        let tools = vec![mk_surface_tool("c-a2ui", "demo-dashboard", 1)];
        let mut items = vec![
            TimelineItem::Single(0),
            TimelineItem::WorkTrace {
                trace_key: "trace-1".into(),
                turn_id: Some(tid.clone()),
                indices: vec![1],
                attach_live_tail: false,
            },
            TimelineItem::TurnOutcome(tid),
        ];

        inject_surface_items_from_slices(
            &entries,
            &tools,
            &["demo-dashboard".to_string()],
            &mut items,
        );

        assert_eq!(items.len(), 4);
        assert!(matches!(items[1], TimelineItem::WorkTrace { .. }));
        assert!(matches!(&items[2], TimelineItem::Surface(sid) if sid == "demo-dashboard"));
        assert!(matches!(items[3], TimelineItem::TurnOutcome(_)));
    }

    #[test]
    fn deleted_surface_is_not_injected_and_orphan_surface_falls_back_above_last_answer() {
        let entries = vec![
            mk_block("b0", 0, BlockKind::User, None),
            mk_block("b1", 1, BlockKind::ToolCall, Some("c-deleted")),
            mk_block("b2", 2, BlockKind::Answer, None),
        ];
        let tools = vec![mk_surface_tool("c-deleted", "gone-surface", 1)];
        let mut items = vec![
            TimelineItem::Single(0),
            TimelineItem::Single(1),
            TimelineItem::Single(2),
        ];

        // `gone-surface` 已删除，仅剩来自快照的 `snapshot-only`
        inject_surface_items_from_slices(
            &entries,
            &tools,
            &["snapshot-only".to_string()],
            &mut items,
        );

        assert_eq!(items.len(), 4);
        assert!(matches!(&items[2], TimelineItem::Surface(sid) if sid == "snapshot-only"));
        assert!(matches!(items[3], TimelineItem::Single(2)));
    }

    #[test]
    fn anchored_surface_is_collected_and_skipped_from_default_slot() {
        let mut answer = mk_block("b2", 2, BlockKind::Answer, None);
        answer.content = ContentRef::Inline {
            text: "先看这里：\n\n[[surface:inline-card]]\n\n```md\n[[surface:code-example]]\n```"
                .to_string(),
        };
        let entries = vec![
            mk_block("b0", 0, BlockKind::User, None),
            mk_block("b1", 1, BlockKind::ToolCall, Some("c1")),
            answer,
        ];
        let anchored = crate::a2ui::anchor::collect_anchored_surface_ids(&entries);
        assert!(anchored.contains("inline-card"));
        assert!(!anchored.contains("code-example"));

        let tools = vec![mk_surface_tool("c1", "inline-card", 1)];
        let fallback_only: Vec<String> = vec!["inline-card".to_string(), "unanchored".to_string()]
            .into_iter()
            .filter(|sid| !anchored.contains(sid))
            .collect();
        let mut items = vec![
            TimelineItem::Single(0),
            TimelineItem::Single(1),
            TimelineItem::Single(2),
        ];
        inject_surface_items_from_slices(&entries, &tools, &fallback_only, &mut items);
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[2], TimelineItem::Surface(sid) if sid == "unanchored"));
        assert!(
            !items
                .iter()
                .any(|it| matches!(it, TimelineItem::Surface(sid) if sid == "inline-card")),
            "已被正文锚点认领的 surface 不得再重复插入默认槽位"
        );
    }
}
