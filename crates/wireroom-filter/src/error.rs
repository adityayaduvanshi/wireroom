//! Filter validation errors.

use serde::Serialize;
use utoipa::ToSchema;

/// One problem with one filter field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FilterIssue {
    /// Field (query parameter / JSON key).
    pub field: String,
    /// What is wrong.
    pub problem: String,
}

impl FilterIssue {
    /// Creates an issue.
    pub fn new(field: &str, problem: String) -> Self {
        Self {
            field: field.to_owned(),
            problem,
        }
    }
}

/// A filter was rejected; lists every problem found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid filter: {}", .0.iter().map(|i| format!("{}: {}", i.field, i.problem)).collect::<Vec<_>>().join("; "))]
pub struct FilterError(pub Vec<FilterIssue>);
