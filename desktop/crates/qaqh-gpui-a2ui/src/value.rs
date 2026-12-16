use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{A2uiError, MAX_TEXT_BYTES};

/// Strongly-typed data model value without `serde_json::Value`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub enum A2uiValue {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<A2uiValue>),
    Object(BTreeMap<String, A2uiValue>),
}

impl A2uiValue {
    pub fn object() -> Self {
        Self::Object(BTreeMap::new())
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(v) => Some(*v),
            Self::Int(i) => Some(*i as f64),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[A2uiValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, A2uiValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn to_display_string(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => {
                if f.fract() == 0.0 {
                    format!("{f:.0}")
                } else {
                    f.to_string()
                }
            }
            Self::String(s) => s.clone(),
            Self::Array(items) => {
                let parts: Vec<String> = items.iter().map(Self::to_display_string).collect();
                parts.join(", ")
            }
            Self::Object(map) => format!("{{{}}}", map.len()),
        }
    }

    pub fn validate_text_budgets(&self, field: &str) -> Result<(), A2uiError> {
        match self {
            Self::String(s) => {
                if s.len() > MAX_TEXT_BYTES {
                    return Err(A2uiError::TextBudgetExceeded {
                        field: field.to_owned(),
                        bytes: s.len(),
                        max: MAX_TEXT_BYTES,
                    });
                }
                Ok(())
            }
            Self::Array(items) => {
                for item in items {
                    item.validate_text_budgets(field)?;
                }
                Ok(())
            }
            Self::Object(map) => {
                for (k, v) in map {
                    if k.len() > MAX_TEXT_BYTES {
                        return Err(A2uiError::TextBudgetExceeded {
                            field: format!("{field}.{k}"),
                            bytes: k.len(),
                            max: MAX_TEXT_BYTES,
                        });
                    }
                    v.validate_text_budgets(field)?;
                }
                Ok(())
            }
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Float(_) => Ok(()),
        }
    }
}

impl From<&str> for A2uiValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for A2uiValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<bool> for A2uiValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for A2uiValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for A2uiValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

/// Deterministic serialized byte estimate for enforcing the 256 KiB DataModel budget.
pub fn estimate_value_bytes(value: &A2uiValue) -> usize {
    match value {
        A2uiValue::Null => 1,
        A2uiValue::Bool(_) => 1,
        A2uiValue::Int(_) | A2uiValue::Float(_) => 8,
        A2uiValue::String(s) => 4usize.saturating_add(s.len()),
        A2uiValue::Array(items) => items.iter().fold(4usize, |acc, item| {
            acc.saturating_add(estimate_value_bytes(item))
        }),
        A2uiValue::Object(map) => map.iter().fold(4usize, |acc, (k, v)| {
            acc.saturating_add(4)
                .saturating_add(k.len())
                .saturating_add(estimate_value_bytes(v))
        }),
    }
}
