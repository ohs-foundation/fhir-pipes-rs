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
/// search needs an id: it does not list a tenant's projects.
fn projects(digit: &Digit, out: &Path) -> Result<()> {
    let mut roots: Vec<String> = Vec::new();
    campaigns(digit, |campaign| {
        let project = campaign["projectId"].as_str().filter(|id| !id.is_empty());
        roots.extend(project.map(str::to_string));
        Ok(())
    })?;
    let mut file = Records::create(out, "DIGITProject")?;
    let mut seen = HashSet::new();
    for root in roots {
        if seen.contains(&root) {
            continue;
        }
        let query = [
            ("tenantId", digit.tenant()),
            ("limit", "1"),
            ("offset", "0"),
            ("includeDescendants", "true"),
        ];
        let criteria = json!({"Projects": [{"tenantId": digit.tenant(), "id": root}]});
        let mut got = digit.search("/project/v1/_search", &query, &criteria)?;
        for project in list(&mut got["Project"]) {
            write_projects(project, &mut seen, &mut file)?;
        }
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
