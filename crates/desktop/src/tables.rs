// ABOUTME: Makes tables from a folder of NDJSON with `fhir-pipes views run`, and previews one.
// ABOUTME: Results are written to a private temporary folder and moved into place when complete.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::TempDir;

use crate::process::Call;
use crate::progress;
use crate::views::View;

/// A preview runs the view on this many of the file's first resources.
const PREVIEW_RESOURCES: usize = 100;
/// A view can make several rows of one resource; a preview shows this many.
const PREVIEW_ROWS: usize = 500;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Csv,
    Parquet,
}

impl Format {
    pub const ALL: [Format; 2] = [Format::Csv, Format::Parquet];

    pub fn title(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Parquet => "Parquet",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Parquet => "parquet",
        }
    }

    /// `path` as the name of a file of this kind: what was typed can lack
    /// the ending.
    pub fn named(self, path: &Path) -> PathBuf {
        let ending = path.extension().and_then(|e| e.to_str());
        if ending.is_some_and(|e| e.eq_ignore_ascii_case(self.extension())) {
            return path.to_path_buf();
        }
        let mut name = path.as_os_str().to_owned();
        name.push(".");
        name.push(self.extension());
        name.into()
    }
}

/// The resource types `dir` has an NDJSON file of.
pub fn types_in(dir: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut types = BTreeSet::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "ndjson")
            && path.is_file()
            && let Some(name) = path.file_stem().and_then(|s| s.to_str())
            && !name.starts_with('.')
        {
            types.insert(name.to_string());
        }
    }
    Ok(types)
}

fn file_of(input: &Path, view: &View) -> PathBuf {
    input.join(format!("{}.ndjson", view.resource))
}

/// Folders a run reads and writes, removed when this is dropped.
pub struct Work {
    /// `views` and `in`.
    source: Arc<TempDir>,
    /// The tables as they are written, on the same disk as `out`.
    partial: Arc<TempDir>,
    out: PathBuf,
    format: Format,
}

impl Work {
    /// Prepares to make a table of each of `views` in `out` from the files
    /// in `input`.
    pub fn new(input: &Path, out: &Path, views: &[&View], format: Format) -> std::io::Result<Work> {
        // `views run` reads every file below its input, so it is given only
        // the files the views need.
        let input = std::path::absolute(input)?;
        std::fs::create_dir_all(out)?;
        let work = Work {
            source: Arc::new(tempfile::tempdir()?),
            partial: Arc::new(
                tempfile::Builder::new()
                    .prefix(".fhir-pipes-")
                    .tempdir_in(out)?,
            ),
            out: out.to_path_buf(),
            format,
        };
        std::fs::create_dir(work.views())?;
        std::fs::create_dir(work.input())?;
        let mut linked = BTreeSet::new();
        for view in views {
            std::fs::write(work.views().join(format!("{}.json", view.name)), &view.json)?;
            if linked.insert(&view.resource) {
                std::os::unix::fs::symlink(file_of(&input, view), file_of(&work.input(), view))?;
            }
        }
        Ok(work)
    }

    fn views(&self) -> PathBuf {
        self.source.path().join("views")
    }

    fn input(&self) -> PathBuf {
        self.source.path().join("in")
    }

    pub fn call(&self) -> Call {
        let mut args: Vec<OsString> = vec![
            "views".into(),
            "run".into(),
            self.views().into(),
            "--input".into(),
            self.input().into(),
            "--out".into(),
            self.partial.path().into(),
        ];
        if self.format == Format::Parquet {
            args.extend(["--output", "parquet", "--parquet-temporal", "native"].map(Into::into));
        }
        args.extend(progress::args());
        Call::new(args, Vec::new())
            .keeping(&self.source)
            .keeping(&self.partial)
    }

    /// Moves the tables into the output folder, replacing earlier ones, for
    /// their owner only: they hold patient data.
    pub fn finish(self) -> std::io::Result<()> {
        for entry in std::fs::read_dir(self.partial.path())? {
            let entry = entry?;
            put(&entry.path(), &self.out.join(entry.file_name()))?;
        }
        Ok(())
    }

    /// Moves the table of `view` to `file`, which is in the output folder.
    pub fn finish_as(self, view: &str, file: &Path) -> std::io::Result<()> {
        let made = format!("{view}.{}", self.format.extension());
        put(&self.partial.path().join(made), file)
    }
}

fn put(made: &Path, file: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(made, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(made, file)
}

/// The table and its number of rows in a line `Patients → out/Patients.csv (2 rows)`.
pub fn table_made(line: &str) -> Option<(&str, u64)> {
    let (name, rest) = line.split_once(" → ")?;
    let rows = rest.rsplit_once(" (")?.1.strip_suffix(" rows)")?;
    Some((name, rows.parse().ok()?))
}

/// A run of one view on the first resources of its file.
pub struct PreviewWork {
    dir: Arc<TempDir>,
    /// How many resources it runs on.
    pub resources: usize,
}

impl PreviewWork {
    pub fn new(input: &Path, view: &View) -> std::io::Result<PreviewWork> {
        let dir = Arc::new(tempfile::tempdir()?);
        let mut resources = 0;
        std::fs::write(dir.path().join("view.json"), &view.json)?;
        let mut sample = std::fs::File::create(dir.path().join("in.ndjson"))?;
        let file = BufReader::new(std::fs::File::open(file_of(input, view))?);
        for line in file.split(b'\n').take(PREVIEW_RESOURCES) {
            sample.write_all(&line?)?;
            sample.write_all(b"\n")?;
            resources += 1;
        }
        Ok(PreviewWork { dir, resources })
    }

    pub fn call(&self) -> Call {
        let at = |name| self.dir.path().join(name).into();
        Call::new(
            vec![
                "views".into(),
                "run".into(),
                at("view.json"),
                "--input".into(),
                at("in.ndjson"),
                "--out".into(),
                at("out.csv"),
            ],
            Vec::new(),
        )
        .keeping(&self.dir)
    }

    pub fn rows(&self) -> Result<Rows, csv::Error> {
        read_rows(&self.dir.path().join("out.csv"), PREVIEW_ROWS)
    }
}

/// The first `most` rows of a CSV table.
pub fn read_rows(file: &Path, most: usize) -> Result<Rows, csv::Error> {
    let mut reader = csv::Reader::from_path(file)?;
    let columns = reader.headers()?.iter().map(str::to_string).collect();
    let mut rows = Vec::new();
    let mut more = false;
    for record in reader.records() {
        let record = record?;
        if rows.len() == most {
            more = true;
            break;
        }
        rows.push(record.iter().map(str::to_string).collect());
    }
    Ok(Rows {
        columns,
        rows,
        more,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// There were more rows than are kept here.
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};
    use crate::views::starters;

    fn patients() -> View {
        starters()[0].clone()
    }

    #[test]
    fn tables_are_moved_into_place_only_when_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (input, out) = (dir.path().join("raw"), dir.path().join("raw/tables"));
        std::fs::create_dir(&input).unwrap();
        for file in ["Patient.ndjson", "Encounter.ndjson"] {
            std::fs::write(input.join(file), "{}\n").unwrap();
        }
        // Lists what it was given, and writes a table.
        let program = script(
            dir.path(),
            r#"ls "$3" "$5"; echo id > "$7/Patients.csv"; echo "$8 $9""#,
        );
        let names = |dir: &Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        };
        let run = |format| {
            let work = Work::new(&input, &out, &[&patients()], format).unwrap();
            let (_run, events) = work.call().start(&program).unwrap();
            let (lines, outcome) = collect(&events);
            assert_eq!(outcome, Outcome::Succeeded);
            (work, lines.join(" "))
        };
        let (work, lines) = run(Format::Parquet);
        assert!(lines.contains("Patients.json") && lines.contains("Patient.ndjson"));
        assert!(!lines.contains("Encounter"), "{lines}");
        assert!(lines.ends_with("--output parquet"), "{lines}");
        drop(work);
        assert!(names(&out).is_empty());

        run(Format::Csv).0.finish().unwrap();
        assert_eq!(names(&out), ["Patients.csv"]);
        let mode = std::fs::metadata(out.join("Patients.csv"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);

        let file = out.join("My patients.csv");
        run(Format::Csv).0.finish_as("Patients", &file).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "id\n");
        assert_eq!(names(&out).len(), 2);
    }

    #[test]
    fn a_file_name_gets_the_ending_of_its_format() {
        let named = |format: Format, name: &str| format.named(Path::new(name));
        assert_eq!(named(Format::Csv, "/a/b.CSV"), Path::new("/a/b.CSV"));
        assert_eq!(named(Format::Parquet, "/a/b"), Path::new("/a/b.parquet"));
        assert_eq!(named(Format::Csv, "/a/v1.2"), Path::new("/a/v1.2.csv"));
    }

    #[test]
    fn a_preview_reads_only_the_first_resources() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Patient.ndjson"), "{}\n".repeat(150)).unwrap();
        // One row per resource, then a value with a line break in it.
        let program = script(
            dir.path(),
            r#"(echo id,note; sed 's/.*/x,/' "$5"; printf 'y,"a\nb"\n') > "$7""#,
        );
        let work = PreviewWork::new(dir.path(), &patients()).unwrap();
        let (_run, events) = work.call().start(&program).unwrap();
        assert_eq!(collect(&events).1, Outcome::Succeeded);
        let rows = work.rows().unwrap();
        assert_eq!(work.resources, PREVIEW_RESOURCES);
        assert_eq!(rows.columns, ["id", "note"]);
        assert_eq!(rows.rows.len(), PREVIEW_RESOURCES + 1);
        assert_eq!(rows.rows.last().unwrap(), &["y", "a\nb"]);
        assert!(!rows.more);
    }

    #[test]
    fn the_rows_of_a_table_are_read_from_its_line() {
        assert_eq!(
            table_made("Patients → /data (old)/Patients.csv (12 rows)"),
            Some(("Patients", 12))
        );
        assert_eq!(table_made("compiling view Bad: error"), None);
    }

    #[test]
    fn the_types_are_those_with_an_ndjson_file() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["Patient.ndjson", ".x.ndjson", "notes.txt"] {
            std::fs::write(dir.path().join(file), "").unwrap();
        }
        assert_eq!(
            types_in(dir.path()).unwrap(),
            BTreeSet::from(["Patient".to_string()])
        );
        assert!(types_in(&dir.path().join("none")).is_err());
    }
}
