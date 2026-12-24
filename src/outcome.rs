//! Reading an OperationOutcome: what a FHIR server says went wrong.

use serde_json::Value;

/// One OperationOutcome issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: String,
    pub code: String,
    pub text: String,
}

impl Issue {
    /// An error or fatal issue fails the export; a warning or information
    /// does not. A missing severity counts as an error.
    pub fn is_error(&self) -> bool {
        matches!(self.severity.as_str(), "error" | "fatal" | "")
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.severity, self.code, self.text)
    }
}

/// The issues of an OperationOutcome; none for anything else. The text is
/// `diagnostics`, else `details.text`.
pub fn issues(outcome: &Value) -> Vec<Issue> {
    if outcome.get("resourceType").and_then(Value::as_str) != Some("OperationOutcome") {
        return Vec::new();
    }
    let field = |i: &Value, ptr: &str| {
        i.pointer(ptr)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    outcome
        .get("issue")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|i| {
            let mut text = field(i, "/diagnostics");
            if text.is_empty() {
                text = field(i, "/details/text");
            }
            Issue {
                severity: field(i, "/severity"),
                code: field(i, "/code"),
                text,
            }
        })
        .collect()
}

pub fn join_issues(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(Issue::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// An error body's OperationOutcome as text, when it is one.
pub fn outcome_text(body: &[u8]) -> Option<String> {
    let found = issues(&serde_json::from_slice(body).ok()?);
    (!found.is_empty()).then(|| join_issues(&found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn issues_are_read_from_diagnostics_or_details() {
        let o = json!({"resourceType": "OperationOutcome", "issue": [
            {"severity": "error", "code": "processing", "diagnostics": "no such type"},
            {"severity": "warning", "code": "informational", "details": {"text": "slow"}},
        ]});
        let found = issues(&o);
        assert_eq!(found.len(), 2);
        assert!(found[0].is_error());
        assert!(!found[1].is_error());
        assert_eq!(
            join_issues(&found),
            "error processing: no such type; warning informational: slow"
        );
        assert!(issues(&json!({"resourceType": "Bundle"})).is_empty());
    }
}
