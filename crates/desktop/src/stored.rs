// ABOUTME: Saved queries that a warehouse keeps the results of, as tables that each refresh makes again.
// ABOUTME: Says which views and queries each one needs, and writes them as the source of SQLQuery Libraries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use crate::adopted::warehouse_table;
use crate::queries::{Saved, names_in, table_name};
use crate::settings;
use crate::views::View;

/// The table of places with the names of those above them, which the
/// `locations` step makes, and the Library it is read through.
pub const HIERARCHY: &str = "location_hierarchy";
pub const HIERARCHY_URL: &str =
    "https://healthcampaigns.org/fhir/analytics/Library/LocationHierarchy";

/// The url of a view that has none, which the copy in a warehouse is given.
fn made_up_url(view: &str) -> String {
    format!("https://example.org/fhir/ViewDefinition/{view}")
}

pub fn url_of(view: &View) -> Option<String> {
    let json: Value = serde_json::from_str(&view.json).ok()?;
    json["url"].as_str().map(str::to_string)
}

/// The view's text for a warehouse: with a url, which queries read it by.
pub fn with_url(view: &View) -> String {
    let Ok(mut json) = serde_json::from_str::<Value>(&view.json) else {
        return view.json.clone();
    };
    if json["url"].is_string() || !json.is_object() {
        return view.json.clone();
    }
    json["url"] = made_up_url(&view.name).into();
    format!("{json:#}\n")
}

/// The views and saved queries there are, and the prefixes a warehouse's
/// tables are named without.
#[derive(Clone, Copy)]
pub struct Shelf<'a> {
    pub views: &'a [View],
    pub queries: &'a [Saved],
    pub strip_prefix: &'a [String],
}

impl Shelf<'_> {
    /// The names by which a query can read what the view or query `name`
    /// makes. One written for an export has the whole name.
    fn names(self, name: &str) -> BTreeSet<String> {
        [table_name(name), warehouse_table(name, self.strip_prefix)].into()
    }

    fn is_view(self, table: &str) -> bool {
        let mut views = self.views.iter();
        views.any(|view| self.names(&view.name).contains(table))
    }
}

/// The tables that a query reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    /// The names of views.
    pub views: BTreeSet<String>,
    /// The names of other saved queries.
    pub queries: BTreeSet<String>,
    /// The table of places.
    pub hierarchy: bool,
}

impl Needs {
    /// What the query itself reads. Its `.toml` says so; when it does not, or
    /// for a view that has no url and so is not in it, the names in the SQL do.
    pub fn of(query: &Saved, shelf: Shelf<'_>) -> Result<Needs, String> {
        let about = about(query)?;
        // One that names no input was saved before the views had urls.
        let labels = about
            .as_ref()
            .map(labels)
            .filter(|labels| !labels.is_empty());
        let names: BTreeSet<String> = names_in(&query.sql).into_iter().collect();
        let mut needs = Needs::default();
        for view in shelf.views {
            let read = match &labels {
                Some(labels) if url_of(view).is_some() => labels,
                _ => &names,
            };
            if !shelf.names(&view.name).is_disjoint(read) {
                needs.views.insert(view.name.clone());
            }
        }
        let labels = labels.unwrap_or_default();
        for other in shelf.queries.iter().filter(|q| q.path != query.path) {
            let mut read = shelf.names(&other.name()).into_iter();
            if read.any(|table| labels.contains(&table) && !shelf.is_view(&table)) {
                needs.queries.insert(other.name());
            }
        }
        needs.hierarchy = labels.contains(HIERARCHY) && !shelf.is_view(HIERARCHY);
        Ok(needs)
    }

    /// What the query called `name` needs, with what the queries that it reads
    /// need.
    pub fn with_all(name: &str, shelf: Shelf<'_>) -> Result<Needs, String> {
        let mut all = Needs::default();
        let mut left = vec![name.to_string()];
        let mut seen = BTreeSet::new();
        while let Some(name) = left.pop() {
            let Some(query) = shelf.queries.iter().find(|q| q.name() == name) else {
                continue;
            };
            if !seen.insert(name) {
                continue;
            }
            let needs = Needs::of(query, shelf)?;
            left.extend(needs.queries.iter().cloned());
            all.views.extend(needs.views);
            all.queries.extend(needs.queries);
            all.hierarchy |= needs.hierarchy;
        }
        Ok(all)
    }

    /// Such as `Patients, Encounters`.
    pub fn list(&self) -> String {
        let hierarchy = self.hierarchy.then(|| "Locations".to_string());
        let names = self.views.iter().chain(&self.queries).cloned();
        names.chain(hierarchy).collect::<Vec<_>>().join(", ")
    }
}

/// What is in the query's `.toml`, when it has one.
fn about(query: &Saved) -> Result<Option<toml::Table>, String> {
    let path = query.path.with_extension("toml");
    let unread = |why: &str| format!("Could not read {}: {why}", path.display());
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|e| unread(e.message())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unread(&e.to_string())),
    }
}

fn label(entry: &toml::Value) -> Option<&str> {
    entry.get("label")?.as_str()
}

fn labels(about: &toml::Table) -> BTreeSet<String> {
    let entries = about.get("depends_on").and_then(toml::Value::as_array);
    let labels = entries.into_iter().flatten().filter_map(label);
    labels.map(str::to_string).collect()
}

/// The url of a saved query, which others read it by.
pub fn query_url(query: &Saved) -> String {
    let about = about(query).ok().flatten();
    let url = about.and_then(|about| Some(about.get("url")?.as_str()?.to_string()));
    url.unwrap_or_else(|| default_url(&query.name()))
}

pub fn default_url(name: &str) -> String {
    format!("https://example.org/fhir/Library/{name}")
}

/// Checks that a warehouse with these views and queries has what the queries
/// read, and that no two of its tables have one name.
pub fn check(
    chosen: &BTreeSet<String>,
    with_views: &BTreeSet<String>,
    locations: bool,
    shelf: Shelf<'_>,
) -> Result<(), String> {
    let table = |name: &str| warehouse_table(name, shelf.strip_prefix);
    let mut tables: BTreeMap<String, &String> = BTreeMap::new();
    for name in with_views {
        tables.insert(table(name), name);
    }
    for name in chosen {
        if let Some(other) = tables.insert(table(name), name) {
            return Err(format!(
                "The query {name} and {other} would both be the table {}. Rename one of them.",
                table(name)
            ));
        }
        let Some(query) = shelf.queries.iter().find(|q| q.name() == *name) else {
            return Err(format!(
                "There is no query {name} any more. Edit the warehouse."
            ));
        };
        let needs = Needs::of(query, shelf)?;
        let missing = needs
            .views
            .difference(with_views)
            .chain(needs.queries.difference(chosen))
            .next();
        if let Some(missing) = missing {
            return Err(format!(
                "The query {name} reads {missing}. Choose that table too, or leave the query out."
            ));
        }
        if needs.hierarchy && !locations {
            return Err(format!(
                "The query {name} reads the hierarchy of locations. Choose the locations too, \
                 or leave the query out."
            ));
        }
    }
    Ok(())
}

/// Writes the query into `folder` as `fhir-pipes libraries build` reads it.
/// `shelf` has the warehouse's views, whose urls it reads them by.
pub fn write(folder: &Path, query: &Saved, shelf: Shelf<'_>) -> Result<(), String> {
    let name = query.name();
    let mut library = about(query)?.unwrap_or_default();
    let set = |library: &mut toml::Table, key: &str, value: String| {
        library.insert(key.into(), value.into());
    };
    set(&mut library, "url", query_url(query));
    // The table is named after it.
    set(&mut library, "name", name.clone());
    set(&mut library, "kind", "SQLQuery".into());
    if !library.contains_key("status") {
        set(&mut library, "status", "draft".into());
    }
    let needs = Needs::of(query, shelf)?;
    let named = |name: &str, url: String| {
        let names = shelf.names(name).into_iter();
        names.map(move |name| (name, url.clone()))
    };
    let of_views = shelf
        .views
        .iter()
        .filter(|view| needs.views.contains(&view.name))
        .flat_map(|view| {
            let url = url_of(view).unwrap_or_else(|| made_up_url(&view.name));
            named(&view.name, url)
        });
    let of_queries = shelf
        .queries
        .iter()
        .filter(|query| needs.queries.contains(&query.name()))
        .flat_map(|query| named(&query.name(), query_url(query)));
    let hierarchy = needs
        .hierarchy
        .then(|| (HIERARCHY.to_string(), HIERARCHY_URL.to_string()));
    let known: BTreeMap<String, String> = of_queries.chain(of_views).chain(hierarchy).collect();
    // The rest is what the person wrote.
    let mut inputs: Vec<toml::Value> = match library.remove("depends_on") {
        Some(toml::Value::Array(entries)) => entries
            .into_iter()
            .filter(|entry| label(entry).is_none_or(|label| !known.contains_key(label)))
            .collect(),
        _ => Vec::new(),
    };
    inputs.extend(
        known
            .into_iter()
            .map(|(label, resource)| input(label, resource)),
    );
    if !inputs.is_empty() {
        library.insert("depends_on".into(), inputs.into());
    }
    let text = toml::to_string(&library).map_err(|e| e.to_string())?;
    settings::write_text(&folder.join(format!("{name}.toml")), &text)?;
    settings::write_text(&folder.join(format!("{name}.sql")), &query.sql)?;
    for dialect in ["duckdb", "postgresql"] {
        let file = query.path.with_extension(format!("{dialect}.sql"));
        if let Ok(sql) = std::fs::read_to_string(file) {
            settings::write_text(&folder.join(format!("{name}.{dialect}.sql")), &sql)?;
        }
    }
    Ok(())
}

/// An entry of a Library's `depends_on`.
pub fn input(label: String, resource: String) -> toml::Value {
    let mut input = toml::Table::new();
    input.insert("label".into(), label.into());
    input.insert("resource".into(), resource.into());
    input.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queries::{own_folder, save, saved_in};
    use crate::views::starters;

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_query_needs_what_the_queries_it_reads_need() {
        let dir = tempfile::tempdir().unwrap();
        let folder = own_folder(dir.path());
        let mut views = starters();
        let text = r#"{"resourceType": "ViewDefinition", "name": "Bare", "resource": "Patient",
            "select": [{"column": [{"name": "id", "path": "id"}]}]}"#;
        views.push(View::parse(text.into(), true).unwrap());
        let write_one = |name: &str, sql: &str, read: &[&str]| {
            let path = folder.join(format!("{name}.sql"));
            save(&path, sql, &views, &[], Some(&names(read))).unwrap()
        };
        // A column called `encounters` is not the table.
        write_one(
            "First",
            "SELECT id AS encounters FROM patients, bare",
            &["patients", "bare"],
        );
        write_one(
            "Second",
            "SELECT * FROM first, location_hierarchy",
            &["first", HIERARCHY],
        );
        let queries = saved_in(&folder).unwrap();
        let shelf = Shelf {
            views: &views,
            queries: &queries,
            strip_prefix: &[],
        };
        let second = Needs::of(&queries[1], shelf).unwrap();
        assert_eq!(second.queries, names(&["First"]));
        assert!(second.views.is_empty() && second.hierarchy);
        let all = Needs::with_all("Second", shelf).unwrap();
        assert_eq!(all.views, names(&["Bare", "Patients"]));
        assert_eq!(all.list(), "Bare, Patients, First, Locations");

        let check = |chosen: &[&str], with: &[&str], locations| {
            check(&names(chosen), &names(with), locations, shelf)
        };
        let both = ["First", "Second"];
        assert_eq!(check(&both, &["Bare", "Patients"], true), Ok(()));
        let why = |result: Result<(), String>| result.unwrap_err();
        assert!(why(check(&both, &["Patients"], true)).contains("reads Bare"));
        assert!(why(check(&["Second"], &[], true)).contains("reads First"));
        assert!(why(check(&both, &["Bare", "Patients"], false)).contains("locations"));
        assert!(why(check(&["Gone"], &[], false)).contains("no query Gone"));
        assert!(why(check(&["First"], &["first"], false)).contains("table first"));

        // The view's url is the one it has now, or one that is made up.
        let out = dir.path().join("out");
        settings::make_private_dir(&out).unwrap();
        write(&out, &queries[0], shelf).unwrap();
        let text = std::fs::read_to_string(out.join("First.toml")).unwrap();
        assert!(
            text.contains("https://example.org/fhir/ViewDefinition/Bare"),
            "{text}"
        );
        assert!(!text.contains("encounters"), "{text}");
        let bare = views.last().unwrap();
        assert!(with_url(bare).contains("https://example.org/fhir/ViewDefinition/Bare"));
        assert_eq!(with_url(&views[0]), views[0].json);
    }
}
