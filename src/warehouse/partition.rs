//! Writing a view's rows as a hive-partitioned table: parquet/<table>/<col>=<value>/part-0.parquet,
//! with the partition value looked up through another warehouse table.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use arrow::array::{Array, AsArray};
use arrow::datatypes::DataType;
use fhir_pipes_sof::output::{ParquetFile, ParquetWriter, TemporalEncoding, WriteSummary};
use fhir_pipes_sof::{ColumnInfo, ColumnType, ViewResult};
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::Value;

use super::config::Lookup;
use crate::index::partition::{self, Claims, unescape};
use crate::report::Report;

/// The directory name hive (and DuckDB) give the null partition.
pub const NULL_PARTITION: &str = "__HIVE_DEFAULT_PARTITION__";

/// The column a table is partitioned by at its first level, from its directory
/// names: `country` for `country=SLE/`. Each table is read by its own layout,
/// since they can differ: the views step partitions by `[partition] column`,
/// the Location transform always by `country`. `default` when the table has
/// no `<column>=` directory (yet).
pub fn partition_key(table_dir: &Path, default: &str) -> String {
    let Ok(entries) = fs::read_dir(table_dir) else {
        return default.to_string();
    };
    let mut keys: Vec<String> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            let (key, _) = name.split_once('=')?;
            (!key.is_empty() && !key.starts_with('.')).then(|| key.to_string())
        })
        .collect();
    keys.sort();
    keys.dedup();
    if keys.iter().any(|k| k == default) {
        return default.to_string();
    }
    keys.into_iter()
        .next()
        .unwrap_or_else(|| default.to_string())
}

/// The parquet files of a partitioned table: those under a `<column>=` directory,
/// which leaves out metadata kept beside the data (e.g. a catalog's items.parquet).
/// A table with no `<column>=` directory is unpartitioned, as a libraries
/// step result without a partition column is: its files are the
/// `part-*.parquet` files in the table directory itself.
/// A missing or unreadable directory counts as empty.
pub fn table_files(table_dir: &Path, column: &str) -> Vec<PathBuf> {
    list_table_files(table_dir, column, |dir| {
        Ok(crate::fs::sorted_entries(dir).unwrap_or_default())
    })
    .unwrap_or_default()
}

/// As `table_files`, but a missing or unreadable directory is an error, not
/// an empty table.
#[cfg(feature = "postgres")]
pub fn table_files_checked(table_dir: &Path, column: &str) -> Result<Vec<PathBuf>> {
    list_table_files(table_dir, column, |dir| {
        crate::fs::sorted_entries_strict(dir).with_context(|| format!("reading {}", dir.display()))
    })
}

type Entries = fn(&Path) -> Result<Vec<PathBuf>>;

fn list_table_files(table_dir: &Path, column: &str, entries: Entries) -> Result<Vec<PathBuf>> {
    let prefix = format!("{column}=");
    let mut files = Vec::new();
    let mut partitioned = false;
    let top = entries(table_dir)?;
    for part in &top {
        let name = part
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if part.is_dir() && name.contains('=') && !name.starts_with('.') {
            partitioned = true;
        }
        if part.is_dir() && name.starts_with(&prefix) {
            collect_parquet(part, entries, &mut files)?;
        }
    }
    if !partitioned {
        files.extend(top.into_iter().filter(|p| is_part_file(p)));
    }
    Ok(files)
}

/// `part-<n>.parquet`, as fhir-pipes names a table's files.
fn is_part_file(p: &Path) -> bool {
    p.is_file()
        && p.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with("part-") && n.ends_with(".parquet")
        })
}

fn collect_parquet(dir: &Path, entries: Entries, out: &mut Vec<PathBuf>) -> Result<()> {
    for p in entries(dir)? {
        if p.is_dir() {
            collect_parquet(&p, entries, out)?;
        } else if p.extension().is_some_and(|x| x == "parquet") {
            out.push(p);
        }
    }
    Ok(())
}

/// A Parquet file of the warehouse, opened to read: its metadata and schema
/// are read, and an error names the file.
pub fn open_parquet(path: &Path) -> Result<ParquetRecordBatchReaderBuilder<fs::File>> {
    let file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    ParquetRecordBatchReaderBuilder::try_new(file)
        .with_context(|| format!("reading {}", path.display()))
}

/// key → partition value, read from a warehouse table. Where a key has several
/// values the first one read wins. The value is the table's own first-level
/// partition (`partition_key`, `column` by default), which need not be named
/// `column`: Locations are partitioned by `country` whatever the views use. A
/// file without that column takes the value from its `<key>=<value>`
/// directory.
pub fn read_lookup(table_dir: &Path, key: &str, column: &str) -> Result<HashMap<String, String>> {
    let column = &partition_key(table_dir, column);
    let mut map = HashMap::new();
    for file in table_files(table_dir, column) {
        let from_path = partition_value_in_path(&file, table_dir, column);
        let builder = open_parquet(&file)?;
        let has = |c: &str| builder.schema().column_with_name(c).is_some();
        if !has(key) {
            continue;
        }
        let wanted: Vec<&str> = if has(column) {
            vec![key, column]
        } else {
            vec![key]
        };
        let mask = ProjectionMask::columns(builder.parquet_schema(), wanted.iter().copied());
        for batch in builder.with_projection(mask).build()? {
            let batch = batch?;
            let keys = strings(batch.column_by_name(key).expect("projected"))?;
            let values = match batch.column_by_name(column) {
                Some(c) => strings(c)?,
                None => vec![from_path.clone(); keys.len()],
            };
            for (k, v) in keys.into_iter().zip(values) {
                if let (Some(k), Some(v)) = (k, v) {
                    map.entry(k).or_insert(v);
                }
            }
        }
    }
    Ok(map)
}

fn partition_value_in_path(file: &Path, table_dir: &Path, column: &str) -> Option<String> {
    let prefix = format!("{column}=");
    file.strip_prefix(table_dir)
        .ok()?
        .components()
        .find_map(|c| {
            c.as_os_str()
                .to_string_lossy()
                .strip_prefix(&prefix)
                .map(str::to_string)
        })
        .filter(|v| v != NULL_PARTITION)
        .map(|v| unescape(&v))
}

fn strings(col: &dyn Array) -> Result<Vec<Option<String>>> {
    let col = arrow::compute::cast(col, &DataType::Utf8)?;
    let col = col.as_string::<i32>();
    Ok((0..col.len())
        .map(|i| col.is_valid(i).then(|| col.value(i).to_string()))
        .collect())
}

/// The lookup rule a view's rows use: the first whose key column the view has.
pub fn rule_for<'a>(columns: &[ColumnInfo], lookups: &'a [Lookup]) -> Option<(&'a Lookup, usize)> {
    lookups
        .iter()
        .find_map(|l| columns.iter().position(|c| c.name == l.key).map(|i| (l, i)))
}

/// The most rows in a row group of a view table's file. Each file is written
/// a row group at a time, so only one row group's encoded bytes are held.
const ROW_GROUP_ROWS: usize = 64 * 1024;

/// The writer of a view table's files: temporal values as Parquet's own
/// types, a row group at a time.
pub fn parquet_writer() -> ParquetWriter {
    ParquetWriter::new()
        .with_temporal(TemporalEncoding::Native)
        .with_row_group_size(ROW_GROUP_ROWS)
}

/// The rows of a partition that are encoded at a time; fewer wait as they
/// are. A row group is a whole number of these.
const BATCH_ROWS: usize = 1024;

/// Split `result` by partition value and write it to `table_dir`, replacing
/// what was there only once every file is written. Returns the row count and
/// the values that did not match their column's type.
pub fn write(
    result: ViewResult,
    table_dir: &Path,
    column: &str,
    partition_of: impl Fn(&[Value]) -> Option<String>,
) -> Result<(usize, WriteSummary)> {
    let mut table = PartitionedTable::create(table_dir, column, result.columns)?;
    for row in result.data {
        let value = partition_of(&row);
        table.push(row, value)?;
    }
    table.finish()
}

/// A partitioned table being written, its rows given in any order of
/// partitions. Of each partition only the rows of its unfinished row group
/// are held, encoded but for the last `BATCH_ROWS`. The table takes the
/// place of the one at `table_dir` in `finish`, once every file is written.
pub struct PartitionedTable {
    table_dir: PathBuf,
    /// Where the files are written until then.
    staging: PathBuf,
    /// The partition column, and all columns, it being the last.
    column: String,
    columns: Vec<ColumnInfo>,
    writer: ParquetWriter,
    parts: BTreeMap<Option<String>, Part>,
    rows: usize,
}

/// One partition's file.
struct Part {
    /// Its file until `finish` names the partition directories, which
    /// depends on all of the values.
    path: PathBuf,
    /// Rows not encoded yet.
    pending: Vec<Vec<Value>>,
    /// The file, once it has `BATCH_ROWS` rows. It is opened only to write a
    /// row group, since a table can have more partitions than a process may
    /// have files open.
    file: Option<ParquetFile>,
}

impl PartitionedTable {
    /// Start a table with `columns` and the partition column `column`, which
    /// is added to them.
    pub fn create(table_dir: &Path, column: &str, mut columns: Vec<ColumnInfo>) -> Result<Self> {
        let parent = table_dir
            .parent()
            .context("table directory has no parent")?;
        let name = table_dir
            .file_name()
            .context("table directory has no name")?
            .to_string_lossy();
        let staging = parent.join(format!(".{name}.new"));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging).with_context(|| format!("creating {}", staging.display()))?;
        columns.push(ColumnInfo::new(column, ColumnType::String));
        Ok(Self {
            table_dir: table_dir.to_path_buf(),
            staging,
            column: column.to_string(),
            columns,
            writer: parquet_writer(),
            parts: BTreeMap::new(),
            rows: 0,
        })
    }

    /// Add a row, without the partition column, to partition `value`.
    pub fn push(&mut self, mut row: Vec<Value>, value: Option<String>) -> Result<()> {
        row.push(value.clone().map_or(Value::Null, Value::String));
        let n = self.parts.len();
        let part = self
            .parts
            .entry(value)
            .or_insert_with(|| Part::new(self.staging.join(format!(".{n}.parquet"))));
        part.pending.push(row);
        self.rows += 1;
        if part.pending.len() == BATCH_ROWS {
            part.encode(&self.writer, &self.columns)?;
        }
        Ok(())
    }

    /// Write what is left of every file and put the table in place. Returns
    /// the row count and the values that did not match their column's type.
    pub fn finish(mut self) -> Result<(usize, WriteSummary)> {
        // No rows: one empty file in the null partition, so the table still
        // has its columns for whatever reads it (the catalog, the database
        // step).
        if self.parts.is_empty() {
            let part = Part::new(self.staging.join(".0.parquet"));
            self.parts.insert(None, part);
        }
        let mut summary = WriteSummary::default();
        // The directory name of a value that cannot be read back from it
        // (empty, or very long) is not reported here: the value is in the
        // files too.
        let mut claims = Claims::default();
        let mut unread = Report::default();
        for (value, part) in self.parts {
            let segment = match value.as_deref() {
                None => NULL_PARTITION.to_string(),
                Some(v) => partition::segment(&self.column, v, &mut claims, &mut unread),
            };
            let dir = self.staging.join(format!("{}={segment}", self.column));
            fs::create_dir_all(&dir)?;
            let path = dir.join("part-0.parquet");
            summary.merge(part.finish(&self.writer, &self.columns, &path)?);
        }
        replace(&self.staging, &self.table_dir)?;
        Ok((self.rows, summary))
    }
}

impl Part {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            pending: Vec::new(),
            file: None,
        }
    }

    /// The file on disk, to add to.
    fn open(&self) -> Result<fs::File> {
        fs::File::options()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("creating {}", self.path.display()))
    }

    /// Encode the pending rows, writing the row group they fill, if any.
    fn encode(&mut self, writer: &ParquetWriter, columns: &[ColumnInfo]) -> Result<()> {
        let mut file = match self.file.take() {
            Some(file) => file,
            None => writer.start(columns.to_vec())?,
        };
        let mut full = Vec::new();
        file.write(&self.pending, &mut full)
            .with_context(|| format!("writing {}", self.path.display()))?;
        if !full.is_empty() {
            self.open()?
                .write_all(&full)
                .with_context(|| format!("writing {}", self.path.display()))?;
        }
        self.pending.clear();
        self.file = Some(file);
        Ok(())
    }

    /// Write the rest of the file and move it to `path`.
    fn finish(
        mut self,
        writer: &ParquetWriter,
        columns: &[ColumnInfo],
        path: &Path,
    ) -> Result<WriteSummary> {
        if self.file.is_none() || !self.pending.is_empty() {
            self.encode(writer, columns)?;
        }
        let mut out = self.open()?;
        let summary = self
            .file
            .take()
            .expect("encoded above")
            .finish(&mut out)
            .with_context(|| format!("writing {}", path.display()))?;
        // On disk before the rename that publishes it, so a crash after the
        // rename cannot leave an empty or cut-short file in the table.
        out.sync_all()
            .with_context(|| format!("writing {}", path.display()))?;
        drop(out);
        fs::rename(&self.path, path).with_context(|| format!("creating {}", path.display()))?;
        Ok(summary)
    }
}

/// Put the table at `staged` in place of `table_dir`: the old one is renamed
/// to `.<table>.old`, the new one renamed in, then the old one removed
/// (`fs::swap_dir`).
pub fn replace(staged: &Path, table_dir: &Path) -> Result<()> {
    let parent = table_dir
        .parent()
        .context("table directory has no parent")?;
    let name = table_dir
        .file_name()
        .context("table directory has no name")?
        .to_string_lossy();
    crate::fs::swap_dir(staged, table_dir, &parent.join(format!(".{name}.old")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::datatypes::Int64Type;

    #[test]
    fn an_unpartitioned_tables_files_are_its_part_files() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path();
        for f in ["part-0.parquet", "part-1.parquet", "items.parquet"] {
            fs::write(t.join(f), "").unwrap();
        }
        let names = |files: Vec<PathBuf>| -> Vec<String> {
            files
                .iter()
                .map(|f| f.strip_prefix(t).unwrap().display().to_string())
                .collect()
        };
        assert_eq!(
            names(table_files(t, "country")),
            ["part-0.parquet", "part-1.parquet"]
        );
        // Partitioned: only the files under the partition directories.
        fs::create_dir_all(t.join("country=SLE")).unwrap();
        fs::write(t.join("country=SLE/part-0.parquet"), "").unwrap();
        assert_eq!(
            names(table_files(t, "country")),
            [Path::new("country=SLE")
                .join("part-0.parquet")
                .display()
                .to_string()]
        );
    }

    #[test]
    fn a_tables_partition_key_comes_from_its_directories() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path();
        // No directories yet: the configured column.
        assert_eq!(partition_key(&t.join("missing"), "part"), "part");
        fs::create_dir_all(t.join("country=NG/geom_type=point")).unwrap();
        fs::create_dir_all(t.join(".staging")).unwrap();
        assert_eq!(partition_key(t, "part"), "country");
        // The configured column wins where both are there.
        fs::create_dir_all(t.join("part=x")).unwrap();
        assert_eq!(partition_key(t, "part"), "part");
    }
    use serde_json::json;

    fn result(cols: &[&str], rows: Vec<Vec<Value>>) -> ViewResult {
        ViewResult {
            columns: cols
                .iter()
                .map(|c| ColumnInfo::new(*c, ColumnType::String))
                .collect(),
            data: rows,
        }
    }

    #[test]
    fn writes_partitions_and_reads_them_back_as_a_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("places");
        let r = result(
            &["id", "where"],
            vec![
                vec![json!("a"), json!("SLE")],
                vec![json!("b"), json!("NGA")],
                vec![json!("c"), Value::Null],
            ],
        );
        let (n, summary) = write(r, &table, "country", |row| {
            row[1].as_str().map(str::to_string)
        })
        .unwrap();
        assert!(summary.is_empty());
        assert_eq!(n, 3);
        for p in [
            "country=SLE",
            "country=NGA",
            "country=__HIVE_DEFAULT_PARTITION__",
        ] {
            assert!(table.join(p).join("part-0.parquet").exists(), "{p}");
        }
        let lookup = read_lookup(&table, "id", "country").unwrap();
        assert_eq!(lookup.get("a").map(String::as_str), Some("SLE"));
        assert_eq!(lookup.get("b").map(String::as_str), Some("NGA"));
        assert!(!lookup.contains_key("c"));
        assert!(!dir.path().join(".places.new").exists());
    }

    #[test]
    fn the_summary_adds_up_every_partition() {
        let dir = tempfile::tempdir().unwrap();
        let r = ViewResult {
            columns: vec![
                ColumnInfo::new("where", ColumnType::String),
                ColumnInfo::new("start", ColumnType::Date),
            ],
            data: vec![
                vec![json!("SLE"), json!("2026-06-15T08:30:00+01:00")],
                vec![json!("NGA"), json!("2026-06-15T08:30:00+01:00")],
                vec![json!("NGA"), json!("June")],
            ],
        };
        let (_, summary) = write(r, &dir.path().join("t"), "country", |row| {
            row[0].as_str().map(str::to_string)
        })
        .unwrap();
        assert_eq!(
            summary.messages(),
            [
                "start: 2 dateTime values written as their date",
                "start: 1 value did not fit date and was written as null",
            ]
        );
    }

    #[test]
    fn values_that_differ_only_in_case_keep_all_their_rows() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("t");
        let r = result(
            &["id", "where"],
            vec![
                vec![json!("a"), json!("Kano")],
                vec![json!("b"), json!("KANO")],
            ],
        );
        write(r, &table, "region", |row| {
            row[1].as_str().map(str::to_string)
        })
        .unwrap();
        // Each value is in a file of its own, on any disk.
        assert_eq!(table_files(&table, "region").len(), 2);
        let lookup = read_lookup(&table, "id", "region").unwrap();
        assert_eq!(lookup.get("a").map(String::as_str), Some("Kano"));
        assert_eq!(lookup.get("b").map(String::as_str), Some("KANO"));
    }

    /// More rows than a row group and than the batches they are encoded in,
    /// the partitions taking turns.
    #[test]
    fn rows_given_one_at_a_time_come_back_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("t");
        fs::create_dir_all(table.join("country=OLD")).unwrap();
        let columns = vec![ColumnInfo::new("n", ColumnType::Integer)];
        let mut t = PartitionedTable::create(&table, "country", columns).unwrap();
        let of = |n: usize| match n % 4 {
            0 => None,
            1 => Some("NGA".to_string()),
            _ => Some("SLE".to_string()),
        };
        let total = 2 * ROW_GROUP_ROWS + 2 * BATCH_ROWS + 6;
        for n in 0..total {
            t.push(vec![json!(n)], of(n)).unwrap();
        }
        // The old table is there until the new one is finished.
        assert!(table.join("country=OLD").exists());
        let (rows, summary) = t.finish().unwrap();
        assert_eq!(rows, total);
        assert!(summary.is_empty());
        assert!(!table.join("country=OLD").exists());
        assert_eq!(table_files(&table, "country").len(), 3);
        for (value, dir) in [
            (None, NULL_PARTITION),
            (Some("NGA"), "NGA"),
            (Some("SLE"), "SLE"),
        ] {
            let file = table.join(format!("country={dir}/part-0.parquet"));
            let mut got = Vec::new();
            for batch in open_parquet(&file).unwrap().build().unwrap() {
                let batch = batch.unwrap();
                let n = batch.column(0).as_primitive::<Int64Type>();
                got.extend(n.values().iter().map(|n| *n as usize));
                let country = strings(batch.column(1)).unwrap();
                assert!(country.iter().all(|c| c.as_deref() == value), "{dir}");
            }
            let expected: Vec<usize> = (0..total).filter(|n| of(*n).as_deref() == value).collect();
            assert!(got == expected, "{dir}");
        }
    }

    #[test]
    fn rewriting_replaces_old_partitions() {
        let dir = tempfile::tempdir().unwrap();
        let table = dir.path().join("t");
        let r = result(&["id"], vec![vec![json!("a")]]);
        write(r.clone(), &table, "country", |_| Some("NGA".into())).unwrap();
        write(r, &table, "country", |_| Some("SLE".into())).unwrap();
        assert!(!table.join("country=NGA").exists());
        assert!(table.join("country=SLE").exists());
    }

    #[test]
    fn picks_the_first_rule_the_view_has() {
        let lookups = vec![
            Lookup {
                key: "location_id".into(),
                table: "locations".into(),
                table_key: Some("id".into()),
            },
            Lookup {
                key: "campaign_id".into(),
                table: "campaign_calendar".into(),
                table_key: None,
            },
        ];
        let both = result(&["campaign_id", "location_id"], vec![]);
        assert_eq!(
            rule_for(&both.columns, &lookups).map(|(l, i)| (l.key.as_str(), i)),
            Some(("location_id", 1))
        );
        let campaign = result(&["campaign_id"], vec![]);
        assert_eq!(
            rule_for(&campaign.columns, &lookups).map(|(l, _)| l.table.as_str()),
            Some("campaign_calendar")
        );
        assert!(rule_for(&result(&["x"], vec![]).columns, &lookups).is_none());
    }
}
