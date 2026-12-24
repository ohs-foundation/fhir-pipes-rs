//! The views step: download each resource type the views read, run the views
//! in memory, and write each view's table, partitioned, as its rows come, to
//! the staging directory, with what each table was built from for an upsert.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use fhir_pipes_sof::ColumnInfo;
use fhir_pipes_sof::output::WriteSummary;
use serde_json::Value;

use crate::error::usage;
use crate::progress::{self, Kind, Progress, Task};
use crate::views::run::{View, ViewRows};

use super::config::{Lookup, Settings};
use super::{fhir, partition, stage};

/// What the views step did.
pub(super) struct ViewsDone {
    /// Whether anything was downloaded from the server.
    pub(super) downloaded: bool,
    /// The tables the views wrote.
    pub(super) tables: BTreeSet<String>,
    /// For an upsert: each table with what its rows were built from
    /// (`fingerprint`).
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    pub(super) built: BTreeMap<String, String>,
    /// Each table's values that did not match their column's type, in the
    /// order the tables were written.
    pub(super) mismatches: Vec<(String, WriteSummary)>,
}

/// Download each resource type the views read, then run each type's views on
/// one read of it, a chunk of resources at a time, and write each view's
/// table, partitioned by the lookup rules, to the staging directory, and the
/// views to the staged views/. Each chunk's rows are written and dropped
/// before the next is read, except those of the types whose views write
/// lookup tables: these run first, their rows are held, and their tables are
/// all written before any other (`write_order`).
pub(super) fn views_step(s: &Settings, stage: &stage::Stage) -> Result<ViewsDone> {
    let dir = s
        .views
        .as_ref()
        .context("no views directory")
        .map_err(usage)?;
    println!("== views ({})", dir.display());
    // A missing, unreadable or invalid ViewDefinition is the operator's to fix.
    let all = crate::views::run::discover(dir, &s.strip_prefix).map_err(usage)?;
    if all.is_empty() {
        return Err(usage(anyhow::anyhow!(
            "no ViewDefinitions in {}",
            dir.display()
        )));
    }
    crate::views::run::save(&all, &stage.dir("views"))?;

    let mut by_type: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, v) in all.iter().enumerate() {
        by_type.entry(v.resource.as_str()).or_default().push(i);
    }
    let ndjson = |t: &str| s.raw_dir().join(format!("{t}.ndjson"));
    let download: Vec<&str> = by_type
        .keys()
        .copied()
        .filter(|t| {
            !s.reuse_raw
                || std::fs::metadata(ndjson(t)).is_ok_and(|m| m.len() == 0)
                || !ndjson(t).exists()
        })
        .collect();
    let downloaded = !s.reads_files() && !download.is_empty();
    if downloaded {
        fhir::export(s, &download)?;
    }

    // Tables other views look their partition up in are written first, and
    // read back from the staging directory: the types whose views write them
    // run first, and their tables are written once they have all run, the
    // lookup tables first, each group in view order, as if every view had
    // run before any table was written.
    let sources: BTreeSet<&str> = s.lookups.iter().map(|l| l.table.as_str()).collect();
    let is_source = |i: usize| sources.contains(all[i].table.as_str());
    let write_order = |i: usize| (!is_source(i), i);
    let (first, rest): (Vec<_>, Vec<_>) = by_type
        .iter()
        .partition(|(_, idx)| idx.iter().any(|&i| is_source(i)));

    let mut writer = TableWriter {
        s,
        stage,
        lookups: Lookups::default(),
        built: BTreeMap::new(),
        mismatches: Vec::new(),
    };
    // One type's views, in view order, run over one read of its file: each
    // chunk's rows, a list for each view, go to `rows_of`.
    let run_type = |rtype: &str,
                    rows: &mut ViewRows,
                    rows_of: &mut dyn FnMut(Vec<Vec<Row>>) -> Result<()>|
     -> Result<usize> {
        // A type the files lack gives its views empty tables.
        if s.reads_files() && !ndjson(rtype).exists() {
            println!("   {rtype}: none in the files; its views write empty tables");
            return Ok(0);
        }
        let size = std::fs::metadata(ndjson(rtype)).map_or(0, |m| m.len());
        let progress = Progress::events_only(Task::Views, Some(rtype), None);
        let mut n = 0;
        for chunk in crate::fhir::chunks::open(&ndjson(rtype))? {
            crate::stop::check()?;
            let chunk = chunk?;
            let resources = chunk.values(s.threads)?;
            n += resources.len();
            rows.add(&resources, s.threads)?;
            drop(resources);
            rows_of(rows.take())?;
            progress.read_to(chunk.len(), chunk.end(), size);
        }
        progress.read_to(0, size, size);
        Ok(n)
    };
    let views_of = |idx: &[usize]| {
        ViewRows::new(
            idx.iter()
                .map(|&i| (all[i].name.as_str(), &all[i].definition))
                .collect(),
        )
    };
    let done = |rtype: &str, n: usize, idx: &[usize], t: Instant| {
        println!(
            "   {rtype}: {n} resources, {} view(s), {:.1}s",
            idx.len(),
            t.elapsed().as_secs_f64()
        );
    };

    let mut held = Vec::new();
    for (rtype, idx) in first {
        crate::stop::check()?;
        let t = Instant::now();
        let mut views = views_of(idx);
        let columns = views.columns()?;
        let mut all_rows: Vec<Vec<Row>> = idx.iter().map(|_| Vec::new()).collect();
        let n = run_type(rtype, &mut views, &mut |chunk| {
            for (all, rows) in all_rows.iter_mut().zip(chunk) {
                all.extend(rows);
            }
            Ok(())
        })?;
        done(rtype, n, idx, t);
        held.extend(idx.iter().copied().zip(columns.into_iter().zip(all_rows)));
    }
    held.sort_by_key(|(i, _)| write_order(*i));
    for (i, (columns, rows)) in held {
        let mut table = writer.start(i, &all[i], columns)?;
        table.add(rows)?;
        writer.finish(table)?;
    }
    for (rtype, idx) in rest {
        crate::stop::check()?;
        let t = Instant::now();
        let mut views = views_of(idx);
        let mut tables = Vec::new();
        for (&i, columns) in idx.iter().zip(views.columns()?) {
            tables.push(writer.start(i, &all[i], columns)?);
        }
        let n = run_type(rtype, &mut views, &mut |chunk| {
            add_rows(&mut tables, chunk, s.threads)
        })?;
        done(rtype, n, idx, t);
        for table in tables {
            writer.finish(table)?;
        }
    }
    // The type mismatches in the order the tables were written before they
    // were written a type at a time.
    let mut mismatches = writer.mismatches;
    mismatches.sort_by_key(|(i, _, _)| write_order(*i));
    Ok(ViewsDone {
        built: writer.built,
        downloaded,
        mismatches: mismatches.into_iter().map(|(_, t, w)| (t, w)).collect(),
        tables: all.into_iter().map(|v| v.table).collect(),
    })
}

/// What a table's rows are built from besides its resources, for an upsert,
/// which rewrites only the rows of resources that changed: its view, its
/// partition column and lookup (`lookup`, with a digest of the lookup's
/// keys and values), and the fhir-pipes version, whose views engine could
/// give other rows. When it differs from the last load's, the table is
/// loaded in full.
fn fingerprint(v: &View, partition_column: &str, lookup: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for part in [
        env!("CARGO_PKG_VERSION"),
        &v.json.to_string(),
        partition_column,
        lookup,
    ] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    crate::fs::hex(&h.finalize())
}

/// A digest of a lookup: its keys and values, sorted.
fn lookup_digest(m: &HashMap<String, String>) -> String {
    use sha2::{Digest, Sha256};
    let mut entries: Vec<(&String, &String)> = m.iter().collect();
    entries.sort();
    let mut h = Sha256::new();
    for (k, v) in entries {
        h.update(k.as_bytes());
        h.update([0]);
        h.update(v.as_bytes());
        h.update([0]);
    }
    crate::fs::hex(&h.finalize())
}

/// A view's row: its column values in column order.
type Row = Vec<Value>;

/// Add each table's rows of a chunk, several tables at a time.
fn add_rows(tables: &mut [Table], chunk: Vec<Vec<Row>>, threads: usize) -> Result<()> {
    let workers = threads.clamp(1, tables.len().max(1));
    let mut work = tables.iter_mut().zip(chunk);
    let mut result = Ok(());
    crate::work::run(
        workers,
        || work.next(),
        |(table, rows)| table.add(rows),
        |r| {
            if result.is_ok() {
                result = r;
            }
            result.is_ok()
        },
    );
    result
}

/// The lookup tables that partitions come from, each read once.
#[derive(Default)]
struct Lookups {
    /// (table, key) → key → partition value.
    maps: HashMap<(String, String), Arc<HashMap<String, String>>>,
    /// (table, key) → a digest of that lookup, for an upsert.
    digests: HashMap<(String, String), String>,
}

/// Writes the views' tables to the staging directory.
struct TableWriter<'a> {
    s: &'a Settings,
    stage: &'a stage::Stage,
    lookups: Lookups,
    /// Each table started, with its fingerprint, for an upsert.
    built: BTreeMap<String, String>,
    /// Each table written, by its view's index, with the values that did not
    /// match their column's type.
    mismatches: Vec<(usize, String, WriteSummary)>,
}

/// A view's table being written.
struct Table<'a> {
    /// The view, and its index.
    view: &'a View,
    index: usize,
    out: partition::PartitionedTable,
    lookup: Option<TableLookup<'a>>,
}

/// Where a table's rows get their partition.
struct TableLookup<'a> {
    rule: &'a Lookup,
    /// The rule's key column in the view, and in the lookup table.
    column: usize,
    table_key: String,
    /// The lookup, or `None` when there is no such table.
    map: Option<Arc<HashMap<String, String>>>,
    /// Rows whose key is null, and rows whose key is not in the lookup
    /// table (or is not text: the lookup's keys are read as text), for a
    /// warning.
    no_key: usize,
    not_found: usize,
}

impl Table<'_> {
    fn add(&mut self, rows: Vec<Row>) -> Result<()> {
        for row in rows {
            let value = self.lookup.as_mut().and_then(|l| l.partition_of(&row));
            self.out.push(row, value)?;
        }
        Ok(())
    }
}

impl TableLookup<'_> {
    fn partition_of(&mut self, row: &[Value]) -> Option<String> {
        let key = &row[self.column];
        if key.is_null() {
            self.no_key += 1;
            return None;
        }
        let map = self.map.as_ref();
        let found = map.and_then(|m| key.as_str().and_then(|k| m.get(k)).cloned());
        if found.is_none() {
            self.not_found += 1;
        }
        found
    }

    /// Warn of the table's rows, `n` in all, that are in the null partition.
    fn warn(&self, table: &str, n: usize) {
        let (no_key, not_found) = (self.no_key, self.not_found);
        let (l, key) = (self.rule, &self.table_key);
        if self.map.is_none() {
            println!(
                "   warning: parquet/{table}: {} of {n} rows in the null partition: there is no \
                 lookup table parquet/{} to find `{}` in",
                no_key + not_found,
                l.table,
                l.key
            );
        } else if no_key + not_found > 0 {
            let mut why = Vec::new();
            if not_found > 0 {
                why.push(format!(
                    "{not_found} with a `{}` not in {}.{key}",
                    l.key, l.table
                ));
            }
            if no_key > 0 {
                why.push(format!("{no_key} without a `{}`", l.key));
            }
            println!(
                "   warning: parquet/{table}: {} of {n} rows in the null partition ({})",
                no_key + not_found,
                why.join(", ")
            );
        }
    }
}

impl<'a> TableWriter<'a> {
    /// Start the table of view `index`, reading the lookup table its
    /// partitions come from, which must be written by now.
    fn start(
        &mut self,
        index: usize,
        view: &'a View,
        columns: Vec<ColumnInfo>,
    ) -> Result<Table<'a>> {
        let s = self.s;
        // The partition column is added to every row; a view column of the
        // same name would be lost beside it.
        if columns.iter().any(|c| c.name == s.partition_column) {
            return Err(usage(anyhow::anyhow!(
                "view {} has a column `{}`, which is the partition column; \
                 set [partition] column to another name",
                view.name,
                s.partition_column
            )));
        }
        let lookup = match partition::rule_for(&columns, &s.lookups) {
            None => None,
            Some((rule, column)) => {
                let table_key = rule.table_key.clone().unwrap_or_else(|| rule.key.clone());
                Some(TableLookup {
                    rule,
                    column,
                    map: self.lookup(&rule.table, &table_key)?,
                    table_key,
                    no_key: 0,
                    not_found: 0,
                })
            }
        };
        if s.upsert() {
            let from = match &lookup {
                None => "none".to_string(),
                Some(l) => format!(
                    "{} in {}.{}: {}",
                    l.rule.key,
                    l.rule.table,
                    l.table_key,
                    match l.map {
                        Some(_) =>
                            &self.lookups.digests[&(l.rule.table.clone(), l.table_key.clone())],
                        None => "no table",
                    }
                ),
            };
            self.built.insert(
                view.table.clone(),
                fingerprint(view, &s.partition_column, &from),
            );
        }
        let out = partition::PartitionedTable::create(
            &self.stage.table(&view.table),
            &s.partition_column,
            columns,
        )?;
        Ok(Table {
            view,
            index,
            out,
            lookup,
        })
    }

    /// `key` → partition value from the lookup table `table`, or `None` when
    /// there is no such table.
    fn lookup(&mut self, table: &str, key: &str) -> Result<Option<Arc<HashMap<String, String>>>> {
        let table_dir = self.stage.read(table);
        if !table_dir.is_dir() {
            return Ok(None);
        }
        let cache_key = (table.to_string(), key.to_string());
        if let Some(m) = self.lookups.maps.get(&cache_key) {
            return Ok(Some(m.clone()));
        }
        let m = partition::read_lookup(&table_dir, key, &self.s.partition_column)
            .with_context(|| format!("reading lookup table {table}"))?;
        if self.s.upsert() {
            self.lookups
                .digests
                .insert(cache_key.clone(), lookup_digest(&m));
        }
        let m = Arc::new(m);
        self.lookups.maps.insert(cache_key, m.clone());
        Ok(Some(m))
    }

    /// Write what is left of a table and put it in the staging directory.
    fn finish(&mut self, table: Table) -> Result<()> {
        let v = table.view;
        let (n, summary) = table.out.finish()?;
        println!(
            "   {} ({}) → parquet/{} ({n} rows)",
            v.name, v.resource, v.table
        );
        let dir = self.s.parquet_dir().join(&v.table);
        progress::output(Kind::Table, &v.table, &dir, n);
        self.mismatches
            .push((table.index, v.table.clone(), summary));
        if let Some(l) = &table.lookup {
            l.warn(&v.table, n);
        }
        Ok(())
    }
}
