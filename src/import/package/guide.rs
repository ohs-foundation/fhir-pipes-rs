//! `fhir-pipes import pack` and `import unpack`: import packages in the npm
//! package of a FHIR implementation guide.
//!
//! A guide has a package in one of two ways, or in both at once:
//!
//! - a Library with the package's files as attachments, each `title` the
//!   file's path in the package folder, and one of them `import.toml`. This
//!   is what `pack` writes;
//! - the package's parts as resources of the guide: StructureMaps,
//!   ConceptMaps, logical models, ViewDefinitions and SQL Libraries. A
//!   Library with only `import.toml` attached names those it uses. Maps no
//!   such Library uses, and that read a logical model of the guide, are one
//!   more package, named after the guide.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::manifest::{self, Check, Manifest, Source, Step};
use super::plan::Package;
use crate::error::usage;
use crate::library::{SQLQUERY_PROFILE, SQLVIEW_PROFILE};
use crate::mapping::first_source_url;

/// The folders of a package that an attachment can be in.
const FOLDERS: [&str; 5] = ["maps", "models", "views", "libraries", "tests"];

#[derive(clap::Args, Debug)]
pub struct PackArgs {
    /// The package folder: import.toml, models/, maps/, views/, libraries/, tests/
    #[arg(long, value_name = "DIR")]
    pub package: PathBuf,
    /// The Library's canonical URL, such as https://example.org/Library/my-import
    #[arg(long, value_name = "URL")]
    pub url: String,
    /// The Library, JSON, to put with the guide's other resources
    #[arg(long, value_name = "FILE")]
    pub out: PathBuf,
}

#[derive(clap::Args, Debug)]
pub struct UnpackArgs {
    /// The guide: a package.tgz (a path or https URL), an unpacked one, or name#version in the FHIR package cache
    #[arg(long, value_name = "GUIDE")]
    pub guide: String,
    /// Write each import package as a folder of its name in this folder. Without it, they are only listed
    #[arg(long, value_name = "DIR")]
    pub out: Option<PathBuf>,
}

pub fn pack(args: &PackArgs) -> Result<()> {
    let package = Package::load(&args.package)?;
    let manifest = package.manifest.as_ref().ok_or_else(|| {
        usage(anyhow!(
            "{} has no {}; a package in a guide needs one, with at least its name",
            args.package.display(),
            manifest::FILE
        ))
    })?;
    let mut files = Vec::new();
    for file in [manifest::FILE, "README.md"] {
        if args.package.join(file).is_file() {
            files.push(file.to_string());
        }
    }
    for folder in FOLDERS {
        if args.package.join(folder).is_dir() {
            files_in(&args.package, folder, &mut files)?;
        }
    }
    let mut content = Vec::new();
    for file in &files {
        let path = args.package.join(file);
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        content.push(json!({
            "contentType": content_type(file),
            "title": file,
            "data": STANDARD.encode(bytes),
        }));
    }
    let id: String = manifest
        .name
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '.' => c,
            _ => '-',
        })
        .take(64)
        .collect();
    let mut library = json!({
        "resourceType": "Library",
        "id": id,
        "url": args.url,
        "name": manifest.name,
        "status": "active",
        "type": {"coding": [{
            "system": "http://terminology.hl7.org/CodeSystem/library-type",
            "code": "asset-collection",
        }]},
        "content": content,
    });
    if let Some(title) = &manifest.title {
        library["title"] = json!(title);
    }
    let text = serde_json::to_string_pretty(&library)? + "\n";
    std::fs::write(&args.out, text).with_context(|| format!("writing {}", args.out.display()))?;
    println!(
        "Wrote {} ({} files) to {}",
        package.name,
        files.len(),
        args.out.display()
    );
    Ok(())
}

/// The files under `root/folder`, as paths from `root` with `/`, sorted.
/// Hidden ones, such as `.DS_Store`, are left out.
fn files_in(root: &Path, folder: &str, files: &mut Vec<String>) -> Result<()> {
    let dir = root.join(folder);
    let read = || format!("reading {}", dir.display());
    let mut entries = std::fs::read_dir(&dir)
        .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
        .with_context(read)?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| usage(anyhow!("{}: not a UTF-8 name", entry.path().display())))?;
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{folder}/{name}");
        let kind = entry.file_type().with_context(read)?;
        if kind.is_dir() {
            files_in(root, &path, files)?;
        } else if kind.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn content_type(file: &str) -> &'static str {
    match file.rsplit('.').next() {
        Some("toml") => "application/toml",
        Some("md") => "text/markdown",
        Some("map" | "fml") => "text/fhir-mapping",
        Some("sql") => "application/sql",
        Some("json") => "application/fhir+json",
        Some("ndjson") => "application/x-ndjson",
        Some("gz") => "application/gzip",
        _ => "text/plain",
    }
}

/// An import package of a guide: its files by their path in the folder.
struct Found {
    name: String,
    title: Option<String>,
    files: BTreeMap<String, Vec<u8>>,
}

pub fn unpack(args: &UnpackArgs) -> Result<()> {
    let guide = Guide::read(&args.guide)?;
    let packages = guide.packages()?;
    if packages.is_empty() {
        println!("{} has no import packages", guide.name);
    }
    for p in &packages {
        let title = p.title.as_deref().unwrap_or_default();
        println!("{}  {title}", p.name);
    }
    let Some(out) = &args.out else { return Ok(()) };
    for p in &packages {
        let dir = out.join(&p.name);
        super::check_folder("--out", &dir, false)?;
    }
    for p in &packages {
        let dir = out.join(&p.name);
        for (file, bytes) in &p.files {
            let path = dir.join(file);
            let parent = path.parent().unwrap_or(&dir);
            std::fs::create_dir_all(parent)
                .and_then(|()| std::fs::write(&path, bytes))
                .with_context(|| format!("writing {}", path.display()))?;
        }
        // `Package::load` needs both, and a package whose maps read only
        // FHIR types has no models.
        for folder in ["models", "maps"] {
            std::fs::create_dir_all(dir.join(folder))
                .with_context(|| format!("writing {}", dir.display()))?;
        }
    }
    if !packages.is_empty() {
        println!("Wrote {} packages to {}", packages.len(), out.display());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Map,
    ConceptMap,
    /// A logical model.
    Model,
    /// Any other StructureDefinition, such as a profile a map writes.
    Profile,
    View,
    /// A SQLQuery or SQLView Library.
    Sql,
}

/// A resource of the guide that can be a part of a package.
struct Part {
    kind: Kind,
    url: String,
    name: String,
    json: Value,
    /// `json` as text, to find the URLs in it.
    text: String,
}

impl Part {
    fn of(mut json: Value) -> Option<Part> {
        let resource_type = json["resourceType"].as_str()?;
        let profiles = json["meta"]["profile"].as_array();
        let has = |p: &str| profiles.is_some_and(|all| all.iter().any(|x| x == p));
        let kind = match resource_type {
            "StructureMap" => Kind::Map,
            "ConceptMap" => Kind::ConceptMap,
            "StructureDefinition" if json["kind"] == "logical" => Kind::Model,
            "StructureDefinition" => Kind::Profile,
            "Library" if has(SQLQUERY_PROFILE) || has(SQLVIEW_PROFILE) => Kind::Sql,
            // SUSHI writes the URL of the logical model as the type.
            t if t.rsplit('/').next() == Some("ViewDefinition") => {
                json["resourceType"] = json!("ViewDefinition");
                Kind::View
            }
            _ => return None,
        };
        let name = json["name"].as_str().unwrap_or_default().to_string();
        let url = json["url"].as_str().unwrap_or_default().to_string();
        if name.is_empty() && url.is_empty() {
            return None;
        }
        Some(Part {
            kind,
            text: json.to_string(),
            url,
            name,
            json,
        })
    }

    fn is(&self, name: &str) -> bool {
        self.name == name || is_url(&self.url, name)
    }

    /// The record type of a model: the last part of its URL.
    fn record_type(&self) -> Option<&str> {
        (self.kind == Kind::Model).then(|| last(&self.url))
    }

    fn file(&self) -> String {
        let (folder, kind) = match self.kind {
            Kind::Map => ("maps", "StructureMap"),
            Kind::ConceptMap => ("maps", "ConceptMap"),
            Kind::Model => ("models", "StructureDefinition"),
            Kind::Profile => ("maps", "StructureDefinition"),
            Kind::View => ("views", "ViewDefinition"),
            Kind::Sql => ("libraries", "Library"),
        };
        let id = self.json["id"].as_str().unwrap_or(&self.name);
        let id = if id.is_empty() { last(&self.url) } else { id };
        format!("{folder}/{kind}-{}.json", safe(id))
    }
}

fn last(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// `named` is `url`, or `url` with a version.
fn is_url(url: &str, named: &str) -> bool {
    !url.is_empty() && named.split('|').next() == Some(url)
}

/// `text` as the name of a file or folder.
fn safe(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') => c,
            _ => '-',
        })
        .collect();
    match name.trim_start_matches('.') {
        "" => "import".into(),
        name => name.into(),
    }
}

/// `url` is in `text`, and not only as the start of a longer one.
fn mentions(text: &str, url: &str) -> bool {
    let longer = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/');
    !url.is_empty()
        && text
            .match_indices(url)
            .any(|(at, _)| !text[at + url.len()..].starts_with(longer))
}

/// A Library with `import.toml` attached.
struct Attached {
    library: String,
    url: String,
    /// What it says it is made of, for a package with no steps.
    related: Vec<String>,
    files: BTreeMap<String, Vec<u8>>,
}

struct Guide {
    name: String,
    title: Option<String>,
    parts: Vec<Part>,
    attached: Vec<Attached>,
}

impl Guide {
    fn read(spec: &str) -> Result<Guide> {
        let mut found: Vec<(String, Value)> = Vec::new();
        let mut about = Value::Null;
        crate::fhir::package::read_json_files(spec, "--guide", |name, v| {
            let v = unwrapped(v);
            // On Windows a folder's paths have `\\`, and a package's `/`.
            let name = name.replace('\\', "/");
            if v.get("resourceType").is_some() {
                found.push((name, v));
            } else if v["name"].is_string() && last(&name) == "package.json" {
                about = v;
            }
        })
        .map_err(usage)?;
        // In the order of their files, whatever order those were read in, and
        // the guide's examples last: the first of two with one URL is used.
        found.sort_by(|(a, _), (b, _)| {
            let example = |name: &str| name.contains("/example/");
            (example(a), a).cmp(&(example(b), b))
        });
        let mut guide = Guide {
            name: safe(about["name"].as_str().unwrap_or("guide")),
            title: about["title"].as_str().map(str::to_string),
            parts: Vec::new(),
            attached: Vec::new(),
        };
        let mut seen = BTreeSet::new();
        for (file, v) in found {
            if let Some(a) = attached(&file, &v)? {
                if a.url.is_empty() || !guide.attached.iter().any(|b| b.url == a.url) {
                    guide.attached.push(a);
                }
            } else if let Some(part) = Part::of(v) {
                let key = if part.url.is_empty() {
                    part.name.clone()
                } else {
                    part.url.clone()
                };
                if seen.insert((part.kind, key)) {
                    guide.parts.push(part);
                }
            }
        }
        Ok(guide)
    }

    fn packages(&self) -> Result<Vec<Found>> {
        let mut out = Vec::new();
        let mut used: BTreeSet<usize> = BTreeSet::new();
        // Those without steps last: they have the maps no other has.
        let mut open = Vec::new();
        for a in &self.attached {
            let text = String::from_utf8_lossy(&a.files[manifest::FILE]);
            let manifest = match manifest::parse(&text, &a.library) {
                Ok(m) => m,
                Err(e) => {
                    // Written as it is, for `import check` to say it again.
                    eprintln!("warning: {e}");
                    out.push(Found {
                        name: safe(last(&a.url)),
                        title: None,
                        files: a.files.clone(),
                    });
                    continue;
                }
            };
            let mut start = self.named(&manifest);
            start.extend(
                (0..self.parts.len())
                    .filter(|&i| a.related.iter().any(|r| is_url(&self.parts[i].url, r))),
            );
            let has_maps = a.files.keys().any(|f| f.starts_with("maps/"));
            if start.is_empty() && !has_maps {
                open.push((a, manifest));
                continue;
            }
            let (found, parts) = self.package(a, &manifest, start);
            used.extend(parts);
            out.push(found);
        }
        let rest = |used: &BTreeSet<usize>| -> BTreeSet<usize> {
            let free = |i: &usize| !used.contains(i) && self.reads_a_model(&self.parts[*i]);
            (0..self.parts.len()).filter(free).collect()
        };
        let free = rest(&used);
        for (a, manifest) in &open {
            let (found, parts) = self.package(a, manifest, free.clone());
            used.extend(parts);
            out.push(found);
        }
        let free = rest(&used);
        if !free.is_empty() {
            let mut files = BTreeMap::new();
            for i in self.closure(free, String::new(), &files) {
                self.add(i, &mut files);
            }
            let mut text = format!("name = {}\n", toml::Value::from(self.name.as_str()));
            if let Some(title) = &self.title {
                text += &format!("title = {}\n", toml::Value::from(title.as_str()));
            }
            files.insert(manifest::FILE.into(), text.into_bytes());
            out.push(Found {
                name: self.name.clone(),
                title: self.title.clone(),
                files,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(two) = out.windows(2).find(|w| w[0].name == w[1].name) {
            return Err(usage(anyhow!(
                "{} has two import packages named {}; each needs a name of its own",
                self.name,
                two[0].name
            )));
        }
        Ok(out)
    }

    fn package(
        &self,
        a: &Attached,
        manifest: &Manifest,
        start: BTreeSet<usize>,
    ) -> (Found, BTreeSet<usize>) {
        let mut files = a.files.clone();
        let text: String = a
            .files
            .iter()
            .filter(|(f, _)| !f.starts_with("tests/") && f.as_str() != "README.md")
            .map(|(_, bytes)| String::from_utf8_lossy(bytes))
            .collect();
        let parts = self.closure(start, text, &a.files);
        for &i in &parts {
            self.add(i, &mut files);
        }
        let found = Found {
            name: safe(&manifest.name),
            title: manifest.title.clone(),
            files,
        };
        (found, parts)
    }

    fn add(&self, part: usize, files: &mut BTreeMap<String, Vec<u8>>) {
        let part = &self.parts[part];
        let text = serde_json::to_string_pretty(&part.json).unwrap_or_default() + "\n";
        files.insert(part.file(), text.into_bytes());
    }

    /// The parts the steps and data tests of `m` name.
    fn named(&self, m: &Manifest) -> BTreeSet<usize> {
        let mut names: Vec<(Kind, &str)> = Vec::new();
        for step in &m.steps {
            match step {
                Step::Map { map, from, .. } => {
                    names.push((Kind::Map, map));
                    match from {
                        Source::Records(t) => names.push((Kind::Model, t)),
                        Source::Library(l) => names.push((Kind::Sql, l)),
                    }
                }
                Step::Library { library } => names.push((Kind::Sql, library)),
            }
        }
        for test in &m.tests {
            if let Check::Columns { library, .. } = &test.check {
                names.push((Kind::Sql, library));
            }
        }
        let is = |part: &Part| {
            names.iter().any(|(kind, name)| {
                part.kind == *kind
                    && match part.record_type() {
                        Some(t) => t == *name,
                        None => part.is(name),
                    }
            })
        };
        (0..self.parts.len())
            .filter(|&i| is(&self.parts[i]))
            .collect()
    }

    fn reads_a_model(&self, part: &Part) -> bool {
        part.kind == Kind::Map
            && fml_model::from_json(part.json.clone())
                .ok()
                .and_then(|map| first_source_url(&map))
                .is_some_and(|url| {
                    self.parts
                        .iter()
                        .any(|p| p.kind == Kind::Model && is_url(&p.url, &url))
                })
    }

    /// `start`, what the attached files with this `text` use, and all that
    /// those use in turn, without what `files` already has.
    fn closure(
        &self,
        start: BTreeSet<usize>,
        text: String,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> BTreeSet<usize> {
        let have = names_in(files);
        let new = |i: usize| {
            let p = &self.parts[i];
            !have.contains(&(p.kind, p.name.clone())) && !have.contains(&(p.kind, p.url.clone()))
        };
        let mut out = BTreeSet::new();
        let mut next: Vec<usize> = start.into_iter().collect();
        next.extend((0..self.parts.len()).filter(|&i| mentions(&text, &self.parts[i].url)));
        while let Some(i) = next.pop() {
            if !new(i) || !out.insert(i) {
                continue;
            }
            let from = &self.parts[i];
            next.extend((0..self.parts.len()).filter(|&j| uses(from, &self.parts[j])));
        }
        out
    }
}

/// `part` needs `other`.
fn uses(part: &Part, other: &Part) -> bool {
    use Kind::{ConceptMap, Map, Model, Profile, Sql, View};
    let kinds: &[Kind] = match part.kind {
        Map => &[Map, ConceptMap, Model, Profile],
        Model => &[Model],
        View => &[Model],
        Sql => &[Sql, View],
        ConceptMap | Profile => &[],
    };
    if !kinds.contains(&other.kind) {
        return false;
    }
    let imports = |pattern: &str| match pattern.split_once('*') {
        Some((start, end)) => {
            other.url.len() >= start.len() + end.len()
                && other.url.starts_with(start)
                && other.url.ends_with(end)
        }
        None => false,
    };
    mentions(&part.text, &other.url)
        || (part.kind == View && part.json["resource"].as_str() == other.record_type())
        || (part.kind == Map
            && other.kind == Map
            && part.json["import"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(imports))
}

/// The names and URLs of the parts that are in these files already.
fn names_in(files: &BTreeMap<String, Vec<u8>>) -> BTreeSet<(Kind, String)> {
    let mut out = BTreeSet::new();
    let mut add = |kind, name: &str| {
        if !name.is_empty() {
            out.insert((kind, name.to_string()));
        }
    };
    for (file, bytes) in files {
        let text = String::from_utf8_lossy(bytes);
        if file.starts_with("tests/") {
            continue;
        }
        if file.ends_with(".map") || file.ends_with(".fml") {
            let map = fml_model::compile(&text).map;
            add(Kind::Map, map.name.as_deref().unwrap_or_default());
            add(Kind::Map, map.url.as_deref().unwrap_or_default());
        } else if file.ends_with(".json") {
            let json = serde_json::from_str(&text).unwrap_or_default();
            if let Some(part) = Part::of(json) {
                add(part.kind, &part.name);
                add(part.kind, &part.url);
            }
        } else if file.starts_with("libraries/") && file.ends_with(".toml") {
            let table: toml::Table = toml::from_str(&text).unwrap_or_default();
            for key in ["name", "url"] {
                let value = table.get(key).and_then(toml::Value::as_str);
                add(Kind::Sql, value.unwrap_or_default());
            }
        }
    }
    out
}

/// The resource in a Binary, which is how the tools that build guides write
/// a resource of a type that FHIR does not have.
fn unwrapped(v: Value) -> Value {
    if v["resourceType"] != "Binary" {
        return v;
    }
    let inner = v["data"]
        .as_str()
        .and_then(|data| STANDARD.decode(data).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    match inner {
        Some(inner) if inner.is_object() => inner,
        _ => v,
    }
}

/// The files of a Library with `import.toml` attached; `None` for any other
/// resource. The guide is not trusted: a file is only ever in the package's
/// own folders.
fn attached(file: &str, v: &Value) -> Result<Option<Attached>> {
    let content = v["content"].as_array().map_or(&[][..], Vec::as_slice);
    if v["resourceType"] != "Library" || !content.iter().any(|c| c["title"] == manifest::FILE) {
        return Ok(None);
    }
    let library = v["url"].as_str().unwrap_or(file).to_string();
    let mut files = BTreeMap::new();
    for c in content {
        let title = c["title"].as_str().unwrap_or_default();
        if !is_package_file(title) {
            return Err(usage(anyhow!(
                "{library}: an attachment has the title {title:?}; it must be {}, README.md or \
                 the path of a file in {}",
                manifest::FILE,
                FOLDERS.join("/, ") + "/"
            )));
        }
        let bytes = c["data"]
            .as_str()
            .and_then(|data| STANDARD.decode(data).ok())
            .ok_or_else(|| usage(anyhow!("{library}: {title} has no base64 data")))?;
        files.insert(title.to_string(), bytes);
    }
    let related = v["relatedArtifact"].as_array().into_iter().flatten();
    Ok(Some(Attached {
        url: v["url"].as_str().unwrap_or_default().to_string(),
        library,
        related: related
            .filter(|r| r["type"] == "composed-of" || r["type"] == "depends-on")
            .filter_map(|r| r["resource"].as_str().map(str::to_string))
            .collect(),
        files,
    }))
}

fn is_package_file(title: &str) -> bool {
    if [manifest::FILE, "README.md"].contains(&title) {
        return true;
    }
    let path = Path::new(title);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    let first = title.split('/').next().unwrap_or_default();
    plain
        && !title.contains(['\\', ':', '\0'])
        && title
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.'))
        && title.contains('/')
        && FOLDERS.contains(&first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_a_package_are_written() {
        for good in ["import.toml", "maps/a.map", "tests/one/in/X.ndjson"] {
            assert!(is_package_file(good), "{good}");
        }
        for bad in [
            "",
            "maps",
            "/maps/a.map",
            "maps/../../a",
            "../maps/a",
            "maps//a",
            "other/a",
            "maps/.hidden",
            "maps\\a",
            "C:/maps/a",
        ] {
            assert!(!is_package_file(bad), "{bad}");
        }
    }

    #[test]
    fn a_url_is_not_found_in_a_longer_one() {
        let url = "https://example.org/ConceptMap/use";
        assert!(mentions(
            "translate('https://example.org/ConceptMap/use')",
            url
        ));
        assert!(mentions("\"https://example.org/ConceptMap/use|1.0\"", url));
        assert!(!mentions("\"https://example.org/ConceptMap/use-two\"", url));
        assert!(!mentions("anything", ""));
    }
}
