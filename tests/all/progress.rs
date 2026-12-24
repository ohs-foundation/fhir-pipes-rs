//! `--progress json`: the events `export`, `views run` and `refresh` write
//! to stderr, as docs/progress.md describes them.

use assert_cmd::Command;
use assert_cmd::assert::Assert;
use httptest::{Expectation, Server, all_of, matchers::*, responders::*};
use serde_json::{Value, json};

use crate::common::{cmd, fixtures, setup_with_raw};

fn fhir_pipes() -> Command {
    Command::cargo_bin("fhir-pipes").unwrap()
}

/// The events in the order they were written. The first is always `run` and
/// the last `end`, whose time is left out.
fn events(run: &Assert) -> Vec<Value> {
    let stderr = String::from_utf8_lossy(&run.get_output().stderr);
    let mut events: Vec<Value> = stderr
        .lines()
        .filter(|l| l.starts_with(r#"{"event":"#))
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events[0]["event"], "run", "{stderr}");
    let end = events.last_mut().unwrap();
    assert_eq!(end["event"], "end", "{stderr}");
    assert!(end["seconds"].is_number());
    end.as_object_mut().unwrap().remove("seconds");
    events
}

/// The events named `name`.
fn named<'a>(events: &'a [Value], name: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["event"] == name).collect()
}

fn patients(ids: &[&str], next: Option<String>) -> String {
    let entry: Vec<Value> = ids
        .iter()
        .map(|id| json!({"resource": {"resourceType": "Patient", "id": id}}))
        .collect();
    let link = next.map(|url| json!([{"relation": "next", "url": url}]));
    json!({"resourceType": "Bundle", "type": "searchset", "entry": entry, "link": link}).to_string()
}

/// Two pages of Patients and the count of them, which the export asks for.
fn three_patients() -> Server {
    let server = Server::run();
    let page2 = server.url_str("/fhir/Patient?page=2");
    let query = |m: (&'static str, &'static str)| request::query(url_decoded(contains(m)));
    let get = || request::method_path("GET", "/fhir/Patient");
    server.expect(
        Expectation::matching(all_of![get(), query(("_count", "1000"))])
            .respond_with(status_code(200).body(patients(&["a", "b"], Some(page2)))),
    );
    server.expect(
        Expectation::matching(all_of![get(), query(("page", "2"))])
            .respond_with(status_code(200).body(patients(&["c"], None))),
    );
    server.expect(
        Expectation::matching(all_of![get(), query(("_summary", "count"))])
            .respond_with(status_code(200).body(r#"{"resourceType":"Bundle","total":3}"#)),
    );
    server
}

fn export(server: &Server, out: &std::path::Path) -> Command {
    let mut c = fhir_pipes();
    c.args(["export", "--server", &server.url_str("/fhir")])
        .args(["--type", "Patient", "--retries", "1", "--out"])
        .arg(out);
    c
}

#[test]
fn export_counts_each_type_and_names_its_file() {
    let server = three_patients();
    let out = tempfile::tempdir().unwrap();
    let run = export(&server, out.path())
        .args(["--progress", "json"])
        .assert()
        .success();
    let events = events(&run);
    assert_eq!(
        events[0],
        json!({"event": "run", "version": 1, "command": "export"})
    );
    let progress = named(&events, "progress");
    assert_eq!(
        *progress[0],
        json!({"event": "progress", "task": "download", "item": "Patient", "done": 0})
    );
    assert_eq!(
        **progress.last().unwrap(),
        json!({"event": "progress", "task": "download", "item": "Patient",
               "done": 3, "total": 3, "fraction": 1.0})
    );
    assert_eq!(
        named(&events, "output"),
        [
            &json!({"event": "output", "kind": "resources", "name": "Patient",
                "path": out.path().join("Patient.ndjson"), "count": 3})
        ]
    );
    assert_eq!(
        *events.last().unwrap(),
        json!({"event": "end", "outcome": "succeeded", "exit_code": 0})
    );
}

#[test]
fn without_the_option_there_are_no_events() {
    let server = three_patients();
    let out = tempfile::tempdir().unwrap();
    let run = export(&server, out.path()).assert().success();
    let output = run.get_output();
    for text in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(text);
        assert!(!text.contains(r#""event""#), "{text}");
    }
}

#[test]
fn a_failed_run_ends_with_its_error_and_exit_code() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Patient"))
            .times(1..)
            .respond_with(status_code(403).body("no access")),
    );
    let out = tempfile::tempdir().unwrap();
    let run = export(&server, out.path())
        .args(["--progress", "json"])
        .assert()
        .code(1);
    let events = events(&run);
    let end = events.last().unwrap();
    assert_eq!(
        (&end["outcome"], &end["exit_code"]),
        (&json!("failed"), &json!(1))
    );
    assert!(end["error"].as_str().unwrap().contains("403"), "{end}");
    assert!(named(&events, "output").is_empty());
}

#[test]
fn views_run_counts_the_resources_and_names_each_table() {
    let out = tempfile::tempdir().unwrap();
    let run = fhir_pipes()
        .args(["views", "run", "--progress", "json"])
        .arg(fixtures().join("views"))
        .arg("--input")
        .arg(fixtures().join("raw"))
        .arg("--out")
        .arg(out.path())
        .assert()
        .success();
    let events = events(&run);
    assert_eq!(events[0]["command"], "views run");
    assert_eq!(
        **named(&events, "progress").last().unwrap(),
        json!({"event": "progress", "task": "views", "done": 5, "fraction": 1.0})
    );
    let tables: Vec<_> = named(&events, "output")
        .iter()
        .map(|e| (e["kind"].clone(), e["name"].clone(), e["count"].clone()))
        .collect();
    assert_eq!(
        tables,
        [
            (json!("table"), json!("IcrObs"), json!(3)),
            (json!("table"), json!("IcrPatient"), json!(2)),
        ]
    );
}

/// The rows go to stdout, which the events must stay out of.
#[test]
fn views_run_to_stdout_keeps_the_events_on_stderr() {
    // With carriage returns, which are part of the file's size.
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("Observation.ndjson");
    let text = std::fs::read_to_string(fixtures().join("raw/Observation.ndjson")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    std::fs::write(&input, lines.join("\r\n") + "\r\n").unwrap();
    let run = fhir_pipes()
        .args(["views", "run", "--output", "ndjson", "--progress", "json"])
        .arg(fixtures().join("views/Binary-IcrObs.json"))
        .arg("--input")
        .arg(&input)
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&run.get_output().stdout).into_owned();
    assert_eq!(stdout.lines().count(), 3, "{stdout}");
    assert!(!stdout.contains(r#""event""#), "{stdout}");
    let events = events(&run);
    assert_eq!(
        **named(&events, "progress").last().unwrap(),
        json!({"event": "progress", "task": "views", "done": 3, "fraction": 1.0})
    );
    assert!(named(&events, "output").is_empty());
}

#[test]
fn refresh_names_its_steps_and_ends_each_one_it_starts() {
    let (_dir, config) = setup_with_raw("");
    let run = cmd(&config)
        .args(["--only", "views", "--reuse-raw", "--progress", "json"])
        .arg("--views")
        .arg(fixtures().join("views"))
        .assert()
        .success();
    let events = events(&run);
    let steps = named(&events, "steps");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["steps"], json!(["views", "manifest", "publish"]));
    let states: Vec<_> = named(&events, "step")
        .iter()
        .map(|e| format!("{} {}", e["step"], e["state"]).replace('"', ""))
        .collect();
    assert_eq!(
        states,
        [
            "views started",
            "views finished",
            "manifest started",
            "manifest finished",
            "publish started",
            "publish finished",
        ]
    );
    let read: Vec<_> = named(&events, "progress")
        .iter()
        .filter(|e| e["fraction"] == 1.0)
        .map(|e| (e["item"].clone(), e["done"].clone()))
        .collect();
    assert_eq!(
        read,
        [
            (json!("Observation"), json!(3)),
            (json!("Patient"), json!(2))
        ]
    );
    let tables: Vec<_> = named(&events, "output")
        .iter()
        .map(|e| (e["name"].clone(), e["count"].clone()))
        .collect();
    assert_eq!(
        tables,
        [(json!("obs"), json!(3)), (json!("patient"), json!(2))]
    );
}
