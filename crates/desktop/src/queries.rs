// ABOUTME: SQL over the tables of views: makes the tables from an export, runs a query, and keeps queries as files.
// ABOUTME: Holds no window code. `fhir-pipes query` runs the SQL; a saved one is a SQLQuery Library's .sql and .toml.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::TempDir;

use crate::adopted::warehouse_table;
use crate::process::{Call, Outcome};
use crate::settings::make_private_dir;
use crate::stored;
use crate::tables::{Format, Work, table_made, types_in};
use crate::trial::{end, end_with, start};
use crate::views::{View, file_name, replace_file};

/// Every table with its columns, in their order.
const SCHEMA: &str = "SELECT table_name, column_name, data_type FROM information_schema.columns \
                      ORDER BY table_name, ordinal_position";
/// More columns than all the tables together have.
const SCHEMA_ROWS: usize = 100_000;

/// The column that a warehouse of the app splits its tables by when it has no
/// settings file. `fhir-pipes refresh` needs one, and this one is always
/// empty, so it is not shown.
pub const UNSPLIT: &str = "partition_key";

/// Where the tables of a query are from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum From {
    /// An export's folder, whose tables are made for the query.
    Export(PathBuf),
    /// The id of a warehouse, which has its own.
    Warehouse(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    /// When it is known.
    pub rows: Option<u64>,
    /// The name and the DuckDB type of each.
    pub columns: Vec<(String, String)>,
}

/// The folder of tables that queries read.
#[derive(Debug)]
pub struct Tables {
    folder: PathBuf,
    pub tables: Vec<Table>,
    /// The views whose tables could not be made, and why.
    pub failed: Vec<(String, String)>,
    pub took: Duration,
    /// Deletes what was made for the queries when dropped.
    _made: Option<Arc<TempDir>>,
}

/// The name of a view's table, as `fhir-pipes refresh` names it, so that a
/// query reads an export's tables and a warehouse's alike.
pub fn table_name(view: &str) -> String {
    let mut name = String::new();
    for (i, c) in view.chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Makes the table of each view that reads what `export` has. `progress` is
/// given the events of the runs, and says `true` to what is one.
pub async fn make(
    program: PathBuf,
    export: PathBuf,
    views: Vec<View>,
    mut progress: impl FnMut(&str) -> bool,
) -> Result<Tables, String> {
    let since = Instant::now();
    let types = types_in(&export).map_err(|e| format!("Could not read the folder: {e}"))?;
    let views: Vec<&View> = views
        .iter()
        .filter(|v| types.contains(&v.resource))
        .collect();
    if views.is_empty() {
        return Err("The folder has no resources of the types that the views read.".to_string());
    }
    let dir = TempDir::new().map_err(|e| format!("Could not make a temporary folder: {e}"))?;
    let dir = Arc::new(dir);
    let mut rows = BTreeMap::new();
    let mut failed = Vec::new();
    // One view that fails ends the run of all, so then each has its own.
    if let Ok(made) = make_some(&program, &export, &views, &dir, &mut progress).await {
        rows = made;
    } else {
        for view in views {
            match make_some(&program, &export, &[view], &dir, &mut progress).await {
                Ok(made) => rows.extend(made),
                Err(why) => failed.push((view.name.clone(), why)),
            }
        }
    }
    if rows.is_empty() {
        let why = failed.into_iter().next().map(|(_, why)| why);
        return Err(why.unwrap_or_else(|| "No table was made.".to_string()));
    }
    let mut tables = read(&program, dir.path(), &rows).await?;
    tables.took = since.elapsed();
    tables.failed = failed;
    tables._made = Some(dir);
    Ok(tables)
}

/// Makes the tables of `views` in `dir`. Gives the rows of each.
async fn make_some(
    program: &Path,
    export: &Path,
    views: &[&View],
    dir: &Arc<TempDir>,
    progress: impl FnMut(&str) -> bool,
) -> Result<BTreeMap<String, u64>, String> {
    let out = dir.path();
    let unmade = |e: std::io::Error| format!("Could not make the tables: {e}");
    let work = Work::new(export, out, views, Format::Parquet).map_err(unmade)?;
    let ended = end_with(start(program, work.call().keeping(dir))?, progress).await;
    if ended.outcome != Outcome::Succeeded {
        return Err(ended.why());
    }
    work.finish().map_err(unmade)?;
    let mut rows = BTreeMap::new();
    for line in ended
        .out
        .lines()
        .chain(ended.err.iter().map(String::as_str))
    {
        let Some((view, count)) = table_made(line) else {
            continue;
        };
        let name = table_name(view);
        let file = |name: &str| out.join(format!("{name}.parquet"));
        std::fs::rename(file(view), file(&name)).map_err(unmade)?;
        rows.insert(name, count);
    }
    Ok(rows)
}

/// The tables in `folder`, with the rows that are known of them.
pub async fn read(
    program: &Path,
    folder: &Path,
    rows: &BTreeMap<String, u64>,
) -> Result<Tables, String> {
    let since = Instant::now();
    let answer = run(program, &[folder.to_path_buf()], SCHEMA, SCHEMA_ROWS)
        .await
        .map_err(|wrong| wrong.message)?;
    let mut tables: Vec<Table> = Vec::new();
    for row in answer.rows {
        let [table, column, ty] = row.as_slice() else {
            continue;
        };
        let empty = format!("{UNSPLIT}=__HIVE_DEFAULT_PARTITION__");
        if column == UNSPLIT && folder.join(table).join(empty).is_dir() {
            continue;
        }
        let column = (column.clone(), ty.clone());
        match tables.last_mut().filter(|last| last.name == *table) {
            Some(last) => last.columns.push(column),
            None => tables.push(Table {
                name: table.clone(),
                rows: rows.get(table).copied(),
                columns: vec![column],
            }),
        }
    }
    Ok(Tables {
        folder: folder.to_path_buf(),
        tables,
        failed: Vec::new(),
        took: since.elapsed(),
        _made: None,
    })
}

impl Tables {
    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

/// What a query gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// The name and the DuckDB type of each.
    pub columns: Vec<(String, String)>,
    /// A value that is NULL is empty.
    pub rows: Vec<Vec<String>>,
    /// Whether there are more rows than these.
    pub more: bool,
    /// The time the query took, without starting the programs.
    pub took: Duration,
}

/// Why a query gave nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrong {
    pub message: String,
    /// The bytes of the SQL it is about, when that is known.
    pub at: Option<Range<usize>>,
}

/// Runs `sql` on the tables in `folders`, for its first `limit` rows. Dropping
/// the future stops it.
pub async fn run(
    program: &Path,
    folders: &[PathBuf],
    sql: &str,
    limit: usize,
) -> Result<Answer, Wrong> {
    #[derive(Deserialize)]
    struct Column {
        name: String,
        #[serde(rename = "type")]
        ty: String,
    }
    #[derive(Deserialize)]
    struct Good {
        columns: Vec<Column>,
        rows: Vec<Vec<Value>>,
        truncated: bool,
        elapsed_ms: f64,
    }
    #[derive(Deserialize)]
    struct Bad {
        error: Said,
    }
    #[derive(Deserialize)]
    struct Said {
        message: String,
        offset: Option<usize>,
        length: Option<usize>,
    }
    let wrong = |message| Wrong { message, at: None };
    let mut args: Vec<OsString> = vec!["query".into()];
    for folder in folders {
        args.extend(["--tables".into(), folder.into()]);
    }
    args.extend(["--limit".into(), limit.to_string().into(), "-".into()]);
    // It can name a patient, and other users of the Mac can list arguments.
    let call = Call::new(args, Vec::new()).with_input(sql);
    let ended = end(start(program, call).map_err(wrong)?).await;
    if ended.outcome != Outcome::Succeeded {
        let Ok(Bad { error }) = serde_json::from_str(&ended.out) else {
            return Err(wrong(ended.why()));
        };
        let end = |start: usize| {
            start
                .saturating_add(error.length.unwrap_or(1))
                .min(sql.len())
        };
        return Err(Wrong {
            at: error
                .offset
                .map(|start| start..end(start))
                .filter(|at| sql.get(at.clone()).is_some_and(|text| !text.is_empty())),
            message: error.message,
        });
    }
    let good: Good = serde_json::from_str(&ended.out)
        .map_err(|e| wrong(format!("Could not read the rows: {e}")))?;
    let text = |value: Value| match value {
        Value::Null => String::new(),
        Value::String(text) => text,
        other => other.to_string(),
    };
    let mut columns: Vec<_> = good.columns.into_iter().map(|c| (c.name, c.ty)).collect();
    let mut rows: Vec<Vec<String>> = good
        .rows
        .into_iter()
        .map(|row| row.into_iter().map(text).collect())
        .collect();
    // `SELECT *` has it too.
    let empty = |i: &usize| {
        rows.iter()
            .all(|row| row.get(*i).is_none_or(String::is_empty))
    };
    let unsplit = columns.iter().position(|(name, _)| name == UNSPLIT);
    if let Some(i) = unsplit.filter(empty) {
        columns.remove(i);
        for row in rows.iter_mut().filter(|row| i < row.len()) {
            row.remove(i);
        }
    }
    Ok(Answer {
        columns,
        rows,
        more: good.truncated,
        took: Duration::try_from_secs_f64(good.elapsed_ms / 1_000.).unwrap_or(ended.took),
    })
}

/// Writes the rows as a CSV file, for its owner only.
pub fn write_csv(answer: &Answer, path: &Path) -> Result<(), String> {
    let mut csv = csv::Writer::from_writer(Vec::new());
    let names = answer.columns.iter().map(|(name, _)| name);
    let written = csv
        .write_record(names)
        .and_then(|()| answer.rows.iter().try_for_each(|row| csv.write_record(row)))
        .map_err(|e| e.to_string())
        .and_then(|()| csv.into_inner().map_err(|e| e.to_string()))
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
        .and_then(|text| replace_file(path, &text).map_err(|e| e.to_string()));
    written.map_err(|e| format!("Could not save the rows: {e}"))
}

/// A query as a part of another can be: without the `;` at its end, or the
/// comments after that.
pub fn without_semicolon(sql: &str) -> &str {
    let mut sql = sql.trim_end();
    while let Some((before, after)) = sql.rsplit_once(';') {
        let comment = |line: &str| line.trim().is_empty() || line.trim().starts_with("--");
        if !after.lines().all(comment) {
            break;
        }
        sql = before.trim_end();
    }
    sql
}

/// The names and keywords in `sql`, in their order and in small letters.
pub fn names_in(sql: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = sql;
    let after = |text: &str, end: &str| text.find(end).map_or(text.len(), |i| i + end.len());
    while let Some(c) = rest.chars().next() {
        let taken = if rest.starts_with("--") {
            after(rest, "\n")
        } else if rest.starts_with("/*") {
            after(rest, "*/")
        } else if c == '\'' {
            1 + after(&rest[1..], "'")
        } else if c == '"' {
            let end = 1 + after(&rest[1..], "\"");
            names.push(rest[..end].trim_matches('"').to_lowercase());
            end
        } else if c.is_alphabetic() || c == '_' {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            names.push(rest[..end].to_lowercase());
            end
        } else {
            c.len_utf8()
        };
        rest = &rest[taken..];
    }
    names
}

/// The tables that `sql` reads, in small letters, as DuckDB understands it.
/// `None` when it cannot tell: it reads no SQL with mistakes or a `PIVOT`.
pub async fn tables_read(
    program: &Path,
    folders: &[PathBuf],
    sql: &str,
) -> Option<BTreeSet<String>> {
    let sql = format!("SELECT json_serialize_sql('{}')", sql.replace('\'', "''"));
    let answer = run(program, folders, &sql, 1).await.ok()?;
    let parsed: Value = serde_json::from_str(answer.rows.first()?.first()?).ok()?;
    if parsed["error"] != Value::Bool(false) {
        return None;
    }
    let mut tables = BTreeSet::new();
    add_tables(&parsed["statements"], &BTreeSet::new(), &mut tables);
    Some(tables)
}

/// Adds the tables in a part of a parsed query. `named` has the names that a
/// `WITH` around it gives to queries.
fn add_tables(part: &Value, named: &BTreeSet<String>, tables: &mut BTreeSet<String>) {
    let fields = match part {
        Value::Array(parts) => {
            for part in parts {
                add_tables(part, named, tables);
            }
            return;
        }
        Value::Object(fields) => fields,
        _ => return,
    };
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    if text("type") == Some("BASE_TABLE")
        && let Some(table) = text("table_name").map(str::to_lowercase)
        && (text("schema_name").is_some_and(|s| !s.is_empty()) || !named.contains(&table))
    {
        tables.insert(table);
    }
    let mut named = named.clone();
    // A recursive query reads itself by its name.
    named.extend(text("cte_name").map(str::to_lowercase));
    // Each query of a `WITH` can read the ones before it, but not itself.
    let queries = part["cte_map"]["map"].as_array();
    for query in queries.into_iter().flatten() {
        add_tables(&query["value"], &named, tables);
        named.extend(query["key"].as_str().map(str::to_lowercase));
    }
    for (name, field) in fields {
        if name != "cte_map" {
            add_tables(field, &named, tables);
        }
    }
}

/// Words that a table's or a column's name cannot be without quotes, and
/// that are not another name for the table before them.
const RESERVED: &str = " all and anti any array as asc asof both case cast check collate column \
    constraint create cross default desc distinct do else end except false fetch for foreign from \
    full group having in initially inner intersect into is isnull join lambda lateral leading left \
    like limit natural not notnull null offset on only or order outer overlaps pivot positional \
    primary qualify references returning right select semi show similar some summarize table \
    tablesample then to trailing true union unique unpivot using variadic when where window with ";

fn reserved(name: &str) -> bool {
    RESERVED.contains(&format!(" {name} "))
}

/// A name as SQL has it: in quotes when it needs them.
pub fn quoted(name: &str) -> String {
    let plain = !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    match plain && !name.is_empty() && !reserved(name) {
        true => name.to_string(),
        false => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A DuckDB type as the app writes it.
pub fn short_type(ty: &str) -> String {
    match ty {
        "VARCHAR" => "text".to_string(),
        "TIMESTAMP WITH TIME ZONE" => "timestamptz".to_string(),
        _ => ty.to_lowercase(),
    }
}

/// A table or column whose name can go on from what is typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub name: String,
    /// A column's type, or that it is a table.
    pub what: String,
}

/// What the word before byte `at` of `sql` can become, and where the word
/// starts. After `v.` those are the columns of the table that `v` is.
pub fn suggest(tables: &[Table], sql: &str, at: usize) -> (usize, Vec<Suggestion>) {
    let Some(before) = sql.get(..at) else {
        return (at, Vec::new());
    };
    let word = |text: &str| {
        let start = text.rfind(|c: char| !c.is_alphanumeric() && c != '_');
        start.map_or(0, |i| {
            i + text[i..].chars().next().map_or(1, char::len_utf8)
        })
    };
    let start = word(before);
    let line = before.rsplit('\n').next().unwrap_or_default();
    if line.contains("--") || before.matches('\'').count() % 2 == 1 {
        return (start, Vec::new());
    }
    let typed = before[start..].to_lowercase();
    let names = names_in(sql);
    let named = |table: &&Table| names.contains(&table.name);
    let owner = before[..start].strip_suffix('.').map(|text| {
        let owner = text[word(text)..].to_lowercase();
        let known = |name: &str| tables.iter().find(|t| t.name == name);
        known(&owner).or_else(|| {
            names.iter().enumerate().find_map(|(i, name)| {
                let mut after = names[i + 1..].iter().filter(|n| *n != "as");
                let alias = after.next().filter(|alias| !reserved(alias))?;
                known(name).filter(|_| *alias == owner)
            })
        })
    });
    if owner.is_none() && typed.is_empty() {
        return (start, Vec::new());
    }
    let from: Vec<&Table> = match owner {
        Some(owner) => owner.into_iter().collect(),
        None => tables.iter().filter(named).collect(),
    };
    let columns = from.iter().flat_map(|table| &table.columns);
    let columns = columns.map(|(name, ty)| (name, short_type(ty)));
    let all = tables
        .iter()
        .filter(|_| owner.is_none())
        .map(|table| (&table.name, "table".to_string()));
    let mut seen = BTreeSet::new();
    let suggestions: Vec<Suggestion> = columns
        .chain(all)
        .filter(|(name, _)| name.to_lowercase().starts_with(&typed) && seen.insert(*name))
        .map(|(name, what)| Suggestion {
            name: name.clone(),
            what,
        })
        .collect();
    // The word is there already; Enter then starts a new line.
    match suggestions.as_slice() {
        [only] if only.name == typed => (start, Vec::new()),
        _ => (start, suggestions),
    }
}

/// A query that was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// Its `.sql` file. What it reads is in the `.toml` beside it.
    pub path: PathBuf,
    pub sql: String,
}

impl Saved {
    pub fn name(&self) -> String {
        name_of(&self.path)
    }
}

pub fn name_of(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// The folder of the person's queries.
pub fn own_folder(settings: &Path) -> PathBuf {
    settings.join("queries")
}

/// The queries in `folder`, by name. A folder that is not there has none.
pub fn saved_in(folder: &Path) -> Result<Vec<Saved>, String> {
    let unread = |e: std::io::Error| format!("Could not read {}: {e}", folder.display());
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unread(e)),
    };
    let mut queries = Vec::new();
    for entry in entries {
        let path = entry.map_err(unread)?.path();
        // `Name.duckdb.sql` is a dialect of `Name.sql`.
        let is_query = path.extension().is_some_and(|e| e == "sql")
            && !file_name(&path).starts_with('.')
            && !name_of(&path).contains('.');
        if is_query {
            let sql = std::fs::read_to_string(&path).map_err(unread)?;
            queries.push(Saved { path, sql });
        }
    }
    queries.sort_by_key(|q| q.name().to_lowercase());
    Ok(queries)
}

/// Whether a query can have this name, or why not.
pub fn check_name(name: &str) -> Result<(), String> {
    let mut letters = name.chars();
    let good = letters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && letters.all(|c| c.is_ascii_alphanumeric() || c == '_');
    match good {
        true => Ok(()),
        false => Err("A name has letters, digits and _, and starts with a letter.".to_string()),
    }
}

/// Saves a query as the source of a SQLQuery Library. Gives the views it
/// reads that have no `url`, which `fhir-pipes refresh` needs to find them.
///
/// `strip_prefix` has the prefixes that the tables of the warehouse it was
/// tried on are named without.
///
/// `read` has the tables the SQL reads, from [`tables_read`]. Without it they
/// are the views' whose name is in the SQL, which can be too many: a name can
/// also be a column's. Which other queries it reads then stays as it was.
pub fn save(
    path: &Path,
    sql: &str,
    views: &[View],
    strip_prefix: &[String],
    read: Option<&BTreeSet<String>>,
) -> Result<Vec<String>, String> {
    let unsaved = |e: &dyn std::fmt::Display| format!("Could not save: {e}");
    let about = path.with_extension("toml");
    let mut library: toml::Table = match std::fs::read_to_string(&about) {
        Ok(text) => toml::from_str(&text)
            .map_err(|e| format!("Could not read {}: {}", file_name(&about), e.message()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let name = name_of(path);
            let url = stored::default_url(&name);
            let fields = [
                ("url", url.as_str()),
                ("name", &name),
                ("status", "draft"),
                ("kind", "SQLQuery"),
            ];
            let fields = fields.map(|(key, value)| (key.to_string(), value.into()));
            fields.into_iter().collect()
        }
        Err(e) => return Err(unsaved(&e)),
    };
    let names = read
        .cloned()
        .unwrap_or_else(|| names_in(sql).into_iter().collect());
    let label = |entry: &toml::Value| Some(entry.get("label")?.as_str()?.to_string());
    // The names the table of a view or query can have.
    let tables = |name: &str| -> BTreeSet<String> {
        [table_name(name), warehouse_table(name, strip_prefix)].into()
    };
    let mut known: BTreeSet<String> = views.iter().flat_map(|view| tables(&view.name)).collect();
    // The tables of a warehouse that no view makes.
    let mut others: Vec<(String, String)> = Vec::new();
    if read.is_some() {
        let beside = path.parent().map(saved_in).transpose()?;
        let beside = beside.into_iter().flatten().filter(|q| q.path != path);
        others = beside
            .flat_map(|query| {
                let url = stored::query_url(&query);
                let tables = tables(&query.name()).into_iter();
                tables.map(move |table| (table, url.clone()))
            })
            .chain([(stored::HIERARCHY.into(), stored::HIERARCHY_URL.into())])
            .filter(|(table, _)| !known.contains(table))
            .collect();
        known.extend(others.iter().map(|(table, _)| table.clone()));
    }
    // What was added by hand stays.
    let mut inputs: Vec<toml::Value> = match library.get("depends_on") {
        Some(toml::Value::Array(entries)) => entries
            .iter()
            .filter(|entry| label(entry).is_none_or(|label| !known.contains(&label)))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let mut no_url = Vec::new();
    for view in views {
        let mut read: Vec<String> = tables(&view.name).into_iter().collect();
        read.retain(|table| names.contains(table));
        if read.is_empty() {
            continue;
        }
        let json: Value = serde_json::from_str(&view.json).unwrap_or_default();
        match json["url"].as_str() {
            None => no_url.push(view.name.clone()),
            Some(url) => {
                let read = read.into_iter();
                inputs.extend(read.map(|table| stored::input(table, url.to_string())));
            }
        }
    }
    let others = others
        .into_iter()
        .filter(|(table, _)| names.contains(table));
    inputs.extend(others.map(|(table, url)| stored::input(table, url)));
    library.remove("depends_on");
    if !inputs.is_empty() {
        library.insert("depends_on".into(), inputs.into());
    }
    let library = toml::to_string(&library).map_err(|e| unsaved(&e))?;
    if let Some(folder) = path.parent() {
        make_private_dir(folder).map_err(|e| unsaved(&e))?;
    }
    replace_file(&about, &library).map_err(|e| unsaved(&e))?;
    replace_file(path, sql).map_err(|e| unsaved(&e))?;
    Ok(no_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::tests::script;
    use serde_json::json;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    /// Runs a future that waits only for a program.
    fn wait<T>(future: impl Future<Output = T>) -> T {
        let mut future = pin!(future);
        loop {
            match future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            {
                Poll::Ready(done) => return done,
                Poll::Pending => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    fn view(name: &str, resource: &str, url: Option<&str>) -> View {
        let url = url.map_or(String::new(), |url| format!(r#""url":"{url}","#));
        let json = format!(
            r#"{{"resourceType":"ViewDefinition",{url}"name":"{name}","resource":"{resource}","select":[]}}"#
        );
        View::parse(json, true).unwrap()
    }

    #[test]
    fn a_querys_rows_or_its_mistake_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let answer = r#"{"columns":[{"name":"n","type":"BIGINT"},{"name":"d","type":"DATE"}],
            "rows":[[2,"2026-01-02"],[null,"x"]],"row_count":2,"truncated":true,"elapsed_ms":3.5}"#;
        let program = script(
            dir.path(),
            &format!(
                "test \"$*\" = \"query --tables $3 --tables /codes --limit 5 -\" || exit 2\n\
                 test \"$(cat)\" = \"$(printf -- '-- all\\nSELECT 1')\" || exit 3\n\
                 cat <<'E'\n{answer}\nE\n"
            ),
        );
        let folders = [dir.path().to_path_buf(), "/codes".into()];
        let got = wait(run(&program, &folders, "-- all\nSELECT 1", 5)).unwrap();
        assert_eq!(got.columns[0], ("n".to_string(), "BIGINT".to_string()));
        assert_eq!(got.rows, [["2", "2026-01-02"], ["", "x"]]);
        assert!(got.more);
        assert_eq!(got.took, Duration::from_micros(3_500));
        let file = dir.path().join("rows.csv");
        write_csv(&got, &file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, "n,d\n2,2026-01-02\n,x\n");

        let failing = |out: &str| {
            let program = script(
                dir.path(),
                &format!("echo 'fhir-pipes: no such folder' >&2\necho '{out}'\nexit 1\n"),
            );
            wait(run(&program, &folders, "SELECT nope", 5)).unwrap_err()
        };
        let bad = failing(
            r#"{"error":{"type":"Binder","message":"no nope","offset":7,"length":4,"line":1,"column":8}}"#,
        );
        assert_eq!(bad.message, "no nope");
        assert_eq!(bad.at, Some(7..11));
        let unplaced = failing(r#"{"error":{"type":"Timeout","message":"slow","offset":null}}"#);
        assert_eq!(unplaced.at, None);
        // A place outside the SQL is not used.
        let outside = failing(r#"{"error":{"message":"m","offset":99,"length":4}}"#);
        assert_eq!(outside.at, None);
        assert_eq!(failing("").message, "no such folder");
    }

    #[test]
    fn the_column_of_tables_that_are_not_split_is_not_shown() {
        let dir = tempfile::tempdir().unwrap();
        let split = |table: &str, value: &str| {
            let part = dir.path().join(table).join(format!("{UNSPLIT}={value}"));
            std::fs::create_dir_all(part).unwrap();
        };
        split("visits", "__HIVE_DEFAULT_PARTITION__");
        split("own", "a");
        let answering = |columns: &str, rows: &str| {
            let answer = format!(
                r#"{{"columns":[{columns}],"rows":[{rows}],"truncated":false,"elapsed_ms":1}}"#
            );
            script(dir.path(), &format!("cat <<'E'\n{answer}\nE\n"))
        };

        let schema = r#"["own","id","VARCHAR"],["own","partition_key","VARCHAR"],
            ["visits","id","VARCHAR"],["visits","partition_key","VARCHAR"]"#;
        let program = answering("", schema);
        let tables = wait(read(&program, dir.path(), &BTreeMap::new())).unwrap();
        let columns: Vec<usize> = tables.tables.iter().map(|t| t.columns.len()).collect();
        assert_eq!(columns, [2, 1]);

        let names = r#"{"name":"id","type":"VARCHAR"},{"name":"partition_key","type":"VARCHAR"},
            {"name":"n","type":"BIGINT"}"#;
        let columns = |rows: &str| {
            let folders = [dir.path().to_path_buf()];
            let got = wait(run(&answering(names, rows), &folders, "SELECT", 5)).unwrap();
            assert!(got.rows.iter().all(|row| row.len() == got.columns.len()));
            (got.columns.len(), got.rows[0].last().cloned().unwrap())
        };
        assert_eq!(columns(r#"["a",null,1],["b",null,2]"#), (2, "1".into()));
        assert_eq!(columns(r#"["a",null,1],["b","x",2]"#), (3, "1".into()));
    }

    #[test]
    fn one_view_that_fails_leaves_the_other_tables() {
        let dir = tempfile::tempdir().unwrap();
        for ty in ["Patient", "Observation"] {
            std::fs::write(dir.path().join(format!("{ty}.ndjson")), "{}").unwrap();
        }
        // Makes a file for each view, and fails when one is called Broken.
        let program = script(
            dir.path(),
            r#"if [ "$1" = query ]; then
  test -f "$3/patient_names.parquet" || exit 2
  echo '{"columns":[],"rows":[["patient_names","id","VARCHAR"],["patient_names","n","BIGINT"],["vitals","id","VARCHAR"]],"truncated":false,"elapsed_ms":1}'
  exit 0
fi
test -f "$3/Broken.json" && { echo "fhir-pipes: Broken is broken" >&2; exit 1; }
for view in "$3"/*.json; do
  name=$(basename "$view" .json)
  touch "$7/$name.parquet"
  echo "$name → $7/$name.parquet (3 rows)"
done
"#,
        );
        let views = vec![
            view("PatientNames", "Patient", None),
            view("Broken", "Patient", None),
            view("Vitals", "Observation", None),
            view("Visits", "Encounter", None),
        ];
        let tables = wait(make(program.clone(), dir.path().into(), views, |_| false)).unwrap();
        assert_eq!(
            tables.failed,
            [("Broken".to_string(), "Broken is broken".to_string())]
        );
        assert_eq!(tables.tables.len(), 2);
        assert_eq!(tables.tables[0].name, "patient_names");
        assert_eq!(tables.tables[0].rows, Some(3));
        assert_eq!(tables.tables[0].columns.len(), 2);
        // Patient data is not left behind.
        let folder = tables.folder().to_path_buf();
        assert!(folder.is_dir());
        drop(tables);
        assert!(!folder.exists());

        let none = wait(make(program, dir.path().into(), Vec::new(), |_| false));
        assert!(none.unwrap_err().contains("no resources of the types"));
    }

    #[test]
    fn the_end_of_a_query_is_found() {
        for (sql, without) in [
            ("SELECT 1;\n; ", "SELECT 1"),
            ("SELECT ';' -- a\n; -- b\n-- c", "SELECT ';' -- a"),
            ("SELECT ';'", "SELECT ';'"),
            ("SELECT 1 -- a; b", "SELECT 1 -- a; b"),
        ] {
            assert_eq!(without_semicolon(sql), without);
        }
    }

    #[test]
    fn names_are_suggested_as_they_are_typed() {
        let table = |name: &str, columns: &[&str]| Table {
            name: name.into(),
            rows: None,
            columns: columns
                .iter()
                .map(|c| (c.to_string(), "VARCHAR".to_string()))
                .collect(),
        };
        let tables = [
            table("patients", &["id", "gender", "given"]),
            table("visits", &["id", "patient", "end"]),
        ];
        // `|` is the cursor.
        let of = |sql: &str| -> Vec<String> {
            let at = sql.find('|').unwrap();
            let (_, found) = suggest(&tables, &sql.replace('|', ""), at);
            found.into_iter().map(|s| s.name).collect()
        };
        assert_eq!(of("SELECT * FROM p|"), ["patients"]);
        assert_eq!(of("SELECT g| FROM patients"), ["gender", "given"]);
        assert_eq!(of("SELECT G| FROM visits"), Vec::<String>::new());
        assert_eq!(
            of("SELECT v.| FROM patients p JOIN visits AS v"),
            ["id", "patient", "end"]
        );
        assert_eq!(of("SELECT p.gi| FROM patients p JOIN visits v"), ["given"]);
        assert_eq!(of("SELECT visits.e|"), ["end"]);
        assert_eq!(of("SELECT pa| FROM visits"), ["patient", "patients"]);
        for none in [
            "SELECT |",
            "SELECT x.|",
            "-- p|",
            "SELECT 'p|",
            "FROM patients|",
            "é|",
        ] {
            assert_eq!(of(none), Vec::<String>::new(), "{none}");
        }
        assert_eq!(quoted("end"), r#""end""#);
        assert_eq!(quoted("Given"), r#""Given""#);
        assert_eq!(quoted("birth_date"), "birth_date");
    }

    #[test]
    fn the_tables_a_query_reads_are_not_the_queries_in_it() {
        // What DuckDB gives, without what is not read, for: WITH visits AS
        // (SELECT * FROM Visits), v AS (SELECT * FROM visits) SELECT * FROM v
        // JOIN main.v JOIN (SELECT * FROM vitals), and a recursive `r`.
        let table =
            |name: &str| json!({"type": "BASE_TABLE", "schema_name": "", "table_name": name});
        let of = |from: Value| json!({"cte_map": {"map": []}, "from_table": from});
        let query = json!([{"node": {
            "cte_map": {"map": [
                {"key": "visits", "value": {"query": {"node": of(table("Visits"))}}},
                {"key": "v", "value": {"query": {"node": of(table("visits"))}}},
                {"key": "r", "value": {"query": {"node": {
                    "type": "RECURSIVE_CTE_NODE", "cte_name": "r", "right": of(table("r"))
                }}}},
            ]},
            "from_table": {"type": "JOIN", "left": table("V"), "right": of(table("vitals"))},
            "where": {"type": "BASE_TABLE", "schema_name": "main", "table_name": "v"},
        }}]);
        let mut tables = BTreeSet::new();
        add_tables(&query, &BTreeSet::new(), &mut tables);
        assert_eq!(Vec::from_iter(tables), ["v", "visits", "vitals"]);
    }

    #[test]
    fn a_query_is_saved_with_the_views_it_reads() {
        let dir = tempfile::tempdir().unwrap();
        let folder = own_folder(dir.path());
        assert_eq!(saved_in(&folder), Ok(Vec::new()));
        let views = [
            view(
                "PatientNames",
                "Patient",
                Some("https://a.org/PatientNames"),
            ),
            view("Vitals", "Observation", None),
            view("Visits", "Encounter", Some("https://a.org/Visits")),
        ];
        let path = folder.join("Tall.sql");
        let sql = "\n-- visits\nSELECT 'visits', \"Vitals\".id FROM Patient_Names JOIN vitals v";
        assert_eq!(save(&path, sql, &views, &[], None).unwrap(), ["Vitals"]);
        let toml = || -> toml::Table {
            let text = std::fs::read_to_string(path.with_extension("toml")).unwrap();
            toml::from_str(&text).unwrap()
        };
        assert_eq!(toml()["kind"].as_str(), Some("SQLQuery"));
        let inputs = |t: toml::Table| t["depends_on"].as_array().unwrap().clone();
        assert_eq!(inputs(toml()).len(), 1);
        assert_eq!(inputs(toml())[0]["label"].as_str(), Some("patient_names"));

        // What the person wrote in the .toml stays.
        let text = std::fs::read_to_string(path.with_extension("toml")).unwrap()
            + "\n[[depends_on]]\nlabel = \"places\"\nresource = \"https://a.org/P\"\n";
        let text = text.replace("draft", "active");
        std::fs::write(path.with_extension("toml"), text).unwrap();
        let sql = "SELECT id AS patient_names FROM visits, places";
        let read = BTreeSet::from(["visits".to_string(), "places".to_string()]);
        save(&path, sql, &views, &[], Some(&read)).unwrap();
        assert_eq!(toml()["status"].as_str(), Some("active"));
        let labels: Vec<String> = inputs(toml())
            .iter()
            .map(|input| input["label"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(labels, ["places", "visits"]);

        std::fs::write(folder.join("Tall.duckdb.sql"), "SELECT 1").unwrap();
        let saved = saved_in(&folder).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].name(), "Tall");
        assert_eq!(saved[0].sql, sql);
        assert!(check_name("Tall_2").is_ok());
        for bad in ["", "2x", "a b", "../x"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }
}
