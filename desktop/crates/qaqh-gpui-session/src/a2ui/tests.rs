use std::collections::{BTreeMap, HashSet};

use qaqh_protocol::a2ui::{
    A2uiAction, A2uiActionParam, A2uiActionTarget, A2uiBoundValue, A2uiButtonVariant,
    A2uiCallerPolicy, A2uiChoiceOption, A2uiComponent, A2uiComponentKind, A2uiDirection,
    A2uiFunctionDecl, A2uiSurfaceOp, A2uiTabItem, A2uiTableColumn, A2uiTextVariant, A2uiTone,
    A2uiValue, BoundBool, BoundNumber, BoundString, BoundStrings, DEFAULT_CATALOG_ID,
    SurfaceRegistry,
};

use super::{A2uiEvent, SurfaceEntityCache, apply_ui_event};

fn all_14_components_surface_op() -> A2uiSurfaceOp {
    let mut row1 = BTreeMap::new();
    row1.insert("service".into(), A2uiValue::String("auth".into()));
    row1.insert("status".into(), A2uiValue::String("healthy".into()));

    A2uiSurfaceOp::CreateSurface {
        surface_id: "demo-14".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![
            A2uiComponent {
                id: "root".into(),
                kind: A2uiComponentKind::Card {
                    title: Some(BoundString::literal("A2UI 14-Component Showcase")),
                    subtitle: Some(BoundString::literal("Native GPUI projection")),
                    child: "col".into(),
                },
            },
            A2uiComponent {
                id: "col".into(),
                kind: A2uiComponentKind::Column {
                    children: vec![
                        "header-row".into(),
                        "div-1".into(),
                        "tabs".into(),
                        "prog".into(),
                        "tbl".into(),
                        "form-list".into(),
                    ],
                    gap: Some(8),
                    align: None,
                },
            },
            A2uiComponent {
                id: "header-row".into(),
                kind: A2uiComponentKind::Row {
                    children: vec!["title".into(), "status-badge".into()],
                    gap: Some(8),
                    align: None,
                },
            },
            A2uiComponent {
                id: "title".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("Cluster Status"),
                    variant: A2uiTextVariant::Heading,
                },
            },
            A2uiComponent {
                id: "status-badge".into(),
                kind: A2uiComponentKind::Badge {
                    text: BoundString::literal("ONLINE"),
                    tone: A2uiTone::Ok,
                },
            },
            A2uiComponent {
                id: "div-1".into(),
                kind: A2uiComponentKind::Divider {
                    orientation: A2uiDirection::Horizontal,
                },
            },
            A2uiComponent {
                id: "tabs".into(),
                kind: A2uiComponentKind::Tabs {
                    tabs: vec![
                        A2uiTabItem {
                            id: "overview".into(),
                            label: BoundString::literal("Overview"),
                            child: "tab-overview".into(),
                        },
                        A2uiTabItem {
                            id: "raw".into(),
                            label: BoundString::literal("Code"),
                            child: "tab-code".into(),
                        },
                    ],
                    selected_index: Some("/ui/tab".into()),
                },
            },
            A2uiComponent {
                id: "tab-overview".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("All nodes healthy"),
                    variant: A2uiTextVariant::Plain,
                },
            },
            A2uiComponent {
                id: "tab-code".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("status = ok"),
                    variant: A2uiTextVariant::Code,
                },
            },
            A2uiComponent {
                id: "prog".into(),
                kind: A2uiComponentKind::Progress {
                    value: BoundNumber::literal(75.0),
                    max: Some(qaqh_protocol::a2ui::A2uiNumber::new(100.0)),
                    label: Some(BoundString::literal("Rollout")),
                    indeterminate: false,
                },
            },
            A2uiComponent {
                id: "tbl".into(),
                kind: A2uiComponentKind::Table {
                    columns: vec![
                        A2uiTableColumn {
                            key: "service".into(),
                            header: "Service".into(),
                            weight: Some(1),
                        },
                        A2uiTableColumn {
                            key: "status".into(),
                            header: "Status".into(),
                            weight: Some(1),
                        },
                    ],
                    rows_path: None,
                    static_rows: vec![row1],
                },
            },
            A2uiComponent {
                id: "form-list".into(),
                kind: A2uiComponentKind::List {
                    children: vec![
                        "note-field".into(),
                        "confirm-chk".into(),
                        "region-pick".into(),
                        "apply-btn".into(),
                    ],
                    direction: A2uiDirection::Vertical,
                    gap: Some(6),
                },
            },
            A2uiComponent {
                id: "note-field".into(),
                kind: A2uiComponentKind::TextField {
                    value: BoundString::path("/form/note"),
                    label: Some(BoundString::literal("Release Note")),
                    placeholder: Some("Enter note...".into()),
                    multiline: false,
                    disabled: BoundBool::literal(false),
                    on_submit: None,
                },
            },
            A2uiComponent {
                id: "confirm-chk".into(),
                kind: A2uiComponentKind::CheckBox {
                    checked: BoundBool::path("/form/confirmed"),
                    label: BoundString::literal("Confirm Rollout"),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "region-pick".into(),
                kind: A2uiComponentKind::ChoicePicker {
                    options: vec![
                        A2uiChoiceOption {
                            value: "us-east".into(),
                            label: "US East".into(),
                            description: None,
                        },
                        A2uiChoiceOption {
                            value: "eu-west".into(),
                            label: "EU West".into(),
                            description: None,
                        },
                    ],
                    selected: BoundStrings::path("/form/regions"),
                    multiple: true,
                    label: Some(BoundString::literal("Regions")),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "apply-btn".into(),
                kind: A2uiComponentKind::Button {
                    label: BoundString::literal("Apply"),
                    variant: A2uiButtonVariant::Primary,
                    disabled: BoundBool::literal(false),
                    action: Some(A2uiAction {
                        name: "apply_rollout".into(),
                        context: vec![A2uiActionParam {
                            key: "note".into(),
                            value: A2uiBoundValue::Path("/form/note".into()),
                        }],
                    }),
                },
            },
        ],
        data_model: A2uiValue::object(),
        functions: vec![A2uiFunctionDecl {
            name: "apply_rollout".into(),
            description: "Apply cluster rollout".into(),
            allowed_callers: A2uiCallerPolicy::AgentOnly,
        }],
    }
}

#[test]
fn entity_cache_event_roundtrip_and_gc_on_delete_surface() {
    let mut registry = SurfaceRegistry::new();
    registry.apply_op(all_14_components_surface_op()).unwrap();

    let mut cache = SurfaceEntityCache::new();
    let doc = registry.get_mut("demo-14").unwrap();

    // Simulate TabSelected -> updates cache + DataModel
    let tab_res = apply_ui_event(
        doc,
        &mut cache,
        &A2uiEvent::TabSelected {
            surface_id: "demo-14".into(),
            component_id: "tabs".into(),
            index: 1,
            selected_index_path: Some("/ui/tab".into()),
        },
    )
    .unwrap();
    assert!(tab_res.is_none());
    assert_eq!(cache.tab_index("demo-14", "tabs"), 1);
    assert!(cache.has_surface("demo-14"));

    // Simulate TextChanged + CheckBoxToggled + ChoiceSelected + ButtonClicked
    apply_ui_event(
        doc,
        &mut cache,
        &A2uiEvent::TextChanged {
            surface_id: "demo-14".into(),
            component_id: "note-field".into(),
            path: Some("/form/note".into()),
            value: "hotfix-42".into(),
        },
    )
    .unwrap();
    apply_ui_event(
        doc,
        &mut cache,
        &A2uiEvent::CheckBoxToggled {
            surface_id: "demo-14".into(),
            component_id: "confirm-chk".into(),
            path: Some("/form/confirmed".into()),
            checked: true,
            action: None,
        },
    )
    .unwrap();
    apply_ui_event(
        doc,
        &mut cache,
        &A2uiEvent::ChoiceSelected {
            surface_id: "demo-14".into(),
            component_id: "region-pick".into(),
            path: Some("/form/regions".into()),
            option_value: "eu-west".into(),
            multiple: true,
            action: None,
        },
    )
    .unwrap();

    let action = match &doc.component("apply-btn").unwrap().kind {
        A2uiComponentKind::Button { action, .. } => action.clone(),
        _ => unreachable!(),
    };
    let inv = apply_ui_event(
        doc,
        &mut cache,
        &A2uiEvent::ButtonClicked {
            surface_id: "demo-14".into(),
            component_id: "apply-btn".into(),
            action,
        },
    )
    .unwrap()
    .expect("button should emit resolved invocation");
    assert_eq!(inv.target, A2uiActionTarget::AgentSession);
    assert_eq!(
        inv.resolved_context.get("note"),
        Some(&A2uiValue::String("hotfix-42".into()))
    );

    // DeleteSurface + GC must purge all cached state for "demo-14"
    registry
        .apply_op(A2uiSurfaceOp::DeleteSurface {
            surface_id: "demo-14".into(),
        })
        .unwrap();
    let active: HashSet<&str> = registry.surface_ids().collect();
    cache.retain_surfaces(&active);
    assert!(!cache.has_surface("demo-14"));
    assert_eq!(cache.cached_tab_count(), 0);
}
