// ABOUTME: The ViewDefinitions that tables are made from: the ones in the app and the person's own.
// ABOUTME: Their own are JSON files in the settings folder's `views` folder.

use std::path::Path;

use serde::Deserialize;

const STARTERS: [&str; 12] = [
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
];

/// A ViewDefinition, which makes one table from resources of one type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Also the name of the file it writes.
    pub name: String,
    pub title: String,
    pub resource: String,
    pub json: String,
    /// It is a file of the person's own.
    pub own: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    resource_type: String,
    name: String,
    title: Option<String>,
    resource: String,
}

impl View {
    fn parse(json: String, own: bool) -> Result<View, String> {
        let d: Definition = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        if d.resource_type != "ViewDefinition" {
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
            json,
            own,
        })
    }
}

/// The views to choose from.
#[derive(Debug, Default)]
pub struct Library {
    pub views: Vec<View>,
    /// The files that could not be used, and why.
    pub problems: Vec<String>,
}

impl Library {
    /// The app's views and the ones in `dir`, which need not exist. One in
    /// `dir` takes the place of the app's with the same name.
    pub fn read(dir: &Path) -> Library {
        let mut library = Library {
            views: STARTERS
                .iter()
                .map(|json| {
                    View::parse(json.to_string(), false).expect("the app's views are valid")
                })
                .collect(),
            problems: Vec::new(),
        };
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return library,
            Err(e) => {
                library.problems.push(format!("{}: {e}", dir.display()));
                return library;
            }
        };
        let mut files: Vec<_> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for path in files {
            let view = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|json| View::parse(json, true));
            if let Err(why) = view.and_then(|view| library.add(view)) {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                library.problems.push(format!("{file}: {why}"));
            }
        }
        library
    }

    fn add(&mut self, view: View) -> Result<(), String> {
        // macOS file names differ by more than their case.
        let same = |v: &&mut View| v.name.eq_ignore_ascii_case(&view.name);
        match self.views.iter_mut().find(same) {
            Some(other) if other.own => Err(format!("another file has the name {}", view.name)),
            Some(starter) => {
                *starter = view;
                Ok(())
            }
            None => {
                self.views.push(view);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_own_views_are_added_or_replace_the_apps() {
        let dir = tempfile::tempdir().unwrap();
        let starters = Library::read(&dir.path().join("none"));
        assert_eq!(starters.views.len(), STARTERS.len());
        assert!(starters.problems.is_empty());

        let write = |file: &str, name: &str| {
            let json = format!(
                r#"{{"resourceType":"ViewDefinition","name":"{name}","resource":"Patient","select":[]}}"#
            );
            std::fs::write(dir.path().join(file), json).unwrap();
        };
        write("a.json", "patients");
        write("b.json", "Children");
        write("c.json", "children");
        write("d.json", "../escape");
        std::fs::write(dir.path().join("e.json"), "{").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "not a view").unwrap();
        let library = Library::read(dir.path());
        assert_eq!(library.views.len(), STARTERS.len() + 1);
        assert_eq!(library.views[0].name, "patients");
        assert!(library.views[0].own);
        let problems = library.problems.join("\n");
        assert_eq!(library.problems.len(), 3, "{problems}");
        for file in ["c.json", "d.json", "e.json"] {
            assert!(problems.contains(file), "{problems}");
        }
    }
}
