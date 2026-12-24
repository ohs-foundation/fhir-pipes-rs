// ABOUTME: Changes to a view's JSON that the builder makes: its columns, lists, conditions and resource type.
// ABOUTME: Holds no window code. Parts of a view that the builder does not know are left as they are.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::fields::{Node, column_path, keys_in, list_path};

/// What a `select` of a view does with the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Its columns are added to the rows there are.
    Plain,
    /// A row for each item of a list; `keep` also gives a row when it has none.
    Each { path: String, keep: bool },
    /// The rows of each of its parts, one after the other.
    Union,
    /// A row for each item at any depth of these paths.
    Repeat(String),
}

/// A part of a view, as the builder lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// A `select`, at this JSON pointer.
    Group {
        at: String,
        depth: usize,
        kind: Kind,
    },
    Column {
        at: String,
        depth: usize,
        name: String,
        path: String,
        ty: String,
    },
}

/// The groups and columns of a view, in the order of its columns.
pub fn parts(view: &Value) -> Vec<Part> {
    let mut parts = Vec::new();
    add_parts(&view["select"], "/select", 0, &mut parts);
    parts
}

fn add_parts(selects: &Value, at: &str, depth: usize, parts: &mut Vec<Part>) {
    for (i, select) in selects.as_array().into_iter().flatten().enumerate() {
        let at = format!("{at}/{i}");
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let kind = if select.get("forEach").is_some() {
            Kind::Each {
                path: text(&select["forEach"]),
                keep: false,
            }
        } else if select.get("forEachOrNull").is_some() {
            Kind::Each {
                path: text(&select["forEachOrNull"]),
                keep: true,
            }
        } else if let Some(paths) = select["repeat"].as_array() {
            let paths: Vec<&str> = paths.iter().filter_map(Value::as_str).collect();
            Kind::Repeat(paths.join(", "))
        } else if select.get("unionAll").is_some() {
            Kind::Union
        } else {
            Kind::Plain
        };
        let inside = depth + usize::from(kind != Kind::Plain);
        parts.push(Part::Group {
            at: at.clone(),
            depth,
            kind,
        });
        for (j, column) in select["column"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            parts.push(Part::Column {
                at: format!("{at}/column/{j}"),
                depth: inside,
                name: text(&column["name"]),
                path: text(&column["path"]),
                ty: text(&column["type"]),
            });
        }
        add_parts(&select["select"], &format!("{at}/select"), inside, parts);
        add_parts(
            &select["unionAll"],
            &format!("{at}/unionAll"),
            inside,
            parts,
        );
    }
}

/// The path of each condition on the resources.
pub fn conditions(view: &Value) -> Vec<String> {
    let all = view["where"].as_array().into_iter().flatten();
    all.map(|w| w["path"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The keys of the fields that the view's columns and lists go through.
pub fn used(view: &Value) -> HashSet<String> {
    fn add(selects: &Value, before: &str, used: &mut HashSet<String>) {
        for select in selects.as_array().into_iter().flatten() {
            let mut inside = before.to_string();
            let each = select.get("forEach").or(select.get("forEachOrNull"));
            if let Some(path) = each.and_then(Value::as_str) {
                let keys = keys_in(path);
                if let Some(last) = keys.last() {
                    inside = joined(before, last);
                }
                used.extend(keys.iter().map(|key| joined(before, key)));
            }
            for column in select["column"].as_array().into_iter().flatten() {
                let keys = keys_in(column["path"].as_str().unwrap_or_default());
                used.extend(keys.iter().map(|key| match key.as_str() {
                    // The resource's, wherever it is read.
                    "id" if column["path"] == "getResourceKey()" => key.clone(),
                    key => joined(&inside, key),
                }));
            }
            add(&select["select"], &inside, used);
            add(&select["unionAll"], &inside, used);
        }
    }
    let mut keys = HashSet::new();
    add(&view["select"], "", &mut keys);
    keys
}

fn joined(before: &str, key: &str) -> String {
    match before {
        "" => key.to_string(),
        before => format!("{before}.{key}"),
    }
}

/// Adds a column for a field. It goes to the innermost list of the view that
/// the field is in, or else to the columns of the resource. Gives its place.
pub fn add_field(view: &mut Value, field: &Node) -> String {
    let steps = field.steps.len();
    // The lists of the view whose items hold the field, by how many of the
    // field's steps lead to them.
    let mut found: Option<(usize, String)> = None;
    if field.key() != "id" {
        find_lists(&view["select"], "/select", "", &mut |at, inside| {
            let within = (1..steps).find(|n| {
                let part = Node {
                    steps: field.steps[..*n].to_vec(),
                    opens: true,
                    choice: false,
                };
                part.key() == inside
            });
            if let Some(within) = within
                && found.as_ref().is_none_or(|(best, _)| within > *best)
            {
                found = Some((within, at.to_string()));
            }
        });
    }
    let (within, group) = found.unwrap_or_else(|| (0, plain_group(view)));
    let name = free_name(view, &names_for(field));
    let mut column = Map::new();
    column.insert("name".into(), name.into());
    column.insert("path".into(), column_path(field, within).into());
    let ty = field.steps.last().and_then(|step| step.ty.clone());
    match ty {
        _ if field.is_reference() || field.key() == "id" => {
            column.insert("type".into(), "string".into());
        }
        Some(ty) => {
            column.insert("type".into(), ty.into());
        }
        None => {}
    }
    push_column(view, &group, column.into())
}

/// Adds an empty column to the resource's own, or to the group at `group`.
pub fn add_column(view: &mut Value, group: Option<&str>) -> String {
    let group = group.map_or_else(|| plain_group(view), str::to_string);
    let name = free_name(view, &["column".to_string()]);
    push_column(view, &group, json!({"name": name, "path": ""}))
}

/// Adds a list whose items are rows. It has a column for each value that
/// `first` gives, so that the view can run.
pub fn add_list(view: &mut Value, list: &Node, first: &[Node]) {
    if !view["select"].is_array() {
        view["select"] = json!([]);
    }
    let within = list.steps.len();
    let mut columns = Vec::new();
    for field in first {
        // `value` alone says too little in a table of other things too.
        let names = names_for(field);
        let name = free_name(
            view,
            names.get(1..).filter(|n| !n.is_empty()).unwrap_or(&names),
        );
        let mut column = json!({"name": name, "path": column_path(field, within)});
        if let Some(ty) = field.steps.last().and_then(|step| step.ty.clone()) {
            column["type"] = if field.is_reference() {
                "string".into()
            } else {
                ty.into()
            };
        }
        columns.push(column);
    }
    if let Some(selects) = view["select"].as_array_mut() {
        selects.push(json!({"forEach": list_path(list, 0), "column": columns}));
    }
}

fn find_lists(selects: &Value, at: &str, before: &str, found: &mut impl FnMut(&str, &str)) {
    for (i, select) in selects.as_array().into_iter().flatten().enumerate() {
        let at = format!("{at}/{i}");
        let each = select.get("forEach").or(select.get("forEachOrNull"));
        let inside = match each.and_then(Value::as_str) {
            Some(path) => match keys_in(path).last() {
                Some(key) => joined(before, key),
                None => continue,
            },
            None => before.to_string(),
        };
        if each.is_some() {
            found(&at, &inside);
        }
        find_lists(&select["select"], &format!("{at}/select"), &inside, found);
    }
}

/// The first `select` that only has columns, made when there is none.
fn plain_group(view: &mut Value) -> String {
    let special = ["forEach", "forEachOrNull", "repeat", "unionAll"];
    let is_plain = |select: &Value| special.iter().all(|key| select.get(key).is_none());
    if !view["select"].is_array() {
        view["select"] = json!([]);
    }
    let Some(selects) = view["select"].as_array_mut() else {
        return "/select/0".to_string();
    };
    let at = selects.iter().position(is_plain).unwrap_or_else(|| {
        selects.insert(0, json!({"column": []}));
        0
    });
    format!("/select/{at}")
}

fn push_column(view: &mut Value, group: &str, column: Value) -> String {
    let mut at = 0;
    if let Some(group) = view.pointer_mut(group).and_then(Value::as_object_mut) {
        let columns = group.entry("column").or_insert_with(|| json!([]));
        if let Some(columns) = columns.as_array_mut() {
            at = columns.len();
            columns.push(column);
        }
    }
    format!("{group}/column/{at}")
}

/// Names for a field's column, the shortest first: `family`, `name_family`.
fn names_for(field: &Node) -> Vec<String> {
    let mut steps: Vec<String> = field.steps.iter().map(|step| snake(&step.name)).collect();
    if field.is_reference()
        && let Some(last) = steps.last_mut()
    {
        last.push_str("_id");
    }
    let from = |n: usize| steps[n..].join("_");
    (0..steps.len()).rev().map(from).collect()
}

fn snake(name: &str) -> String {
    let mut snake = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            snake.push('_');
        }
        snake.push(c.to_ascii_lowercase());
    }
    snake
}

/// The first of `names` that no column has, or the last with a number.
fn free_name(view: &Value, names: &[String]) -> String {
    let taken: HashSet<String> = parts(view)
        .into_iter()
        .filter_map(|part| match part {
            Part::Column { name, .. } => Some(name.to_ascii_lowercase()),
            Part::Group { .. } => None,
        })
        .collect();
    let free = |name: &String| !taken.contains(&name.to_ascii_lowercase());
    if let Some(name) = names.iter().find(|name| free(name)) {
        return name.clone();
    }
    let last = names.last().map_or("column", String::as_str);
    let mut numbered = (2..).map(|n| format!("{last}_{n}"));
    numbered.find(free).unwrap_or_default()
}

/// Sets a text field of the object at `at`; an empty one is taken out unless
/// a column must have it.
pub fn set_text(view: &mut Value, at: &str, field: &str, text: &str) {
    let Some(object) = view.pointer_mut(at).and_then(Value::as_object_mut) else {
        return;
    };
    if text.is_empty() && field == "type" {
        object.shift_remove(field);
    } else {
        object.insert(field.to_string(), text.into());
    }
}

/// Whether a list with no items still gives a row.
pub fn keep_empty(view: &mut Value, at: &str, keep: bool) {
    let (from, to) = match keep {
        true => ("forEach", "forEachOrNull"),
        false => ("forEachOrNull", "forEach"),
    };
    let Some(object) = view.pointer_mut(at).and_then(Value::as_object_mut) else {
        return;
    };
    // In the same place among the others.
    *object = std::mem::take(object)
        .into_iter()
        .map(|(name, value)| (if name == from { to.to_string() } else { name }, value))
        .collect();
}

/// Takes out what is at `at`, an item of a list. A list of conditions that
/// is then empty goes too.
pub fn remove(view: &mut Value, at: &str) {
    if let Some((list, i)) = item(view, at) {
        list.remove(i);
        if list.is_empty()
            && at.starts_with("/where/")
            && let Some(view) = view.as_object_mut()
        {
            view.shift_remove("where");
        }
    }
}

/// Moves an item of a list one place up or down. Gives its new place.
pub fn shift(view: &mut Value, at: &str, down: bool) -> String {
    if let Some((list, i)) = item(view, at) {
        let to = if down { i + 1 } else { i.wrapping_sub(1) };
        if to < list.len() {
            list.swap(i, to);
            let list_at = at.rsplit_once('/').map_or("", |(list, _)| list);
            return format!("{list_at}/{to}");
        }
    }
    at.to_string()
}

fn item<'a>(view: &'a mut Value, at: &str) -> Option<(&'a mut Vec<Value>, usize)> {
    let (list, i) = at.rsplit_once('/')?;
    let list = view.pointer_mut(list)?.as_array_mut()?;
    let i = i.parse().ok().filter(|i| *i < list.len())?;
    Some((list, i))
}

/// Adds a condition with no path yet. Gives its place.
pub fn add_condition(view: &mut Value) -> String {
    if !view["where"].is_array() {
        view["where"] = json!([]);
        // It is read before the columns.
        if let Some(object) = view.as_object_mut()
            && let Some(columns) = object.shift_remove("select")
        {
            object.insert("select".into(), columns);
        }
    }
    let conditions = view["where"].as_array_mut();
    let at = conditions.map_or(0, |all| {
        all.push(json!({"path": ""}));
        all.len() - 1
    });
    format!("/where/{at}")
}

/// The JSON of a view, with each short object or list of plain values on one
/// line, so that a column takes one.
pub fn text(view: &Value) -> String {
    let mut text = String::new();
    write(view, 0, &mut text);
    text.push('\n');
    text
}

fn write(value: &Value, indent: usize, text: &mut String) {
    /// The longest line that a column gets.
    const LINE: usize = 100;
    let plain = |value: &Value| !matches!(value, Value::Object(_) | Value::Array(_));
    let items: Vec<(Option<&String>, &Value)> = match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (Some(name), value))
            .collect(),
        Value::Array(all) => all.iter().map(|value| (None, value)).collect(),
        _ => Vec::new(),
    };
    let (open, close) = match value {
        Value::Object(_) => ('{', '}'),
        Value::Array(_) => ('[', ']'),
        other => return text.push_str(&other.to_string()),
    };
    let start =
        |name: Option<&String>| name.map_or(String::new(), |name| format!("{}: ", json!(name)));
    if items.iter().all(|(_, value)| plain(value)) {
        let line = items
            .iter()
            .map(|(name, value)| format!("{}{value}", start(*name)));
        let line = line.collect::<Vec<_>>().join(", ");
        if indent + line.chars().count() < LINE {
            text.push(open);
            text.push_str(&line);
            text.push(close);
            return;
        }
    }
    text.push(open);
    for (i, (name, value)) in items.iter().enumerate() {
        text.push_str(if i == 0 { "\n" } else { ",\n" });
        text.push_str(&" ".repeat(indent + 2));
        text.push_str(&start(*name));
        write(value, indent + 2, text);
    }
    text.push('\n');
    text.push_str(&" ".repeat(indent));
    text.push(close);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::tests::{filled, node, types};

    fn view() -> Value {
        json!({"resourceType": "ViewDefinition", "name": "V", "meta": {"tag": [{"code": "x"}]},
        "resource": "Observation", "select": [
            {"column": [{"name": "id", "path": "getResourceKey()", "tag": [{"name": "k"}]}]},
            {"forEach": "component.where(code = 'a')", "column": [
                {"name": "value", "path": "value.ofType(Quantity).value", "type": "decimal"}
            ]}
        ]})
    }

    fn columns(view: &Value) -> Vec<String> {
        let parts = parts(view).into_iter();
        parts
            .filter_map(|part| match part {
                Part::Column {
                    at, name, path, ty, ..
                } => Some(format!("{at} {name} {path} {ty}")),
                Part::Group { .. } => None,
            })
            .collect()
    }

    #[test]
    fn a_field_goes_to_the_list_that_holds_it() {
        let (types, filled) = (types(), filled());
        let mut view = view();
        let mut add = |key: &str| {
            let at = add_field(&mut view, &node(&types, &filled, key));
            columns(&view)
                .into_iter()
                .find(|c| c.starts_with(&at))
                .unwrap()
        };
        assert_eq!(add("status"), "/select/0/column/1 status status code");
        assert_eq!(
            add("component.valueQuantity.unit"),
            "/select/1/column/1 unit value.ofType(Quantity).unit string"
        );
        // A name is used once.
        assert_eq!(
            add("valueQuantity.value"),
            "/select/0/column/2 value_value value.ofType(Quantity).value decimal"
        );
        assert_eq!(
            add("subject"),
            "/select/0/column/3 subject_id subject.getReferenceKey() string"
        );
        assert_eq!(
            add("subject"),
            "/select/0/column/4 subject_id_2 subject.getReferenceKey() string"
        );
        // What the builder does not know is kept.
        assert_eq!(view["meta"]["tag"][0]["code"], "x");
        assert_eq!(view["select"][0]["column"][0]["tag"][0]["name"], "k");
    }

    #[test]
    fn a_view_with_no_columns_of_its_own_gets_a_place_for_them() {
        let mut view = json!({"select": [{"forEach": "a", "column": []}]});
        assert_eq!(add_column(&mut view, None), "/select/0/column/0");
        assert_eq!(view["select"][1]["forEach"], "a");
        assert_eq!(
            add_column(&mut view, Some("/select/1")),
            "/select/1/column/0"
        );
        assert_eq!(view["select"][1]["column"][0]["name"], "column_2");
        assert_eq!(add_column(&mut json!({}), None), "/select/0/column/0");
    }

    #[test]
    fn a_list_starts_with_columns_that_can_run() {
        let (types, filled) = (types(), filled());
        let mut view = view();
        let list = node(&types, &filled, "component");
        let first = [node(&types, &filled, "component.valueQuantity.unit")];
        add_list(&mut view, &list, &first);
        let expected = json!({"forEach": "component", "column": [
            {"name": "value_unit", "path": "value.ofType(Quantity).unit", "type": "string"}
        ]});
        assert_eq!(view["select"][2], expected);

        keep_empty(&mut view, "/select/2", true);
        let kind = |view: &Value| match &parts(view)[..] {
            [.., Part::Group { kind, .. }, Part::Column { depth: 1, .. }] => kind.clone(),
            other => panic!("{other:?}"),
        };
        let each = |keep| Kind::Each {
            path: "component".to_string(),
            keep,
        };
        assert_eq!(kind(&view), each(true));
        keep_empty(&mut view, "/select/2", false);
        assert_eq!(view["select"][2], expected);
    }

    #[test]
    fn parts_are_moved_changed_and_removed() {
        let mut view = view();
        add_column(&mut view, None);
        let at = shift(&mut view, "/select/0/column/1", false);
        assert_eq!(at, "/select/0/column/0");
        assert_eq!(shift(&mut view, &at, false), at);
        assert_eq!(
            shift(&mut view, "/select/0/column/1", true),
            "/select/0/column/1"
        );
        set_text(&mut view, &at, "path", "status");
        set_text(&mut view, &at, "type", "code");
        assert_eq!(columns(&view)[0], "/select/0/column/0 column status code");
        set_text(&mut view, &at, "type", "");
        assert!(view.pointer(&at).unwrap().get("type").is_none());
        remove(&mut view, "/select/0/column/1");
        assert_eq!(columns(&view).len(), 2);

        assert_eq!(add_condition(&mut view), "/where/0");
        set_text(&mut view, "/where/0", "path", "status = 'final'");
        assert_eq!(conditions(&view), ["status = 'final'"]);
        let names: Vec<&String> = view.as_object().unwrap().keys().collect();
        assert_eq!(names[names.len() - 2..], ["where", "select"]);
        remove(&mut view, "/where/0");
        assert!(view.get("where").is_none());
    }

    #[test]
    fn fields_in_use_are_those_that_paths_go_through() {
        let mut used: Vec<String> = used(&view()).into_iter().collect();
        used.sort();
        let expected = [
            "component",
            "component.value",
            "component.valueQuantity",
            "component.valueQuantity.value",
            "id",
        ];
        assert_eq!(used, expected);
    }

    #[test]
    fn a_column_is_written_on_one_line() {
        let view = json!({"name": "V", "fhirVersion": ["4.0.1"], "select": [{"column": [
            {"name": "id", "path": "getResourceKey()"},
            {"name": "long", "path": "x".repeat(100)}
        ]}], "where": []});
        let expected = format!(
            r#"{{
  "name": "V",
  "fhirVersion": ["4.0.1"],
  "select": [
    {{
      "column": [
        {{"name": "id", "path": "getResourceKey()"}},
        {{
          "name": "long",
          "path": "{}"
        }}
      ]
    }}
  ],
  "where": []
}}
"#,
            "x".repeat(100)
        );
        assert_eq!(text(&view), expected);
        assert_eq!(serde_json::from_str::<Value>(&text(&view)).unwrap(), view);
    }
}
