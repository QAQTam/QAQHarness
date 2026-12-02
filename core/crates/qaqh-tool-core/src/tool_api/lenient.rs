
use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;

pub fn opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    parse_integer_like(&value)
        .and_then(|parsed| parsed.as_u64())
        .map(Some)
        .ok_or_else(|| {
            D::Error::custom(format!(
                "invalid type: {}, expected u64（数字或数字的字符串拼写，如 3 / \\\"3\\\"；\
                 小数、负数、非数字文本一律拒绝）",
                describe(&value)
            ))
        })
}

pub fn opt_one_or_many_strings<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Null => Ok(None),
        Value::String(single) => Ok(Some(vec![single])),
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::String(text) => Ok(text),
                other => Err(D::Error::custom(format!(
                    "invalid type: {} in array, expected string",
                    describe(&other)
                ))),
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        other => Err(D::Error::custom(format!(
            "invalid type: {}, expected string or array<string>",
            describe(&other)
        ))),
    }
}

fn describe(value: &Value) -> String {
    match value {
        Value::String(raw) => format!("string {raw:?}"),
        Value::Number(n) => format!("number {n}"),
        Value::Bool(b) => format!("boolean {b}"),
        Value::Null => "null".to_owned(),
        Value::Array(_) => "array".to_owned(),
        Value::Object(_) => "object".to_owned(),
    }
}

pub(crate) fn parse_integer_like(value: &Value) -> Option<Value> {
    match value {
        Value::String(raw) => parse_integer(raw),
        Value::Number(number) => number.as_u64().map(Value::from).or_else(|| {
            number
                .as_f64()
                .filter(|v| *v >= 0.0 && v.fract() == 0.0)
                .map(|v| Value::from(v as u64))
        }),
        _ => None,
    }
}

fn parse_integer(raw: &str) -> Option<Value> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(v) = text.parse::<u64>() {
        return Some(Value::from(v));
    }
    if let Ok(v) = text.parse::<i64>() {
        return Some(Value::from(v));
    }

    let v = text.parse::<f64>().ok()?;
    if v.fract() == 0.0 && v.abs() <= (u64::MAX as f64) {
        Some(Value::from(v as u64))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Args {
        #[serde(default, deserialize_with = "opt_u64")]
        end_line: Option<u64>,
    }

    fn parse(raw: Value) -> Result<Args, serde_json::Error> {
        serde_json::from_value(raw)
    }

    #[test]
    fn numbers_and_stringified_numbers_are_both_accepted() {
        assert_eq!(
            parse(json!({"end_line": "220"})).unwrap(),
            parse(json!({"end_line": 220})).unwrap(),
            "字符串拼写与数字必须解析成同一个值"
        );
        assert_eq!(
            parse(json!({"end_line": " 40 "})).unwrap().end_line,
            Some(40)
        );
        assert_eq!(parse(json!({"end_line": "3.0"})).unwrap().end_line, Some(3));
        assert_eq!(parse(json!({"end_line": null})).unwrap().end_line, None);
        assert_eq!(parse(json!({})).unwrap().end_line, None);
    }

    #[test]
    fn lossy_or_bogus_input_is_rejected_not_guessed() {
        for raw in [
            json!({"end_line": "abc"}),
            json!({"end_line": "3.5"}),
            json!({"end_line": ""}),
            json!({"end_line": "-1"}),
            json!({"end_line": true}),
            json!({"end_line": [1]}),
            json!({"end_line": {"a": 1}}),
        ] {
            let error = parse(raw.clone()).expect_err("不得静默猜测");
            let text = error.to_string();
            assert!(text.contains("expected u64"), "{raw} → {text}");
        }
    }

    #[test]
    fn error_text_names_the_received_shape() {
        let error = parse(json!({"end_line": "220x"})).expect_err("非数字文本");
        assert!(error.to_string().contains("string \"220x\""), "{}", error);
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct ManyArgs {
        #[serde(default, deserialize_with = "opt_one_or_many_strings")]
        paths: Option<Vec<String>>,
    }

    #[test]
    fn one_or_many_widens_a_bare_string_losslessly() {
        let single = serde_json::from_value::<ManyArgs>(json!({"paths": "src"})).unwrap();
        assert_eq!(single.paths, Some(vec!["src".to_owned()]));
        let many = serde_json::from_value::<ManyArgs>(json!({"paths": ["src", "tests"]})).unwrap();
        assert_eq!(many.paths, Some(vec!["src".to_owned(), "tests".to_owned()]));
        let empty = serde_json::from_value::<ManyArgs>(json!({})).unwrap();
        assert_eq!(empty.paths, None);
    }

    #[test]
    fn one_or_many_does_not_split_on_separators() {
        let parsed = serde_json::from_value::<ManyArgs>(json!({"paths": "src,tests"})).unwrap();
        assert_eq!(
            parsed.paths,
            Some(vec!["src,tests".to_owned()]),
            "逗号分隔是猜测，不得展平"
        );
        let bogus =
            serde_json::from_value::<ManyArgs>(json!({"paths": [1]})).expect_err("非字符串项");
        assert!(bogus.to_string().contains("expected string"), "{bogus}");
    }
}
