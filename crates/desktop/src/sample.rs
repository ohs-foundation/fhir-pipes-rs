// ABOUTME: Sample data to try the app with: invented patients of a clinic, and a saved query about them.
// ABOUTME: It is made here from a fixed list of numbers, so it is the same each time and nothing is downloaded.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::queries;
use crate::settings;
use crate::views::Library;

/// What the lists of exports call it.
pub const NAME: &str = "Sample data";

const PATIENTS: usize = 60;

const QUERY_NAME: &str = "SampleBloodPressure";
const QUERY: &str = "\
-- The patients with each condition, and their average systolic blood pressure.
SELECT
  c.condition,
  count(DISTINCT c.patient_id) AS patients,
  round(avg(o.value_number))::INTEGER AS average_systolic
FROM conditions c
JOIN observations o ON o.patient_id = c.patient_id
WHERE o.observation_code = '8480-6'
GROUP BY c.condition
ORDER BY patients DESC, c.condition
";

const GIVEN: [(&str, &str); 16] = [
    ("Amina", "female"),
    ("Brian", "male"),
    ("Chidi", "male"),
    ("Dalia", "female"),
    ("Elena", "female"),
    ("Farid", "male"),
    ("Grace", "female"),
    ("Hugo", "male"),
    ("Imani", "female"),
    ("Jonas", "male"),
    ("Kavya", "female"),
    ("Luis", "male"),
    ("Mei", "female"),
    ("Noah", "male"),
    ("Oluchi", "female"),
    ("Pavel", "male"),
];
const FAMILY: [&str; 11] = [
    "Example",
    "Sample",
    "Tester",
    "Demo",
    "Mockford",
    "Placeholder",
    "Invented",
    "Fictional",
    "Madeup",
    "Trial",
    "Pretend",
];
const CITIES: [&str; 4] = ["Riverton", "Hillview", "Lakeside", "Greenfield"];

const ICD_10_CM: &str = "http://hl7.org/fhir/sid/icd-10-cm";
const LOINC: &str = "http://loinc.org";
const CVX: &str = "http://hl7.org/fhir/sid/cvx";
const RXNORM: &str = "http://www.nlm.nih.gov/research/umls/rxnorm";
const UCUM: &str = "http://unitsofmeasure.org";

const HYPERTENSION: usize = 0;
const DIABETES: usize = 1;
/// The code and name of each, and how many patients in a hundred have it.
const CONDITIONS: [(&str, &str, u32); 5] = [
    ("I10", "Hypertension", 35),
    ("E11.9", "Type 2 diabetes", 20),
    ("J45.909", "Asthma", 12),
    ("J06.9", "Upper respiratory infection", 30),
    ("M54.50", "Low back pain", 15),
];

/// Numbers that look random and are the same each time.
struct Numbers(u32);

impl Numbers {
    /// One from 0 up to, and without, `below`.
    fn next(&mut self, below: u32) -> u32 {
        // The constants of Numerical Recipes. The high bits are the better.
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % below
    }

    fn chance(&mut self, in_a_hundred: u32) -> bool {
        self.next(100) < in_a_hundred
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.next(all.len() as u32) as usize]
    }
}

fn concept(system: &str, code: &str, text: &str) -> Value {
    json!({"coding": [{"system": system, "code": code, "display": text}], "text": text})
}

/// A resource that says it is for tests.
fn resource(resource_type: &str, id: &str, fields: Value) -> Value {
    let mut whole = json!({
        "resourceType": resource_type,
        "id": id,
        "meta": {"tag": [{
            "system": "http://terminology.hl7.org/CodeSystem/v3-ActReason",
            "code": "HTEST",
            "display": "test health data",
        }]},
    });
    if let (Some(whole), Value::Object(fields)) = (whole.as_object_mut(), fields) {
        whole.extend(fields);
    }
    whole
}

/// The resources of each type.
fn resources() -> [(&'static str, Vec<Value>); 6] {
    let mut n = Numbers(20_250_101);
    let (mut patients, mut encounters, mut conditions) = (Vec::new(), Vec::new(), Vec::new());
    let (mut observations, mut medications, mut immunizations) =
        (Vec::new(), Vec::new(), Vec::new());
    for i in 1..=PATIENTS {
        let patient = format!("sample-patient-{i}");
        let subject = json!({"reference": format!("Patient/{patient}")});
        let (given, gender) = n.one_of(&GIVEN);
        let born = 1940 + n.next(70);
        patients.push(resource(
            "Patient",
            &patient,
            json!({
                "name": [{"family": n.one_of(&FAMILY), "given": [given]}],
                "gender": gender,
                "birthDate": format!("{born}-{:02}-{:02}", 1 + n.next(12), 1 + n.next(28)),
                "address": [{"city": n.one_of(&CITIES), "country": "Sampleland"}],
            }),
        ));

        let mut has = CONDITIONS.map(|(_, _, share)| n.chance(share));
        // Someone who comes to a clinic has a reason to.
        if !has.contains(&true) {
            has[3] = true;
        }
        let visits = 2 + n.next(4);
        for visit in 1..=visits {
            let encounter = format!("sample-encounter-{i}-{visit}");
            let day = format!("2025-{:02}-{:02}", visit * 2, 1 + n.next(28));
            let hour = 8 + n.next(8);
            let start = format!("{day}T{hour:02}:00:00Z");
            let seen_in = json!({"reference": format!("Encounter/{encounter}")});
            encounters.push(resource(
                "Encounter",
                &encounter,
                json!({
                    "status": "finished",
                    "class": {
                        "system": "http://terminology.hl7.org/CodeSystem/v3-ActCode",
                        "code": "AMB",
                        "display": "ambulatory",
                    },
                    "type": [{"text": "Clinic visit"}],
                    "subject": subject,
                    "period": {"start": start, "end": format!("{day}T{hour:02}:30:00Z")},
                }),
            ));

            let mut measure = |code: &str, name: &str, value: Value, unit: &str, ucum: &str| {
                observations.push(resource(
                    "Observation",
                    &format!("sample-observation-{}", observations.len() + 1),
                    json!({
                        "status": "final",
                        "code": concept(LOINC, code, name),
                        "subject": subject,
                        "encounter": seen_in,
                        "effectiveDateTime": start,
                        "valueQuantity":
                            {"value": value, "unit": unit, "system": UCUM, "code": ucum},
                    }),
                ));
            };
            let raised = if has[HYPERTENSION] { 25 } else { 0 };
            let systolic = 108 + raised + n.next(24);
            let diastolic = 66 + raised / 2 + n.next(14);
            let pressure = |value| (value, "mmHg", "mm[Hg]");
            let (value, unit, ucum) = pressure(json!(systolic));
            measure("8480-6", "Systolic blood pressure", value, unit, ucum);
            let (value, unit, ucum) = pressure(json!(diastolic));
            measure("8462-4", "Diastolic blood pressure", value, unit, ucum);
            measure("29463-7", "Body weight", json!(50 + n.next(45)), "kg", "kg");
            if has[DIABETES] {
                let tenths = 65 + n.next(30);
                let percent = json!(f64::from(tenths) / 10.0);
                measure("4548-4", "Hemoglobin A1c", percent, "%", "%");
            }

            // What a patient has is found at the first visit.
            if visit > 1 {
                continue;
            }
            for ((code, name, _), _) in CONDITIONS.iter().zip(has).filter(|(_, has)| *has) {
                conditions.push(resource(
                    "Condition",
                    &format!("sample-condition-{}", conditions.len() + 1),
                    json!({
                        "clinicalStatus": {"coding": [{
                            "system": "http://terminology.hl7.org/CodeSystem/condition-clinical",
                            "code": "active",
                        }]},
                        "code": concept(ICD_10_CM, code, name),
                        "subject": subject,
                        "encounter": seen_in,
                        "onsetDateTime": day,
                        "recordedDate": start,
                    }),
                ));
            }
            for (needed, code, name) in [
                (HYPERTENSION, "197361", "amlodipine 5 MG Oral Tablet"),
                (
                    DIABETES,
                    "861007",
                    "metformin hydrochloride 500 MG Oral Tablet",
                ),
            ] {
                if has[needed] {
                    medications.push(resource(
                        "MedicationRequest",
                        &format!("sample-medication-request-{}", medications.len() + 1),
                        json!({
                            "status": "active",
                            "intent": "order",
                            "medicationCodeableConcept": concept(RXNORM, code, name),
                            "subject": subject,
                            "encounter": seen_in,
                            "authoredOn": start,
                        }),
                    ));
                }
            }
            if n.chance(50) {
                immunizations.push(resource(
                    "Immunization",
                    &format!("sample-immunization-{}", immunizations.len() + 1),
                    json!({
                        "status": "completed",
                        "vaccineCode": concept(CVX, "88", "influenza, unspecified formulation"),
                        "patient": subject,
                        "encounter": seen_in,
                        "occurrenceDateTime": start,
                    }),
                ));
            }
        }
    }
    [
        ("Encounter", encounters),
        ("Condition", conditions),
        ("Observation", observations),
        ("MedicationRequest", medications),
        ("Immunization", immunizations),
        ("Patient", patients),
    ]
}

/// Where the sample is, when it was added.
pub fn folder(settings: &Path) -> PathBuf {
    settings.join("sample-data")
}

pub fn is_there(settings: &Path) -> bool {
    // It is written last.
    folder(settings).join("Patient.ndjson").is_file()
}

/// The sample's query, when it is saved.
pub fn query(settings: &Path) -> Option<queries::Saved> {
    let path = query_file(settings);
    let sql = std::fs::read_to_string(&path).ok()?;
    Some(queries::Saved { path, sql })
}

fn query_file(settings: &Path) -> PathBuf {
    queries::own_folder(settings).join(format!("{QUERY_NAME}.sql"))
}

/// Writes the files, as an export has them, and the query. A query that the
/// person changed stays as it is.
pub fn add(settings: &Path) -> Result<(), String> {
    for (resource_type, resources) in resources() {
        let lines: String = resources.iter().map(|r| format!("{r}\n")).collect();
        let file = folder(settings).join(format!("{resource_type}.ndjson"));
        settings::write_text(&file, &lines)?;
    }
    if query(settings).is_none() {
        let views = Library::of(settings).views;
        let read = BTreeSet::from(["conditions".to_string(), "observations".to_string()]);
        queries::save(&query_file(settings), QUERY, &views, &[], Some(&read))?;
    }
    Ok(())
}

/// Removes the sample's folder, with any tables that were made in it, and
/// the query unless the person changed it.
pub fn remove(settings: &Path) -> Result<(), String> {
    let gone = |result: std::io::Result<()>| match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Could not remove the sample data: {e}"))
        }
        _ => Ok(()),
    };
    if query(settings).is_some_and(|query| query.sql == QUERY) {
        let file = query_file(settings);
        gone(std::fs::remove_file(&file))?;
        gone(std::fs::remove_file(file.with_extension("toml")))?;
    }
    gone(std::fs::remove_dir_all(folder(settings)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::types_in;

    #[test]
    fn it_is_the_same_each_time_and_every_reference_is_there() {
        let made = resources();
        assert_eq!(made, resources());
        let all: Vec<&Value> = made.iter().flat_map(|(_, all)| all).collect();
        assert!((800..2000).contains(&all.len()), "{}", all.len());
        let ids: BTreeSet<String> = all
            .iter()
            .map(|r| {
                let text = |name: &str| r[name].as_str().unwrap().to_string();
                format!("{}/{}", text("resourceType"), text("id"))
            })
            .collect();
        assert_eq!(ids.len(), all.len());
        for resource in all {
            assert_eq!(resource["meta"]["tag"][0]["code"], "HTEST");
            for name in ["subject", "patient", "encounter"] {
                if let Some(to) = resource[name]["reference"].as_str() {
                    assert!(ids.contains(to), "{to}");
                }
            }
        }
    }

    #[test]
    fn it_is_added_and_removed_but_not_a_query_that_was_changed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path();
        remove(settings).unwrap();
        assert!(!is_there(settings));
        add(settings).unwrap();
        assert!(is_there(settings));
        assert_eq!(types_in(&folder(settings)).unwrap().len(), 6);
        assert_eq!(query(settings).unwrap().sql, QUERY);
        remove(settings).unwrap();
        assert!(!folder(settings).exists() && query(settings).is_none());
        assert!(!query_file(settings).with_extension("toml").exists());

        add(settings).unwrap();
        std::fs::write(query_file(settings), "SELECT 1").unwrap();
        add(settings).unwrap();
        remove(settings).unwrap();
        assert_eq!(query(settings).unwrap().sql, "SELECT 1");
        assert!(!is_there(settings));
    }
}
