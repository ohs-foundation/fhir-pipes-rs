//! The integration tests, as one program: each file here is a module of it.
//! Every program that links the library and its dependencies adds to the
//! time a rebuild takes, and one program runs all of the tests in parallel.
//!
//! `cargo test --test all` runs them, and `cargo test --test all export::`
//! those of `export.rs`. A new file needs a `mod` line below.

mod common;

mod check;
mod diff;
mod exit_codes;
mod export;
mod export_bulk;
mod export_filters;
mod export_hapi_db;
mod export_servers;
mod external;
mod extract;
mod generate_snapshot;
mod import;
mod import_guide;
mod import_package;
mod import_parameters;
mod import_previous;
mod import_record_views;
mod index;
mod libraries;
mod load;
mod location_hierarchy;
mod map_run;
mod omop_example;
mod population;
mod profile;
mod profile_check;
mod progress;
mod query;
mod refresh_catalog;
mod refresh_database;
mod refresh_files;
mod refresh_libraries;
mod refresh_publish;
mod refresh_server;
mod refresh_views;
mod serve;
mod serve_auth;
mod serve_query;
mod split;
mod sync;
mod terminology;
mod transform;
mod views;
mod views_db;

/// A file without its `mod` line would be left out without a word.
#[test]
fn every_test_file_is_listed() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/all");
    let listed: Vec<&str> = include_str!("main.rs")
        .lines()
        .filter_map(|l| l.strip_prefix("mod ")?.strip_suffix(';'))
        .collect();
    let missing: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
        .filter(|name| name != "main" && !listed.contains(&name.as_str()))
        .collect();
    assert!(missing.is_empty(), "no mod line in main.rs: {missing:?}");
}
