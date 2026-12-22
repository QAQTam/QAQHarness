
use schemars::JsonSchema;
use schemars::generate::{SchemaGenerator, SchemaSettings};
use serde_json::Value;

fn generator() -> SchemaGenerator {
    let mut settings = SchemaSettings::draft2020_12();
    settings.meta_schema = None;
    settings.inline_subschemas = true;
    SchemaGenerator::new(settings)
}

pub fn schema_of<T: JsonSchema>() -> Value {
    let schema = serde_json::to_value(generator().into_root_schema_for::<T>())
        .expect("JsonSchema 生成结果必可序列化为 JSON");
    strip_wire_noise(strip_provider_unsafe_format(collapse_null_types(schema)))
}

#[must_use]
pub fn strip_wire_noise(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let is_unbounded_int = map.get("type").and_then(Value::as_str) == Some("integer")
                && !map.contains_key("maximum");
            Value::Object(
                map.into_iter()
                    .filter(|(key, val)| match key.as_str() {
                        "title" => false,
                        "default" if val.is_null() => false,
                        "minimum" if is_unbounded_int && val.as_u64() == Some(0) => false,
                        _ => true,
                    })
                    .map(|(key, inner)| {
                        if key == "properties" {
                            let props = match inner {
                                Value::Object(prop_map) => Value::Object(
                                    prop_map
                                        .into_iter()
                                        .map(|(prop_name, prop_schema)| {
                                            (prop_name, strip_wire_noise(prop_schema))
                                        })
                                        .collect(),
                                ),
                                other => strip_wire_noise(other),
                            };
                            (key, props)
                        } else {
                            (key, strip_wire_noise(inner))
                        }
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(strip_wire_noise).collect()),
        scalar => scalar,
    }
}

#[must_use]
pub fn strip_provider_unsafe_format(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(key, _)| key != "format")
                .map(|(key, inner)| (key, strip_provider_unsafe_format(inner)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(strip_provider_unsafe_format)
                .collect(),
        ),
        scalar => scalar,
    }
}

#[must_use]
pub fn collapse_null_types(value: Value) -> Value {
    match value {
        Value::Object(mut map) => {

            let collapsed_null_type = if let Some(ty) = map.get_mut("type") {
                let had_null = ty
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|item| item.as_str() == Some("null")));
                let collapsed = collapse_type_array(std::mem::replace(ty, Value::Null));
                let now_non_null = collapsed.as_str().is_some_and(|s| s != "null")
                    || collapsed
                        .as_array()
                        .is_some_and(|arr| arr.iter().all(|v| v.as_str() != Some("null")));
                *ty = collapsed;
                had_null && now_non_null
            } else {
                false
            };
            Value::Object(
                map.into_iter()
                    .map(|(key, inner)| {
                        if key == "type" {
                            (key, collapse_null_types(inner))
                        } else if key == "enum" && collapsed_null_type {
                            let filtered = match inner {
                                Value::Array(items) => {
                                    Value::Array(items.into_iter().filter(|v| !v.is_null()).collect())
                                }
                                other => collapse_null_types(other),
                            };
                            (key, filtered)
                        } else {
                            (key, collapse_null_types(inner))
                        }
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(collapse_null_types).collect()),
        scalar => scalar,
    }
}

fn collapse_type_array(value: Value) -> Value {
    const TYPES: [&str; 7] = [
        "string", "number", "integer", "object", "array", "boolean", "null",
    ];
    let Value::Array(types) = value else {
        return value;
    };
    let names: Vec<String> = types
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if names.len() != types.len() || !names.iter().all(|n| TYPES.contains(&n.as_str())) {
        return Value::Array(types);
    }
    let kept: Vec<String> = names.into_iter().filter(|n| n != "null").collect();
    match kept.len() {
        0 => Value::String("null".to_owned()),
        1 => Value::String(kept[0].clone()),
        _ => Value::Array(kept.into_iter().map(Value::String).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    /// 读取文件。
    #[allow(dead_code)]
    struct SampleArgs {
        /// 文件路径。
        path: String,
        /// 起始行（1-based）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<u64>,
    }

    #[test]
    fn generated_schema_is_compact_and_object_shaped() {
        let schema = schema_of::<SampleArgs>();
        assert_eq!(schema["type"], "object");
        assert!(schema.get("$schema").is_none(), "不发 $schema");
        assert!(schema.get("$defs").is_none(), "子模式内联");
        assert!(schema.get("title").is_none(), "不发根 title");
        assert_eq!(schema["additionalProperties"], false);

        assert_eq!(schema["properties"]["path"]["description"], "文件路径。");
        assert!(schema["properties"]["path"].get("title").is_none());
        assert!(schema["properties"]["start_line"].get("title").is_none());
        assert!(schema["properties"]["start_line"].get("default").is_none());
    }

    #[test]
    fn generated_schema_has_no_composition_keys() {

        let schema = schema_of::<SampleArgs>().to_string();
        assert!(!schema.contains("oneOf"));
        assert!(!schema.contains("anyOf"));
        assert!(!schema.contains("allOf"));
    }

    #[test]
    fn optional_fields_never_emit_union_type_arrays() {

        let schema = schema_of::<SampleArgs>();
        assert_eq!(
            schema["properties"]["start_line"]["type"], "integer",
            "可选字段的 type 不得是数组：{schema}"
        );
        assert_eq!(schema["properties"]["path"]["type"], "string");

        assert_eq!(schema["required"], serde_json::json!(["path"]));

        let start_line = &schema["properties"]["start_line"];
        assert!(start_line.get("format").is_none(), "{start_line}");
        assert!(start_line.get("minimum").is_none(), "unsigned minimum:0 应被剥离：{start_line}");
        assert!(start_line.get("default").is_none(), "default:null 应被剥离：{start_line}");
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[allow(dead_code)]
    struct RangedArgs {
        #[schemars(range(min = 1, max = 99))]
        id: u8,
        #[serde(default)]
        note: Option<String>,
        #[serde(default)]
        flag: bool,
    }

    #[test]
    fn wire_noise_strips_null_default_and_unsigned_zero_but_keeps_explicit_bounds_and_non_null_defaults() {
        let schema = schema_of::<RangedArgs>();
        assert!(schema.get("title").is_none(), "{schema}");
        assert_eq!(schema["properties"]["id"]["minimum"], serde_json::json!(1));
        assert_eq!(schema["properties"]["id"]["maximum"], serde_json::json!(99));
        assert!(schema["properties"]["note"].get("default").is_none(), "{schema}");
        assert_eq!(schema["properties"]["flag"]["default"], serde_json::json!(false));
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(rename_all = "lowercase")]
    #[allow(dead_code)]
    enum SampleEnum {
        Alpha,
        Beta,
    }

    #[derive(Debug, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct OptionalEnumArgs {
        mode: Option<SampleEnum>,
        #[serde(rename = "type")]
        kind: Option<SampleEnum>,
    }

    #[test]
    fn optional_enum_collapses_null_from_type_and_enum() {
        let schema = schema_of::<OptionalEnumArgs>();
        for field in ["mode", "type"] {
            let prop = &schema["properties"][field];
            assert_eq!(prop["type"], "string", "{schema}");
            assert_eq!(prop["enum"], serde_json::json!(["alpha", "beta"]), "{schema}");
        }
        let serialized = schema.to_string();
        assert!(!serialized.contains("oneOf"), "{serialized}");
        assert!(!serialized.contains("anyOf"), "{serialized}");
    }

    #[test]
    fn collapse_is_structural_not_textual() {

        let collapsed = collapse_null_types(serde_json::json!({
            "properties": {
                "kind": { "type": ["array", "null"], "items": { "type": ["string", "null"] } },
                "type": { "type": "string" },
                "enum": { "enum": ["a", null] }
            },
            "$defs": { "Deep": { "type": ["object", "null"] } },
            "required": ["kind"]
        }));
        assert_eq!(
            collapsed,
            serde_json::json!({
                "properties": {
                    "kind": { "type": "array", "items": { "type": "string" } },
                    "type": { "type": "string" },
                    "enum": { "enum": ["a", null] }
                },
                "$defs": { "Deep": { "type": "object" } },
                "required": ["kind"]
            })
        );

        assert_eq!(
            collapse_null_types(serde_json::json!({ "type": ["string", "integer"] })),
            serde_json::json!({ "type": ["string", "integer"] })
        );

        assert_eq!(
            collapse_null_types(serde_json::json!({ "type": ["null"] })),
            serde_json::json!({ "type": "null" })
        );
    }
}
