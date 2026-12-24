// ABOUTME: Makes FHIR resources of the records of an external source, with the import package in the app.
// ABOUTME: Records are kept in a private temporary folder; only the resources reach the output folder.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tempfile::TempDir;

use crate::process::Call;
use crate::sources::path_option;

macro_rules! package {
    ($($path:literal),* $(,)?) => {
        [$(($path, include_str!(concat!("../../../examples/import/icr-dhis2/", $path)))),*]
    };
}

/// The package that maps the records of fhir-pipes-dhis2.
const PACKAGE: [(&str, &str); 10] = package![
    "import.toml",
    "maps/ConceptMap-dhis2-org-unit-kind-to-location-type.json",
    "maps/ConceptMap-dhis2-org-unit-kind-to-physical-type.json",
    "maps/ConceptMap-dhis2-value-source-to-report-source.json",
    "maps/DHIS2IndicatorToICR.map",
    "maps/DHIS2OrgUnitToICR.map",
    "maps/DHIS2ValueToICR.map",
    "models/StructureDefinition-DHIS2Indicator.json",
    "models/StructureDefinition-DHIS2OrgUnit.json",
    "models/StructureDefinition-DHIS2Value.json",
];

/// The types of resource the package makes.
const TYPES: [&str; 4] = ["Location", "Organization", "Measure", "MeasureReport"];

/// Where `import run` lists the files it wrote.
const WRITTEN: &str = ".fhir-pipes-import.json";

/// The folder an import works in, removed when this is dropped.
pub struct Work {
    dir: Arc<TempDir>,
    out: PathBuf,
}

impl Work {
    pub fn new(out: &Path) -> std::io::Result<Work> {
        let dir = Arc::new(tempfile::tempdir()?);
        for (path, text) in PACKAGE {
            let path = dir.path().join("package").join(path);
            std::fs::create_dir_all(path.parent().expect("it is in the package"))?;
            std::fs::write(path, text)?;
        }
        Ok(Work {
            dir,
            out: out.to_path_buf(),
        })
    }

    /// `extract` writes the records here.
    pub fn keep(&self, extract: Call) -> Call {
        extract.keeping(&self.dir)
    }

    /// Where the records go.
    pub fn records(&self) -> PathBuf {
        self.dir.path().join("records")
    }

    fn report(&self) -> PathBuf {
        self.dir.path().join("report.json")
    }

    /// Makes the resources of the records.
    pub fn map(&self) -> Call {
        let args = vec![
            "import".into(),
            "run".into(),
            path_option("--package", &self.dir.path().join("package")),
            path_option("--in", &self.records()),
            path_option("--out", &self.out),
            path_option("--report", &self.report()),
            // `in_the_way` has looked for files that are not an import's.
            "--overwrite".into(),
        ];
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

/// The file in `out` that an import would replace though no import wrote it,
/// such as one of an export from a server.
pub fn in_the_way(out: &Path) -> Option<String> {
    let written: Written = std::fs::read(out.join(WRITTEN))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    TYPES
        .map(|name| format!("{name}.ndjson"))
        .into_iter()
        .find(|file| !written.files.contains(file) && out.join(file).exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};

    #[test]
    fn the_resources_are_mapped_with_the_whole_package_and_counted() {
        // Every file of the package but its tests and its README.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/import/icr-dhis2");
        let files: usize = ["maps", "models"]
            .map(|dir| std::fs::read_dir(source.join(dir)).unwrap().count())
            .iter()
            .sum();
        assert_eq!(files + 1, PACKAGE.len());

        let dir = tempfile::tempdir().unwrap();
        let work = Work::new(&dir.path().join("out")).unwrap();
        assert!(work.counts().is_empty());
        let program = script(
            dir.path(),
            r#"for a in "$@"; do case "$a" in --report=*) report=${a#--report=};; --package=*) ls "${a#--package=}";; esac; done
echo '{"status": "ok", "output": {"Location": 4, "Organization": 2}}' > "$report""#,
        );
        let (_run, events) = work.map().start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(lines, ["import.toml", "maps", "models"]);
        let counts = [("Location".to_string(), 4), ("Organization".to_string(), 2)];
        assert_eq!(work.counts(), BTreeMap::from(counts));
    }

    #[test]
    fn a_file_no_import_wrote_is_in_the_way() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(in_the_way(&dir.path().join("none")), None);
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        assert_eq!(in_the_way(dir.path()), None);
        std::fs::write(dir.path().join("Location.ndjson"), "").unwrap();
        assert_eq!(in_the_way(dir.path()).as_deref(), Some("Location.ndjson"));
        std::fs::write(
            dir.path().join(WRITTEN),
            r#"{"files": ["Location.ndjson"]}"#,
        )
        .unwrap();
        assert_eq!(in_the_way(dir.path()), None);
    }
}
