//! The parts of a view, each with its JSON pointer.

use fhir_pipes_sof::{SelectColumn, ViewDefinition};

/// Every `select` of `view`, a parent before the ones in it.
pub(crate) fn selects(view: &ViewDefinition) -> Vec<(String, &SelectColumn)> {
    let mut out = Vec::new();
    for (pointer, select) in top(view) {
        add(pointer, select, &mut out);
    }
    out
}

fn add<'a>(pointer: String, select: &'a SelectColumn, out: &mut Vec<(String, &'a SelectColumn)>) {
    out.push((pointer.clone(), select));
    for (pointer, nested) in nested(&pointer, select) {
        add(pointer, nested, out);
    }
}

/// The view's own `select` items.
pub(crate) fn top(view: &ViewDefinition) -> impl Iterator<Item = (String, &SelectColumn)> {
    numbered("/select".to_string(), &view.select)
}

/// The `select` and `unionAll` items directly in `select`, which is at
/// `pointer`.
pub(crate) fn nested<'a>(
    pointer: &str,
    select: &'a SelectColumn,
) -> impl Iterator<Item = (String, &'a SelectColumn)> {
    let union = select.union_all.as_deref().unwrap_or_default();
    numbered(format!("{pointer}/select"), &select.select)
        .chain(numbered(format!("{pointer}/unionAll"), union))
}

fn numbered(
    pointer: String,
    items: &[SelectColumn],
) -> impl Iterator<Item = (String, &SelectColumn)> {
    items
        .iter()
        .enumerate()
        .map(move |(i, item)| (format!("{pointer}/{i}"), item))
}
