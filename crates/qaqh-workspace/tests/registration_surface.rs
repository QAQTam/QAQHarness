//! 装配面守卫（v4.9 P4-4 v2 重写）：全部 20 个正式词汇工具经 v2 注册表
//! 落进 manager 投影——名字、descriptor 同源、schema 类型生成。
//!
//! v1 `register()` 粘合层已处决；装配唯一入口是
//! `build_session_tool_surface`（file 10 + process 2 + workspace 8）。

use qaqh_workspace::registration::build_session_tool_surface;
use qaqh_workspace::todo::MemoryTodoHost;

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
        // file 10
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
        // process 2
        "exec_command",
        "write_stdin",
        // workspace 8
        "web_fetch",
        "search",
        "ask",
        "todo_write",
        "todo_update",
        "skill_list",
        "visualize",
        "tool_search",
    ] {
        let registered = manager
            .builtin(name)
            .unwrap_or_else(|| panic!("{name} must be on the v2 projection surface"));
        assert_eq!(registered.descriptor.name.as_str(), name, "{name} name");
        // descriptor 与擦除层单源：schema 由 Args 类型生成（input_schema）。
        assert!(
            registered.descriptor.input_schema.get("properties").is_some(),
            "{name} input schema must be type-generated: {}",
            registered.descriptor.input_schema
        );
    }
    // lookup 与 builtin 同层（description 供模型面；v2 spec 文案）。
    assert!(
        manager
            .lookup("apply_patch")
            .expect("lookup")
            .description
            .contains("Atomic pre-check")
    );
    // 注册表 tool_defs 与 manager 投影同名单（单一事实源守卫）。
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
