//! `fhir-pipes-digit` against a made-up DIGIT server, whose answers are the
//! test records of examples/import/icr-digit.

use std::path::Path;
use std::process::Command;

use assert_cmd::prelude::*;
use httptest::{Expectation, Server, all_of, cycle, matchers::*, responders::*};
use predicates::prelude::*;
use predicates::str::contains as says;
use serde_json::{Value, json};

fn digit(server: &Server, command: &str) -> Command {
    let mut c = Command::cargo_bin("fhir-pipes-digit").unwrap();
    for name in ["URL", "TENANT", "USER"] {
        c.env_remove(format!("FHIR_PIPES_DIGIT_{name}"));
    }
    c.env("FHIR_PIPES_DIGIT_PASSWORD", "p&ss word");
    let url = server.url_str("");
    c.args([command, "--digit", &url, "--tenant", "mz"]);
    c.args(["--digit-user", "reader", "--retries", "1"]);
    c
}

/// Signing in gives the token `t1`, then `t2`.
fn sign_ins(server: &Server, times: usize) {
    let token = |t: &str| json_encoded(json!({"access_token": t, "UserRequest": {"id": 7}}));
    server.expect(
        Expectation::matching(all_of![
            request::method_path("POST", "/user/oauth/token"),
            // egov-user-client with no secret.
            request::headers(contains((
                "authorization",
                "Basic ZWdvdi11c2VyLWNsaWVudDo="
            ))),
            request::body(url_decoded(contains(("username", "reader")))),
            request::body(url_decoded(contains(("password", "p&ss word")))),
            request::body(url_decoded(contains(("tenantId", "mz")))),
        ])
        .times(times)
        .respond_with(cycle![token("t1"), token("t2")]),
    );
}

/// The answer to the searches of `path` whose body `is` true for.
fn answer(server: &Server, path: &str, is: impl Fn(&Value) -> bool + Send + 'static, gives: Value) {
    let body = move |body: &Value| body["RequestInfo"]["authToken"] == "t1" && is(body);
    server.expect(
        Expectation::matching(all_of![
            request::method_path("POST", path.to_string()),
            request::body(json_decoded(body)),
        ])
        .respond_with(json_encoded(gives)),
    );
}

fn ids(dir: &Path, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(format!("{name}.ndjson"))).unwrap();
    let id = |line: &str| {
        let record: Value = serde_json::from_str(line).unwrap();
        assert!(record.get("descendants").is_none());
        record["id"].as_str().unwrap_or("none").to_string()
    };
    text.lines().map(id).collect()
}

const CAMPAIGNS: &str = "/project-factory/v1/project-type/search";

#[test]
fn projects_are_those_of_the_campaigns_and_all_under_them() {
    let server = Server::run();
    sign_ins(&server, 1);
    let at =
        |offset: u64| move |body: &Value| body["CampaignDetails"]["pagination"]["offset"] == offset;
    let campaigns = json!([
        {"id": "C-1", "campaignNumber": "N-1", "projectId": "P-1"},
        {"id": "C-2", "campaignNumber": "N-1", "projectId": null},
        {"id": "C-3", "campaignNumber": "N-2", "projectId": null},
        {"id": "C-4", "campaignNumber": null},
    ]);
    answer(
        &server,
        CAMPAIGNS,
        at(0),
        json!({"CampaignDetails": campaigns}),
    );
    // There is no total, so the end is a page with nothing new.
    answer(&server, CAMPAIGNS, at(4), json!({"CampaignDetails": []}));
    let tree = json!([{"id": "P-1", "descendants": [{"id": "P-2"}, {"id": "P-3"}]}]);
    answer(
        &server,
        "/project/v1/_search",
        |body| body["Projects"] == json!([{"tenantId": "mz", "id": "P-1"}]),
        json!({"Project": tree, "TotalCount": 1}),
    );
    // A campaign that names no project can be named by one.
    answer(
        &server,
        "/project/v1/_search",
        |body| body["Projects"] == json!([{"tenantId": "mz", "referenceID": "N-2"}]),
        json!({"Project": [{"id": "P-9", "descendants": null}], "TotalCount": 1}),
    );
    let dir = tempfile::tempdir().unwrap();
    digit(&server, "extract")
        .args(["--only", "projects", "--out"])
        .arg(dir.path())
        .assert()
        .success()
        .stdout(says("DIGITProject: 4"));
    assert_eq!(
        ids(dir.path(), "DIGITProject"),
        ["P-1", "P-2", "P-3", "P-9"]
    );
}

#[test]
fn pages_go_on_when_a_service_gives_fewer_rows_than_asked() {
    let server = Server::run();
    sign_ins(&server, 1);
    for (offset, rows) in [("0", ["F-1", "F-2"]), ("2", ["F-2", "F-3"])] {
        let rows = rows.map(|id| json!({"id": id}));
        server.expect(
            Expectation::matching(all_of![
                request::method_path("POST", "/facility/v1/_search"),
                request::query(url_decoded(contains(("offset", offset)))),
                request::query(url_decoded(contains(("tenantId", "mz")))),
            ])
            .respond_with(json_encoded(json!({"Facilities": rows, "TotalCount": 4}))),
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let mut run = digit(&server, "extract");
    run.args(["--only", "facilities", "--out"]).arg(dir.path());
    run.assert().success();
    assert_eq!(ids(dir.path(), "DIGITFacility"), ["F-1", "F-2", "F-3"]);
}

#[test]
fn a_service_that_ignores_the_offset_is_read_once() {
    let server = Server::run();
    sign_ins(&server, 1);
    server.expect(
        Expectation::matching(request::method_path("POST", "/facility/v1/_search"))
            .times(2)
            .respond_with(json_encoded(json!({"Facilities": [{"name": "no id"}]}))),
    );
    let dir = tempfile::tempdir().unwrap();
    let mut run = digit(&server, "extract");
    run.args(["--only", "facilities", "--out"]).arg(dir.path());
    run.assert().success();
    assert_eq!(ids(dir.path(), "DIGITFacility"), ["none"]);
}

#[test]
fn each_hierarchy_gives_its_tree() {
    let server = Server::run();
    sign_ins(&server, 1);
    let definitions = "/boundary-service/boundary-hierarchy-definition/_search";
    let hierarchies = json!([{"id": "h", "hierarchyType": "ADMIN"}]);
    let found = json!({"BoundaryHierarchy": hierarchies, "totalCount": 1});
    answer(&server, definitions, |_| true, found);
    let tree = json!([{"tenantId": "mz", "boundary": [{"code": "MZ", "children": []}]}]);
    answer(
        &server,
        "/boundary-service/boundary-relationships/_search",
        |_| true,
        json!({"TenantBoundary": tree}),
    );
    let dir = tempfile::tempdir().unwrap();
    let mut run = digit(&server, "extract");
    run.args(["--only", "boundaries", "--out"]).arg(dir.path());
    run.assert().success();
    let text = std::fs::read_to_string(dir.path().join("DIGITBoundaryTree.ndjson")).unwrap();
    let tree: Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(tree["hierarchyType"], "ADMIN");
}

#[test]
fn a_token_that_ended_is_replaced_and_a_refusal_leaves_the_old_file() {
    let server = Server::run();
    sign_ins(&server, 2);
    server.expect(
        Expectation::matching(request::method_path("POST", "/facility/v1/_search"))
            .times(2)
            .respond_with(cycle![
                status_code(401),
                status_code(403).body(r#"{"Errors": [{"message": "Not authorized"}]}"#),
            ]),
    );
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("DIGITFacility.ndjson");
    std::fs::write(&old, "{}\n").unwrap();
    let mut run = digit(&server, "extract");
    run.args(["--only", "facilities", "--out"]).arg(dir.path());
    run.assert().code(2).stderr(
        says("reader may not read /facility/v1/_search")
            .and(says("Not authorized"))
            .and(says("p&ss").not()),
    );
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "{}\n");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn check_signs_in_and_says_why_it_cannot() {
    let server = Server::run();
    sign_ins(&server, 1);
    digit(&server, "check")
        .assert()
        .success()
        .stdout(says("as reader"));
    let server = Server::run();
    let refused =
        r#"{"error": "invalid_request", "error_description": "Invalid login credentials"}"#;
    server.expect(
        Expectation::matching(request::method_path("POST", "/user/oauth/token"))
            .respond_with(status_code(400).body(refused)),
    );
    digit(&server, "check")
        .assert()
        .code(2)
        .stderr(says("Invalid login credentials"));
}
