// ABOUTME: Gets a FHIR package, the package.tgz that an implementation guide publishes, from the web or a file.
// ABOUTME: Unpacks it, and gives the resources that are wanted, also those that a guide has wrapped in a Binary.

use std::io::Read;
use std::path::{Component, Path};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::Value;

use crate::settings::typed_folder;
use crate::web;

const TIMEOUT: Duration = Duration::from_secs(300);
/// The largest download. The largest packages of HL7 are some 50 MB.
const LARGEST: u64 = 300 << 20;
/// The most that is read of a package once it is unpacked.
const LARGEST_UNPACKED: u64 = 2 << 30;
/// Views are far smaller. Larger files are unpacked but not looked at.
const LARGEST_RESOURCE: u64 = 20 << 20;
const REGISTRY: &str = "https://packages.fhir.org";

/// What a package says of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct About {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub title: String,
    /// Its canonical address.
    #[serde(default)]
    pub canonical: String,
    /// Such as `20261112235931`.
    #[serde(default)]
    pub date: String,
}

#[derive(Debug)]
pub struct Package {
    pub about: About,
    /// The wanted resources and the path of each in the package.
    pub resources: Vec<(String, Value)>,
}

/// Where a package can be.
#[derive(Debug, PartialEq, Eq)]
enum Place {
    /// The first that has a package is taken.
    Web(Vec<String>),
    File(std::path::PathBuf),
}

/// What the registry's newest version of a package is asked for by.
const LATEST: &str = "latest";

/// Names the newest version of what was typed. A site or a file already has
/// its newest one.
pub fn newest(typed: &str) -> String {
    match typed.trim().split_once('#') {
        Some((name, version)) if is_package_name(name) && is_package_name(version) => {
            format!("{name}#{LATEST}")
        }
        _ => typed.to_string(),
    }
}

/// The address of the version that the registry says is the newest one.
fn latest_in_registry(package: &str) -> Result<String, String> {
    let failed = |why: String| format!("Could not get the versions at {package}: {why}");
    let mut response = web::agent(TIMEOUT, 5)
        .get(package)
        .call()
        .map_err(|e| failed(e.to_string()))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(failed(format!(
            "the registry answered with status {status}."
        )));
    }
    let text = response.body_mut().read_to_string();
    let text = text.map_err(|e| failed(e.to_string()))?;
    let version = latest_of(&text).ok_or_else(|| failed("it does not say which is newest.".into()));
    Ok(format!("{package}/{}", version?))
}

fn latest_of(listing: &str) -> Option<String> {
    let listing: Value = serde_json::from_str(listing).ok()?;
    let version = listing["dist-tags"]["latest"].as_str()?;
    is_package_name(version).then(|| version.to_string())
}

/// Reads what a person typed: the address of a guide or of its package, a
/// file, or `name#version` for the FHIR package registry.
fn place(typed: &str) -> Result<Place, String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err("Enter the address of a guide, or choose its package file.".into());
    }
    if typed.starts_with(['/', '~']) {
        return Ok(Place::File(typed_folder(typed)));
    }
    let address = match typed.split_once("://") {
        None => {
            if let Some((name, version)) = typed.split_once('#') {
                if !is_package_name(name) || !is_package_name(version) {
                    return Err(format!("{typed} is not a package's name and version."));
                }
                return Ok(Place::Web(vec![format!("{REGISTRY}/{name}/{version}")]));
            }
            format!("https://{typed}")
        }
        Some(("https", _)) => typed.to_string(),
        Some(("http", rest)) if is_this_mac(rest) => typed.to_string(),
        Some(_) => return Err("The address must start with https://.".into()),
    };
    let address = address.split('#').next().unwrap_or_default();
    let (address, query) = match address.split_once('?') {
        Some((address, query)) => (address, format!("?{query}")),
        None => (address, String::new()),
    };
    let (scheme, rest) = address.split_once("://").unwrap_or(("https", address));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.contains('@') {
        return Err(
            "The address has a user name or password in it, which would be saved with it. \
             Download the package and choose the file."
                .into(),
        );
    }
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(format!("{typed} is not a web address."));
    }
    let in_registry = REGISTRY.ends_with(&format!("//{host}"));
    if path.ends_with(".tgz") || path.ends_with(".tar.gz") || in_registry {
        return Ok(Place::Web(vec![format!("{address}{query}")]));
    }
    // The address can be of a page of the guide, which may not say `.html`.
    let mut parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if parts.last().is_some_and(|last| last.ends_with(".html")) {
        parts.pop();
    }
    let package = |parts: &[&str]| {
        let folder: String = parts.iter().map(|part| format!("{part}/")).collect();
        format!("{scheme}://{host}/{folder}package.tgz")
    };
    let mut addresses = vec![package(&parts)];
    if parts.pop().is_some() {
        addresses.push(package(&parts));
    }
    Ok(Place::Web(addresses))
}

fn is_this_mac(rest: &str) -> bool {
    let host = rest.split(['/', ':', '?', '#']).next();
    host.is_some_and(|host| host == "localhost" || host == "127.0.0.1")
}

/// It is also part of a file's name.
pub fn is_package_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    !name.is_empty() && !name.starts_with('.') && name.chars().all(allowed)
}

/// Whether what was typed is on the web, and so has a page to open.
pub fn web_page(typed: &str) -> Option<String> {
    match place(typed) {
        Ok(Place::Web(addresses)) => addresses
            .first()?
            .strip_suffix("package.tgz")
            .map(Into::into),
        _ => None,
    }
}

/// Gets the package that `typed` names and unpacks it into the folder `into`,
/// which gives a folder `package`. Gives the resources that are `wanted`.
pub fn get(typed: &str, into: &Path, wanted: impl Fn(&Value) -> bool) -> Result<Package, String> {
    match place(typed)? {
        Place::File(path) => {
            let failed = |e| format!("Could not read {}: {e}", path.display());
            read(open(&path).map_err(failed)?, into, wanted)
        }
        Place::Web(mut addresses) => {
            for address in &mut addresses {
                let package = address
                    .strip_suffix(LATEST)
                    .and_then(|a| a.strip_suffix('/'));
                if let Some(package) = package.filter(|a| a.starts_with(REGISTRY)) {
                    *address = latest_in_registry(package)?;
                }
            }
            read(download(&addresses)?.as_slice(), into, wanted)
        }
    }
}

fn open(path: &Path) -> std::io::Result<impl Read + use<>> {
    Ok(std::io::BufReader::new(std::fs::File::open(path)?))
}

fn download(addresses: &[String]) -> Result<Vec<u8>, String> {
    let agent = web::agent(TIMEOUT, 5);
    let host = |address: &str| address.split('/').nth(2).unwrap_or_default().to_string();
    let mut refused = None;
    for address in addresses {
        let unreached = |e: ureq::Error| match e {
            ureq::Error::Timeout(_) => format!("{} took too long to answer.", host(address)),
            ureq::Error::BodyExceedsLimit(_) => {
                format!("The package at {address} is too large to be a guide's.")
            }
            e => format!("Could not get {address}: {e}"),
        };
        let mut response = agent.get(address).call().map_err(unreached)?;
        let status = response.status().as_u16();
        if status != 200 {
            refused = refused.or((status != 404).then_some(status));
            continue;
        }
        let body = response.body_mut().with_config().limit(LARGEST);
        let bytes = body.read_to_vec().map_err(unreached)?;
        // A site can answer with a page for an address it does not have.
        if bytes.starts_with(&[0x1f, 0x8b]) {
            return Ok(bytes);
        }
    }
    let first = addresses.first().map(String::as_str).unwrap_or_default();
    Err(match refused {
        Some(status) => format!("Could not get {first}: the site answered with status {status}."),
        None => format!(
            "There is no package at {first}. Enter the address of the guide's first page, or of \
             its package.tgz."
        ),
    })
}

fn read(
    packed: impl Read,
    into: &Path,
    wanted: impl Fn(&Value) -> bool,
) -> Result<Package, String> {
    let unreadable = |e: std::io::Error| format!("This is not a FHIR package: {e}");
    let mut archive = tar::Archive::new(GzDecoder::new(packed).take(LARGEST_UNPACKED));
    let mut about = None;
    let mut resources = Vec::new();
    for entry in archive.entries().map_err(unreadable)? {
        let mut entry = entry.map_err(unreadable)?;
        // Links are not needed, and could lead out of the folder.
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path().map_err(unreadable)?.into_owned();
        if !path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(format!(
                "This package cannot be used: it has a file outside its folder, {}.",
                path.display()
            ));
        }
        let kept = into.join(&path);
        let unkept = |e| format!("Could not keep {}: {e}", kept.display());
        if let Some(folder) = kept.parent() {
            std::fs::create_dir_all(folder).map_err(unkept)?;
        }
        let path: std::path::PathBuf = path
            .components()
            .filter(|c| *c != Component::CurDir)
            .collect();
        let path = path.to_string_lossy().into_owned();
        if !path.ends_with(".json") || entry.size() > LARGEST_RESOURCE {
            let mut file = std::fs::File::create(&kept).map_err(unkept)?;
            std::io::copy(&mut entry, &mut file).map_err(unkept)?;
            continue;
        }
        let mut text = Vec::new();
        entry.read_to_end(&mut text).map_err(unreadable)?;
        std::fs::write(&kept, &text).map_err(unkept)?;
        if path == "package/package.json" {
            let read: Result<About, _> = serde_json::from_slice(&text);
            about = Some(read.map_err(|e| format!("The package's package.json is wrong: {e}"))?);
            continue;
        }
        // Tools leave files that are not JSON, or not resources.
        let Ok(value) = serde_json::from_slice::<Value>(&text) else {
            continue;
        };
        let value = unwrapped(value);
        if wanted(&value) {
            resources.push((path, value));
        }
    }
    let about = about.ok_or("This is not a FHIR package: it has no package.json.")?;
    if !is_package_name(&about.name) {
        return Err(format!(
            "The package's name, {:?}, is not a valid one.",
            about.name
        ));
    }
    Ok(Package { about, resources })
}

/// The JSON in a Binary, or else the resource as it is. FHIR R4 has no
/// ViewDefinition, so guides publish one in a Binary.
fn unwrapped(value: Value) -> Value {
    if value["resourceType"] != "Binary" {
        return value;
    }
    let inner = value["data"].as_str().and_then(|data| {
        let bytes = BASE64_STANDARD.decode(data).ok()?;
        serde_json::from_slice(&bytes).ok()
    });
    inner.unwrap_or(value)
}

/// A package with these files, for tests.
#[cfg(test)]
pub fn packed(files: &[(&str, String)]) -> Vec<u8> {
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(gzip);
    for (name, text) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        archive
            .append_data(&mut header, format!("package/{name}"), text.as_bytes())
            .unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead as _, BufReader, Write as _};

    fn web(typed: &str) -> Vec<String> {
        match place(typed) {
            Ok(Place::Web(addresses)) => addresses,
            other => panic!("{typed}: {other:?}"),
        }
    }

    #[test]
    fn an_address_of_a_guide_leads_to_its_package() {
        let package = "https://icr.example.org/package.tgz";
        for typed in [
            "icr.example.org",
            " https://icr.example.org/ ",
            "https://icr.example.org/index.html#top",
            package,
        ] {
            assert_eq!(web(typed), [package], "{typed}");
        }
        assert_eq!(
            web("https://icr.example.org/artifacts"),
            ["https://icr.example.org/artifacts/package.tgz", package]
        );
        assert_eq!(
            web("https://example.org/a/b/toc.html"),
            [
                "https://example.org/a/b/package.tgz",
                "https://example.org/a/package.tgz"
            ]
        );
        assert_eq!(
            web("https://example.org/p.tgz?version=2"),
            ["https://example.org/p.tgz?version=2"]
        );
        let us_core = "https://packages.fhir.org/hl7.fhir.us.core/7.0.0";
        assert_eq!(web("hl7.fhir.us.core#7.0.0"), [us_core]);
        assert_eq!(web(us_core), [us_core]);
        assert_eq!(
            place("/a/package.tgz"),
            Ok(Place::File("/a/package.tgz".into()))
        );
        assert_eq!(
            web_page("icr.example.org/artifacts.html").as_deref(),
            Some("https://icr.example.org/")
        );
        assert_eq!(web_page("/a/package.tgz"), None);
    }

    #[test]
    fn the_newest_version_is_the_one_the_registry_names() {
        assert_eq!(newest("hl7.fhir.us.core#7.0.0"), "hl7.fhir.us.core#latest");
        for other in ["https://example.org/ig#top", "/a/b#1/package.tgz"] {
            assert_eq!(newest(other), other);
        }
        let listing = r#"{"dist-tags": {"latest": "8.0.1"}, "versions": {}}"#;
        assert_eq!(latest_of(listing).as_deref(), Some("8.0.1"));
        assert_eq!(latest_of(r#"{"dist-tags": {"latest": "../x"}}"#), None);
        assert_eq!(latest_of("<html>"), None);
    }

    #[test]
    fn an_address_that_cannot_be_used_says_why() {
        let why = |typed: &str| place(typed).unwrap_err();
        assert!(why(" ").contains("Enter the address"));
        assert!(why("http://example.org").contains("https://"));
        assert!(why("ftp://example.org").contains("https://"));
        assert!(why("https://me:s3cret@example.org").contains("password"));
        assert!(!why("https://me:s3cret@example.org").contains("s3cret"));
        assert!(why("some guide").contains("not a web address"));
        assert!(why("a/../b#1").contains("name and version"));
        assert!(web("http://localhost:8080/ig").len() == 2);
    }

    #[test]
    fn a_package_that_is_not_one_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let read = |bytes: &[u8]| read(bytes, dir.path(), |_| true).unwrap_err();
        assert!(read(b"<html>").contains("not a FHIR package"));
        let none = packed(&[("a.json", "{}".into())]);
        assert!(read(&none).contains("no package.json"));
        let named = packed(&[("package.json", json!({"name": "../x"}).to_string())]);
        assert!(read(&named).contains("not a valid one"));
        let whole = packed(&[("package.json", json!({"name": "x"}).to_string())]);
        assert!(read(&whole[..whole.len() / 2]).contains("not a FHIR package"));
    }

    #[test]
    fn a_package_cannot_write_outside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("in");
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        // `set_path` refuses such a name.
        header.as_old_mut().name[..9].copy_from_slice(b"../out.js");
        header.set_size(2);
        header.set_cksum();
        archive.append(&header, &b"{}"[..]).unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let why = read(bytes.as_slice(), &into, |_| true).unwrap_err();
        assert!(why.contains("outside its folder"), "{why}");
        assert!(!dir.path().join("out.js").exists());
    }

    /// Answers each request with the next of `answers`.
    fn serve(
        answers: Vec<(&'static str, Vec<u8>)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for (status, body) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                asked.push(lines.next().unwrap_or_default());
                lines.take_while(|line| !line.is_empty()).for_each(drop);
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                (&stream).write_all(head.as_bytes()).unwrap();
                (&stream).write_all(&body).unwrap();
            }
            asked
        });
        (address, served)
    }

    #[test]
    fn a_package_is_found_from_a_page_of_the_guide() {
        let package = packed(&[("package.json", json!({"name": "x"}).to_string())]);
        // The first answer is a page, as some sites give for any address.
        let (address, served) = serve(vec![("200 OK", b"<html>".to_vec()), ("200 OK", package)]);
        let dir = tempfile::tempdir().unwrap();
        let got = get(&format!("{address}/artifacts"), dir.path(), |_| true).unwrap();
        assert!(dir.path().join("package/package.json").exists());
        assert_eq!(got.about.name, "x");
        assert_eq!(
            served.join().unwrap(),
            [
                "GET /artifacts/package.tgz HTTP/1.1",
                "GET /package.tgz HTTP/1.1"
            ]
        );

        let (address, _) = serve(vec![("404 Not Found", Vec::new())]);
        assert!(
            get(&address, dir.path(), |_| true)
                .unwrap_err()
                .contains("no package")
        );
        let (address, _) = serve(vec![("403 Forbidden", Vec::new())]);
        assert!(
            get(&address, dir.path(), |_| true)
                .unwrap_err()
                .contains("403")
        );
    }
}
