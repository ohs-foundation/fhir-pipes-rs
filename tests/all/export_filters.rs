//! `fhir-pipes export` with `--since`, `--until`, `--patient` and `--group`,
//! by search and with `--bulk`, against a fake FHIR server.

use std::path::Path;

use assert_cmd::Command;
use httptest::{Expectation, Server, all_of, matchers::*, responders::*};
use predicates::str::contains as has;
use serde_json::{Value, json};

use crate::common::{bundle, read_ndjson};

fn export(server: &Server, out: &Path, args: &[&str]) -> Command {
    let mut c = Command::cargo_bin("fhir-pipes").unwrap();
    c.args(["export", "--server", &server.url_str("/fhir")])
        .args(["--retries", "1", "--out"])
        .arg(out)
        .args(args);
    c
}

fn ids(path: &Path) -> Vec<String> {
    read_ndjson(path)
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

fn observation(id: &str, subject: &str) -> Value {
    json!({"resourceType": "Observation", "id": id,
           "meta": {"lastUpdated": "2026-01-15T00:00:00Z"},
           "subject": {"reference": subject}})
}

fn patient(id: &str) -> Value {
    json!({"resourceType": "Patient", "id": id, "meta": {"lastUpdated": "2026-01-15T00:00:00Z"}})
}

/// One search of `resource_type` with exactly these parameters besides
/// `_count` answers with `resources`.
fn search(server: &Server, resource_type: &str, params: &[(&str, &str)], resources: Vec<Value>) {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("_count", "1000")
        .extend_pairs(params)
        .finish();
    server.expect(
        Expectation::matching(all_of![
            request::method_path("GET", format!("/fhir/{resource_type}")),
            request::query(eq(query)),
        ])
        .times(1)
        .respond_with(status_code(200).body(bundle(resources))),
    );
}

#[test]
fn dates_limit_the_search_and_the_state_is_left_alone() {
    let server = Server::run();
    search(
        &server,
        "Patient",
        &[
            ("_lastUpdated", "ge2026-01-01T00:00:00Z"),
            ("_lastUpdated", "lt2026-02-01T12:00:00+01:00"),
        ],
        vec![patient("a")],
    );
    let out = tempfile::tempdir().unwrap();
    export(
        &server,
        out.path(),
        &[
            "--type",
            "Patient",
            "--since",
            "2026-01-01",
            "--until",
            "2026-02-01T12:00:00+01:00",
        ],
    )
    .assert()
    .success()
    .stdout(has("Patient: 1 resources, 1 pages in 1 search"));
    assert_eq!(ids(&out.path().join("Patient.ndjson")), ["a"]);
    // A later --incremental run must download the type in full.
    assert!(!out.path().join(".export-state.json").exists());
}

/// Arguments can be listed by other users of the computer; variables cannot.
#[test]
fn the_patients_can_be_in_a_variable() {
    let server = Server::run();
    search(
        &server,
        "Patient",
        &[("_id", "a,b")],
        vec![patient("a"), patient("b")],
    );
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--type", "Patient"])
        .env("FHIR_PIPES_PATIENTS", "a,b")
        .assert()
        .success();
    assert_eq!(ids(&out.path().join("Patient.ndjson")), ["a", "b"]);
}

/// An Observation is in the compartment of its subject and its performer.
#[test]
fn a_patients_resources_are_found_by_each_parameter_and_written_once() {
    let server = Server::run();
    let mut both = observation("both", "Patient/a");
    both["performer"] = json!([{"reference": "Patient/b"}]);
    let mut performed = observation("performed", "Patient/z");
    performed["performer"] = json!([{"reference": "Patient/b"}]);
    let ab = "Patient/a,Patient/b";
    search(
        &server,
        "Observation",
        &[("subject", ab)],
        vec![observation("subject", "Patient/a"), both.clone()],
    );
    search(
        &server,
        "Observation",
        &[("performer", ab)],
        vec![both, performed],
    );
    search(
        &server,
        "Patient",
        &[("_id", "a,b")],
        vec![patient("a"), patient("b")],
    );
    let out = tempfile::tempdir().unwrap();
    export(
        &server,
        out.path(),
        &["--type", "Observation", "--type", "Patient"],
    )
    .args(["--patient", "a", "--patient", "Patient/b"])
    .assert()
    .success()
    .stdout(has("Observation: 3 resources, 2 pages in 2 searches"));
    assert_eq!(
        ids(&out.path().join("Observation.ndjson")),
        ["subject", "both", "performed"]
    );
    assert_eq!(ids(&out.path().join("Patient.ndjson")), ["a", "b"]);
    // The searches' own files are gone.
    let left: Vec<_> = std::fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().starts_with('.'))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_group_is_its_active_patients() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Group/g1"))
            .times(1)
            .respond_with(
                status_code(200).body(
                    json!({"resourceType": "Group", "id": "g1", "member": [
                        {"entity": {"reference": "Patient/a"}},
                        {"entity": {"reference": "Patient/left"}, "inactive": true},
                        {"entity": {"reference": "Device/d"}},
                    ]})
                    .to_string(),
                ),
            ),
    );
    search(
        &server,
        "Encounter",
        &[("patient", "Patient/a")],
        vec![
            json!({"resourceType": "Encounter", "id": "e", "subject": {"reference": "Patient/a"}}),
        ],
    );
    let out = tempfile::tempdir().unwrap();
    export(
        &server,
        out.path(),
        &["--type", "Encounter", "--group", "g1"],
    )
    .assert()
    .success()
    .stdout(has("Group/g1: 1 patients"))
    .stdout(has("group_member_skipped"));
    assert_eq!(ids(&out.path().join("Encounter.ndjson")), ["e"]);
}

#[test]
fn a_group_without_patients_or_that_does_not_exist_is_an_error() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Group/empty"))
            .respond_with(status_code(200).body(r#"{"resourceType":"Group","id":"empty"}"#)),
    );
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Group/none"))
            .respond_with(status_code(404).body("no such group")),
    );
    let out = tempfile::tempdir().unwrap();
    for (group, why) in [("empty", "lists no patients"), ("none", "404")] {
        export(
            &server,
            out.path(),
            &["--type", "Encounter", "--group", group],
        )
        .assert()
        .code(1)
        .stderr(has(format!("reading Group/{group}")))
        .stderr(has(why));
    }
}

/// FHIR lets a server ignore a parameter it does not know and answer with
/// everything.
#[test]
fn a_server_that_ignores_the_filter_fails_the_run() {
    let server = Server::run();
    let everything = || {
        vec![
            observation("o1", "Patient/a"),
            observation("o2", "Patient/b"),
        ]
    };
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Observation"))
            .times(1..)
            .respond_with(status_code(200).body(bundle(everything()))),
    );
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("Observation.ndjson");
    std::fs::write(&file, "{\"id\":\"before\"}\n").unwrap();
    for (filter, why) in [
        (
            ["--patient", "a"],
            "Observation/o2, which does not belong to the patients asked for",
        ),
        (
            ["--since", "2026-02-01"],
            "does not support filtering by last-updated date",
        ),
        (
            ["--until", "2026-01-01"],
            "does not support filtering by last-updated date",
        ),
    ] {
        export(&server, out.path(), &["--type", "Observation"])
            .args(filter)
            .assert()
            .code(1)
            .stderr(has(why));
        assert_eq!(ids(&file), ["before"]);
    }
}

#[test]
fn what_cannot_work_is_refused_before_any_request() {
    let server = Server::run();
    let out = tempfile::tempdir().unwrap();
    for (args, why) in [
        (
            &["--type", "Location", "--patient", "a"][..],
            "Location does not belong to a patient",
        ),
        (
            &["--type", "Patient", "--patient", "a b"],
            "not the id of a Patient",
        ),
        (
            &["--type", "Patient", "--since", "last week"],
            "not a date or a FHIR instant",
        ),
        (
            &[
                "--type",
                "Patient",
                "--since",
                "2026-02-01",
                "--until",
                "2026-01-01",
            ],
            "is not before --until",
        ),
        (
            &[
                "--type",
                "Patient",
                "--since",
                "2026-02-01",
                "--incremental",
            ],
            "cannot be used with",
        ),
        (
            &["--type", "Patient", "--patient", "a", "--group", "g"],
            "cannot be used with",
        ),
        (
            &[
                "--type",
                "Patient",
                "--patient",
                "a",
                "--bulk",
                "--server-kind",
                "medplum",
            ],
            "Medplum's $export cannot be limited to patients",
        ),
    ] {
        export(&server, out.path(), args)
            .assert()
            .code(2)
            .stderr(has(why));
    }
}

#[test]
fn a_complete_download_is_not_replaced_with_a_part_of_it() {
    let server = Server::run();
    search(&server, "Patient", &[], vec![patient("a"), patient("b")]);
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--type", "Patient"])
        .assert()
        .success();
    export(
        &server,
        out.path(),
        &["--type", "Patient", "--patient", "a"],
    )
    .assert()
    .code(2)
    .stderr(has("is a complete download of Patient"));
    assert_eq!(ids(&out.path().join("Patient.ndjson")), ["a", "b"]);
}

/// A bulk export whose status URL answers at once with `files` of `ndjson`,
/// and is deleted once.
fn bulk_status(server: &Server, resource_type: &str, resources: &[Value]) {
    let text: String = resources.iter().map(|r| format!("{r}\n")).collect();
    server.expect(
        Expectation::matching(request::method_path("GET", "/status")).respond_with(
            status_code(200).body(
                json!({"transactionTime": "2026-03-01T00:00:00Z", "requiresAccessToken": false,
                       "output": [{"type": resource_type, "url": server.url_str("/file")}]})
                .to_string(),
            ),
        ),
    );
    server.expect(
        Expectation::matching(request::method_path("GET", "/file"))
            .respond_with(status_code(200).body(text)),
    );
    server.expect(
        Expectation::matching(request::method_path("DELETE", "/status"))
            .times(1..)
            .respond_with(status_code(202)),
    );
}

fn accepted(server: &Server) -> impl Responder + use<> {
    status_code(202).append_header("Content-Location", server.url_str("/status"))
}

#[test]
fn bulk_for_patients_posts_their_references() {
    let server = Server::run();
    server.expect(
        Expectation::matching(all_of![
            request::method_path("POST", "/fhir/Patient/$export"),
            request::headers(contains(("prefer", "respond-async"))),
            request::body(json_decoded(eq(json!({
                "resourceType": "Parameters", "parameter": [
                    {"name": "_type", "valueString": "Observation"},
                    {"name": "_since", "valueInstant": "2026-01-01T00:00:00Z"},
                    {"name": "patient", "valueReference": {"reference": "Patient/a"}},
                ]
            })))),
        ])
        .respond_with(accepted(&server)),
    );
    bulk_status(&server, "Observation", &[observation("o1", "Patient/a")]);
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--bulk", "--type", "Observation"])
        .args(["--patient", "a", "--since", "2026-01-01"])
        .assert()
        .success();
    assert_eq!(ids(&out.path().join("Observation.ndjson")), ["o1"]);
    let state = std::fs::read_to_string(out.path().join(".export-state.json")).unwrap_or_default();
    assert!(!state.contains("Observation"), "{state}");
}

/// The group's own `$export` is asked for, with any type.
#[test]
fn bulk_for_a_group_exports_the_group() {
    let server = Server::run();
    server.expect(
        Expectation::matching(all_of![
            request::method_path("GET", "/fhir/Group/g1/$export"),
            request::query(eq("_type=Practitioner")),
        ])
        .respond_with(accepted(&server)),
    );
    let practitioner = json!({"resourceType": "Practitioner", "id": "p"});
    bulk_status(&server, "Practitioner", &[practitioner]);
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--bulk", "--type", "Practitioner"])
        .args(["--group", "g1"])
        .assert()
        .success();
    assert_eq!(ids(&out.path().join("Practitioner.ndjson")), ["p"]);
}

#[test]
fn a_bulk_export_that_ignores_the_patients_fails_and_is_deleted() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::method_path("POST", "/fhir/Patient/$export"))
            .respond_with(accepted(&server)),
    );
    bulk_status(&server, "Observation", &[observation("o2", "Patient/b")]);
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--bulk", "--type", "Observation"])
        .args(["--patient", "a"])
        .assert()
        .code(1)
        .stderr(has("Observation/o2, which does not belong to the patients"));
    assert!(!out.path().join("Observation.ndjson").exists());
}

#[test]
fn a_refused_bulk_export_of_a_group_suggests_searching() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::method_path("GET", "/fhir/Group/g1/$export"))
            .respond_with(status_code(400).body("unknown operation")),
    );
    let out = tempfile::tempdir().unwrap();
    export(&server, out.path(), &["--bulk", "--type", "Patient"])
        .args(["--group", "g1"])
        .assert()
        .code(1)
        .stderr(has("leave out --bulk to search"));
}
