//! `fhir-pipes check`: whether a FHIR server answers, and whether the
//! credentials may read resources, before a long download is started. With
//! `--list-types`, which types it has and how many resources of each.

use std::io::{self, Write as _};
use std::time::Duration;

use serde_json::{Value, json};

use crate::cli::CheckArgs;
use crate::error::{PipesError, Result};
use crate::extract::page::count_matching;
use crate::fhir::valid_type;
use crate::http::{FetchError, FhirClient};

/// How many types are counted at once: a count can be slow on a large
/// server, and this is only a look at it.
const COUNTS_AT_ONCE: usize = 4;

pub fn run_check(args: &CheckArgs) -> anyhow::Result<()> {
    if let Some(t) = args.types.iter().find(|t| !valid_type(t)) {
        return Err(PipesError::Usage(format!(
            "--type {t}: not a FHIR resource type name (e.g. Patient)"
        ))
        .into());
    }
    if args.hapi_db {
        return Ok(check_hapi_db(args)?);
    }
    let client = FhirClient::new(
        args.auth.auth()?,
        args.retries,
        Duration::from_secs(args.timeout),
    )?
    .for_server(&args.server);
    let signed_in = !args.auth.is_none();
    if args.list_types {
        return Ok(list_types(&client, args, signed_in)?);
    }
    println!("{}", describe(&client, &args.server)?);
    for t in &args.types {
        can_read(&client, args, t, signed_in)?;
        println!("{t}: can be read");
    }
    Ok(())
}

/// `--hapi-db`: the types are the ones the database has resources of.
fn check_hapi_db(args: &CheckArgs) -> Result<()> {
    let (server, counts) = crate::export::check_hapi_db(args.list_types)?;
    if !args.json {
        println!("{server}");
        for (t, n) in counts {
            println!("{t}: {n}");
        }
        return Ok(());
    }
    let types: Vec<&str> = counts.iter().map(|(t, _)| t.as_str()).collect();
    println!("{}", json!({"server": server, "types": types}));
    for (t, n) in &counts {
        println!("{}", json!({"type": t, "count": n}));
    }
    Ok(())
}

/// What `<base>/metadata` answered.
enum Metadata {
    Statement(Value),
    /// No CapabilityStatement, and what came instead.
    Other(String),
}

/// Only a server that cannot be reached is an error.
fn metadata(client: &FhirClient, base: &str) -> Result<Metadata> {
    let url = format!("{base}/metadata");
    let statement: Value = match client.get(&url) {
        Ok(f) => serde_json::from_slice(&f.body).unwrap_or_default(),
        Err(FetchError::Status { status, .. }) => {
            return Ok(Metadata::Other(format!("{url} answered HTTP {status}")));
        }
        Err(e) => {
            return Err(PipesError::Environment(format!("cannot reach {url}: {e}")));
        }
    };
    if statement["resourceType"] != "CapabilityStatement" {
        return Ok(Metadata::Other(format!(
            "{url} did not answer with a CapabilityStatement"
        )));
    }
    Ok(Metadata::Statement(statement))
}

/// What the CapabilityStatement says the server is. It is often public, so
/// it does not show that the credentials work, and a server may refuse it
/// and still answer searches.
fn describe(client: &FhirClient, base: &str) -> Result<String> {
    Ok(match metadata(client, base)? {
        Metadata::Statement(statement) => describe_statement(&statement),
        Metadata::Other(what) => what,
    })
}

fn describe_statement(statement: &Value) -> String {
    let software = [
        &statement["software"]["name"],
        &statement["software"]["version"],
    ];
    let mut about: Vec<&str> = software.iter().filter_map(|v| v.as_str()).collect();
    if about.is_empty() {
        about.push("FHIR server");
    }
    let version = statement["fhirVersion"].as_str().unwrap_or("not stated");
    if !version.starts_with("4.") {
        eprintln!("fhir-pipes: warning: the server's FHIR version is {version}, not R4");
    }
    format!("{}, FHIR version {version}", about.join(" "))
}

/// The resource types a CapabilityStatement says can be searched, sorted. A
/// type that states no interactions at all is taken as searchable.
fn searchable_types(statement: &Value) -> Vec<String> {
    let mut types: Vec<String> = statement["rest"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|rest| rest["mode"] != "client")
        .flat_map(|rest| rest["resource"].as_array().into_iter().flatten())
        .filter(|r| {
            r["interaction"]
                .as_array()
                .is_none_or(|all| all.iter().any(|i| i["code"] == "search-type"))
        })
        .filter_map(|r| r["type"].as_str())
        .filter(|t| valid_type(t))
        .map(str::to_string)
        .collect();
    types.sort();
    types.dedup();
    types
}

/// `--list-types`: every searchable type and its count, as each arrives.
fn list_types(client: &FhirClient, args: &CheckArgs, signed_in: bool) -> Result<()> {
    let statement = match metadata(client, &args.server)? {
        Metadata::Statement(statement) => statement,
        Metadata::Other(what) => {
            return Err(PipesError::Environment(format!(
                "cannot list the server's resource types: {what}"
            )));
        }
    };
    let types = searchable_types(&statement);
    let Some(first) = types.first() else {
        return Err(PipesError::Environment(
            "the server's CapabilityStatement names no resource type that can be searched".into(),
        ));
    };
    // The statement is often public, and a count that fails is only left
    // out, so refused credentials are looked for here.
    let probe = format!("{}/{first}?_count=1", args.server);
    if let Err(FetchError::Status { status: 401, .. }) = client.get(&probe) {
        return Err(PipesError::Environment(unauthorized(signed_in).into()));
    }
    let server = describe_statement(&statement);
    // Flushed line by line: a reader shows the types while they are counted.
    let print = |line: String| {
        let mut out = io::stdout().lock();
        writeln!(out, "{line}").and_then(|()| out.flush())
    };
    let mut printed = print(if args.json {
        json!({"server": server, "types": types}).to_string()
    } else {
        server
    });
    if printed.is_ok() {
        crate::work::run(
            COUNTS_AT_ONCE,
            crate::work::indices(0, types.len()),
            |i| (i, count_matching(client, &args.server, &types[i], &[])),
            |(i, count)| {
                let t = &types[i];
                printed = print(match count {
                    _ if args.json => json!({"type": t, "count": count}).to_string(),
                    Some(n) => format!("{t}: {n}"),
                    None => format!("{t}: no count"),
                });
                printed.is_ok()
            },
        );
    }
    printed.map_err(|e| PipesError::Environment(format!("writing the list: {e}")))
}

/// Why a search was answered with HTTP 401.
fn unauthorized(signed_in: bool) -> &'static str {
    if signed_in {
        "the server refused the credentials (HTTP 401)"
    } else {
        "the server needs credentials (HTTP 401)"
    }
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
        Err(FetchError::Status { status: 401, .. }) => unauthorized(signed_in).into(),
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
