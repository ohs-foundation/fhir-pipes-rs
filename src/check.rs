//! `fhir-pipes check`: whether a FHIR server answers, and whether the
//! credentials may read resources, before a long download is started.

use std::time::Duration;

use serde_json::Value;

use crate::cli::CheckArgs;
use crate::error::{PipesError, Result};
use crate::fhir::valid_type;
use crate::http::{FetchError, FhirClient};

pub fn run_check(args: &CheckArgs) -> anyhow::Result<()> {
    if let Some(t) = args.types.iter().find(|t| !valid_type(t)) {
        return Err(PipesError::Usage(format!(
            "--type {t}: not a FHIR resource type name (e.g. Patient)"
        ))
        .into());
    }
    let client = FhirClient::new(
        args.auth.auth()?,
        args.retries,
        Duration::from_secs(args.timeout),
    )?
    .for_server(&args.server);
    println!("{}", describe(&client, &args.server)?);
    let signed_in = !args.auth.is_none();
    for t in &args.types {
        can_read(&client, args, t, signed_in)?;
        println!("{t}: can be read");
    }
    Ok(())
}

/// What the CapabilityStatement says the server is. It is often public, so
/// it does not show that the credentials work, and a server may refuse it
/// and still answer searches; only a server that cannot be reached fails.
fn describe(client: &FhirClient, base: &str) -> Result<String> {
    let url = format!("{base}/metadata");
    let capability: Value = match client.get(&url) {
        Ok(f) => serde_json::from_slice(&f.body).unwrap_or_default(),
        Err(FetchError::Status { status, .. }) => {
            return Ok(format!("{url} answered HTTP {status}"));
        }
        Err(e) => {
            return Err(PipesError::Environment(format!("cannot reach {url}: {e}")));
        }
    };
    if capability["resourceType"] != "CapabilityStatement" {
        return Ok(format!("{url} did not answer with a CapabilityStatement"));
    }
    let software = [
        &capability["software"]["name"],
        &capability["software"]["version"],
    ];
    let mut about: Vec<&str> = software.iter().filter_map(|v| v.as_str()).collect();
    if about.is_empty() {
        about.push("FHIR server");
    }
    let version = capability["fhirVersion"].as_str().unwrap_or("not stated");
    if !version.starts_with("4.") {
        eprintln!("fhir-pipes: warning: the server's FHIR version is {version}, not R4");
    }
    Ok(format!("{}, FHIR version {version}", about.join(" ")))
}

/// Ask for one resource of `t`, as `export` pages the type.
fn can_read(client: &FhirClient, args: &CheckArgs, t: &str, signed_in: bool) -> Result<()> {
    let mut url = format!("{}/{t}?_count=1", args.server);
    for (name, value) in args.server_kind.page_params() {
        url.push_str(&format!("&{name}={value}"));
    }
    let why = match client.get(&url) {
        Ok(f) => match serde_json::from_slice::<Value>(&f.body) {
            Ok(v) if v["resourceType"] == "Bundle" => return Ok(()),
            _ => "the answer is not a FHIR Bundle; check the server's base URL".to_string(),
        },
        Err(FetchError::Status { status: 401, .. }) if signed_in => {
            "the server refused the credentials (HTTP 401)".into()
        }
        Err(FetchError::Status { status: 401, .. }) => {
            "the server needs credentials (HTTP 401)".into()
        }
        Err(FetchError::Status { status: 403, .. }) => {
            format!("the server does not allow reading {t} (HTTP 403)")
        }
        Err(FetchError::Status { status: 404, .. }) => {
            "not found (HTTP 404); check the server's base URL".into()
        }
        Err(e) => e.to_string(),
    };
    Err(PipesError::Environment(format!("{t}: {why}")))
}
