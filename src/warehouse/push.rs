//! Mirroring the warehouse to object storage with rclone, so dashboards and
//! other consumers read the same files from the cloud. raw/ is never pushed.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::catalog;
use super::config::{Hook, PushFile, Settings};
use super::tools;

/// `published` is set once the push has replaced the live catalog.duckdb.
pub fn push(s: &Settings, published: &mut bool) -> Result<()> {
    let p = s
        .push
        .as_ref()
        .context("no [push] section in the config: set remote and bucket")?;
    // The bucket itself is listed, not the remote's buckets: a key that is
    // limited to one bucket may not list them all.
    let bucket = format!("{}:{}", p.remote, p.bucket);
    tools::output(tools::command(&s.rclone).args(["lsd", &bucket])).with_context(|| {
        format!(
            "cannot read bucket {} on rclone remote {}",
            p.bucket, p.remote
        )
    })?;
    println!(
        "== push {} → {}{}",
        s.data.display(),
        p.target("").trim_end_matches('/'),
        if s.dry_run { " (dry run)" } else { "" }
    );
    if let Some(name) = &p.uploaded_list {
        let mut list = Uploaded::read(s.data.join(name))?;
        // All of them are compared before anything is uploaded.
        for listing in compare(s, p, &list)? {
            copy_and_delete_own(s, p, &listing, &mut list)?;
            println!("   {}/", listing.dir);
        }
    } else {
        for dir in p.dirs.iter().filter(|dir| s.data.join(dir).is_dir()) {
            tools::run(&mut transfer(s, p, "sync", dir))?;
            println!("   {dir}/");
        }
    }
    // The catalog's files are uploaded below, after it is built, even when
    // `files` lists them. catalog.duckdb is only fhir-pipes' when it builds it;
    // otherwise a listed one (from a hook, say) is uploaded here as usual.
    let mut managed = Vec::new();
    if let Some(c) = &s.catalog {
        managed.push(catalog::SQL_FILE);
        if c.spark.is_some() {
            managed.push(catalog::SPARK_FILE);
        }
        if c.duckdb_file {
            managed.push(catalog::DUCKDB_FILE);
        }
    }
    for file in &p.files {
        let src = s.data.join(file);
        if !src.is_file() || managed.contains(&file.as_str()) {
            continue;
        }
        let mut cmd = tools::command(&s.rclone);
        cmd.arg("copyto");
        if s.dry_run {
            cmd.arg("--dry-run");
        }
        cmd.arg(&src).arg(p.target(file));
        tools::run(&mut cmd)?;
        println!("   {file}");
    }
    // The catalog goes last, once the files its views name are uploaded.
    // catalog.duckdb pointing at the bucket can only be built now: DuckDB reads
    // each table's schema from the files when it creates the view.
    if let Some(c) = s.catalog.as_ref().filter(|_| p.catalog) {
        let mut files = vec![catalog::SQL_FILE];
        if c.spark.is_some() {
            files.push(catalog::SPARK_FILE);
        }
        if c.duckdb_file {
            if c.base_url.is_some() && !s.dry_run {
                catalog::build_duckdb(s, c)?;
                *published = true;
            }
            files.push(catalog::DUCKDB_FILE);
        }
        for file in files {
            let src = s.data.join(file);
            if !src.is_file() {
                // A dry run has built nothing yet: rclone would fail on a
                // file that is not there.
                if s.dry_run {
                    println!("   {file} (would be built and uploaded)");
                }
                continue;
            }
            let mut cmd = tools::command(&s.rclone);
            cmd.arg("copyto");
            if s.dry_run {
                cmd.arg("--dry-run");
            }
            cmd.arg(&src).arg(p.target(file));
            tools::run(&mut cmd)?;
            println!("   {file}");
        }
    }
    Ok(())
}

/// The rclone command that uploads the directory `dir`: `sync` or `copy`.
fn transfer(s: &Settings, p: &PushFile, how: &str, dir: &str) -> Command {
    let mut cmd = tools::command(&s.rclone);
    cmd.arg(how);
    if s.dry_run {
        cmd.arg("--dry-run");
    }
    cmd.args([
        "--checksum",
        "--fast-list",
        "--transfers",
        "8",
        "--stats-one-line",
    ]);
    for pattern in &p.exclude {
        cmd.args(["--exclude", pattern]);
    }
    cmd.arg(s.data.join(dir)).arg(p.target(dir));
    cmd
}

/// `uploaded_list`: the files that were uploaded, as paths in the warehouse.
#[derive(Default, Serialize, Deserialize)]
struct Uploaded {
    #[serde(skip)]
    path: PathBuf,
    files: BTreeSet<String>,
}

impl Uploaded {
    /// The list at `path`; empty when there is none yet.
    fn read(path: PathBuf) -> Result<Uploaded> {
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Uploaded {
                    path,
                    ..Uploaded::default()
                });
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let list: Uploaded = serde_json::from_slice(&text)
            .with_context(|| format!("{} is not a list of uploaded files", path.display()))?;
        Ok(Uploaded { path, ..list })
    }

    fn write(&self) -> Result<()> {
        crate::fs::atomic_write(&self.path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

/// The files of one of the `dirs`, as paths in the warehouse.
struct Listing<'a> {
    dir: &'a str,
    here: BTreeSet<String>,
    there: BTreeSet<String>,
}

/// Lists the `dirs` of the warehouse, here and in the bucket. Names what the
/// bucket has that is not on `list`, which the push leaves there. It is an
/// error when that is in a table of this warehouse: the files of both would be
/// read as one table.
fn compare<'a>(s: &Settings, p: &'a PushFile, list: &Uploaded) -> Result<Vec<Listing<'a>>> {
    let files = |dir: &str, at: &str| -> Result<BTreeSet<String>> {
        let mut cmd = tools::command(&s.rclone);
        cmd.args(["lsf", "--recursive", "--files-only", "--fast-list"]);
        for pattern in &p.exclude {
            cmd.args(["--exclude", pattern]);
        }
        let found = tools::output(cmd.arg(at))?;
        Ok(found.lines().map(|file| format!("{dir}/{file}")).collect())
    };
    let mut listings = Vec::new();
    for dir in p.dirs.iter().filter(|dir| s.data.join(dir).is_dir()) {
        listings.push(Listing {
            dir,
            here: files(dir, &s.data.join(dir).display().to_string())?,
            there: files(dir, &p.target(dir))?,
        });
    }
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    let mut tables = BTreeSet::new();
    for listing in &listings {
        tables.extend(listing.here.iter().map(|file| table(file)));
        for file in listing.there.difference(&listing.here) {
            if !list.files.contains(file) {
                *left.entry(table(file)).or_default() += 1;
            }
        }
    }
    let mut mixed = Vec::new();
    for (name, count) in left {
        let also = if tables.contains(name) {
            mixed.push(name);
            ", which has files of this warehouse too"
        } else {
            ""
        };
        println!("   left {name} in the bucket: {count} not uploaded from this warehouse{also}");
    }
    anyhow::ensure!(
        mixed.is_empty(),
        "nothing was uploaded: {} has files that this warehouse did not upload in {}, which it \
         makes too, and both would be read as one table. Delete them there, or set another \
         path in [push]",
        p.target("").trim_end_matches('/'),
        mixed.join(", ")
    );
    Ok(listings)
}

/// Uploads a directory and deletes in the bucket what `list` has and the
/// warehouse does not.
fn copy_and_delete_own(
    s: &Settings,
    p: &PushFile,
    listing: &Listing<'_>,
    list: &mut Uploaded,
) -> Result<()> {
    let Listing { dir, here, there } = listing;
    let gone = there.difference(here);
    let own: Vec<&String> = gone.filter(|file| list.files.contains(*file)).collect();
    // New files are listed first, so that those of an upload that stops
    // halfway are known as this warehouse's. A file that is there already may
    // be another program's until it is replaced.
    list.files.extend(here.difference(there).cloned());
    if !s.dry_run {
        list.write()?;
    }
    tools::run(&mut transfer(s, p, "copy", dir))?;
    list.files.extend(here.iter().cloned());
    if !s.dry_run {
        list.write()?;
    }
    if !own.is_empty() {
        delete(s, p, dir, &own)?;
        for file in own {
            list.files.remove(file);
        }
        if !s.dry_run {
            list.write()?;
        }
    }
    Ok(())
}

/// The table a file belongs to, as `parquet/patients` for
/// `parquet/patients/country=UGA/part-0.parquet`.
fn table(file: &str) -> &str {
    let mut slashes = file.match_indices('/').map(|(at, _)| at);
    slashes.nth(1).map_or(file, |at| &file[..at])
}

/// Deletes `files`, which are in `dir`, from the bucket.
fn delete(s: &Settings, p: &PushFile, dir: &str, files: &[&String]) -> Result<()> {
    // Without a name in it, rclone could take it as no limit at all.
    anyhow::ensure!(!files.is_empty(), "no files to delete");
    let mut names = tempfile::NamedTempFile::new()?;
    for file in files {
        writeln!(names, "{}", &file[dir.len() + 1..])?;
    }
    names.flush()?;
    let mut cmd = tools::command(&s.rclone);
    cmd.arg("delete");
    if s.dry_run {
        cmd.arg("--dry-run");
    }
    cmd.arg("--files-from-raw").arg(names.path());
    tools::run(cmd.arg(p.target(dir)))
}

/// Run a hook with the run's details in its environment: DATA, FHIR_BASE,
/// SERVER_NAME and RUN_ID, and `env` (STATUS, and REFRESHED_AT after a run that
/// succeeded or FAILED_STEP, ERROR and EXIT_CODE after one that failed). It
/// runs in the config file's directory.
pub fn hook(s: &Settings, h: &Hook, program: &str, env: &[(&str, &str)]) -> Result<()> {
    println!("== hook {}", h.name);
    tools::run(
        Command::new(program)
            .args(&h.run[1..])
            .current_dir(&s.base_dir)
            .env("DATA", &s.data)
            .env("FHIR_BASE", s.server_used().unwrap_or(""))
            .env("SERVER_NAME", &s.server_name)
            // Set by a supervisor (fhir-pipes serve): the same for every
            // attempt of one run.
            .env(
                "RUN_ID",
                std::env::var("FHIR_PIPES_RUN_ID").unwrap_or_default(),
            )
            .envs(env.iter().copied()),
    )
    .with_context(|| format!("hook {}", h.name))
}
