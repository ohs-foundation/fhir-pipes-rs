//! FH12: a FHIRPath expression that cannot be run: it does not parse, or
//! uses a function or a constant that there is not.

use fhir_pipes_sof::{PathChecker, PathProblem, ViewDefinition};

use crate::finding::{Finding, Severity};
use crate::selectors::suggest_similar;
use crate::walk::selects;

/// Check that every FHIRPath expression of `view` can be run.
pub fn lint_paths(view: &ViewDefinition) -> Vec<Finding> {
    let checker = match PathChecker::new_blocking(view) {
        Ok(checker) => checker,
        // A constant that has no value, or one of a type it cannot have.
        Err(e) => return vec![error(e.to_string()).pointing("/constant")],
    };
    let mut out = Vec::new();
    let mut check = |path: &str, location: &str, pointer: String| {
        if let Err(problem) = checker.check(path) {
            out.push(finding(problem, path, &checker, location, pointer));
        }
    };
    for (pointer, select) in selects(view) {
        if let Some(path) = &select.for_each {
            check(path, path, format!("{pointer}/forEach"));
        }
        if let Some(path) = &select.for_each_or_null {
            check(path, path, format!("{pointer}/forEachOrNull"));
        }
        for (i, column) in select.column.iter().flatten().enumerate() {
            let pointer = format!("{pointer}/column/{i}/path");
            check(&column.path, &column.name, pointer);
        }
    }
    for (i, w) in view.where_.iter().enumerate() {
        check(&w.path, &w.path, format!("/where/{i}/path"));
    }
    for (pointer, select) in selects(view) {
        for (i, path) in select.repeat.iter().enumerate() {
            if let Err(problem) = checker.check_repeat(path) {
                let pointer = format!("{pointer}/repeat/{i}");
                out.push(finding(problem, path, &checker, path, pointer));
            }
        }
    }
    out
}

fn finding(
    problem: PathProblem,
    path: &str,
    checker: &PathChecker,
    location: &str,
    pointer: String,
) -> Finding {
    let mut replacement = None;
    let (message, span) = match problem {
        PathProblem::Syntax { message, span } => (message, span),
        PathProblem::UnknownFunction(name) => {
            let mut message = format!("there is no function `{name}()`");
            if let Some(s) = suggest_similar(&name, checker.functions()) {
                message.push_str(&format!("; did you mean `{s}()`?"));
                replacement = Some(s.to_string());
            }
            let start = path.find(&format!("{name}("));
            (message, start.map(|at| at..at + name.len()))
        }
        PathProblem::Refused(why) => (why, None),
    };
    let mut finding = error(message).at(location).pointing(pointer);
    finding.span = span;
    finding.replacement = replacement;
    finding
}

fn error(message: String) -> Finding {
    Finding {
        // octofhir's rule pages have none for it.
        help_url: None,
        ..Finding::fhir("FH12", Severity::Error, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_path_that_cannot_run_is_found_where_it_is() {
        let view = ViewDefinition::from_json(&json!({
            "resource": "Patient",
            "constant": [{ "name": "use", "valueCode": "official" }],
            "select": [
                { "column": [{ "name": "id", "path": "getResourceKey()" }] },
                {
                    "forEach": "name.where(use = %usual)",
                    "column": [{ "name": "family", "path": "family.frist()" }],
                    "unionAll": [{ "column": [{ "name": "given", "path": "given[0" }] }]
                },
                { "repeat": ["$this"], "column": [{ "name": "x", "path": "id" }] }
            ],
            "where": [{ "path": "active = " }]
        }))
        .unwrap();
        let found = lint_paths(&view);
        let at: Vec<_> = found
            .iter()
            .map(|f| f.pointer.as_deref().unwrap())
            .collect();
        assert_eq!(
            at,
            [
                "/select/1/forEach",
                "/select/1/column/0/path",
                "/select/1/unionAll/0/column/0/path",
                "/where/0/path",
                "/select/2/repeat/0",
            ]
        );
        assert!(found.iter().all(|f| f.code == "FH12"));
        assert!(found[0].message.contains("usual"), "{}", found[0].message);
        assert_eq!(
            found[1].message,
            "there is no function `frist()`; did you mean `first()`?"
        );
        assert_eq!(found[1].span, Some(7..12));
        assert_eq!(found[1].location.as_deref(), Some("family"));
        assert_eq!(found[2].message, "this [ is not closed");
    }

    #[test]
    fn a_constant_without_a_value_is_found() {
        let view = ViewDefinition::from_json(&json!({
            "resource": "Patient",
            "constant": [{ "name": "use" }],
            "select": [{ "column": [{ "name": "id", "path": "id" }] }]
        }))
        .unwrap();
        let found = lint_paths(&view);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].pointer.as_deref(), Some("/constant"));
    }
}
