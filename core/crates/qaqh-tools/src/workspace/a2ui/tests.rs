#![allow(clippy::unwrap_used)]

use qaqh_protocol::a2ui::A2uiSurfaceOp;

use super::compile::{compile_surface_op, decode_surface_json};

const VALID_CREATE: &str = r#"{
  "type": "CreateSurface",
  "surfaceId": "main",
  "catalogId": "qaqh.a2ui.v1",
  "rootId": "root",
  "components": [
    {"id": "root", "type": "Column", "children": ["title", "go"]},
    {"id": "title", "type": "Text", "text": {"path": "/title"}, "variant": "heading"},
    {"id": "go", "type": "Button", "label": "Go", "variant": "primary", "action": {"name": "run", "context": {"item": {"path": "/items/0"}}}}
  ],
  "dataModel": {"title": "Hello", "items": ["a"]},
  "functions": [{"name": "run", "description": "Run it", "allowedCallers": "agent"}]
}"#;

#[test]
fn valid_create_compiles_to_protocol_op() {
    let op = decode_surface_json(VALID_CREATE).unwrap_or_else(|e| panic!("{:?}", e));
    match op {
        A2uiSurfaceOp::CreateSurface {
            surface_id,
            root_id,
            components,
            data_model,
            functions,
            ..
        } => {
            assert_eq!(surface_id, "main");
            assert_eq!(root_id, "root");
            assert_eq!(components.len(), 3);
            assert!(matches!(data_model, qaqh_protocol::a2ui::A2uiValue::Object(_)));
            assert_eq!(functions.len(), 1);
        }
        other => panic!("unexpected op: {other:?}"),
    }
}

#[test]
fn forbidden_theme_payload_fails_closed() {
    let err = compile_surface_op(
        &serde_json::from_str(r#"{"type":"DeleteSurface","surfaceId":"s","theme":"dark"}"#).unwrap(),
    )
    .unwrap_err();
    assert!(err.detail.contains("ForbiddenPayload"));
    assert!(err.hint.contains("theme"));
}

#[test]
fn invalid_pointer_fails_closed_with_hint() {
    let err = decode_surface_json(
        r#"{"type":"UpdateDataModel","surfaceId":"s","path":"no_slash","value":1}"#,
    )
    .unwrap_err();
    assert!(err.detail.contains("InvalidDataModelPath"));
}

#[test]
fn unknown_component_and_cycle_fail_closed() {
    let unknown = decode_surface_json(
        r#"{"type":"CreateSurface","surfaceId":"s","catalogId":"c","rootId":"r","components":[{"id":"r","type":"Bogus"}]}"#,
    )
    .unwrap_err();
    assert!(unknown.detail.contains("unknown component type"));

    let cyclic = decode_surface_json(
        r#"{"type":"CreateSurface","surfaceId":"s","catalogId":"c","rootId":"a","components":[{"id":"a","type":"Card","child":"b"},{"id":"b","type":"Card","child":"a"}]}"#,
    )
    .unwrap_err();
    assert!(cyclic.detail.contains("CreateSurface rejected"));
}

#[test]
fn too_many_components_fails_closed() {
    let mut components = vec![r#"{"id":"n0","type":"Text","text":"x"}"#.to_string()];
    for i in 1..=256 {
        components.push(format!(r#"{{"id":"n{i}","type":"Text","text":"x"}}"#));
    }
    let json = format!(
        r#"{{"type":"CreateSurface","surfaceId":"s","catalogId":"c","rootId":"n0","components":[{}]}}"#,
        components.join(",")
    );
    let err = decode_surface_json(&json).unwrap_err();
    assert!(err.detail.contains("component count"));
}

#[test]
fn bundled_qaqh_a2ui_skill_example_compiles_cleanly() {
    // Windows 的 text=auto 检出可能把该资源写成 CRLF；先归一化为 LF 再解析围栏。
    let doc = include_str!("../../../../qaqh-skills/assets/bundled/qaqh-a2ui/SKILL.md")
        .replace("\r\n", "\n");
    let start = doc
        .find("```json\n")
        .expect("qaqh-a2ui SKILL.md must contain a ```json example")
        + "```json\n".len();
    let end = doc[start..]
        .find("\n```")
        .expect("closing fence for json example")
        + start;
    let args: super::tool::A2uiToolArgs =
        serde_json::from_str(&doc[start..end]).expect("example must deserialize as A2uiToolArgs");
    let artifact = super::tool::compile_args_artifact(args).expect("example must compile cleanly");
    assert!(matches!(
        artifact,
        qaqh_tool_core::v2::ToolArtifact::SurfaceAck { surface_id, revision: 1 }
            if surface_id == "build-summary"
    ));
}

#[test]
fn a2ui_is_direct_in_standard_mode_and_discoverable_via_semantic_tool_search() {
    let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
    let manager = crate::workspace::registration::build_tool_manager(host);
    let mut guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.apply_standard_direct();

    assert!(
        guard.filtered_defs().iter().any(|d| d.function.name == "a2ui"),
        "a2ui must be exposed directly in standard mode without tool_call wrapper"
    );

    for query in ["a2ui", "ui", "widget", "render", "visualize", "dashboard", "panel"] {
        let hits = guard.search_tools(query, 5);
        assert!(
            hits.iter().any(|hit| hit.name == "a2ui" && hit.exposure == "direct"),
            "tool_search({query:?}) must discover direct `a2ui` tool, got: {:?}",
            hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>()
        );
    }
}

#[test]
fn update_surface_ack_text_omits_misleading_rev_zero() {
    let args: super::tool::A2uiToolArgs = serde_json::from_str(
        r#"{"op":{"type":"UpdateDataModel","surfaceId":"dash","path":"/status","value":"ok"}}"#,
    )
    .expect("valid UpdateDataModel args");
    let artifact = super::tool::compile_args_artifact(args).expect("compile ok");
    let rendered = qaqh_tool_core::v2::project_model(
        &artifact,
        &qaqh_tool_core::OutputBudget::default(),
        &qaqh_tool_core::v2::FoldPolicy::default(),
    )
    .text;
    assert_eq!(rendered, "[a2ui dash] ok");
    assert!(!rendered.contains("rev=0"));
}

#[test]
fn tool_call_and_a2ui_schemas_declare_object_types() {
    let host = std::sync::Arc::new(crate::workspace::todo::MemoryTodoHost::default());
    let manager = crate::workspace::registration::build_tool_manager(host);
    let guard = manager.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let tool_call = guard.lookup("tool_call").expect("tool_call registered");
    assert_eq!(
        tool_call.input_schema["properties"]["arguments"]["type"],
        serde_json::json!("object"),
        "tool_call.arguments must declare type=object, got: {}",
        tool_call.input_schema
    );

    let a2ui = guard.lookup("a2ui").expect("a2ui registered");
    assert_eq!(
        a2ui.input_schema["properties"]["op"]["type"],
        serde_json::json!("object"),
        "a2ui.op must declare type=object, got: {}",
        a2ui.input_schema
    );
    assert!(
        a2ui.input_schema["properties"]["op"]
            .get("description")
            .is_none(),
        "a2ui.op should not carry redundant protocol prose: {}",
        a2ui.input_schema
    );
    assert!(
        a2ui.description.len() <= 100
            && a2ui.description.contains("qaqh-a2ui")
            && !a2ui.description.contains("CreateSurface")
            && !a2ui.description.contains("catalogId"),
        "a2ui description must stay a single-sentence pointer to qaqh-a2ui: {}",
        a2ui.description
    );
}
