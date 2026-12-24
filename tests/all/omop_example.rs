//! The FHIR to OMOP package in examples/omop, run by `refresh` over its
//! sample. The sample vocabulary is invented: no OHDSI content is in this
//! repository. Its concept ids are 2,000,000,000 and up, the range OMOP
//! leaves to local concepts; the tests drop the first digits.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};

use common::cmd;
use common::libraries::{duckdb_value, have_duckdb};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/omop")
}

/// Build the package's Libraries and refresh over its sample. Returns the
/// directory holding `data/`.
fn refreshed() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sample = example().join("tests/sample");
    let config = root.join("fhir-pipes.toml");
    let text = fs::read_to_string(example().join("fhir-pipes.toml")).unwrap();
    fs::write(
        &config,
        text.replace("out/warehouse", "data")
            .replace(
                "\"views\"",
                &format!("'{}'", example().join("views").display()),
            )
            .replace("out/libraries", "libraries"),
    )
    .unwrap();
    assert_cmd::Command::cargo_bin("fhir-pipes")
        .unwrap()
        .args(["libraries", "build"])
        .arg(example().join("libraries"))
        .arg("--out")
        .arg(root.join("libraries"))
        .assert()
        .success();
    cmd(&config)
        .env("OMOP_VOCABULARY", sample.join("vocabulary"))
        .env("OMOP_CODE_MAPS", sample.join("code-maps"))
        .arg("--input")
        .arg(sample.join("in"))
        .assert()
        .success();
    dir
}

/// The rows of a query, one per line, `|` between columns, nothing for a null
/// (some versions of duckdb write NULL).
fn query(root: &Path, sql: &str) -> Vec<String> {
    let sql = sql
        .replace("{", "'data/parquet/")
        .replace("}", "/part-0.parquet'");
    duckdb_value(root, &sql)
        .lines()
        .map(|l| l.trim_end_matches('\r').replace("NULL", ""))
        .collect()
}

#[test]
fn the_omop_example_writes_the_cdm_tables() {
    if !have_duckdb("the_omop_example_writes_the_cdm_tables") {
        return;
    }
    let dir = refreshed();
    let root = dir.path();

    // The event id of a source resource, to name rows by.
    let named = |table: &str, id: &str, columns: &str| {
        query(
            root,
            &format!(
                "SELECT e.id, {columns} FROM {{{table}}} AS t JOIN {{etl_event}} AS e \
                 ON e.event_id = t.{id} ORDER BY e.id, e.component_index, e.concept_id"
            ),
        )
    };

    // c1 has an ICD-10 and a SNOMED code, c3 a code with two Standard
    // concepts, c5 a guideline's code mapped to ICD-10 by a code map, c14 a
    // code the vocabulary reused, c16 a guideline's code with an equivalent
    // ICD-10 code and a wider SNOMED one. c6, c13 and c15 have no concept.
    assert_eq!(
        named(
            "condition_occurrence",
            "condition_occurrence_id",
            "t.condition_concept_id % 2000000000, t.condition_source_concept_id % 2000000000, \
             t.condition_source_value"
        ),
        [
            "c1|1|1|T-MALARIA",
            "c13|0|0|fever",
            "c14|1|15|X-REUSED",
            "c15|0|0|G-NARROWER",
            "c16|1|0|G-BOTH",
            "c2|1|11|X-MALARIA",
            "c3|1|12|X-TWO",
            "c3|2|12|X-TWO",
            "c5|1|0|G-MALARIA",
            "c6|0|0|G-UNMAPPED",
        ]
    );
    // The date as written, the time in UTC.
    assert_eq!(
        query(
            root,
            "SELECT DISTINCT condition_start_date, condition_start_datetime \
             FROM {condition_occurrence} ORDER BY ALL"
        ),
        ["2024-03-15|2024-03-16 04:30:00", "2024-03-15|"]
    );
    // By domain: a history code is an observation with its value, a refuted
    // diagnosis is not a condition.
    assert_eq!(
        named(
            "observation",
            "observation_id",
            "t.observation_concept_id % 2000000000, t.value_as_concept_id % 2000000000, \
             t.qualifier_source_value"
        ),
        ["c4|3|1|", "c7|1||refuted", "o3|25|4|"]
    );
    assert_eq!(
        named(
            "device_exposure",
            "device_exposure_id",
            "t.device_concept_id % 2000000000"
        ),
        ["r1|5"]
    );
    // Blood pressure is its two components.
    assert_eq!(
        named(
            "measurement",
            "measurement_id",
            "t.measurement_concept_id % 2000000000, t.operator_concept_id % 2000000000, \
             t.value_as_number, t.unit_concept_id % 2000000000, t.range_low, t.value_source_value, \
             t.measurement_date, t.visit_occurrence_id IS NOT NULL"
        ),
        [
            "o1|22||120.0|31||120|2024-03-15|true",
            "o1|23||80.0|31||80|2024-03-15|true",
            "o2|24|71|7.5|32|12.0|<7.5|2024-03-01|false",
        ]
    );
    assert_eq!(
        named(
            "drug_exposure",
            "drug_exposure_id",
            "t.drug_concept_id % 2000000000, t.drug_type_concept_id % 2000000000, t.quantity, \
             t.sig, t.lot_number"
        ),
        [
            "i1|51|62|||LOT1",
            "q1|42|61|24.0||",
            "s1|42|63||once a day|"
        ]
    );
    assert_eq!(
        query(
            root,
            "SELECT gender_concept_id, year_of_birth, month_of_birth, day_of_birth, death_date \
             FROM {person} LEFT JOIN {death} USING (person_id) ORDER BY year_of_birth"
        ),
        ["8507|1950|1|2|2024-04-01", "8532|1990|5||"]
    );
    assert_eq!(
        query(
            root,
            "SELECT visit_concept_id, visit_type_concept_id, visit_start_date, \
             visit_end_date > '2024-05-01' FROM {visit_occurrence} ORDER BY ALL"
        ),
        ["9201|32220|2024-05-01|true", "9202|32817|2024-03-15|false"]
    );
    assert_eq!(
        query(
            root,
            "SELECT cdm_version, vocabulary_version FROM {cdm_source}"
        ),
        ["5.4|example 1"]
    );
}

#[test]
fn the_omop_example_counts_what_it_leaves_out() {
    if !have_duckdb("the_omop_example_counts_what_it_leaves_out") {
        return;
    }
    let dir = refreshed();
    let root = dir.path();
    assert_eq!(
        query(root, "SELECT resource_type, reason, n FROM {etl_exclusion}"),
        [
            "Condition|modifier extension|1",
            "Condition|no date|1",
            "Condition|patient has no person row|1",
            "Condition|patient not found|1",
            "Condition|verificationStatus entered-in-error|1",
            "Encounter|no date|1",
            "Encounter|status planned|1",
            "Immunization|status not-done|1",
            "MedicationRequest|intent proposal|1",
            "Observation|data absent reason|1",
            "Observation|status cancelled|1",
            "Observation|values only in components|1",
            "Patient|no birth date|1",
            "Procedure|status not-done|1",
        ]
    );
    assert_eq!(
        query(root, "SELECT code, source_value, n FROM {etl_unmapped}"),
        [
            "G-NARROWER|G-NARROWER|1",
            "G-UNMAPPED|G-UNMAPPED|1",
            "|fever|1"
        ]
    );
}
