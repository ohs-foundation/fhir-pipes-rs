// ABOUTME: What a warehouse takes from files that are there already: a fhir-pipes.toml or a profile, and folders of Libraries.
// ABOUTME: Reads them, and says what the Libraries need and which settings the app does not use.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::queries::table_name;
use crate::stored::{HIERARCHY_URL, url_of};
use crate::views::View;

/// The column `refresh` splits the tables by when a config names none.
const COLUMN: &str = "country";

/// A rule for finding the value of the partition column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lookup {
    pub key: String,
    pub table: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_key: Option<String>,
}

/// The settings of a `fhir-pipes.toml`, or a profile alone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Adopted {
    pub strip_prefix: Vec<String>,
    /// The partition column and its rules. `None` for a profile alone.
    pub partition: Option<(String, Vec<Lookup>)>,
    /// A path or an https URL.
    pub profile: Option<String>,
    /// The folders of Libraries it names.
    pub libraries: Vec<PathBuf>,
    /// The bucket its tables are uploaded to.
    pub push: Option<Push>,
    /// The countries it makes map tiles for; empty for every country.
    pub tiles: Option<Vec<String>>,
    /// The parts that the app does not use.
    pub unused: Vec<String>,
}

#[derive(Deserialize)]
struct Tables {
    #[serde(default)]
    strip_prefix: Vec<String>,
}

/// `[push]`. How to reach the bucket is not in it, but in rclone's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Push {
    pub bucket: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    dirs: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
    /// Patterns of files that are not uploaded, and not deleted in the bucket.
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl Push {
    /// Whether it uploads Location files or map tiles and no other tables.
    pub fn only_locations(&self) -> bool {
        let mut dirs = self.dirs.iter().map(|dir| dir.trim_matches('/'));
        let of_locations =
            |dir: &str| ["tiles", "parquet/locations", "parquet/location_hierarchy"].contains(&dir);
        !self.dirs.is_empty() && dirs.all(of_locations)
    }

    /// The folders and files of it that the app does not make.
    fn others(&self) -> Vec<&str> {
        let made = |name: &str| {
            let first = name.split('/').next().unwrap_or(name);
            ["parquet", "tiles", "views", "manifest.json", "catalog.sql"].contains(&first)
        };
        let all = self.dirs.iter().chain(&self.files).map(String::as_str);
        all.filter(|name| !made(name)).collect()
    }
}

#[derive(Deserialize)]
struct Tiles {
    #[serde(default)]
    countries: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Partition {
    column: Option<String>,
    #[serde(default)]
    lookup: Vec<Lookup>,
}

impl Adopted {
    pub fn read(path: &Path) -> Result<Adopted, String> {
        let unread = |why: &str| format!("Could not read {}: {why}", path.display());
        let text = std::fs::read_to_string(path).map_err(|e| unread(&e.to_string()))?;
        let file: toml::Table = toml::from_str(&text).map_err(|e| unread(e.message()))?;
        if ["location", "organization", "population"]
            .iter()
            .any(|key| file.contains_key(*key))
        {
            return Ok(Adopted {
                profile: Some(path.display().to_string()),
                ..Adopted::default()
            });
        }
        if !file.contains_key("data") && !file.contains_key("views") {
            return Err(unread("it is not a fhir-pipes.toml or a profile"));
        }
        let folder = path.parent().unwrap_or(Path::new(""));
        let mut adopted = Adopted::default();
        let mut partition = Partition::default();
        for (key, value) in file {
            let wrong = |e: toml::de::Error| unread(&format!("{key}: {}", e.message()));
            match key.as_str() {
                "tables" => {
                    adopted.strip_prefix = value.try_into::<Tables>().map_err(wrong)?.strip_prefix;
                }
                "partition" => partition = value.try_into().map_err(wrong)?,
                "profile" => {
                    let profile: String = value.try_into().map_err(wrong)?;
                    adopted.profile = Some(if profile.starts_with("https://") {
                        profile
                    } else {
                        joined(folder, &profile).display().to_string()
                    });
                }
                "libraries" => {
                    for source in value.try_into::<Vec<String>>().map_err(wrong)? {
                        let package = source.contains('#')
                            || source.contains("://")
                            || source.ends_with(".tgz");
                        if package {
                            adopted.unused.push(format!("the package {source}"));
                        } else {
                            adopted.libraries.push(sources_of(joined(folder, &source)));
                        }
                    }
                }
                "tiles" => {
                    adopted.tiles = Some(value.try_into::<Tiles>().map_err(wrong)?.countries);
                }
                "push" => {
                    let push: Push = value.try_into().map_err(wrong)?;
                    let others = push.others();
                    if !others.is_empty() {
                        let others = others.join(", ");
                        adopted.unused.push(format!("the upload of {others}"));
                    }
                    adopted.push = Some(push);
                }
                // The form has its own.
                "data" | "views" | "server" | "source" | "database" | "catalog" => {}
                "hooks" => adopted.unused.push("its hooks, which run scripts".into()),
                _ => adopted.unused.push(format!("[{key}]")),
            }
        }
        let column = partition.column.unwrap_or_else(|| COLUMN.into());
        adopted.partition = Some((column, partition.lookup));
        Ok(adopted)
    }

    /// The profile, when it is a file on this Mac.
    pub fn profile_file(&self) -> Option<&Path> {
        let profile = self.profile.as_deref();
        profile
            .filter(|p| !p.starts_with("https://"))
            .map(Path::new)
    }

    /// What a warehouse takes from it, in a sentence.
    pub fn about(&self) -> String {
        let mut parts = Vec::new();
        if !self.strip_prefix.is_empty() {
            parts.push(format!(
                "table names without {}",
                self.strip_prefix.join(", ")
            ));
        }
        if let Some((column, _)) = &self.partition {
            parts.push(format!("tables split by {column}"));
        }
        if let Some(profile) = &self.profile {
            let name = profile.rsplit('/').next().unwrap_or(profile);
            parts.push(format!("the profile {name}"));
        }
        match self.tiles.as_deref() {
            Some([]) => parts.push("map tiles".into()),
            Some(countries) => parts.push(format!("map tiles of {}", countries.join(", "))),
            None => {}
        }
        if let Some(push) = &self.push {
            parts.push(format!("the bucket {}", push.bucket));
        }
        let mut about = format!("Used: {}.", parts.join(", "));
        if !self.unused.is_empty() {
            about += &format!(" Not used: {}.", self.unused.join(", "));
        }
        about
    }

    /// The table a view or a query makes in the warehouse.
    pub fn table(&self, name: &str) -> String {
        warehouse_table(name, &self.strip_prefix)
    }
}

/// The table a view or a query makes, without the first of the prefixes that
/// it has.
pub fn warehouse_table(name: &str, strip_prefix: &[String]) -> String {
    let table = table_name(name);
    let short = strip_prefix
        .iter()
        .find_map(|prefix| table.strip_prefix(prefix.as_str()))
        .filter(|short| !short.is_empty());
    short.map(str::to_string).unwrap_or(table)
}

/// The prefixes the tables in a warehouse were named without, from its config.
pub fn prefixes_in(config: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let file: toml::Table = toml::from_str(&text).unwrap_or_default();
    let tables = file.get("tables").cloned();
    let tables = tables.and_then(|tables| tables.try_into::<Tables>().ok());
    tables.map(|tables| tables.strip_prefix).unwrap_or_default()
}

/// `path` as it is from `folder`, without the `..` of one that is there.
fn joined(folder: &Path, path: &str) -> PathBuf {
    let mut joined = folder.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir if joined.file_name().is_some() => {
                joined.pop();
            }
            Component::CurDir => {}
            part => joined.push(part),
        }
    }
    joined
}

/// The folder that `folder` is built from, when that is the one it is in, as
/// `analytics` is for `analytics/build`.
fn sources_of(folder: PathBuf) -> PathBuf {
    match folder.parent() {
        Some(parent) if has_sources(parent) => parent.to_path_buf(),
        _ => folder,
    }
}

fn files(folder: &Path, kind: &str) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == kind) {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn has_sources(folder: &Path) -> bool {
    let sql = files(folder, "sql").unwrap_or_default();
    sql.iter().any(|file| file.with_extension("toml").is_file())
}

/// One of the Libraries in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Library {
    name: String,
    url: String,
    /// Its result is a table. Else it is a SQLView, which others read.
    query: bool,
    /// The urls of what it reads, without a version.
    reads: Vec<String>,
}

fn without_version(url: &str) -> String {
    url.split('|').next().unwrap_or(url).to_string()
}

/// The Libraries in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Libraries {
    /// They are `.sql` files, which have to be built.
    pub sources: bool,
    all: Vec<Library>,
}

/// The names of a view's columns.
pub fn columns(view: &Value) -> BTreeSet<&str> {
    let list = |key: &str| view[key].as_array().into_iter().flatten();
    let own = list("column").filter_map(|column| column["name"].as_str());
    let inner = list("select").chain(list("unionAll")).flat_map(columns);
    own.chain(inner).collect()
}

impl Libraries {
    pub fn read(folder: &Path) -> Result<Libraries, String> {
        let unread = |e: std::io::Error| format!("Could not read {}: {e}", folder.display());
        let sources = has_sources(folder);
        let mut all = Vec::new();
        if sources {
            for sql in files(folder, "sql").map_err(unread)? {
                let about = sql.with_extension("toml");
                // One without is another dialect of a file that has one.
                if about.is_file() {
                    all.push(from_toml(&about)?);
                }
            }
        } else {
            for file in files(folder, "json").map_err(unread)? {
                let text = std::fs::read(&file).map_err(unread)?;
                all.extend(serde_json::from_slice(&text).ok().and_then(from_json));
            }
        }
        if all.is_empty() {
            return Err(format!(
                "{} has no SQL on FHIR Libraries: .sql files with a .toml file beside each, or \
                 Library JSON.",
                folder.display()
            ));
        }
        Ok(Libraries { sources, all })
    }

    /// The names of those whose results are tables.
    pub fn queries(&self) -> impl Iterator<Item = &str> {
        let queries = self.all.iter().filter(|library| library.query);
        queries.map(|library| library.name.as_str())
    }

    /// The urls they read that none of them has, but for the hierarchy.
    fn reads(&self) -> BTreeSet<&str> {
        let own: BTreeSet<&str> = self.all.iter().map(|l| l.url.as_str()).collect();
        let reads = self.all.iter().flat_map(|l| &l.reads).map(String::as_str);
        reads
            .filter(|url| !own.contains(url) && *url != HIERARCHY_URL)
            .collect()
    }

    pub fn hierarchy(&self) -> bool {
        let mut reads = self.all.iter().flat_map(|library| &library.reads);
        reads.any(|url| url == HIERARCHY_URL)
    }

    /// The names of the views they read, and the urls that no view has.
    pub fn views(&self, views: &[View]) -> (Vec<String>, Vec<String>) {
        let mut names = Vec::new();
        let mut missing = Vec::new();
        for url in self.reads() {
            match views.iter().find(|v| url_of(v).as_deref() == Some(url)) {
                Some(view) => names.push(view.name.clone()),
                None => missing.push(url.to_string()),
            }
        }
        (names, missing)
    }
}

fn from_toml(path: &Path) -> Result<Library, String> {
    #[derive(Deserialize)]
    struct About {
        name: String,
        url: String,
        kind: String,
        #[serde(default)]
        depends_on: Vec<Input>,
    }
    #[derive(Deserialize)]
    struct Input {
        resource: String,
    }
    let unread = |why: &str| format!("Could not read {}: {why}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| unread(&e.to_string()))?;
    let about: About = toml::from_str(&text).map_err(|e| unread(e.message()))?;
    let reads = about.depends_on.iter();
    Ok(Library {
        name: about.name,
        url: about.url,
        query: about.kind == "SQLQuery",
        reads: reads
            .map(|input| without_version(&input.resource))
            .collect(),
    })
}

fn from_json(json: Value) -> Option<Library> {
    if json["resourceType"] != "Library" {
        return None;
    }
    let profiles = json["meta"]["profile"].as_array().into_iter().flatten();
    let is = |kind: &str| {
        let mut profiles = profiles.clone().filter_map(Value::as_str);
        profiles.any(|url| without_version(url).ends_with(kind))
    };
    let query = is("/sql-on-fhir/StructureDefinition/SQLQuery");
    if !query && !is("/sql-on-fhir/StructureDefinition/SQLView") {
        return None;
    }
    let related = json["relatedArtifact"].as_array().into_iter().flatten();
    let reads = related
        .filter(|related| related["type"] == "depends-on")
        .filter_map(|related| related["resource"].as_str())
        .map(without_version);
    Some(Library {
        name: json["name"].as_str()?.to_string(),
        url: json["url"].as_str()?.to_string(),
        query,
        reads: reads.collect(),
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::views::starters;

    /// A folder with a config, a profile and a Library of the included view
    /// Immunizations. Gives the config's path.
    pub fn repository(folder: &Path) -> PathBuf {
        let views = starters();
        let shots = views.iter().find(|v| v.name == "Immunizations");
        let shots = shots.and_then(url_of).unwrap();
        let config = folder.join("warehouse/fhir-pipes.toml");
        for (path, text) in [
            (
                "warehouse/fhir-pipes.toml",
                r#"
                data = "../data"
                views = "../views"
                profile = "../profile.toml"
                libraries = ["../analytics/build", "example.analytics#0.1.0"]
                [server]
                base = "https://fhir.example.org"
                [tables]
                strip_prefix = ["main_"]
                [[partition.lookup]]
                key = "location_id"
                table = "locations"
                table_key = "id"
                [[partition.lookup]]
                key = "campaign_id"
                table = "campaign_calendar"
                [tiles]
                countries = ["NGA", "SLE"]
                [push]
                remote = "r2"
                bucket = "maps"
                path = "clinic"
                files = ["manifest.json", "catalog.json"]
                exclude = ["*.tmp"]
                [[hooks]]
                name = "alert"
                run = ["true"]
                "#,
            ),
            ("profile.toml", "name = \"test\"\n[location]\n"),
            ("analytics/MainShots.sql", "SELECT id FROM shots"),
            (
                "analytics/MainShots.toml",
                &format!(
                    r#"
                    url = "https://example.org/Library/MainShots"
                    name = "MainShots"
                    status = "draft"
                    kind = "SQLQuery"
                    [[depends_on]]
                    label = "shots"
                    resource = "{shots}"
                    [[depends_on]]
                    label = "hierarchy"
                    resource = "{HIERARCHY_URL}"
                    "#
                ),
            ),
        ] {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        config
    }

    #[test]
    fn a_config_gives_its_names_partition_profile_and_libraries() {
        let dir = tempfile::tempdir().unwrap();
        let config = repository(dir.path());
        let adopted = Adopted::read(&config).unwrap();
        assert_eq!(adopted.table("MainShots"), "shots");
        assert_eq!(adopted.table("Shots"), "shots");
        let (column, rules) = adopted.partition.clone().unwrap();
        assert_eq!((column.as_str(), rules.len()), ("country", 2));
        assert!(adopted.profile_file().unwrap().is_file());
        assert_eq!(adopted.libraries, [dir.path().join("analytics")]);
        let about = adopted.about();
        for part in [
            "without main_",
            "country",
            "map tiles of NGA, SLE",
            "the bucket maps",
            "the upload of catalog.json",
            "hooks",
            "example.analytics",
        ] {
            assert!(about.contains(part), "{about}");
        }

        let push = adopted.push.unwrap();
        assert!(!push.only_locations());
        let dirs = |dirs: &[&str]| Push {
            dirs: dirs.iter().map(ToString::to_string).collect(),
            ..push.clone()
        };
        assert!(dirs(&["parquet/locations", "tiles/"]).only_locations());
        assert!(!dirs(&["parquet", "tiles"]).only_locations());

        let profile = Adopted::read(&dir.path().join("profile.toml")).unwrap();
        assert!(profile.profile.is_some() && profile.partition.is_none());
        let other = dir.path().join("other.toml");
        std::fs::write(&other, "a = 1").unwrap();
        assert!(
            Adopted::read(&other)
                .unwrap_err()
                .contains("not a fhir-pipes.toml")
        );
    }

    #[test]
    fn libraries_say_what_they_read_and_make() {
        let dir = tempfile::tempdir().unwrap();
        repository(dir.path());
        let libraries = Libraries::read(&dir.path().join("analytics")).unwrap();
        assert!(libraries.sources && libraries.hierarchy());
        assert_eq!(libraries.queries().collect::<Vec<_>>(), ["MainShots"]);
        let (names, missing) = libraries.views(&starters());
        assert_eq!((names, missing), (vec!["Immunizations".into()], vec![]));
        assert_eq!(libraries.views(&[]).1.len(), 1);

        // As `fhir-pipes libraries build` writes them.
        let built = dir.path().join("built");
        std::fs::create_dir(&built).unwrap();
        assert!(
            Libraries::read(&built)
                .unwrap_err()
                .contains("has no SQL on FHIR")
        );
        let json = r#"{"resourceType": "Library", "url": "https://example.org/L", "name": "L",
            "meta": {"profile":
                ["http://hl7.org/fhir/uv/sql-on-fhir/StructureDefinition/SQLQuery"]},
            "relatedArtifact": [{"type": "depends-on", "label": "v", "resource": "https://x/V|2"}]}"#;
        std::fs::write(built.join("Library-L.json"), json).unwrap();
        let libraries = Libraries::read(&built).unwrap();
        assert!(!libraries.sources && !libraries.hierarchy());
        assert_eq!(libraries.views(&starters()).1, ["https://x/V"]);
    }
}
