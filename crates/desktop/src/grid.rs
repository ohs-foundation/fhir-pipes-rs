// ABOUTME: A view's rows as the app shows them: a table with a summary of each column under its name.
// ABOUTME: Numbers line up at the right, going by the types that the view gives its columns.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Pixels, SharedString, Window, div, px};
use serde_json::Value;

use crate::jobs::thousands;
use crate::queries::Answer;
use crate::tables::Rows;
use crate::ui::muted;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Number,
    Date,
}

struct GridColumn {
    name: SharedString,
    kind: Kind,
    summary: SharedString,
    width: Pixels,
}

/// The rows of a table that a view made.
#[derive(Default)]
pub struct Grid {
    columns: Vec<GridColumn>,
    rows: Vec<Vec<String>>,
    /// The place in `rows` of each row, in the order they are shown.
    order: Vec<usize>,
    sorted: Option<(SharedString, ColumnSort)>,
}

impl Grid {
    /// `view` is the ViewDefinition that made the rows.
    pub fn new(rows: Rows, view: &str) -> Grid {
        let kinds = kinds(view);
        let kind = |name: &String| kinds.get(name).copied().unwrap_or(Kind::Text);
        let columns = rows.columns.into_iter().map(|name| (kind(&name), name));
        Grid::of(columns.collect(), rows.rows)
    }

    /// The rows that a query gave.
    pub fn of_query(answer: &Answer) -> Grid {
        let columns = answer.columns.iter();
        let columns = columns.map(|(name, ty)| (kind_of(ty), name.clone()));
        Grid::of(columns.collect(), answer.rows.clone())
    }

    fn of(columns: Vec<(Kind, String)>, rows: Vec<Vec<String>>) -> Grid {
        let columns = columns
            .into_iter()
            .enumerate()
            .map(|(i, (kind, name))| {
                let values = || rows.iter().map(|row| row[i].as_str());
                let summary = summary(values(), kind);
                // Most of a column's values should fit, not its longest.
                let mut lengths: Vec<usize> =
                    values().take(200).map(|v| v.chars().count()).collect();
                lengths.sort_unstable();
                let usual = lengths.get(lengths.len() * 9 / 10).copied().unwrap_or(0);
                let longest = usual.max(name.chars().count()).max(summary.chars().count());
                GridColumn {
                    name: name.into(),
                    kind,
                    summary: summary.into(),
                    width: px((longest as f32 * 7.5 + 44.).clamp(96., 320.)),
                }
            })
            .collect();
        Grid {
            columns,
            order: (0..rows.len()).collect(),
            rows,
            sorted: None,
        }
    }

    /// Sorts the rows as `before` is, if they have the column it is sorted by.
    pub fn sorted_like(mut self, before: &Grid) -> Grid {
        if let Some((name, sort)) = &before.sorted
            && let Some(col) = self.columns.iter().position(|c| c.name == *name)
        {
            self.sort(col, *sort);
        }
        self
    }

    /// The place among the rows as they were given of a row that is shown.
    pub fn given_row(&self, shown: usize) -> Option<usize> {
        self.order.get(shown).copied()
    }

    /// Empty values are last either way, and equal ones stay in their order.
    fn sort(&mut self, col: usize, sort: ColumnSort) {
        self.order = (0..self.rows.len()).collect();
        self.sorted = None;
        if sort == ColumnSort::Default {
            return;
        }
        let Some(column) = self.columns.get(col) else {
            return;
        };
        self.sorted = Some((column.name.clone(), sort));
        let numeric = column.kind == Kind::Number;
        let keys: Vec<(&str, Option<f64>)> = self
            .rows
            .iter()
            .map(|row| (row[col].as_str(), row[col].parse().ok().filter(|_| numeric)))
            .collect();
        self.order.sort_by(|&a, &b| {
            let ((a, a_number), (b, b_number)) = (keys[a], keys[b]);
            let order = match (a.is_empty(), b.is_empty()) {
                (false, false) => match (a_number, b_number) {
                    (Some(a), Some(b)) => a.total_cmp(&b),
                    // Text in a column of numbers comes after them.
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => a.cmp(b),
                },
                (a, b) => return a.cmp(&b),
            };
            if sort == ColumnSort::Descending {
                order.reverse()
            } else {
                order
            }
        });
    }
}

/// The state of a table with no rows yet, whose rows can be selected.
pub fn grid_state(window: &mut Window, cx: &mut Context<TableState<Grid>>) -> TableState<Grid> {
    TableState::new(Grid::default(), window, cx)
        .col_movable(false)
        .col_selectable(false)
}

pub fn grid_table(
    state: &Entity<TableState<Grid>>,
    label: impl Into<SharedString>,
) -> DataTable<Grid> {
    DataTable::new(state)
        .small()
        .header_row_height(px(46.))
        .accessibility_label(label)
}

/// What a DuckDB type holds.
fn kind_of(ty: &str) -> Kind {
    match ty.split('(').next().unwrap_or(ty) {
        // Not a list, such as INTEGER[].
        _ if ty.ends_with(']') => Kind::Text,
        "FLOAT" | "DOUBLE" | "DECIMAL" => Kind::Number,
        whole if whole.ends_with("INT") || whole.ends_with("INTEGER") => Kind::Number,
        date if date == "DATE" || date.starts_with("TIMESTAMP") => Kind::Date,
        _ => Kind::Text,
    }
}

/// What the view says its columns hold.
fn kinds(view: &str) -> HashMap<String, Kind> {
    fn add(selects: &Value, kinds: &mut HashMap<String, Kind>) {
        for select in selects.as_array().into_iter().flatten() {
            for column in select["column"].as_array().into_iter().flatten() {
                let kind = match column["type"].as_str().unwrap_or_default() {
                    "integer" | "integer64" | "decimal" | "positiveInt" | "unsignedInt" => {
                        Kind::Number
                    }
                    "date" | "dateTime" | "instant" => Kind::Date,
                    _ => Kind::Text,
                };
                if let Some(name) = column["name"].as_str() {
                    kinds.insert(name.to_string(), kind);
                }
            }
            add(&select["select"], kinds);
            add(&select["unionAll"], kinds);
        }
    }
    let mut kinds_found = HashMap::new();
    if let Ok(view) = serde_json::from_str::<Value>(view) {
        add(&view["select"], &mut kinds_found);
    }
    kinds_found
}

/// Such as `80 to 134` for numbers and `84 different` for text, and how many
/// are empty when some are.
fn summary<'a>(values: impl Iterator<Item = &'a str>, kind: Kind) -> String {
    let (mut all, mut filled) = (0_u64, Vec::new());
    for value in values {
        all += 1;
        if !value.is_empty() {
            filled.push(value);
        }
    }
    if filled.is_empty() {
        return if all == 0 { "" } else { "all empty" }.to_string();
    }
    let numbers: Option<Vec<f64>> = (kind == Kind::Number)
        .then(|| filled.iter().map(|v| v.parse().ok()).collect())
        .flatten();
    let range = match (kind, numbers) {
        (Kind::Number, Some(numbers)) => {
            let low = numbers.iter().copied().fold(f64::INFINITY, f64::min);
            let high = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            Some((low.to_string(), high.to_string()))
        }
        (Kind::Date, _) => {
            // The day, whatever the precision; they sort as text.
            let days = filled.iter().map(|v| v.get(..10).unwrap_or(v));
            let (low, high) = (days.clone().min(), days.max());
            low.zip(high).map(|(l, h)| (l.to_string(), h.to_string()))
        }
        _ => None,
    };
    let what = match range {
        Some((low, high)) if low == high => format!("only {low}"),
        Some((low, high)) => format!("{low} to {high}"),
        None => match filled.iter().collect::<HashSet<_>>().len() {
            1 => "1 value".to_string(),
            n => format!("{} different", thousands(n as u64)),
        },
    };
    let empty = all - filled.len() as u64;
    if empty == 0 {
        return what;
    }
    match empty * 100 / all {
        0 => format!("{what}, under 1% empty"),
        percent => format!("{what}, {percent}% empty"),
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        let GridColumn {
            name, kind, width, ..
        } = &self.columns[col];
        let column = Column::new(name.clone(), name.clone()).width(*width);
        let sort = match &self.sorted {
            Some((sorted, sort)) if sorted == name => *sort,
            _ => ColumnSort::Default,
        };
        let column = column.sort(sort);
        match kind {
            Kind::Number => column.text_right(),
            _ => column,
        }
    }

    fn perform_sort(
        &mut self,
        col: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.sort(col, sort);
        // The table would keep the place selected, which now has another row.
        let table = cx.entity();
        cx.defer(move |cx| table.update(cx, |table, cx| table.clear_selection(cx)));
    }

    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let column = &self.columns[col];
        div()
            .v_flex()
            .w_full()
            .min_w_0()
            .when(column.kind == Kind::Number, |this| this.items_end())
            .child(
                div()
                    .text_color(cx.theme().foreground)
                    .font_semibold()
                    .truncate()
                    .child(column.name.clone()),
            )
            .child(
                muted(column.summary.clone(), cx)
                    .text_size(px(11.))
                    .truncate(),
            )
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .w_full()
            .truncate()
            .when(self.columns[col].kind == Kind::Number, |this| {
                this.text_right()
            })
            .child(self.rows[self.order[row]][col].clone())
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(
            self.rows
                .get(self.given_row(row)?)?
                .get(col)?
                .clone()
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_says_what_a_column_holds() {
        let of = |values: &[&str], kind| summary(values.iter().copied(), kind);
        assert_eq!(of(&["80", "9.5", "134"], Kind::Number), "9.5 to 134");
        assert_eq!(of(&["7", "7"], Kind::Number), "only 7");
        assert_eq!(
            of(&["2025-07-27T10:00:00Z", "2025-01-01", ""], Kind::Date),
            "2025-01-01 to 2025-07-27, 33% empty"
        );
        assert_eq!(of(&["a", "b", "a"], Kind::Text), "2 different");
        assert_eq!(of(&["a", "a"], Kind::Text), "1 value");
        assert_eq!(of(&["", ""], Kind::Text), "all empty");
        assert_eq!(of(&[], Kind::Text), "");
        // A number the type did not promise.
        assert_eq!(of(&["a", "1"], Kind::Number), "2 different");
    }

    #[test]
    fn rows_are_sorted_by_what_the_column_holds() {
        let grid = |values: &[&str], kind| {
            let rows = values.iter().map(|v| vec![v.to_string()]).collect();
            Grid::of(vec![(kind, "a".to_string())], rows)
        };
        let mut numbers = grid(&["9", "", "80", "-1", "9"], Kind::Number);
        numbers.sort(0, ColumnSort::Ascending);
        assert_eq!(numbers.order, [3, 0, 4, 2, 1]);
        assert_eq!(numbers.given_row(0), Some(3));
        numbers.sort(0, ColumnSort::Descending);
        assert_eq!(numbers.order, [2, 0, 4, 3, 1]);

        let text = grid(&["9", "80", ""], Kind::Text).sorted_like(&numbers);
        assert_eq!(text.order, [0, 1, 2]);
        numbers.sort(0, ColumnSort::Default);
        assert_eq!(numbers.order, [0, 1, 2, 3, 4]);
        assert_eq!(
            grid(&["b", "a"], Kind::Text).sorted_like(&numbers).order,
            [0, 1]
        );
    }

    #[test]
    fn duckdb_types_have_kinds() {
        for ty in ["UBIGINT", "INTEGER", "HUGEINT", "DECIMAL(38,2)", "DOUBLE"] {
            assert_eq!(kind_of(ty), Kind::Number, "{ty}");
        }
        for ty in ["DATE", "TIMESTAMP WITH TIME ZONE", "TIMESTAMP_NS"] {
            assert_eq!(kind_of(ty), Kind::Date, "{ty}");
        }
        for ty in [
            "VARCHAR",
            "INTEGER[]",
            "STRUCT(a INTEGER)",
            "BOOLEAN",
            "INTERVAL",
        ] {
            assert_eq!(kind_of(ty), Kind::Text, "{ty}");
        }
    }

    #[test]
    fn the_kinds_come_from_every_part_of_the_view() {
        let kinds = kinds(
            r#"{"select":[{"column":[{"name":"a","type":"decimal"}],
                "select":[{"unionAll":[{"column":[{"name":"b","type":"date"},{"name":"c"}]}]}]}]}"#,
        );
        assert_eq!(kinds["a"], Kind::Number);
        assert_eq!(kinds["b"], Kind::Date);
        assert_eq!(kinds["c"], Kind::Text);
    }
}
