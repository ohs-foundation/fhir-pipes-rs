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
    let list = p.uploaded_list.as_ref();
    let list = list.map(|name| Uploaded::read(s.data.join(name)));
    let mut list = list.transpose()?;
    for dir in &p.dirs {
        let src = s.data.join(dir);
        if !src.is_dir() {
            continue;
        }
        match &mut list {
            Some(list) => copy_and_delete_own(s, p, dir, list)?,
            None => tools::run(&mut transfer(s, p, "sync", dir))?,
        }
        println!("   {dir}/");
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

/// Uploads `dir` and deletes in the bucket what `list` has and the warehouse
/// does not. Files there that are in neither are left, and named.
fn copy_and_delete_own(s: &Settings, p: &PushFile, dir: &str, list: &mut Uploaded) -> Result<()> {
    let files = |at: &str| -> Result<BTreeSet<String>> {
        let mut cmd = tools::command(&s.rclone);
        cmd.args(["lsf", "--recursive", "--files-only", "--fast-list"]);
        for pattern in &p.exclude {
            cmd.args(["--exclude", pattern]);
        }
        let found = tools::output(cmd.arg(at))?;
        Ok(found.lines().map(|file| format!("{dir}/{file}")).collect())
    };
    let here = files(&s.data.join(dir).display().to_string())?;
    let there = files(&p.target(dir))?;
    tools::run(&mut transfer(s, p, "copy", dir))?;
    let (own, others): (Vec<&String>, Vec<&String>) = there
        .difference(&here)
        .partition(|file| list.files.contains(*file));
    // Only once they are uploaded: a file of another program with one of
    // these names would else count as uploaded after a failed copy.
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
    let tables: BTreeSet<&str> = here.iter().map(|file| table(file)).collect();
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for file in others {
        *left.entry(table(file)).or_default() += 1;
    }
    for (name, count) in left {
        let also = match tables.contains(name) {
            true => ", which has files of this warehouse too",
            false => "",
        };
        println!("   left {name} in the bucket: {count} not uploaded from this warehouse{also}");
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
