// ABOUTME: A view's saved tests: the file they are in, how their rows compare, and what a kept resource holds.
// ABOUTME: Holds no window code. The files are in the SQL-on-FHIR test format that `fhir-pipes views test` runs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::settings::make_private_dir;
use crate::views::{file_name, replace_file};

/// The tests of one view, in `tests` beside it, in a file of the same name.
#[derive(Debug)]
pub struct TestFile {
    pub path: PathBuf,
    /// The whole file, so that saving keeps what the app does not show.
    pub doc: Value,
    /// Its text, or `None` when there is no file yet.
    read: Option<String>,
}

impl TestFile {
    pub fn of_view(view: &Path) -> Result<TestFile, String> {
        let name = view.file_name().unwrap_or_default();
        let path = view.with_file_name("tests").join(name);
        let read = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
        };
        let doc = match &read {
            Some(text) => serde_json::from_str(text)
                .map_err(|e| format!("{} is not JSON: {e}", path.display()))?,
            None => json!({"title": file_name(view).trim_end_matches(".json"), "tests": []}),
        };
        if !doc["tests"].is_array() {
            return Err(format!("{} has no list of tests.", path.display()));
        }
        Ok(TestFile { path, doc, read })
    }

    pub fn tests(&self) -> &[Value] {
        self.doc["tests"].as_array().map_or(&[], Vec::as_slice)
    }

    /// The resources a test is run on: its own, or else the file's.
    pub fn resources(&self, test: usize) -> &[Value] {
        let own = self.tests().get(test).map(|test| &test["resources"]);
        own.and_then(Value::as_array)
            .or_else(|| self.doc["resources"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    /// Changes the list of tests and writes the file, unless another program
    /// has changed it since it was read.
    pub fn change(&mut self, change: impl FnOnce(&mut Vec<Value>)) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("Could not save the tests: {e}");
        if std::fs::read_to_string(&self.path).ok() != self.read {
            return Err(format!(
                "{} was changed by another program. Open the view again to see it.",
                file_name(&self.path)
            ));
        }
        let mut doc = self.doc.clone();
        if let Some(tests) = doc["tests"].as_array_mut() {
            change(tests);
        }
        let text = format!("{doc:#}\n");
        if let Some(folder) = self.path.parent().filter(|folder| !folder.is_dir()) {
            // Tests can hold patients' details.
            make_private_dir(folder).map_err(failed)?;
        }
        replace_file(&self.path, &text).map_err(failed)?;
        self.doc = doc;
        self.read = Some(text);
        Ok(())
    }
}

/// How a test ended, as `fhir-pipes views test --json` says it.
#[derive(Debug, Clone, Deserialize)]
pub struct Ended {
    pub passed: bool,
    /// Why it failed.
    pub message: Option<String>,
    #[serde(default)]
    pub columns: Vec<String>,
    /// The rows the view gave; `None` when it could not run.
    pub rows: Option<Vec<Value>>,
}

/// A line of the table that has a test's expected rows and the view's.
#[derive(Debug, PartialEq)]
pub enum Line {
    Both(Value),
    /// A row of each that are most alike.
    Differ {
        expected: Value,
        got: Value,
    },
    OnlyExpected(Value),
    OnlyGot(Value),
}

/// The rows a test expects beside those the view gave, in any order.
pub fn compare(expected: &[Value], got: &[Value]) -> Vec<Line> {
    let mut left: Vec<&Value> = got.iter().collect();
    // Rows that are the same are taken out first, so that none of them is
    // used for one that is only alike.
    let same: Vec<bool> = expected
        .iter()
        .map(|row| {
            let at = left.iter().position(|other| *other == row);
            at.map(|at| left.remove(at)).is_some()
        })
        .collect();
    let mut lines = Vec::new();
    for (row, same) in expected.iter().zip(same) {
        if same {
            lines.push(Line::Both(row.clone()));
            continue;
        }
        let alike = |other: &Value| {
            let fields = row.as_object().into_iter().flatten();
            fields
                .filter(|(name, value)| other.get(name) == Some(value))
                .count()
        };
        let closest = (0..left.len()).max_by_key(|i| (alike(left[*i]), std::cmp::Reverse(*i)));
        lines.push(match closest {
            Some(at) => Line::Differ {
                expected: row.clone(),
                got: left.remove(at).clone(),
            },
            None => Line::OnlyExpected(row.clone()),
        });
    }
    lines.extend(left.into_iter().cloned().map(Line::OnlyGot));
    lines
}

/// The columns of both: the view's, then any that only the test has.
pub fn columns(view: &[String], expected: &[Value]) -> Vec<String> {
    let mut columns = view.to_vec();
    for name in expected
        .iter()
        .filter_map(Value::as_object)
        .flat_map(Map::keys)
    {
        if !columns.contains(name) {
            columns.push(name.clone());
        }
    }
    columns
}

/// The resource with only the fields that the view's paths name. A field that
/// is read whole, with none of its own fields named, is kept whole.
pub fn trimmed(resource: &Value, view: &Value) -> Value {
    let mut names = HashSet::from(["resourceType".to_string(), "id".to_string()]);
    let mut paths = Vec::new();
    path_texts(view, &mut paths);
    paths.iter().for_each(|path| add_names(path, &mut names));
    for (function, read) in [
        ("getReferenceKey", ["reference", "type"].as_slice()),
        ("extension", &["url"]),
    ] {
        if names.contains(function) {
            names.extend(read.iter().map(|name| name.to_string()));
        }
    }
    // These read fields without naming them.
    if ["children", "descendants"]
        .iter()
        .any(|f| names.contains(*f))
    {
        return resource.clone();
    }
    keep_named(resource, &names)
}

/// The FHIRPath texts of a view.
fn path_texts<'a>(view: &'a Value, paths: &mut Vec<&'a str>) {
    match view {
        Value::Array(all) => all.iter().for_each(|value| path_texts(value, paths)),
        Value::Object(fields) => {
            for (name, value) in fields {
                match (name.as_str(), value) {
                    ("path" | "forEach" | "forEachOrNull", Value::String(path)) => paths.push(path),
                    ("repeat", Value::Array(all)) => {
                        paths.extend(all.iter().filter_map(Value::as_str))
                    }
                    _ => path_texts(value, paths),
                }
            }
        }
        _ => {}
    }
}

/// The names in a path, outside its quoted texts.
fn add_names(path: &str, names: &mut HashSet<String>) {
    for (i, part) in path.split('\'').enumerate() {
        if i % 2 == 0 {
            let parts = part.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            names.extend(parts.filter(|p| !p.is_empty()).map(str::to_string));
        }
    }
}

fn keep_named(value: &Value, names: &HashSet<String>) -> Value {
    // `value` in a path is valueQuantity, valueString and so on in JSON.
    let named = |field: &str| {
        names.contains(field)
            || field
                .char_indices()
                .filter(|(_, c)| c.is_ascii_uppercase())
                .any(|(at, _)| names.contains(&field[..at]))
    };
    match value {
        Value::Object(fields) => fields
            .iter()
            .filter(|(name, _)| named(name))
            .map(|(name, value)| (name.clone(), keep_or_whole(value, names)))
            .collect::<Map<_, _>>()
            .into(),
        Value::Array(all) => all.iter().map(|value| keep_named(value, names)).collect(),
        other => other.clone(),
    }
}

fn keep_or_whole(value: &Value, names: &HashSet<String>) -> Value {
    fn is_bare(value: &Value) -> bool {
        match value {
            Value::Object(fields) => fields.is_empty(),
            Value::Array(all) => all.iter().all(is_bare),
            _ => false,
        }
    }
    let kept = keep_named(value, names);
    if is_bare(&kept) { value.clone() } else { kept }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_are_saved_beside_the_view_and_the_rest_of_the_file_stays() {
        let dir = tempfile::tempdir().unwrap();
        let view = dir.path().join("Names.json");
        let mut file = TestFile::of_view(&view).unwrap();
        assert!(file.tests().is_empty());
        file.change(|tests| tests.push(json!({"title": "a"})))
            .unwrap();
        assert_eq!(file.path, dir.path().join("tests/Names.json"));

        let text = r#"{"title": "T", "fhirVersion": ["4.0.1"], "resources": [{"id": "all"}],
            "tests": [{"title": "a"}, {"title": "b", "resources": [{"id": "own"}]}]}"#;
        std::fs::write(&file.path, text).unwrap();
        let why = file.change(Vec::clear).unwrap_err();
        assert!(why.contains("another program"), "{why}");
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), text);

        let mut file = TestFile::of_view(&view).unwrap();
        assert_eq!(file.resources(0), [json!({"id": "all"})]);
        assert_eq!(file.resources(1), [json!({"id": "own"})]);
        file.change(|tests| drop(tests.remove(0))).unwrap();
        let doc = TestFile::of_view(&view).unwrap().doc;
        assert_eq!(doc["fhirVersion"], json!(["4.0.1"]));
        assert_eq!(doc["tests"][0]["title"], "b");

        std::fs::write(&file.path, "[]").unwrap();
        assert!(TestFile::of_view(&view).is_err());
    }

    #[test]
    fn rows_are_paired_with_the_one_most_like_them() {
        let row = |id: &str, n: Value| json!({"id": id, "unit": "mm", "n": n});
        let expected = [row("a", json!(1)), row("b", json!(0)), row("c", json!(3))];
        let got = [
            row("d", json!(9)),
            row("b", json!(null)),
            row("a", json!(1)),
        ];
        let lines = compare(&expected, &got);
        assert_eq!(lines[0], Line::Both(row("a", json!(1))));
        let differ = |expected: &Value, got: &Value| Line::Differ {
            expected: expected.clone(),
            got: got.clone(),
        };
        assert_eq!(lines[1], differ(&expected[1], &got[1]));
        assert_eq!(lines[2], differ(&expected[2], &got[0]));
        assert_eq!(compare(&[], &got[..1]), [Line::OnlyGot(got[0].clone())]);
        let missing = Line::OnlyExpected(expected[0].clone());
        assert_eq!(compare(&expected[..1], &[]), [missing]);
        let view = ["id".to_string()];
        assert_eq!(columns(&view, &expected), ["id", "unit", "n"]);
    }

    #[test]
    fn a_kept_resource_has_only_what_the_view_reads() {
        let view = json!({"name": "V", "select": [
            {"column": [
                {"name": "id", "path": "getResourceKey()"},
                {"name": "patient", "path": "subject.getReferenceKey(Patient)"},
                {"name": "codes", "path": "code"},
                {"name": "n", "path": "component.where(code.coding.code = 'display').value.ofType(Quantity).value"}
            ]},
            {"forEach": "note", "column": [{"name": "at", "path": "time"}]}
        ], "where": [{"path": "status = 'final'"}]});
        let resource = json!({
            "resourceType": "Observation", "id": "o1", "status": "final",
            "issued": "2026-01-01", "performer": [{"display": "Dr Ada"}],
            "subject": {"reference": "Patient/p1", "display": "Ada Okoro"},
            "code": {"text": "BP"},
            "component": [
                {"code": {"coding": [{"code": "a", "display": "A"}]},
                 "valueQuantity": {"value": 1, "unit": "mm"}},
                {"interpretation": []}
            ],
            "note": [{"text": "call Ada", "time": "2026"}]
        });
        let expected = json!({
            "resourceType": "Observation", "id": "o1", "status": "final",
            "subject": {"reference": "Patient/p1"},
            "code": {"text": "BP"},
            "component": [
                {"code": {"coding": [{"code": "a"}]}, "valueQuantity": {"value": 1}},
                {}
            ],
            "note": [{"time": "2026"}]
        });
        assert_eq!(trimmed(&resource, &view), expected);
        let all = json!({"select": [{"column": [{"path": "descendants().count()"}]}]});
        assert_eq!(trimmed(&resource, &all), resource);
    }
}
