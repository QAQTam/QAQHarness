//! A2UI v1.0 `value` 模块（`ADR-0070`）。

use crate::a2ui::error::A2uiError;
use crate::a2ui::model::A2uiNumber;
use crate::a2ui::MAX_TEXT_BYTES;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
/// A2uiValue 枚举。
pub enum A2uiValue {
    #[default]
    /// Null 项。
    Null,
    /// Bool 项。
    Bool(bool),
    /// Int 项。
    Int(i64),
    /// Float 项。
    Float(A2uiNumber),
    /// String 项。
    String(String),
    /// Array 项。
    Array(Vec<A2uiValue>),
    /// Object 项。
    Object(BTreeMap<String, A2uiValue>),
}

impl A2uiValue {
    /// 函数 object。
    pub fn object() -> Self {
        Self::Object(BTreeMap::new())
    }

    /// 函数 type_name。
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

    /// 函数 as_str。
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// 函数 as_bool。
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// 函数 as_i64。
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// 函数 as_f64。
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(v) => Some(v.get()),
            Self::Int(i) => Some(*i as f64),
            _ => None,
        }
    }

    /// 函数 as_array。
    pub fn as_array(&self) -> Option<&[A2uiValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    /// 函数 as_object。
    pub fn as_object(&self) -> Option<&BTreeMap<String, A2uiValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    /// 函数 to_display_string。
    pub fn to_display_string(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => {
                let f = f.get();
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

    /// 函数 validate_text_budgets。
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
        Self::Float(A2uiNumber::new(value))
    }
}

/// 函数 estimate_value_bytes。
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
