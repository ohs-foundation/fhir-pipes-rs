// ABOUTME: Loads the OMOP vocabulary tables that a person has, from a zip or a folder, into the settings folder.
// ABOUTME: Only the three tables a conversion reads are kept, compressed, with a list of what is in them.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::settings::{self, Lock};

/// The files that are kept, with the columns that a conversion reads.
const FILES: [(&str, &[&str]); 3] = [
    // The smallest is first, so that a wrong download is found out soon.
    (
        "VOCABULARY.csv",
        &["vocabulary_id", "vocabulary_name", "vocabulary_version"],
    ),
    (
        "CONCEPT.csv",
        &[
            "concept_id",
            "concept_name",
            "domain_id",
            "vocabulary_id",
            "standard_concept",
            "concept_code",
            "invalid_reason",
        ],
    ),
    (
        "CONCEPT_RELATIONSHIP.csv",
        &[
            "concept_id_1",
            "concept_id_2",
            "relationship_id",
            "invalid_reason",
        ],
    ),
];

/// What the name of a kept file ends with after `.csv`.
const KEPT_AS: &str = ".zst";
const LIST: &str = "loaded.json";

/// What a download has besides, when it was asked for with CPT4. The names of
/// its codes come from the UMLS and are added by a program in the download.
const CPT4_EXTRAS: [&str; 2] = ["CONCEPT_CPT4.csv", "cpt4.jar"];

/// Vocabularies that FHIR data commonly has codes of, and what they are for.
pub const COMMON: [(&str, &str); 9] = [
    ("SNOMED", "Conditions and procedures; others map to it"),
    ("LOINC", "Tests and measurements"),
    ("RxNorm", "Medicines"),
    (
        "RxNorm Extension",
        "Medicines sold outside the United States",
    ),
    ("CVX", "Vaccines"),
    ("ICD10", "ICD-10 codes, as the WHO publishes them"),
    ("ICD10CM", "ICD-10-CM codes, used in the United States"),
    ("ATC", "Classes of medicines"),
    ("UCUM", "Units"),
];

/// A vocabulary that has concepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vocabulary {
    pub id: String,
    pub version: String,
    pub concepts: u64,
    /// OMOP's own, such as the types of visits. Data has no codes of it.
    #[serde(default)]
    pub internal: bool,
}

/// What was loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Loaded {
    /// Such as `v5.0 29-AUG-26`; empty when the files do not say.
    pub release: String,
    /// The name of the zip or folder it was loaded from.
    pub from: String,
    pub at: Timestamp,
    /// With the most concepts first.
    pub vocabularies: Vec<Vocabulary>,
    /// The download has CPT4, but not yet the names of its codes.
    #[serde(default)]
    pub cpt4_unfinished: bool,
}

impl Loaded {
    /// What `settings` has, if a vocabulary was loaded.
    pub fn read(settings: &Path) -> Option<Loaded> {
        let bytes = std::fs::read(folder(settings).join(LIST)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn concepts(&self) -> u64 {
        self.vocabularies.iter().map(|v| v.concepts).sum()
    }

    pub fn get(&self, id: &str) -> Option<&Vocabulary> {
        self.vocabularies.iter().find(|v| v.id == id)
    }

    /// The vocabularies that data can have codes of, besides `COMMON`.
    pub fn others(&self) -> impl Iterator<Item = &Vocabulary> {
        let common = |id: &str| COMMON.iter().any(|(known, _)| *known == id);
        self.vocabularies
            .iter()
            .filter(move |v| !v.internal && !common(&v.id))
    }

    /// The ids in `COMMON` that it does not have.
    pub fn missing(&self) -> Vec<&'static str> {
        let ids = COMMON.iter().map(|(id, _)| *id);
        ids.filter(|id| self.get(id).is_none()).collect()
    }
}

/// Where a loaded vocabulary is kept.
pub fn folder(settings: &Path) -> PathBuf {
    settings.join("omop-vocabulary")
}

fn partial(settings: &Path) -> PathBuf {
    settings.join("omop-vocabulary.partial")
}

/// The earlier vocabulary, for the moment in which another takes its place.
fn earlier(settings: &Path) -> PathBuf {
    settings.join("omop-vocabulary.old")
}

fn lock_file(settings: &Path) -> PathBuf {
    settings.join("omop-vocabulary.lock")
}

/// Held while a vocabulary is loaded or removed, so that another copy of the
/// app does not touch the same folders. `None` when another one has it.
fn lock(settings: &Path) -> std::io::Result<Option<Lock>> {
    settings::try_lock(&lock_file(settings), false)
}

/// As `lock`, for a person who asked for something that needs it.
fn lock_or_say(settings: &Path) -> Result<Lock, String> {
    lock(settings)
        .map_err(|e| could_not_save(&e))?
        .ok_or_else(|| "Another copy of the app is loading a vocabulary, or converting.".into())
}

/// Held by a conversion, so that no copy of the app removes or replaces the
/// vocabulary that it reads.
pub fn read_lock(settings: &Path) -> Result<Lock, String> {
    settings::try_lock(&lock_file(settings), true)
        .map_err(|e| format!("Could not read the vocabulary: {e}"))?
        .ok_or_else(|| "Another copy of the app is loading a vocabulary.".into())
}

/// Deletes what a load left when the app was closed during it, and puts the
/// earlier vocabulary back if nothing had taken its place. Does nothing while
/// another copy of the app loads one.
pub fn clean_up(settings: &Path) {
    if let Ok(Some(_lock)) = lock(settings) {
        tidy(settings);
    }
}

fn tidy(settings: &Path) {
    let _ = std::fs::remove_dir_all(partial(settings));
    let (old, kept) = (earlier(settings), folder(settings));
    if !kept.exists() {
        let _ = std::fs::rename(&old, &kept);
    } else {
        let _ = std::fs::remove_dir_all(&old);
    }
}

pub fn remove(settings: &Path) -> Result<(), String> {
    let _lock = lock_or_say(settings)?;
    std::fs::remove_dir_all(folder(settings))
        .map_err(|e| format!("Could not remove the vocabulary: {e}"))
}

/// Why nothing was loaded.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Stopped,
    Because(String),
}

impl From<String> for Failure {
    fn from(why: String) -> Failure {
        Failure::Because(why)
    }
}

/// Loads the vocabulary in `from`, a zip or a folder, in place of the one
/// `settings` has. `go_on` is told what share is done, of 1, and says whether
/// to go on. If anything goes wrong the earlier vocabulary stays.
pub fn load(from: &Path, settings: &Path, go_on: &dyn Fn(f32) -> bool) -> Result<Loaded, Failure> {
    let mut source = Source::open(from)?;
    let found = FILES
        .iter()
        .map(|(name, _)| source.find(name).ok_or(*name))
        .collect::<Vec<_>>();
    let missing: Vec<&str> = found
        .iter()
        .filter_map(|f| f.as_ref().err().copied())
        .collect();
    if !missing.is_empty() {
        return Err(Failure::Because(format!(
            "{} has no {}. A vocabulary in the OMOP format has {}.",
            name_of(from),
            missing.join(" and no "),
            FILES.map(|(name, _)| name).join(", ")
        )));
    }
    let found: Vec<Found> = found.into_iter().flatten().collect();

    settings::make_private_dir(settings).map_err(|e| could_not_save(&e))?;
    let _lock = lock_or_say(settings)?;
    let (needed, free) = (found.iter().map(|f| f.needs).sum(), free_space(settings));
    if free.is_some_and(|free| free < needed) {
        return Err(Failure::Because(format!(
            "Loading it needs {} of free space on this disk, which has {}.",
            size(needed),
            size(free.unwrap_or_default())
        )));
    }
    tidy(settings);
    let dir = partial(settings);
    settings::make_private_dir(&dir).map_err(|e| could_not_save(&e))?;
    let loaded = copy(&mut source, &found, &dir, go_on).and_then(|mut loaded| {
        loaded.from = name_of(from);
        settings::write(&dir.join(LIST), &loaded)?;
        put_in_place(settings)?;
        Ok(loaded)
    });
    if loaded.is_err() {
        tidy(settings);
    }
    loaded
}

/// Writes the files of `found` to `dir` and counts what is in them.
fn copy(
    source: &mut Source,
    found: &[Found],
    dir: &Path,
    go_on: &dyn Fn(f32) -> bool,
) -> Result<Loaded, Failure> {
    let total: u64 = found.iter().map(|f| f.reads).sum::<u64>().max(1);
    let mut before = 0;
    let mut names = Names::default();
    let mut concepts = Concepts::default();
    for ((name, columns), file) in FILES.iter().zip(found) {
        let progress = |read: u64| go_on(((before + read) as f64 / total as f64) as f32);
        let out = dir.join(format!("{name}{KEPT_AS}"));
        source.with(file, |reader, read| {
            let lines = Lines {
                name,
                reader: BufReader::with_capacity(1 << 20, reader),
                read,
                progress: &progress,
            };
            match *name {
                "VOCABULARY.csv" => lines.copy(&out, columns, |row| names.add(row)),
                "CONCEPT.csv" => lines.copy(&out, columns, |row| concepts.add(row)),
                _ => lines.copy(&out, columns, |_| ()),
            }
        })?;
        before += file.reads;
    }
    if concepts.counts.is_empty() {
        return Err(Failure::Because("CONCEPT.csv has no concepts.".into()));
    }
    let mut vocabularies: Vec<Vocabulary> = concepts
        .counts
        .into_iter()
        .map(|(id, concepts)| {
            let id = String::from_utf8_lossy(&id).into_owned();
            let version = names.versions.get(&id).cloned().unwrap_or_default();
            Vocabulary {
                internal: names.internal.contains(&id),
                id,
                version,
                concepts,
            }
        })
        .collect();
    vocabularies.sort_by(|a, b| b.concepts.cmp(&a.concepts).then(a.id.cmp(&b.id)));
    let cpt4 = vocabularies.iter().any(|v| v.id == "CPT4");
    Ok(Loaded {
        // The vocabulary named None stands for the whole release.
        release: names.versions.remove("None").unwrap_or_default(),
        from: String::new(),
        at: Timestamp::now(),
        vocabularies,
        cpt4_unfinished: concepts.unnamed_cpt4 || (!cpt4 && source.has_cpt4_extras()),
    })
}

/// Swaps the files just written for the ones of the earlier vocabulary.
fn put_in_place(settings: &Path) -> Result<(), String> {
    let (new, kept) = (partial(settings), folder(settings));
    let old = earlier(settings);
    let _ = std::fs::remove_dir_all(&old);
    let had = kept.exists();
    if had {
        std::fs::rename(&kept, &old).map_err(|e| could_not_save(&e))?;
    }
    if let Err(e) = std::fs::rename(&new, &kept) {
        if had {
            let _ = std::fs::rename(&old, &kept);
        }
        return Err(could_not_save(&e));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

fn could_not_save(e: &std::io::Error) -> String {
    format!("Could not save the vocabulary: {e}")
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// What VOCABULARY.csv says of each vocabulary, by its id.
#[derive(Default)]
struct Names {
    versions: HashMap<String, String>,
    internal: HashSet<String>,
}

impl Names {
    fn add(&mut self, row: &Row) {
        let text = |column| String::from_utf8_lossy(row.get(column)).trim().to_string();
        if text("vocabulary_reference") == "OMOP generated" {
            self.internal.insert(text("vocabulary_id"));
        }
        self.versions
            .insert(text("vocabulary_id"), text("vocabulary_version"));
    }
}

/// How many concepts CONCEPT.csv has of each vocabulary.
#[derive(Default)]
struct Concepts {
    counts: HashMap<Vec<u8>, u64>,
    unnamed_cpt4: bool,
}

impl Concepts {
    fn add(&mut self, row: &Row) {
        let id = row.get("vocabulary_id");
        match self.counts.get_mut(id) {
            Some(count) => *count += 1,
            None => {
                self.counts.insert(id.to_vec(), 1);
            }
        }
        if id == b"CPT4" && row.get("concept_name").is_empty() {
            self.unnamed_cpt4 = true;
        }
    }
}

/// A line of a file, with where its columns are.
struct Row<'a> {
    columns: &'a [String],
    line: &'a [u8],
}

impl Row<'_> {
    fn get(&self, column: &str) -> &[u8] {
        let at = self.columns.iter().position(|c| c == column);
        at.and_then(|at| self.line.split(|b| *b == b'\t').nth(at))
            .unwrap_or_default()
    }
}

/// A table that is being read.
struct Lines<'a, R> {
    name: &'a str,
    reader: BufReader<R>,
    /// How many bytes of the source were read for it.
    read: &'a dyn Fn() -> u64,
    progress: &'a dyn Fn(u64) -> bool,
}

impl<R: Read> Lines<'_, R> {
    /// Copies the table to `out`, compressed, and gives each row to `see`.
    fn copy(
        mut self,
        out: &Path,
        needed: &[&str],
        mut see: impl FnMut(&Row),
    ) -> Result<(), Failure> {
        let unreadable = |e: std::io::Error| format!("Could not read {}: {e}", self.name);
        let save = |e: std::io::Error| could_not_save(&e);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(out)
            .map_err(save)?;
        let mut writer = zstd::Encoder::new(file, 3).map_err(save)?;
        let mut line = Vec::new();
        let mut columns: Vec<String> = Vec::new();
        let mut rows = 0_u64;
        loop {
            line.clear();
            if self
                .reader
                .read_until(b'\n', &mut line)
                .map_err(unreadable)?
                == 0
            {
                break;
            }
            writer.write_all(&line).map_err(save)?;
            let text = line.trim_ascii_end_of_line();
            if columns.is_empty() {
                columns = String::from_utf8_lossy(text)
                    .trim_start_matches('\u{feff}')
                    .split('\t')
                    .map(|c| c.trim().to_ascii_lowercase())
                    .collect();
                let missing = needed.iter().find(|n| !columns.iter().any(|c| c == *n));
                if let Some(missing) = missing {
                    return Err(Failure::Because(format!(
                        "{} has no column {missing}. It must be separated by tabs, as Athena \
                         writes it; a spreadsheet program may have changed it.",
                        self.name
                    )));
                }
                continue;
            }
            see(&Row {
                columns: &columns,
                line: text,
            });
            rows += 1;
            if rows.is_multiple_of(50_000) && !(self.progress)((self.read)()) {
                return Err(Failure::Stopped);
            }
        }
        if columns.is_empty() {
            return Err(Failure::Because(format!("{} is empty.", self.name)));
        }
        let file = writer.finish().map_err(save)?;
        file.sync_all().map_err(save)?;
        Ok(())
    }
}

trait TrimEnd {
    fn trim_ascii_end_of_line(&self) -> &Self;
}

impl TrimEnd for [u8] {
    /// Without its line break; the empty columns at its end stay.
    fn trim_ascii_end_of_line(&self) -> &[u8] {
        let line = self.strip_suffix(b"\n").unwrap_or(self);
        line.strip_suffix(b"\r").unwrap_or(line)
    }
}

/// How a file is compressed, by the end of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Packed {
    Not,
    Zstd,
    Gzip,
}

/// A file of the source.
#[derive(Debug)]
struct Found {
    at: At,
    packed: Packed,
    /// The size of what is read of it.
    reads: u64,
    /// About how much space it takes once it is kept.
    needs: u64,
}

#[derive(Debug)]
enum At {
    File(PathBuf),
    /// Its number in the zip.
    Entry(usize),
}

/// Where the files are.
enum Source {
    /// The files of a folder.
    Folder(Vec<PathBuf>),
    /// A zip, with the names in it.
    Zip(Box<ZipArchive<File>>, Vec<String>),
}

impl Source {
    fn open(from: &Path) -> Result<Source, String> {
        let unreadable = |e: std::io::Error| format!("Could not read {}: {e}", name_of(from));
        if from.is_dir() {
            let list = |dir: &Path| -> std::io::Result<Vec<PathBuf>> {
                Ok(std::fs::read_dir(dir)?
                    .flatten()
                    .map(|e| e.path())
                    .collect())
            };
            let files = list(from).map_err(unreadable)?;
            let has = |files: &[PathBuf]| {
                files
                    .iter()
                    .any(|f| packed_as(&name_of(f), "CONCEPT.csv").is_some())
            };
            // An unpacked zip can be a folder in a folder.
            let inner = files.iter().filter(|f| !has(&files) && f.is_dir());
            let inner = inner
                .filter_map(|dir| list(dir).ok())
                .find(|files| has(files));
            return Ok(Source::Folder(inner.unwrap_or(files)));
        }
        let file = File::open(from).map_err(unreadable)?;
        let zip = ZipArchive::new(file).map_err(|_| {
            format!(
                "{} is not a zip file, or only a part of one. If its download was cut off, \
                 download it again.",
                name_of(from)
            )
        })?;
        let names = zip.file_names().flatten().map(Into::into).collect();
        Ok(Source::Zip(Box::new(zip), names))
    }

    /// The file named `name`, compressed or not.
    fn find(&mut self, name: &str) -> Option<Found> {
        match self {
            Source::Folder(files) => files.iter().find_map(|path| {
                let packed = packed_as(&name_of(path), name)?;
                let size = std::fs::metadata(path).ok().filter(|m| m.is_file())?.len();
                Some(Found {
                    at: At::File(path.clone()),
                    packed,
                    reads: size,
                    needs: match packed {
                        Packed::Not => size / 2,
                        Packed::Zstd | Packed::Gzip => size + size / 5,
                    },
                })
            }),
            Source::Zip(zip, _) => (0..zip.len()).find_map(|i| {
                let entry = zip.by_index_raw(i).ok()?;
                let path = entry.name().ok()?;
                let (dir, base) = path.rsplit_once('/').unwrap_or(("", &path));
                // A Mac adds files with the same names there.
                if dir.starts_with("__MACOSX") {
                    return None;
                }
                Some(Found {
                    at: At::Entry(i),
                    packed: packed_as(base, name)?,
                    reads: entry.size(),
                    needs: entry.compressed_size() + entry.compressed_size() / 5,
                })
            }),
        }
    }

    fn has_cpt4_extras(&self) -> bool {
        let is_extra = |name: &str| {
            let base = name.rsplit('/').next().unwrap_or(name);
            CPT4_EXTRAS.iter().any(|e| base.eq_ignore_ascii_case(e))
        };
        match self {
            Source::Folder(files) => files.iter().any(|f| is_extra(&name_of(f))),
            Source::Zip(_, names) => names.iter().any(|name| is_extra(name)),
        }
    }

    /// Gives `then` the contents of `file`, and how much of it was read so
    /// far.
    fn with<T>(
        &mut self,
        file: &Found,
        then: impl FnOnce(Box<dyn Read + '_>, &dyn Fn() -> u64) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let unreadable = |e: &dyn std::fmt::Display| format!("Could not read the vocabulary: {e}");
        let raw: Box<dyn Read + '_> = match (&file.at, self) {
            (At::Entry(i), Source::Zip(zip, _)) => {
                Box::new(zip.by_index(*i).map_err(|e| unreadable(&e))?)
            }
            (At::File(path), _) => Box::new(File::open(path).map_err(|e| unreadable(&e))?),
            (At::Entry(_), Source::Folder(_)) => unreachable!("entries are found in a zip"),
        };
        let read = Cell::new(0);
        let counted = Counted { raw, read: &read };
        let reader: Box<dyn Read + '_> = match file.packed {
            Packed::Not => Box::new(counted),
            Packed::Zstd => Box::new(zstd::Decoder::new(counted).map_err(|e| unreadable(&e))?),
            Packed::Gzip => Box::new(flate2::read::MultiGzDecoder::new(counted)),
        };
        then(reader, &|| read.get())
    }
}

/// How the file `file` is compressed if it is the table `name`.
fn packed_as(file: &str, name: &str) -> Option<Packed> {
    let (start, end) = file.split_at_checked(name.len())?;
    if !start.eq_ignore_ascii_case(name) {
        return None;
    }
    match end {
        "" => Some(Packed::Not),
        ".zst" => Some(Packed::Zstd),
        ".gz" => Some(Packed::Gzip),
        _ => None,
    }
}

/// Counts the bytes that are read of `raw`.
struct Counted<'a, R> {
    raw: R,
    read: &'a Cell<u64>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.raw.read(buffer)?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}

/// How much more this person can write on the disk of `dir`.
fn free_space(dir: &Path) -> Option<u64> {
    let dir = CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `dir` ends with a nul, and `disk` has room for what is written.
    if unsafe { libc::statvfs(dir.as_ptr(), disk.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs succeeded, so it filled in `disk`.
    let disk = unsafe { disk.assume_init() };
    Some(u64::from(disk.f_bavail) * disk.f_frsize)
}

/// Such as `420 MB`, as the Finder counts.
fn size(bytes: u64) -> String {
    let mb = bytes.div_ceil(1_000_000);
    if mb < 1000 {
        format!("{mb} MB")
    } else {
        format!("{:.1} GB", mb as f64 / 1000.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn sample(name: &str) -> String {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = dir.join("../../examples/omop/tests/sample/vocabulary");
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    fn files() -> Vec<(&'static str, String)> {
        FILES.map(|(name, _)| (name, sample(name))).into()
    }

    /// A zip with `files` in a folder, as well as what a Mac adds.
    fn zipped(at: &Path, files: &[(&str, String)]) -> PathBuf {
        let path = at.join("vocabulary_download_v5.zip");
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in files {
            for name in [format!("__MACOSX/{name}"), format!("download/{name}")] {
                zip.start_file(&name, SimpleFileOptions::default()).unwrap();
                let junk = name.starts_with("__");
                zip.write_all(if junk { b"junk" } else { text.as_bytes() })
                    .unwrap();
            }
        }
        zip.finish().unwrap();
        path
    }

    fn why(from: &Path, settings: &Path) -> String {
        match load(from, settings, &|_| true) {
            Err(Failure::Because(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_earlier_vocabulary_is_put_back_after_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let (old, kept) = (earlier(dir.path()), folder(dir.path()));
        std::fs::create_dir(&old).unwrap();
        clean_up(dir.path());
        assert!(kept.exists() && !old.exists());
        std::fs::create_dir(&old).unwrap();
        clean_up(dir.path());
        assert!(kept.exists() && !old.exists());
    }

    #[test]
    fn another_copy_of_the_app_leaves_a_load_alone() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        // Nothing to clean up, and no folder is made.
        clean_up(&settings);
        assert!(!settings.exists());
        let mut long = files();
        let row = long[1].1.lines().nth(1).unwrap().to_string() + "\n";
        long[1].1.push_str(&row.repeat(60_000));
        let loaded = load(&zipped(dir.path(), &long), &settings, &|_| {
            // As when another copy starts, and a person tries to load there.
            clean_up(&settings);
            assert!(partial(&settings).exists());
            assert!(why(dir.path(), &settings).contains("has no VOCABULARY.csv"));
            let zip = dir.path().join("vocabulary_download_v5.zip");
            assert!(why(&zip, &settings).contains("Another copy"));
            assert!(remove(&settings).unwrap_err().contains("Another copy"));
            assert!(read_lock(&settings).is_err());
            true
        });
        assert!(loaded.is_ok(), "{loaded:?}");

        let conversions = [read_lock(&settings).unwrap(), read_lock(&settings).unwrap()];
        assert!(remove(&settings).unwrap_err().contains("converting"));
        drop(conversions);
        remove(&settings).unwrap();
    }

    #[test]
    fn a_zip_and_a_folder_are_loaded_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        assert_eq!(Loaded::read(&settings), None);
        let zip = zipped(dir.path(), &files());
        let shares = Cell::new(0);
        let loaded = load(&zip, &settings, &|share| {
            shares.set(shares.get() + 1);
            (0. ..=1.).contains(&share)
        })
        .unwrap();
        assert_eq!(loaded.release, "example 1");
        assert_eq!(loaded.from, "vocabulary_download_v5.zip");
        let lines = sample("CONCEPT.csv").lines().count() as u64;
        assert_eq!(loaded.concepts(), lines - 1);
        assert!(loaded.get("SNOMED").is_some_and(|v| v.concepts > 1));
        assert!(!loaded.missing().contains(&"SNOMED") && !loaded.cpt4_unfinished);
        let fewer = Loaded {
            vocabularies: Vec::new(),
            ..loaded.clone()
        };
        assert_eq!(fewer.missing().len(), COMMON.len());
        assert_eq!(Loaded::read(&settings).as_ref(), Some(&loaded));
        for (name, text) in files() {
            let kept = File::open(folder(&settings).join(format!("{name}.zst"))).unwrap();
            assert_eq!(zstd::decode_all(kept).unwrap(), text.as_bytes());
        }

        // What it keeps is itself a folder that can be loaded.
        let again = dir.path().join("other");
        let copied = load(&folder(&settings), &again, &|_| true).unwrap();
        assert_eq!(copied.vocabularies, loaded.vocabularies);
        remove(&settings).unwrap();
        assert_eq!(Loaded::read(&settings), None);
    }

    #[test]
    fn a_load_that_fails_leaves_the_earlier_vocabulary() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        let first = load(&zipped(dir.path(), &files()), &settings, &|_| true).unwrap();

        let mut wrong = files();
        wrong[2].1 = wrong[2].1.replace('\t', ",");
        let because = why(&zipped(dir.path(), &wrong), &settings);
        assert!(
            because.contains("CONCEPT_RELATIONSHIP.csv has no column"),
            "{because}"
        );
        let because = why(&zipped(dir.path(), &files()[..2]), &settings);
        assert!(
            because.contains("has no CONCEPT_RELATIONSHIP.csv."),
            "{because}"
        );
        let cut = dir.path().join("cut.zip");
        let whole = std::fs::read(zipped(dir.path(), &files())).unwrap();
        std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
        assert!(why(&cut, &settings).contains("download it again"));

        // Enough rows for it to ask whether to go on.
        let mut long = files();
        let row = long[1].1.lines().nth(1).unwrap().to_string() + "\n";
        long[1].1.push_str(&row.repeat(60_000));
        let stopped = load(&zipped(dir.path(), &long), &settings, &|_| false);
        assert_eq!(stopped, Err(Failure::Stopped));

        assert_eq!(Loaded::read(&settings), Some(first));
        let left = std::fs::read_dir(&settings).unwrap().count();
        assert_eq!(left, 2, "only the vocabulary and the lock are there");
    }

    #[test]
    fn cpt4_without_its_names_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let load = |files: &[(&str, String)]| {
            load(&zipped(dir.path(), files), dir.path(), &|_| true).unwrap()
        };
        let mut files = files();
        files.push(("cpt4.jar", String::new()));
        assert!(load(&files).cpt4_unfinished);
        let row = |name: &str| {
            format!("1\t{name}\tProcedure\tCPT4\tCPT4\tS\t99213\t19700101\t20991231\t\n")
        };
        let before = files[1].1.clone();
        files[1].1 = before.clone() + &row("");
        assert!(load(&files).cpt4_unfinished);
        files[1].1 = before + &row("Office visit");
        assert!(!load(&files).cpt4_unfinished);
    }

    #[test]
    fn sizes_are_written_for_people() {
        assert_eq!(
            [1, 420_000_000, 1_250_000_000].map(size),
            ["1 MB", "420 MB", "1.2 GB"]
        );
        assert!(free_space(Path::new("/")).is_some_and(|free| free > 0));
    }
}
