//! Static validation of a ViewDefinition's FHIRPath selectors against FHIR
//! element information ([`ElementModel`]): the column, `where` and `forEach`
//! selectors are parsed with the FHIRPath parser and walked against the
//! model, so unknown elements and un-narrowed collections are reported
//! before any data is read (FH01–FH05).

use std::ops::Range;

use fhir_pipes_sof::fhir_model::{self, Release};
use fhir_pipes_sof::{SelectColumn, ViewDefinition};
use octofhir_fhirpath::{ExpressionNode, parse_ast};

use crate::finding::{Finding, Severity};
use crate::model::{CoreTypes, CoreTypesOf, ElementKind, ElementModel};
use crate::paths::lint_paths;
use crate::walk;

/// One navigation step extracted from a FHIRPath selector.
#[derive(Clone)]
enum Step {
    /// A property navigation (`.name`).
    Field(String),
    /// A function that reduces a collection to a single item (`first()`, `[0]`).
    Collapse,
    /// `ofType(T)` — narrows a choice; deeper navigation is not resolved.
    OfType,
    /// Any other function. `where()` and `tail()` keep the collection;
    /// everything else ends resolvable navigation.
    Func(String),
}

impl Step {
    /// Whether it leaves one value of however many it gets, so the arrays
    /// before it do not reach the column.
    fn reduces(&self) -> bool {
        match self {
            Step::Collapse => true,
            Step::Func(name) => REDUCING.contains(&name.as_str()),
            Step::Field(_) | Step::OfType => false,
        }
    }
}

/// Functions, besides the ones that are a [`Step::Collapse`], that yield one
/// value for a collection.
const REDUCING: &[&str] = &[
    "aggregate",
    "all",
    "allFalse",
    "allTrue",
    "anyFalse",
    "anyTrue",
    "avg",
    "count",
    "empty",
    "exists",
    "hasValue",
    "isDistinct",
    "join",
    "max",
    "min",
    "subsetOf",
    "sum",
    "supersetOf",
];

/// Lint a ViewDefinition against the FHIR R4 and R5 core types built into
/// fhir-pipes-sof: structural validation, [`lint_paths`], and
/// [`lint_selectors`] with [`CoreTypes`]. An element that is a list in only one
/// of R4 and R5 is taken as the view's `fhirVersion` has it; when that names
/// neither, or both, it is not reported as a list. Needs no FHIR package.
pub fn lint_core(view: &ViewDefinition) -> Vec<Finding> {
    let mut findings = crate::structure::validate_structure(view);
    // Without a known type, no selector can be checked.
    if !view.resource.trim().is_empty() && !fhir_model::is_type(&view.resource) {
        findings.push(unknown_type(&view.resource));
    }
    findings.extend(lint_paths(view));
    findings.extend(match Release::of(&view.fhir_version) {
        Some(release) => lint_selectors(view, &CoreTypesOf(release)),
        None => lint_selectors(view, &CoreTypes),
    });
    findings
}

/// Validate the ViewDefinition's FHIRPath selectors against `model`.
pub fn lint_selectors(view: &ViewDefinition, model: &dyn ElementModel) -> Vec<Finding> {
    let mut findings = Vec::new();
    let resource = view.resource.as_str();
    for (pointer, select) in walk::top(view) {
        walk_select(select, &pointer, resource, Some(&[]), model, &mut findings);
    }
    // A where path is a filter: it may go through arrays.
    for (i, w) in view.where_.iter().enumerate() {
        let selector = Selector {
            path: &w.path,
            location: &w.path,
            pointer: format!("/where/{i}/path"),
            shape: Shape::Any,
        };
        selector.check(resource, &[], model, &mut findings);
    }
    findings
}

/// `prefix` is the steps of the `forEach` paths above `select`, each item
/// one value; `None` when one of them cannot be followed (or under `repeat`),
/// and the selectors below are not checked.
fn walk_select(
    select: &SelectColumn,
    pointer: &str,
    resource: &str,
    prefix: Option<&[Step]>,
    model: &dyn ElementModel,
    out: &mut Vec<Finding>,
) {
    let for_each = match (&select.for_each, &select.for_each_or_null) {
        (Some(path), _) => Some((path, "forEach")),
        (None, Some(path)) => Some((path, "forEachOrNull")),
        (None, None) => None,
    };
    let mut inner = prefix.map(<[Step]>::to_vec);
    if let (Some((path, key)), Some(pre)) = (for_each, prefix) {
        let selector = Selector {
            path,
            location: path,
            pointer: format!("{pointer}/{key}"),
            shape: Shape::Any,
        };
        selector.check(resource, pre, model, out);
        inner = steps(path).map(|own| {
            let mut all = pre.to_vec();
            all.extend(own);
            // Each forEach item is one value.
            all.push(Step::Collapse);
            all
        });
    }
    if !select.repeat.is_empty() {
        inner = inner
            .as_deref()
            .and_then(|pre| repeat_focus(&select.repeat, resource, pre, model));
    }
    if let Some(pre) = inner.as_deref() {
        for (i, col) in select.column.iter().flatten().enumerate() {
            let selector = Selector {
                path: &col.path,
                location: &col.name,
                pointer: format!("{pointer}/column/{i}/path"),
                shape: match col.collection {
                    Some(true) => Shape::Any,
                    _ => Shape::Scalar,
                },
            };
            selector.check(resource, pre, model, out);
        }
    }
    for (pointer, nested) in walk::nested(pointer, select) {
        walk_select(nested, &pointer, resource, inner.as_deref(), model, out);
    }
}

/// The steps to the nodes a `repeat` reaches from `prefix`, when every
/// node it can reach has the same elements, so the columns under it can be
/// checked as if they were under one `forEach`. That holds for a tree whose
/// children element refers back to its parent (`item.item`, or a logical
/// model's `children` with a `contentReference`). `None` when the paths are
/// not plain chains of element names, or the nodes differ.
fn repeat_focus(
    paths: &[String],
    resource: &str,
    prefix: &[Step],
    model: &dyn ElementModel,
) -> Option<Vec<Step>> {
    // A node: the element names from the resource that reach it.
    let fields = |steps: &[Step]| -> Option<Vec<String>> {
        steps
            .iter()
            .filter(|s| !matches!(s, Step::Collapse))
            .map(|s| match s {
                Step::Field(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    };
    let start = fields(prefix)?;
    let own: Vec<Vec<String>> = paths
        .iter()
        .map(|p| fields(&steps(p)?))
        .collect::<Option<_>>()?;
    let names = |node: &[String]| {
        let refs: Vec<&str> = node.iter().map(String::as_str).collect();
        model.element_names(resource, &refs)
    };
    // Every node a path reaches from one reached already, a few levels
    // down: enough to see that each level has the elements of the last.
    let mut frontier = vec![start];
    let mut reached: Vec<Vec<String>> = Vec::new();
    for _ in 0..4 {
        let mut next = Vec::new();
        for node in &frontier {
            for path in &own {
                let mut child = node.clone();
                let mut ok = true;
                for f in path {
                    // A name the node does not have reaches nothing.
                    if !names(&child).is_some_and(|n| n.contains(f)) {
                        ok = false;
                        break;
                    }
                    child.push(f.clone());
                }
                if ok {
                    next.push(child);
                }
            }
        }
        reached.extend(next.iter().cloned());
        frontier = next;
    }
    let first = reached.first()?;
    let want = names(first)?;
    if reached.iter().any(|n| names(n).as_ref() != Some(&want)) {
        return None;
    }
    let mut out: Vec<Step> = first.iter().cloned().map(Step::Field).collect();
    out.push(Step::Collapse);
    Some(out)
}

/// The steps of a plain navigation selector; `None` for anything else
/// (operators, unions, literals) or a parse error, which are not checked.
fn steps(path: &str) -> Option<Vec<Step>> {
    let ast = parse_ast(path).ok()?;
    let mut steps = Vec::new();
    linearize(&ast, &mut steps).then_some(steps)
}

/// What a selector may yield.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// One primitive value: a column that is not a collection.
    Scalar,
    /// Anything: a filter, a `forEach` or a collection column.
    Any,
}

/// A FHIRPath selector of the view.
struct Selector<'a> {
    path: &'a str,
    /// What findings name: the column, or the path itself.
    location: &'a str,
    pointer: String,
    shape: Shape,
}

impl Selector<'_> {
    /// Check the selector, which starts at what `prefix` reaches.
    fn check(
        &self,
        resource: &str,
        prefix: &[Step],
        model: &dyn ElementModel,
        out: &mut Vec<Finding>,
    ) {
        let Some(own) = steps(self.path) else {
            return;
        };
        let mut all = prefix.to_vec();
        all.extend(own);
        let mut found = Vec::new();
        self.validate_steps(&all, prefix.len(), resource, model, &mut found);
        out.extend(found.into_iter().map(|f| f.pointing(&self.pointer)));
    }

    /// `own` is where the selector's own steps start in `steps` (after its
    /// `forEach` prefix): findings are reported only for those.
    fn validate_steps(
        &self,
        steps: &[Step],
        own: usize,
        resource: &str,
        model: &dyn ElementModel,
        out: &mut Vec<Finding>,
    ) {
        let location = self.location;
        let scalar = self.shape == Shape::Scalar;
        let mut path: Vec<String> = Vec::new();
        let mut pending_array = false;
        let mut resolvable = true;
        let mut fh04_emitted = false;
        // How many elements the forEach prefix reached, so a column that adds
        // none (`getResourceKey()`) is not checked as selecting the focus.
        let mut prefix_len = 0;

        for (i, step) in steps.iter().enumerate() {
            let reporting = i >= own;
            if i == own {
                prefix_len = path.len();
            }
            match step {
                Step::Field(f) => {
                    if path.is_empty() && f == resource {
                        continue; // leading resource type
                    }
                    if !resolvable {
                        continue;
                    }
                    let parent: Vec<&str> = path.iter().map(String::as_str).collect();
                    match model.element_names(resource, &parent) {
                        Some(fields) => {
                            if !fields.iter().any(|x| x == f) {
                                if reporting {
                                    out.push(Finding {
                                        span: only_word(self.path, f),
                                        ..unknown_field(f, &fields, location)
                                    });
                                }
                                resolvable = false;
                                continue;
                            }
                            // Going through an array is what a forEach, a where
                            // path or a collection column asks for.
                            if pending_array
                                && !fh04_emitted
                                && reporting
                                && scalar
                                && !steps[i..].iter().any(Step::reduces)
                            {
                                out.push(array_navigation(location));
                                fh04_emitted = true;
                            }
                            path.push(f.clone());
                            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
                            pending_array = model.is_array(resource, &refs) == Some(true);
                            if model.is_choice(resource, &refs)
                                && !matches!(steps.get(i + 1), Some(Step::OfType))
                            {
                                if reporting {
                                    out.push(choice_not_narrowed(f, location));
                                }
                                resolvable = false;
                            }
                        }
                        None => resolvable = false,
                    }
                }
                Step::Collapse => pending_array = false,
                Step::OfType => resolvable = false,
                Step::Func(name) if name == "where" || name == "tail" => {}
                Step::Func(_) => resolvable = false,
            }
        }

        if own >= steps.len() {
            prefix_len = path.len();
        }
        if resolvable && pending_array && scalar && !fh04_emitted {
            out.push(array_terminal(location));
        }

        // Type-shape checks for scalar column selectors: the spec expects a column
        // to yield a primitive value. A non-array path that lands on a Reference or
        // any other complex element is flagged (FH05/FH03). Array terminals are
        // already covered by FH04; collection columns opt into structured output.
        if resolvable && scalar && !pending_array && path.len() > prefix_len {
            let refs: Vec<&str> = path.iter().map(String::as_str).collect();
            match model.kind(resource, &refs) {
                Some(ElementKind::Reference) => out.push(reference_not_resolved(location)),
                Some(ElementKind::Complex) => out.push(complex_into_scalar(location)),
                _ => {}
            }
        }
    }
}

fn unknown_field(field: &str, valid: &[String], location: &str) -> Finding {
    let mut msg = format!("unknown FHIR element `{field}`");
    let similar = suggest_similar(field, valid);
    if let Some(s) = similar {
        msg.push_str(&format!(" — did you mean `{s}`?"));
    }
    Finding {
        replacement: similar.map(str::to_string),
        ..Finding::fhir("FH01", Severity::Error, msg).at(location)
    }
}

/// The bytes of `word` in `path`, unless it is there more than once.
fn only_word(path: &str, word: &str) -> Option<Range<usize>> {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = path
        .match_indices(word)
        .filter(|(at, _)| {
            !path[..*at].ends_with(part) && !path[at + word.len()..].starts_with(part)
        })
        .map(|(at, _)| at..at + word.len());
    found.next().filter(|_| found.next().is_none())
}

/// The known name closest to `needle`: one it starts, or one within two
/// edits, case ignored.
pub(crate) fn suggest_similar<'a>(needle: &str, haystack: &'a [String]) -> Option<&'a str> {
    let needle = needle.to_lowercase();
    haystack
        .iter()
        .filter_map(|s| {
            let lower = s.to_lowercase();
            let prefix = lower.starts_with(&needle);
            let distance = levenshtein(&needle, &lower);
            (prefix || distance <= 2).then_some((!prefix, distance, s.as_str()))
        })
        .min()
        .map(|(.., s)| s)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous + usize::from(ca != *cb);
            previous = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(previous + 1);
        }
    }
    row[b.len()]
}

fn unknown_type(resource: &str) -> Finding {
    Finding {
        // octofhir's rule pages have none for it.
        help_url: None,
        ..Finding::fhir(
            "FH13",
            Severity::Warning,
            format!("`{resource}` is not a FHIR R4 or R5 type, so its elements are not checked"),
        )
    }
    .at(resource)
    .pointing("/resource")
}

fn choice_not_narrowed(field: &str, location: &str) -> Finding {
    Finding::fhir(
        "FH02",
        Severity::Warning,
        format!(
            "selects choice element `{field}` without narrowing; add \
             ofType(<Type>) to pick a concrete type before extracting a value"
        ),
    )
    .at(location)
}

fn reference_not_resolved(location: &str) -> Finding {
    Finding::fhir(
        "FH05",
        Severity::Warning,
        "selects a Reference element directly; use getReferenceKey() to extract \
         a stable key, or navigate to a primitive such as .reference",
    )
    .at(location)
}

fn complex_into_scalar(location: &str) -> Finding {
    Finding::fhir(
        "FH03",
        Severity::Warning,
        "selects a complex element into a scalar column; navigate to a primitive \
         leaf, or mark the column collection to emit structured JSON",
    )
    .at(location)
}

fn array_navigation(location: &str) -> Finding {
    Finding::fhir(
        "FH04",
        Severity::Warning,
        "navigates into an array element without narrowing; the result is a \
         collection (use first()/where()/an index, or mark the column collection)",
    )
    .at(location)
}

fn array_terminal(location: &str) -> Finding {
    Finding::fhir(
        "FH04",
        Severity::Warning,
        "selects an array-valued element into a scalar column; narrow it \
         (first()/where()/index) or mark the column collection",
    )
    .at(location)
}

/// Flatten a navigation expression into ordered steps. Returns `false` for
/// expressions that are not plain navigation (binary ops, unions, literals).
fn linearize(expr: &ExpressionNode, out: &mut Vec<Step>) -> bool {
    match expr {
        ExpressionNode::Identifier(n) => {
            out.push(Step::Field(n.name.clone()));
            true
        }
        ExpressionNode::PropertyAccess(p) => {
            if !linearize(&p.object, out) {
                return false;
            }
            out.push(Step::Field(p.property.clone()));
            true
        }
        ExpressionNode::MethodCall(m) => {
            if !linearize(&m.object, out) {
                return false;
            }
            push_func(&m.method, out);
            true
        }
        ExpressionNode::FunctionCall(f) => {
            push_func(&f.name, out);
            true
        }
        ExpressionNode::IndexAccess(i) => {
            if !linearize(&i.object, out) {
                return false;
            }
            out.push(Step::Collapse);
            true
        }
        ExpressionNode::Parenthesized(e) => linearize(e, out),
        _ => false,
    }
}

fn push_func(name: &str, out: &mut Vec<Step>) {
    match name {
        "first" | "last" | "single" => out.push(Step::Collapse),
        "ofType" => out.push(Step::OfType),
        other => out.push(Step::Func(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view(resource: &str, select: serde_json::Value) -> ViewDefinition {
        ViewDefinition::from_json(&json!({ "resource": resource, "select": select })).unwrap()
    }

    fn column(resource: &str, path: &str, collection: bool) -> Vec<Finding> {
        let v = view(
            resource,
            json!([{ "column": [{ "name": "c", "path": path, "collection": collection }] }]),
        );
        lint_selectors(&v, &CoreTypes)
    }

    fn codes(fs: &[Finding]) -> Vec<&str> {
        fs.iter().map(|f| f.code.as_str()).collect()
    }

    #[test]
    fn core_types_find_unknown_elements() {
        let f = column("Patient", "nmae.family", false);
        assert_eq!(codes(&f), ["FH01"]);
        assert!(
            f[0].message.contains("did you mean `name`"),
            "{}",
            f[0].message
        );
        let f = column("Patient", "name.familly", true);
        assert_eq!(codes(&f), ["FH01"]);
        assert_eq!(f[0].span, Some(5..12));
        assert_eq!(f[0].replacement.as_deref(), Some("family"));
        // Which of the two it is about is not known.
        let f = column("Patient", "name.where(ues = 'a').ues", true);
        assert_eq!(f[0].span, None, "{f:?}");
        assert!(column("Patient", "gender", false).is_empty());
        assert!(column("Patient", "Patient.gender", false).is_empty());
    }

    #[test]
    fn core_types_check_shape() {
        assert_eq!(codes(&column("Patient", "name.family", false)), ["FH04"]);
        assert!(column("Patient", "name.first().family", false).is_empty());
        assert!(
            column(
                "Patient",
                "name.where(use = 'official').first().family",
                false
            )
            .is_empty()
        );
        assert_eq!(
            codes(&column("Patient", "managingOrganization", false)),
            ["FH05"]
        );
        assert!(column("Patient", "managingOrganization.getReferenceKey()", false).is_empty());
        assert_eq!(codes(&column("Patient", "name.first()", false)), ["FH03"]);
        assert_eq!(codes(&column("Observation", "value", false)), ["FH02"]);
        assert!(column("Observation", "value.ofType(Quantity).value", false).is_empty());
        assert!(column("Observation", "valueQuantity.value", false).is_empty());
        // An element the versions type differently is known, its kind is not.
        assert!(column("Account", "description", false).is_empty());
    }

    #[test]
    fn a_list_in_one_release_only_is_reported_for_that_release() {
        // The type, a path to a value, and the release it is a list in.
        for (resource, path, list_in, single_in) in [
            (
                "SupplyDelivery",
                "suppliedItem.quantity.unit",
                "5.0.0",
                "4.0.1",
            ),
            (
                "PlanDefinition",
                "action.first().code.text",
                "4.0.1",
                "5.0.0",
            ),
        ] {
            let found = |versions: &[&str]| {
                let mut v = view(
                    resource,
                    json!([{ "column": [{ "name": "c", "path": path }] }]),
                );
                v.fhir_version = versions.iter().map(|v| v.to_string()).collect();
                lint_core(&v)
            };
            assert_eq!(codes(&found(&[list_in])), ["FH04"], "{path}");
            for versions in [&[single_in][..], &[], &[list_in, single_in]] {
                assert!(found(versions).is_empty(), "{path} {versions:?}");
            }
        }
    }

    #[test]
    fn an_array_that_is_reduced_later_is_not_reported() {
        for path in [
            "name.family.first()",
            "name.given[0]",
            "name.given.join(' ')",
            "name.where(use = 'official').given.exists()",
            "identifier.value.count()",
        ] {
            let f = column("Patient", path, false);
            assert!(f.is_empty(), "{path}: {f:?}");
        }
        // What comes after the reduction still can.
        assert_eq!(
            codes(&column("Patient", "name.first().given", false)),
            ["FH04"]
        );
    }

    #[test]
    fn findings_point_at_the_path() {
        let v = view(
            "Patient",
            json!([{ "select": [{ "forEachOrNull": "nmae", "column": [] }] },
                { "unionAll": [{ "column": [
                    { "name": "id", "path": "id" }, { "name": "g", "path": "gendr" }] }] }]),
        );
        let f = lint_selectors(&v, &CoreTypes);
        let at: Vec<_> = f.iter().map(|f| f.pointer.as_deref().unwrap()).collect();
        assert_eq!(
            at,
            [
                "/select/0/select/0/forEachOrNull",
                "/select/1/unionAll/0/column/1/path"
            ]
        );
    }

    #[test]
    fn an_unknown_type_is_reported() {
        let v = view(
            "Patien",
            json!([{ "column": [{ "name": "id", "path": "id" }] }]),
        );
        let f = lint_core(&v);
        assert_eq!(codes(&f), ["FH13"], "{f:?}");
    }

    #[test]
    fn columns_under_for_each_start_at_its_items() {
        let v = view(
            "Patient",
            json!([{ "forEach": "name", "column": [
                { "name": "family", "path": "family" },
                { "name": "given", "path": "given" },
                { "name": "bad", "path": "famly" }
            ] }]),
        );
        let f = lint_selectors(&v, &CoreTypes);
        assert_eq!(codes(&f), ["FH04", "FH01"], "{f:?}");
        assert_eq!(f[0].location.as_deref(), Some("given"));
        assert_eq!(f[1].location.as_deref(), Some("bad"));

        let v = view(
            "Patient",
            json!([{ "forEach": "contact", "select": [{ "forEach": "telecom", "column": [
                { "name": "v", "path": "value" }
            ] }] }]),
        );
        assert!(lint_selectors(&v, &CoreTypes).is_empty());

        // A forEach that cannot be followed leaves its columns unchecked.
        let v = view(
            "Patient",
            json!([{ "forEach": "name | contact.name", "column": [{ "name": "x", "path": "famly" }] }]),
        );
        assert!(lint_selectors(&v, &CoreTypes).is_empty());
    }

    #[test]
    fn collections_may_go_through_arrays() {
        assert!(column("Patient", "name.family", true).is_empty());
        let v = view(
            "Condition",
            json!([{ "forEach": "category.coding", "column": [{ "name": "c", "path": "code" }] }]),
        );
        assert!(lint_selectors(&v, &CoreTypes).is_empty());
        let v = ViewDefinition::from_json(&json!({
            "resource": "Observation",
            "select": [{ "column": [{ "name": "id", "path": "id" }] }],
            "where": [{ "path": "category.coding.where(code = 'laboratory').exists()" }]
        }))
        .unwrap();
        assert!(lint_selectors(&v, &CoreTypes).is_empty());
    }

    #[test]
    fn columns_under_repeat_are_checked_when_every_level_is_alike() {
        let v = view(
            "QuestionnaireResponse",
            json!([{ "repeat": ["item"], "column": [
                { "name": "link", "path": "linkId" },
                { "name": "bad", "path": "linkid" }
            ] }]),
        );
        let f = lint_selectors(&v, &CoreTypes);
        assert_eq!(codes(&f), ["FH01"], "{f:?}");
        assert_eq!(f[0].location.as_deref(), Some("bad"));
        // Paths that are not plain names leave the columns unchecked.
        let v = view(
            "QuestionnaireResponse",
            json!([{ "repeat": ["item.where(linkId = 'x')"], "column": [
                { "name": "bad", "path": "linkid" }
            ] }]),
        );
        assert!(lint_selectors(&v, &CoreTypes).is_empty());
        // As do nodes of different kinds: an item and an answer.
        let v = view(
            "QuestionnaireResponse",
            json!([{ "repeat": ["item", "answer"], "column": [
                { "name": "bad", "path": "linkid" }
            ] }]),
        );
        assert!(lint_selectors(&v, &CoreTypes).is_empty());
    }

    #[test]
    fn where_clauses_are_checked() {
        let v = ViewDefinition::from_json(&json!({
            "resource": "Patient",
            "select": [{ "column": [{ "name": "id", "path": "id" }] }],
            "where": [{ "path": "activ" }]
        }))
        .unwrap();
        assert_eq!(codes(&lint_selectors(&v, &CoreTypes)), ["FH01"]);
    }
}
