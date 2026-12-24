//! `fhir-pipes query`: SQL over a folder of view tables, read-only.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{Value, json};

use crate::common::libraries::have_duckdb;

fn fhir_pipes() -> Command {
    Command::cargo_bin("fhir-pipes").unwrap()
}

fn query(tables: &Path, sql: &str) -> Command {
    let mut c = fhir_pipes();
    c.args(["query", "--tables"]).arg(tables).arg(sql);
    c
}

fn result(c: &mut Command) -> Value {
    let out = c.assert().success().get_output().stdout.clone();
    serde_json::from_slice(&out).unwrap()
}

/// The `error` of a query that fails.
fn error(c: &mut Command) -> Value {
    let out = c.assert().code(1).get_output().stdout.clone();
    serde_json::from_slice::<Value>(&out).unwrap()["error"].take()
}

fn view(name: &str, resource: &str, columns: Value) -> Value {
    json!({"resourceType": "ViewDefinition", "name": name, "status": "active",
           "resource": resource, "select": [{"column": columns}]})
}

/// The tables `patients` (3 rows) and `visits` (4 rows), as `views run`
/// writes them.
fn tables(dir: &Path) -> PathBuf {
    let (views, data, out) = (dir.join("views"), dir.join("data"), dir.join("tables"));
    fs::create_dir_all(&views).unwrap();
    fs::create_dir_all(&data).unwrap();
    let id = json!({"name": "id", "path": "getResourceKey()"});
    for v in [
        view(
            "patients",
            "Patient",
            json!([id, {"name": "gender", "path": "gender"}]),
        ),
        view(
            "visits",
            "Encounter",
            json!([id, {"name": "patient", "path": "subject.getReferenceKey(Patient)"}]),
        ),
    ] {
        let name = v["name"].as_str().unwrap();
        fs::write(views.join(format!("{name}.json")), v.to_string()).unwrap();
    }
    let mut lines = String::new();
    for (id, gender) in [("a", "female"), ("b", "male"), ("c", "female")] {
        lines += &format!(
            "{}\n",
            json!({"resourceType": "Patient", "id": id, "gender": gender})
        );
    }
    for (id, patient) in [("1", "a"), ("2", "a"), ("3", "b"), ("4", "c")] {
        let subject = json!({"reference": format!("Patient/{patient}")});
        lines += &format!(
            "{}\n",
            json!({"resourceType": "Encounter", "id": id, "subject": subject})
        );
    }
    fs::write(data.join("all.ndjson"), lines).unwrap();
    fhir_pipes()
        .args(["views", "run"])
        .arg(&views)
        .arg("--input")
        .arg(&data)
        .args(["--output", "parquet", "--out"])
        .arg(&out)
        .assert()
        .success();
    out
}

#[test]
fn a_query_joins_the_views_tables() {
    if !have_duckdb("a_query_joins_the_views_tables") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tables = tables(dir.path());
    let sql = "SELECT gender, count(*) AS visits FROM visits v\n\
               JOIN patients p ON p.id = v.patient GROUP BY ALL ORDER BY gender; -- by gender";
    let r = result(&mut query(&tables, sql));
    assert_eq!(
        r["columns"],
        json!([{"name": "gender", "type": "VARCHAR"}, {"name": "visits", "type": "BIGINT"}])
    );
    assert_eq!(r["rows"], json!([["female", 3], ["male", 1]]));
    assert_eq!(r["row_count"], 2);
    assert_eq!(r["truncated"], false);
    assert!(r["elapsed_ms"].as_f64().unwrap() > 0.0, "{r}");

    // From stdin, with fewer rows than there are, and with none.
    let r = result(
        query(&tables, "-")
            .args(["--limit", "2"])
            .write_stdin("FROM visits ORDER BY id"),
    );
    assert_eq!(r["rows"], json!([["1", "a"], ["2", "a"]]));
    assert_eq!(r["truncated"], true);
    let r = result(&mut query(
        &tables,
        "SELECT id FROM patients WHERE gender = 'x'",
    ));
    assert_eq!(r["columns"][0]["name"], "id");
    assert_eq!(r["rows"], json!([]));

    let r = result(&mut query(
        &tables,
        "SELECT table_name, column_name FROM information_schema.columns \
         ORDER BY table_name, ordinal_position",
    ));
    assert_eq!(
        r["rows"],
        json!([
            ["patients", "id"],
            ["patients", "gender"],
            ["visits", "id"],
            ["visits", "patient"]
        ])
    );
}

#[test]
fn a_query_joins_the_tables_of_two_folders() {
    if !have_duckdb("a_query_joins_the_tables_of_two_folders") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let first = tables(dir.path());
    let second = dir.path().join("more");
    fs::create_dir_all(second.join("flat")).unwrap();
    fs::copy(
        first.join("patients.parquet"),
        second.join("people.parquet"),
    )
    .unwrap();
    fs::copy(
        first.join("visits.parquet"),
        second.join("flat/part-0.parquet"),
    )
    .unwrap();
    let both = |sql: &str| {
        let mut c = query(&first, sql);
        c.arg("--tables").arg(&second);
        c
    };
    let sql = "SELECT count(*) AS n FROM visits v JOIN people p ON p.id = v.patient \
               JOIN flat f ON f.id = v.id";
    assert_eq!(result(&mut both(sql))["rows"], json!([[4]]));

    // No table is hidden by another of its name, and no folder is ignored.
    fs::copy(
        first.join("visits.parquet"),
        second.join("Patients.parquet"),
    )
    .unwrap();
    both("SELECT 1")
        .assert()
        .code(2)
        .stderr(contains("are both the table"));
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    query(&first, "SELECT 1")
        .arg("--tables")
        .arg(&empty)
        .assert()
        .code(2)
        .stderr(contains("no Parquet tables here"));
}

#[test]
fn values_json_cannot_hold_are_strings() {
    if !have_duckdb("values_json_cannot_hold_are_strings") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tables = tables(dir.path());
    let r = result(&mut query(
        &tables,
        "SELECT 1 AS a, 2 AS a, 9007199254740993 AS big, 1.50::DECIMAL(9, 2) AS d, \
         'NaN'::DOUBLE AS nan, ['-inf'::DOUBLE] AS inf, 'say \"NaN\"' AS s, \
         DATE '2026-01-02' AS day, NULL AS none, {'k': true} AS o",
    ));
    assert_eq!(
        r["rows"][0],
        json!([
            1,
            2,
            9007199254740993_i64,
            "1.50",
            "NaN",
            ["-Infinity"],
            "say \"NaN\"",
            "2026-01-02",
            null,
            {"k": true}
        ])
    );
}

#[test]
fn an_error_has_duckdbs_message_and_position() {
    if !have_duckdb("an_error_has_duckdbs_message_and_position") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tables = tables(dir.path());
    let mut c = query(&tables, "SELECT id,\n  nope FROM patients");
    let e = error(&mut c);
    assert_eq!(e["type"], "Binder", "{e}");
    assert!(e["message"].as_str().unwrap().contains("nope"), "{e}");
    // duckdb before 2.0 gives no position in the query for this error, and
    // none is better than a wrong one.
    if !e["offset"].is_null() {
        assert_eq!(e["offset"], 13, "{e}");
        assert_eq!((&e["line"], &e["column"]), (&json!(2), &json!(3)), "{e}");
    }
    c.assert().stderr(contains("Binder error"));

    let e = error(query(&tables, "SELECT count(*) FROM range(1000000000) a, range(1000000) b WHERE a.range * b.range % 7 = 3").args(["--timeout", "1"]));
    assert_eq!(e["type"], "Timeout", "{e}");
}

/// Every file under `dir`, with its content.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push((path.clone(), fs::read(path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

#[test]
fn a_query_only_reads_and_only_the_tables() {
    if !have_duckdb("a_query_only_reads_and_only_the_tables") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let tables = tables(dir.path());
    let secret = dir.path().join("secret.csv");
    fs::write(&secret, "word\nhunter2\n").unwrap();
    let before = contents(dir.path());
    let at = tables.join("patients.parquet").display().to_string();
    let new = tables.join("new.parquet").display().to_string();
    let secret = secret.display().to_string();
    for sql in [
        format!("COPY (SELECT 1) TO '{at}'"),
        format!("COPY (SELECT 1) TO '{new}'"),
        format!("SELECT 1; COPY (SELECT 1) TO '{new}'"),
        format!("SELECT 1) LIMIT 1; COPY (SELECT 1) TO '{new}'; SELECT * FROM (SELECT 1"),
        format!("WITH x AS (COPY (SELECT 1) TO '{new}') SELECT 1"),
        format!("SELECT * FROM query('COPY (SELECT 1) TO ''{new}''')"),
        format!("SELECT 1\n;\n.output {new}\nSELECT 2;"),
        format!("ATTACH '{new}' AS other"),
        "DROP VIEW patients".to_string(),
        "SET enable_external_access = true".to_string(),
        format!("SELECT * FROM read_csv('{secret}')"),
        format!("SELECT * FROM '{secret}'"),
        format!("SELECT content FROM read_text('{at}/../../secret.csv')"),
        "SELECT * FROM glob('/*')".to_string(),
        "SELECT * FROM read_csv('https://example.org/x.csv')".to_string(),
        "SELECT getenv('PATH')".to_string(),
        String::new(),
    ] {
        let e = error(&mut query(&tables, &sql));
        assert!(!e.to_string().contains("hunter2"), "{sql}: {e}");
    }
    assert_eq!(contents(dir.path()), before);
}

#[test]
fn a_warehouses_partitioned_tables_are_read() {
    if !have_duckdb("a_warehouses_partitioned_tables_are_read") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let patients = tables(dir.path()).join("patients.parquet");
    // The folder's name is not a column of its tables.
    let parquet = dir.path().join("run=7/parquet");
    for part in ["people/country=SLE", "people/country=UGA", "Group"] {
        fs::create_dir_all(parquet.join(part)).unwrap();
        fs::copy(&patients, parquet.join(part).join("part-0.parquet")).unwrap();
    }
    fs::copy(&patients, parquet.join("plain.parquet")).unwrap();
    fs::create_dir(parquet.join("empty")).unwrap();
    fs::create_dir(parquet.join(".old")).unwrap();
    let r = result(&mut query(
        &parquet,
        "SELECT country, count(*) FROM people GROUP BY ALL ORDER BY ALL",
    ));
    assert_eq!(r["rows"], json!([["SLE", 3], ["UGA", 3]]));
    let r = result(&mut query(&parquet, "SELECT * FROM \"Group\", plain"));
    assert_eq!(r["columns"].as_array().unwrap().len(), 4, "{r}");
}

#[test]
fn what_is_missing_is_named() {
    let dir = tempfile::tempdir().unwrap();
    query(dir.path(), "SELECT 1")
        .args(["--duckdb", "no-such-duckdb"])
        .assert()
        .code(2)
        .stderr(contains("no-such-duckdb was not found"));
    if !have_duckdb("what_is_missing_is_named") {
        return;
    }
    query(&dir.path().join("none"), "SELECT 1")
        .assert()
        .code(2)
        .stderr(contains("none"));
    fs::create_dir(dir.path().join("parquet")).unwrap();
    query(dir.path(), "SELECT 1")
        .assert()
        .code(2)
        .stderr(contains("no Parquet tables here"))
        .stderr(contains("in its parquet folder"));
    fs::write(dir.path().join("broken.parquet"), "not Parquet").unwrap();
    query(dir.path(), "SELECT 1")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("could not open the tables"))
        .stderr(contains("broken.parquet"));
}
