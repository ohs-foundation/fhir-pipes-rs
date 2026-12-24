//! `views test`: run SQL-on-FHIR test-case files in memory and compare each
//! case's rows with what it expects.

use std::borrow::Cow;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use fhir_pipes_sof::ViewDefinition;
use serde_json::{Value, json};

use super::diagnostic;
use crate::error::{Findings, usage};

/// What a run of `views test` prints, and which view it tests.
pub(super) struct Options<'a> {
    /// The view that every case is run with, in place of its own.
    pub(super) view: Option<&'a Path>,
    pub(super) json: bool,
    pub(super) color: bool,
}

/// Run the test-case file `manifest`, or every `.json` file in the directory
/// `manifest`, and print each case; a failed case is a findings error.
pub(super) fn run(manifest: &Path, options: &Options) -> Result<()> {
    let mut files = Vec::new();
    if manifest.is_dir() {
        let mut entries = crate::fs::sorted_entries(manifest)
            .with_context(|| format!("reading directory {}", manifest.display()))?;
        entries.retain(|p| p.extension().is_some_and(|x| x == "json"));
        files.extend(entries);
    } else {
        files.push(manifest.to_path_buf());
    }
    let view = options.view.map(read_test_view).transpose()?;
    let mut cases = Vec::new();
    for file in &files {
        let ran = run_test_file(file, view.as_ref())?;
        if !options.json {
            ran.iter().for_each(|case| case.print(options.color));
        }
        cases.extend(ran);
    }

    let pass = cases.iter().filter(|case| case.outcome.pass).count();
    if options.json {
        let cases: Vec<Value> = cases.iter().map(Case::to_json).collect();
        println!("{}", serde_json::to_string_pretty(&cases)?);
    } else {
        let summary = format!("{pass}/{} passed", cases.len());
        if pass == cases.len() {
            println!("{}", diagnostic::ok(&summary, options.color));
        } else {
            println!("{summary}");
        }
    }
    if pass < cases.len() {
        return Err(Findings.into());
    }
    Ok(())
}

/// The view file at `path` as JSON, once it is known to be a view.
fn read_test_view(path: &Path) -> Result<Value> {
    let (text, _) = super::read_view(path)?;
    Ok(serde_json::from_str(&text)?)
}

/// A test case that has run.
struct Case {
    /// The name of its file, and its place among the file's tests.
    file: String,
    index: usize,
    title: String,
    outcome: Outcome,
}

impl Case {
    fn print(&self, color: bool) {
        let Case { file, title, .. } = self;
        let marker = diagnostic::marker(self.outcome.pass, color);
        if self.outcome.pass {
            println!("  {marker} [{file}] {title}");
        } else {
            println!("  {marker} [{file}] {title}: {}", self.outcome.detail);
        }
    }

    fn to_json(&self) -> Value {
        let mut case = json!({
            "file": self.file,
            "index": self.index,
            "title": self.title,
            "passed": self.outcome.pass,
        });
        if !self.outcome.pass {
            case["message"] = json!(self.outcome.detail);
        }
        if let Some((columns, rows)) = &self.outcome.rows {
            case["columns"] = json!(columns);
            case["rows"] = json!(rows);
        }
        case
    }
}

/// How a test case ended.
#[derive(Debug, PartialEq)]
struct Outcome {
    pass: bool,
    /// Why it failed; empty for one that passed.
    detail: String,
    /// The columns and rows the view gave, unless it could not run.
    rows: Option<(Vec<String>, Vec<Value>)>,
}

/// Run the cases of one file in memory, with `view` in place of their own when
/// there is one.
fn run_test_file(path: &Path, view: Option<&Value>) -> Result<Vec<Case>> {
    let doc: Value = serde_json::from_str(
        &fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))
            .map_err(usage)?,
    )
    .with_context(|| format!("parsing {}", path.display()))
    .map_err(usage)?;

    let list = |value: &Value, key: &str| value.get(key).and_then(Value::as_array).cloned();
    let resources = list(&doc, "resources").unwrap_or_default();
    let tests = list(&doc, "tests").unwrap_or_default();

    // A case with no view tests the one its file is named after:
    // `views/tests/Names.json` has the tests of `views/Names.json`.
    let mut view = view.map(Cow::Borrowed);
    if view.is_none() && tests.iter().any(|test| test.get("view").is_none()) {
        let beside = path
            .canonicalize()
            .ok()
            .and_then(|path| Some(path.parent()?.parent()?.join(path.file_name()?)));
        if let Some(beside) = beside.filter(|path| path.is_file()) {
            view = Some(Cow::Owned(read_test_view(&beside)?));
        }
    }
    let replace = matches!(view, Some(Cow::Borrowed(_)));

    let file = path.file_name().unwrap_or_default().to_string_lossy();
    let run = |(index, test): (usize, &Value)| {
        let own = test.get("view").filter(|_| !replace);
        let view = own.or(view.as_deref()).unwrap_or(&Value::Null);
        let own = list(test, "resources");
        Case {
            file: file.to_string(),
            index,
            title: test
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("<untitled>")
                .to_string(),
            outcome: run_one_test(test, view, own.as_ref().unwrap_or(&resources)),
        }
    };
    Ok(tests.iter().enumerate().map(run).collect())
}

fn run_one_test(test: &Value, view: &Value, resources: &[Value]) -> Outcome {
    let expect_error = test
        .get("expectError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let failed = |detail: String| Outcome {
        pass: expect_error,
        detail,
        rows: None,
    };

    if view.is_null() {
        return failed("the test has no view, and there is none with its file's name".into());
    }
    let view = match ViewDefinition::from_json(view) {
        Ok(v) => v,
        Err(e) => return failed(format!("parse error: {e}")),
    };
    let result = match fhir_pipes_sof::execute_blocking(&view, resources) {
        Ok(r) => r,
        Err(e) => return failed(format!("execute error: {e}")),
    };
    let columns: Vec<String> = result.columns.iter().map(|c| c.name.clone()).collect();
    let rows = result.to_json_array();

    let list = |key: &str| test.get(key).and_then(Value::as_array);
    let (pass, detail) = if expect_error {
        (false, "expected an error but execution succeeded".into())
    } else if let Some(expect) = list("expect") {
        let detail = format!("rows differ: got {}", json!(rows));
        (multiset_eq(&rows, expect), detail)
    } else if let Some(count) = test.get("expectCount").and_then(Value::as_u64) {
        let got = rows.len() as u64;
        (got == count, format!("want {count} rows, got {got}"))
    } else if let Some(want) = list("expectColumns") {
        let want: Vec<&str> = want.iter().filter_map(Value::as_str).collect();
        let detail = format!("want columns {want:?}, got {columns:?}");
        (columns == want, detail)
    } else {
        (true, String::new())
    };
    Outcome {
        pass,
        detail: if pass { String::new() } else { detail },
        rows: Some((columns, rows)),
    }
}

/// Order-insensitive comparison of two sets of JSON rows.
fn multiset_eq(a: &[Value], b: &[Value]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut a: Vec<String> = a.iter().map(canonical_json).collect();
    let mut b: Vec<String> = b.iter().map(canonical_json).collect();
    a.sort();
    b.sort();
    a == b
}

/// JSON with object keys sorted, for comparing rows as sets.
fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let sorted: std::collections::BTreeMap<&String, &Value> = map.iter().collect();
            let parts: Vec<String> = sorted
                .iter()
                .map(|(k, val)| format!("{k:?}:{}", canonical_json(val)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(arr) => {
            let parts: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources() -> Vec<Value> {
        vec![
            json!({"resourceType": "Patient", "id": "p1", "gender": "female"}),
            json!({"resourceType": "Patient", "id": "p2", "gender": "male"}),
        ]
    }

    fn view() -> Value {
        json!({"resource": "Patient", "select": [{"column": [
            {"name": "id", "path": "id"}, {"name": "gender", "path": "gender"}
        ]}]})
    }

    fn case(expect: Value) -> Value {
        let mut test = json!({"title": "t", "view": view()});
        test.as_object_mut()
            .unwrap()
            .extend(expect.as_object().unwrap().clone());
        test
    }

    fn run_one_test(test: &Value, resources: &[Value]) -> (bool, String) {
        let outcome = super::run_one_test(test, &test["view"], resources);
        (outcome.pass, outcome.detail)
    }

    /// How many of a file's cases pass, and how many it has.
    fn count(path: &Path, view: Option<&Value>) -> (usize, usize) {
        let cases = run_test_file(path, view).unwrap();
        (cases.iter().filter(|c| c.outcome.pass).count(), cases.len())
    }

    const PLAIN: Options = Options {
        view: None,
        json: false,
        color: false,
    };

    #[test]
    fn rows_are_compared_as_a_multiset_whatever_the_order() {
        let ok = case(json!({"expect": [
            {"gender": "male", "id": "p2"},
            {"id": "p1", "gender": "female"}
        ]}));
        assert_eq!(run_one_test(&ok, &resources()), (true, String::new()));
        let wrong = case(json!({"expect": [
            {"id": "p1", "gender": "female"},
            {"id": "p1", "gender": "female"}
        ]}));
        let (pass, detail) = run_one_test(&wrong, &resources());
        assert!(!pass);
        assert!(detail.starts_with("rows differ: got "), "{detail}");
    }

    #[test]
    fn counts_and_columns_are_checked() {
        assert!(run_one_test(&case(json!({"expectCount": 2})), &resources()).0);
        assert_eq!(
            run_one_test(&case(json!({"expectCount": 3})), &resources()),
            (false, "want 3 rows, got 2".into())
        );
        assert!(
            run_one_test(
                &case(json!({"expectColumns": ["id", "gender"]})),
                &resources()
            )
            .0
        );
        // Column order matters.
        assert!(
            !run_one_test(
                &case(json!({"expectColumns": ["gender", "id"]})),
                &resources()
            )
            .0
        );
        // No expectation: running is enough.
        assert!(run_one_test(&case(json!({})), &resources()).0);
    }

    #[test]
    fn an_expected_error_passes_only_when_there_is_one() {
        let bad = json!({"title": "t", "view": {"select": []}, "expectError": true});
        assert!(run_one_test(&bad, &resources()).0);
        let unexpected = json!({"title": "t", "view": {"select": []}});
        let (pass, detail) = run_one_test(&unexpected, &resources());
        assert!(!pass);
        assert!(detail.starts_with("parse error: "), "{detail}");
        let none = case(json!({"expectError": true}));
        assert_eq!(
            run_one_test(&none, &resources()),
            (false, "expected an error but execution succeeded".into())
        );
    }

    #[test]
    fn multisets_compare_counts_and_nested_values() {
        let (a, b) = (json!({"x": [1, {"k": 1, "j": 2}]}), json!({"x": 2}));
        let a_reordered = json!({"x": [1, {"j": 2, "k": 1}]});
        assert!(multiset_eq(
            &[a.clone(), b.clone()],
            &[b.clone(), a_reordered]
        ));
        assert!(!multiset_eq(
            &[a.clone(), a.clone(), b.clone()],
            &[a.clone(), b.clone(), b.clone()]
        ));
        assert!(!multiset_eq(
            std::slice::from_ref(&a),
            &[a.clone(), a.clone()]
        ));
        // Array order is part of the value.
        assert!(!multiset_eq(&[json!([1, 2])], &[json!([2, 1])]));
    }

    #[test]
    fn a_directory_runs_every_json_file_and_fails_on_any_failed_case() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, tests: Value| {
            let doc = json!({"resources": resources(), "tests": tests});
            fs::write(dir.path().join(name), doc.to_string()).unwrap();
        };
        file(
            "a.json",
            json!([case(json!({"expectCount": 2})), case(json!({}))]),
        );
        fs::write(dir.path().join("notes.txt"), "not a test file").unwrap();
        assert_eq!(count(&dir.path().join("a.json"), None), (2, 2));
        run(dir.path(), &PLAIN).unwrap();

        file("b.json", json!([case(json!({"expectCount": 5}))]));
        assert_eq!(count(&dir.path().join("b.json"), None), (0, 1));
        let err = run(dir.path(), &PLAIN).unwrap_err();
        assert!(err.is::<Findings>(), "{err:#}");

        // A file that is not JSON is the operator's to fix.
        fs::write(dir.path().join("c.json"), "{").unwrap();
        let err = run(&dir.path().join("c.json"), &PLAIN).unwrap_err();
        assert_eq!(crate::error::exit_code(&err), 2, "{err:#}");
    }

    #[test]
    fn a_case_with_no_view_tests_the_one_its_file_is_named_after() {
        let dir = tempfile::tempdir().unwrap();
        let tests = dir.path().join("tests");
        fs::create_dir(&tests).unwrap();
        let file = tests.join("Names.json");
        let doc = json!({"resources": resources(), "tests": [
            {"title": "shared", "expectCount": 2},
            // Resources of its own take the place of the file's.
            {"title": "own", "resources": [resources()[0]], "expect": [
                {"id": "p1", "gender": "female"}
            ]},
            {"title": "own view", "view": view(), "expectCount": 2},
        ]});
        fs::write(&file, doc.to_string()).unwrap();
        assert_eq!(count(&file, None), (1, 3));

        let mut named = view();
        named["resourceType"] = json!("ViewDefinition");
        fs::write(dir.path().join("Names.json"), named.to_string()).unwrap();
        assert_eq!(count(&file, None), (3, 3));

        // A given view is used for all of them.
        named["resource"] = json!("Observation");
        assert_eq!(count(&file, Some(&named)), (0, 3));
        let case = &run_test_file(&file, Some(&named)).unwrap()[1];
        let got = case.to_json();
        assert_eq!(got["index"], 1);
        assert_eq!(got["message"], "rows differ: got []");
        assert_eq!(got["columns"], json!(["id", "gender"]));
        assert_eq!(got["rows"], json!([]));
    }
}
