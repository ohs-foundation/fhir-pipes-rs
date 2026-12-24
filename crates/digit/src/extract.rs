//! `digit extract`: DIGIT's search results as the API returns them, one
//! NDJSON file for each type that the package examples/import/icr-digit reads.

use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::Path;

use fhir_pipes::error::{PipesError, Result};
use fhir_pipes::fs::AtomicFile;
use serde_json::{Value, json};

use crate::api::Digit;

#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The active campaigns of the campaign console
    Campaigns,
    /// The projects of those campaigns, with every project under them
    Projects,
    /// The project types: how a campaign's rounds and doses are planned
    ProjectTypes,
    /// The products and their variants
    Products,
    /// The boundaries of every hierarchy
    Boundaries,
    /// The facilities
    Facilities,
}

const ALL: [What; 6] = [
    What::Campaigns,
    What::Projects,
    What::ProjectTypes,
    What::Products,
    What::Boundaries,
    What::Facilities,
];

/// A file of records, which gets its name when it is complete.
struct Records {
    name: &'static str,
    file: BufWriter<std::fs::File>,
    whole: AtomicFile,
    path: std::path::PathBuf,
    count: u64,
}

impl Records {
    fn create(out: &Path, name: &'static str) -> Result<Self> {
        let path = out.join(format!("{name}.ndjson"));
        let whole = AtomicFile::create(&path)?;
        let file = whole.file().try_clone();
        Ok(Records {
            name,
            file: BufWriter::new(file.map_err(|e| PipesError::io(&path, e))?),
            whole,
            path,
            count: 0,
        })
    }

    fn write(&mut self, record: &Value) -> Result<()> {
        self.count += 1;
        writeln!(self.file, "{record}").map_err(|e| PipesError::io(&self.path, e))
    }

    fn finish(mut self) -> Result<()> {
        self.file
            .flush()
            .map_err(|e| PipesError::io(&self.path, e))?;
        // Closed before the rename, which Windows needs.
        drop(self.file);
        self.whole.commit()?;
        println!("{}: {}", self.name, self.count);
        Ok(())
    }
}

pub fn run(digit: &Digit, only: &[What], out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).map_err(|e| PipesError::io(out, e))?;
    for what in ALL {
        if !only.is_empty() && !only.contains(&what) {
            continue;
        }
        match what {
            What::Campaigns => {
                let mut file = Records::create(out, "DIGITCampaign")?;
                campaigns(digit, |campaign| file.write(campaign))?;
                file.finish()?;
            }
            What::Projects => projects(digit, out)?,
            What::ProjectTypes => project_types(digit, out)?,
            What::Products => products(digit, out)?,
            What::Boundaries => boundaries(digit, out)?,
            What::Facilities => {
                let path = "/facility/v1/_search";
                rows(digit, path, "Facility", "Facilities", out, "DIGITFacility")?;
            }
        }
    }
    Ok(())
}

/// Every row of a registry's search, to a file.
fn rows(
    digit: &Digit,
    path: &str,
    criteria: &str,
    key: &str,
    out: &Path,
    name: &'static str,
) -> Result<()> {
    let mut file = Records::create(out, name)?;
    let criteria = json!({criteria: {"tenantId": digit.tenant()}});
    let page = |limit: usize, offset: usize| {
        let (limit, offset) = (limit.to_string(), offset.to_string());
        let query = [
            ("tenantId", digit.tenant()),
            ("limit", &limit),
            ("offset", &offset),
        ];
        digit.search(path, &query, &criteria)
    };
    digit.pages(key, page, |row| file.write(row))?;
    file.finish()
}

fn products(digit: &Digit, out: &Path) -> Result<()> {
    let path = "/product/v1/_search";
    rows(digit, path, "Product", "Product", out, "DIGITProduct")?;
    let (path, variant) = ("/product/variant/v1/_search", "ProductVariant");
    rows(digit, path, variant, variant, out, "DIGITProductVariant")
}

fn campaigns(digit: &Digit, each: impl FnMut(&Value) -> Result<()>) -> Result<()> {
    let page = |limit: usize, offset: usize| {
        let criteria = json!({"CampaignDetails": {
            "tenantId": digit.tenant(),
            "isActive": true,
            // The console asks for no more than this.
            "pagination": {"limit": limit.min(100), "offset": offset,
                "sortBy": "createdTime", "sortOrder": "asc"},
        }});
        digit.search("/project-factory/v1/project-type/search", &[], &criteria)
    };
    digit.pages("CampaignDetails", page, each)
}

/// The project that each campaign made, and all those under it. The project
/// search needs an id or a campaign's number: it does not list a tenant's
/// projects.
fn projects(digit: &Digit, out: &Path) -> Result<()> {
    let text = |campaign: &Value, member: &str| {
        let text = campaign[member].as_str().filter(|text| !text.is_empty());
        text.map(str::to_string)
    };
    let mut roots: Vec<String> = Vec::new();
    let mut numbers: Vec<String> = Vec::new();
    // The numbers of campaigns that name their project.
    let mut named = HashSet::new();
    campaigns(digit, |campaign| {
        let number = text(campaign, "campaignNumber");
        match text(campaign, "projectId") {
            Some(project) => {
                roots.push(project);
                named.extend(number);
            }
            None => numbers.extend(number.filter(|number| !numbers.contains(number))),
        }
        Ok(())
    })?;
    numbers.retain(|number| !named.contains(number));
    let mut file = Records::create(out, "DIGITProject")?;
    let mut seen = HashSet::new();
    let by_id = roots.into_iter().map(|root| ("id", root));
    // Its projects can still name a campaign that does not name them.
    let by_number = numbers.into_iter().map(|number| ("referenceID", number));
    for (member, value) in by_id.chain(by_number) {
        if member == "id" && seen.contains(&value) {
            continue;
        }
        let criteria = json!({"Projects": [{"tenantId": digit.tenant(), member: value}]});
        let page = |limit: usize, offset: usize| {
            let (limit, offset) = (limit.to_string(), offset.to_string());
            let query = [
                ("tenantId", digit.tenant()),
                ("limit", &limit),
                ("offset", &offset),
                ("includeDescendants", "true"),
            ];
            digit.search("/project/v1/_search", &query, &criteria)
        };
        digit.pages("Project", page, |project| {
            write_projects(project.clone(), &mut seen, &mut file)
        })?;
    }
    file.finish()
}

fn list(value: &mut Value) -> Vec<Value> {
    match value.take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    }
}

/// A project and those in its `descendants`, a line each.
fn write_projects(
    mut project: Value,
    seen: &mut HashSet<String>,
    file: &mut Records,
) -> Result<()> {
    let descendants = project
        .as_object_mut()
        .and_then(|members| members.remove("descendants"))
        .map(|mut descendants| list(&mut descendants));
    let id = project["id"].as_str().unwrap_or_default().to_string();
    if seen.insert(id) {
        file.write(&project)?;
    }
    for descendant in descendants.unwrap_or_default() {
        write_projects(descendant, seen, file)?;
    }
    Ok(())
}

fn project_types(digit: &Digit, out: &Path) -> Result<()> {
    let mut file = Records::create(out, "DIGITProjectType")?;
    let page = |limit: usize, offset: usize| {
        let criteria = json!({"MdmsCriteria": {
            "tenantId": digit.tenant(),
            "schemaCode": "HCM-PROJECT-TYPES.projectTypes",
            "limit": limit.min(500),
            "offset": offset,
        }});
        digit.search("/mdms-v2/v2/_search", &[], &criteria)
    };
    digit.pages("mdms", page, |row| file.write(row))?;
    file.finish()
}

/// The tree of each hierarchy, from its root.
fn boundaries(digit: &Digit, out: &Path) -> Result<()> {
    let mut hierarchies: Vec<String> = Vec::new();
    let page = |limit: usize, offset: usize| {
        let criteria = json!({"BoundaryTypeHierarchySearchCriteria": {
            "tenantId": digit.tenant(), "limit": limit.min(100), "offset": offset,
        }});
        let path = "/boundary-service/boundary-hierarchy-definition/_search";
        digit.search(path, &[], &criteria)
    };
    digit.pages("BoundaryHierarchy", page, |hierarchy| {
        let name = hierarchy["hierarchyType"].as_str().map(str::to_string);
        hierarchies.extend(name.filter(|name| !hierarchies.contains(name)));
        Ok(())
    })?;
    let mut file = Records::create(out, "DIGITBoundaryTree")?;
    for hierarchy in &hierarchies {
        let query = [
            ("tenantId", digit.tenant()),
            ("hierarchyType", hierarchy),
            ("includeChildren", "true"),
        ];
        let path = "/boundary-service/boundary-relationships/_search";
        let mut got = digit.search(path, &query, &json!({}))?;
        for mut tree in list(&mut got["TenantBoundary"]) {
            if tree["hierarchyType"].is_null() {
                tree["hierarchyType"] = json!(hierarchy);
            }
            file.write(&tree)?;
        }
    }
    file.finish()
}
