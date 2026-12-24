//! `query`: run one SQL query over folders of Parquet tables with duckdb,
//! and print its rows as JSON.
//!
//! The query can only read, and only the tables' folders:
//! - duckdb's `query()` function takes the SQL as a value and accepts one
//!   SELECT statement, so no other statement can run, and the SQL is never
//!   part of the script given to duckdb.
//! - File access is then limited to the folders, and the settings are locked.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::cli::QueryArgs;
use crate::error::{Findings, PipesError, usage};
use crate::views::position;
use crate::warehouse::libraries_step::read_parquet;
use crate::warehouse::partition::{partition_key, table_files};
use crate::warehouse::sql::{ident, sql_path};
use crate::warehouse::tools;

#[derive(Debug, Deserialize, Serialize)]
struct Column {
    name: String,
    r#type: String,
}

/// What duckdb prints before the rows.
#[derive(Deserialize)]
struct Head {
    columns: Vec<Column>,
}

/// What it prints after them.
#[derive(Deserialize)]
struct Tail {
    elapsed_us: f64,
}

/// Why the query failed. The position is where in the SQL the mistake is,
/// when duckdb says.
#[derive(Debug, Default, PartialEq, Serialize)]
struct QueryError {
    r#type: String,
    message: String,
    /// In bytes.
    offset: Option<usize>,
    length: Option<usize>,
    /// From 1, the column in characters.
    line: Option<usize>,
    column: Option<usize>,
}

enum Outcome {
    /// The result as one line of JSON.
    Done(Vec<u8>),
    Failed(QueryError),
}

pub fn run(args: &QueryArgs) -> Result<()> {
    crate::stop::install();
    let sql = if args.sql == "-" {
        let mut sql = String::new();
        std::io::stdin()
            .read_to_string(&mut sql)
            .context("reading the query from stdin")
            .map_err(usage)?;
        sql
    } else {
        args.sql.clone()
    };
    let Some(program) = tools::find(&args.duckdb) else {
        return Err(usage(anyhow!(
            "{} was not found: install DuckDB (https://duckdb.org/install), or name its program \
             with --duckdb",
            args.duckdb
        )));
    };
    let tables = tables(&args.tables).map_err(usage)?;
    let failed = match duckdb(args, &program, &sql, &tables)? {
        Outcome::Done(out) => return print(&out),
        Outcome::Failed(e) => e,
    };
    print(&serde_json::to_vec(
        &serde_json::json!({ "error": failed }),
    )?)?;
    match (failed.line, failed.column) {
        (Some(line), Some(column)) => eprintln!(
            "fhir-pipes: {} error at line {line}, column {column}: {}",
            failed.r#type, failed.message
        ),
        _ => eprintln!("fhir-pipes: {} error: {}", failed.r#type, failed.message),
    }
    Err(Findings.into())
}

fn print(line: &[u8]) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(line)
        .and_then(|()| out.write_all(b"\n"))
        .context("writing the result")
}

/// The tables in `dirs`, each with the SQL that reads it from the first: a file
/// `<table>.parquet`, as `views run` writes them, or a directory `<table>/`,
/// as a warehouse has them.
fn tables(dirs: &[PathBuf]) -> Result<BTreeMap<String, String>> {
    let mut tables = BTreeMap::new();
    // duckdb's names ignore case.
    let mut seen = HashMap::new();
    for (i, dir) in dirs.iter().enumerate() {
        let known = tables.len();
        let base = match i {
            0 => None,
            _ => Some(absolute(dir)?),
        };
        add_tables(dir, base.as_deref(), &mut tables, &mut seen)?;
        if tables.len() == known {
            let hint = match dir.join("parquet").is_dir() {
                true => "; a warehouse's tables are in its parquet folder",
                false => "",
            };
            bail!("--tables {}: no Parquet tables here{hint}", dir.display());
        }
    }
    Ok(tables)
}

/// Adds the tables in `dir` to `tables`. Their files are named from `base`,
/// or relative to `dir` without one. `seen` has where each table is, by its
/// name in small letters.
fn add_tables(
    dir: &Path,
    base: Option<&Path>,
    tables: &mut BTreeMap<String, String>,
    seen: &mut HashMap<String, PathBuf>,
) -> Result<()> {
    let entries =
        crate::fs::sorted_entries(dir).with_context(|| format!("--tables {}", dir.display()))?;
    let named = |file: &Path| match base {
        Some(base) => base.join(file),
        None => file.to_path_buf(),
    };
    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let (name, sql) = if path.is_dir() {
            let files = table_files(&path, &partition_key(&path, "country"));
            if files.is_empty() {
                continue;
            }
            // Relative, so a folder above the tables named like a partition
            // (`run=7`) is not a column of theirs.
            let files: Vec<PathBuf> = files
                .iter()
                .map(|f| named(f.strip_prefix(dir).unwrap_or(f)))
                .collect();
            (name, read_parquet(&files))
        } else if let Some(table) = name.strip_suffix(".parquet") {
            (table, read_parquet(&[named(Path::new(name))]))
        } else {
            continue;
        };
        if let Some(other) = seen.insert(name.to_lowercase(), path.clone()) {
            bail!(
                "{} and {} are both the table {name}",
                other.display(),
                path.display()
            );
        }
        tables.insert(name.to_string(), sql);
    }
    Ok(())
}

/// `path` without links or `..`, since duckdb compares it with the folder
/// it may read as text. Windows' form of such a path is not one duckdb reads.
fn absolute(path: &Path) -> Result<PathBuf> {
    let absolute = if cfg!(windows) {
        std::path::absolute(path)
    } else {
        fs::canonicalize(path)
    };
    absolute.with_context(|| path.display().to_string())
}

/// The statements that make the tables, close everything else off, run the
/// query in the file `query`, and print, a line each: that the tables are
/// ready, the columns, the rows, and the time the rows took.
fn script(
    tables: &BTreeMap<String, String>,
    dirs: &[PathBuf],
    query: &Path,
    sql: &str,
    limit: u32,
) -> String {
    let dirs: Vec<String> = dirs.iter().map(|dir| sql_path(dir)).collect();
    let mut s = String::from("SET errors_as_json = true;\n");
    for (name, read) in tables {
        s.push_str(&format!(
            "CREATE VIEW {} AS SELECT * FROM {read};\n",
            ident(name)
        ));
    }
    // A position duckdb gives is in the query, or in the statement that runs
    // it. The spaces put the second kind past the end of the query, which
    // tells them apart.
    let spaces = " ".repeat(sql.len() + 1);
    let run = format!("SELECT {spaces}* FROM query(getvariable('fhir_pipes_sql'))");
    s.push_str(&format!(
        "SET VARIABLE fhir_pipes_sql = (SELECT content FROM read_text({query}));\n\
         SET temp_directory = {temp};\n\
         SET autoinstall_known_extensions = false;\n\
         SET allowed_directories = [{dirs}];\n\
         SET enable_external_access = false;\n\
         SET lock_configuration = true;\n\
         SELECT 1 AS ready;\n\
         SELECT list({{'name': column_name, 'type': column_type}}) AS columns \
         FROM (DESCRIBE {run});\n\
         SET VARIABLE fhir_pipes_start = get_current_timestamp();\n\
         {run} LIMIT {rows};\n\
         SELECT epoch_us(get_current_timestamp()) - epoch_us(getvariable('fhir_pipes_start')) \
         AS elapsed_us;\n",
        query = sql_path(query),
        temp = sql_path(&query.with_file_name("spill")),
        dirs = dirs.join(", "),
        rows = u64::from(limit) + 1,
    ));
    s
}

/// Run `sql` with duckdb. An error that is not the query's is an `Err`.
fn duckdb(
    args: &QueryArgs,
    program: &Path,
    sql: &str,
    tables: &BTreeMap<String, String>,
) -> Result<Outcome> {
    let tmp = tempfile::tempdir().context("creating a temporary directory")?;
    let query = absolute(tmp.path())?.join("query.sql");
    let script_file = tmp.path().join("script.sql");
    let (out, err) = (tmp.path().join("out"), tmp.path().join("err"));
    let dirs = args
        .tables
        .iter()
        .map(|dir| absolute(dir))
        .collect::<Result<Vec<_>>>()?;
    let first = args.tables.first().context("no --tables")?;
    fs::write(&query, sql).with_context(|| query.display().to_string())?;
    fs::write(&script_file, script(tables, &dirs, &query, sql, args.limit))
        .with_context(|| script_file.display().to_string())?;
    // Files, not pipes: nothing has to be read while duckdb is waited for.
    // It runs in the first folder, so its own path has to be absolute.
    let program = std::path::absolute(program)?.display().to_string();
    let mut child = tools::duckdb_command(&program)
        .args(["-bail", "-jsonlines"])
        .current_dir(first)
        .stdin(fs::File::open(&script_file)?)
        .stdout(Stdio::from(fs::File::create(&out)?))
        .stderr(Stdio::from(fs::File::create(&err)?))
        .spawn()
        .with_context(|| format!("running {program}"))?;
    let status = {
        let _registered = crate::stop::register(child.id());
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().context("waiting for duckdb")? {
                break Some(status);
            }
            if started.elapsed() >= Duration::from_secs(args.timeout) {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    crate::stop::check()?;
    let Some(status) = status else {
        return Ok(Outcome::Failed(QueryError {
            r#type: "Timeout".into(),
            message: format!("the query was stopped after --timeout ({} s)", args.timeout),
            ..Default::default()
        }));
    };
    let out = fs::File::open(&out).context("reading duckdb's output")?;
    if status.success() {
        return render(BufReader::new(out), args.limit as usize).map(Outcome::Done);
    }
    let err = fs::read(&err).context("reading duckdb's errors")?;
    let error = query_error(&String::from_utf8_lossy(&err), sql);
    if out.metadata().context("reading duckdb's output")?.len() == 0 {
        // A file that is not Parquet, or a duckdb without one of the settings.
        return Err(PipesError::Environment(format!(
            "duckdb could not open the tables: {}",
            error.message
        ))
        .into());
    }
    Ok(Outcome::Failed(error))
}

/// duckdb's error, which it prints as a line of JSON.
fn query_error(stderr: &str, sql: &str) -> QueryError {
    #[derive(Deserialize)]
    struct Printed {
        exception_type: String,
        exception_message: String,
        position: Option<String>,
        /// `[position,length]`, from duckdb 2.0.
        location: Option<String>,
    }
    let printed = stderr
        .lines()
        .find_map(|l| serde_json::from_str::<Printed>(l).ok());
    let Some(printed) = printed else {
        let message = match stderr.trim() {
            "" => "duckdb failed with no message",
            text => text,
        };
        return QueryError {
            r#type: "DuckDB".into(),
            message: message.into(),
            ..Default::default()
        };
    };
    let offset = printed
        .position
        .and_then(|p| p.parse().ok())
        .filter(|&at| sql.is_char_boundary(at));
    let length = printed
        .location
        .and_then(|l| serde_json::from_str::<[usize; 2]>(&l).ok())
        .filter(|[at, length]| Some(*at) == offset && at + length <= sql.len())
        .map(|[_, length]| length);
    let (line, column) = offset.map(|at| position(sql, at)).unzip();
    QueryError {
        r#type: printed.exception_type,
        message: printed.exception_message,
        offset,
        length,
        line,
        column,
    }
}

/// The result as one line of JSON, from what duckdb printed. A row is copied
/// into it as it is read, so that a large result is in memory only once.
fn render(out: impl BufRead, limit: usize) -> Result<Vec<u8>> {
    let mut lines = out
        .lines()
        .filter(|l| !l.as_ref().is_ok_and(String::is_empty))
        .map(|l| l.context("reading duckdb's output"));
    let _ready = lines.next().transpose()?;
    let head = lines
        .next()
        .transpose()?
        .context("duckdb printed no result")?;
    let head: Head =
        serde_json::from_str(&head).with_context(|| format!("reading duckdb's result: {head}"))?;

    let mut result = br#"{"columns":"#.to_vec();
    serde_json::to_writer(&mut result, &head.columns)?;
    result.extend(br#","rows":["#);
    let mut rows = 0;
    let mut truncated = false;
    // The last line is the time, and not a row.
    let mut last = lines
        .next()
        .transpose()?
        .context("duckdb printed no time")?;
    for line in lines {
        let row = std::mem::replace(&mut last, line?);
        if rows == limit {
            truncated = true;
            continue;
        }
        if rows > 0 {
            result.push(b',');
        }
        add_row(&quote_non_finite(&row), &head.columns, &mut result)
            .with_context(|| format!("reading a row duckdb printed: {row}"))?;
        rows += 1;
    }
    let tail: Tail =
        serde_json::from_str(&last).with_context(|| format!("reading duckdb's result: {last}"))?;
    write!(
        result,
        r#"],"row_count":{rows},"truncated":{truncated},"elapsed_ms":{}}}"#,
        serde_json::to_string(&(tail.elapsed_us / 1000.0))?
    )?;
    Ok(result)
}

/// Adds the values of the JSON object `row` to `result`, as an array.
fn add_row(row: &str, columns: &[Column], result: &mut Vec<u8>) -> serde_json::Result<()> {
    result.push(b'[');
    let mut json = serde_json::Deserializer::from_str(row);
    Row { columns, result }.deserialize(&mut json)?;
    json.end()?;
    result.push(b']');
    Ok(())
}

/// Copies the values of an object that has `columns` in their order, as
/// duckdb prints a row, without a map or a copy of each.
struct Row<'a> {
    columns: &'a [Column],
    result: &'a mut Vec<u8>,
}

impl<'de> DeserializeSeed<'de> for Row<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<(), D::Error> {
        json.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Row<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object with the columns")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut row: M) -> Result<(), M::Error> {
        for (i, Column { name, .. }) in self.columns.iter().enumerate() {
            if row.next_key_seed(Name(name))? != Some(true) {
                return Err(M::Error::custom(format!("no column {name} at its place")));
            }
            if i > 0 {
                self.result.push(b',');
            }
            let value: &RawValue = row.next_value()?;
            self.result.extend(value.get().as_bytes());
        }
        match row.next_key::<IgnoredAny>()? {
            Some(_) => Err(M::Error::custom("more values than columns")),
            None => Ok(()),
        }
    }
}

/// Whether a key is this name.
struct Name<'a>(&'a str);

impl<'de> DeserializeSeed<'de> for Name<'_> {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<bool, D::Error> {
        json.deserialize_str(self)
    }
}

impl Visitor<'_> for Name<'_> {
    type Value = bool;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a name")
    }

    fn visit_str<E>(self, key: &str) -> Result<bool, E> {
        Ok(key == self.0)
    }
}

/// `line` with duckdb's bare `NaN`, `Infinity` and `-Infinity`, which JSON
/// does not have, as strings.
fn quote_non_finite(line: &str) -> Cow<'_, str> {
    if !line.contains("NaN") && !line.contains("Infinity") {
        return Cow::Borrowed(line);
    }
    let mut quoted = String::with_capacity(line.len() + 8);
    let mut rest = line;
    let mut in_string = false;
    while let Some(c) = rest.chars().next() {
        let word = ["NaN", "Infinity", "-Infinity"]
            .into_iter()
            .find(|w| !in_string && rest.starts_with(w));
        let len = match word {
            Some(word) => {
                quoted.push('"');
                quoted.push_str(word);
                quoted.push('"');
                word.len()
            }
            None => {
                // An escaped character cannot end the string.
                let len = match c {
                    '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                    _ => c.len_utf8(),
                };
                in_string ^= c == '"';
                quoted.push_str(&rest[..len]);
                len
            }
        };
        rest = &rest[len..];
    }
    Cow::Owned(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_json_does_not_have_become_strings() {
        assert_eq!(
            quote_non_finite(r#"{"NaN":NaN,"b":[-Infinity,1],"c":"\"NaN","d":Infinity}"#),
            r#"{"NaN":"NaN","b":["-Infinity",1],"c":"\"NaN","d":"Infinity"}"#
        );
    }

    #[test]
    fn a_result_keeps_the_columns_order_and_exact_numbers() {
        let out = br#"{"ready":1}
{"columns":[{"name":"b","type":"BIGINT"},{"name":"a","type":"VARCHAR"}]}
{"b":9007199254740993,"a":"x"}
{"b":2,"a":null}
{"elapsed_us":1500}
"#;
        assert_eq!(
            String::from_utf8(render(&out[..], 1).unwrap()).unwrap(),
            r#"{"columns":[{"name":"b","type":"BIGINT"},{"name":"a","type":"VARCHAR"}],"rows":[[9007199254740993,"x"]],"row_count":1,"truncated":true,"elapsed_ms":1.5}"#
        );
        let all = String::from_utf8(render(&out[..], 2).unwrap()).unwrap();
        assert!(all.contains(
            r#""rows":[[9007199254740993,"x"],[2,null]],"row_count":2,"truncated":false"#
        ));
    }

    #[test]
    fn a_row_that_does_not_have_the_columns_is_an_error() {
        let row = |row: &str| {
            let out = format!(
                "{{\"ready\":1}}\n{{\"columns\":[{{\"name\":\"a\",\"type\":\"BIGINT\"}}]}}\n{row}\n{{\"elapsed_us\":1}}\n"
            );
            render(out.as_bytes(), 9)
        };
        assert!(row(r#"{"a":1}"#).is_ok());
        for wrong in [r#"{"b":1}"#, "{}", r#"{"a":1,"b":2}"#, r#"{"a":1} 2"#] {
            assert!(row(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn an_errors_position_is_in_the_query_or_not_given() {
        let sql = "select 'é',\n  nope";
        let error = |position: &str, location: &str| {
            query_error(
                &format!(
                    r#"{{"exception_type":"Binder","exception_message":"m","position":"{position}","location":"{location}"}}"#
                ),
                sql,
            )
        };
        let e = error("15", "[15,4]");
        assert_eq!((e.offset, e.length), (Some(15), Some(4)));
        assert_eq!((e.line, e.column), (Some(2), Some(3)));
        // Past the query, in the statement around it.
        let e = error("90", "[90,4]");
        assert_eq!(
            (e.offset, e.length, e.line, e.column),
            (None, None, None, None)
        );
        assert_eq!(query_error("boom\n", sql).message, "boom");
    }
}
