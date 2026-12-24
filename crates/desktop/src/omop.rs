// ABOUTME: Converts a folder of FHIR resources to OMOP CDM tables with the package in examples/omop.
// ABOUTME: The app has its views and SQL. It has no vocabulary: a person loads their own copy.

use std::collections::BTreeMap;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::process::{self, Call};
use crate::progress;
use crate::settings::{self, Lock, typed_folder};
use crate::tables::{Rows, read_rows, types_in};
use crate::warehouses::{Contents, last_error};

/// Files of a folder of examples/omop, each named here. Nothing else that is
/// put in that folder, such as a vocabulary, can get into the app.
macro_rules! package {
    ($dir:literal, $($name:literal,)+) => {
        &[$(($name, include_str!(concat!("../../../examples/omop/", $dir, "/", $name)))),+]
    };
}

const VIEWS: &[(&str, &str)] = package![
    "views",
    "FhirCondition.json",
    "FhirEncounter.json",
    "FhirImmunization.json",
    "FhirMedication.json",
    "FhirMedicationRequest.json",
    "FhirMedicationStatement.json",
    "FhirObservation.json",
    "FhirObservationComponent.json",
    "FhirObservationComponentValue.json",
    "FhirObservationValue.json",
    "FhirPatient.json",
    "FhirProcedure.json",
];

const LIBRARIES: &[(&str, &str)] = package![
    "libraries",
    "CodeSystem.sql",
    "CodeSystem.toml",
    "EtlCode.sql",
    "EtlCode.toml",
    "EtlConcept.sql",
    "EtlConcept.toml",
    "EtlEvent.sql",
    "EtlEvent.toml",
    "EtlExclusion.sql",
    "EtlExclusion.toml",
    "EtlPerson.sql",
    "EtlPerson.toml",
    "EtlUnmapped.sql",
    "EtlUnmapped.toml",
    "EtlVisit.sql",
    "EtlVisit.toml",
    "OmopCdmSource.sql",
    "OmopCdmSource.toml",
    "OmopConditionOccurrence.sql",
    "OmopConditionOccurrence.toml",
    "OmopDeath.sql",
    "OmopDeath.toml",
    "OmopDeviceExposure.sql",
    "OmopDeviceExposure.toml",
    "OmopDrugExposure.sql",
    "OmopDrugExposure.toml",
    "OmopMeasurement.sql",
    "OmopMeasurement.toml",
    "OmopObservation.sql",
    "OmopObservation.toml",
    "OmopObservationPeriod.sql",
    "OmopObservationPeriod.toml",
    "OmopPerson.sql",
    "OmopPerson.toml",
    "OmopProcedureOccurrence.sql",
    "OmopProcedureOccurrence.toml",
    "OmopVisitOccurrence.sql",
    "OmopVisitOccurrence.toml",
];

/// A code map with no rows. The SQL needs at least one file.
const NO_CODES: &str = include_str!("../../../examples/omop/code-maps/none.csv");

/// The OMOP tables it makes, in the order they are shown.
const TABLES: [&str; 11] = [
    "person",
    "observation_period",
    "visit_occurrence",
    "condition_occurrence",
    "drug_exposure",
    "procedure_occurrence",
    "device_exposure",
    "measurement",
    "observation",
    "death",
    "cdm_source",
];

/// The tables that link the ids of OMOP rows to the FHIR resources they are
/// from. They are not OMOP tables, so they go in a folder of their own.
const LINKS: [&str; 3] = ["etl_person", "etl_visit", "etl_event"];
const LINKS_DIR: &str = "etl";

/// The files of a vocabulary that are read.
const VOCABULARY: [&str; 3] = ["CONCEPT.csv", "CONCEPT_RELATIONSHIP.csv", "VOCABULARY.csv"];

/// The most rows that are shown of a list of codes or reasons.
const SHOWN: usize = 200;

/// Writes the lists that say how a conversion went, from the folder with its
/// tables.
const REPORT: &str = "
COPY (FROM 'parquet/etl_unmapped/*.parquet') TO 'unmapped.csv' (HEADER);
COPY (FROM 'parquet/etl_exclusion/*.parquet') TO 'left_out.csv' (HEADER);
COPY (
  SELECT
    (SELECT any_value(vocabulary_version) FROM 'parquet/cdm_source/*.parquet'),
    (SELECT count(*) FROM 'parquet/etl_unmapped/*.parquet'),
    (SELECT coalesce(sum(n), 0) FROM 'parquet/etl_unmapped/*.parquet'),
    (SELECT count(*) FROM 'parquet/etl_event/*.parquet' WHERE excluded IS NULL)
) TO 'about.csv' (HEADER);";

/// The folders that are the same for every conversion, and their file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folders {
    /// A folder that is read where it is. The one that was loaded, if any,
    /// is used in its place.
    pub vocabulary: String,
    pub code_maps: String,
}

impl Folders {
    pub fn read(settings: &Path) -> Folders {
        settings::read(&Self::path(settings)).unwrap_or_default()
    }

    pub fn write(&self, settings: &Path) -> Result<(), String> {
        settings::write(&Self::path(settings), self)
    }

    fn path(settings: &Path) -> PathBuf {
        settings.join("omop.json")
    }
}

/// What the names of the vocabulary's files in `dir` end with after `.csv`:
/// nothing, or `.zst` or `.gz` when they are compressed. `None` when one of
/// them is not there.
fn vocabulary_suffix(dir: &Path) -> Option<&'static str> {
    ["", ".zst", ".gz"].into_iter().find(|suffix| {
        VOCABULARY
            .iter()
            .all(|name| dir.join(format!("{name}{suffix}")).is_file())
    })
}

/// What the window asks to have converted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversion {
    input: PathBuf,
    vocabulary: PathBuf,
    suffix: &'static str,
    /// The CSV files that take local codes to ones the vocabulary has.
    code_maps: Vec<PathBuf>,
    pub out: PathBuf,
}

impl Conversion {
    /// The conversion for the text typed into the window, or what is wrong
    /// with it.
    pub fn from_fields(input: &str, folders: &Folders, out: &str) -> Result<Conversion, String> {
        let input = typed_folder(input);
        if input.as_os_str().is_empty() {
            return Err("Choose the folder of an export.".into());
        }
        let types = types_in(&input).map_err(|e| format!("Could not read the folder: {e}"))?;
        if !types.contains("Patient") {
            return Err("The folder has no Patient.ndjson. \
                        Every row of OMOP belongs to a person, so export Patient too."
                .into());
        }
        let vocabulary = typed_folder(&folders.vocabulary);
        if vocabulary.as_os_str().is_empty() {
            return Err("Load a vocabulary first.".into());
        }
        let suffix = vocabulary_suffix(&vocabulary)
            .ok_or_else(|| format!("The vocabulary folder must have {}.", VOCABULARY.join(", ")))?;
        let code_maps = match folders.code_maps.trim() {
            "" => Vec::new(),
            dir => csv_files(&typed_folder(dir))?,
        };
        let out = typed_folder(out);
        if out.as_os_str().is_empty() {
            return Err("Choose a folder for the OMOP tables.".into());
        }
        Ok(Conversion {
            input,
            vocabulary,
            suffix,
            code_maps,
            out,
        })
    }
}

fn csv_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("Could not read the folder of code maps: {e}"))?;
    let files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "csv"))
        .collect();
    if files.is_empty() {
        return Err("The folder of code maps has no CSV files.".into());
    }
    Ok(files)
}

/// The duckdb program that conversions and queries use.
pub fn find_duckdb() -> Option<PathBuf> {
    find_program("duckdb")
}

/// The program `name`: the one beside fhir-pipes, which comes with the app,
/// else the first on the PATH, else in the places it is installed to. An app
/// that is opened from the Finder has a short PATH.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let fhir_pipes = process::program();
    let beside = fhir_pipes.parent().map(Path::to_path_buf);
    beside
        .into_iter()
        .chain(std::env::split_paths(&path))
        .chain([
            home.join(".local/bin"),
            home.join(".duckdb/cli/latest"),
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
        ])
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|program| {
            std::fs::metadata(program)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[derive(Serialize)]
struct Config<'a> {
    data: &'a Path,
    views: &'a str,
    libraries: [&'a str; 1],
    tables: TablesSection<'a>,
    tools: ToolsSection<'a>,
}

#[derive(Serialize)]
struct TablesSection<'a> {
    strip_prefix: [&'a str; 1],
}

#[derive(Serialize)]
struct ToolsSection<'a> {
    duckdb: &'a Path,
}

/// Folders a conversion reads and writes, removed when this is dropped.
pub struct Work {
    /// The package, and links to the resources, vocabulary and code maps.
    source: Arc<TempDir>,
    /// What `refresh` writes, on the same disk as `out`.
    partial: Arc<TempDir>,
    suffix: &'static str,
    out: PathBuf,
    /// Keeps the vocabulary as it is until the conversion has ended.
    _vocabulary: Option<Lock>,
}

impl Work {
    pub fn holding(mut self, vocabulary: Option<Lock>) -> Work {
        self._vocabulary = vocabulary;
        self
    }

    pub fn new(conversion: &Conversion, duckdb: &Path) -> std::io::Result<Work> {
        settings::make_private_dir(&conversion.out)?;
        let work = Work {
            source: Arc::new(tempfile::tempdir()?),
            partial: Arc::new(
                tempfile::Builder::new()
                    .prefix(".fhir-pipes-")
                    .tempdir_in(&conversion.out)?,
            ),
            suffix: conversion.suffix,
            out: conversion.out.clone(),
            _vocabulary: None,
        };
        let folder = |name: &str| {
            let dir = work.at(name);
            std::fs::create_dir(&dir).map(|()| dir)
        };
        for (name, files) in [("views", VIEWS), ("libraries", LIBRARIES)] {
            let dir = folder(name)?;
            for (name, text) in files {
                std::fs::write(dir.join(name), text)?;
            }
        }
        // Links have names of their own, as a path with a `*` or a `[` would
        // be taken as a pattern.
        let vocabulary = std::path::absolute(&conversion.vocabulary)?;
        let dir = folder("vocabulary")?;
        for name in VOCABULARY {
            let name = format!("{name}{}", work.suffix);
            symlink(vocabulary.join(&name), dir.join(&name))?;
        }
        let dir = folder("code-maps")?;
        std::fs::write(dir.join("none.csv"), NO_CODES)?;
        for (i, file) in conversion.code_maps.iter().enumerate() {
            symlink(std::path::absolute(file)?, dir.join(format!("{i}.csv")))?;
        }
        let input = std::path::absolute(&conversion.input)?;
        let dir = folder("in")?;
        for name in read_types() {
            let file = format!("{name}.ndjson");
            if input.join(&file).is_file() {
                symlink(input.join(&file), dir.join(&file))?;
            }
        }
        let config = Config {
            data: work.partial.path(),
            views: "views",
            libraries: ["built"],
            tables: TablesSection {
                strip_prefix: ["omop_"],
            },
            tools: ToolsSection { duckdb },
        };
        let config = toml::to_string(&config).map_err(std::io::Error::other)?;
        std::fs::write(work.at("fhir-pipes.toml"), config)?;
        Ok(work)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.source.path().join(name)
    }

    /// Makes the SQL Libraries that `convert` runs.
    pub fn build(&self) -> Call {
        Call::new(
            vec![
                "libraries".into(),
                "build".into(),
                self.at("libraries").into(),
                "--out".into(),
                self.at("built").into(),
            ],
            Vec::new(),
        )
        .keeping(&self.source)
    }

    pub fn convert(&self) -> Call {
        let mut args = vec![
            "refresh".into(),
            "--config".into(),
            self.at("fhir-pipes.toml").into(),
            "--input".into(),
            self.at("in").into(),
            "--only".into(),
            "views,libraries".into(),
        ];
        args.extend(progress::args());
        let dir = |name| self.at(name).display().to_string();
        Call::new(
            args,
            vec![
                ("OMOP_VOCABULARY", dir("vocabulary")),
                ("OMOP_VOCABULARY_SUFFIX", self.suffix.to_string()),
                ("OMOP_CODE_MAPS", dir("code-maps")),
            ],
        )
        .keeping(&self.source)
        .keeping(&self.partial)
    }

    /// Writes how it went. It is run by duckdb and not by fhir-pipes.
    pub fn report(&self) -> Call {
        // Without the settings and statements of a person's own ~/.duckdbrc.
        let args = ["-init", "/dev/null", "-c", REPORT];
        // An agent mode, where there is one, changes what it prints.
        let env = vec![("DUCKDB_AGENT_MODE", "0".to_string())];
        Call::new(args.map(Into::into).into(), env)
            .in_dir(self.partial.path())
            .keeping(&self.partial)
    }

    pub fn last_error(&self) -> Option<String> {
        // Nothing else has refreshed this folder.
        last_error(self.partial.path(), Timestamp::UNIX_EPOCH)
    }

    /// Moves the tables into the output folder, replacing earlier ones, for
    /// their owner only: they hold patient data.
    pub fn finish(self) -> Result<Summary, String> {
        let failed = |e: &dyn std::fmt::Display| format!("Could not save the tables: {e}");
        let from = self.partial.path();
        let contents = Contents::read(from).ok_or("The conversion wrote no list of its tables.")?;
        let list = |name: &str| read_rows(&from.join(name), SHOWN).map_err(|e| failed(&e));
        let about = list("about.csv")?;
        let about = |i: usize| {
            let row = about.rows.first();
            row.and_then(|row| row.get(i)).cloned().unwrap_or_default()
        };
        let count = |i| about(i).parse().unwrap_or(0);
        let summary = Summary {
            rows: contents.rows,
            vocabulary: about(0),
            unmapped: list("unmapped.csv")?,
            unmapped_codes: count(1),
            unmapped_rows: count(2),
            coded_rows: count(3),
            left_out: list("left_out.csv")?,
            out: self.out.clone(),
        };
        let links = self.out.join(LINKS_DIR);
        settings::make_private_dir(&links).map_err(|e| failed(&e))?;
        let table = |name: &str| from.join("parquet").join(name).join("part-0.parquet");
        let tables = TABLES
            .iter()
            .map(|name| (table(name), self.out.join(format!("{name}.parquet"))));
        let linking = LINKS
            .iter()
            .map(|name| (table(name), links.join(format!("{name}.parquet"))));
        let lists =
            ["unmapped.csv", "left_out.csv"].map(|name| (from.join(name), links.join(name)));
        for (made, kept) in tables.chain(linking).chain(lists) {
            std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o600))
                .and_then(|()| std::fs::rename(&made, &kept))
                .map_err(|e| failed(&e))?;
        }
        Ok(summary)
    }
}

/// The resource types that the views read.
fn read_types() -> Vec<&'static str> {
    let mut types: Vec<_> = VIEWS
        .iter()
        .filter_map(|(_, json)| {
            let (_, rest) = json.split_once("\"resource\": \"")?;
            Some(rest.split_once('"')?.0)
        })
        .collect();
    types.sort_unstable();
    types.dedup();
    types
}

/// How a conversion went.
#[derive(Debug)]
pub struct Summary {
    rows: BTreeMap<String, u64>,
    /// The release of the vocabulary.
    pub vocabulary: String,
    /// The codes with no OMOP concept, the most used first.
    pub unmapped: Rows,
    pub unmapped_codes: u64,
    /// How many of the `coded_rows` have one of those codes.
    pub unmapped_rows: u64,
    pub coded_rows: u64,
    /// Resource types and reasons, with how many resources have no row.
    pub left_out: Rows,
    pub out: PathBuf,
}

impl Summary {
    /// The OMOP tables, with the rows of each.
    pub fn tables(&self) -> impl Iterator<Item = (&'static str, u64)> {
        TABLES
            .map(|name| (name, self.rows.get(name).copied().unwrap_or(0)))
            .into_iter()
    }

    /// The folder with the links to FHIR and the two lists.
    pub fn links(&self) -> PathBuf {
        self.out.join(LINKS_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::collect;

    fn example() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/omop")
    }

    fn folders(vocabulary: &Path) -> Folders {
        Folders {
            vocabulary: vocabulary.display().to_string(),
            code_maps: String::new(),
        }
    }

    #[test]
    fn the_app_has_every_file_of_the_package() {
        for (dir, files) in [("views", VIEWS), ("libraries", LIBRARIES)] {
            let mut there: Vec<String> = std::fs::read_dir(example().join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            there.sort();
            let listed: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
            assert_eq!(listed, there);
        }
        let types = read_types();
        assert!(types.len() == 9 && types.contains(&"Patient"), "{types:?}");
    }

    #[test]
    fn what_is_missing_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().display().to_string();
        let vocabulary = example().join("tests/sample/vocabulary");
        let good = folders(&vocabulary);
        let wrong = |input: &str, folders: &Folders, out: &str| {
            Conversion::from_fields(input, folders, out).unwrap_err()
        };
        assert!(wrong("", &good, "/x").contains("folder of an export"));
        assert!(wrong(&input, &good, "/x").contains("Patient"));
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        assert!(wrong(&input, &Folders::default(), "/x").contains("Load a vocabulary"));
        assert!(wrong(&input, &folders(dir.path()), "/x").contains("CONCEPT.csv"));
        assert!(wrong(&input, &good, " ").contains("for the OMOP tables"));
        let maps = Folders {
            code_maps: input.clone(),
            ..good.clone()
        };
        assert!(wrong(&input, &maps, "/x").contains("no CSV files"));
        assert!(Conversion::from_fields(&input, &good, "/x").is_ok());

        // Compressed files are found too, but not a mix.
        for name in VOCABULARY {
            assert_eq!(vocabulary_suffix(dir.path()), None);
            std::fs::write(dir.path().join(format!("{name}.zst")), "").unwrap();
        }
        assert_eq!(vocabulary_suffix(dir.path()), Some(".zst"));
    }

    /// Runs the whole conversion when there is a fhir-pipes and a duckdb.
    #[test]
    fn the_sample_is_converted() {
        let program = std::env::var_os(crate::process::PROGRAM_ENV);
        let (Some(program), Some(duckdb)) = (program, find_duckdb()) else {
            eprintln!("skipped: it needs FHIR_PIPES_BIN and duckdb");
            return;
        };
        let sample = example().join("tests/sample");
        let dir = tempfile::tempdir().unwrap();
        // A name that would be taken as a pattern.
        let out = dir.path().join("omop [1]");
        let conversion = Conversion::from_fields(
            &sample.join("in").display().to_string(),
            &Folders {
                vocabulary: sample.join("vocabulary").display().to_string(),
                code_maps: sample.join("code-maps").display().to_string(),
            },
            &out.display().to_string(),
        )
        .unwrap();
        let work = Work::new(&conversion, &duckdb).unwrap();
        for (program, call) in [
            (Path::new(&program), work.build()),
            (Path::new(&program), work.convert()),
            (&duckdb, work.report()),
        ] {
            let (_run, events) = call.start(program).unwrap();
            let (lines, outcome) = collect(&events);
            assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        }
        let summary = work.finish().unwrap();
        let rows: BTreeMap<_, _> = summary.tables().collect();
        assert_eq!(rows["condition_occurrence"], 10);
        assert!(rows["person"] > 0);
        assert!(!summary.vocabulary.is_empty());
        assert_eq!(summary.unmapped.rows.len() as u64, summary.unmapped_codes);
        assert!(summary.unmapped_rows <= summary.coded_rows);
        assert!(!summary.left_out.rows.is_empty());
        assert!(out.join("person.parquet").is_file());
        assert!(summary.links().join("etl_event.parquet").is_file());
        // Nothing else is left there.
        let left = std::fs::read_dir(&out).unwrap().count();
        assert_eq!(left, TABLES.len() + 1);
    }
}
