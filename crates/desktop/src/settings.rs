// ABOUTME: The folder the app keeps its own files in, and how those JSON files are read and written.
// ABOUTME: They are private to their owner and replaced whole, so a crash leaves the earlier one.

use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Names the settings folder, in place of the one in
/// ~/Library/Application Support.
const DIR_ENV: &str = "FHIR_PIPES_DESKTOP_DIR";

/// `$FHIR_PIPES_DESKTOP_DIR`, else `FHIR Pipes` in the person's
/// Application Support folder: the app's earlier name, which finds what was
/// saved then.
pub fn dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(DIR_ENV).filter(|d| !d.is_empty()) {
        return dir.into();
    }
    home().join("Library/Application Support/FHIR Pipes")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

/// The folder a person typed. One that begins with `~`, or that names no
/// place to start from, is in their home folder: an app opened from the
/// Finder starts in `/`.
pub fn typed_folder(text: &str) -> PathBuf {
    in_home(text.trim(), &home())
}

fn in_home(text: &str, home: &Path) -> PathBuf {
    match text.strip_prefix('~') {
        _ if text.is_empty() => PathBuf::new(),
        Some("") => home.into(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        // `join` leaves an absolute path as it is.
        _ => home.join(text),
    }
}

/// The settings in the file at `path`, or empty ones when there is no file.
pub fn read<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    let failed = |e: &dyn std::fmt::Display| format!("Could not read {}: {e}", path.display());
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| failed(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(failed(&e)),
    }
}

/// Writes the file whole or not at all, readable by its owner only.
pub fn write(path: &Path, settings: &impl Serialize) -> Result<(), String> {
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    write_text(path, &(json + "\n"))
}

/// As `write`, for a file that is text.
pub fn write_text(path: &Path, text: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Could not save {}: {e}", path.display());
    make_private_dir(path.parent().unwrap_or(Path::new("."))).map_err(failed)?;
    let mut partial = path.as_os_str().to_owned();
    partial.push(".tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)
        .map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    file.sync_all().map_err(failed)?;
    std::fs::rename(&partial, path).map_err(failed)
}

/// Makes `dir`, and the folders above it, for its owner only.
pub fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_folder_is_found_from_home() {
        let home = Path::new("/Users/ada");
        for (text, folder) in [
            ("/data/out", "/data/out"),
            ("~", "/Users/ada"),
            ("~/out", "/Users/ada/out"),
            ("out/one", "/Users/ada/out/one"),
            ("~old/out", "/Users/ada/~old/out"),
            ("", ""),
        ] {
            assert_eq!(in_home(text, home), Path::new(folder), "{text}");
        }
    }
}
