// ABOUTME: Implementation guides that were linked for what they publish, such as SQL-on-FHIR views.
// ABOUTME: `guides` in the settings folder has a JSON file for each, and its package unpacked, so they work offline.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::package::{self, Package, is_package_name};
use crate::settings;
use crate::views::View;

/// A guide as it was when it was last fetched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Guide {
    /// What the person entered: an address, a file or `name#version`.
    pub from: String,
    /// Its package's name, such as `hl7.fhir.us.core`.
    pub name: String,
    pub version: String,
    pub title: String,
    /// Its canonical address, or empty.
    pub url: String,
    /// The day it was built, or empty.
    pub built: String,
    pub fetched: Timestamp,
    /// The text of each view.
    pub views: Vec<String>,
    /// The name of the folder in `guides` that it is unpacked in.
    unpacked: String,
}

/// What fetching a guide again changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

impl Guide {
    /// Gets the guide that `from` names and unpacks it in the settings
    /// folder. It is not linked until it is saved.
    pub fn fetch(settings: &Path, from: &str) -> Result<Guide, String> {
        let failed = |e: std::io::Error| format!("Could not keep the guide: {e}");
        let guides = folder(settings);
        settings::make_private_dir(&guides).map_err(failed)?;
        let new = tempfile::Builder::new().prefix(NEW).tempdir_in(&guides);
        let new = new.map_err(failed)?;
        let mut guide = Guide::of(from, package::get(from, new.path(), is_view)?);
        guide.unpacked = format!("{}@{}", guide.name, guide.fetched.as_nanosecond());
        std::fs::rename(new.path(), guides.join(&guide.unpacked)).map_err(failed)?;
        Ok(guide)
    }

    /// The folder with every file of its package. Another version is in
    /// another folder. The earlier one stays until the app is started again.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "conversions will read the guide's configs")
    )]
    pub fn folder(&self, settings: &Path) -> PathBuf {
        folder(settings).join(&self.unpacked).join("package")
    }

    fn of(from: &str, package: Package) -> Guide {
        let about = package.about;
        let mut found = package.resources;
        // Of two with one name, an example is not the one that is meant.
        found.sort_by_key(|(path, value)| {
            let name = value["name"].as_str().unwrap_or_default().to_lowercase();
            (name, path.contains("/example/"), path.clone())
        });
        found.dedup_by(|(_, later), (_, earlier)| {
            let name = |value: &Value| value["name"].as_str().map(str::to_lowercase);
            name(later).is_some() && name(later) == name(earlier)
        });
        let views = found.into_iter().map(|(_, value)| text(value)).collect();
        Guide {
            from: from.trim().to_string(),
            built: day(&about.date),
            title: match about.title.is_empty() {
                true => about.name.clone(),
                false => about.title,
            },
            name: about.name,
            version: about.version,
            url: about.canonical,
            fetched: Timestamp::now(),
            views,
            unpacked: String::new(),
        }
    }

    /// Such as `unicef.fhir.icr 0.1.0`.
    pub fn label(&self) -> String {
        format!("{} {}", self.name, self.version).trim().to_string()
    }

    /// Its views, or why one cannot be used.
    pub fn parsed(&self) -> impl Iterator<Item = (&String, Result<View, String>)> {
        self.views.iter().map(|json| {
            let view = View::parse(json.clone(), false).map(|view| View {
                guide: Some(self.label()),
                ..view
            });
            (json, view)
        })
    }

    /// Links it, in place of the version of it that was linked.
    pub fn save(&self, settings: &Path) -> Result<(), String> {
        settings::write(&file(settings, &self.name), self)
    }

    /// What is different in `newer`.
    pub fn changes(&self, newer: &Guide) -> Changes {
        let (old, new) = (self.by_name(), newer.by_name());
        let text = |views: &[(String, &String)], name: &str| {
            let view = views.iter().find(|(n, _)| n == name);
            view.map(|(_, text)| text.to_string())
        };
        let mut changes = Changes::default();
        for (name, now) in &new {
            match text(&old, name) {
                None => changes.added.push(name.clone()),
                Some(before) if before != **now => changes.changed.push(name.clone()),
                Some(_) => {}
            }
        }
        let gone = old.iter().filter(|(name, _)| text(&new, name).is_none());
        changes.removed = gone.map(|(name, _)| name.clone()).collect();
        changes
    }

    fn by_name(&self) -> Vec<(String, &String)> {
        self.views
            .iter()
            .map(|json| (name_in(json), json))
            .collect()
    }
}

/// The name in a view's text, which may not be a valid view.
pub fn name_in(json: &str) -> String {
    let value: Value = serde_json::from_str(json).unwrap_or_default();
    value["name"].as_str().unwrap_or("No name").to_string()
}

impl std::fmt::Display for Changes {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let parts: Vec<String> = [
            ("Added", &self.added),
            ("Changed", &self.changed),
            ("Removed", &self.removed),
        ]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(what, names)| format!("{what}: {}.", names.join(", ")))
        .collect();
        match parts.is_empty() {
            true => f.write_str("Its views are the same."),
            false => f.write_str(&parts.join(" ")),
        }
    }
}

/// A ViewDefinition, by its type or by the address of its definition, which
/// is what the tools that build guides write.
fn is_view(value: &Value) -> bool {
    value["resourceType"].as_str().is_some_and(|kind| {
        kind == "ViewDefinition" || kind.ends_with("/StructureDefinition/ViewDefinition")
    })
}

fn text(mut view: Value) -> String {
    view["resourceType"] = "ViewDefinition".into();
    serde_json::to_string_pretty(&view).unwrap_or_default()
}

/// `2026-11-12` of `20261112235931`.
fn day(date: &str) -> String {
    match (date.get(..4), date.get(4..6), date.get(6..8)) {
        (Some(year), Some(month), Some(day)) if date.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{year}-{month}-{day}")
        }
        _ => String::new(),
    }
}

/// What the folders of guides that are being fetched begin with.
const NEW: &str = ".new-";

fn folder(settings: &Path) -> PathBuf {
    settings.join("guides")
}

fn file(settings: &Path, name: &str) -> PathBuf {
    folder(settings).join(format!("{name}.json"))
}

/// The guides that are linked, by title, and what is wrong with the files of
/// others.
pub fn linked(settings: &Path) -> (Vec<Guide>, Vec<String>) {
    let entries = std::fs::read_dir(folder(settings));
    let files = entries.into_iter().flatten().flatten().map(|e| e.path());
    let files = files.filter(|path| path.extension().is_some_and(|e| e == "json"));
    let (mut guides, mut problems) = (Vec::new(), Vec::new());
    for path in files {
        let read: Result<Option<Guide>, String> = settings::read(&path);
        match read {
            Ok(guide) => guides.extend(guide.filter(|guide| is_package_name(&guide.name))),
            Err(why) => problems.push(why),
        }
    }
    guides.sort_by(|a, b| (&a.title, &a.name).cmp(&(&b.title, &b.name)));
    problems.sort();
    (guides, problems)
}

/// The guide's files go when the app is started again.
pub fn unlink(settings: &Path, name: &str) -> Result<(), String> {
    std::fs::remove_file(file(settings, name))
        .map_err(|e| format!("Could not remove the guide: {e}"))
}

/// Removes the folders that no guide has any more. Those of the last day stay:
/// another copy of the app may be fetching into one.
pub fn tidy(settings: &Path) {
    tidy_before(
        settings,
        SystemTime::now() - Duration::from_secs(24 * 60 * 60),
    );
}

fn tidy_before(settings: &Path, before: SystemTime) {
    let (guides, problems) = linked(settings);
    // A guide that cannot be read now may be readable later.
    if !problems.is_empty() {
        return;
    }
    for entry in std::fs::read_dir(folder(settings))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let made_here = name.contains('@') || name.starts_with(NEW);
        let used = guides.iter().any(|guide| guide.unpacked == name);
        let old = entry
            .metadata()
            .is_ok_and(|about| about.is_dir() && about.modified().is_ok_and(|at| at < before));
        if made_here && !used && old {
            // What is left is tried again the next time.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::package::packed;
    use base64::Engine as _;
    use serde_json::json;

    pub fn view(name: &str, column: &str) -> Value {
        json!({
            "resourceType": "https://sql-on-fhir.org/ig/StructureDefinition/ViewDefinition",
            "name": name, "title": format!("The {name}"), "status": "draft",
            "resource": "Patient",
            "select": [{"column": [{"name": column, "path": "id"}]}]
        })
    }

    fn binary(value: &Value) -> String {
        let data = base64::prelude::BASE64_STANDARD.encode(value.to_string());
        json!({"resourceType": "Binary", "contentType": "application/fhir+json", "data": data})
            .to_string()
    }

    /// A file with a guide that has these views.
    pub fn guide(dir: &Path, version: &str, views: &[Value]) -> String {
        let about = json!({
            "name": "org.example.guide", "version": version, "title": "An Example",
            "canonical": "https://example.org/guide", "date": "20261112235931"
        });
        let names: Vec<String> = (0..views.len())
            .map(|i| format!("Binary-{i}.json"))
            .collect();
        let mut files = vec![("package.json", about.to_string())];
        files.extend(
            names
                .iter()
                .map(String::as_str)
                .zip(views.iter().map(binary)),
        );
        let path = dir.join("package.tgz");
        std::fs::write(&path, packed(&files)).unwrap();
        path.display().to_string()
    }

    #[test]
    fn a_guide_is_fetched_kept_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings");
        assert_eq!(linked(&settings), (Vec::new(), Vec::new()));
        let from = guide(dir.path(), "1.0.0", &[view("B", "id"), view("A", "id")]);
        let first = Guide::fetch(&settings, &from).unwrap();
        // It is linked once it is saved.
        assert!(linked(&settings).0.is_empty());
        assert_eq!(first.url, "https://example.org/guide");
        assert_eq!(first.label(), "org.example.guide 1.0.0");
        assert_eq!(first.built, "2026-11-12");
        let views: Vec<View> = first.parsed().map(|(_, view)| view.unwrap()).collect();
        assert_eq!([&views[0].name, &views[1].name], ["A", "B"]);
        assert!(!views[0].own && views[0].guide.is_some());
        first.save(&settings).unwrap();
        assert_eq!(linked(&settings), (vec![first.clone()], Vec::new()));

        let changed = [view("B", "key"), view("C", "id")];
        let second = Guide::fetch(&settings, &guide(dir.path(), "1.1.0", &changed)).unwrap();
        assert_eq!(
            first.changes(&second).to_string(),
            "Added: C. Changed: B. Removed: A."
        );
        assert_eq!(
            second.changes(&second).to_string(),
            "Its views are the same."
        );
        second.save(&settings).unwrap();
        assert_eq!(linked(&settings).0, std::slice::from_ref(&second));
        let (old, new) = (first.folder(&settings), second.folder(&settings));
        assert!(old.join("Binary-0.json").exists() && new.join("Binary-0.json").exists());
        tidy(&settings);
        assert!(old.exists(), "a run may still read it");
        let later = SystemTime::now() + Duration::from_secs(60);
        tidy_before(&settings, later);
        assert!(!old.exists() && new.exists());
        std::fs::write(folder(&settings).join("x.json"), "{").unwrap();
        assert_eq!(linked(&settings).1.len(), 1);
        unlink(&settings, "org.example.guide").unwrap();
        assert!(linked(&settings).0.is_empty());
        tidy_before(&settings, later);
        assert!(new.exists(), "a guide could not be read");
        std::fs::remove_file(folder(&settings).join("x.json")).unwrap();
        tidy_before(&settings, later);
        assert!(!new.exists());
    }

    #[test]
    fn a_guide_can_have_no_views() {
        let dir = tempfile::tempdir().unwrap();
        let from = guide(
            dir.path(),
            "1.0.0",
            &[json!({"resourceType": "StructureMap"})],
        );
        let guide = Guide::fetch(dir.path(), &from).unwrap();
        assert!(guide.views.is_empty());
        assert!(guide.folder(dir.path()).join("Binary-0.json").exists());
    }

    #[test]
    fn an_example_gives_way_to_the_view_it_shares_a_name_with() {
        let found = |path: &str, column: &str| (path.to_string(), view("Same", column));
        let package = Package {
            about: package::About {
                name: "x".into(),
                ..Default::default()
            },
            resources: vec![
                found("package/example/a.json", "example"),
                found("package/b.json", "real"),
            ],
        };
        let guide = Guide::of("x", package);
        assert_eq!(guide.views.len(), 1);
        assert!(guide.views[0].contains("real"));
        assert_eq!((guide.title.as_str(), guide.built.as_str()), ("x", ""));
    }
}
