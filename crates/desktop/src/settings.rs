// ABOUTME: The folder the app keeps its own files in, and how those JSON files are read and written.
// ABOUTME: They are private to their owner and replaced whole, so a crash leaves the earlier one.

use std::fs::{File, OpenOptions, TryLockError};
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

pub fn home() -> PathBuf {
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
    let folder = path.parent().unwrap_or(Path::new("."));
    make_private_dir(folder).map_err(failed)?;
    // Two copies of the app each have their own.
    let mut partial = tempfile::Builder::new()
        .prefix(".fhir-pipes-")
        .tempfile_in(folder)
        .map_err(failed)?;
    partial.write_all(text.as_bytes()).map_err(failed)?;
    partial.as_file().sync_all().map_err(failed)?;
    partial.persist(path).map_err(|e| failed(e.error))?;
    Ok(())
}

/// Changes the settings in the file at `path` and gives them as they are then.
/// They are read again first: another page, or another copy of the app, may
/// have saved something since the caller read them. Nothing changes when
/// `change` fails.
pub fn update<T: Serialize + DeserializeOwned + Default>(
    path: &Path,
    change: impl FnOnce(&mut T) -> Result<(), String>,
) -> Result<T, String> {
    let _lock = lock(path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    let mut settings = read(path)?;
    change(&mut settings)?;
    write(path, &settings)?;
    Ok(settings)
}

/// A locked file. It is unlocked, not only closed, when this is dropped: a
/// program that the app starts at that moment has a copy of the open file for
/// an instant, and would keep the lock.
pub struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Waits until no other copy of the app is changing the settings in `dir`.
/// They can change again when what it gives is dropped.
fn lock(dir: &Path) -> std::io::Result<Lock> {
    make_private_dir(dir)?;
    let file = lock_file(&dir.join(".lock"))?;
    match file.lock() {
        // Some network disks have no locks.
        Err(e) if e.kind() != std::io::ErrorKind::Unsupported => Err(e),
        _ => Ok(Lock(file)),
    }
}

/// Locks the file at `path` until what it gives is dropped. `None` when
/// another copy of the app has locked it. Any number can have a `shared` lock,
/// while nobody has another one.
pub fn try_lock(path: &Path, shared: bool) -> std::io::Result<Option<Lock>> {
    let file = lock_file(path)?;
    let locked = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    match locked {
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) if e.kind() != std::io::ErrorKind::Unsupported => Err(e),
        _ => Ok(Some(Lock(file))),
    }
}

fn lock_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

/// Puts `entry` in place of the one that is the `same`, or after the others.
pub fn put<T>(entries: &mut Vec<T>, entry: T, same: impl Fn(&T) -> bool) {
    match entries.iter_mut().find(|e| same(e)) {
        Some(saved) => *saved = entry,
        None => entries.push(entry),
    }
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
    fn changes_made_at_once_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("list.json");
        std::thread::scope(|scope| {
            for i in 0..8 {
                let file = &file;
                scope.spawn(move || {
                    for j in 0..5 {
                        update(file, |list: &mut Vec<u32>| {
                            list.push(i * 10 + j);
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(read::<Vec<u32>>(&file).unwrap().len(), 40);
        let refused = update(&file, |list: &mut Vec<u32>| {
            list.clear();
            Err("no".into())
        });
        assert_eq!(refused.unwrap_err(), "no");
        assert_eq!(read::<Vec<u32>>(&file).unwrap().len(), 40);
        // The list and the lock, and no partial file.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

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
