//! Has the linker leave symbols out of release builds, and lists the files of
//! the import packages in ../../examples/import that are built into the app.
//!
//! `strip = true` does not work with Rust 1.100 on macOS: it runs `rust-objcopy`,
//! which cannot find its libLLVM, so Cargo warns and leaves the symbols in.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The included packages, in the order they are listed.
const PACKAGES: [&str; 3] = ["icr-dhis2", "icr-digit", "digit-visits"];

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let var = |name| std::env::var(name).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") == "macos" && var("PROFILE") == "release" {
        println!("cargo::rustc-link-arg-bins=-Wl,-S,-x");
    }
    let root = Path::new(&var("CARGO_MANIFEST_DIR")).join("../../examples/import");
    let out = Path::new(&var("OUT_DIR")).join("packages.rs");
    std::fs::write(out, packages(&root)).expect("OUT_DIR can be written");
}

/// The Rust text of a list with the name and the files of each package.
fn packages(root: &Path) -> String {
    let mut text = "&[\n".to_string();
    for name in PACKAGES {
        let folder = root.join(name);
        // A folder is changed when a file is added to it.
        println!("cargo::rerun-if-changed={}", folder.display());
        let mut files = Vec::new();
        add_files(&folder, &mut files);
        files.sort();
        writeln!(text, "({name:?}, &[").expect("a string can be written");
        for file in files {
            let path = file.strip_prefix(&folder).expect("it is in the folder");
            writeln!(text, "({path:?}, include_str!({file:?})),").expect("a string can be written");
        }
        text.push_str("]),\n");
    }
    text + "]\n"
}

fn add_files(folder: &Path, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(folder)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", folder.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        match path.is_dir() {
            _ if hidden => {}
            true => add_files(&path, files),
            false => files.push(path),
        }
    }
}
