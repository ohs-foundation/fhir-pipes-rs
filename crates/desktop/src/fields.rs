// ABOUTME: The fields of a FHIR resource type as a tree, and how many of a sample's resources have each filled in.
// ABOUTME: Holds no window code. `fhir-pipes views fields` gives the types; a path to a field is made here.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

/// What `fhir-pipes views fields <type> --json` prints.
#[derive(Debug, Clone, Deserialize)]
pub struct Types {
    #[serde(rename = "type")]
    pub root: String,
    fields: HashMap<String, Vec<Field>>,
}

#[derive(Debug, Clone, Deserialize)]
struct Field {
    name: String,
    #[serde(default)]
    list: bool,
    /// `None` when it has a choice of types, or FHIR versions differ on it.
    #[serde(rename = "type")]
    ty: Option<String>,
    #[serde(default)]
    choice: Vec<String>,
}

/// One step to a field.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Step {
    pub name: String,
    pub list: bool,
    /// Its type; for a field with a choice of types, the chosen one.
    pub ty: Option<String>,
    /// Whether `ty` was chosen from several.
    pub chosen: bool,
}

impl Step {
    /// Its name in JSON: `valueQuantity` for `value` as a Quantity.
    fn json_name(&self) -> String {
        match &self.ty {
            Some(ty) if self.chosen => format!("{}{}", self.name, capital(ty)),
            _ => self.name.clone(),
        }
    }
}

/// A field with the steps that lead to it from the resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub steps: Vec<Step>,
    /// Whether it has fields of its own.
    pub opens: bool,
    /// Whether it still has a choice of types, which its own nodes are.
    pub choice: bool,
}

impl Node {
    pub fn name(&self) -> &str {
        self.steps.last().map_or("", |step| step.name.as_str())
    }

    /// Its place among the names of JSON, such as `component.valueQuantity`.
    pub fn key(&self) -> String {
        key(&self.steps)
    }

    /// What it holds, in a word.
    pub fn about(&self) -> String {
        let last = self.steps.last();
        if last.is_some_and(|step| step.list) {
            return "list".to_string();
        }
        if self.choice {
            return "several types".to_string();
        }
        let ty = last.and_then(|step| step.ty.as_deref());
        match ty {
            // A part of the resource that has no type of its own.
            Some(ty) if ty.contains('.') => "group".to_string(),
            Some(ty) => ty.to_string(),
            None => String::new(),
        }
    }

    /// Whether a column can hold it.
    pub fn is_value(&self) -> bool {
        !self.choice && (!self.opens || self.is_reference())
    }

    pub fn is_reference(&self) -> bool {
        self.steps
            .last()
            .is_some_and(|step| step.ty.as_deref() == Some("Reference"))
    }
}

fn key(steps: &[Step]) -> String {
    let names: Vec<String> = steps.iter().map(Step::json_name).collect();
    names.join(".")
}

fn capital(name: &str) -> String {
    let mut letters = name.chars();
    let first = letters.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

impl Types {
    /// The fields under `steps`, those of the resource when it is empty. Of a
    /// field with a choice of types, those that `filled` has are given, or
    /// else the field itself.
    pub fn under(&self, node: Option<&Node>, filled: &Filled) -> Vec<Node> {
        let before = node.map_or(&[][..], |node| &node.steps);
        if let Some(node) = node.filter(|node| node.choice) {
            return self.choices(node);
        }
        let owner = match before.last() {
            None => Some(self.root.as_str()),
            Some(step) => step.ty.as_deref(),
        };
        let fields = owner.and_then(|owner| self.fields.get(owner));
        let mut nodes = Vec::new();
        for field in fields.into_iter().flatten() {
            let mut steps = before.to_vec();
            steps.push(Step {
                name: field.name.clone(),
                list: field.list,
                ty: field.ty.clone(),
                chosen: false,
            });
            let node = Node {
                opens: self.opens(field.ty.as_deref()) || !field.choice.is_empty(),
                choice: !field.choice.is_empty(),
                steps,
            };
            if node.choice {
                let used = self.choices(&node).into_iter();
                let used: Vec<Node> = used.filter(|n| filled.count(&n.key()) > 0).collect();
                if !used.is_empty() {
                    nodes.extend(used);
                    continue;
                }
            }
            nodes.push(node);
        }
        nodes
    }

    fn opens(&self, ty: Option<&str>) -> bool {
        ty.is_some_and(|ty| self.fields.contains_key(ty))
    }

    /// A field with a choice of types, as each of them.
    fn choices(&self, node: &Node) -> Vec<Node> {
        let Some((last, before)) = node.steps.split_last() else {
            return Vec::new();
        };
        let owner = before
            .last()
            .map_or(Some(self.root.as_str()), |step| step.ty.as_deref());
        let fields = owner.and_then(|owner| self.fields.get(owner));
        let field = fields.into_iter().flatten().find(|f| f.name == last.name);
        let types = field.map_or(&[][..], |field| &field.choice);
        types
            .iter()
            .map(|ty| {
                let mut steps = before.to_vec();
                steps.push(Step {
                    ty: Some(ty.clone()),
                    chosen: true,
                    ..last.clone()
                });
                Node {
                    steps,
                    opens: self.opens(Some(ty)),
                    choice: false,
                }
            })
            .collect()
    }
}

/// How many resources of a sample have each field, by its key.
#[derive(Debug, Clone, Default)]
pub struct Filled {
    pub resources: usize,
    counts: HashMap<String, usize>,
}

impl Filled {
    pub fn of<'a>(resources: impl Iterator<Item = &'a str>) -> Filled {
        let mut filled = Filled::default();
        for resource in resources {
            let Ok(resource) = serde_json::from_str::<Value>(resource) else {
                continue;
            };
            filled.resources += 1;
            let mut keys = HashSet::new();
            add_keys(&resource, "", &mut keys);
            for key in keys {
                *filled.counts.entry(key).or_default() += 1;
            }
        }
        filled
    }

    pub fn count(&self, key: &str) -> usize {
        self.counts.get(key).copied().unwrap_or(0)
    }

    /// Such as `83%`, and `<1%` for a field that few have.
    pub fn percent(&self, key: &str) -> String {
        let count = self.count(key);
        match (count * 100).checked_div(self.resources) {
            None => String::new(),
            Some(0) if count > 0 => "<1%".to_string(),
            Some(percent) => format!("{percent}%"),
        }
    }
}

fn add_keys(value: &Value, before: &str, keys: &mut HashSet<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                let key = match before {
                    "" => name.clone(),
                    before => format!("{before}.{name}"),
                };
                add_keys(value, &key, keys);
                keys.insert(key);
            }
        }
        Value::Array(all) => all.iter().for_each(|value| add_keys(value, before, keys)),
        _ => {}
    }
}

/// The FHIRPath of a column for the field, from the field that `within` has
/// the steps of. The first item is taken of each list on the way.
pub fn column_path(node: &Node, within: usize) -> String {
    let steps = node.steps.get(within..).unwrap_or_default();
    if let [Step { name, .. }] = node.steps.as_slice()
        && name == "id"
    {
        return "getResourceKey()".to_string();
    }
    let mut path = path_of(steps, true);
    if node.is_reference() {
        path.push_str(".getReferenceKey()");
    }
    path
}

/// The FHIRPath of the items of a list, from the field that `within` has the
/// steps of.
pub fn list_path(node: &Node, within: usize) -> String {
    path_of(node.steps.get(within..).unwrap_or_default(), false)
}

fn path_of(steps: &[Step], first: bool) -> String {
    if steps.is_empty() {
        return "$this".to_string();
    }
    let step = |step: &Step| {
        let mut path = step.name.clone();
        if let Some(ty) = step.ty.as_deref().filter(|_| step.chosen) {
            path.push_str(&format!(".ofType({ty})"));
        }
        if first && step.list {
            path.push_str(".first()");
        }
        path
    };
    steps.iter().map(step).collect::<Vec<_>>().join(".")
}

/// The keys of the fields that a path goes through: `component.valueQuantity`
/// for `component.where(...).value.ofType(Quantity)`. What it reads inside
/// brackets is not followed.
pub fn keys_in(path: &str) -> Vec<String> {
    let mut steps: Vec<String> = Vec::new();
    let mut key = String::new();
    let mut keys = Vec::new();
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut step = String::new();
    for c in path.chars() {
        match c {
            '\'' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
        if c == '.' && depth == 0 && !quoted {
            steps.push(std::mem::take(&mut step));
        } else {
            step.push(c);
        }
    }
    steps.push(step);
    for step in steps {
        let step = step.trim();
        if let Some(ty) = step.strip_prefix("ofType(") {
            key.push_str(&capital(ty.trim_end_matches(')').trim()));
            keys.push(key.clone());
            continue;
        }
        if step == "getResourceKey()" {
            keys.push("id".to_string());
        }
        // `name[0]` goes through `name`.
        let name = step.split('[').next().unwrap_or(step);
        let is_name = name.chars().all(|c| c.is_ascii_alphanumeric());
        if name.is_empty() || !is_name {
            // A function gives what it is called on; anything else ends it.
            if step.ends_with(')') || step == "$this" {
                continue;
            }
            break;
        }
        if !key.is_empty() {
            key.push('.');
        }
        key.push_str(name);
        keys.push(key.clone());
    }
    keys
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn types() -> Types {
        serde_json::from_value(json!({"type": "Observation", "fields": {
            "Observation": [
                {"name": "id", "type": "string"},
                {"name": "status", "type": "code"},
                {"name": "subject", "type": "Reference"},
                {"name": "component", "list": true, "type": "Observation.component"},
                {"name": "value", "choice": ["Quantity", "string"]}
            ],
            "Observation.component": [{"name": "value", "choice": ["Quantity", "string"]}],
            "Quantity": [{"name": "value", "type": "decimal"}, {"name": "unit", "type": "string"}],
            "Reference": [{"name": "display", "type": "string"}]
        }}))
        .unwrap()
    }

    pub fn filled() -> Filled {
        let resources = [
            r#"{"id": "a", "status": "final", "valueQuantity": {"value": 1}}"#,
            r#"{"id": "b", "component": [{"valueQuantity": {"value": 1}}, {"valueQuantity": {}}]}"#,
            "not JSON",
        ];
        Filled::of(resources.into_iter())
    }

    /// The node with this key, opening those on the way to it.
    pub fn node(types: &Types, filled: &Filled, wanted: &str) -> Node {
        let mut nodes = types.under(None, filled);
        loop {
            let on_the_way = |n: &Node| {
                let rest = wanted.strip_prefix(&n.key());
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            };
            let at = nodes.iter().position(on_the_way).unwrap();
            let node = nodes.swap_remove(at);
            if node.key() == wanted {
                return node;
            }
            nodes = types.under(Some(&node), filled);
        }
    }

    #[test]
    fn a_choice_of_types_is_shown_as_those_the_data_has() {
        let (types, filled) = (types(), filled());
        let shown = |filled: &Filled| -> Vec<(String, String)> {
            let nodes = types.under(None, filled);
            nodes.iter().map(|n| (n.key(), n.about())).collect()
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            shown(&filled)[3..],
            [pair("component", "list"), pair("valueQuantity", "Quantity")]
        );
        let none = Filled::default();
        assert_eq!(shown(&none)[4], pair("value", "several types"));
        let value = types.under(None, &none).pop().unwrap();
        let keys: Vec<String> = types
            .under(Some(&value), &none)
            .iter()
            .map(Node::key)
            .collect();
        assert_eq!(keys, ["valueQuantity", "valueString"]);
    }

    #[test]
    fn a_field_is_counted_once_for_each_resource() {
        let filled = filled();
        assert_eq!(filled.resources, 2);
        assert_eq!(filled.percent("id"), "100%");
        assert_eq!(filled.percent("component.valueQuantity"), "50%");
        assert_eq!(filled.percent("subject"), "0%");
        assert_eq!(Filled::default().percent("id"), "");
        let many = (0..201).map(|i| if i == 0 { r#"{"a":1}"# } else { "{}" });
        assert_eq!(Filled::of(many).percent("a"), "<1%");
    }

    #[test]
    fn a_field_becomes_a_path_that_gives_one_value() {
        let (types, filled) = (types(), filled());
        let path = |key: &str, within| column_path(&node(&types, &filled, key), within);
        assert_eq!(path("id", 0), "getResourceKey()");
        assert_eq!(path("status", 0), "status");
        assert_eq!(path("subject", 0), "subject.getReferenceKey()");
        assert_eq!(path("subject.display", 0), "subject.display");
        assert_eq!(
            path("component.valueQuantity.unit", 0),
            "component.first().value.ofType(Quantity).unit"
        );
        assert_eq!(
            path("component.valueQuantity.unit", 1),
            "value.ofType(Quantity).unit"
        );
        let component = node(&types, &filled, "component");
        assert_eq!(list_path(&component, 0), "component");
        assert!(!component.is_value());
        assert!(node(&types, &filled, "subject").is_value());
    }

    #[test]
    fn a_path_says_which_fields_it_goes_through() {
        let all = |path: &str| keys_in(path).join(" ");
        assert_eq!(
            all("component.where(code.coding.code = 'a.b)').value.ofType(Quantity).value.first()"),
            "component component.value component.valueQuantity component.valueQuantity.value"
        );
        assert_eq!(all("getResourceKey()"), "id");
        assert_eq!(all("name[0].family"), "name name.family");
        assert_eq!(all("subject.getReferenceKey(Patient)"), "subject");
        assert_eq!(all("a.b + 1"), "a");
    }
}
