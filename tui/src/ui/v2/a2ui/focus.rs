use std::collections::{HashMap, HashSet};

use crossterm::event::{KeyCode, KeyEvent};
use qaqh_protocol::a2ui::{
    A2uiAction, A2uiActionInvocation, A2uiComponentKind, A2uiError, A2uiValue, MAX_TREE_DEPTH,
    SurfaceDocument,
};

/// A single focusable target inside an A2UI surface in DFS display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct A2uiFocusItem {
    pub component_id: String,
    pub option_index: Option<usize>,
}

/// Result of handling a keyboard event on an A2UI surface.
#[derive(Debug, Clone, PartialEq)]
pub enum A2uiKeyOutcome {
    Ignored,
    Consumed,
    Invoked(A2uiActionInvocation),
}

/// Per-surface interactive state (focus cursor + local tab selections).
#[derive(Debug, Clone, Default)]
pub struct A2uiSurfaceUiState {
    focused_index: usize,
    tabs: HashMap<String, usize>,
}

impl A2uiSurfaceUiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tab_index(&self, doc: &SurfaceDocument, component_id: &str) -> usize {
        if let Some(A2uiComponentKind::Tabs {
            tabs,
            selected_index,
        }) = doc.component(component_id).map(|c| &c.kind)
        {
            let max_idx = tabs.len().saturating_sub(1);
            if let Some(path) = selected_index
                && let Ok(ptr) = qaqh_protocol::a2ui::JsonPointer::parse(path)
                && let Ok(Some(val)) = ptr.get(&doc.data_model)
                && let Some(idx) = val.as_i64()
            {
                return (idx.max(0) as usize).min(max_idx);
            }
            return self
                .tabs
                .get(component_id)
                .copied()
                .unwrap_or(0)
                .min(max_idx);
        }
        0
    }

    pub fn set_tab_index(
        &mut self,
        doc: &mut SurfaceDocument,
        component_id: &str,
        index: usize,
    ) -> Result<(), A2uiError> {
        let Some(comp) = doc.component(component_id) else {
            return Ok(());
        };
        let A2uiComponentKind::Tabs {
            tabs,
            selected_index,
        } = &comp.kind
        else {
            return Ok(());
        };
        if tabs.is_empty() {
            return Ok(());
        }
        let clamped = index.min(tabs.len().saturating_sub(1));
        self.tabs.insert(component_id.to_owned(), clamped);
        if let Some(path) = selected_index.clone() {
            doc.update_data_model(&path, Some(A2uiValue::Int(clamped as i64)))?;
        }
        Ok(())
    }

    pub fn focus_items(&self, doc: &SurfaceDocument) -> Vec<A2uiFocusItem> {
        let mut out = Vec::new();
        let mut visiting = HashSet::new();
        self.collect_focus(doc, &doc.root_id, 1, &mut visiting, &mut out);
        out
    }

    pub fn current_focus(&self, doc: &SurfaceDocument) -> Option<A2uiFocusItem> {
        let items = self.focus_items(doc);
        if items.is_empty() {
            return None;
        }
        items
            .get(self.focused_index.min(items.len() - 1))
            .cloned()
    }

    pub fn focus_next(&mut self, doc: &SurfaceDocument) -> bool {
        let count = self.focus_items(doc).len();
        if count == 0 {
            self.focused_index = 0;
            return false;
        }
        self.focused_index = (self.focused_index + 1) % count;
        true
    }

    pub fn focus_prev(&mut self, doc: &SurfaceDocument) -> bool {
        let count = self.focus_items(doc).len();
        if count == 0 {
            self.focused_index = 0;
            return false;
        }
        if self.focused_index == 0 || self.focused_index >= count {
            self.focused_index = count - 1;
        } else {
            self.focused_index -= 1;
        }
        true
    }

    pub fn handle_key(
        &mut self,
        doc: &mut SurfaceDocument,
        key: KeyEvent,
    ) -> Result<A2uiKeyOutcome, A2uiError> {
        match key.code {
            KeyCode::Tab => {
                return Ok(if self.focus_next(doc) {
                    A2uiKeyOutcome::Consumed
                } else {
                    A2uiKeyOutcome::Ignored
                });
            }
            KeyCode::BackTab => {
                return Ok(if self.focus_prev(doc) {
                    A2uiKeyOutcome::Consumed
                } else {
                    A2uiKeyOutcome::Ignored
                });
            }
            _ => {}
        }

        let Some(target) = self.current_focus(doc) else {
            return Ok(A2uiKeyOutcome::Ignored);
        };
        let Some(comp) = doc.component(&target.component_id).cloned() else {
            return Ok(A2uiKeyOutcome::Ignored);
        };

        match comp.kind {
            A2uiComponentKind::Button {
                disabled, action, ..
            } => {
                if doc.resolve_bool(&disabled) {
                    return Ok(A2uiKeyOutcome::Ignored);
                }
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
                    return invoke_optional(doc, &comp.id, action.as_ref());
                }
                Ok(A2uiKeyOutcome::Ignored)
            }
            A2uiComponentKind::CheckBox {
                checked,
                disabled,
                on_change,
                ..
            } => {
                if doc.resolve_bool(&disabled) {
                    return Ok(A2uiKeyOutcome::Ignored);
                }
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) {
                    let next = !doc.resolve_bool(&checked);
                    if let Some(path) = checked.binding_path() {
                        doc.set_bound_bool(path, next)?;
                    }
                    return invoke_optional(doc, &comp.id, on_change.as_ref());
                }
                Ok(A2uiKeyOutcome::Ignored)
            }
            A2uiComponentKind::ChoicePicker {
                options,
                selected,
                multiple,
                disabled,
                on_change,
                ..
            } => {
                if doc.resolve_bool(&disabled) {
                    return Ok(A2uiKeyOutcome::Ignored);
                }
                if matches!(key.code, KeyCode::Enter | KeyCode::Char(' '))
                    && let Some(opt_idx) = target.option_index
                    && let Some(opt) = options.get(opt_idx)
                {
                    if let Some(path) = selected.binding_path() {
                        doc.toggle_choice(path, &opt.value, multiple)?;
                    }
                    return invoke_optional(doc, &comp.id, on_change.as_ref());
                }
                Ok(A2uiKeyOutcome::Ignored)
            }
            A2uiComponentKind::TextField {
                value,
                disabled,
                on_submit,
                ..
            } => {
                if doc.resolve_bool(&disabled) {
                    return Ok(A2uiKeyOutcome::Ignored);
                }
                match key.code {
                    KeyCode::Char(ch) => {
                        if let Some(path) = value.binding_path() {
                            let mut current = doc.resolve_string(&value);
                            current.push(ch);
                            doc.set_bound_string(path, current)?;
                            return Ok(A2uiKeyOutcome::Consumed);
                        }
                        Ok(A2uiKeyOutcome::Ignored)
                    }
                    KeyCode::Backspace => {
                        if let Some(path) = value.binding_path() {
                            let mut current = doc.resolve_string(&value);
                            current.pop();
                            doc.set_bound_string(path, current)?;
                            return Ok(A2uiKeyOutcome::Consumed);
                        }
                        Ok(A2uiKeyOutcome::Ignored)
                    }
                    KeyCode::Enter => invoke_optional(doc, &comp.id, on_submit.as_ref()),
                    _ => Ok(A2uiKeyOutcome::Ignored),
                }
            }
            A2uiComponentKind::Tabs { tabs, .. } => {
                if tabs.is_empty() {
                    return Ok(A2uiKeyOutcome::Ignored);
                }
                let current = self.tab_index(doc, &comp.id);
                let next = match key.code {
                    KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                        (current + 1) % tabs.len()
                    }
                    KeyCode::Left => {
                        if current == 0 {
                            tabs.len() - 1
                        } else {
                            current - 1
                        }
                    }
                    _ => return Ok(A2uiKeyOutcome::Ignored),
                };
                self.set_tab_index(doc, &comp.id, next)?;
                Ok(A2uiKeyOutcome::Consumed)
            }
            _ => Ok(A2uiKeyOutcome::Ignored),
        }
    }

    fn collect_focus<'a>(
        &self,
        doc: &'a SurfaceDocument,
        component_id: &'a str,
        depth: usize,
        visiting: &mut HashSet<&'a str>,
        out: &mut Vec<A2uiFocusItem>,
    ) {
        if depth > MAX_TREE_DEPTH || !visiting.insert(component_id) {
            return;
        }
        let Some(comp) = doc.component(component_id) else {
            visiting.remove(component_id);
            return;
        };

        match &comp.kind {
            A2uiComponentKind::Column { children, .. }
            | A2uiComponentKind::Row { children, .. }
            | A2uiComponentKind::List { children, .. } => {
                for child in children {
                    self.collect_focus(doc, child, depth + 1, visiting, out);
                }
            }
            A2uiComponentKind::Card { child, .. } => {
                self.collect_focus(doc, child, depth + 1, visiting, out);
            }
            A2uiComponentKind::Tabs { tabs, .. } => {
                if !tabs.is_empty() {
                    out.push(A2uiFocusItem {
                        component_id: comp.id.clone(),
                        option_index: None,
                    });
                    let idx = self.tab_index(doc, &comp.id).min(tabs.len() - 1);
                    self.collect_focus(doc, &tabs[idx].child, depth + 1, visiting, out);
                }
            }
            A2uiComponentKind::Button { disabled, .. }
            | A2uiComponentKind::TextField { disabled, .. }
            | A2uiComponentKind::CheckBox { disabled, .. } => {
                if !doc.resolve_bool(disabled) {
                    out.push(A2uiFocusItem {
                        component_id: comp.id.clone(),
                        option_index: None,
                    });
                }
            }
            A2uiComponentKind::ChoicePicker {
                options, disabled, ..
            } => {
                if !doc.resolve_bool(disabled) {
                    for idx in 0..options.len() {
                        out.push(A2uiFocusItem {
                            component_id: comp.id.clone(),
                            option_index: Some(idx),
                        });
                    }
                }
            }
            A2uiComponentKind::Divider { .. }
            | A2uiComponentKind::Text { .. }
            | A2uiComponentKind::Badge { .. }
            | A2uiComponentKind::Progress { .. }
            | A2uiComponentKind::Table { .. } => {}
        }

        visiting.remove(component_id);
    }
}

fn invoke_optional(
    doc: &SurfaceDocument,
    component_id: &str,
    action: Option<&A2uiAction>,
) -> Result<A2uiKeyOutcome, A2uiError> {
    let Some(action) = action else {
        return Ok(A2uiKeyOutcome::Consumed);
    };
    let inv = doc.resolve_action(component_id, action)?;
    Ok(A2uiKeyOutcome::Invoked(inv))
}
