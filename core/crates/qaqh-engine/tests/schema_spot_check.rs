#[cfg(test)]
#[allow(clippy::module_inception)]
mod schema_spot_check {
    use qaqh_engine::tool_registration::build_tool_manager;

    fn mem_todo() -> std::sync::Arc<dyn qaqh_tools::workspace::todo::TodoHost> {
        std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default())
    }

    fn defs() -> Vec<qaqh_tool_core::ToolDef> {
        let manager = build_tool_manager(mem_todo());
        let guard = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.all_defs()
    }

    #[test]
    fn all_defs_are_object_shaped_without_composition_keys() {
        let defs = defs();
        assert!(
            defs.len() >= 20,
            "builtin surface unexpectedly small: {}",
            defs.len()
        );
        for def in &defs {
            let name = def.function.name.as_str();
            let schema = &def.function.parameters;
            assert!(
                schema.is_object(),
                "{name}: input_schema must be a JSON object"
            );
            assert_eq!(schema["type"], "object", "{name}: input_schema type");
            let serialized = schema.to_string();
            for key in ["oneOf", "anyOf", "allOf", "$ref", "$defs"] {
                assert!(
                    !serialized.contains(key),
                    "{name}: composition key {key} leaked into generated schema"
                );
            }
            assert!(
                schema.get("$schema").is_none(),
                "{name}: wire-tax $schema must be absent"
            );
        }
    }

    #[test]
    fn no_union_type_array_reaches_the_wire() {
        fn walk(value: &serde_json::Value, path: &str, hits: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, inner) in map {
                        if key == "type" && inner.is_array() {
                            hits.push(format!("{path}.{key}={inner}"));
                        } else {
                            walk(inner, &format!("{path}.{key}"), hits);
                        }
                    }
                }
                serde_json::Value::Array(items) => {
                    for (index, inner) in items.iter().enumerate() {
                        walk(inner, &format!("{path}[{index}]"), hits);
                    }
                }
                _ => {}
            }
        }

        let defs = defs();
        let mut hits = Vec::new();
        for def in &defs {
            walk(&def.function.parameters, &def.function.name, &mut hits);
        }
        assert!(
            hits.is_empty(),
            "union type arrays leaked into wire schema: {hits:?}"
        );
    }

    #[test]
    fn closed_args_generate_additional_properties_false() {
        let defs = defs();
        let by_name = |n: &str| defs.iter().find(|d| d.function.name == n).unwrap();
        for name in ["edit", "skill_list", "todo_write"] {
            assert_eq!(
                by_name(name).function.parameters["additionalProperties"],
                serde_json::json!(false),
                "{name} must reject unknown fields"
            );
        }
    }

    #[test]
    fn schema_descriptions_are_effective() {
        let defs = defs();
        let by_name = |n: &str| defs.iter().find(|d| d.function.name == n).unwrap();
        let params = |n: &str| &by_name(n).function.parameters["properties"];
        let required_of = |n: &str| -> Vec<String> {
            by_name(n).function.parameters["required"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .map(|v| v.as_str().unwrap_or_default().to_owned())
                        .collect()
                })
                .unwrap_or_default()
        };

        let read_desc = by_name("read").function.description.as_str();
        assert!(
            !read_desc.contains("requests"),
            "read description must not mention removed requests field: {read_desc}"
        );
        assert!(
            params("read").get("requests").is_none(),
            "read schema must not expose removed requests field"
        );
        assert!(
            required_of("read").contains(&"path".to_string()),
            "read.path must be required"
        );
        assert!(
            params("read")["path"]["description"]
                .as_str()
                .is_some_and(|d| !d.is_empty()),
            "read.path missing description"
        );
        assert!(
            params("read").get("if_hash").is_none(),
            "zombie if_hash must not remain in read schema"
        );

        assert!(
            !required_of("web_fetch").contains(&"url".to_string()),
            "web_fetch.url is serde(default); required set comes from the type"
        );
        assert!(
            params("web_fetch")["url"]["description"]
                .as_str()
                .is_some_and(|d| !d.is_empty()),
            "web_fetch.url missing description"
        );

        assert_eq!(
            required_of("edit"),
            vec![
                "file_path".to_string(),
                "old_string".to_string(),
                "new_string".to_string()
            ]
        );
        let edit_params = &by_name("edit").function.parameters;
        for legacy in [
            "hunks",
            "kind",
            "context_before",
            "context_after",
            "hint_line",
            "expected_hash",
            "dry_run",
        ] {
            assert!(
                !edit_params.to_string().contains(legacy),
                "edit schema still carries legacy field {legacy}"
            );
        }

        let write_params = &by_name("write").function.parameters;
        let write_props = write_params["properties"]
            .as_object()
            .expect("write properties");
        assert_eq!(write_props.len(), 4, "write schema: {write_params}");
        for canonical in ["path", "content", "append", "description"] {
            assert!(
                write_props.contains_key(canonical),
                "write schema missing canonical field {canonical}: {write_params}"
            );
        }
        assert!(
            write_props.get("expected_hash").is_none() && write_props.get("dry_run").is_none(),
            "write schema must not expose retired expected_hash/dry_run: {write_params}"
        );
        let patch_props = params("apply_patch")
            .as_object()
            .expect("apply_patch properties");
        assert!(
            patch_props.get("dry_run").is_none(),
            "apply_patch schema must not expose retired dry_run: {patch_props:?}"
        );
        assert!(
            defs.iter().all(|d| d.function.name != "confirm_apply"),
            "retired confirm_apply must not be registered"
        );

        let edit_props = edit_params["properties"]
            .as_object()
            .expect("edit properties");
        assert_eq!(edit_props.len(), 5, "edit schema: {edit_params}");
        for canonical in [
            "file_path",
            "old_string",
            "new_string",
            "replace_all",
            "description",
        ] {
            assert!(
                edit_props.contains_key(canonical),
                "edit schema missing canonical field {canonical}: {edit_params}"
            );
        }
        assert_eq!(
            edit_props["description"],
            serde_json::json!({ "type": "string" }),
            "non-exec description field should omit redundant prose: {edit_params}"
        );
        let exec_props = params("exec_command")
            .as_object()
            .expect("exec_command properties");
        assert_eq!(exec_props.len(), 5, "exec_command schema: {exec_props:?}");
        for canonical in ["cmd", "workdir", "timeout_ms", "escalate_reason", "description"] {
            assert!(
                exec_props.contains_key(canonical),
                "exec_command missing canonical field {canonical}: {exec_props:?}"
            );
        }
        assert!(
            exec_props["description"]["description"].is_string(),
            "exec_command description should carry brief English hint: {exec_props:?}"
        );
        let grep_props = params("grep").as_object().expect("grep properties");
        assert_eq!(grep_props.len(), 6, "grep schema: {grep_props:?}");
        for canonical in ["pattern", "path", "glob", "context", "files_only", "description"] {
            assert!(
                grep_props.contains_key(canonical),
                "grep missing canonical field {canonical}: {grep_props:?}"
            );
        }
        assert_eq!(required_of("grep"), vec!["pattern".to_string()]);
        assert_eq!(required_of("glob"), vec!["pattern".to_string()]);
        let glob_props = params("glob").as_object().expect("glob properties");
        assert_eq!(glob_props.len(), 3, "glob schema: {glob_props:?}");
        assert!(
            glob_props.get("max_results").is_none(),
            "glob must not expose retired max_results: {glob_props:?}"
        );

        let write_desc = by_name("write").function.description.as_str();
        assert!(
            write_desc.contains("use edit for targeted changes"),
            "write missing edit guidance: {write_desc}"
        );

        let tw = params("todo_write");
        assert!(
            tw["list"].is_object() && tw["list"]["type"] == "string",
            "todo_write.list (string) missing: {tw}"
        );
        let tu = params("todo_update");
        assert!(
            tu["id"].is_object() && tu["status"].is_object(),
            "todo_update id/status missing: {tu}"
        );
        assert!(
            tu["status"].get("description").is_none(),
            "todo_update.status must rely on enum without repeating prose: {tu}"
        );

        let _ = by_name("skill_list");
        assert!(
            defs.iter()
                .all(|d| !matches!(d.function.name.as_str(), "skills" | "skill_validate")),
            "aggregate skills/validate must stay retired"
        );
    }
}

#[cfg(test)]
mod capability_semantics_cross_check {
    use qaqh_config_schema::policy::ToolCategory;
    use qaqh_tool_core::tool_api::Concurrency;

    use qaqh_engine::tool_registration::build_tool_manager;

    fn mem_todo() -> std::sync::Arc<dyn qaqh_tools::workspace::todo::TodoHost> {
        std::sync::Arc::new(qaqh_tools::workspace::todo::MemoryTodoHost::default())
    }

    fn surface() -> Vec<qaqh_tool_core::tool_api::ToolDescriptor> {
        let manager = build_tool_manager(mem_todo());
        let guard = manager
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .builtins
            .values()
            .map(|tool| tool.descriptor.clone())
            .collect()
    }

    #[test]
    fn parallel_tools_are_pure_reads() {
        for descriptor in surface() {
            if descriptor.capabilities.concurrency == Concurrency::Parallel {
                assert!(
                    matches!(
                        descriptor.category,
                        ToolCategory::Read | ToolCategory::Net
                    ),
                    "{} 声明 Parallel 但 category={:?}（只读才可并行）",
                    descriptor.name,
                    descriptor.category
                );
            }
        }
    }

    #[test]
    fn exclusive_tools_are_execution_sessions() {
        let exclusive: Vec<String> = surface()
            .into_iter()
            .filter(|descriptor| {
                descriptor.capabilities.concurrency == Concurrency::Exclusive
            })
            .map(|descriptor| descriptor.name.as_str().to_owned())
            .collect();
        assert_eq!(
            exclusive,
            vec!["exec_command".to_string(), "write_stdin".to_string()],
            "独占档变更必须显式审查（spec §3.4）"
        );
    }

    #[test]
    fn idempotent_tools_are_pure_reads() {
        for descriptor in surface() {
            if descriptor.capabilities.idempotent {
                assert!(
                    matches!(
                        descriptor.category,
                        ToolCategory::Read | ToolCategory::Net
                    ),
                    "{} 声明幂等但 category={:?}（重放安全仅限纯读取）",
                    descriptor.name,
                    descriptor.category
                );
            }
        }
    }
}
