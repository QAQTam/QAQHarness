use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use qaqh_protocol::a2ui::{
    A2uiAction, A2uiActionParam, A2uiActionTarget, A2uiBoundValue, A2uiButtonVariant,
    A2uiCallerPolicy, A2uiChoiceOption, A2uiComponent, A2uiComponentKind, A2uiDirection,
    A2uiFunctionDecl, A2uiSurfaceOp, A2uiTabItem, A2uiTableColumn, A2uiTextVariant, A2uiTone,
    A2uiValue, BoundBool, BoundNumber, BoundString, BoundStrings, DEFAULT_CATALOG_ID,
    SurfaceRegistry,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::theme::{ColorSupport, Theme, ThemeKind};

use super::{A2uiKeyOutcome, A2uiSurfaceUiState, render_surface};

fn demo_registry() -> SurfaceRegistry {
    let mut row1 = BTreeMap::new();
    row1.insert("node".into(), A2uiValue::String("worker-01".into()));
    row1.insert("cpu".into(), A2uiValue::String("18%".into()));

    let mut reg = SurfaceRegistry::new();
    reg.apply_op(A2uiSurfaceOp::CreateSurface {
        surface_id: "tui-demo".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "card".into(),
        components: vec![
            A2uiComponent {
                id: "card".into(),
                kind: A2uiComponentKind::Card {
                    title: Some(BoundString::literal("TUI A2UI Panel")),
                    subtitle: Some(BoundString::literal("14-component snapshot")),
                    child: "root-col".into(),
                },
            },
            A2uiComponent {
                id: "root-col".into(),
                kind: A2uiComponentKind::Column {
                    children: vec![
                        "top-row".into(),
                        "rule".into(),
                        "tabs".into(),
                        "prog".into(),
                        "tbl".into(),
                        "items-list".into(),
                    ],
                    gap: Some(4),
                    align: None,
                },
            },
            A2uiComponent {
                id: "top-row".into(),
                kind: A2uiComponentKind::Row {
                    children: vec!["h".into(), "badge".into()],
                    gap: Some(8),
                    align: None,
                },
            },
            A2uiComponent {
                id: "h".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("Deploy Console"),
                    variant: A2uiTextVariant::Heading,
                },
            },
            A2uiComponent {
                id: "badge".into(),
                kind: A2uiComponentKind::Badge {
                    text: BoundString::literal("READY"),
                    tone: A2uiTone::Ok,
                },
            },
            A2uiComponent {
                id: "rule".into(),
                kind: A2uiComponentKind::Divider {
                    orientation: A2uiDirection::Horizontal,
                },
            },
            A2uiComponent {
                id: "tabs".into(),
                kind: A2uiComponentKind::Tabs {
                    tabs: vec![
                        A2uiTabItem {
                            id: "summary".into(),
                            label: BoundString::literal("Summary"),
                            child: "tab-summary".into(),
                        },
                        A2uiTabItem {
                            id: "details".into(),
                            label: BoundString::literal("Details"),
                            child: "tab-details".into(),
                        },
                    ],
                    selected_index: Some("/ui/tab".into()),
                },
            },
            A2uiComponent {
                id: "tab-summary".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("Summary body"),
                    variant: A2uiTextVariant::Plain,
                },
            },
            A2uiComponent {
                id: "tab-details".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("echo ok"),
                    variant: A2uiTextVariant::Code,
                },
            },
            A2uiComponent {
                id: "prog".into(),
                kind: A2uiComponentKind::Progress {
                    value: BoundNumber::literal(60.0),
                    max: Some(qaqh_protocol::a2ui::A2uiNumber::new(100.0)),
                    label: Some(BoundString::literal("Sync")),
                    indeterminate: false,
                },
            },
            A2uiComponent {
                id: "tbl".into(),
                kind: A2uiComponentKind::Table {
                    columns: vec![
                        A2uiTableColumn {
                            key: "node".into(),
                            header: "Node".into(),
                            weight: None,
                        },
                        A2uiTableColumn {
                            key: "cpu".into(),
                            header: "CPU".into(),
                            weight: None,
                        },
                    ],
                    rows_path: None,
                    static_rows: vec![row1],
                },
            },
            A2uiComponent {
                id: "items-list".into(),
                kind: A2uiComponentKind::List {
                    children: vec![
                        "tag-input".into(),
                        "dry-chk".into(),
                        "mode-pick".into(),
                        "go-btn".into(),
                    ],
                    direction: A2uiDirection::Vertical,
                    gap: None,
                },
            },
            A2uiComponent {
                id: "tag-input".into(),
                kind: A2uiComponentKind::TextField {
                    value: BoundString::path("/form/tag"),
                    label: Some(BoundString::literal("Tag")),
                    placeholder: Some("v1.0".into()),
                    multiline: false,
                    disabled: BoundBool::literal(false),
                    on_submit: None,
                },
            },
            A2uiComponent {
                id: "dry-chk".into(),
                kind: A2uiComponentKind::CheckBox {
                    checked: BoundBool::path("/form/dry"),
                    label: BoundString::literal("Dry-Run"),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "mode-pick".into(),
                kind: A2uiComponentKind::ChoicePicker {
                    options: vec![
                        A2uiChoiceOption {
                            value: "fast".into(),
                            label: "Fast".into(),
                            description: None,
                        },
                        A2uiChoiceOption {
                            value: "safe".into(),
                            label: "Safe".into(),
                            description: None,
                        },
                    ],
                    selected: BoundStrings::path("/form/mode"),
                    multiple: false,
                    label: Some(BoundString::literal("Strategy")),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "go-btn".into(),
                kind: A2uiComponentKind::Button {
                    label: BoundString::literal("Launch"),
                    variant: A2uiButtonVariant::Primary,
                    disabled: BoundBool::literal(false),
                    action: Some(A2uiAction {
                        name: "launch".into(),
                        context: vec![
                            A2uiActionParam {
                                key: "tag".into(),
                                value: A2uiBoundValue::Path("/form/tag".into()),
                            },
                            A2uiActionParam {
                                key: "dry".into(),
                                value: A2uiBoundValue::Path("/form/dry".into()),
                            },
                            A2uiActionParam {
                                key: "mode".into(),
                                value: A2uiBoundValue::Path("/form/mode".into()),
                            },
                        ],
                    }),
                },
            },
        ],
        data_model: A2uiValue::object(),
        functions: vec![A2uiFunctionDecl {
            name: "launch".into(),
            description: "Launch deployment".into(),
            allowed_callers: A2uiCallerPolicy::AgentOnly,
        }],
    })
    .unwrap();
    reg
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut lines = Vec::new();
    for y in 0..buf.area.height {
        let mut row = String::new();
        for x in 0..buf.area.width {
            row.push_str(buf[(x, y)].symbol());
        }
        lines.push(row.trim_end().to_owned());
    }
    lines.join("\n")
}

#[test]
fn snapshot_renders_all_14_components_and_handles_keyboard_focus() {
    let mut reg = demo_registry();
    let doc = reg.get_mut("tui-demo").unwrap();
    let mut ui = A2uiSurfaceUiState::new();
    let theme = Theme::resolve(ThemeKind::QaqhNight, ColorSupport::TrueColor);

    // 1. Snapshot render check
    let mut term = Terminal::new(TestBackend::new(80, 28)).unwrap();
    term.draw(|f| render_surface(f, f.area(), doc, &ui, &theme))
        .unwrap();
    let text = buffer_text(&term);
    assert!(text.contains("TUI A2UI Panel"));
    assert!(text.contains("Deploy Console"));
    assert!(text.contains("[READY]"));
    assert!(text.contains("Summary"));
    assert!(text.contains("60% Sync"));
    assert!(text.contains("worker-01"));
    assert!(text.contains("[ Launch ]"));

    // 2. Focus begins on Tabs -> switch tab with Right
    assert_eq!(ui.current_focus(doc).unwrap().component_id, "tabs");
    let res = ui
        .handle_key(doc, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
        .unwrap();
    assert_eq!(res, A2uiKeyOutcome::Consumed);
    assert_eq!(ui.tab_index(doc, "tabs"), 1);

    // 3. Tab to TextField, type "v2"
    ui.handle_key(doc, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        .unwrap();
    assert_eq!(ui.current_focus(doc).unwrap().component_id, "tag-input");
    for ch in ['v', '2'] {
        ui.handle_key(doc, KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
            .unwrap();
    }

    // 4. Tab to CheckBox, toggle with Space
    ui.handle_key(doc, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        .unwrap();
    assert_eq!(ui.current_focus(doc).unwrap().component_id, "dry-chk");
    ui.handle_key(doc, KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE))
        .unwrap();

    // 5. Tab twice to second ChoicePicker option ("safe"), select with Enter
    ui.handle_key(doc, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        .unwrap();
    ui.handle_key(doc, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        .unwrap();
    let focus = ui.current_focus(doc).unwrap();
    assert_eq!(focus.component_id, "mode-pick");
    assert_eq!(focus.option_index, Some(1));
    ui.handle_key(doc, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        .unwrap();

    // 6. Tab to Button, trigger Launch action
    ui.handle_key(doc, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
        .unwrap();
    assert_eq!(ui.current_focus(doc).unwrap().component_id, "go-btn");
    let outcome = ui
        .handle_key(doc, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        .unwrap();
    match outcome {
        A2uiKeyOutcome::Invoked(inv) => {
            assert_eq!(inv.target, A2uiActionTarget::AgentSession);
            assert_eq!(
                inv.resolved_context.get("tag"),
                Some(&A2uiValue::String("v2".into()))
            );
            assert_eq!(
                inv.resolved_context.get("dry"),
                Some(&A2uiValue::Bool(true))
            );
            assert_eq!(
                inv.resolved_context.get("mode"),
                Some(&A2uiValue::Array(vec![A2uiValue::String("safe".into())]))
            );
        }
        other => panic!("expected Invoked outcome, got {other:?}"),
    }
}
