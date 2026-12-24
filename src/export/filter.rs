//! `export` with `--since`, `--until`, `--patient` or `--group`: which
//! resources it asks for, and the searches that find them.
//!
//! The dates become `_lastUpdated` parameters. A patient's resources are the
//! ones in the FHIR R4 Patient compartment. Few servers have compartment
//! search, so each search parameter that puts a type in the compartment is
//! searched on its own, for some patients at a time, and what is found twice
//! is written once. A group is its members, read from the Group.
//!
//! FHIR lets a server ignore a search parameter it does not know, and answer
//! with everything. That would give the wrong patients' data, so every
//! resource is checked against the filter, and one that should not be there
//! fails the run.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::cli::ExportArgs;
use crate::error::{PipesError, Result};
use crate::extract::page::{ServerKind, server_url};
use crate::fhir::group::is_valid_id;
use crate::fhir::ndjson::NdjsonReader;
use crate::http::FhirClient;
use crate::progress::{self, Kind, Progress};
use crate::report::Report;
use crate::snapshot::instant::{format_utc, parse_instant};

use super::{changes, download_all, ndjson_path, tmp_path};

/// The patients of one search take up to this much of its URL. Servers and
/// proxies commonly refuse a URL over 8 KB.
const PATIENTS_LEN: usize = 2000;

/// How much later than this machine's clock a server's may be.
const CLOCK_SLACK: Duration = Duration::from_secs(300);

/// The search parameters that put each type in the Patient compartment
/// (<https://hl7.org/fhir/R4/compartmentdefinition-patient.html>). Patient is
/// not here: a patient's own resource is found by its id.
const COMPARTMENT: &[(&str, &[&str])] = &[
    ("Account", &["subject"]),
    ("AdverseEvent", &["subject"]),
    ("AllergyIntolerance", &["patient", "recorder", "asserter"]),
    ("Appointment", &["actor"]),
    ("AppointmentResponse", &["actor"]),
    ("AuditEvent", &["patient"]),
    ("Basic", &["patient", "author"]),
    ("BodyStructure", &["patient"]),
    ("CarePlan", &["patient", "performer"]),
    ("CareTeam", &["patient", "participant"]),
    ("ChargeItem", &["subject"]),
    ("Claim", &["patient", "payee"]),
    ("ClaimResponse", &["patient"]),
    ("ClinicalImpression", &["subject"]),
    ("Communication", &["subject", "sender", "recipient"]),
    (
        "CommunicationRequest",
        &["subject", "sender", "recipient", "requester"],
    ),
    ("Composition", &["subject", "author", "attester"]),
    ("Condition", &["patient", "asserter"]),
    ("Consent", &["patient"]),
    (
        "Coverage",
        &["policy-holder", "subscriber", "beneficiary", "payor"],
    ),
    ("CoverageEligibilityRequest", &["patient"]),
    ("CoverageEligibilityResponse", &["patient"]),
    ("DetectedIssue", &["patient"]),
    ("DeviceRequest", &["subject", "performer"]),
    ("DeviceUseStatement", &["subject"]),
    ("DiagnosticReport", &["subject"]),
    ("DocumentManifest", &["subject", "author", "recipient"]),
    ("DocumentReference", &["subject", "author"]),
    ("Encounter", &["patient"]),
    ("EnrollmentRequest", &["subject"]),
    ("EpisodeOfCare", &["patient"]),
    ("ExplanationOfBenefit", &["patient", "payee"]),
    ("FamilyMemberHistory", &["patient"]),
    ("Flag", &["patient"]),
    ("Goal", &["patient"]),
    ("Group", &["member"]),
    ("ImagingStudy", &["patient"]),
    ("Immunization", &["patient"]),
    ("ImmunizationEvaluation", &["patient"]),
    ("ImmunizationRecommendation", &["patient"]),
    ("Invoice", &["subject", "patient", "recipient"]),
    ("List", &["subject", "source"]),
    ("MeasureReport", &["patient"]),
    ("Media", &["subject"]),
    (
        "MedicationAdministration",
        &["patient", "performer", "subject"],
    ),
    ("MedicationDispense", &["subject", "patient", "receiver"]),
    ("MedicationRequest", &["subject"]),
    ("MedicationStatement", &["subject"]),
    ("MolecularSequence", &["patient"]),
    ("NutritionOrder", &["patient"]),
    ("Observation", &["subject", "performer"]),
    ("Person", &["patient"]),
    ("Procedure", &["patient", "performer"]),
    ("Provenance", &["patient"]),
    ("QuestionnaireResponse", &["subject", "author"]),
    ("RelatedPerson", &["patient"]),
    ("RequestGroup", &["subject", "participant"]),
    ("ResearchSubject", &["individual"]),
    ("RiskAssessment", &["subject"]),
    ("Schedule", &["actor"]),
    ("ServiceRequest", &["subject", "performer"]),
    ("Specimen", &["subject"]),
    ("SupplyDelivery", &["patient"]),
    ("SupplyRequest", &["subject"]),
    ("VisionPrescription", &["patient"]),
];

fn compartment_params(resource_type: &str) -> Option<&'static [&'static str]> {
    COMPARTMENT
        .iter()
        .find(|(t, _)| *t == resource_type)
        .map(|(_, params)| *params)
}

/// A point in time: as it is sent to the server, and to compare.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub text: String,
    at: (i64, u32),
}

impl Bound {
    /// `value` of `flag`: an instant, or a date, which is its start in UTC.
    fn parse(flag: &str, value: &str) -> Result<Bound> {
        let text = if value.len() == 10 {
            format!("{value}T00:00:00Z")
        } else {
            value.to_string()
        };
        match parse_instant(&text) {
            Some(at) => Ok(Bound { text, at }),
            None => Err(PipesError::Usage(format!(
                "{flag} {value}: not a date or a FHIR instant (e.g. 2026-01-02 or 2026-01-02T03:04:05Z)"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Who {
    Everyone,
    /// The ids of the patients.
    Patients(BTreeSet<String>),
    /// The id of the Group.
    Group(String),
}

/// What an export is limited to.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    pub since: Option<Bound>,
    pub until: Option<Bound>,
    pub who: Who,
    /// This machine's clock when the export began.
    started: SystemTime,
}

/// The id in `value` of `flag`, which may have its type before it.
fn id_of(flag: &str, resource_type: &str, value: &str) -> Result<String> {
    let id = value
        .strip_prefix(resource_type)
        .and_then(|v| v.strip_prefix('/'))
        .unwrap_or(value);
    if is_valid_id(id) {
        Ok(id.to_string())
    } else {
        Err(PipesError::Usage(format!(
            "{flag} {value}: not the id of a {resource_type}"
        )))
    }
}

impl Filter {
    /// The filter the options give, or `None` without any. What cannot work
    /// is refused here, before anything is asked of the server.
    pub fn new(args: &ExportArgs, types: &[&str]) -> Result<Option<Filter>> {
        let bound = |flag, value: &Option<String>| {
            value.as_deref().map(|v| Bound::parse(flag, v)).transpose()
        };
        let who = match &args.group {
            Some(group) => Who::Group(id_of("--group", "Group", group)?),
            None if args.patients.is_empty() => Who::Everyone,
            None => Who::Patients(
                args.patients
                    .iter()
                    .map(|p| id_of("--patient", "Patient", p))
                    .collect::<Result<_>>()?,
            ),
        };
        let filter = Filter {
            since: bound("--since", &args.since)?,
            until: bound("--until", &args.until)?,
            who,
            started: SystemTime::now(),
        };
        if let (Some(since), Some(until)) = (&filter.since, &filter.until)
            && since.at >= until.at
        {
            return Err(PipesError::Usage(format!(
                "--since {} is not before --until {}",
                since.text, until.text
            )));
        }
        let flag = match filter.who {
            Who::Everyone if filter.since.is_none() && filter.until.is_none() => return Ok(None),
            Who::Everyone => return Ok(Some(filter)),
            Who::Patients(_) => "--patient",
            Who::Group(_) => "--group",
        };
        if args.bulk && flag == "--patient" && args.server_kind == ServerKind::Medplum {
            return Err(PipesError::Usage(
                "Medplum's $export cannot be limited to patients; leave out --bulk to search for \
                 them, or export a Group of them with --group"
                    .into(),
            ));
        }
        // A server can add types that a group's patients only refer to,
        // such as Practitioner, to the group's own $export.
        let any_type = args.bulk && flag == "--group";
        if !any_type
            && let Some(t) = types
                .iter()
                .find(|t| **t != "Patient" && compartment_params(t).is_none())
        {
            return Err(PipesError::Usage(format!(
                "--type {t}: {flag} takes only types in the FHIR Patient compartment, and {t} \
                 does not belong to a patient; export it separately, without {flag}"
            )));
        }
        Ok(Some(filter))
    }

    /// The `_lastUpdated` parameters of a search.
    fn date_params(&self) -> Vec<(&'static str, String)> {
        let since = self.since.iter().map(|b| format!("ge{}", b.text));
        let until = self.until.iter().map(|b| format!("lt{}", b.text));
        since.chain(until).map(|v| ("_lastUpdated", v)).collect()
    }

    /// Whether `resource`, which the server gave, is wanted. One that was
    /// updated past `--until` while the export ran is not. Any other that
    /// does not match is an error: the server ignored the filter.
    pub fn wants(&self, resource: &Value) -> Result<bool> {
        let get = |k| resource.get(k).and_then(Value::as_str).unwrap_or("?");
        let name = || format!("{}/{}", get("resourceType"), get("id"));
        let updated = resource
            .pointer("/meta/lastUpdated")
            .and_then(Value::as_str)
            .and_then(|s| Some((s, parse_instant(s)?)));
        if let Some((text, at)) = updated {
            let ignored = |flag: &str, bound: &Bound| {
                PipesError::Environment(format!(
                    "the server gave {}, last updated {text}, for {flag} {}: it does not support \
                     filtering by last-updated date",
                    name(),
                    bound.text
                ))
            };
            // A group's own $export may also give older resources of a
            // patient who joined the group since.
            let joined = matches!(self.who, Who::Group(_));
            if let Some(since) = self.since.as_ref().filter(|b| at < b.at && !joined) {
                return Err(ignored("--since", since));
            }
            if let Some(until) = self.until.as_ref().filter(|b| at >= b.at) {
                let started = format_utc(self.started - CLOCK_SLACK);
                if parse_instant(&started).is_some_and(|s| at >= s) {
                    return Ok(false);
                }
                return Err(ignored("--until", until));
            }
        }
        if let Who::Patients(ids) = &self.who {
            let ours = match get("resourceType") {
                "Patient" => ids.contains(get("id")),
                _ => refers_to(resource, ids),
            };
            if !ours {
                return Err(PipesError::Environment(format!(
                    "the server gave {}, which does not belong to the patients asked for: it does \
                     not support this filter",
                    name()
                )));
            }
        }
        Ok(true)
    }

    /// The parameters of each search for `resource_type`. Only `Everyone`
    /// and `Patients` are searched for.
    fn searches(&self, resource_type: &str) -> Vec<Vec<(&'static str, String)>> {
        let Who::Patients(ids) = &self.who else {
            return vec![self.date_params()];
        };
        let (names, prefix) = match compartment_params(resource_type) {
            Some(names) => (names, "Patient/"),
            None => (&["_id"][..], ""),
        };
        let lists = id_lists(ids, prefix);
        names
            .iter()
            .flat_map(|name| lists.iter().map(move |list| (*name, list.clone())))
            .map(|who| [vec![who], self.date_params()].concat())
            .collect()
    }
}

/// `ids`, each after `prefix`, as comma-separated lists that fit in a URL.
fn id_lists(ids: &BTreeSet<String>, prefix: &str) -> Vec<String> {
    let mut lists: Vec<String> = Vec::new();
    // What the current list takes in a URL, where `/` and `,` are 3 bytes.
    let mut len = 0;
    for id in ids {
        let more = id.len() + prefix.len() + 2 * prefix.matches('/').count() + 3;
        match lists.last_mut().filter(|_| len + more <= PATIENTS_LEN) {
            Some(list) => {
                list.push(',');
                list.push_str(prefix);
                list.push_str(id);
                len += more;
            }
            None => {
                lists.push(format!("{prefix}{id}"));
                len = more;
            }
        }
    }
    lists
}

/// The id of the Patient a reference is to: `Patient/1`, with or without the
/// server before it and a version after it.
fn patient_id(reference: &str) -> Option<&str> {
    let mut parts = reference.rsplit('/');
    let mut id = parts.next()?;
    let mut before = parts.next()?;
    if before == "_history" {
        id = parts.next()?;
        before = parts.next()?;
    }
    (before == "Patient").then_some(id)
}

/// Whether a reference anywhere in `value` is to one of the patients.
fn refers_to(value: &Value, ids: &BTreeSet<String>) -> bool {
    match value {
        Value::Object(o) => {
            o.get("reference")
                .and_then(Value::as_str)
                .and_then(patient_id)
                .is_some_and(|id| ids.contains(id))
                || o.values().any(|v| refers_to(v, ids))
        }
        Value::Array(a) => a.iter().any(|v| refers_to(v, ids)),
        _ => false,
    }
}

/// The patients in the Group `id`, from its `member` list. Members marked
/// inactive are left out, and members that are not patients are reported.
fn members(
    client: &FhirClient,
    server: &str,
    id: &str,
    report: &mut Report,
) -> Result<BTreeSet<String>> {
    let url = server_url(server, &format!("Group/{id}"))?;
    let failed = |why: String| PipesError::Environment(format!("reading Group/{id}: {why}"));
    let got = client
        .get(url.as_str())
        .map_err(|e| failed(e.to_string()))?;
    let group: Value =
        serde_json::from_slice(&got.body).map_err(|e| failed(format!("not JSON: {e}")))?;
    let mut ids = BTreeSet::new();
    let listed = group.get("member").and_then(Value::as_array);
    for member in listed.into_iter().flatten() {
        if member.get("inactive").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let reference = member
            .pointer("/entity/reference")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match patient_id(reference).filter(|id| is_valid_id(id)) {
            Some(id) => {
                ids.insert(id.to_string());
            }
            None => report.add(
                "group_member_skipped",
                &format!("Group/{id}"),
                &format!("its member {reference:?} is not a Patient"),
            ),
        }
    }
    if ids.is_empty() {
        return Err(failed("it lists no patients as active members".into()));
    }
    println!("Group/{id}: {} patients", ids.len());
    Ok(ids)
}

/// Download `types` by search, as `filter` says, replacing their files.
/// Nothing is recorded in the export state: a later `--incremental` run
/// must not take these files for complete ones.
pub fn export_search(
    client: &FhirClient,
    args: &ExportArgs,
    types: &[&str],
    mut filter: Filter,
    report: &mut Report,
) -> Result<()> {
    if let Who::Group(id) = &filter.who {
        filter.who = Who::Patients(members(client, &args.server, id, report)?);
    }
    let mut reports: BTreeMap<usize, Report> = BTreeMap::new();
    let mut failure = None;
    crate::work::run(
        args.concurrency.clamp(1, types.len().max(1)),
        crate::work::indices(0, types.len()),
        |i| {
            let mut issues = Report::default();
            let done = export_type(client, args, types[i], &filter, &mut issues);
            (i, done, issues)
        },
        |(i, done, issues)| {
            reports.insert(i, issues);
            match done {
                Ok(()) => true,
                Err(e) => {
                    failure.get_or_insert(e);
                    false
                }
            }
        },
    );
    for issues in reports.into_values() {
        report.append(issues);
    }
    failure.map_or(Ok(()), Err)
}

fn export_type(
    client: &FhirClient,
    args: &ExportArgs,
    resource_type: &str,
    filter: &Filter,
    report: &mut Report,
) -> Result<()> {
    let searches = filter.searches(resource_type);
    let out = ndjson_path(&args.out, resource_type);
    let tmp = crate::fs::AtomicFile::adopt(&out, tmp_path(&args.out, resource_type));
    // The count of one of several searches is not the type's.
    let progress = match searches.len() {
        1 => Progress::new(resource_type, None),
        _ => Progress::without_total(resource_type),
    };
    let wants = |r: &Value| filter.wants(r);
    let parts = crate::fs::RemoveOnDrop(
        (0..searches.len())
            .map(|i| args.out.join(format!(".{resource_type}.search-{i}.ndjson")))
            .collect(),
    );
    let numbers: Vec<usize> = (0..searches.len()).collect();
    let results = crate::work::parallel(&numbers, args.concurrency, |&i| {
        let mut issues = Report::default();
        let wanted = super::Wanted {
            params: &searches[i],
            check: Some(&wants),
            tag: &format!("search-{i}."),
        };
        crate::stop::check()?;
        download_all(
            client,
            args,
            resource_type,
            &wanted,
            &parts.0[i],
            &progress,
            &mut issues,
        )
        .map(|(paged, _)| (paged.pages, issues))
    });
    let mut pages = 0;
    for result in results {
        let (n, issues) = result?;
        pages += n;
        report.append(issues);
    }
    let total = write_once(&parts.0, tmp.tmp())?;
    changes::record_replaced(&args.out, resource_type, &out, tmp.tmp())?;
    tmp.commit()?;
    println!(
        "{resource_type}: {total} resources, {pages} pages in {} {} -> {}",
        searches.len(),
        if searches.len() == 1 {
            "search"
        } else {
            "searches"
        },
        out.display()
    );
    progress::output(Kind::Resources, resource_type, &out, total);
    Ok(())
}

/// Write the files' resources to `out`, each id once: the first copy.
/// Returns how many were written.
fn write_once(files: &[PathBuf], out: &Path) -> Result<usize> {
    let file = crate::fs::create_private(out).map_err(|e| PipesError::io(out, e))?;
    let mut writer = std::io::BufWriter::new(file);
    let mut seen: HashSet<String> = HashSet::new();
    for path in files {
        for line in NdjsonReader::open(path)? {
            let line = line?.text;
            let id = crate::snapshot::merge::id_and_updated(&line).map(|(id, _)| id);
            if id.is_none_or(|id| seen.insert(id)) {
                writeln!(writer, "{line}").map_err(|e| PipesError::io(out, e))?;
            }
        }
    }
    writer.flush().map_err(|e| PipesError::io(out, e))?;
    Ok(seen.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filter(since: Option<&str>, until: Option<&str>, who: Who) -> Filter {
        let bound = |v: Option<&str>| v.map(|v| Bound::parse("--x", v).unwrap());
        Filter {
            since: bound(since),
            until: bound(until),
            who,
            started: SystemTime::now(),
        }
    }

    fn patients(ids: &[&str]) -> Who {
        Who::Patients(ids.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn a_date_is_its_start_in_utc() {
        assert_eq!(
            Bound::parse("--since", "2026-01-02").unwrap(),
            Bound::parse("--since", "2026-01-02T00:00:00Z").unwrap()
        );
        for bad in ["2026-02-30", "2026-01", "yesterday", "2026-01-02T03:04"] {
            let e = Bound::parse("--since", bad).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{bad}");
        }
    }

    #[test]
    fn each_compartment_parameter_is_its_own_search() {
        let f = filter(Some("2026-01-02"), None, patients(&["a", "b"]));
        let since = ("_lastUpdated", "ge2026-01-02T00:00:00Z".to_string());
        let both = "Patient/a,Patient/b".to_string();
        assert_eq!(
            f.searches("Observation"),
            [
                vec![("subject", both.clone()), since.clone()],
                vec![("performer", both), since.clone()],
            ]
        );
        assert_eq!(
            f.searches("Patient"),
            [vec![("_id", "a,b".to_string()), since]]
        );
    }

    #[test]
    fn many_patients_are_split_over_urls_that_are_not_too_long() {
        let ids: BTreeSet<String> = (0..500).map(|i| format!("{i:036}")).collect();
        let lists = id_lists(&ids, "Patient/");
        assert!(lists.len() > 1);
        for list in &lists {
            let url: String = url::form_urlencoded::byte_serialize(list.as_bytes()).collect();
            assert!(url.len() <= PATIENTS_LEN, "{}", url.len());
        }
        let all: Vec<&str> = lists.iter().flat_map(|l| l.split(',')).collect();
        assert_eq!(all.len(), 500);
        assert_eq!(all[0], format!("Patient/{:036}", 0));
    }

    #[test]
    fn a_resource_belongs_to_a_patient_it_refers_to() {
        let f = filter(None, None, patients(&["a"]));
        let observation = |reference: &str| {
            json!({"resourceType": "Observation", "id": "o",
                   "performer": [{"reference": "Practitioner/x"}, {"reference": reference}]})
        };
        for ours in [
            "Patient/a",
            "https://example.org/fhir/Patient/a",
            "Patient/a/_history/3",
        ] {
            assert!(f.wants(&observation(ours)).unwrap(), "{ours}");
        }
        for other in ["Patient/b", "Group/a", "a", "Patient/ab"] {
            assert!(f.wants(&observation(other)).is_err(), "{other}");
        }
        assert!(
            f.wants(&json!({"resourceType": "Patient", "id": "a"}))
                .unwrap()
        );
        assert!(
            f.wants(&json!({"resourceType": "Patient", "id": "b"}))
                .is_err()
        );
    }

    #[test]
    fn a_resource_outside_the_dates_is_an_error_unless_it_just_changed() {
        let f = filter(Some("2026-01-02"), Some("2026-02-01"), Who::Everyone);
        let at =
            |t: &str| json!({"resourceType": "Patient", "id": "a", "meta": {"lastUpdated": t}});
        assert!(f.wants(&at("2026-01-02T00:00:00.000Z")).unwrap());
        assert!(f.wants(&at("2026-01-31T23:59:59.999Z")).unwrap());
        assert!(f.wants(&at("2026-01-01T23:59:59Z")).is_err());
        assert!(f.wants(&at("2026-02-01T00:00:00Z")).is_err());
        // Updated since the export began: no longer in the range.
        assert!(!f.wants(&at(&format_utc(SystemTime::now()))).unwrap());
        // Without a lastUpdated there is nothing to compare.
        assert!(
            f.wants(&json!({"resourceType": "Patient", "id": "a"}))
                .unwrap()
        );
    }
}
