// ABOUTME: Value sets and concept maps of the linked guides, made into tables that queries join to the views' tables.
// ABOUTME: `codes` in the settings folder has a Parquet file for each, its rows as SQL, and codes.json with what they are.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::guides::{self, Guide};
use crate::package;
use crate::process::{Call, Outcome};
use crate::queries::{Saved, Table, check_name, names_in, quoted, without_semicolon};
use crate::settings;
use crate::trial::{end, start};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    ValueSet,
    ConceptMap,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::ValueSet => "Value set",
            Kind::ConceptMap => "Concept map",
        }
    }

    /// The columns that `fhir-pipes terminology` writes, with their types.
    fn columns(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Kind::ValueSet => &[
                ("system", "VARCHAR"),
                ("version", "VARCHAR"),
                ("code", "VARCHAR"),
                ("display", "VARCHAR"),
                ("inactive", "BOOLEAN"),
            ],
            Kind::ConceptMap => &[
                ("source_system", "VARCHAR"),
                ("source_version", "VARCHAR"),
                ("source_code", "VARCHAR"),
                ("source_display", "VARCHAR"),
                ("target_system", "VARCHAR"),
                ("target_version", "VARCHAR"),
                ("target_code", "VARCHAR"),
                ("target_display", "VARCHAR"),
                ("relationship", "VARCHAR"),
            ],
        }
    }
}

/// A value set or a concept map in a linked guide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Codes {
    pub kind: Kind,
    pub url: String,
    pub name: String,
    pub title: String,
    /// Its own version, or empty.
    pub version: String,
    /// The guide it is from, with the guide's version.
    pub guide: String,
}

impl Codes {
    pub fn table(&self) -> String {
        named(&self.name)
    }

    fn read(value: &Value, guide: &Guide) -> Option<Codes> {
        let text = |field: &str| value[field].as_str().unwrap_or_default().to_string();
        let kind = match value["resourceType"].as_str()? {
            "ValueSet" => Kind::ValueSet,
            "ConceptMap" => Kind::ConceptMap,
            _ => return None,
        };
        let name = text("name");
        // It is the name of a file and of a table.
        check_name(&name).ok()?;
        let codes = Codes {
            kind,
            url: text("url"),
            title: match text("title") {
                title if title.is_empty() => name.clone(),
                title => title,
            },
            name,
            version: text("version"),
            guide: guide.label(),
        };
        (!codes.url.is_empty()).then_some(codes)
    }
}

/// The table of codes called `name`: `icr_not_done_reason_vs` for
/// `ICRNotDoneReasonVS`. These names have more capitals in a row than the
/// names of views, whose tables `fhir-pipes` names.
fn named(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut table = String::new();
    for (i, c) in letters.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| letters[i]);
        let in_word = before.is_some_and(|b| b.is_ascii_uppercase())
            && !letters.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if c.is_ascii_uppercase() && before.is_some_and(|b| b != '_') && !in_word {
            table.push('_');
        }
        table.push(c.to_ascii_lowercase());
    }
    table
}

/// One that is a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    #[serde(flatten)]
    pub codes: Codes,
    pub rows: u64,
}

/// What `codes.json` has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    codes: Vec<Added>,
}

/// The value sets and concept maps that the linked guides have, by title.
pub fn offered(settings: &Path) -> Vec<Codes> {
    let mut offered = Vec::new();
    for guide in guides::linked(settings).0 {
        let files = std::fs::read_dir(guide.folder(settings));
        for file in files.into_iter().flatten().flatten() {
            // As the tools that build guides name them. A guide can have
            // thousands of files.
            let name = file.file_name().to_string_lossy().to_lowercase();
            let named = name.starts_with("valueset") || name.starts_with("conceptmap");
            if !named || !name.ends_with(".json") {
                continue;
            }
            let value = std::fs::read(file.path())
                .ok()
                .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
            offered.extend(value.and_then(|value| Codes::read(&value, &guide)));
        }
    }
    offered.sort_by_key(|codes| (codes.title.to_lowercase(), codes.url.clone()));
    offered
}

/// The folder of the tables.
fn folder(settings: &Path) -> PathBuf {
    settings.join("codes")
}

fn list(settings: &Path) -> PathBuf {
    folder(settings).join("codes.json")
}

/// The ones that are tables, by table.
pub fn added(settings: &Path) -> Result<Vec<Added>, String> {
    let kept: Kept = settings::read(&list(settings))?;
    let mut added = kept.codes;
    added.retain(|a| check_name(&a.codes.name).is_ok());
    added.sort_by_key(|a| a.codes.table());
    Ok(added)
}

/// The tables as queries see them, and the folder they are in when there are
/// any.
pub fn tables(settings: &Path) -> (Option<PathBuf>, Vec<Table>) {
    let folder = folder(settings);
    // The page that lists them says why when they cannot be read.
    let mut added = added(settings).unwrap_or_default();
    added.retain(|a| {
        folder
            .join(format!("{}.parquet", a.codes.table()))
            .is_file()
    });
    let tables: Vec<Table> = added
        .into_iter()
        .map(|a| Table {
            name: a.codes.table(),
            rows: Some(a.rows),
            columns: a
                .codes
                .kind
                .columns()
                .iter()
                .map(|(name, ty)| (name.to_string(), ty.to_string()))
                .collect(),
        })
        .collect();
    ((!tables.is_empty()).then_some(folder), tables)
}

/// Makes the table of `codes`, in place of an earlier one of it. It can
/// download a package, so it is for a background thread.
pub async fn add(program: PathBuf, settings: PathBuf, codes: Codes) -> Result<Added, String> {
    let taken = |added: &[Added]| {
        let other = added
            .iter()
            .find(|a| a.codes.table() == codes.table() && a.codes.url != codes.url)?;
        Some(format!(
            "{} is already the table {}. Remove it first.",
            other.codes.title,
            codes.table()
        ))
    };
    if let Some(why) = taken(&added(&settings)?) {
        return Err(why);
    }
    let mut guides = guides::linked(&settings).0.into_iter();
    let guide = guides
        .find(|guide| guide.label() == codes.guide)
        .ok_or("Its guide is not linked any more.")?;
    let unmade = |e: std::io::Error| format!("Could not make the table: {e}");
    let folder = folder(&settings);
    settings::make_private_dir(&folder).map_err(unmade)?;
    let new = tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(&folder)
        .map_err(unmade)?;

    let of_guide = guide.folder(&settings);
    let mut packages = vec![OsString::from(&of_guide)];
    let mut found = write(&program, &codes, &packages, new.path()).await;
    if found.is_err() {
        // Most need no other package, and reading those takes a while. The
        // code systems of HL7 are tried before FHIR's own: with both there
        // can be two versions of one.
        for (name, version) in builds_on(&of_guide) {
            packages.push(package_of(&settings, &name, &version)?.into());
            found = write(&program, &codes, &packages, new.path()).await;
            if found.is_ok() {
                break;
            }
        }
    }
    let rows = found.map_err(|why| without_advice(&why))?;
    let table = codes.table();
    for kind in ["parquet", "sql"] {
        let name = format!("{table}.{kind}");
        std::fs::rename(new.path().join(kind), folder.join(name)).map_err(unmade)?;
    }
    let new = Added { codes, rows };
    let put = new.clone();
    settings::update(&list(&settings), move |kept: &mut Kept| {
        settings::put(&mut kept.codes, put.clone(), |a| {
            a.codes.table() == put.codes.table()
        });
        Ok(())
    })?;
    Ok(new)
}

/// Why a table could not be made, without the advice to add a package, which
/// is for the command line.
fn without_advice(why: &str) -> String {
    match why.split_once(". Add the package") {
        Some((why, _)) => format!("{why}. It cannot be a table here."),
        None => why.to_string(),
    }
}

/// Removes the table.
pub fn remove(settings: &Path, table: &str) -> Result<(), String> {
    settings::update(&list(settings), |kept: &mut Kept| {
        kept.codes.retain(|a| a.codes.table() != table);
        Ok(())
    })?;
    for kind in ["parquet", "sql"] {
        let file = folder(settings).join(format!("{table}.{kind}"));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("Could not delete {}: {e}", file.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Writes the rows into `folder`, as `parquet` and as `sql`. Gives how many
/// there are.
async fn write(
    program: &Path,
    codes: &Codes,
    packages: &[OsString],
    folder: &Path,
) -> Result<u64, String> {
    let url = match codes.version.as_str() {
        "" => codes.url.clone(),
        version => format!("{}|{version}", codes.url),
    };
    let call = |rest: [OsString; 4]| {
        let kind = match codes.kind {
            Kind::ValueSet => "valueset",
            Kind::ConceptMap => "conceptmap",
        };
        let mut args: Vec<OsString> = vec!["terminology".into(), kind.into(), url.clone().into()];
        for package in packages {
            args.extend(["--package".into(), package.clone()]);
        }
        args.extend(rest);
        Call::new(args, Vec::new())
    };
    let out = |kind: &str| OsString::from(folder.join(kind));
    for format in ["ndjson", "parquet"] {
        let call = call([
            "--output".into(),
            format.into(),
            "--out".into(),
            out(format),
        ]);
        let ended = end(start(program, call)?).await;
        if ended.outcome != Outcome::Succeeded {
            return Err(ended.why());
        }
    }
    let unread = |e: String| format!("Could not read the codes: {e}");
    let lines = std::fs::read_to_string(out("ndjson")).map_err(|e| unread(e.to_string()))?;
    let mut rows = Vec::new();
    for line in lines.lines() {
        let row: Value = serde_json::from_str(line).map_err(|e| unread(e.to_string()))?;
        rows.push(row);
    }
    settings::write_text(&folder.join("sql"), &as_sql(codes.kind, &rows))?;
    Ok(rows.len() as u64)
}

/// A query that gives the rows without reading a file.
fn as_sql(kind: Kind, rows: &[Value]) -> String {
    let columns = kind.columns();
    let text = |value: &Value| match value {
        Value::Null => "NULL".to_string(),
        Value::String(text) => format!("'{}'", text.replace('\'', "''")),
        other => other.to_string(),
    };
    let row = |row: &Value| {
        let values: Vec<String> = columns.iter().map(|(name, _)| text(&row[*name])).collect();
        format!("({})", values.join(", "))
    };
    let (values, only) = match rows {
        [] => (row(&Value::Null), " WHERE false"),
        rows => (rows.iter().map(row).collect::<Vec<_>>().join(",\n"), ""),
    };
    let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
    let typed: Vec<String> = columns
        .iter()
        .map(|(name, ty)| format!("CAST({name} AS {ty}) AS {name}"))
        .collect();
    format!(
        "SELECT {} FROM (VALUES\n{}\n) AS codes({}){only}",
        typed.join(", "),
        values,
        names.join(", ")
    )
}

/// The packages with code systems that the guide in `folder` builds on, and
/// their versions, in the order to try them.
fn builds_on(folder: &Path) -> Vec<(String, String)> {
    #[derive(Default, Deserialize)]
    struct About {
        #[serde(default)]
        dependencies: BTreeMap<String, String>,
    }
    let about: About = settings::read(&folder.join("package.json")).unwrap_or_default();
    let mut found: Vec<(String, String)> = about
        .dependencies
        .into_iter()
        .filter(|(name, version)| {
            let known = name.starts_with("hl7.terminology")
                || (name.starts_with("hl7.fhir.r") && name.ends_with(".core"));
            known && package::is_package_name(name) && package::is_package_name(version)
        })
        .collect();
    found.sort_by_key(|(name, _)| !name.starts_with("hl7.terminology"));
    found
}

/// The folder of a package. It is downloaded once, unless the FHIR tools on
/// this Mac have it already.
fn package_of(settings: &Path, name: &str, version: &str) -> Result<PathBuf, String> {
    let label = format!("{name}#{version}");
    let of_tools = settings::home().join(".fhir/packages").join(&label);
    let packages = settings.join("packages");
    let own = packages.join(&label);
    let known = [&of_tools, &own].map(|folder| folder.join("package"));
    if let Some(known) = known.into_iter().find(|p| p.join("package.json").is_file()) {
        return Ok(known);
    }
    let failed = |e: std::io::Error| format!("Could not keep the package {label}: {e}");
    settings::make_private_dir(&packages).map_err(failed)?;
    let new = tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(&packages);
    let new = new.map_err(failed)?;
    package::get(&label, new.path(), |_| false)?;
    std::fs::rename(new.path(), &own).map_err(failed)?;
    Ok(own.join("package"))
}

/// The most SQL that the codes add to a query of a warehouse, which gives it
/// to DuckDB in a command's arguments.
const LARGEST: usize = 400_000;

/// `query` with the rows of the codes that it reads in its SQL. A refresh
/// reads no tables but the warehouse's own.
pub fn with_rows(settings: &Path, query: Saved) -> Result<Saved, String> {
    let read = names_in(&query.sql);
    let mut parts = Vec::new();
    for table in tables(settings).1 {
        if read.contains(&table.name) {
            let file = folder(settings).join(format!("{}.sql", table.name));
            let rows = std::fs::read_to_string(&file)
                .map_err(|e| format!("Could not read {}: {e}", file.display()))?;
            parts.push(format!("{} AS (\n{rows}\n)", quoted(&table.name)));
        }
    }
    if parts.is_empty() {
        return Ok(query);
    }
    let codes = parts.join(",\n");
    if codes.len() > LARGEST {
        return Err(format!(
            "The query {} reads too many codes to be kept in a warehouse. Leave it out, or use a \
             smaller value set.",
            query.name()
        ));
    }
    // The query can end in a comment.
    let sql = format!(
        "WITH {codes}\nSELECT * FROM (\n{}\n)\n",
        without_semicolon(&query.sql)
    );
    Ok(Saved { sql, ..query })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::package::packed;
    use crate::queries;
    use serde_json::json;

    fn value_set(name: &str, include: Value) -> String {
        json!({
            "resourceType": "ValueSet", "url": format!("https://example.org/{name}"),
            "version": "1.0", "name": name, "title": format!("The {name}"), "status": "active",
            "compose": {"include": [include]}
        })
        .to_string()
    }

    /// Links a guide with a value set, one that needs a code system it does
    /// not have, and a file that is not either.
    pub fn link(settings: &Path, version: &str, codes: &[&str]) {
        let about = json!({
            "name": "org.example.guide", "version": version, "title": "An Example",
            "canonical": "https://example.org"
        });
        let concept: Vec<Value> = codes
            .iter()
            .map(|code| json!({"code": code, "display": format!("{code}'s")}))
            .collect();
        let listed = json!({"system": "https://example.org/reasons", "concept": concept});
        let bytes = packed(&[
            ("package.json", about.to_string()),
            ("ValueSet-reasons.json", value_set("ReasonVS", listed)),
            (
                "ValueSet-all.json",
                value_set("AllOfIt", json!({"system": "http://snomed.info/sct"})),
            ),
            ("ValueSet-bad.json", value_set("no table's", json!({}))),
            (
                "Patient-1.json",
                json!({"resourceType": "Patient"}).to_string(),
            ),
        ]);
        let file = settings.join("package.tgz");
        std::fs::write(&file, bytes).unwrap();
        let guide = Guide::fetch(settings, &file.display().to_string()).unwrap();
        guide.save(settings).unwrap();
    }

    #[test]
    fn a_guides_codes_become_a_table() {
        let dir = tempfile::tempdir().unwrap();
        link(dir.path(), "1", &["a", "b"]);
        let offered = offered(dir.path());
        let names: Vec<_> = offered.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["AllOfIt", "ReasonVS"]);
        assert_eq!(offered[1].guide, "org.example.guide 1");
        assert_eq!(tables(dir.path()), (None, Vec::new()));

        // The real program is only there when it is named.
        let Some(program) = std::env::var_os("FHIR_PIPES_BIN").map(PathBuf::from) else {
            return;
        };
        let add = |codes: &Codes| {
            let made = add(program.clone(), dir.path().into(), codes.clone());
            gpui_kit::block_on(made)
        };
        let why = add(&offered[0]).unwrap_err();
        assert!(
            why.contains("snomed.info") && why.ends_with("cannot be a table here."),
            "{why}"
        );
        assert_eq!(add(&offered[1]).unwrap().rows, 2);
        let (folder, made) = tables(dir.path());
        assert_eq!(
            (made[0].name.as_str(), made[0].rows),
            ("reason_vs", Some(2))
        );

        let folders = [folder.unwrap()];
        let run = |sql: &str| gpui_kit::block_on(queries::run(&program, &folders, sql, 9));
        // The columns are those that are listed for it.
        let found = run("FROM reason_vs").unwrap();
        assert_eq!(found.columns, made[0].columns);
        assert_eq!(found.rows[0][3], "a's");
        // The rows as SQL are the same, without the table.
        let query = Saved {
            path: "/q/Reasons.sql".into(),
            sql: "SELECT * FROM reason_vs ORDER BY code; -- all".into(),
        };
        let sql = with_rows(dir.path(), query.clone()).unwrap().sql;
        let other = tempfile::tempdir().unwrap();
        let file = folders[0].join("reason_vs.parquet");
        std::fs::copy(file, other.path().join("t.parquet")).unwrap();
        let elsewhere = [other.path().to_path_buf()];
        let same = gpui_kit::block_on(queries::run(&program, &elsewhere, &sql, 9)).unwrap();
        assert_eq!((same.columns, same.rows), (found.columns, found.rows));

        // A newer guide is offered, and takes its place.
        link(dir.path(), "2", &["a", "b", "c"]);
        let newer = super::offered(dir.path()).remove(1);
        assert_ne!(newer, added(dir.path()).unwrap()[0].codes);
        assert!(
            add(&offered[1])
                .unwrap_err()
                .contains("not linked any more")
        );
        assert_eq!(add(&newer).unwrap().rows, 3);
        assert_eq!(added(dir.path()).unwrap().len(), 1);

        remove(dir.path(), "reason_vs").unwrap();
        assert_eq!(tables(dir.path()), (None, Vec::new()));
        assert_eq!(with_rows(dir.path(), query.clone()), Ok(query));
    }

    #[test]
    fn capitals_in_a_row_are_one_word() {
        for (name, table) in [
            ("ICRNotDoneReasonVS", "icr_not_done_reason_vs"),
            ("USCoreGoal", "us_core_goal"),
            ("ReasonToSNOMED", "reason_to_snomed"),
            ("Age5Groups_VS", "age5_groups_vs"),
            ("reasons", "reasons"),
        ] {
            assert_eq!(named(name), table);
        }
    }

    #[test]
    fn no_rows_are_still_a_query() {
        let sql = as_sql(Kind::ConceptMap, &[]);
        assert!(sql.ends_with("relationship) WHERE false"), "{sql}");
        assert_eq!(sql.matches("NULL").count(), 9);
    }

    #[test]
    fn code_systems_of_hl7_come_before_those_of_fhir() {
        let dir = tempfile::tempdir().unwrap();
        let about = json!({"dependencies": {
            "hl7.fhir.r4.core": "4.0.1", "hl7.terminology.r4": "7.5.0",
            "hl7.fhir.uv.sdc": "4.0.0", "hl7.terminology.r5": "../x"
        }});
        std::fs::write(dir.path().join("package.json"), about.to_string()).unwrap();
        let names: Vec<_> = builds_on(dir.path()).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["hl7.terminology.r4", "hl7.fhir.r4.core"]);
    }
}
