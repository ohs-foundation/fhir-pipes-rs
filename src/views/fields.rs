//! `views fields`: the fields of a FHIR type, for writing the paths of a view.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use fhir_pipes_sof::fhir_model::{self, ElementType, Kind};
use serde_json::{Map, Value, json};

use crate::error::usage;

/// Print the fields of `type_name`, or the resource types when there is none.
/// As JSON, a type comes with every type that its fields lead to.
pub(super) fn run(type_name: Option<&str>, json: bool) -> Result<()> {
    let Some(name) = type_name else {
        let names: Vec<&str> = fhir_model::resource_types().collect();
        if json {
            println!("{}", json!(names));
        } else {
            names.iter().for_each(|name| println!("{name}"));
        }
        return Ok(());
    };
    let primitive = fhir_model::type_kind(name) == Some(Kind::Primitive);
    if primitive || fhir_model::elements(name).next().is_none() {
        return Err(usage(anyhow!("{name} is not a FHIR type with fields")));
    }
    if json {
        println!("{}", json!({"type": name, "fields": fields_from(name)}));
        return Ok(());
    }
    for (field, repeats, ty) in fhir_model::elements(name) {
        let list = if repeats { ", a list" } else { "" };
        println!("{field}: {}{list}", described(ty));
    }
    Ok(())
}

fn described(ty: &ElementType) -> String {
    match ty {
        ElementType::Named(ty) => plain(ty),
        ElementType::Choice(types) => types.join(" or "),
        ElementType::Backbone(_) => "BackboneElement".to_string(),
        ElementType::Unknown => "differs between R4 and R5".to_string(),
    }
}

/// A type by its FHIR name: `string` for `System.String`.
fn plain(ty: &str) -> String {
    match ty.strip_prefix("System.") {
        Some(system) => {
            let mut letters = system.chars();
            let first = letters.next().map(|c| c.to_ascii_lowercase());
            first.into_iter().chain(letters).collect()
        }
        None => ty.to_string(),
    }
}

/// The fields of `root` and of each type they lead to, by the type's name. A
/// backbone element is a type here, named by its path (`Patient.contact`).
fn fields_from(root: &str) -> BTreeMap<String, Vec<Value>> {
    let mut found = BTreeMap::new();
    let mut left = vec![root.to_string()];
    while let Some(owner) = left.pop() {
        // A primitive's own fields are not ones that a path goes on to, and
        // they lead back to it.
        let primitive = fhir_model::type_kind(&owner) == Some(Kind::Primitive);
        if primitive || found.contains_key(&owner) {
            continue;
        }
        let mut fields = Vec::new();
        for (name, repeats, ty) in fhir_model::elements(&owner) {
            let mut field = Map::new();
            let name = name.strip_suffix("[x]").unwrap_or(name);
            field.insert("name".into(), name.into());
            if repeats {
                field.insert("list".into(), true.into());
            }
            match ty {
                ElementType::Named(ty) => {
                    left.push(ty.to_string());
                    field.insert("type".into(), plain(ty).into());
                }
                ElementType::Backbone(path) => {
                    left.push(path.to_string());
                    field.insert("type".into(), (*path).into());
                }
                ElementType::Choice(types) => {
                    left.extend(types.iter().map(ToString::to_string));
                    field.insert("choice".into(), json!(types));
                }
                ElementType::Unknown => {}
            }
            fields.push(field.into());
        }
        if !fields.is_empty() {
            found.insert(owner, fields);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_comes_with_those_its_fields_lead_to() {
        let types = fields_from("Observation");
        let field = |owner: &str, name: &str| {
            let fields = &types[owner];
            fields.iter().find(|f| f["name"] == name).unwrap().clone()
        };
        assert_eq!(
            field("Observation", "status"),
            json!({"name": "status", "type": "code"})
        );
        assert_eq!(
            field("Observation", "component"),
            json!({"name": "component", "list": true, "type": "Observation.component"})
        );
        let value = field("Observation.component", "value");
        let choice = value["choice"].as_array().unwrap();
        assert!(choice.contains(&json!("Quantity")), "{value}");
        assert_eq!(field("Quantity", "value")["type"], "decimal");
        assert_eq!(field("CodeableConcept", "coding")["list"], true);
        assert!(!types.contains_key("code"));
        assert!(!types.contains_key("Patient"));
    }

    #[test]
    fn a_type_without_fields_is_the_operators_to_fix() {
        for name in ["Patients", "code", ""] {
            let err = run(Some(name), true).unwrap_err();
            assert_eq!(crate::error::exit_code(&err), 2, "{name}: {err:#}");
        }
        run(Some("Patient"), false).unwrap();
        run(None, true).unwrap();
        assert!(fhir_model::resource_types().any(|name| name == "Patient"));
        assert!(fhir_model::resource_types().all(|name| name != "DomainResource"));
    }
}
