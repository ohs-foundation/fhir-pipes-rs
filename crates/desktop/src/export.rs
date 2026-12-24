// ABOUTME: The fhir-pipes command lines that need a server: export, check, and its list of types.
// ABOUTME: Also reads what an export recorded about the files it wrote.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Deserialize;

use crate::process::Call;
use crate::progress;
use crate::servers::{Kind, Server};
use crate::settings::typed_folder;

/// What the window asks to have downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub server: Server,
    pub types: Vec<String>,
    pub out: PathBuf,
    pub incremental: bool,
}

impl Export {
    /// The export for the text typed into the window, or what is missing
    /// from it. Types are separated by commas or spaces.
    pub fn from_fields(
        server: Option<&Server>,
        types: &str,
        out: &str,
        incremental: bool,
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
        Ok(Export {
            server: server.clone(),
            types,
            out: typed_folder(out),
            incremental,
        })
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
        args.extend(progress::args());
        Call::new(args, self.server.env(secret))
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
    let mut types: Vec<String> = Vec::new();
    for t in text.split(|c: char| c == ',' || c.is_whitespace()) {
        if !t.is_empty() && !types.iter().any(|seen| seen == t) {
            types.push(t.to_string());
        }
    }
    types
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
        let missing = |s, t, o| Export::from_fields(s, t, o, false).unwrap_err();
        assert!(missing(None, "Patient", "/tmp/x").contains("server"));
        assert!(missing(Some(&server), " , ", "/tmp/x").contains("resource type"));
        assert!(missing(Some(&server), "Patient", "").contains("folder"));
    }

    #[test]
    fn the_program_gets_the_export_as_arguments() {
        let types = "Patient, Encounter\nObservation Patient";
        let export = Export::from_fields(Some(&server()), types, "/data/raw", true).unwrap();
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
