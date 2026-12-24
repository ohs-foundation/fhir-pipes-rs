// ABOUTME: Copies an export to another FHIR server with `fhir-pipes sync`: its command line, and what it prints.
// ABOUTME: Also reads which types an export folder has, and puts them in an order a server can take.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::process::Call;
use crate::servers::{Kind, Server};

/// The types that others refer to, in the order they are sent. A server that
/// checks references takes a resource only once it has what it refers to.
const FIRST: &[&str] = &[
    "CodeSystem",
    "ValueSet",
    "ConceptMap",
    "NamingSystem",
    "StructureDefinition",
    "Library",
    "Measure",
    "Questionnaire",
    "ActivityDefinition",
    "PlanDefinition",
    "Organization",
    "Endpoint",
    "Location",
    "Practitioner",
    "HealthcareService",
    "PractitionerRole",
    "Substance",
    "Medication",
    "Patient",
    "RelatedPerson",
    "Person",
    "Group",
    "Device",
    "Coverage",
    "CareTeam",
    "Schedule",
    "Slot",
    "Appointment",
    "EpisodeOfCare",
    "Encounter",
    "Condition",
    "Goal",
    "CarePlan",
    "ServiceRequest",
    "Specimen",
    "MedicationRequest",
    "MedicationDispense",
    "MedicationAdministration",
    "Procedure",
    "Immunization",
    "Observation",
];

/// The types that refer to many others, sent after all the rest.
const LAST: &[&str] = &[
    "ImagingStudy",
    "DiagnosticReport",
    "DocumentReference",
    "Composition",
    "Claim",
    "ClaimResponse",
    "ExplanationOfBenefit",
    "MeasureReport",
    "List",
    "Provenance",
    "AuditEvent",
];

/// Puts `types` in the order they are sent.
fn in_order(types: &mut [String]) {
    let rank = |name: &str| {
        let place = |list: &[&str]| list.iter().position(|t| *t == name);
        match (place(FIRST), place(LAST)) {
            (Some(i), _) => (0, i),
            (None, None) => (1, 0),
            (None, Some(i)) => (2, i),
        }
    };
    types.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
}

/// What a folder has to copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// The types with a file, in the order they are sent.
    pub types: Vec<String>,
    /// The address of the server they were exported from, if it is recorded.
    pub from: Option<String>,
}

impl Found {
    pub fn read(folder: &Path) -> Result<Found, String> {
        #[derive(Deserialize)]
        struct State {
            server: Option<String>,
        }
        let entries = std::fs::read_dir(folder)
            .map_err(|e| format!("Could not read {}: {e}", folder.display()))?;
        let mut types: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.path().is_file())
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                name.strip_suffix(".ndjson").map(str::to_string)
            })
            .filter(|name| is_type(name))
            .collect();
        in_order(&mut types);
        let from = std::fs::read(folder.join(".export-state.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
            .and_then(|state| state.server);
        Ok(Found { types, from })
    }
}

fn is_type(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphabetic())
}

/// A copy of some types of an export to a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    pub folder: PathBuf,
    pub server: Server,
    /// In the order they are sent.
    pub types: Vec<String>,
    /// Also send what an earlier copy sent and has not changed.
    pub full: bool,
    /// Delete from the server what an earlier copy sent and the export no
    /// longer has.
    pub delete: bool,
}

/// Whether a run only says what it would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Preview,
    Send,
}

impl Transfer {
    /// Why `found` cannot be copied like this, if it cannot.
    pub fn problem(&self, found: &Found) -> Option<String> {
        let same = |from: &String| from.trim_end_matches('/') == self.server.url;
        if found.from.as_ref().is_some_and(same) {
            return Some(format!(
                "This export came from {}. Choose another server.",
                self.server.name
            ));
        }
        self.types
            .is_empty()
            .then(|| "Choose at least one resource type.".into())
    }

    pub fn call(&self, secret: Option<&str>, mode: Mode) -> Call {
        let mut args: Vec<OsString> = vec![
            "sync".into(),
            "--server".into(),
            (&self.server.url).into(),
            "--from".into(),
            self.folder.clone().into(),
        ];
        for t in &self.types {
            args.push("--type".into());
            args.push(t.into());
        }
        let options = [
            ("--full", self.full),
            ("--delete", self.delete),
            ("--dry-run", mode == Mode::Preview),
        ];
        args.extend(options.iter().filter(|o| o.1).map(|o| o.0.into()));
        Call::new(args, self.server.env(secret))
    }

    /// The files a copy reads, as they are now. One made from a preview is
    /// what was shown only while these stay the same.
    pub fn stamp(&self) -> Stamp {
        let files = self.types.iter().map(|t| format!("{t}.ndjson"));
        let files = files.chain([".sync-state.json".to_string()]);
        Stamp(
            files
                .map(|name| {
                    let file = std::fs::metadata(self.folder.join(name)).ok()?;
                    Some((file.len(), file.modified().ok()?))
                })
                .collect(),
        )
    }
}

/// The size and time of change of each file; `None` for one that is missing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stamp(Vec<Option<(u64, SystemTime)>>);

/// Whether resources can be sent to a server of this kind. A HAPI server's
/// database is only read.
pub fn can_take(server: &Server) -> bool {
    server.kind != Kind::HapiDatabase
}

/// How many resources of a type were sent and so on, or would be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub sent: u64,
    pub unchanged: u64,
    pub deleted: u64,
    /// Sent by an earlier copy, no longer in the export, and left there.
    pub gone: u64,
    pub failed: u64,
}

/// The type and its counts in a line such as
/// `Patient: 3 to send, 5 unchanged, 2 gone from the download`.
pub fn tally(line: &str) -> Option<(String, Tally)> {
    let (name, rest) = line.split_once(": ")?;
    if !is_type(name) {
        return None;
    }
    let mut tally = Tally::default();
    let mut known = 0;
    for part in rest.split([',', ';']) {
        let Some((n, what)) = part.trim().split_once(' ') else {
            continue;
        };
        let Ok(n) = n.parse::<u64>() else { continue };
        let what = what.split_once(':').map_or(what, |(what, _)| what);
        let field = match what {
            "to send" | "sent" => &mut tally.sent,
            "unchanged" => &mut tally.unchanged,
            "to delete" | "deleted" => &mut tally.deleted,
            "failed" => &mut tally.failed,
            _ if what.starts_with("gone from the download") => &mut tally.gone,
            _ => continue,
        };
        *field = n;
        known += 1;
    }
    (known >= 2).then(|| (name.to_string(), tally))
}

/// How many resources a line such as
/// `Patient: bundle 2/9 committed (100 resources)` says were written.
pub fn written(line: &str) -> Option<u64> {
    let (before, count) = line
        .strip_suffix(" resources)")?
        .rsplit_once(" committed (")?;
    before.contains("bundle ").then(|| count.parse().ok())?
}

/// The counts of a run, by type.
pub type Tallies = BTreeMap<String, Tally>;

/// The sum of the counts of every type.
pub fn total(tallies: &Tallies) -> Tally {
    tallies.values().fold(Tally::default(), |sum, t| Tally {
        sent: sum.sent + t.sent,
        unchanged: sum.unchanged + t.unchanged,
        deleted: sum.deleted + t.deleted,
        gone: sum.gone + t.gone,
        failed: sum.failed + t.failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};
    use crate::servers::SignIn;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn transfer(folder: &Path, url: &str) -> Transfer {
        Transfer {
            folder: folder.to_path_buf(),
            server: Server {
                name: "Second".into(),
                url: url.into(),
                sign_in: SignIn::Token,
                ..Server::default()
            },
            types: vec!["Organization".into(), "Patient".into()],
            full: false,
            delete: false,
        }
    }

    #[test]
    fn deletions_and_sending_are_only_as_asked() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"echo "$*"; echo "$FHIR_PIPES_TOKEN""#);
        let lines = |transfer: &Transfer, mode| {
            let (_run, events) = transfer.call(Some("s3cret"), mode).start(&program).unwrap();
            collect(&events).0
        };
        let mut transfer = transfer(Path::new("/data/raw"), "https://b.example.org/fhir");
        let plain = "sync --server https://b.example.org/fhir --from /data/raw \
                     --type Organization --type Patient";
        assert_eq!(lines(&transfer, Mode::Send), [plain, "s3cret"]);
        assert_eq!(
            lines(&transfer, Mode::Preview)[0],
            format!("{plain} --dry-run")
        );
        transfer.full = true;
        transfer.delete = true;
        assert_eq!(
            lines(&transfer, Mode::Send)[0],
            format!("{plain} --full --delete")
        );
    }

    #[test]
    fn a_folder_gives_its_types_in_the_order_they_are_sent() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "Encounter.ndjson",
            "Patient.ndjson",
            "Provenance.ndjson",
            "Flag.ndjson",
            "Organization.ndjson",
            "notes.ndjson",
            "Patient.csv",
        ] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let state = r#"{"server": "https://a.example.org/fhir/", "types": {}}"#;
        std::fs::write(dir.path().join(".export-state.json"), state).unwrap();
        let found = Found::read(dir.path()).unwrap();
        let expected = ["Organization", "Patient", "Encounter", "Flag", "Provenance"];
        assert_eq!(found.types, expected);

        // It is not sent back to where it came from.
        let back = transfer(dir.path(), "https://a.example.org/fhir");
        assert!(back.problem(&found).unwrap().contains("came from Second"));
        let other = transfer(dir.path(), "https://b.example.org/fhir");
        assert_eq!(other.problem(&found), None);
        let none = Transfer {
            types: vec![],
            ..other
        };
        assert!(none.problem(&found).unwrap().contains("at least one"));
        assert!(Found::read(&dir.path().join("none")).is_err());
    }

    #[test]
    fn other_lines_have_no_counts() {
        for line in [
            "Dry run: nothing sent to https://b.example.org/fhir",
            "Patient: 5 of 9 synced resources (56%) are gone from /x; that is more",
            "Synced 2 type(s) to https://b.example.org/fhir",
            "Patient: bundle 1/2 committed (100 resources)",
        ] {
            assert_eq!(tally(line), None, "{line}");
        }
        let line = "Patient: delete bundle 1/2 committed (100 resources)";
        assert_eq!(written(line), Some(100));
        assert_eq!(written("Patient: 3 sent, 5 unchanged"), None);
    }

    /// A FHIR server on this computer that takes every Bundle. It gives its
    /// address and the bodies it was sent.
    fn server() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fhir", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let taken = bodies.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    let lower = line.to_lowercase();
                    if let Some(n) = lower.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let answer = if length == 0 {
                    r#"{"resourceType":"CapabilityStatement"}"#
                } else {
                    taken.lock().unwrap().push(String::from_utf8(body).unwrap());
                    r#"{"resourceType":"Bundle","type":"transaction-response"}"#
                };
                let head =
                    "HTTP/1.1 200 OK\r\nContent-Type: application/fhir+json\r\nConnection: close";
                let _ = write!(
                    reader.get_mut(),
                    "{head}\r\nContent-Length: {}\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        (url, bodies)
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one, so that a
    /// change of what it prints is noticed.
    #[test]
    fn a_preview_sends_nothing_and_a_copy_sends_what_it_said() {
        let Some(program) = std::env::var_os("FHIR_PIPES_BIN") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let write = |ids: std::ops::Range<u32>| {
            let patient = |id| {
                format!(
                    r#"{{"resourceType":"Patient","id":"p{id}","meta":{{"lastUpdated":"2026-01-01T00:00:00Z"}}}}"#
                )
            };
            let lines: Vec<String> = ids.map(patient).collect();
            std::fs::write(dir.path().join("Patient.ndjson"), lines.join("\n")).unwrap();
        };
        write(0..10);
        std::fs::write(dir.path().join("Organization.ndjson"), "").unwrap();
        let (url, bodies) = server();
        let mut transfer = transfer(dir.path(), &url);
        let run = |transfer: &Transfer, mode| {
            let call = transfer.call(Some("t"), mode);
            let (_run, events) = call.start(Path::new(&program)).unwrap();
            let (lines, outcome) = collect(&events);
            assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
            let tallies: Tallies = lines.iter().filter_map(|l| tally(l)).collect();
            assert_eq!(tallies.len(), 2, "{lines:#?}");
            let written: u64 = lines.iter().filter_map(|l| written(l)).sum();
            (tallies["Patient"], written)
        };
        let ten = Tally {
            sent: 10,
            ..Tally::default()
        };
        let before = transfer.stamp();
        assert_eq!(run(&transfer, Mode::Preview), (ten, 0));
        assert_eq!(transfer.stamp(), before);
        assert!(bodies.lock().unwrap().is_empty());
        assert_eq!(run(&transfer, Mode::Send), (ten, 10));
        assert_ne!(transfer.stamp(), before);
        assert!(bodies.lock().unwrap().concat().contains("Patient/p9"));

        write(1..10);
        let left = Tally {
            unchanged: 9,
            gone: 1,
            ..Tally::default()
        };
        assert_eq!(run(&transfer, Mode::Preview).0, left);
        assert_eq!(run(&transfer, Mode::Send), (left, 0));
        transfer.delete = true;
        let deleted = Tally {
            unchanged: 9,
            deleted: 1,
            ..Tally::default()
        };
        assert_eq!(run(&transfer, Mode::Preview).0, deleted);
        assert_eq!(run(&transfer, Mode::Send), (deleted, 1));
        assert!(bodies.lock().unwrap().concat().contains("DELETE"));
    }
}
