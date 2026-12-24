// ABOUTME: Boundary (GeoJSON) and site (CSV) files that become Locations: what is in them, and the commands that turn them into FHIR.
// ABOUTME: Both commands write to a private folder first; only a whole result reaches the output folder.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::TempDir;

use crate::process::Call;
use crate::source_import::WRITTEN;
use crate::sources::path_option;

/// The profile that is used when none was chosen.
const ICR: &str = include_str!("../../../examples/profiles/icr.toml");

/// One level of the boundaries' hierarchy, below the country.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Level {
    /// The property with the names of its units.
    pub name: String,
    /// The property with their codes, if there is one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    /// The column of the sites file with the name of a site's unit.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub site: String,
}

/// The columns of the sites file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Columns {
    pub id: String,
    pub name: String,
    pub latitude: String,
    pub longitude: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    pub boundaries: PathBuf,
    pub country: String,
    pub country_code: String,
    /// The highest first. The boundaries are those of the last.
    pub levels: Vec<Level>,
    /// Also give the units above the last level a boundary.
    pub dissolve: bool,
    /// Empty when there are only boundaries.
    #[serde(skip_serializing_if = "is_empty")]
    pub sites: PathBuf,
    pub site_type: String,
    pub columns: Columns,
    /// Also make an Organization of each site.
    pub organizations: bool,
    /// Empty for the ICR's.
    #[serde(skip_serializing_if = "is_empty")]
    pub profile: PathBuf,
}

fn is_empty(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

impl Default for Places {
    fn default() -> Self {
        Places {
            boundaries: PathBuf::new(),
            country: String::new(),
            country_code: String::new(),
            levels: Vec::new(),
            dissolve: true,
            sites: PathBuf::new(),
            site_type: "facility".into(),
            columns: Columns::default(),
            organizations: true,
            profile: PathBuf::new(),
        }
    }
}

/// A property of the boundaries or a column of the sites.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    /// The first value that is not empty.
    pub example: String,
    pub values: BTreeSet<String>,
}

/// What a file has: its fields, and how many features or rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub fields: Vec<Field>,
    pub count: usize,
}

/// Counts the values of fields.
#[derive(Default)]
struct Seen {
    fields: Vec<(String, String, BTreeSet<String>)>,
    count: usize,
}

impl Seen {
    fn add(&mut self, field: &str, value: String) {
        let at = self.fields.iter().position(|(name, ..)| name == field);
        let at = at.unwrap_or_else(|| {
            let new = (field.to_string(), String::new(), BTreeSet::new());
            self.fields.push(new);
            self.fields.len() - 1
        });
        let (_, example, values) = &mut self.fields[at];
        if value.trim().is_empty() {
            return;
        }
        if example.is_empty() {
            example.clone_from(&value);
        }
        values.insert(value);
    }

    fn found(self) -> Found {
        let fields = self.fields.into_iter();
        Found {
            count: self.count,
            fields: fields
                .map(|(name, example, values)| Field {
                    name,
                    example,
                    values,
                })
                .collect(),
        }
    }
}

fn unread(path: &Path, why: impl std::fmt::Display) -> String {
    format!("Could not read {}: {why}", path.display())
}

/// Reads the properties of a GeoJSON file's features.
pub fn read_boundaries(path: &Path) -> Result<Found, String> {
    #[derive(Deserialize)]
    struct Collection {
        features: Vec<Feature>,
    }
    // The geometry is most of the file, and is not kept.
    #[derive(Deserialize)]
    struct Feature {
        properties: Option<serde_json::Map<String, Value>>,
    }
    let file = std::fs::File::open(path).map_err(|e| unread(path, e))?;
    let read: Collection = serde_json::from_reader(BufReader::new(file))
        .map_err(|e| unread(path, format!("it is not a GeoJSON FeatureCollection ({e})")))?;
    let mut seen = Seen::default();
    for feature in read.features {
        seen.count += 1;
        for (name, value) in feature.properties.unwrap_or_default() {
            match value {
                Value::String(text) => seen.add(&name, text),
                Value::Number(number) => seen.add(&name, number.to_string()),
                Value::Null => seen.add(&name, String::new()),
                // The command takes names and codes from text and numbers.
                _ => {}
            }
        }
    }
    if seen.count == 0 {
        return Err(unread(path, "it has no features"));
    }
    Ok(seen.found())
}

/// Reads the columns of a CSV file.
pub fn read_sites(path: &Path) -> Result<Found, String> {
    let mut rows = csv::ReaderBuilder::new()
        .flexible(true)
        .from_path(path)
        .map_err(|e| unread(path, e))?;
    let headers = rows.byte_headers().map_err(|e| unread(path, e))?.clone();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let names: Vec<String> = headers
        .iter()
        .map(|name| text(name).trim_start_matches('\u{feff}').to_string())
        .collect();
    let mut seen = Seen::default();
    for name in &names {
        seen.add(name, String::new());
    }
    for row in rows.byte_records() {
        let row = row.map_err(|e| unread(path, e))?;
        seen.count += 1;
        for (name, value) in names.iter().zip(row.iter()) {
            seen.add(name, text(value));
        }
    }
    if seen.count == 0 {
        return Err(unread(path, "it has no rows"));
    }
    Ok(seen.found())
}

/// Letters and digits only, in lower case: `ADM1_EN` and `adm1En` are alike.
fn plain(name: &str) -> String {
    let kept = name.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

/// The words for administrative units, the highest first.
const UNITS: [&str; 14] = [
    "region",
    "state",
    "province",
    "governorate",
    "county",
    "department",
    "district",
    "lga",
    "subcounty",
    "subdistrict",
    "chiefdom",
    "commune",
    "ward",
    "parish",
];

/// The levels that the names of the properties point to: numbered ones, as
/// OCHA's and GADM's files have, else the words for units, as GRID3's have.
pub fn guess_levels(found: &Found) -> Vec<Level> {
    let names: Vec<(String, &str)> = found
        .fields
        .iter()
        .filter(|field| !field.values.is_empty())
        .map(|field| (plain(&field.name), field.name.as_str()))
        .collect();
    let first = |wanted: &[String]| {
        let mut wanted = wanted.iter();
        wanted.find_map(|want| names.iter().find(|(name, _)| name == want))
    };
    let level = |name: &[String], code: &[String]| {
        first(name).map(|(_, name)| Level {
            name: name.to_string(),
            code: first(code).map_or(String::new(), |(_, code)| code.to_string()),
            site: String::new(),
        })
    };
    let numbered = (1..=5).map_while(|n| {
        level(
            &[
                format!("adm{n}en"),
                format!("adm{n}name"),
                format!("adm{n}fr"),
                format!("adm{n}pt"),
                format!("adm{n}es"),
                format!("admin{n}name"),
                format!("name{n}"),
            ],
            &[
                format!("adm{n}pcode"),
                format!("admin{n}pcode"),
                format!("adm{n}code"),
                format!("gid{n}"),
            ],
        )
    });
    let numbered: Vec<Level> = numbered.collect();
    if !numbered.is_empty() {
        return numbered;
    }
    let words = UNITS.iter().filter_map(|unit| {
        level(
            &[format!("{unit}name"), unit.to_string()],
            &[format!("{unit}code"), format!("{unit}pcode")],
        )
    });
    words.collect()
}

/// The columns of the sites that their names point to.
pub fn guess_columns(found: &Found) -> Columns {
    let names: Vec<(String, &Field)> = found.fields.iter().map(|f| (plain(&f.name), f)).collect();
    let first = |wanted: &[&str]| {
        let mut wanted = wanted.iter();
        let field = wanted.find_map(|want| names.iter().find(|(name, _)| name == want));
        field.map_or(String::new(), |(_, field)| field.name.clone())
    };
    let mut name = first(&[
        "name",
        "facilityname",
        "sitename",
        "settlementname",
        "schoolname",
    ]);
    if name.is_empty() {
        let any = names.iter().find(|(name, _)| name.ends_with("name"));
        name = any.map_or(String::new(), |(_, field)| field.name.clone());
    }
    // Every site needs an id of its own.
    let ids = [
        "globalid",
        "uuid",
        "id",
        "facilityid",
        "siteid",
        "facilitycode",
        "code",
    ];
    let id = ids.iter().find_map(|want| {
        let mut fields = names.iter();
        fields.find(|(name, field)| name == want && field.values.len() == found.count)
    });
    Columns {
        id: id.map_or(String::new(), |(_, field)| field.name.clone()),
        name,
        latitude: first(&["latitude", "lat", "y"]),
        longitude: first(&["longitude", "lon", "long", "lng", "x"]),
    }
}

/// Fills in the columns of the sites that have the units' names, for levels
/// without one: a column named as the level's property or as the unit in it,
/// else the one whose values are the names of the level's units.
pub fn guess_site_levels(levels: &mut [Level], units: &Found, sites: &Found) {
    for i in 0..levels.len() {
        if !levels[i].site.is_empty() {
            continue;
        }
        let used: Vec<&str> = levels.iter().map(|level| level.site.as_str()).collect();
        let free = || {
            sites
                .fields
                .iter()
                .filter(|f| !used.contains(&f.name.as_str()))
        };
        let property = plain(&levels[i].name);
        let unit = property.strip_suffix("name").unwrap_or(&property);
        let named = free().find(|field| {
            let column = plain(&field.name);
            column == property || column.strip_suffix("name").unwrap_or(&column) == unit
        });
        let names = units.fields.iter().find(|f| f.name == levels[i].name);
        let column = named.or_else(|| {
            let names = plain_values(names?);
            let alike = |field: &Field| {
                let values = plain_values(field);
                let shared = values.intersection(&names).count();
                // Most of the column has to be units; of a district and a
                // county with the same names, the nearer to all of them.
                let most = shared > 0 && shared * 2 >= values.len();
                let all = values.union(&names).count();
                most.then(|| shared as f64 / all as f64)
            };
            let scored = free().filter_map(|field| Some((alike(field)?, field)));
            let best = scored.max_by(|(a, _), (b, _)| a.total_cmp(b));
            best.map(|(_, field)| field)
        });
        levels[i].site = column.map_or(String::new(), |field| field.name.clone());
    }
}

fn plain_values(field: &Field) -> BTreeSet<String> {
    field.values.iter().map(|value| plain(value)).collect()
}

impl Places {
    /// What is wrong with it, if something is.
    pub fn check(&self) -> Result<(), String> {
        if !self.boundaries.is_file() {
            return Err("Choose the GeoJSON file of boundaries.".into());
        }
        if self.country.is_empty() || self.country_code.is_empty() {
            return Err("Enter the country's name and its code, such as SLE.".into());
        }
        if self.country.contains('=') || self.country_code.contains('=') {
            return Err("The country's name and code cannot have a =.".into());
        }
        if self.levels.is_empty() || self.levels.iter().any(|level| level.name.is_empty()) {
            return Err("Choose the property with the names of each level.".into());
        }
        // The command splits on these.
        let properties = self
            .levels
            .iter()
            .flat_map(|level| [&level.name, &level.code]);
        if let Some(name) = properties.into_iter().find(|name| name.contains(':')) {
            return Err(format!(
                "The property {name} cannot be used, because of the colon in its name."
            ));
        }
        if !is_empty(&self.profile) && !self.profile.is_file() {
            return Err("Choose the profile again: its file is not there.".into());
        }
        if is_empty(&self.sites) {
            return Ok(());
        }
        if !self.sites.is_file() {
            return Err("Choose the CSV file of sites, or leave it empty.".into());
        }
        let columns = &self.columns;
        for (column, what) in [
            (&columns.id, "the ids"),
            (&columns.name, "the names"),
            (&columns.latitude, "the latitudes"),
            (&columns.longitude, "the longitudes"),
        ] {
            if column.is_empty() {
                return Err(format!("Choose the column with {what} of the sites."));
            }
        }
        // A level without a column would leave a gap below it.
        let given = self
            .levels
            .iter()
            .take_while(|l| !l.site.is_empty())
            .count();
        if given == 0 || self.levels[given..].iter().any(|l| !l.site.is_empty()) {
            return Err(
                "Choose the column of the sites for the highest level, and for each one down to \
                 the lowest that the file has."
                    .into(),
            );
        }
        if self.site_type.is_empty() {
            return Err("Enter the type of the sites, such as facility.".into());
        }
        Ok(())
    }

    /// The types of resource it makes.
    pub fn writes(&self) -> BTreeSet<String> {
        let mut types = BTreeSet::from(["Location".to_string()]);
        if !is_empty(&self.sites) && self.organizations {
            types.insert("Organization".into());
        }
        types
    }
}

/// The folder an import works in, removed when this is dropped.
pub struct PlacesWork {
    dir: Arc<TempDir>,
    places: Places,
}

/// The name of a level in the commands, which need it only to match the two.
fn level_name(i: usize) -> String {
    format!("level{}", i + 1)
}

fn text_option(name: &str, value: &str) -> OsString {
    format!("{name}={value}").into()
}

impl PlacesWork {
    pub fn new(places: Places) -> Result<PlacesWork, String> {
        places.check()?;
        let failed = |e: std::io::Error| format!("Could not start: {e}");
        let dir = tempfile::tempdir().map_err(failed)?;
        std::fs::write(dir.path().join("icr.toml"), ICR).map_err(failed)?;
        Ok(PlacesWork {
            dir: Arc::new(dir),
            places,
        })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn call(&self, command: &str, mut args: Vec<OsString>, name: &str) -> Call {
        let profile = match is_empty(&self.places.profile) {
            true => self.file("icr.toml"),
            false => self.places.profile.clone(),
        };
        let mut all: Vec<OsString> = vec!["import".into(), command.into()];
        all.push(path_option("--profile", &profile));
        all.append(&mut args);
        all.push(path_option("--out", &self.file(&format!("{name}.ndjson"))));
        all.push(path_option("--report", &self.file(&format!("{name}.json"))));
        Call::new(all, Vec::new()).keeping(&self.dir)
    }

    pub fn boundaries(&self) -> Call {
        let places = &self.places;
        let country = format!("{}={}", places.country, places.country_code);
        let mut args = vec![
            path_option("--in", &places.boundaries),
            text_option("--country", &country),
        ];
        for (i, level) in places.levels.iter().enumerate() {
            let mut spec = format!("{}={}", level_name(i), level.name);
            if !level.code.is_empty() {
                spec += &format!(":{}", level.code);
            }
            args.push(text_option("--level", &spec));
        }
        if places.dissolve {
            args.push("--dissolve-parents".into());
        }
        self.call("location-boundaries", args, "units")
    }

    /// The command for the sites, if there are any. It needs the units that
    /// the first wrote.
    pub fn sites(&self) -> Option<Call> {
        let places = &self.places;
        if is_empty(&places.sites) {
            return None;
        }
        let mut args = vec![
            path_option("--in", &places.sites),
            path_option("--boundaries", &self.file("units.ndjson")),
            text_option("--type", &places.site_type),
            text_option("--id-col", &places.columns.id),
            text_option("--name-col", &places.columns.name),
            text_option("--lat-col", &places.columns.latitude),
            text_option("--lon-col", &places.columns.longitude),
        ];
        for (i, level) in places.levels.iter().enumerate() {
            if !level.site.is_empty() {
                let parent = format!("{}={}", level_name(i), level.site);
                args.push(text_option("--parent", &parent));
            }
        }
        if places.organizations {
            args.push("--paired-org".into());
        }
        Some(self.call("location-sites", args, "sites"))
    }

    /// Writes the resources to `out`, a file for each type, and counts them.
    pub fn publish(&self, out: &Path) -> Result<BTreeMap<String, u64>, String> {
        let failed = |e: std::io::Error| format!("Could not write to {}: {e}", out.display());
        crate::settings::make_private_dir(out).map_err(failed)?;
        let mut files = BTreeMap::new();
        for name in self.places.writes() {
            // In the same folder, so that it can take the place of the last one.
            let file = tempfile::NamedTempFile::new_in(out).map_err(failed)?;
            files.insert(name, (BufWriter::new(file), 0u64));
        }
        // The units first, as every site is part of one.
        for name in ["units.ndjson", "sites.ndjson"] {
            let Ok(file) = std::fs::File::open(self.file(name)) else {
                continue;
            };
            for line in BufReader::new(file).lines() {
                let line = line.map_err(failed)?;
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Resource {
                    resource_type: String,
                }
                let resource: Resource = serde_json::from_str(&line)
                    .map_err(|e| format!("The import wrote a line that is not FHIR: {e}"))?;
                if let Some((file, count)) = files.get_mut(&resource.resource_type) {
                    writeln!(file, "{line}").map_err(failed)?;
                    *count += 1;
                }
            }
        }
        let mut counts = BTreeMap::new();
        for (name, (file, count)) in files {
            let file = file.into_inner().map_err(|e| failed(e.into_error()))?;
            let to = out.join(format!("{name}.ndjson"));
            file.persist(to).map_err(|e| failed(e.error))?;
            counts.insert(name, count);
        }
        // As `import run` does, so that the next import may replace them.
        let files: Vec<String> = counts.keys().map(|name| format!("{name}.ndjson")).collect();
        let written = serde_json::json!({"package": "places", "files": files});
        crate::settings::write_text(&out.join(WRITTEN), &written.to_string())?;
        Ok(counts)
    }

    /// What the two commands could not do, by its kind.
    pub fn issues(&self) -> BTreeMap<String, u64> {
        #[derive(Default, Deserialize)]
        struct Report {
            #[serde(default)]
            counts: BTreeMap<String, u64>,
        }
        let mut issues = BTreeMap::new();
        for name in ["units.json", "sites.json"] {
            let report = std::fs::read(self.file(name)).ok();
            let report = report.and_then(|r| serde_json::from_slice::<Report>(&r).ok());
            for (kind, count) in report.unwrap_or_default().counts {
                *issues.entry(kind).or_default() += count;
            }
        }
        issues
    }
}

/// An issue of the commands, for a person.
pub fn issue_text(kind: &str, count: u64) -> String {
    let n = crate::jobs::thousands(count);
    match kind {
        "parent_unresolved" => format!(
            "{n} sites were not found in every level, and are under the lowest unit that matched"
        ),
        _ => format!("{}: {n}", kind.replace('_', " ")),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::collect;
    use crate::source_import::in_the_way_of;

    /// Two wards and two facilities, one of a ward that is spelled otherwise.
    pub fn files(dir: &Path) -> (PathBuf, PathBuf) {
        let ward = |lga: &str, ward: &str, x: f64| {
            serde_json::json!({"type": "Feature",
                "properties": {"FID": 1, "state": "Bauchi", "statecode": "BA", "lga": lga,
                    "ward_name": ward, "tags": ["a"]},
                "geometry": {"type": "Polygon", "coordinates":
                    [[[x, 6.0], [x + 1.0, 6.0], [x + 1.0, 7.0], [x, 7.0], [x, 6.0]]]}})
        };
        let wards = serde_json::json!({"type": "FeatureCollection",
            "features": [ward("Toro", "Tilde", 3.0), ward("Bogoro", "Bogoro A", 5.0)]});
        let boundaries = dir.join("wards.geojson");
        std::fs::write(&boundaries, wards.to_string()).unwrap();
        let sites = dir.join("clinics.csv");
        let rows = "\u{feff}globalid,facility_name,State,LGA,Ward,latitude,longitude,code\n\
                    c1,Tilde clinic,Bauchi,Toro,Tilde,6.5,3.5,1\n\
                    c2,Other clinic,Bauchi,Bogoro,Bogoro Z,6.5,5.5,1\n";
        std::fs::write(&sites, rows).unwrap();
        (boundaries, sites)
    }

    pub fn places(dir: &Path) -> Places {
        let (boundaries, sites) = files(dir);
        let units = read_boundaries(&boundaries).unwrap();
        let mut levels = guess_levels(&units);
        let found = read_sites(&sites).unwrap();
        guess_site_levels(&mut levels, &units, &found);
        Places {
            columns: guess_columns(&found),
            boundaries,
            sites,
            levels,
            country: "Nigeria".into(),
            country_code: "NGA".into(),
            ..Places::default()
        }
    }

    #[test]
    fn the_files_say_what_is_in_them() {
        let dir = tempfile::tempdir().unwrap();
        let (boundaries, sites) = files(dir.path());
        let found = read_boundaries(&boundaries).unwrap();
        let state = found.fields.iter().find(|f| f.name == "state").unwrap();
        assert_eq!((state.example.as_str(), state.values.len()), ("Bauchi", 1));
        assert!(!found.fields.iter().any(|f| f.name == "tags"));
        assert_eq!(found.count, 2);

        let places = places(dir.path());
        let level = |name: &str, code: &str, site: &str| Level {
            name: name.into(),
            code: code.into(),
            site: site.into(),
        };
        assert_eq!(
            places.levels,
            [
                level("state", "statecode", "State"),
                level("lga", "", "LGA"),
                level("ward_name", "", "Ward"),
            ]
        );
        // `code` has one value for both, so it is not an id.
        assert_eq!(places.columns.id, "globalid");
        assert_eq!(places.columns.name, "facility_name");

        assert!(read_boundaries(&sites).unwrap_err().contains("GeoJSON"));
        std::fs::write(&sites, "a,b\n").unwrap();
        assert!(read_sites(&sites).unwrap_err().contains("no rows"));
    }

    #[test]
    fn numbered_levels_stop_at_the_first_gap() {
        let field = |name: &str| Field {
            name: name.into(),
            example: "x".into(),
            values: BTreeSet::from(["x".into()]),
        };
        let names = [
            "ADM0_EN",
            "ADM1_EN",
            "ADM1_PCODE",
            "ADM2_EN",
            "ADM2_PCODE",
            "ADM4_EN",
            "state",
        ];
        let found = Found {
            fields: names.map(field).into(),
            count: 1,
        };
        let levels = guess_levels(&found);
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[1].code, "ADM2_PCODE");
    }

    #[test]
    fn a_column_is_known_by_the_units_it_names() {
        let field = |name: &str, values: &[&str]| Field {
            name: name.into(),
            example: String::new(),
            values: values.iter().map(|v| v.to_string()).collect(),
        };
        let found = |fields: Vec<Field>| Found { fields, count: 9 };
        let units = found(vec![
            field("adm1_name", &["North", "South"]),
            field("adm2_name", &["Agago", "Abim", "Kole"]),
            field("adm3_name", &["Agago", "Abim", "Kole", "Kole North"]),
        ]);
        let sites = found(vec![
            field("county", &["Agago", "ABIM", "Kole", "Kole-North"]),
            field("district", &["Agago", "Abim", "Kole"]),
            field("name", &["Agago", "Clinic 2", "Clinic 3"]),
            field("region", &["North"]),
        ]);
        let mut levels = guess_levels(&units);
        guess_site_levels(&mut levels, &units, &sites);
        let columns: Vec<&str> = levels.iter().map(|l| l.site.as_str()).collect();
        assert_eq!(columns, ["region", "district", "county"]);
    }

    #[test]
    fn what_is_missing_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let good = places(dir.path());
        good.check().unwrap();
        let wrong = |change: fn(&mut Places)| {
            let mut places = good.clone();
            change(&mut places);
            places.check().unwrap_err()
        };
        assert!(wrong(|p| p.boundaries = PathBuf::new()).contains("GeoJSON"));
        assert!(wrong(|p| p.country_code.clear()).contains("country"));
        assert!(wrong(|p| p.levels[1].name.clear()).contains("each level"));
        assert!(wrong(|p| p.levels[0].code = "a:b".into()).contains("colon"));
        assert!(wrong(|p| p.columns.id.clear()).contains("the ids"));
        assert!(wrong(|p| p.levels[1].site.clear()).contains("highest level"));
        assert!(wrong(|p| p.profile = "/none.toml".into()).contains("profile"));
        // The lowest level may be missing from the sites.
        let mut two = good.clone();
        two.levels[2].site.clear();
        two.check().unwrap();
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one.
    #[test]
    fn the_files_become_locations_and_organizations() {
        let dir = tempfile::tempdir().unwrap();
        let work = PlacesWork::new(places(dir.path())).unwrap();
        let Some(program) = std::env::var_os("FHIR_PIPES_BIN") else {
            eprintln!("skipped: it needs FHIR_PIPES_BIN");
            return;
        };
        for call in [work.boundaries(), work.sites().unwrap()] {
            let (_run, events) = call.start(Path::new(&program)).unwrap();
            let (lines, outcome) = collect(&events);
            assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        }
        let out = dir.path().join("out");
        let counts = work.publish(&out).unwrap();
        // The country, a state, two LGAs, two wards and two clinics.
        assert_eq!((counts["Location"], counts["Organization"]), (8, 2));
        assert_eq!(work.issues()["parent_unresolved"], 1);
        let locations = std::fs::read_to_string(out.join("Location.ndjson")).unwrap();
        assert_eq!(locations.lines().count(), 8);
        assert!(locations.lines().next().unwrap().contains("\"nga\""));
        assert_eq!(in_the_way_of(work.places.writes(), &out), None);
    }
}
