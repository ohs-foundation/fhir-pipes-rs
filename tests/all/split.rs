//! `fhir-pipes split`: files of any FHIR shape as one NDJSON file per type.

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::json;
use std::fs;
use std::path::Path;

fn split(input: &Path, out: &Path) -> assert_cmd::assert::Assert {
    Command::cargo_bin("fhir-pipes")
        .unwrap()
        .args(["split", "--input"])
        .arg(input)
        .arg("--out")
        .arg(out)
        .assert()
}

fn lines(path: &Path) -> usize {
    fs::read_to_string(path).unwrap().lines().count()
}

#[test]
fn bundles_and_ndjson_become_one_file_per_type() {
    let dir = tempfile::tempdir().unwrap();
    // The output inside the input, as the desktop app may have it.
    let (input, out) = (dir.path().join("files"), dir.path().join("files/ndjson"));
    fs::create_dir(&input).unwrap();
    let bundle = json!({"resourceType": "Bundle", "entry": [
        {"resource": {"resourceType": "Patient", "id": "p1"}},
        {"resource": {"resourceType": "Encounter"}},
    ]});
    fs::write(input.join("bundle.json"), bundle.to_string()).unwrap();
    fs::write(
        input.join("mixed.ndjson"),
        "{\"resourceType\":\"Patient\",\"id\":\"p2\"}\n{\"resourceType\":\"Task\",\"id\":\"t\"}\n",
    )
    .unwrap();
    split(&input, &out).success();
    assert_eq!(lines(&out.join("Patient.ndjson")), 2);
    let state = fs::read_to_string(out.join(".split-state.json")).unwrap();
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["types"]["Patient"]["count"], 2);
    assert!(state.get("in_progress").is_none());

    // Again, without the Task: the Encounter without an id is not doubled.
    fs::remove_file(input.join("mixed.ndjson")).unwrap();
    split(&input, &out).success();
    assert_eq!(lines(&out.join("Encounter.ndjson")), 1);
    assert_eq!(lines(&out.join("Patient.ndjson")), 1);
    assert!(!out.join("Task.ndjson").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(out.join("Patient.ndjson"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn files_that_split_did_not_write_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Patient.ndjson");
    let own = "{\"resourceType\":\"Patient\",\"id\":\"p1\"}\n";
    fs::write(&input, own).unwrap();
    split(&input, dir.path())
        .code(2)
        .stderr(contains("Patient.ndjson there was not written by split"));
    assert_eq!(fs::read_to_string(&input).unwrap(), own);
    assert!(!dir.path().join(".split-state.json").exists());

    let export = dir.path().join("export");
    fs::create_dir(&export).unwrap();
    fs::write(export.join(".export-state.json"), "{}").unwrap();
    split(&input, &export)
        .code(2)
        .stderr(contains("has an export"));

    // A split that failed does not make later files its own.
    let (bad, out) = (dir.path().join("bad.json"), dir.path().join("out"));
    fs::write(&bad, "{").unwrap();
    split(&bad, &out).failure();
    fs::write(out.join("Patient.ndjson"), own).unwrap();
    split(&input, &out)
        .code(2)
        .stderr(contains("not written by split"));

    split(&dir.path().join("none"), &dir.path().join("new"))
        .code(2)
        .stderr(contains("not found"));
    assert!(!dir.path().join("new").exists());
}
