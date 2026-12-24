// ABOUTME: Makes FHIR resources of the records of an external source, with a conversion (an import package).
// ABOUTME: Records are kept in a private temporary folder; only the resources reach the output folder.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tempfile::TempDir;

use crate::conversions::Which;
use crate::process::Call;
use crate::sources::path_option;

/// Where `import run` lists the files it wrote.
pub const WRITTEN: &str = ".fhir-pipes-import.json";

/// The folder an import works in, removed when this is dropped.
pub struct Work {
    dir: Arc<TempDir>,
    package: PathBuf,
    records: PathBuf,
    out: PathBuf,
    /// The values for the conversion's parameters.
    parameters: Vec<(&'static str, String)>,
}

impl Work {
    /// Converts with `conversion` the records in `records`, or else those
    /// that a command writes to [`Work::records`] first.
    pub fn new(conversion: &Which, records: Option<&Path>, out: &Path) -> Result<Work, String> {
        let dir = tempfile::tempdir().map_err(|e| format!("Could not start: {e}"))?;
        let written = || dir.path().join("records");
        Ok(Work {
            package: conversion.folder(dir.path())?,
            records: records.map_or_else(written, Path::to_path_buf),
            dir: Arc::new(dir),
            out: out.to_path_buf(),
            parameters: Vec::new(),
        })
    }

    /// With these values for the parameters that `conversion` has.
    pub fn given(
        mut self,
        conversion: &Which,
        mut parameters: Vec<(&'static str, String)>,
    ) -> Self {
        let has = conversion.parameters();
        parameters.retain(|(name, _)| has.contains(*name));
        self.parameters = parameters;
        self
    }

    /// `extract` writes the records here.
    pub fn keep(&self, extract: Call) -> Call {
        extract.keeping(&self.dir)
    }

    /// Where the records are.
    pub fn records(&self) -> &Path {
        &self.records
    }

    fn report(&self) -> PathBuf {
        self.dir.path().join("report.json")
    }

    /// Makes the resources of the records.
    pub fn map(&self) -> Call {
        let mut args = vec![
            "import".into(),
            "run".into(),
            path_option("--package", &self.package),
            path_option("--in", &self.records),
            path_option("--out", &self.out),
            path_option("--report", &self.report()),
            // `in_the_way` has looked for files that are not an import's.
            "--overwrite".into(),
        ];
        let given = self.parameters.iter();
        args.extend(given.map(|(name, value)| format!("--param={name}={value}").into()));
        Call::new(args, Vec::new()).keeping(&self.dir)
    }

    /// Whether the resources were written; mapping writes the
    /// report after them.
    pub fn finished(&self) -> bool {
        self.report().exists()
    }

    /// How many resources of each type were written.
    pub fn counts(&self) -> BTreeMap<String, u64> {
        std::fs::read(self.report())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Report>(&bytes).ok())
            .unwrap_or_default()
            .output
    }
}

/// The part of the run report this app reads.
#[derive(Default, Deserialize)]
struct Report {
    #[serde(default)]
    output: BTreeMap<String, u64>,
}

#[derive(Default, Deserialize)]
struct Written {
    #[serde(default)]
    files: BTreeSet<String>,
}

/// The file in `out` that an import with `conversion` could replace though no
/// import wrote it, such as one of an export from a server.
pub fn in_the_way(conversion: &Which, out: &Path) -> Option<String> {
    in_the_way_of(conversion.writes(), out)
}

/// As `in_the_way`, for an import that writes these types of resource.
pub fn in_the_way_of(types: impl IntoIterator<Item = String>, out: &Path) -> Option<String> {
    let written: Written = std::fs::read(out.join(WRITTEN))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    types
        .into_iter()
        .map(|name| format!("{name}.ndjson"))
        .find(|file| !written.files.contains(file) && out.join(file).exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};

    fn dhis2() -> Which {
        Which::Included(crate::conversions::DHIS2.into())
    }

    #[test]
    fn the_resources_are_mapped_with_the_conversion_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let work = Work::new(&dhis2(), None, &dir.path().join("out")).unwrap();
        assert!(work.counts().is_empty());
        let program = script(
            dir.path(),
            r#"for a in "$@"; do case "$a" in --report=*) report=${a#--report=};; --package=*) ls "${a#--package=}";; esac; done
echo '{"status": "ok", "output": {"Location": 4, "Organization": 2}}' > "$report""#,
        );
        let (_run, events) = work.map().start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(
            lines,
            ["README.md", "import.toml", "maps", "models", "tests"]
        );
        let counts = [("Location".to_string(), 4), ("Organization".to_string(), 2)];
        assert_eq!(work.counts(), BTreeMap::from(counts));
    }

    #[test]
    fn only_the_parameters_a_conversion_has_are_given() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"for a in "$@"; do echo "$a"; done"#);
        let digit = Which::Included(crate::conversions::DIGIT.into());
        let given = vec![("instance", "mz".to_string()), ("other", "x".to_string())];
        let work = Work::new(&digit, None, dir.path()).unwrap();
        let work = work.given(&digit, given);
        let (_run, events) = work.map().start(&program).unwrap();
        let (mut lines, _) = collect(&events);
        lines.retain(|line| line.starts_with("--param"));
        assert_eq!(lines, ["--param=instance=mz"]);
    }

    #[test]
    fn a_file_no_import_wrote_is_in_the_way() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(in_the_way(&dhis2(), &dir.path().join("none")), None);
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        assert_eq!(in_the_way(&dhis2(), dir.path()), None);
        std::fs::write(dir.path().join("Location.ndjson"), "").unwrap();
        assert_eq!(
            in_the_way(&dhis2(), dir.path()).as_deref(),
            Some("Location.ndjson")
        );
        std::fs::write(
            dir.path().join(WRITTEN),
            r#"{"files": ["Location.ndjson"]}"#,
        )
        .unwrap();
        assert_eq!(in_the_way(&dhis2(), dir.path()), None);
    }
}
