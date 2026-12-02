
use qaqh_tools::workspace::registration::build_session_tool_surface;
use qaqh_tools::workspace::todo::MemoryTodoHost;

#[test]
fn full_surface_lands_on_the_manager_projection() {
    let surface = build_session_tool_surface(
        std::sync::Arc::new(MemoryTodoHost::default()),
        Vec::new(),
    );
    let manager = surface
        .manager
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for name in [

        "edit",
        "write",
        "delete",
        "read",
        "glob",
        "grep",
        "apply_patch",
        "copy_range",
        "confirm_apply",
        "read_image",

        "exec_command",
        "write_stdin",

        "web_fetch",
        "search",
        "ask",
        "todo_write",
        "todo_update",
        "skill_list",
        "visualize",
        "tool_search",
        "tool_call",
    ] {
        let registered = manager
            .builtin(name)
            .unwrap_or_else(|| panic!("{name} must be on the v2 projection surface"));
        assert_eq!(registered.descriptor.name.as_str(), name, "{name} name");

        assert!(
            registered.descriptor.input_schema.get("properties").is_some(),
            "{name} input schema must be type-generated: {}",
            registered.descriptor.input_schema
        );
    }

    assert!(
        manager
            .lookup("apply_patch")
            .expect("lookup")
            .description
            .contains("Atomic pre-check")
    );

    let mut registry_names: Vec<String> = surface
        .registry
        .tool_defs()
        .into_iter()
        .map(|def| def.function.name)
        .collect();
    registry_names.sort();
    let mut projected: Vec<String> = manager
        .all_defs()
        .into_iter()
        .map(|def| def.function.name)
        .collect();
    projected.sort();
    assert_eq!(registry_names, projected, "registry ↔ manager projection");
}
