//! `fhir-pipes check`: the server and the credentials, without a download.

use assert_cmd::prelude::*;
use httptest::{Expectation, Server, all_of, matchers::*, responders::*};
use serde_json::json;
use std::process::Command;

fn check(server: &Server) -> Command {
    let mut c = Command::cargo_bin("fhir-pipes").unwrap();
    for (name, _) in std::env::vars().filter(|(n, _)| n.starts_with("FHIR_PIPES_")) {
        c.env_remove(name);
    }
    c.args(["check", "--server", &server.url_str("/fhir")]);
    c
}

/// Whether it succeeded, and what it printed on stdout and stderr.
fn run(c: &mut Command) -> (Option<i32>, String, String) {
    let o = c.output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (o.status.code(), text(&o.stdout), text(&o.stderr))
}

fn public_metadata(server: &Server) {
    server.expect(
        Expectation::matching(request::path("/fhir/metadata")).respond_with(json_encoded(json!({
            "resourceType": "CapabilityStatement", "fhirVersion": "4.0.1",
            "software": {"name": "HAPI FHIR Server", "version": "7.4.0"},
        }))),
    );
}

fn patients(server: &Server, status: u16) {
    server.expect(
        Expectation::matching(request::path("/fhir/Patient")).respond_with(
            status_code(status).body(
                json!({"resourceType": "Bundle", "entry": [
                    {"resource": {"resourceType": "Patient", "id": "p1"}}]})
                .to_string(),
            ),
        ),
    );
}

#[test]
fn a_server_that_answers_is_described_without_its_data() {
    let server = Server::run();
    public_metadata(&server);
    server.expect(
        Expectation::matching(all_of![
            request::path("/fhir/Patient"),
            request::query(url_decoded(contains(("_count", "1")))),
            request::query(url_decoded(contains(("_total", "none")))),
            request::headers(contains(("authorization", "Bearer s3cret"))),
        ])
        .respond_with(json_encoded(json!({"resourceType": "Bundle", "entry": [
            {"resource": {"resourceType": "Patient", "id": "p1"}}]}))),
    );
    let (code, out, err) = run(check(&server)
        .args(["--server-kind", "aidbox"])
        .env("FHIR_PIPES_TOKEN", "s3cret"));
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        out,
        "HAPI FHIR Server 7.4.0, FHIR version 4.0.1\nPatient: can be read\n"
    );
    assert_eq!(err, "");
}

#[test]
fn refused_credentials_fail_though_the_metadata_is_public() {
    for (status, token, why) in [
        (401, Some("wrong"), "refused the credentials"),
        (401, None, "needs credentials"),
        (403, Some("narrow"), "does not allow reading Patient"),
        (404, None, "check the server's base URL"),
    ] {
        let server = Server::run();
        public_metadata(&server);
        patients(&server, status);
        let mut c = check(&server);
        if let Some(t) = token {
            c.env("FHIR_PIPES_TOKEN", t);
        }
        let (code, _, err) = run(&mut c);
        assert_eq!(code, Some(1), "{err}");
        assert!(err.contains(why), "{err}");
    }
}

#[test]
fn a_server_without_metadata_can_still_pass() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::path("/fhir/metadata")).respond_with(status_code(403)),
    );
    patients(&server, 200);
    let (code, out, err) = run(&mut check(&server));
    assert_eq!(code, Some(0), "{err}");
    assert!(
        out.contains("HTTP 403") && out.contains("Patient: can be read"),
        "{out}"
    );
}

#[test]
fn a_page_that_is_not_fhir_fails() {
    let server = Server::run();
    server.expect(
        Expectation::matching(any())
            .times(2)
            .respond_with(status_code(200).body("<html>welcome</html>")),
    );
    let (code, _, err) = run(&mut check(&server));
    assert_eq!(code, Some(1));
    assert!(err.contains("not a FHIR Bundle"), "{err}");
}

#[test]
fn an_unreachable_server_fails() {
    let mut c = Command::cargo_bin("fhir-pipes").unwrap();
    let (code, _, err) = run(c.args(["check", "--server", "http://127.0.0.1:9/fhir"]));
    assert_eq!(code, Some(1));
    assert!(err.contains("cannot reach"), "{err}");
}

/// Metadata naming types that can and cannot be searched.
fn metadata_with_types(server: &Server) {
    let search = json!([{"code": "read"}, {"code": "search-type"}]);
    server.expect(
        Expectation::matching(request::path("/fhir/metadata")).respond_with(json_encoded(json!({
            "resourceType": "CapabilityStatement", "fhirVersion": "4.0.1",
            "software": {"name": "HAPI"},
            "rest": [{"mode": "server", "resource": [
                {"type": "Patient", "interaction": search},
                {"type": "Binary", "interaction": [{"code": "read"}]},
                {"type": "Encounter"},
            ]}],
        }))),
    );
}

#[test]
fn the_types_are_listed_with_their_counts() {
    let server = Server::run();
    metadata_with_types(&server);
    server.expect(
        Expectation::matching(all_of![
            request::path("/fhir/Patient"),
            request::query(url_decoded(contains(("_summary", "count")))),
        ])
        .respond_with(json_encoded(
            json!({"resourceType": "Bundle", "total": 881}),
        )),
    );
    // Encounter may be searched but gives no count: the probe, then both ways
    // of counting.
    server.expect(
        Expectation::matching(request::path("/fhir/Encounter"))
            .times(3)
            .respond_with(status_code(403)),
    );
    let (code, out, err) = run(check(&server).args(["--list-types", "--json"]));
    assert_eq!(code, Some(0), "{err}");
    let mut lines: Vec<serde_json::Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines.remove(0),
        json!({"server": "HAPI, FHIR version 4.0.1", "types": ["Encounter", "Patient"]})
    );
    lines.sort_by_key(|l| l["type"].to_string());
    assert_eq!(
        lines,
        [
            json!({"type": "Encounter", "count": null}),
            json!({"type": "Patient", "count": 881})
        ]
    );
}

#[test]
fn listing_types_with_refused_credentials_fails() {
    let server = Server::run();
    metadata_with_types(&server);
    server.expect(
        Expectation::matching(request::path("/fhir/Encounter")).respond_with(status_code(401)),
    );
    let (code, out, err) = run(check(&server)
        .arg("--list-types")
        .env("FHIR_PIPES_TOKEN", "wrong"));
    assert_eq!(code, Some(1), "{out}");
    assert!(err.contains("refused the credentials"), "{err}");
}

#[test]
fn a_server_without_metadata_cannot_list_its_types() {
    let server = Server::run();
    server.expect(
        Expectation::matching(request::path("/fhir/metadata")).respond_with(status_code(403)),
    );
    let (code, _, err) = run(check(&server).arg("--list-types"));
    assert_eq!(code, Some(1));
    assert!(err.contains("cannot list"), "{err}");
}
