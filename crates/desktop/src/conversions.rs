// ABOUTME: Conversions: the import packages that turn another system's records into FHIR resources, and what checks them.
// ABOUTME: Some are in the app or in a linked guide. The person's own are in the settings folder, or in folders that were added.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::guides;
use crate::process::{Call, Outcome};
use crate::settings::{self, make_private_dir};
use crate::sources::path_option;
use crate::trial::{end, start};
use crate::views::{file_name, replace_file};

/// The name of each package in the app, and the path and text of its files.
type Package = (&'static str, &'static [(&'static str, &'static str)]);
const INCLUDED: &[Package] = include!(concat!(env!("OUT_DIR"), "/packages.rs"));

/// The package that converts what fhir-pipes-dhis2 reads.
pub const DHIS2: &str = "icr-dhis2";
/// The package that converts what fhir-pipes-digit reads.
pub const DIGIT: &str = "icr-digit";

const MANIFEST: &str = "import.toml";
/// The folders of a package that are read.
const FOLDERS: [&str; 5] = ["libraries", "maps", "models", "tests", "views"];
/// A larger file, such as a test's records, is not shown.
const SHOWN: u64 = 2_000_000;

/// Which package a conversion is, as a source keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Which {
    /// One in the app, by its name.
    Included(String),
    /// One of a linked guide, in the folder it was written to. The folder
    /// is the same for every version of the guide.
    Guide(PathBuf),
    Folder(PathBuf),
}

impl Which {
    /// What it is called: the name of its folder.
    pub fn name(&self) -> String {
        match self {
            Which::Included(name) => name.clone(),
            Which::Guide(folder) | Which::Folder(folder) => file_name(folder),
        }
    }

    /// Its name where there is no badge that says it is from a guide.
    pub fn label(&self) -> String {
        match (self, self.from()) {
            (Which::Guide(_), Some(guide)) => format!("{} ({guide})", self.name()),
            _ => self.name(),
        }
    }

    /// Whether only a copy of it can be changed.
    pub fn is_fixed(&self) -> bool {
        !matches!(self, Which::Folder(_))
    }

    /// Where one that is not the person's own is from.
    pub fn from(&self) -> Option<String> {
        match self {
            Which::Included(_) => Some("Included".into()),
            Which::Guide(folder) => folder.parent().map(file_name),
            Which::Folder(_) => None,
        }
    }

    /// The files of one that is in the app.
    fn included(name: &str) -> Result<&'static [(&'static str, &'static str)], String> {
        let mut packages = INCLUDED.iter();
        let found = packages.find(|(other, _)| *other == name);
        let gone = || format!("This version of the app has no conversion {name}.");
        found.map(|(_, files)| *files).ok_or_else(gone)
    }

    /// The paths of its files, within its folder.
    pub fn files(&self) -> Result<Vec<String>, String> {
        match self {
            Which::Included(name) => {
                let files = Which::included(name)?;
                Ok(files.iter().map(|(path, _)| path.to_string()).collect())
            }
            Which::Guide(folder) | Which::Folder(folder) => {
                let failed = |e| format!("Could not read {}: {e}", folder.display());
                let mut files = Vec::new();
                for entry in std::fs::read_dir(folder).map_err(failed)?.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if entry.path().is_file() && (name == MANIFEST || name == "README.md") {
                        files.push(name);
                    }
                }
                for name in FOLDERS {
                    // `tests/CASE/expected/Type.ndjson` is the deepest.
                    add_files(&folder.join(name), name, 3, &mut files);
                }
                files.sort();
                Ok(files)
            }
        }
    }

    /// Whether a folder has something at `path`, which may not be readable.
    pub fn has(&self, path: &str) -> bool {
        match self {
            Which::Included(_) => false,
            Which::Guide(folder) | Which::Folder(folder) => folder.join(path).exists(),
        }
    }

    pub fn read(&self, path: &str) -> Result<String, String> {
        match self {
            Which::Included(name) => {
                let mut files = Which::included(name)?.iter();
                let found = files.find(|(other, _)| *other == path);
                let gone = || format!("{name} has no {path}.");
                found.map(|(_, text)| text.to_string()).ok_or_else(gone)
            }
            Which::Guide(folder) | Which::Folder(folder) => {
                let file = folder.join(path);
                let failed = |e| format!("Could not read {path}: {e}");
                if std::fs::metadata(&file).map_err(failed)?.len() > SHOWN {
                    return Err(format!("{path} is too large to show here."));
                }
                std::fs::read_to_string(file).map_err(failed)
            }
        }
    }

    /// Writes one file of a folder.
    pub fn write(&self, path: &str, text: &str) -> Result<(), String> {
        let Which::Folder(folder) = self else {
            return Err("Only a copy of this conversion can be changed.".into());
        };
        replace_file(&folder.join(path), text).map_err(|e| format!("Could not save {path}: {e}"))
    }

    /// Copies all its files to the folder `to`.
    pub fn copy_to(&self, to: &Path) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("Could not copy {}: {e}", self.name());
        make_private_dir(to).map_err(failed)?;
        let place = |path: &str| {
            let place = to.join(path);
            make_private_dir(place.parent().unwrap_or(to)).map(|()| place)
        };
        match self {
            Which::Included(name) => {
                for (path, text) in Which::included(name)? {
                    let place = place(path).map_err(failed)?;
                    std::fs::write(place, text).map_err(failed)?;
                }
            }
            Which::Guide(folder) | Which::Folder(folder) => {
                for path in self.files()? {
                    let place = place(&path).map_err(failed)?;
                    std::fs::copy(folder.join(&path), place).map_err(failed)?;
                }
            }
        }
        Ok(())
    }

    /// Its folder, for a command to read. One in the app is written to
    /// `within` first.
    pub fn folder(&self, within: &Path) -> Result<PathBuf, String> {
        match self {
            Which::Included(_) => {
                let folder = within.join("package");
                self.copy_to(&folder)?;
                Ok(folder)
            }
            // Else the command names each part that is missing.
            Which::Guide(folder) | Which::Folder(folder) if !folder.is_dir() => Err(format!(
                "The conversion {} is not there any more: {}",
                self.name(),
                folder.display()
            )),
            Which::Guide(folder) | Which::Folder(folder) => Ok(folder.clone()),
        }
    }

    /// The names of its parameters, which a run can set.
    pub fn parameters(&self) -> BTreeSet<String> {
        let manifest = self.read(MANIFEST).ok();
        let manifest = manifest.and_then(|text| text.parse::<toml::Table>().ok());
        let parameters = manifest
            .as_ref()
            .and_then(|m| m.get("parameters")?.as_table());
        parameters
            .into_iter()
            .flat_map(|p| p.keys().cloned())
            .collect()
    }

    /// The types of resource its maps name, which has all that it writes.
    pub fn writes(&self) -> BTreeSet<String> {
        const CORE: &str = "http://hl7.org/fhir/StructureDefinition/";
        let mut types = BTreeSet::new();
        let files = self.files().unwrap_or_default();
        for path in files.iter().filter(|path| path.starts_with("maps/")) {
            let text = self.read(path).unwrap_or_default();
            for rest in text.split(CORE).skip(1) {
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
                types.insert(rest[..end.unwrap_or(rest.len())].to_string());
            }
        }
        types
    }

    pub fn about(&self) -> About {
        About::read(self)
    }
}

fn add_files(folder: &Path, name: &str, deep: usize, files: &mut Vec<String>) {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    for entry in entries {
        let file = entry.file_name().to_string_lossy().into_owned();
        if file.starts_with('.') {
            continue;
        }
        let path = format!("{name}/{file}");
        match entry.path().is_dir() {
            true if deep > 0 => add_files(&entry.path(), &path, deep - 1, files),
            true => {}
            false => files.push(path),
        }
    }
}

/// What a list says about a conversion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    pub title: String,
    /// The types of record it reads. Each has a file, such as
    /// `DIGITTask.ndjson`.
    pub records: Vec<String>,
    /// Why its manifest cannot be read.
    pub problem: Option<String>,
}

impl About {
    fn read(which: &Which) -> About {
        #[derive(Default, Deserialize)]
        struct Manifest {
            #[serde(default)]
            title: String,
            #[serde(default)]
            step: Vec<Step>,
        }
        #[derive(Deserialize)]
        struct Step {
            from: Option<toml::Value>,
        }
        let files = match which.files() {
            Ok(files) => files,
            Err(why) => {
                return About {
                    problem: Some(why),
                    ..About::default()
                };
            }
        };
        let mut problem = None;
        // One without a manifest runs each record through its one map.
        let manifest = match files.iter().any(|path| path == MANIFEST) {
            false => Manifest::default(),
            true => {
                let read = which.read(MANIFEST).and_then(|text| {
                    toml::from_str(&text).map_err(|e| format!("import.toml: {}", e.message()))
                });
                read.unwrap_or_else(|why| {
                    problem = Some(why);
                    Manifest::default()
                })
            }
        };
        let models: BTreeSet<String> = files
            .iter()
            .filter_map(|path| path.strip_prefix("models/"))
            .filter_map(|file| file.strip_suffix(".json"))
            .map(|file| file.trim_start_matches("StructureDefinition-").to_string())
            .collect();
        let records = if manifest.step.is_empty() {
            models
        } else {
            let mut records: BTreeSet<String> = manifest
                .step
                .iter()
                .filter_map(|step| step.from.as_ref()?.as_str().map(str::to_string))
                .collect();
            // A view can read a record file itself.
            for path in files.iter().filter(|path| path.starts_with("views/")) {
                let text = which.read(path).unwrap_or_default();
                let view: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                let of = view["resource"].as_str().unwrap_or_default();
                let of = of.rsplit('/').next().unwrap_or(of);
                records.extend(models.get(of).cloned());
            }
            records
        };
        About {
            title: manifest.title,
            records: records.into_iter().collect(),
            problem,
        }
    }
}

/// The folder of the person's own conversions that is always there.
pub fn own_folder(settings: &Path) -> PathBuf {
    settings.join("conversions")
}

/// The folders that were added, which stay where they are.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Added {
    folders: Vec<PathBuf>,
}

fn added_file(settings: &Path) -> PathBuf {
    settings.join("conversions.json")
}

/// The conversions of linked guides, in a folder for each guide. They are
/// written from the guide's own folder, and again when that changes.
fn guides_folder(settings: &Path) -> PathBuf {
    settings.join("guide-conversions")
}

/// The file that has the guide's own folder.
const UNPACKED: &str = ".from";

/// The folders in `folder`, by name, without hidden ones.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut folders: Vec<PathBuf> = entries
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && !file_name(path).starts_with('.'))
        .collect();
    folders.sort();
    folders
}

/// Writes the conversions of each linked guide that is new or has changed,
/// and removes those of a guide that is no longer linked. Whether anything
/// changed, and why a guide could not be read.
pub async fn read_guides(program: &Path, settings: &Path) -> (bool, Vec<String>) {
    let (linked, _) = guides::linked(settings);
    let all = guides_folder(settings);
    let (mut changed, mut problems) = (false, Vec::new());
    for folder in folders_in(&all) {
        if !linked.iter().any(|guide| guide.name == file_name(&folder)) {
            changed |= std::fs::remove_dir_all(&folder).is_ok();
        }
    }
    for guide in linked {
        let from = guide.folder(settings);
        let place = all.join(&guide.name);
        if is_from(&place, &from) {
            continue;
        }
        match read_guide(program, &from, &all, &place).await {
            Ok(()) => changed = true,
            Err(why) => problems.push(format!(
                "Could not read the conversions of {}: {why}",
                guide.title
            )),
        }
    }
    (changed, problems)
}

/// Whether what is in `place` was written from the folder `from`.
fn is_from(place: &Path, from: &Path) -> bool {
    let written = std::fs::read_to_string(place.join(UNPACKED));
    written.is_ok_and(|written| Path::new(&written) == from)
}

async fn read_guide(program: &Path, from: &Path, all: &Path, place: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| e.to_string();
    make_private_dir(all).map_err(failed)?;
    let new = tempfile::Builder::new().prefix(".new-").tempdir_in(all);
    let new = std::sync::Arc::new(new.map_err(failed)?);
    let args = vec![
        "import".into(),
        "unpack".into(),
        path_option("--guide", from),
        path_option("--out", new.path()),
    ];
    let ended = end(start(program, Call::new(args, Vec::new()).keeping(&new))?).await;
    if ended.outcome != Outcome::Succeeded {
        return Err(ended.why());
    }
    std::fs::write(new.path().join(UNPACKED), from.display().to_string()).map_err(failed)?;
    if place.exists() {
        std::fs::remove_dir_all(place).map_err(failed)?;
    }
    std::fs::rename(new.path(), place).or_else(|e| match is_from(place, from) {
        // Another page was reading it too.
        true => Ok(()),
        false => Err(failed(e)),
    })
}

/// Those in the app, then those of linked guides, then the person's own by
/// name, then the added folders.
pub fn all(settings: &Path) -> Result<Vec<Which>, String> {
    let added: Added = settings::read(&added_file(settings))?;
    let included = INCLUDED.iter();
    let included = included.map(|(name, _)| Which::Included(name.to_string()));
    let guides = folders_in(&guides_folder(settings));
    let guides = guides.iter().flat_map(|guide| folders_in(guide));
    let own = folders_in(&own_folder(settings));
    let folders = own.into_iter().chain(added.folders);
    Ok(included
        .chain(guides.map(Which::Guide))
        .chain(folders.map(Which::Folder))
        .collect())
}

/// Whether it is a folder that was added, and not one the app keeps.
pub fn is_added(settings: &Path, which: &Which) -> bool {
    matches!(which, Which::Folder(folder) if !folder.starts_with(own_folder(settings)))
}

/// Lists a folder that has a package, where it is.
pub fn add(settings: &Path, folder: &Path) -> Result<Which, String> {
    if !folder.join("maps").is_dir() {
        return Err(format!(
            "{} is not a conversion. It needs a folder maps, with the maps that make the resources.",
            folder.display()
        ));
    }
    let which = Which::Folder(folder.to_path_buf());
    if !is_added(settings, &which) {
        return Ok(which);
    }
    settings::update(&added_file(settings), |added: &mut Added| {
        if !added.folders.iter().any(|other| other == folder) {
            added.folders.push(folder.to_path_buf());
        }
        Ok(())
    })?;
    Ok(which)
}

/// Takes an added folder off the list. The folder stays.
pub fn forget(settings: &Path, which: &Which) -> Result<(), String> {
    let Which::Folder(folder) = which else {
        return Ok(());
    };
    settings::update(&added_file(settings), |added: &mut Added| {
        added.folders.retain(|other| other != folder);
        Ok(())
    })
    .map(|_| ())
}

/// Makes the person's own copy of `which`, called `name`.
pub fn copy(settings: &Path, which: &Which, name: &str) -> Result<Which, String> {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || !name.chars().all(valid) {
        return Err("A name has letters, digits, - and _.".into());
    }
    let own = own_folder(settings);
    let folder = own.join(name);
    if folder.exists() {
        return Err(format!("There is already a conversion {name}."));
    }
    let failed = |e: std::io::Error| format!("Could not make {name}: {e}");
    make_private_dir(&own).map_err(failed)?;
    // Whole or not at all.
    let partial = tempfile::Builder::new()
        .prefix(".copy-")
        .tempdir_in(&own)
        .map_err(failed)?;
    which.copy_to(&partial.path().join(name))?;
    std::fs::rename(partial.path().join(name), &folder).map_err(failed)?;
    Ok(Which::Folder(folder))
}

/// A name for a copy of `which` that no other has.
pub fn copy_name(settings: &Path, which: &Which) -> String {
    let first = format!("{}-copy", which.name().trim_end_matches("-copy"));
    let own = own_folder(settings);
    let more = (2..).map(|n| format!("{first}-{n}"));
    std::iter::once(first.clone())
        .chain(more)
        .find(|name| !own.join(name).exists())
        .unwrap_or(first)
}

/// A line and a column, from 0, when they are known.
type Place = Option<(u32, u32)>;

/// Something wrong, or likely wrong, with a conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Else it is a warning.
    pub error: bool,
    pub message: String,
    /// The file it is in.
    pub file: Option<String>,
    /// Where in the file.
    pub at: Place,
}

/// What a check or a test run found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Nothing is wrong, or every test passed.
    pub good: bool,
    pub problems: Vec<Problem>,
    /// What the command wrote, without what is in `problems`.
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// Read every file and compare them with each other.
    Check,
    /// Run the test cases of the package.
    Test,
}

/// Checks or tests a copy of `which` in which the files in `edits` have
/// another text. Dropping the future stops it.
pub async fn run(
    program: &Path,
    which: &Which,
    edits: &BTreeMap<String, String>,
    ask: Ask,
) -> Result<Found, String> {
    let dir = tempfile::tempdir().map_err(|e| format!("Could not start: {e}"))?;
    let dir = std::sync::Arc::new(dir);
    // The messages have its name.
    let folder = dir.path().join(which.name());
    which.copy_to(&folder)?;
    for (path, text) in edits {
        std::fs::write(folder.join(path), text)
            .map_err(|e| format!("Could not write a temporary file: {e}"))?;
    }
    let what = match ask {
        Ask::Check => "check",
        Ask::Test => "test",
    };
    let args = vec![
        "import".into(),
        what.into(),
        path_option("--package", &folder),
    ];
    let ended = end(start(program, Call::new(args, Vec::new()).keeping(&dir))?).await;
    let mut found = read_found(&folder, ended.err.iter().chain(&lines(&ended.out)));
    found.good = ended.outcome == Outcome::Succeeded;
    if !found.good && found.problems.is_empty() && found.lines.is_empty() {
        return Err(ended.why());
    }
    Ok(found)
}

/// Writes what the tests give now as what they should give, in the folder.
pub async fn accept(program: &Path, folder: &Path) -> Result<(), String> {
    let args: Vec<OsString> = vec![
        "import".into(),
        "test".into(),
        "--update".into(),
        path_option("--package", folder),
    ];
    let ended = end(start(program, args)?).await;
    match ended.outcome {
        Outcome::Succeeded => Ok(()),
        _ => Err(ended.why()),
    }
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// Sorts what `import check` or `import test` wrote about the package in
/// `folder`.
fn read_found<'a>(folder: &Path, said: impl Iterator<Item = &'a String>) -> Found {
    let within = format!("{}/", folder.display());
    let mut found = Found {
        good: false,
        problems: Vec::new(),
        lines: Vec::new(),
    };
    for line in said {
        // It is long, and only where the copy is.
        let line = line.replace(&within, "");
        let kinds = [
            ("error: ", true),
            ("fhir-pipes: ", true),
            ("warning: ", false),
        ];
        let kind = kinds
            .iter()
            .find_map(|(start, error)| Some((line.strip_prefix(start)?, *error)));
        let (rest, error) = match kind {
            Some(kind) => kind,
            // Each mistake after the first in a file has a line of its own.
            None if place(&line).is_some_and(|(_, at, _)| at.is_some()) => (line.as_str(), true),
            None => {
                found.lines.push(line);
                continue;
            }
        };
        let (file, at, message) = match place(rest) {
            Some((file, at, message)) => (Some(file.to_string()), at, message),
            None => (None, None, rest),
        };
        found.problems.push(Problem {
            error,
            message: message.to_string(),
            file,
            at,
        });
    }
    found
}

/// The file at the start of a message, the line and column after it, and the
/// rest.
fn place(text: &str) -> Option<(&str, Place, &str)> {
    let (file, rest) = text.split_once(':')?;
    let folder = file.split_once('/').map(|(folder, _)| folder);
    if file.contains(' ') || !(file == MANIFEST || folder.is_some_and(|f| FOLDERS.contains(&f))) {
        return None;
    }
    let mut parts = rest.splitn(3, ':');
    let number = |part: Option<&str>| part?.parse::<u32>().ok()?.checked_sub(1);
    let at = number(parts.next()).zip(number(parts.next()));
    match (at, parts.next()) {
        (Some(at), Some(message)) => Some((file, Some(at), message.trim_start())),
        _ => Some((file, None, rest.trim_start())),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::process::tests::script;

    fn dhis2() -> Which {
        Which::Included(DHIS2.into())
    }

    #[test]
    fn the_app_has_whole_packages() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/import");
        for (name, _) in INCLUDED {
            let included = Which::Included(name.to_string());
            let folder = Which::Folder(root.join(name));
            assert_eq!(included.files().unwrap(), folder.files().unwrap());
            assert_eq!(included.about(), folder.about());
        }
        let about = dhis2().about();
        assert_eq!(about.title, "DHIS2 to the Integrated Campaign Registry");
        assert_eq!(
            about.records,
            ["DHIS2Indicator", "DHIS2OrgUnit", "DHIS2Value"]
        );
        // Not the rows of its query, which are no file.
        let visits = Which::Included("digit-visits".into()).about();
        assert!(!visits.records.contains(&"DIGITVisit".to_string()));
        assert!(visits.records.contains(&"DIGITTask".to_string()));
        for name in ["Location", "Organization", "Measure", "MeasureReport"] {
            assert!(dhis2().writes().contains(name));
        }
        assert!(!dhis2().writes().contains("Patient"));
    }

    #[test]
    fn a_copy_is_the_persons_own() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(copy_name(dir.path(), &dhis2()), "icr-dhis2-copy");
        assert!(copy(dir.path(), &dhis2(), "../x").is_err());
        let own = copy(dir.path(), &dhis2(), "icr-dhis2-copy").unwrap();
        assert!(copy(dir.path(), &dhis2(), "icr-dhis2-copy").is_err());
        assert_eq!(copy_name(dir.path(), &own), "icr-dhis2-copy-2");
        assert_eq!(own.files(), dhis2().files());
        own.write("import.toml", "title = \"Mine\"").unwrap();
        assert_eq!(own.about().title, "Mine");
        assert_eq!(all(dir.path()).unwrap().last(), Some(&own));
        assert!(!is_added(dir.path(), &own));
        assert!(dhis2().write("import.toml", "").is_err());
    }

    #[test]
    fn a_folder_is_listed_where_it_is() {
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let why = add(dir.path(), other.path()).unwrap_err();
        assert!(why.contains("needs a folder maps"), "{why}");
        std::fs::create_dir(other.path().join("maps")).unwrap();
        let added = add(dir.path(), other.path()).unwrap();
        add(dir.path(), other.path()).unwrap();
        let listed = all(dir.path()).unwrap();
        assert_eq!(listed.iter().filter(|w| **w == added).count(), 1);
        assert!(is_added(dir.path(), &added));
        forget(dir.path(), &added).unwrap();
        assert!(!all(dir.path()).unwrap().contains(&added));
        assert!(other.path().join("maps").is_dir());
    }

    #[gpui_kit::test]
    async fn a_check_reads_the_edits_and_says_where(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"p="${3#--package=}"
echo "error: $p/maps/DHIS2OrgUnitToICR.map:53:7: it has no element \`nme\`" >&2
echo "$p/maps/DHIS2OrgUnitToICR.map:54:8: expected a name" >&2
echo "warning: parameter base in import.toml: nothing reads it" >&2
echo "fhir-pipes: import.toml: step 1: no map is named Nope" >&2
cat "$p/import.toml"
exit 1"#,
        );
        let edits = BTreeMap::from([("import.toml".to_string(), "edited\n".to_string())]);
        let found = run(&program, &dhis2(), &edits, Ask::Check).await.unwrap();
        assert!(!found.good);
        assert_eq!(found.lines, ["edited"]);
        let problem = |error, file: Option<&str>, at, message: &str| Problem {
            error,
            message: message.into(),
            file: file.map(str::to_string),
            at,
        };
        let map = Some("maps/DHIS2OrgUnitToICR.map");
        assert_eq!(
            found.problems,
            [
                problem(true, map, Some((52, 6)), "it has no element `nme`"),
                problem(true, map, Some((53, 7)), "expected a name"),
                problem(
                    false,
                    None,
                    None,
                    "parameter base in import.toml: nothing reads it"
                ),
                problem(
                    true,
                    Some("import.toml"),
                    None,
                    "step 1: no map is named Nope"
                ),
            ]
        );
    }

    #[gpui_kit::test]
    async fn a_linked_guides_conversions_are_listed(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        let link = |version: &str| {
            let from = guides::tests::guide(dir.path(), version, &[]);
            let guide = guides::Guide::fetch(&settings, &from).unwrap();
            guide.save(&settings).unwrap();
            guide
        };
        let program = script(
            dir.path(),
            r#"to="${4#--out=}/visits"; mkdir -p "$to/maps"
grep -o '"version":"[^"]*"' "${3#--guide=}/package.json" > "$to/README.md""#,
        );
        let listed = || {
            let all = all(&settings).unwrap();
            let guides = all.into_iter().filter(|w| matches!(w, Which::Guide(_)));
            guides.collect::<Vec<_>>()
        };
        link("1.0.0");
        assert_eq!(read_guides(&program, &settings).await, (true, vec![]));
        assert_eq!(read_guides(&program, &settings).await, (false, vec![]));
        let first = listed();
        assert_eq!(first[0].name(), "visits");
        assert_eq!(first[0].label(), "visits (org.example.guide)");
        assert!(first[0].is_fixed() && !is_added(&settings, &first[0]));
        assert!(first[0].read("README.md").unwrap().contains("1.0.0"));

        // A source that uses it uses the newer one.
        link("2.0.0");
        assert_eq!(read_guides(&program, &settings).await, (true, vec![]));
        assert_eq!(listed(), first);
        assert!(first[0].read("README.md").unwrap().contains("2.0.0"));

        // One that cannot be read leaves the earlier one.
        link("3.0.0");
        let broken = script(dir.path(), "echo 'fhir-pipes: broken' >&2; exit 2");
        let (changed, problems) = read_guides(&broken, &settings).await;
        assert!(!changed && problems[0].contains("broken"), "{problems:?}");
        assert_eq!(listed(), first);

        guides::unlink(&settings, "org.example.guide").unwrap();
        assert_eq!(read_guides(&broken, &settings).await, (true, vec![]));
        assert!(listed().is_empty());
    }
}
