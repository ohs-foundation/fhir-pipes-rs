//! Mirroring the warehouse to object storage with rclone, so dashboards and
//! other consumers read the same files from the cloud. raw/ is never pushed.

use std::process::Command;

use anyhow::{Context, Result};

use super::catalog;
use super::config::{Hook, Settings};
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
    for dir in &p.dirs {
        let src = s.data.join(dir);
        if !src.is_dir() {
            continue;
        }
        let mut cmd = tools::command(&s.rclone);
        cmd.arg("sync");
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
        cmd.arg(&src).arg(p.target(dir));
        tools::run(&mut cmd)?;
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
