use std::collections::BTreeMap;

use crate::{
    A2uiAction, A2uiActionParam, A2uiActionTarget, A2uiBoundValue, A2uiButtonVariant,
    A2uiCallerPolicy, A2uiChoiceOption, A2uiComponent, A2uiComponentKind, A2uiDirection, A2uiError,
    A2uiFunctionDecl, A2uiSurfaceOp, A2uiTextVariant, A2uiTone, A2uiValue, BoundBool, BoundNumber,
    BoundString, BoundStrings, DEFAULT_CATALOG_ID, JsonPointer, MAX_COMPONENTS_PER_SURFACE,
    MAX_DATA_MODEL_BYTES, MAX_TEXT_BYTES, MAX_TREE_DEPTH, SurfaceRegistry,
};

#[test]
fn json_pointer_rfc6901_escapes_and_mutations() {
    let mut root = A2uiValue::Object(BTreeMap::new());
    let ptr_tilde = JsonPointer::parse("/a~0b/c~1d").unwrap();
    assert_eq!(ptr_tilde.tokens(), &["a~b", "c/d"]);
    assert_eq!(ptr_tilde.to_pointer_string(), "/a~0b/c~1d");

    ptr_tilde.set(&mut root, A2uiValue::Int(42)).unwrap();
    assert_eq!(ptr_tilde.get(&root).unwrap(), Some(&A2uiValue::Int(42)));

    // Append to array with '-' and address index '0'
    let arr_ptr = JsonPointer::parse("/items/-").unwrap();
    JsonPointer::parse("/items")
        .unwrap()
        .set(&mut root, A2uiValue::Array(vec![]))
        .unwrap();
    arr_ptr.set(&mut root, A2uiValue::String("first".into())).unwrap();
    arr_ptr.set(&mut root, A2uiValue::String("second".into())).unwrap();

    assert_eq!(
        JsonPointer::parse("/items/1").unwrap().get(&root).unwrap(),
        Some(&A2uiValue::String("second".into()))
    );

    // Invalid pointers and leading-zero array index fail closed
    assert!(matches!(
        JsonPointer::parse("no_leading_slash"),
        Err(A2uiError::InvalidPointer(_))
    ));
    assert!(matches!(
        JsonPointer::parse("/bad~2escape"),
        Err(A2uiError::InvalidPointer(_))
    ));
    assert!(matches!(
        JsonPointer::parse("/items/01").unwrap().get(&root),
        Err(A2uiError::InvalidArrayIndex { .. })
    ));
    assert!(matches!(
        JsonPointer::root().remove(&mut root),
        Err(A2uiError::CannotRemoveRoot)
    ));
}

#[test]
fn cycle_and_depth_budget_fail_closed() {
    let mut reg = SurfaceRegistry::new();
    let cyclic = A2uiSurfaceOp::CreateSurface {
        surface_id: "s1".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "a".into(),
        components: vec![
            A2uiComponent {
                id: "a".into(),
                kind: A2uiComponentKind::Column {
                    children: vec!["b".into()],
                    gap: None,
                    align: None,
                },
            },
            A2uiComponent {
                id: "b".into(),
                kind: A2uiComponentKind::Row {
                    children: vec!["a".into()],
                    gap: None,
                    align: None,
                },
            },
        ],
        data_model: A2uiValue::object(),
        functions: vec![],
    };
    assert!(matches!(reg.apply_op(cyclic), Err(A2uiError::CycleDetected { .. })));

    // Depth > MAX_TREE_DEPTH (16)
    let mut deep_components = Vec::new();
    for i in 0..=MAX_TREE_DEPTH {
        let next = format!("n{}", i + 1);
        let kind = if i == MAX_TREE_DEPTH {
            A2uiComponentKind::Text {
                text: BoundString::literal("leaf"),
                variant: A2uiTextVariant::Plain,
            }
        } else {
            A2uiComponentKind::Column {
                children: vec![next],
                gap: None,
                align: None,
            }
        };
        deep_components.push(A2uiComponent {
            id: format!("n{i}"),
            kind,
        });
    }
    let too_deep = A2uiSurfaceOp::CreateSurface {
        surface_id: "s2".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "n0".into(),
        components: deep_components,
        data_model: A2uiValue::object(),
        functions: vec![],
    };
    assert!(matches!(
        reg.apply_op(too_deep),
        Err(A2uiError::DepthExceeded { .. })
    ));
}

#[test]
fn component_count_text_and_data_model_budgets_enforced() {
    let mut reg = SurfaceRegistry::new();
    let too_many: Vec<A2uiComponent> = (0..=MAX_COMPONENTS_PER_SURFACE)
        .map(|i| A2uiComponent {
            id: format!("c{i}"),
            kind: A2uiComponentKind::Divider {
                orientation: A2uiDirection::Horizontal,
            },
        })
        .collect();
    let res = reg.apply_op(A2uiSurfaceOp::CreateSurface {
        surface_id: "over_comp".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "c0".into(),
        components: too_many,
        data_model: A2uiValue::object(),
        functions: vec![],
    });
    assert!(matches!(res, Err(A2uiError::ComponentLimitExceeded { .. })));

    let huge_text = "x".repeat(MAX_TEXT_BYTES + 1);
    let res = reg.apply_op(A2uiSurfaceOp::CreateSurface {
        surface_id: "over_text".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "t0".into(),
        components: vec![A2uiComponent {
            id: "t0".into(),
            kind: A2uiComponentKind::Text {
                text: BoundString::literal(huge_text),
                variant: A2uiTextVariant::Plain,
            },
        }],
        data_model: A2uiValue::object(),
        functions: vec![],
    });
    assert!(matches!(res, Err(A2uiError::TextBudgetExceeded { .. })));

    // DataModel budget > 256 KiB via multiple 32 KiB chunks
    reg.apply_op(A2uiSurfaceOp::CreateSurface {
        surface_id: "dm".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "t0".into(),
        components: vec![A2uiComponent {
            id: "t0".into(),
            kind: A2uiComponentKind::Badge {
                text: BoundString::literal("ok"),
                tone: A2uiTone::Ok,
            },
        }],
        data_model: A2uiValue::object(),
        functions: vec![],
    })
    .unwrap();

    let chunk = "a".repeat(MAX_TEXT_BYTES);
    let mut hit_budget = false;
    for i in 0..16 {
        let r = reg.apply_op(A2uiSurfaceOp::UpdateDataModel {
            surface_id: "dm".into(),
            path: format!("/k{i}"),
            value: Some(A2uiValue::String(chunk.clone())),
        });
        if matches!(r, Err(A2uiError::DataModelBudgetExceeded { .. })) {
            hit_budget = true;
            break;
        }
        r.unwrap();
    }
    assert!(hit_budget, "expected DataModel to hit {} bytes budget", MAX_DATA_MODEL_BYTES);
}

#[test]
fn atomic_rollback_two_way_bindings_and_action_rpc() {
    let mut reg = SurfaceRegistry::new();
    reg.apply_op(A2uiSurfaceOp::CreateSurface {
        surface_id: "deploy".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![
            A2uiComponent {
                id: "root".into(),
                kind: A2uiComponentKind::Column {
                    children: vec!["name".into(), "agree".into(), "env".into(), "prog".into(), "submit".into()],
                    gap: Some(8),
                    align: None,
                },
            },
            A2uiComponent {
                id: "name".into(),
                kind: A2uiComponentKind::TextField {
                    value: BoundString::path("/form/service"),
                    label: Some(BoundString::literal("Service")),
                    placeholder: Some("api-gateway".into()),
                    multiline: false,
                    disabled: BoundBool::literal(false),
                    on_submit: None,
                },
            },
            A2uiComponent {
                id: "agree".into(),
                kind: A2uiComponentKind::CheckBox {
                    checked: BoundBool::path("/form/dry_run"),
                    label: BoundString::literal("Dry Run"),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "env".into(),
                kind: A2uiComponentKind::ChoicePicker {
                    options: vec![
                        A2uiChoiceOption {
                            value: "staging".into(),
                            label: "Staging".into(),
                            description: None,
                        },
                        A2uiChoiceOption {
                            value: "prod".into(),
                            label: "Production".into(),
                            description: None,
                        },
                    ],
                    selected: BoundStrings::path("/form/envs"),
                    multiple: false,
                    label: Some(BoundString::literal("Environment")),
                    disabled: BoundBool::literal(false),
                    on_change: None,
                },
            },
            A2uiComponent {
                id: "prog".into(),
                kind: A2uiComponentKind::Progress {
                    value: BoundNumber::literal(50.0),
                    max: Some(100.0),
                    label: None,
                    indeterminate: false,
                },
            },
            A2uiComponent {
                id: "submit".into(),
                kind: A2uiComponentKind::Button {
                    label: BoundString::literal("Deploy"),
                    variant: A2uiButtonVariant::Primary,
                    disabled: BoundBool::literal(false),
                    action: Some(A2uiAction {
                        name: "trigger_deploy".into(),
                        context: vec![
                            A2uiActionParam {
                                key: "service".into(),
                                value: A2uiBoundValue::Path("/form/service".into()),
                            },
                            A2uiActionParam {
                                key: "dry_run".into(),
                                value: A2uiBoundValue::Path("/form/dry_run".into()),
                            },
                        ],
                    }),
                },
            },
        ],
        data_model: A2uiValue::object(),
        functions: vec![A2uiFunctionDecl {
            name: "trigger_deploy".into(),
            description: "Submit deploy parameters".into(),
            allowed_callers: A2uiCallerPolicy::AgentOnly,
        }],
    })
    .unwrap();

    // Bad UpdateComponents must fail atomically without modifying live revision
    let bad_update = A2uiSurfaceOp::UpdateComponents {
        surface_id: "deploy".into(),
        components: vec![A2uiComponent {
            id: "root".into(),
            kind: A2uiComponentKind::Column {
                children: vec!["nonexistent".into()],
                gap: None,
                align: None,
            },
        }],
    };
    assert!(matches!(
        reg.apply_op(bad_update),
        Err(A2uiError::MissingComponent { .. })
    ));
    let doc = reg.get_mut("deploy").unwrap();
    assert_eq!(doc.revision, 1);

    doc.set_bound_string("/form/service", "billing-api".into()).unwrap();
    doc.set_bound_bool("/form/dry_run", true).unwrap();
    let chosen = doc.toggle_choice("/form/envs", "prod", false).unwrap();
    assert_eq!(chosen, vec!["prod".to_string()]);

    let submit_action = match &doc.component("submit").unwrap().kind {
        A2uiComponentKind::Button { action, .. } => action.as_ref().unwrap().clone(),
        _ => unreachable!(),
    };
    let inv = doc.resolve_action("submit", &submit_action).unwrap();
    assert_eq!(inv.target, A2uiActionTarget::AgentSession);
    assert_eq!(
        inv.resolved_context.get("service"),
        Some(&A2uiValue::String("billing-api".into()))
    );
    assert_eq!(
        inv.resolved_context.get("dry_run"),
        Some(&A2uiValue::Bool(true))
    );

    reg.apply_op(A2uiSurfaceOp::DeleteSurface {
        surface_id: "deploy".into(),
    })
    .unwrap();
    assert!(reg.is_empty());
}
