// ABOUTME: The fhir-pipes command lines that need a server: export, check, and its list of types.
// ABOUTME: Also reads what an export recorded about the files it wrote.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::process::Call;
use crate::progress;
use crate::servers::{Kind, Server};
use crate::settings::typed_folder;

/// The types whose resources can be a patient's, besides Patient: the FHIR R4
/// Patient compartment, as fhir-pipes has it.
const OF_PATIENTS: &[&str] = &[
    "Account",
    "AdverseEvent",
    "AllergyIntolerance",
    "Appointment",
    "AppointmentResponse",
    "AuditEvent",
    "Basic",
    "BodyStructure",
    "CarePlan",
    "CareTeam",
    "ChargeItem",
    "Claim",
    "ClaimResponse",
    "ClinicalImpression",
    "Communication",
    "CommunicationRequest",
    "Composition",
    "Condition",
    "Consent",
    "Coverage",
    "CoverageEligibilityRequest",
    "CoverageEligibilityResponse",
    "DetectedIssue",
    "DeviceRequest",
    "DeviceUseStatement",
    "DiagnosticReport",
    "DocumentManifest",
    "DocumentReference",
    "Encounter",
    "EnrollmentRequest",
    "EpisodeOfCare",
    "ExplanationOfBenefit",
    "FamilyMemberHistory",
    "Flag",
    "Goal",
    "Group",
    "ImagingStudy",
    "Immunization",
    "ImmunizationEvaluation",
    "ImmunizationRecommendation",
    "Invoice",
    "List",
    "MeasureReport",
    "Media",
    "MedicationAdministration",
    "MedicationDispense",
    "MedicationRequest",
    "MedicationStatement",
    "MolecularSequence",
    "NutritionOrder",
    "Observation",
    "Person",
    "Procedure",
    "Provenance",
    "QuestionnaireResponse",
    "RelatedPerson",
    "RequestGroup",
    "ResearchSubject",
    "RiskAssessment",
    "Schedule",
    "ServiceRequest",
    "Specimen",
    "SupplyDelivery",
    "SupplyRequest",
    "VisionPrescription",
];

/// Which resources of each type to download. The default is all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    /// A date or an instant: the first time of last update to include.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// A date or an instant: the first time of last update to leave out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub patients: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl Filter {
    /// The filter for the text typed into the window, or what is wrong with
    /// it. Patients are separated by commas or spaces.
    pub fn from_fields(
        since: &str,
        until: &str,
        patients: &str,
        group: &str,
    ) -> Result<Filter, &'static str> {
        let typed = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
        let filter = Filter {
            since: typed(since),
            until: typed(until),
            patients: split_words(patients),
            group: typed(group),
        };
        if filter.is_all() {
            return Err("Enter a date, a patient or a group.");
        }
        let start = |text: &Option<String>| text.as_deref().map(start).transpose();
        let (since, until) = (start(&filter.since)?, start(&filter.until)?);
        if let (Some(since), Some(until)) = (since, until)
            && since >= until
        {
            return Err("“Updated from” must be earlier than “Updated before”.");
        }
        if !filter.patients.is_empty() && filter.group.is_some() {
            return Err("Enter patients or a group, not both.");
        }
        Ok(filter)
    }

    pub fn is_all(&self) -> bool {
        *self == Filter::default()
    }

    /// The types of `types` that cannot be exported with this filter, since
    /// their resources are not of a patient.
    fn does_not_fit(&self, types: &[String]) -> Vec<String> {
        if self.patients.is_empty() && self.group.is_none() {
            return Vec::new();
        }
        let fits = |t: &str| t == "Patient" || OF_PATIENTS.contains(&t);
        types.iter().filter(|t| !fits(t)).cloned().collect()
    }

    /// Such as `updated from 2026-01-01, 2 patients`; empty for everything.
    /// It does not name the patients.
    pub fn note(&self) -> String {
        let parts = [
            self.since.as_ref().map(|t| format!("updated from {t}")),
            self.until.as_ref().map(|t| format!("updated before {t}")),
            match self.patients.len() {
                0 => None,
                1 => Some("1 patient".to_string()),
                n => Some(format!("{n} patients")),
            },
            self.group.as_ref().map(|id| format!("group {id}")),
        ];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    fn args(&self) -> Vec<OsString> {
        let since = self.since.iter().map(|t| ("--since", t));
        let until = self.until.iter().map(|t| ("--until", t));
        let group = self.group.iter().map(|id| ("--group", id));
        since
            .chain(until)
            .chain(group)
            // As one argument, so that a value cannot be read as an option.
            .map(|(flag, value)| format!("{flag}={value}").into())
            .collect()
    }
}

/// The instant that a date, at its start in UTC, or a typed instant is.
fn start(text: &str) -> Result<Timestamp, &'static str> {
    let instant = match text.parse::<Date>() {
        Ok(_) if text.len() == 10 => format!("{text}T00:00:00Z"),
        _ => text.to_string(),
    };
    instant
        .parse()
        .map_err(|_| "Enter dates such as 2026-01-31, or times such as 2026-01-31T09:00:00Z.")
}

/// What the window asks to have downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub server: Server,
    pub types: Vec<String>,
    pub out: PathBuf,
    pub incremental: bool,
    pub filter: Filter,
    /// Use a Bulk Data `$export` in place of searches.
    pub bulk: bool,
}

impl Export {
    /// The export for the text typed into the window, or what is missing
    /// from it. Types are separated by commas or spaces. Give `incremental`
    /// or a filter, not both.
    pub fn from_fields(
        server: Option<&Server>,
        types: &str,
        out: &str,
        incremental: bool,
        filter: Filter,
    ) -> Result<Export, &'static str> {
        let out = out.trim();
        let types = split_types(types);
        let Some(server) = server else {
            return Err("Add a server first.");
        };
        if types.is_empty() {
            return Err("Enter at least one resource type, such as Patient.");
        }
        if out.is_empty() {
            return Err("Choose an output folder.");
        }
        if server.kind == Kind::HapiDatabase && !filter.is_all() {
            return Err("Dates, patients and groups do not work with a HAPI FHIR database.");
        }
        Ok(Export {
            server: server.clone(),
            types,
            out: typed_folder(out),
            incremental,
            filter,
            bulk: false,
        })
    }

    /// The export with a Bulk Data `$export`, or why its server cannot do it.
    /// A HAPI database has none and is read as before.
    pub fn in_bulk(self) -> Result<Export, &'static str> {
        let filter = &self.filter;
        if self.server.kind == Kind::Medplum
            && (filter.until.is_some() || !filter.patients.is_empty())
        {
            return Err(
                "In a bulk export, Medplum supports “Updated from” and a Group, but not \
                        “Updated before” or patients.",
            );
        }
        let bulk = self.server.kind.bulk_export().is_some();
        Ok(Export { bulk, ..self })
    }

    /// The types that cannot be exported with the filter. In bulk, the server
    /// decides which resources belong to a group, of any type.
    pub fn misfits(&self) -> Vec<String> {
        if self.bulk && self.filter.group.is_some() {
            return Vec::new();
        }
        self.filter.does_not_fit(&self.types)
    }

    /// The command for this export, signing in with `secret`.
    pub fn call(&self, secret: Option<&str>) -> Call {
        let mut args = server_args("export", &self.server);
        for t in &self.types {
            args.push("--type".into());
            args.push(t.into());
        }
        args.push("--out".into());
        args.push(self.out.clone().into());
        if self.incremental {
            args.push("--incremental".into());
        }
        if self.bulk {
            args.push("--bulk".into());
        }
        args.extend(self.filter.args());
        args.extend(progress::args());
        let mut env = self.server.env(secret);
        if !self.filter.patients.is_empty() {
            // Not arguments, which other users of the Mac can list.
            env.push(("FHIR_PIPES_PATIENTS", self.filter.patients.join(",")));
        }
        Call::new(args, env)
    }
}

/// The command that tests the connection to `server`.
pub fn check(server: &Server, secret: Option<&str>) -> Call {
    Call::new(server_args("check", server), server.env(secret))
}

/// The command that lists the resource types of `server` and how many of
/// each it has, as one JSON object per line.
pub fn list_types(server: &Server, secret: Option<&str>) -> Call {
    let mut args = server_args("check", server);
    args.extend(["--list-types", "--json"].map(OsString::from));
    Call::new(args, server.env(secret))
}

/// The resource types in typed text, separated by commas or spaces.
pub fn split_types(text: &str) -> Vec<String> {
    split_words(text)
}

/// The words in `text`, separated by commas or spaces, each once.
fn split_words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in text.split(|c: char| c == ',' || c.is_whitespace()) {
        if !word.is_empty() && !words.iter().any(|seen| seen == word) {
            words.push(word.to_string());
        }
    }
    words
}

/// The part of an export folder's `.export-state.json` this app reads.
#[derive(Deserialize)]
struct State {
    #[serde(default)]
    types: BTreeMap<String, TypeState>,
    /// The ones read from a HAPI server's database.
    #[serde(default)]
    hapi_db: BTreeMap<String, TypeState>,
}

#[derive(Deserialize)]
struct TypeState {
    count: u64,
    completed_at: Timestamp,
}

/// How many resources each file in `out` has, for the types an export that
/// began at `started` finished. Empty when it recorded nothing.
pub fn counts(out: &Path, started: Timestamp) -> BTreeMap<String, u64> {
    let state = std::fs::read(out.join(".export-state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok());
    state
        .into_iter()
        .flat_map(|s| s.types.into_iter().chain(s.hapi_db))
        // It is recorded in whole seconds.
        .filter(|(_, t)| t.completed_at.as_second() >= started.as_second())
        .map(|(name, t)| (name, t.count))
        .collect()
}

fn server_args(command: &str, server: &Server) -> Vec<OsString> {
    if server.kind == Kind::HapiDatabase {
        return vec![command.into(), "--hapi-db".into()];
    }
    [
        command,
        "--server",
        &server.url,
        "--server-kind",
        server.kind.flag(),
    ]
    .map(OsString::from)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};
    use crate::servers::SignIn;

    fn server() -> Server {
        Server {
            url: "https://example.org/fhir".into(),
            sign_in: SignIn::Token,
            ..Server::default()
        }
    }

    /// The arguments `call` gives the program.
    fn arguments(call: &Call) -> String {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"printf '%s\n' "$@""#);
        let (_run, events) = call.start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        lines.join(" ")
    }

    #[test]
    fn missing_fields_are_named() {
        let server = server();
        let missing = |s, t, o| Export::from_fields(s, t, o, false, Filter::default()).unwrap_err();
        assert!(missing(None, "Patient", "/tmp/x").contains("server"));
        assert!(missing(Some(&server), " , ", "/tmp/x").contains("resource type"));
        assert!(missing(Some(&server), "Patient", "").contains("folder"));
    }

    #[test]
    fn the_program_gets_the_export_as_arguments() {
        let types = "Patient, Encounter\nObservation Patient";
        let export =
            Export::from_fields(Some(&server()), types, "/data/raw", true, Filter::default())
                .unwrap();
        assert_eq!(
            arguments(&export.call(Some("s3cret"))),
            "export --server https://example.org/fhir --server-kind generic --type Patient --type Encounter \
             --type Observation --out /data/raw --incremental --progress json"
        );
        assert_eq!(
            arguments(&check(&server(), None)),
            "check --server https://example.org/fhir --server-kind generic"
        );
        assert_eq!(
            arguments(&list_types(&server(), None)),
            "check --server https://example.org/fhir --server-kind generic --list-types --json"
        );
        let database = Server {
            kind: Kind::HapiDatabase,
            sign_in: SignIn::ConnectionString,
            ..Server::default()
        };
        assert_eq!(arguments(&check(&database, None)), "check --hapi-db");
        let group = Filter::from_fields("", "", "", "g1").unwrap();
        assert!(Export::from_fields(Some(&database), "Patient", "/x", false, group).is_err());
    }

    #[test]
    fn a_filter_is_checked_and_passed_on() {
        let filter = Filter::from_fields(" 2026-01-01 ", "2026-02-01T00:00:00Z", "p1, p2 p1", "");
        let filter = filter.unwrap();
        assert_eq!(
            filter.note(),
            "updated from 2026-01-01, updated before 2026-02-01T00:00:00Z, 2 patients"
        );
        let export = Export::from_fields(Some(&server()), "Patient", "/x", false, filter).unwrap();
        let given = arguments(&export.call(None));
        assert!(
            given.contains("--out /x --since=2026-01-01 --until=2026-02-01T00:00:00Z --progress"),
            "{given}"
        );
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"echo "$FHIR_PIPES_PATIENTS""#);
        let (_run, events) = export.call(None).start(&program).unwrap();
        assert_eq!(collect(&events).0, ["p1,p2"]);
        let wrong = |since, until, patients, group| {
            Filter::from_fields(since, until, patients, group).unwrap_err()
        };
        assert!(wrong("", " ", ",", "").contains("Enter a date, a patient or a group"));
        assert!(wrong("31/01/2026", "", "", "").contains("2026-01-31"));
        assert!(wrong("2026-02-30", "", "", "").contains("2026-01-31"));
        assert!(wrong("2026-02-01", "2026-02-01", "", "").contains("earlier"));
        assert!(wrong("", "", "p1", "g1").contains("not both"));
    }

    #[test]
    fn a_patient_filter_names_the_types_it_does_not_fit() {
        let types = split_types("Patient, Organization, Encounter, Location");
        let misfits = |filter: Filter| filter.does_not_fit(&types).join(" ");
        let filter = |since, patients, group| Filter::from_fields(since, "", patients, group);
        assert_eq!(misfits(filter("2026-01-01", "", "").unwrap()), "");
        for limited in [filter("", "p1", ""), filter("", "", "g1")] {
            assert_eq!(misfits(limited.unwrap()), "Organization Location");
        }
    }

    #[test]
    fn a_bulk_export_is_asked_for_where_it_works() {
        let of = |kind, since, until, patients, group| {
            let server = Server { kind, ..server() };
            let filter = Filter::from_fields(since, until, patients, group).unwrap_or_default();
            let types = "Patient Location";
            let export = Export::from_fields(Some(&server), types, "/x", false, filter).unwrap();
            export.in_bulk()
        };
        let group = of(Kind::Medplum, "2026-01-01", "", "", "g1").unwrap();
        assert!(group.misfits().is_empty());
        assert!(arguments(&group.call(None)).contains(" --bulk "));
        assert!(of(Kind::Medplum, "", "2026-01-01", "", "").is_err());
        assert!(of(Kind::Medplum, "", "", "p1", "").is_err());
        let patient = of(Kind::Hapi, "", "", "p1", "").unwrap();
        assert_eq!(patient.misfits(), ["Location"]);
        assert!(!of(Kind::HapiDatabase, "", "", "", "").unwrap().bulk);
    }

    /// fhir-pipes refuses the types that are not in its own list.
    #[test]
    fn the_types_of_patients_are_those_of_fhir_pipes() {
        let source = include_str!("../../../src/export/filter.rs");
        let (_, list) = source.split_once("const COMPARTMENT").unwrap();
        let (list, _) = list.split_once("\n];").unwrap();
        // Types begin with a capital letter; search parameters do not.
        let theirs: Vec<&str> = list
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|word| word.starts_with(char::is_uppercase))
            .collect();
        assert_eq!(OF_PATIENTS, theirs);
    }

    #[test]
    fn only_the_counts_of_this_export_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let started: Timestamp = "2026-12-24T10:00:00.7Z".parse().unwrap();
        assert!(counts(dir.path(), started).is_empty());
        let state = r#"{"server": "https://example.org/fhir", "types": {
            "Encounter": {"count": 5, "completed_at": "2026-12-23T09:00:00Z", "fhir_pipes_version": "0.8.0"},
            "Patient": {"count": 2, "completed_at": "2026-12-24T10:00:00Z", "fhir_pipes_version": "0.8.0"}}}"#;
        std::fs::write(dir.path().join(".export-state.json"), state).unwrap();
        assert_eq!(
            counts(dir.path(), started),
            BTreeMap::from([("Patient".to_string(), 2)])
        );
        let state = r#"{"server": "hapi-db:db/hapi/public", "hapi_db": {
            "Task": {"count": 3, "completed_at": "2026-12-24T10:00:02Z", "fhir_pipes_version": "0.8.0"}}}"#;
        std::fs::write(dir.path().join(".export-state.json"), state).unwrap();
        assert_eq!(
            counts(dir.path(), started),
            BTreeMap::from([("Task".to_string(), 3)])
        );
    }
}
