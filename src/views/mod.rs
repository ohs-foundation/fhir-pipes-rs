//! `fhir-pipes views`: run, check and test SQL-on-FHIR ViewDefinitions
//! directly, without a warehouse. Ported from the octofhir-sof command-line
//! tool; the work is done by fhir-pipes-sof and fhir-pipes-sof-lint.
//!
//!   run       run views over FHIR files (or PostgreSQL) and write the rows
//!   sql       generate the SQL for a view, or a CREATE TABLE for its columns
//!   validate  check a view's structure against the spec, offline
//!   lint      check a view's FHIRPath against the FHIR core types, a FHIR package, or the
//!             shareable subset
//!   fields    list the fields of a FHIR type
//!   test      run SQL-on-FHIR test-case files
//!
//! `rows` runs views and writes their rows, `check` reports validate's and
//! lint's findings, `fields` lists a type's fields, `test_cases` runs test-case
//! files, and `run` finds views and runs them in memory for `views run` and
//! `refresh`.

mod check;
mod diagnostic;
mod fields;
mod rows;
pub mod run;
mod test_cases;

pub(crate) use diagnostic::position;

pub(crate) use rows::{close_sink, open_sink, select_writer};

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use fhir_pipes_sof::{SqlGenerator, ViewDefinition};
use fhir_pipes_sof_lint::{lint_core, lint_shareable, validate_structure};

use crate::error::{Findings, usage};
use crate::progress::ProgressArgs;
use crate::redact::DATABASE_URL_ENV;

use check::{ReportFormat, package_findings, report_findings};
use run::{discover, parse_view};

#[derive(clap::Args, Debug)]
pub struct ViewsArgs {
    #[command(subcommand)]
    command: ViewsCommand,
    /// Disable coloured output (also honours the NO_COLOR environment variable).
    #[arg(long, global = true)]
    no_color: bool,
}

impl ViewsArgs {
    /// How to report progress, which only `views run` has an option for.
    pub fn progress(&self) -> ProgressArgs {
        match &self.command {
            ViewsCommand::Run { progress, .. } => *progress,
            _ => ProgressArgs::default(),
        }
    }
}

#[derive(clap::Subcommand, Debug)]
enum ViewsCommand {
    /// Run a ViewDefinition, or a directory of them, and write the rows. Runs
    /// against FHIR files with --input (no database) or against PostgreSQL
    /// with --db.
    Run {
        /// A ViewDefinition JSON file, or a directory of them (such as an IG
        /// build's fsh-generated/resources). A directory runs every view in one
        /// pass, writing one file per view into the --out directory.
        view: PathBuf,
        /// FHIR resources to run against, with no database: an NDJSON file, a
        /// Bundle, a JSON resource or array, a directory of such files
        /// (subdirectories included), or `-` to read from stdin. A file ending
        /// in `.gz` is read as gzip. `urn:uuid` references within a Bundle are
        /// resolved to Type/id.
        #[arg(long)]
        input: Option<PathBuf>,
        /// PostgreSQL connection URL, for a database holding FHIR resources as
        /// JSONB: one table per resource type, named as the type in lower case,
        /// with `resource` (JSONB) and `status` columns. Rows whose status is
        /// `deleted` are skipped. Not used with --input, which wins over
        /// FHIR_PIPES_DATABASE_URL.
        #[arg(long, env = DATABASE_URL_ENV)]
        db: Option<String>,
        /// Output format: csv, ndjson, json or parquet.
        #[arg(long, default_value = "csv")]
        output: String,
        /// Write to this file (a directory for a directory of views) instead
        /// of stdout. A file ending in `.gz` is written as gzip, except for
        /// Parquet, which is refused.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Parquet only: how date, dateTime, instant and time columns are
        /// encoded. `text` keeps the FHIR string (the spec default); `native`
        /// writes Arrow Date32 / Timestamp(µs, UTC) / Time64(µs), flooring
        /// partial dates (`2026`, `2026-03`) to the start of the period and
        /// writing a dateTime in a date column as its date part as written.
        #[arg(long, default_value = "text", value_parser = ["text", "native"])]
        parquet_temporal: String,
        /// Threads for parsing --input and evaluating views on it (default:
        /// the number of CPUs). Rows keep the input order whatever the count.
        #[arg(long)]
        threads: Option<usize>,
        #[command(flatten)]
        progress: ProgressArgs,
    },
    /// Generate SQL from a ViewDefinition, offline. Emits a PostgreSQL SELECT
    /// over FHIR JSONB by default; --dialect duckdb emits DuckDB SQL. With
    /// --ddl, emits a CREATE TABLE for the view's output columns instead.
    Sql {
        /// The ViewDefinition JSON file.
        view: PathBuf,
        /// Emit a CREATE TABLE statement for the output columns instead of the
        /// SELECT query.
        #[arg(long)]
        ddl: bool,
        /// SQL dialect. For --ddl: ansi (the default, spec types), postgres or
        /// duckdb. For the SELECT: postgres (the default) or duckdb; ansi is
        /// treated as postgres.
        #[arg(long, default_value = "ansi")]
        dialect: String,
        /// Table name for --ddl (default: the view's name, or the resource
        /// name with `_view`).
        #[arg(long)]
        table: Option<String>,
    },
    /// Check a ViewDefinition's structure against the spec, offline: SQL-safe
    /// names, one iteration construct per select, unique column names,
    /// consistent unionAll branches. Exits non-zero on an error.
    Validate {
        /// The ViewDefinition JSON file.
        view: PathBuf,
        /// Emit findings as JSON instead of a report.
        #[arg(long)]
        json: bool,
        /// Emit findings as SARIF 2.1.0, for CI code scanning.
        #[arg(long, conflicts_with = "json")]
        sarif: bool,
    },
    /// Check a ViewDefinition's structure and its FHIRPath selectors against
    /// the FHIR R4 and R5 core types built in, or against a FHIR package with
    /// --package (FH01–FH10 either way); with --shareable, also against the
    /// ShareableViewDefinition subset (FH11). Exits non-zero on an error.
    Lint {
        /// The ViewDefinition JSON file.
        view: PathBuf,
        /// FHIR package to check against in place of the built-in core
        /// types: a package.tgz (path or https URL), an unpacked package or
        /// directory of JSON resources, name#version in the local FHIR
        /// package cache (~/.fhir/packages), or a name with --version.
        #[arg(long)]
        package: Option<String>,
        /// Version of the package --package names (e.g. hl7.fhir.r4.core
        /// with 4.0.1): taken from the local FHIR package cache, else
        /// downloaded from the FHIR package registry (packages.fhir.org).
        #[arg(long)]
        version: Option<String>,
        /// Flag any FHIRPath function, operator or literal outside the
        /// portable subset that every SQL-on-FHIR engine must support.
        #[arg(long)]
        shareable: bool,
        /// Exempt an engine-specific FHIRPath function from the --shareable
        /// check. Repeatable.
        #[arg(long = "allow-fn", value_name = "NAME")]
        allow_fn: Vec<String>,
        /// Emit findings as JSON instead of a report.
        #[arg(long)]
        json: bool,
        /// Emit findings as SARIF 2.1.0, for CI code scanning.
        #[arg(long, conflicts_with = "json")]
        sarif: bool,
    },
    /// List the fields of a FHIR R4 or R5 type, for writing a view's paths;
    /// with no type, list the resource types.
    Fields {
        /// A resource type or datatype, such as Patient or HumanName.
        #[arg(value_name = "TYPE")]
        type_name: Option<String>,
        /// Print them as JSON, with the fields of every type they lead to.
        #[arg(long)]
        json: bool,
    },
    /// Run SQL-on-FHIR test-case files (the official content-test format:
    /// `{resources, tests: [{title, view, expect | expectCount | expectColumns
    /// | expectError}]}`) in memory and report each case. Exits non-zero on any
    /// failure.
    ///
    /// A test can have `resources` of its own in place of the file's. One with
    /// no `view` tests the view its file is named after: `views/Names.json`
    /// for `views/tests/Names.json`.
    Test {
        /// A test-case JSON file, or a directory of them.
        manifest: PathBuf,
        /// Run every test with this ViewDefinition in place of its own.
        #[arg(long)]
        view: Option<PathBuf>,
        /// Print each test's result, and the rows its view gave, as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub fn run(args: &ViewsArgs) -> Result<()> {
    let color = diagnostic::use_color(args.no_color);
    // Package loading and PostgreSQL are async; view evaluation on files runs
    // on threads of its own inside the runtime.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the async runtime")?
        .block_on(run_command(&args.command, color))
}

/// Read one ViewDefinition file, returning its text (for diagnostic spans)
/// and the parsed view.
/// A view that cannot be read or parsed is a usage error.
fn read_view(path: &Path) -> Result<(String, ViewDefinition)> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("reading ViewDefinition {}", path.display()))
        .map_err(usage)?;
    serde_json::from_str::<serde::de::IgnoredAny>(&text)
        .with_context(|| format!("{} is not valid JSON", path.display()))
        .map_err(usage)?;
    let (_, view) = parse_view(&text)
        // Read from the text, an error says where it is.
        .map_err(|e| match serde_json::from_str::<ViewDefinition>(&text) {
            Err(placed) => placed.into(),
            Ok(_) => e,
        })
        .with_context(|| format!("parsing ViewDefinition {}", path.display()))
        .map_err(usage)?
        .with_context(|| format!("{} is not a ViewDefinition", path.display()))
        .map_err(usage)?;
    Ok((text, view))
}

/// One view, or every view in a directory keyed by its name. A directory is
/// read as `refresh` reads it: non-view JSON is skipped, an IG build's form is
/// accepted, and a view with a structural error stops the run.
fn load_views(path: &Path) -> Result<Vec<(String, ViewDefinition)>> {
    if path.is_dir() {
        let views = discover(path, &[]).map_err(usage)?;
        if views.is_empty() {
            return Err(usage(anyhow::anyhow!(
                "no ViewDefinitions in {}",
                path.display()
            )));
        }
        Ok(views.into_iter().map(|v| (v.name, v.definition)).collect())
    } else {
        let (_, view) = read_view(path)?;
        let name = view
            .name
            .clone()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "view".to_string());
        Ok(vec![(name, view)])
    }
}

/// The default --ddl table name: the view's name, else `<resource>_view`.
fn default_table_name(view: &ViewDefinition) -> String {
    view.name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("{}_view", view.resource.to_lowercase()))
}

async fn run_command(command: &ViewsCommand, color: bool) -> Result<()> {
    match command {
        ViewsCommand::Sql {
            view,
            ddl,
            dialect,
            table,
        } => sql(view, *ddl, dialect, table.as_deref()),
        ViewsCommand::Run {
            view,
            input,
            db,
            output,
            out,
            parquet_temporal,
            threads,
            progress: _,
        } => {
            // --db typed beside --input is a mistake; FHIR_PIPES_DATABASE_URL
            // set in the environment is not, and --input wins over it.
            if input.is_some()
                && db.is_some()
                && std::env::var(DATABASE_URL_ENV).ok().as_deref() != db.as_deref()
            {
                return Err(usage(anyhow::anyhow!(
                    "--input and --db name two sources; pass one"
                )));
            }
            rows::run(
                view,
                input.as_ref(),
                db.as_deref(),
                output,
                out.as_ref(),
                parquet_temporal,
                *threads,
            )
            .await
        }
        ViewsCommand::Validate { view, json, sarif } => {
            let origin = view.display().to_string();
            let (source, view) = read_view(view)?;
            let findings = validate_structure(&view);
            let fmt = ReportFormat::from_flags(*json, *sarif);
            if report_findings(&origin, &source, &findings, fmt, color, "valid") {
                return Err(Findings.into());
            }
            Ok(())
        }
        ViewsCommand::Fields { type_name, json } => fields::run(type_name.as_deref(), *json),
        ViewsCommand::Test {
            manifest,
            view,
            json,
        } => {
            let options = test_cases::Options {
                view: view.as_deref(),
                json: *json,
                color,
            };
            test_cases::run(manifest, &options)
        }
        ViewsCommand::Lint {
            view,
            package,
            version,
            shareable,
            allow_fn,
            json,
            sarif,
        } => {
            let origin = view.display().to_string();
            let (source, view) = read_view(view)?;
            let mut findings = match package {
                Some(package) => package_findings(&view, package, version.as_deref()).await?,
                None => lint_core(&view),
            };
            if *shareable {
                findings.extend(lint_shareable(&view, allow_fn));
            }
            let fmt = ReportFormat::from_flags(*json, *sarif);
            if report_findings(&origin, &source, &findings, fmt, color, "no findings") {
                return Err(Findings.into());
            }
            Ok(())
        }
    }
}

/// `views sql`: the SELECT for `view`, or with `ddl` a CREATE TABLE for its
/// columns.
fn sql(view: &Path, ddl: bool, dialect: &str, table: Option<&str>) -> Result<()> {
    let (_, view) = read_view(view)?;
    let dialect: fhir_pipes_sof::Dialect = dialect
        .parse()
        .map_err(|e: String| usage(anyhow::anyhow!(e)))?;
    // A view the generator cannot turn into SQL is the view's fault.
    let generated = SqlGenerator::new()
        .with_dialect(dialect)
        .generate(&view)
        .context("generating SQL")
        .map_err(usage)?;
    if ddl {
        let table = table.map_or_else(|| default_table_name(&view), str::to_string);
        print!(
            "{}",
            fhir_pipes_sof::create_table(&table, &generated.columns, dialect)
        );
    } else {
        println!("{}", generated.sql);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    fn is_usage(err: &anyhow::Error) -> bool {
        crate::error::exit_code(err) == 2
    }

    fn view_json(name: Option<&str>) -> serde_json::Value {
        let mut v = json!({"resourceType": "ViewDefinition", "resource": "Patient",
            "status": "active", "select": [{"column": [{"name": "id", "path": "id"}]}]});
        if let Some(n) = name {
            v["name"] = json!(n);
        }
        v
    }

    #[test]
    fn the_ddl_table_is_the_view_name_else_the_resource() {
        let named = ViewDefinition::from_json(&view_json(Some("patients"))).unwrap();
        assert_eq!(default_table_name(&named), "patients");
        for v in [view_json(None), view_json(Some(""))] {
            let unnamed = ViewDefinition::from_json(&v).unwrap();
            assert_eq!(default_table_name(&unnamed), "patient_view");
        }
    }

    #[test]
    fn a_view_file_or_a_directory_of_them_is_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("v.json");
        fs::write(&file, view_json(None).to_string()).unwrap();
        let views = load_views(&file).unwrap();
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].0, "view");

        let views_dir = dir.path().join("views");
        fs::create_dir(&views_dir).unwrap();
        let err = load_views(&views_dir).unwrap_err();
        assert!(is_usage(&err));
        assert!(
            err.to_string().starts_with("no ViewDefinitions in "),
            "{err}"
        );
        for name in ["b", "a"] {
            fs::write(
                views_dir.join(format!("{name}.json")),
                view_json(Some(name)).to_string(),
            )
            .unwrap();
        }
        let names: Vec<String> = load_views(&views_dir)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn a_file_that_is_not_a_view_is_a_usage_error() {
        let dir = tempfile::tempdir().unwrap();
        let patient = dir.path().join("p.json");
        fs::write(&patient, r#"{"resourceType": "Patient"}"#).unwrap();
        let err = read_view(&patient).unwrap_err();
        assert!(is_usage(&err));
        assert!(
            err.to_string().ends_with("is not a ViewDefinition"),
            "{err}"
        );
        let broken = dir.path().join("b.json");
        fs::write(&broken, "{").unwrap();
        let err = read_view(&broken).unwrap_err();
        assert!(is_usage(&err));
        let shown = format!("{err:#}");
        assert!(
            shown.contains("not valid JSON") && shown.contains("line 1"),
            "{shown}"
        );
        fs::write(
            &broken,
            "{\"resourceType\": \"ViewDefinition\", \"resource\": \"Patient\",\n\"select\": [{\"column\": [{\"name\": \"id\"}]}]}",
        )
        .unwrap();
        let shown = format!("{:#}", read_view(&broken).unwrap_err());
        assert!(
            shown.contains("`path`") && shown.contains("line 2"),
            "{shown}"
        );
        assert!(is_usage(
            &read_view(&dir.path().join("missing.json")).unwrap_err()
        ));
    }
}
