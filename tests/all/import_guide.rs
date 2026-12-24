//! `import pack` and `import unpack`: an import package in an implementation
//! guide's npm package, as one Library with its files attached, or as the
//! guide's own StructureMaps, ConceptMaps, models, views and Libraries.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use assert_cmd::prelude::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/import")
        .join(name)
}

fn fhir_pipes(args: &[&str]) -> Output {
    Command::cargo_bin("fhir-pipes")
        .unwrap()
        .args(args)
        .output()
        .unwrap()
}

fn ok(args: &[&str]) -> String {
    let o = fhir_pipes(args);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(
        o.status.success(),
        "{args:?}\n{out}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    out
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn have_duckdb() -> bool {
    Command::new("duckdb")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// An unpacked guide with a manifest and no resources.
fn guide() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("package");
    fs::create_dir_all(&dir).unwrap();
    write(
        &dir.join("package.json"),
        &json!({"name": "example.guide", "version": "1.0.0", "title": "Example \"guide\""}),
    );
    (tmp, dir)
}

fn write(path: &Path, json: &Value) {
    fs::write(path, serde_json::to_string(json).unwrap()).unwrap();
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files(&path));
        } else {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// The parts of a package as a guide publishes them, one resource a file;
/// the views in a Binary, as the IG publisher writes them.
fn publish(package: &Path, guide: &Path) {
    let mut resources = Vec::new();
    for path in files(&package.join("maps"))
        .into_iter()
        .chain(files(&package.join("models")))
    {
        let text = fs::read_to_string(&path).unwrap();
        resources.push(match path.extension().unwrap().to_str().unwrap() {
            "json" => serde_json::from_str(&text).unwrap(),
            _ => serde_json::to_value(fml_model::compile(&text).map).unwrap(),
        });
    }
    for path in files(&package.join("views")) {
        let view = fs::read(&path).unwrap();
        resources.push(json!({
            "resourceType": "Binary", "id": path.file_stem().unwrap().to_str().unwrap(),
            "contentType": "application/fhir+json", "data": STANDARD.encode(view),
        }));
    }
    for (i, resource) in resources.iter().enumerate() {
        write(&guide.join(format!("resource-{i}.json")), resource);
    }
    let libraries = package.join("libraries");
    if libraries.is_dir() {
        ok(&["libraries", "build", s(&libraries), "--out", s(guide)]);
    }
}

fn manifest_library(name: &str, manifest: &[u8], related: &[&str]) -> Value {
    let related: Vec<Value> = related
        .iter()
        .map(|url| json!({"type": "composed-of", "resource": url}))
        .collect();
    json!({
        "resourceType": "Library", "id": name, "url": format!("https://example.org/Library/{name}"),
        "name": name, "status": "active", "relatedArtifact": related,
        "content": [{"contentType": "application/toml", "title": "import.toml",
                     "data": STANDARD.encode(manifest)}],
    })
}

/// `tests/` is not published this way, so the example's is put back.
fn test_with_the_cases_of(package: &Path, example: &Path) {
    for from in files(&example.join("tests")) {
        let to = package.join(from.strip_prefix(example).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(&from, &to).unwrap();
    }
    let out = ok(&["import", "check", "--package", s(package)]);
    assert!(!out.contains("nothing reads it"), "{out}");
    let out = ok(&["import", "test", "--package", s(package)]);
    assert!(out.contains(" 0 failed"), "{out}");
}

#[test]
fn a_packed_package_comes_out_of_a_guide_the_same() {
    let (tmp, guide) = guide();
    let url = "https://example.org/Library/icr-digit";
    let packed = guide.join("Library-icr-digit.json");
    let from = example("icr-digit");
    ok(&[
        "import",
        "pack",
        "--package",
        s(&from),
        "--url",
        url,
        "--out",
        s(&packed),
    ]);

    let listed = ok(&["import", "unpack", "--guide", s(&guide)]);
    assert_eq!(
        listed,
        "icr-digit  DIGIT HCM to the Integrated Campaign Registry\n"
    );
    let out = tmp.path().join("out");
    ok(&["import", "unpack", "--guide", s(&guide), "--out", s(&out)]);
    let names = |dir: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        let read = |p: &PathBuf| fs::read(p).unwrap();
        files(dir)
            .iter()
            .map(|p| (p.strip_prefix(dir).unwrap().to_path_buf(), read(p)))
            .collect()
    };
    assert!(names(&out.join("icr-digit")) == names(&from));

    let again = fhir_pipes(&["import", "unpack", "--guide", s(&guide), "--out", s(&out)]);
    assert_eq!(again.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&again.stderr).contains("not empty"));
}

#[test]
fn maps_that_read_a_models_records_are_a_package_of_the_guides_name() {
    let (tmp, guide) = guide();
    let from = example("icr-dhis2");
    publish(&from, &guide);
    // Neither is a part of an import: a map from one FHIR type to another,
    // and a profile no map names.
    write(
        &guide.join("other-map.json"),
        &serde_json::to_value(
            fml_model::compile(
                "map 'https://example.org/StructureMap/Other' = 'Other'\n\
                 uses \"http://hl7.org/fhir/StructureDefinition/Patient\" alias Patient as source\n\
                 uses \"http://hl7.org/fhir/StructureDefinition/Person\" alias Person as target\n\
                 group Other(source src : Patient, target tgt : Person) { src.id as v -> tgt.id = v; }",
            )
            .map,
        )
        .unwrap(),
    );
    write(
        &guide.join("profile.json"),
        &json!({"resourceType": "StructureDefinition", "kind": "resource", "name": "Unused",
                "url": "https://example.org/StructureDefinition/Unused"}),
    );
    let out = tmp.path().join("out");
    let said = ok(&["import", "unpack", "--guide", s(&guide), "--out", s(&out)]);
    assert!(
        said.starts_with("example.guide  Example \"guide\"\n"),
        "{said}"
    );
    let package = out.join("example.guide");
    let count = |dir: &str| files(&package.join(dir)).len();
    assert_eq!(count("models"), files(&from.join("models")).len());
    let all: String = files(&package)
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    assert!(!all.contains("Other") && !all.contains("Unused"), "{all}");
}

#[test]
fn a_package_with_a_manifest_only_takes_the_guides_resources() {
    if !have_duckdb() {
        return;
    }
    let (tmp, guide) = guide();
    let digit = example("icr-digit");
    let part = guide.join("digit");
    fs::create_dir_all(&part).unwrap();
    publish(&digit, &part);
    let manifest = fs::read(digit.join("import.toml")).unwrap();
    write(
        &part.join("Library-manifest.json"),
        &manifest_library("icr-digit", &manifest, &[]),
    );
    // Its manifest has no steps, so it says which maps are its own.
    let dhis2 = example("icr-dhis2");
    publish(&dhis2, &guide);
    let maps: Vec<String> = files(&dhis2.join("maps"))
        .iter()
        .filter(|p| p.extension().is_some_and(|e| e == "map"))
        .map(|p| {
            fml_model::compile(&fs::read_to_string(p).unwrap())
                .map
                .url
                .unwrap()
        })
        .collect();
    let maps: Vec<&str> = maps.iter().map(String::as_str).collect();
    let manifest = fs::read(dhis2.join("import.toml")).unwrap();
    write(
        &guide.join("Library-manifest.json"),
        &manifest_library("icr-dhis2", &manifest, &maps),
    );

    let out = tmp.path().join("out");
    let said = ok(&["import", "unpack", "--guide", s(&guide), "--out", s(&out)]);
    assert!(said.contains("Wrote 2 packages"), "{said}");
    for name in ["icr-digit", "icr-dhis2"] {
        test_with_the_cases_of(&out.join(name), &example(name));
    }
}

#[test]
fn a_guide_cannot_write_outside_the_package() {
    let (tmp, guide) = guide();
    let mut library = manifest_library("bad", b"name = \"bad\"\n", &[]);
    library["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"contentType": "text/plain", "title": "maps/../../../bad", "data": "YmFk"}));
    write(&guide.join("Library-bad.json"), &library);
    let out = tmp.path().join("out");
    let o = fhir_pipes(&["import", "unpack", "--guide", s(&guide), "--out", s(&out)]);
    assert_eq!(o.status.code(), Some(2));
    assert!(!out.exists());
}

#[test]
fn a_guide_with_no_package_says_so() {
    let (_tmp, guide) = guide();
    let said = ok(&["import", "unpack", "--guide", s(&guide)]);
    assert_eq!(said, "example.guide has no import packages\n");
}
