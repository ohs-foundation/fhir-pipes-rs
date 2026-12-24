// ABOUTME: The ViewDefinitions that tables are made from: the ones in the app and the person's own.
// ABOUTME: Their own are JSON files in the settings folder's `views` folder and the folders they add.

use std::path::{Path, PathBuf};

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::guides;
use crate::queries;
use crate::settings;

const STARTERS: [&str; 13] = [
    include_str!("../views/Patients.json"),
    include_str!("../views/Encounters.json"),
    include_str!("../views/Conditions.json"),
    include_str!("../views/Observations.json"),
    include_str!("../views/MedicationRequests.json"),
    include_str!("../views/Procedures.json"),
    include_str!("../views/Immunizations.json"),
    include_str!("../views/Allergies.json"),
    include_str!("../views/DiagnosticReports.json"),
    include_str!("../views/Organizations.json"),
    include_str!("../views/Practitioners.json"),
    include_str!("../views/LocationList.json"),
    include_str!("../views/IndicatorValues.json"),
];

/// A ViewDefinition, which makes one table from resources of one type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Also the name of the file it writes.
    pub name: String,
    pub title: String,
    pub resource: String,
    /// How many columns its table has.
    pub columns: usize,
    pub json: String,
    /// It is a file of the person's own.
    pub own: bool,
    /// The name and version of the guide it is from, if it is from one.
    pub guide: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    resource_type: String,
    name: String,
    title: Option<String>,
    resource: String,
    #[serde(default)]
    select: Vec<Select>,
}

/// A part of a view that gives it columns.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Select {
    #[serde(default)]
    column: Vec<IgnoredAny>,
    #[serde(default)]
    select: Vec<Select>,
    #[serde(default)]
    union_all: Vec<Select>,
}

impl Select {
    /// The branches of a `unionAll` all have the same columns.
    fn columns(&self) -> usize {
        let nested: usize = self.select.iter().map(Select::columns).sum();
        self.column.len() + nested + self.union_all.first().map_or(0, Select::columns)
    }
}

impl View {
    pub fn parse(json: String, own: bool) -> Result<View, String> {
        let d: Definition = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        if !is_view_type(&d.resource_type) {
            return Err(format!("it is a {}, not a ViewDefinition", d.resource_type));
        }
        // SQL on FHIR's rule for names; it also keeps one safe as a file name.
        if !d.name.starts_with(|c: char| c.is_ascii_alphabetic())
            || !d
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!(
                "the name {:?} may have only letters, digits and _, and starts with a letter",
                d.name
            ));
        }
        Ok(View {
            title: d.title.unwrap_or_else(|| d.name.clone()),
            name: d.name,
            resource: d.resource,
            columns: d.select.iter().map(Select::columns).sum(),
            json,
            own,
            guide: None,
        })
    }
}

/// Whether a `resourceType` is a ViewDefinition's: the name, or the address of
/// its definition, which is what the tools that build guides write.
pub fn is_view_type(kind: &str) -> bool {
    kind == "ViewDefinition" || kind.ends_with("/StructureDefinition/ViewDefinition")
}

/// The app's own views.
pub fn starters() -> Vec<View> {
    let view = |json: &&str| View::parse(json.to_string(), false);
    let views: Result<_, _> = STARTERS.iter().map(view).collect();
    views.expect("the app's views are valid")
}

/// The folder of the person's views that is always there. It is made when
/// something is put in it.
pub fn own_folder(settings: &Path) -> PathBuf {
    settings.join("views")
}

/// A file with a ViewDefinition, or with what was meant to be one.
#[derive(Debug, Clone)]
pub struct ViewFile {
    pub path: PathBuf,
    pub json: String,
    /// The view, or why it cannot be used.
    pub view: Result<View, String>,
}

impl ViewFile {
    /// The view's name, or else the file's.
    pub fn name(&self) -> String {
        match &self.view {
            Ok(view) => view.name.clone(),
            Err(_) => file_name(&self.path),
        }
    }
}

/// The last part of a path.
pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The view files in `dir`, by name, with those that are not JSON, which can
/// be views that broke. Its other JSON files are left out. A folder that is
/// not there has none.
pub fn files_in(dir: &Path) -> Result<Vec<ViewFile>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not read {}: {e}", dir.display())),
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json") && path.is_file())
        .collect();
    paths.sort();
    let file = |path: PathBuf| {
        let (json, view) = match std::fs::read_to_string(&path) {
            Ok(json) if !json.contains("ViewDefinition") && is_json(&json) => return None,
            Ok(json) => (json.clone(), View::parse(json, true)),
            Err(e) => (String::new(), Err(e.to_string())),
        };
        Some(ViewFile { path, json, view })
    };
    Ok(paths.into_iter().filter_map(file).collect())
}

fn is_json(text: &str) -> bool {
    serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok()
}

/// The text of the file, before it is replaced; `None` when there is none.
pub fn text_on_disk(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes the file whole or not at all, and keeps who may read it.
pub fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    // A link stays one, to the changed file.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut partial = tempfile::Builder::new()
        .prefix(".fhir-pipes-")
        // What a new file has, less what the person's umask takes away.
        .permissions(std::fs::Permissions::from_mode(0o666))
        .tempfile_in(folder)?;
    partial.write_all(text.as_bytes())?;
    if let Ok(earlier) = std::fs::metadata(&path) {
        partial.as_file().set_permissions(earlier.permissions())?;
    }
    partial.as_file().sync_all()?;
    partial.persist(&path)?;
    Ok(())
}

/// What the views page remembers between runs of the app, and its file.
#[derive(Debug, Clone)]
pub struct Workbench {
    path: PathBuf,
    pub saved: Saved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// The folders of views that were added.
    pub folders: Vec<PathBuf>,
    /// The export that views are tried on.
    pub data: Option<PathBuf>,
    /// How many of its resources they are tried on.
    pub sample: usize,
    /// Where the tables of queries are from.
    pub query: Option<queries::From>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            folders: Vec::new(),
            data: None,
            sample: 500,
            query: None,
        }
    }
}

impl Workbench {
    /// Reads `workbench.json` in `settings`.
    pub fn read(settings: &Path) -> Result<Workbench, String> {
        let path = settings.join("workbench.json");
        let saved = settings::read(&path)?;
        Ok(Workbench { path, saved })
    }

    /// Changes what is remembered. When the file cannot be written, nothing
    /// changes.
    pub fn change(&mut self, change: impl FnOnce(&mut Saved)) -> Result<(), String> {
        self.saved = settings::update(&self.path, |saved| {
            change(saved);
            Ok(())
        })?;
        Ok(())
    }
}

/// The views to choose from.
#[derive(Debug, Default)]
pub struct Library {
    pub views: Vec<View>,
    /// The files that could not be used, and why.
    pub problems: Vec<String>,
    /// Each file that is used and the name of its view.
    used: Vec<(PathBuf, String)>,
}

impl Library {
    /// The app's views and the person's own, in the folders that `settings`
    /// names, and those of the guides that are linked. One of theirs takes the
    /// place of a guide's with the same name, and a guide's that of the app's.
    pub fn of(settings: &Path) -> Library {
        let mut library = Library {
            views: starters(),
            problems: Vec::new(),
            used: Vec::new(),
        };
        let mut folders = vec![own_folder(settings)];
        match Workbench::read(settings) {
            Ok(workbench) => folders.extend(workbench.saved.folders),
            Err(why) => library.problems.push(why),
        }
        for folder in folders {
            match files_in(&folder) {
                Ok(files) => files.into_iter().for_each(|file| library.add_file(file)),
                Err(why) => library.problems.push(why),
            }
        }
        library.add_guides(settings);
        library
    }

    fn add_guides(&mut self, settings: &Path) {
        let (guides, problems) = guides::linked(settings);
        self.problems.extend(problems);
        let has = |names: &[(String, String)], name: &str| {
            let same = names.iter().find(|(_, n)| n.eq_ignore_ascii_case(name));
            same.map(|(guide, _)| guide.clone())
        };
        let mut added: Vec<(String, String)> = Vec::new();
        for guide in &guides {
            for (json, view) in guide.parsed() {
                let name = guides::name_in(json);
                let own = self.used.iter().any(|(_, n)| n.eq_ignore_ascii_case(&name));
                match (view, has(&added, &name)) {
                    _ if own => {}
                    (_, Some(first)) => self.problems.push(guide_not_used(guide, &name, &first)),
                    (Err(why), _) => {
                        let label = guide.label();
                        self.problems.push(format!("{name} of {label}: {why}"));
                    }
                    (Ok(view), None) => {
                        added.push((guide.label(), name));
                        self.add(view);
                    }
                }
            }
        }
    }

    fn add_file(&mut self, file: ViewFile) {
        match file.view {
            Ok(view) => {
                let same = |(_, name): &&(PathBuf, String)| name.eq_ignore_ascii_case(&view.name);
                if let Some((used, name)) = self.used.iter().find(same) {
                    self.problems.push(not_used(&file.path, used, name));
                    return;
                }
                self.used.push((file.path, view.name.clone()));
                self.add(view);
            }
            Err(why) => self
                .problems
                .push(format!("{}: {why}", file_name(&file.path))),
        }
    }

    /// Puts it in place of the app's with the same name, or after the others.
    fn add(&mut self, view: View) {
        // macOS file names differ by more than their case.
        let same = |v: &&mut View| v.name.eq_ignore_ascii_case(&view.name);
        match self.views.iter_mut().find(same) {
            Some(starter) => *starter = view,
            None => self.views.push(view),
        }
    }
}

/// Says that a view of `guide` gives way to the one of the guide `first`.
pub fn guide_not_used(guide: &guides::Guide, name: &str, first: &str) -> String {
    let label = guide.label();
    format!("{name} of {label} is not used: {first} also has a view of that name, and comes first.")
}

fn not_used(file: &Path, used: &Path, name: &str) -> String {
    // Two folders can have files of the same name.
    let (file, used) = match file.file_name() == used.file_name() {
        true => (file.display().to_string(), used.display().to_string()),
        false => (file_name(file), file_name(used)),
    };
    format!("{file} is not used: {used} also has the name {name}, and comes first.")
}

/// Says of each file whose view has the name of an earlier one that it is not
/// used, and which one is.
pub fn same_names<'a>(files: impl Iterator<Item = (&'a Path, &'a str)>) -> Vec<String> {
    let mut used: Vec<(&Path, &str)> = Vec::new();
    let mut problems = Vec::new();
    for (file, name) in files {
        match used
            .iter()
            .find(|(_, other)| other.eq_ignore_ascii_case(name))
        {
            Some((first, name)) => problems.push(not_used(file, first, name)),
            None => used.push((file, name)),
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_counted_in_nested_selects_and_once_for_a_union() {
        let json = r#"{"resourceType":"ViewDefinition","name":"V","resource":"Patient","select":[
            {"column":[{"name":"a"},{"name":"b"}],"select":[{"column":[{"name":"c"}]}]},
            {"unionAll":[{"column":[{"name":"d"}]},{"column":[{"name":"d"}]}]}]}"#;
        assert_eq!(View::parse(json.into(), true).unwrap().columns, 4);
    }

    #[test]
    fn a_view_can_give_its_type_as_an_address() {
        let view = |kind: &str| {
            let json = format!(
                r#"{{"resourceType":"{kind}","name":"V","resource":"Patient","select":[]}}"#
            );
            View::parse(json, true)
        };
        let address = "https://sql-on-fhir.org/ig/StructureDefinition/ViewDefinition";
        assert_eq!(view(address).unwrap().name, "V");
        assert!(view("Patient").is_err());
        assert!(view("https://example.org/StructureDefinition/Patient").is_err());
    }

    #[test]
    fn a_saved_query_can_name_each_of_the_apps_views() {
        for view in starters() {
            let json: serde_json::Value = serde_json::from_str(&view.json).unwrap();
            let url = json["url"].as_str().unwrap_or_default();
            assert!(
                url.ends_with(&format!("/ViewDefinition/{}", view.name)),
                "{url}"
            );
        }
    }

    #[test]
    fn the_persons_own_views_are_added_or_replace_the_apps() {
        let dir = tempfile::tempdir().unwrap();
        let none = Library::of(dir.path());
        assert_eq!(none.views.len(), STARTERS.len());
        assert!(none.problems.is_empty());

        let (own, added) = (own_folder(dir.path()), dir.path().join("added"));
        for folder in [&own, &added] {
            std::fs::create_dir(folder).unwrap();
        }
        let write = |folder: &Path, file: &str, name: &str| {
            let json = format!(
                r#"{{"resourceType":"ViewDefinition","name":"{name}","resource":"Patient","select":[]}}"#
            );
            std::fs::write(folder.join(file), json).unwrap();
        };
        write(&own, "a.json", "patients");
        write(&own, "b.json", "Children");
        write(&own, "c.json", "children");
        write(&own, "d.json", "../escape");
        std::fs::write(own.join("e.json"), r#"{"resourceType":"ViewDefinition""#).unwrap();
        std::fs::write(own.join("g.json"), "{ not json").unwrap();
        std::fs::write(own.join("package.json"), r#"{"name":"x"}"#).unwrap();
        std::fs::write(own.join("notes.txt"), "a ViewDefinition").unwrap();
        write(&added, "f.json", "Births");
        let mut workbench = Workbench::read(dir.path()).unwrap();
        assert_eq!(workbench.saved, Saved::default());
        workbench.change(|s| s.folders.push(added)).unwrap();

        let library = Library::of(dir.path());
        assert_eq!(library.views.len(), STARTERS.len() + 2);
        assert_eq!(library.views[0].name, "patients");
        assert!(library.views[0].own);
        let problems = library.problems.join("\n");
        assert_eq!(library.problems.len(), 4, "{problems}");
        let same = "c.json is not used: b.json also has the name Children, and comes first.";
        assert!(problems.contains(same), "{problems}");
        for file in ["c.json", "d.json", "e.json", "g.json"] {
            assert!(problems.contains(file), "{problems}");
        }
        let files = files_in(&own).unwrap();
        assert_eq!(files.len(), 6);
        assert_eq!(
            (files[1].name(), files[4].name()),
            ("Children".into(), "e.json".into())
        );
    }

    #[test]
    fn a_saved_file_keeps_who_may_read_it_and_stays_a_link() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let (file, link) = (dir.path().join("a.json"), dir.path().join("b.json"));
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        replace_file(&link, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert!(link.symlink_metadata().unwrap().is_symlink());
        // A new file is not private as a temporary one is.
        let new = dir.path().join("c.json");
        replace_file(&new, "x").unwrap();
        let mode = std::fs::metadata(&new).unwrap().permissions().mode();
        assert_ne!(mode & 0o044, 0, "{mode:o}");
    }
}
