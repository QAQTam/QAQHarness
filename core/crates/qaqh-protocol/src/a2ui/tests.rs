#![allow(clippy::unwrap_used)]

use crate::a2ui::{
    A2uiComponent, A2uiComponentKind, A2uiError, A2uiSurfaceOp, A2uiValue,
    BoundString, DEFAULT_CATALOG_ID, JsonPointer, MAX_COMPONENTS_PER_SURFACE,
    MAX_TEXT_BYTES, MAX_TREE_DEPTH, SurfaceDocument, SurfaceRegistry,
};
use std::collections::BTreeMap;

fn text_component(id: &str, text: &str) -> A2uiComponent {
    A2uiComponent {
        id: id.to_owned(),
        kind: A2uiComponentKind::Text {
            text: BoundString::literal(text),
            variant: crate::a2ui::A2uiTextVariant::Plain,
        },
    }
}

fn create_op() -> A2uiSurfaceOp {
    A2uiSurfaceOp::CreateSurface {
        surface_id: "main".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![
            A2uiComponent {
                id: "root".into(),
                kind: A2uiComponentKind::Column {
                    children: vec!["greeting".into()],
                    gap: Some(8),
                    align: None,
                },
            },
            text_component("greeting", "hello"),
        ],
        data_model: A2uiValue::object(),
        functions: Vec::new(),
    }
}

#[test]
fn surface_op_postcard_roundtrip_is_bit_exact() {
    let ops = vec![
        create_op(),
        A2uiSurfaceOp::UpdateComponents {
            surface_id: "main".into(),
            components: vec![text_component("greeting", "updated")],
        },
        A2uiSurfaceOp::UpdateDataModel {
            surface_id: "main".into(),
            path: "/title".into(),
            value: Some(A2uiValue::String("daily".into())),
        },
        A2uiSurfaceOp::DeleteSurface {
            surface_id: "main".into(),
        },
        A2uiSurfaceOp::StreamPatch {
            surface_id: "main".into(),
            catalog_id: DEFAULT_CATALOG_ID.into(),
            root_id: "root".into(),
            components: vec![text_component("root", "streaming")],
            data_model: Some(A2uiValue::object()),
            functions: Vec::new(),
        },
    ];
    for op in ops {
        let bytes = postcard::to_allocvec(&op).expect("encode");
        let decoded: A2uiSurfaceOp = postcard::from_bytes(&bytes).expect("decode");
        assert_eq!(decoded, op);
    }
}

#[test]
fn surface_document_postcard_roundtrip_preserves_tree_and_model() {
    let mut reg = SurfaceRegistry::new();
    reg.apply_op(create_op()).unwrap();
    reg.apply_op(A2uiSurfaceOp::UpdateDataModel {
        surface_id: "main".into(),
        path: "/form/name".into(),
        value: Some(A2uiValue::String("qaqh".into())),
    })
    .unwrap();
    let doc = reg.get("main").unwrap().clone();
    let bytes = postcard::to_allocvec(&doc).expect("encode");
    let decoded: SurfaceDocument = postcard::from_bytes(&bytes).expect("decode");
    assert_eq!(decoded, doc);
    assert_eq!(decoded.revision, doc.revision);
    decoded.validate_tree().unwrap();
}

#[test]
fn json_pointer_rfc6901_escapes_and_fail_closed() {
    let mut root = A2uiValue::Object(BTreeMap::new());
    let ptr = JsonPointer::parse("/a~0b/c~1d").unwrap();
    assert_eq!(ptr.tokens(), &["a~b", "c/d"]);
    ptr.set(&mut root, A2uiValue::Int(42)).unwrap();
    assert_eq!(ptr.get(&root).unwrap(), Some(&A2uiValue::Int(42)));
    assert!(matches!(JsonPointer::parse("no_slash"), Err(A2uiError::InvalidPointer(_))));
    assert!(matches!(JsonPointer::parse("/bad~2"), Err(A2uiError::InvalidPointer(_))));
    assert!(matches!(JsonPointer::root().remove(&mut root), Err(A2uiError::CannotRemoveRoot)));
}

#[test]
fn cycle_and_budget_guards_fail_closed() {
    let cyclic = A2uiSurfaceOp::CreateSurface {
        surface_id: "c".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "a".into(),
        components: vec![
            A2uiComponent {
                id: "a".into(),
                kind: A2uiComponentKind::Card {
                    title: None,
                    subtitle: None,
                    child: "b".into(),
                },
            },
            A2uiComponent {
                id: "b".into(),
                kind: A2uiComponentKind::Card {
                    title: None,
                    subtitle: None,
                    child: "a".into(),
                },
            },
        ],
        data_model: A2uiValue::object(),
        functions: Vec::new(),
    };
    let mut reg = SurfaceRegistry::new();
    assert!(matches!(reg.apply_op(cyclic), Err(A2uiError::CycleDetected { .. })));

    let oversized_text = text_component("t", &"x".repeat(MAX_TEXT_BYTES + 1));
    let doc = SurfaceDocument::from_create(
        "s".into(),
        DEFAULT_CATALOG_ID.into(),
        "t".into(),
        vec![oversized_text],
        A2uiValue::object(),
        Vec::new(),
    );
    assert!(matches!(doc, Err(A2uiError::TextBudgetExceeded { .. })));

    let components: Vec<_> = (0..=MAX_COMPONENTS_PER_SURFACE)
        .map(|i| text_component(&format!("t{i}"), "x"))
        .collect();
    let too_many = SurfaceDocument::from_create(
        "s".into(),
        DEFAULT_CATALOG_ID.into(),
        "t0".into(),
        components,
        A2uiValue::object(),
        Vec::new(),
    );
    assert!(matches!(too_many, Err(A2uiError::ComponentLimitExceeded { .. })));

    let mut deep_components = Vec::new();
    for i in 0..=MAX_TREE_DEPTH {
        deep_components.push(A2uiComponent {
            id: format!("n{i}"),
            kind: if i == MAX_TREE_DEPTH {
                A2uiComponentKind::Text {
                    text: BoundString::literal("leaf"),
                    variant: crate::a2ui::A2uiTextVariant::Plain,
                }
            } else {
                A2uiComponentKind::Card {
                    title: None,
                    subtitle: None,
                    child: format!("n{}", i + 1),
                }
            },
        });
    }
    let too_deep = SurfaceDocument::from_create(
        "s".into(),
        DEFAULT_CATALOG_ID.into(),
        "n0".into(),
        deep_components,
        A2uiValue::object(),
        Vec::new(),
    );
    assert!(matches!(too_deep, Err(A2uiError::DepthExceeded { .. })));

    let mut big_map = BTreeMap::new();
    for i in 0..9000 {
        big_map.insert(format!("k{i}"), A2uiValue::String("x".repeat(24)));
    }
    let huge_model = A2uiValue::Object(big_map);
    assert!(crate::a2ui::estimate_value_bytes(&huge_model) > crate::a2ui::MAX_DATA_MODEL_BYTES);
    let too_big = SurfaceDocument::from_create(
        "s".into(),
        DEFAULT_CATALOG_ID.into(),
        "t".into(),
        vec![text_component("t", "ok")],
        huge_model,
        Vec::new(),
    );
    assert!(matches!(too_big, Err(A2uiError::DataModelBudgetExceeded { .. })));
}

#[test]
fn stream_patch_allows_forward_refs_but_still_rejects_cycles_and_final_missing_child() {
    let mut reg = SurfaceRegistry::new();
    // 1. 先来父节点，子节点尚未到达：StreamPatch 允许，严禁提前报 MissingComponent。
    reg.apply_op(A2uiSurfaceOp::StreamPatch {
        surface_id: "live".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![A2uiComponent {
            id: "root".into(),
            kind: A2uiComponentKind::Column {
                children: vec!["c1".into(), "c2".into()],
                gap: Some(8),
                align: None,
            },
        }],
        data_model: None,
        functions: Vec::new(),
    })
    .expect("streaming forward ref must be allowed");

    // 终态严格校验仍必须 Fail-Closed 拒绝缺失子节点。
    assert!(matches!(
        reg.get("live").unwrap().validate_tree(),
        Err(A2uiError::MissingComponent { .. })
    ));

    // 2. 流式期环路仍必须立即拒绝。
    let cycle_err = reg.apply_op(A2uiSurfaceOp::StreamPatch {
        surface_id: "live".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![A2uiComponent {
            id: "c1".into(),
            kind: A2uiComponentKind::Card {
                title: None,
                subtitle: None,
                child: "root".into(),
            },
        }],
        data_model: None,
        functions: Vec::new(),
    });
    assert!(matches!(cycle_err, Err(A2uiError::CycleDetected { .. })));

    // 3. 补齐全部合法子节点与 dataModel 增量后，终态校验通过。
    let mut patch_model = BTreeMap::new();
    patch_model.insert("status".into(), A2uiValue::String("ok".into()));
    reg.apply_op(A2uiSurfaceOp::StreamPatch {
        surface_id: "live".into(),
        catalog_id: DEFAULT_CATALOG_ID.into(),
        root_id: "root".into(),
        components: vec![
            text_component("c1", "one"),
            text_component("c2", "two"),
        ],
        data_model: Some(A2uiValue::Object(patch_model)),
        functions: Vec::new(),
    })
    .expect("complete stream patch must succeed");
    let doc = reg.get("live").unwrap();
    doc.validate_tree().expect("complete tree must validate strictly");
    assert_eq!(
        doc.data_model.as_object().unwrap().get("status"),
        Some(&A2uiValue::String("ok".into()))
    );
}
