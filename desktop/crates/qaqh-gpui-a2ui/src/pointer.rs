use std::collections::BTreeMap;

use crate::{A2uiError, A2uiValue, MAX_DATA_MODEL_BYTES, estimate_value_bytes};

/// Validated RFC-6901 JSON Pointer (`""` for root, `"/a/b/0"` for nested tokens).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JsonPointer {
    tokens: Vec<String>,
}

impl JsonPointer {
    pub fn root() -> Self {
        Self { tokens: Vec::new() }
    }

    pub fn is_root(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn tokens(&self) -> &[String] {
        &self.tokens
    }

    /// Parse and strictly validate an RFC-6901 JSON Pointer.
    pub fn parse(raw: &str) -> Result<Self, A2uiError> {
        if raw.is_empty() {
            return Ok(Self::root());
        }
        let Some(rest) = raw.strip_prefix('/') else {
            return Err(A2uiError::InvalidPointer(raw.to_owned()));
        };
        let mut tokens = Vec::new();
        for segment in rest.split('/') {
            tokens.push(unescape_token(segment, raw)?);
        }
        Ok(Self { tokens })
    }

    pub fn child(&self, segment: &str) -> Self {
        let mut tokens = self.tokens.clone();
        tokens.push(segment.to_owned());
        Self { tokens }
    }

    pub fn to_pointer_string(&self) -> String {
        if self.tokens.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for token in &self.tokens {
            out.push('/');
            out.push_str(&escape_token(token));
        }
        out
    }

    /// Read a value from `root` by RFC-6901 pointer.
    pub fn get<'a>(&self, root: &'a A2uiValue) -> Result<Option<&'a A2uiValue>, A2uiError> {
        let mut current = root;
        for token in &self.tokens {
            match current {
                A2uiValue::Object(map) => {
                    let Some(next) = map.get(token) else {
                        return Ok(None);
                    };
                    current = next;
                }
                A2uiValue::Array(items) => {
                    if token == "-" {
                        return Ok(None);
                    }
                    let idx = parse_array_index(token)?;
                    let Some(next) = items.get(idx) else {
                        return Ok(None);
                    };
                    current = next;
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(current))
    }

    /// Write a value into `root` at this pointer, validating text & DataModel budgets atomically.
    pub fn set(&self, root: &mut A2uiValue, value: A2uiValue) -> Result<(), A2uiError> {
        value.validate_text_budgets("data_model")?;
        let new_bytes = estimate_value_bytes(&value);
        if new_bytes > MAX_DATA_MODEL_BYTES {
            return Err(A2uiError::DataModelBudgetExceeded {
                bytes: new_bytes,
                max: MAX_DATA_MODEL_BYTES,
            });
        }

        if self.tokens.is_empty() {
            *root = value;
            return Ok(());
        }

        let mut staged = root.clone();
        set_recursive(&mut staged, &self.tokens, value)?;

        let total_bytes = estimate_value_bytes(&staged);
        if total_bytes > MAX_DATA_MODEL_BYTES {
            return Err(A2uiError::DataModelBudgetExceeded {
                bytes: total_bytes,
                max: MAX_DATA_MODEL_BYTES,
            });
        }

        *root = staged;
        Ok(())
    }

    /// Remove a key/element from `root`. Removing root `""` is rejected Fail-Closed.
    pub fn remove(&self, root: &mut A2uiValue) -> Result<Option<A2uiValue>, A2uiError> {
        let Some((last, parent_tokens)) = self.tokens.split_last() else {
            return Err(A2uiError::CannotRemoveRoot);
        };

        let mut current = root;
        for token in parent_tokens {
            match current {
                A2uiValue::Object(map) => {
                    let Some(next) = map.get_mut(token) else {
                        return Ok(None);
                    };
                    current = next;
                }
                A2uiValue::Array(items) => {
                    let idx = parse_array_index(token)?;
                    let Some(next) = items.get_mut(idx) else {
                        return Ok(None);
                    };
                    current = next;
                }
                other => {
                    return Err(A2uiError::TypeMismatch {
                        expected: "object or array",
                        actual: other.type_name().to_owned(),
                    });
                }
            }
        }

        match current {
            A2uiValue::Object(map) => Ok(map.remove(last)),
            A2uiValue::Array(items) => {
                let idx = parse_array_index(last)?;
                if idx >= items.len() {
                    return Err(A2uiError::ArrayIndexOutOfBounds {
                        index: idx,
                        len: items.len(),
                    });
                }
                Ok(Some(items.remove(idx)))
            }
            other => Err(A2uiError::TypeMismatch {
                expected: "object or array",
                actual: other.type_name().to_owned(),
            }),
        }
    }
}

fn set_recursive(
    node: &mut A2uiValue,
    tokens: &[String],
    value: A2uiValue,
) -> Result<(), A2uiError> {
    let Some((head, tail)) = tokens.split_first() else {
        *node = value;
        return Ok(());
    };

    if matches!(node, A2uiValue::Null) {
        *node = A2uiValue::Object(BTreeMap::new());
    }

    match node {
        A2uiValue::Object(map) => {
            if tail.is_empty() {
                map.insert(head.clone(), value);
                return Ok(());
            }
            let entry = map
                .entry(head.clone())
                .or_insert_with(|| A2uiValue::Object(BTreeMap::new()));
            set_recursive(entry, tail, value)
        }
        A2uiValue::Array(items) => {
            if head == "-" {
                if !tail.is_empty() {
                    let mut child = A2uiValue::Object(BTreeMap::new());
                    set_recursive(&mut child, tail, value)?;
                    items.push(child);
                } else {
                    items.push(value);
                }
                return Ok(());
            }
            let idx = parse_array_index(head)?;
            if idx > items.len() {
                return Err(A2uiError::ArrayIndexOutOfBounds {
                    index: idx,
                    len: items.len(),
                });
            }
            if idx == items.len() {
                if !tail.is_empty() {
                    let mut child = A2uiValue::Object(BTreeMap::new());
                    set_recursive(&mut child, tail, value)?;
                    items.push(child);
                } else {
                    items.push(value);
                }
                return Ok(());
            }
            if tail.is_empty() {
                items[idx] = value;
                Ok(())
            } else {
                set_recursive(&mut items[idx], tail, value)
            }
        }
        other => Err(A2uiError::TypeMismatch {
            expected: "object or array",
            actual: other.type_name().to_owned(),
        }),
    }
}

fn escape_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        match ch {
            '~' => out.push_str("~0"),
            '/' => out.push_str("~1"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_token(segment: &str, raw_pointer: &str) -> Result<String, A2uiError> {
    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars();
    while let Some(ch) = chars.next() {
        if ch != '~' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => return Err(A2uiError::InvalidPointer(raw_pointer.to_owned())),
        }
    }
    Ok(out)
}

fn parse_array_index(segment: &str) -> Result<usize, A2uiError> {
    if segment.is_empty() || (segment.len() > 1 && segment.starts_with('0')) {
        return Err(A2uiError::InvalidArrayIndex {
            segment: segment.to_owned(),
        });
    }
    if !segment.bytes().all(|b| b.is_ascii_digit()) {
        return Err(A2uiError::InvalidArrayIndex {
            segment: segment.to_owned(),
        });
    }
    segment.parse::<usize>().map_err(|_| A2uiError::InvalidArrayIndex {
        segment: segment.to_owned(),
    })
}
