use std::collections::{HashMap, HashSet};

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, Subscription, Window};
use qaqh_protocol::a2ui::{A2uiAction, A2uiComponentKind, SurfaceDocument};

use super::{A2uiEvent, A2uiEventHandler};

pub enum CachedInput {
    SingleLine {
        entity: Entity<InputState>,
        _subscription: Subscription,
        last_synced: String,
    },
    MultiLine {
        entity: Entity<TextareaState>,
        _subscription: Subscription,
        last_synced: String,
    },
}

/// Cross-frame entity cache keyed by `(surface_id, component_id)`.
///
/// Preserves GPUI `InputState`/`TextareaState` focus/cursor and `Tabs` selection
/// across frames, and frees entries immediately when `deleteSurface` removes a surface.
#[derive(Default)]
pub struct SurfaceEntityCache {
    inputs: HashMap<(String, String), CachedInput>,
    tabs: HashMap<(String, String), usize>,
}

impl SurfaceEntityCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tab_index(&self, surface_id: &str, component_id: &str) -> usize {
        self.tabs
            .get(&(surface_id.to_owned(), component_id.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    pub fn set_tab_index(&mut self, surface_id: &str, component_id: &str, index: usize) {
        self.tabs
            .insert((surface_id.to_owned(), component_id.to_owned()), index);
    }

    pub fn record_text_sync(&mut self, surface_id: &str, component_id: &str, value: String) {
        if let Some(entry) = self
            .inputs
            .get_mut(&(surface_id.to_owned(), component_id.to_owned()))
        {
            match entry {
                CachedInput::SingleLine { last_synced, .. }
                | CachedInput::MultiLine { last_synced, .. } => {
                    *last_synced = value;
                }
            }
        }
    }

    pub fn input_state(&self, surface_id: &str, component_id: &str) -> Option<&CachedInput> {
        self.inputs
            .get(&(surface_id.to_owned(), component_id.to_owned()))
    }

    pub fn cached_input_count(&self) -> usize {
        self.inputs.len()
    }

    pub fn cached_tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn has_surface(&self, surface_id: &str) -> bool {
        self.inputs.keys().any(|(sid, _)| sid == surface_id)
            || self.tabs.keys().any(|(sid, _)| sid == surface_id)
    }

    /// Garbage-collect all cached entities belonging to a deleted surface.
    pub fn remove_surface(&mut self, surface_id: &str) {
        self.inputs.retain(|(sid, _), _| sid != surface_id);
        self.tabs.retain(|(sid, _), _| sid != surface_id);
    }

    /// Garbage-collect any surfaces not present in `active_surface_ids`.
    pub fn retain_surfaces(&mut self, active_surface_ids: &HashSet<&str>) {
        self.inputs
            .retain(|(sid, _), _| active_surface_ids.contains(sid.as_str()));
        self.tabs
            .retain(|(sid, _), _| active_surface_ids.contains(sid.as_str()));
    }

    /// Synchronize GPUI entity cache with the latest `SurfaceDocument`.
    pub fn sync_surface(
        &mut self,
        doc: &SurfaceDocument,
        on_event: &A2uiEventHandler,
        window: &mut Window,
        cx: &mut App,
    ) {
        let sid = &doc.surface_id;
        self.inputs
            .retain(|(s, cid), _| s != sid || doc.components.contains_key(cid));
        self.tabs
            .retain(|(s, cid), _| s != sid || doc.components.contains_key(cid));

        for (cid, comp) in &doc.components {
            match &comp.kind {
                A2uiComponentKind::TextField {
                    value,
                    placeholder,
                    multiline,
                    on_submit,
                    ..
                } => {
                    let resolved = doc.resolve_string(value);
                    let binding_path = value.binding_path().map(str::to_owned);
                    let key = (sid.clone(), cid.clone());
                    let matches_mode = self.inputs.get(&key).is_some_and(|entry| match entry {
                        CachedInput::MultiLine { .. } => *multiline,
                        CachedInput::SingleLine { .. } => !*multiline,
                    });
                    if !matches_mode {
                        let cached = create_cached_input(
                            sid.clone(),
                            cid.clone(),
                            resolved,
                            placeholder.clone(),
                            *multiline,
                            binding_path,
                            on_submit.clone(),
                            on_event.clone(),
                            window,
                            cx,
                        );
                        self.inputs.insert(key, cached);
                    } else if let Some(entry) = self.inputs.get_mut(&key) {
                        sync_existing_input(entry, &resolved, window, cx);
                    }
                }
                A2uiComponentKind::Tabs {
                    tabs,
                    selected_index,
                } => {
                    let key = (sid.clone(), cid.clone());
                    let max_idx = tabs.len().saturating_sub(1);
                    if let Some(path) = selected_index
                        && let Ok(ptr) = qaqh_protocol::a2ui::JsonPointer::parse(path)
                        && let Ok(Some(val)) = ptr.get(&doc.data_model)
                        && let Some(idx) = val.as_i64()
                    {
                        let clamped = (idx.max(0) as usize).min(max_idx);
                        self.tabs.insert(key, clamped);
                    } else {
                        let entry = self.tabs.entry(key).or_insert(0);
                        *entry = (*entry).min(max_idx);
                    }
                }
                _ => {}
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn create_cached_input(
    surface_id: String,
    component_id: String,
    initial: String,
    placeholder: Option<String>,
    multiline: bool,
    binding_path: Option<String>,
    on_submit: Option<A2uiAction>,
    on_event: A2uiEventHandler,
    window: &mut Window,
    cx: &mut App,
) -> CachedInput {
    let ph = placeholder.unwrap_or_default();
    if multiline {
        let entity = cx.new(|cx| TextareaState::new(window, cx).placeholder(ph));
        entity.update(cx, |state, cx| {
            state.set_value(initial.as_str(), window, cx)
        });
        let sid = surface_id.clone();
        let cid = component_id.clone();
        let sub = cx.subscribe(&entity, move |state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = state.read(cx).value().to_string();
                on_event(
                    A2uiEvent::TextChanged {
                        surface_id: sid.clone(),
                        component_id: cid.clone(),
                        path: binding_path.clone(),
                        value: text,
                    },
                    cx,
                );
            }
        });
        CachedInput::MultiLine {
            entity,
            _subscription: sub,
            last_synced: initial,
        }
    } else {
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
        entity.update(cx, |state, cx| {
            state.set_value(initial.as_str(), window, cx)
        });
        let sid = surface_id.clone();
        let cid = component_id.clone();
        let sub = cx.subscribe(&entity, move |state, event: &InputEvent, cx| match event {
            InputEvent::Change => {
                let text = state.read(cx).value().to_string();
                on_event(
                    A2uiEvent::TextChanged {
                        surface_id: sid.clone(),
                        component_id: cid.clone(),
                        path: binding_path.clone(),
                        value: text,
                    },
                    cx,
                );
            }
            InputEvent::PressEnter { shift: false, .. } => {
                on_event(
                    A2uiEvent::TextSubmitted {
                        surface_id: sid.clone(),
                        component_id: cid.clone(),
                        action: on_submit.clone(),
                    },
                    cx,
                );
            }
            _ => {}
        });
        CachedInput::SingleLine {
            entity,
            _subscription: sub,
            last_synced: initial,
        }
    }
}

fn sync_existing_input(
    entry: &mut CachedInput,
    resolved: &str,
    window: &mut Window,
    cx: &mut App,
) {
    match entry {
        CachedInput::SingleLine {
            entity,
            last_synced,
            ..
        } => {
            if last_synced != resolved {
                entity.update(cx, |state, cx| state.set_value(resolved, window, cx));
                *last_synced = resolved.to_owned();
            }
        }
        CachedInput::MultiLine {
            entity,
            last_synced,
            ..
        } => {
            if last_synced != resolved {
                entity.update(cx, |state, cx| state.set_value(resolved, window, cx));
                *last_synced = resolved.to_owned();
            }
        }
    }
}
