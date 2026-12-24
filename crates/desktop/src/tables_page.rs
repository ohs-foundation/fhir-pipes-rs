// ABOUTME: The page that makes CSV or Parquet tables from an export's folder, and previews one.
// ABOUTME: Its tables come from the ViewDefinitions in views.rs; tables.rs runs them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, SharedString, Subscription, Window, div, px};

use crate::jobs::{precise_duration, thousands};
use crate::process::{self, Event, Outcome, Run};
use crate::settings::make_private_dir;
use crate::tables::{Format, PreviewWork, Rows, Work, table_made, types_in};
use crate::ui::{Message, choose_path, follow, labelled, output_lines};
use crate::views::{Library, View};

struct Preview {
    title: String,
    started: Instant,
    table: Entity<TableState<Rows>>,
    /// While it is being made.
    running: Option<(Run, PreviewWork)>,
    message: Message,
}

pub struct TablesPage {
    views_dir: PathBuf,
    library: Library,
    input: Entity<InputState>,
    out: Entity<InputState>,
    format: Entity<SelectState<Vec<&'static str>>>,
    /// The input folder as it was last looked at, and what was found there.
    looked_at: String,
    types: Result<BTreeSet<String>, String>,
    /// The output folder that follows from the input folder. Another one was
    /// typed or chosen.
    default_out: String,
    /// The names of the views whose tables are not wanted.
    left_out: BTreeSet<String>,
    running: Option<(Run, Work)>,
    /// When the last run started.
    started: Instant,
    /// The rows of each table the last run made.
    made: BTreeMap<String, u64>,
    message: Message,
    lines: Vec<SharedString>,
    preview: Option<Preview>,
    _input_changed: Subscription,
}

impl TablesPage {
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let input = field("Folder of an export");
        let out = field("Folder for the tables");
        let titles = Format::ALL.iter().map(|f| f.title()).collect();
        let first = Some(IndexPath::default());
        let format = cx.new(|cx| SelectState::new(titles, first, window, cx));
        let views_dir = settings.join("views");
        TablesPage {
            library: Library::read(&views_dir),
            views_dir,
            _input_changed: cx.observe_in(&input, window, |this, _, window, cx| {
                if this.input.read(cx).value().trim() != this.looked_at {
                    this.look(window, cx);
                }
            }),
            input,
            out,
            format,
            looked_at: String::new(),
            types: Ok(BTreeSet::new()),
            default_out: String::new(),
            left_out: BTreeSet::new(),
            running: None,
            started: Instant::now(),
            made: BTreeMap::new(),
            message: Message::None,
            lines: Vec::new(),
            preview: None,
        }
    }

    /// Takes the tables from the export in `dir`.
    pub fn use_export(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        if self.preview.as_ref().is_some_and(|p| p.running.is_none()) {
            self.preview = None;
        }
        let dir = dir.display().to_string();
        self.input
            .update(cx, |input, cx| input.set_value(dir, window, cx));
        self.look(window, cx);
    }

    /// The page was opened: files may have been added since.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_none() && self.preview.is_none() {
            self.look(window, cx);
        }
    }

    /// Reads the views folder and the input folder again.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library = Library::read(&self.views_dir);
        let dir = self.input.read(cx).value().trim().to_string();
        if dir != self.looked_at {
            self.made.clear();
            self.lines.clear();
            self.message = Message::None;
        }
        self.types = if dir.is_empty() {
            Ok(BTreeSet::new())
        } else {
            types_in(Path::new(&dir)).map_err(|e| format!("Could not read the folder: {e}"))
        };
        let out = if dir.is_empty() {
            String::new()
        } else {
            Path::new(&dir).join("tables").display().to_string()
        };
        if self.out.read(cx).value().trim() == self.default_out {
            self.out
                .update(cx, |field, cx| field.set_value(out.clone(), window, cx));
        }
        self.default_out = out;
        self.looked_at = dir;
        cx.notify();
    }

    fn found(&self, view: &View) -> bool {
        self.types
            .as_ref()
            .is_ok_and(|t| t.contains(&view.resource))
    }

    /// The views whose tables can be made and are wanted.
    fn chosen(&self) -> Vec<&View> {
        self.library
            .views
            .iter()
            .filter(|v| self.found(v) && !self.left_out.contains(&v.name))
            .collect()
    }

    fn input_dir(&self) -> PathBuf {
        PathBuf::from(&self.looked_at)
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let out = self.out.read(cx).value().trim().to_string();
        let row = self.format.read(cx).selected_index(cx);
        let format = Format::ALL[row.map_or(0, |i| i.row)];
        self.made.clear();
        self.lines.clear();
        self.message = if self.chosen().is_empty() {
            Message::Problem("Choose at least one table.".into())
        } else if out.is_empty() {
            Message::Problem("Choose an output folder.".into())
        } else {
            let started = Work::new(&self.input_dir(), Path::new(&out), &self.chosen(), format)
                .map_err(|e| format!("Could not prepare the tables: {e}"))
                .and_then(|work| {
                    let (run, events) = process::start(&work.call())?;
                    Ok((run, work, events))
                });
            match started {
                Ok((run, work, events)) => {
                    self.running = Some((run, work));
                    self.started = Instant::now();
                    follow(events, cx, |this, event, _| this.on_event(event));
                    Message::Info("Making the tables…".into())
                }
                Err(why) => Message::Problem(why.into()),
            }
        };
        cx.notify();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Out(line) | Event::Err(line) => match table_made(&line) {
                Some((name, rows)) => {
                    self.made.insert(name.to_string(), rows);
                }
                None => self.lines.push(line.into()),
            },
            Event::Ended(outcome) => {
                let Some((_, work)) = self.running.take() else {
                    return;
                };
                self.message = match outcome {
                    Outcome::Succeeded => match work.finish() {
                        Ok(()) => {
                            let took = precise_duration(self.started.elapsed());
                            Message::Good(match self.made.len() {
                                1 => format!("Made 1 table in {took}").into(),
                                n => format!("Made {n} tables in {took}").into(),
                            })
                        }
                        Err(e) => {
                            Message::Problem(format!("Could not save the tables: {e}").into())
                        }
                    },
                    Outcome::Stopped => Message::Stopped("Stopped; no table was changed".into()),
                    Outcome::Failed(why) => {
                        Message::Problem(format!("Failed ({why}); no table was changed").into())
                    }
                };
                if !matches!(self.message, Message::Good(_)) {
                    self.made.clear();
                }
            }
        }
    }

    fn open_preview(&mut self, view: &View, window: &mut Window, cx: &mut Context<Self>) {
        self.lines.clear();
        let table = cx.new(|cx| {
            TableState::new(Rows::default(), window, cx)
                .sortable(false)
                .col_movable(false)
        });
        let started = PreviewWork::new(&self.input_dir(), view)
            .map_err(|e| format!("Could not read the {} file: {e}", view.resource))
            .and_then(|work| {
                let (run, events) = process::start(&work.call())?;
                Ok((run, work, events))
            });
        let (running, message) = match started {
            Ok((run, work, events)) => {
                follow(events, cx, |this, event, cx| {
                    this.on_preview_event(event, cx)
                });
                (Some((run, work)), Message::Info("Making a preview…".into()))
            }
            Err(why) => (None, Message::Problem(why.into())),
        };
        self.preview = Some(Preview {
            title: view.title.clone(),
            started: Instant::now(),
            table,
            running,
            message,
        });
        cx.notify();
    }

    fn on_preview_event(&mut self, event: Event, cx: &mut Context<Self>) {
        // It was closed; another may have been opened since, but Close waits
        // for the first to end.
        let Some(preview) = &mut self.preview else {
            return;
        };
        match event {
            Event::Out(line) | Event::Err(line) => {
                if table_made(&line).is_none() {
                    self.lines.push(line.into());
                }
            }
            Event::Ended(outcome) => {
                let Some((_, work)) = preview.running.take() else {
                    return;
                };
                let rows = match outcome {
                    Outcome::Succeeded => work.rows().map_err(|e| e.to_string()),
                    Outcome::Stopped => Err("it was stopped".into()),
                    Outcome::Failed(why) => Err(why),
                };
                preview.message = match rows {
                    Ok(rows) => {
                        let shown = rows.rows.len();
                        let first = if rows.more { "First " } else { "" };
                        let resources = work.resources;
                        let took = precise_duration(preview.started.elapsed());
                        let text = format!(
                            "{first}{shown} rows, from the first {resources} resources in the file, in {took}"
                        );
                        preview.table.update(cx, |table, cx| {
                            *table.delegate_mut() = rows;
                            table.refresh(cx);
                        });
                        Message::Info(text.into())
                    }
                    Err(why) => Message::Problem(format!("No preview: {why}").into()),
                };
            }
        }
    }

    fn preview_page(&self, preview: &Preview, cx: &Context<Self>) -> gpui_kit::Div {
        div()
            .v_flex()
            .size_full()
            .gap_4()
            .child(div().text_lg().child(preview.title.clone()))
            .child(preview.message.line(cx))
            .when(!self.lines.is_empty(), |this| {
                this.child(output_lines("preview-line", &self.lines, cx))
            })
            .child(div().flex_1().min_h(px(0.)).when(
                matches!(preview.message, Message::Info(_)),
                |this| {
                    this.child(
                        DataTable::new(&preview.table).accessibility_label(preview.title.clone()),
                    )
                },
            ))
            .child(
                div().h_flex().child(
                    Button::new("close-preview")
                        .label("Back to tables")
                        .disabled(preview.running.is_some())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview = None;
                            this.lines.clear();
                            cx.notify();
                        })),
                ),
            )
    }

    fn view_row(&self, view: &View, cx: &Context<Self>) -> impl IntoElement + use<> {
        let name = view.name.clone();
        let busy = self.running.is_some();
        let made = self.made.get(&name).map(|rows| match rows {
            1 => "1 row".to_string(),
            n => format!("{} rows", thousands(*n)),
        });
        let source = if view.own {
            format!("{}, your view", view.resource)
        } else {
            view.resource.clone()
        };
        let previewed = view.clone();
        div()
            .h_flex()
            .gap_3()
            .py_1()
            .child(
                Checkbox::new(SharedString::from(format!("view-{name}")))
                    .label(view.title.clone())
                    .checked(!self.left_out.contains(&name))
                    .disabled(busy)
                    .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.left_out.remove(&name);
                        } else {
                            this.left_out.insert(name.clone());
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(source),
            )
            .children(made.map(|rows| div().text_sm().child(rows)))
            .child(
                Button::new(SharedString::from(format!("preview-{}", view.name)))
                    .small()
                    .label("Preview")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_preview(&previewed, window, cx)
                    })),
            )
    }

    fn view_list(&self, cx: &Context<Self>) -> gpui_kit::Div {
        let (found, missing): (Vec<&View>, Vec<&View>) =
            self.library.views.iter().partition(|v| self.found(v));
        let muted = cx.theme().muted_foreground;
        let note = |text: String| div().pt_2().text_sm().text_color(muted).child(text);
        let mut list = div()
            .v_flex()
            .children(found.iter().map(|view| self.view_row(view, cx)));
        if let Err(why) = &self.types {
            list = list.child(div().text_color(cx.theme().danger).child(why.clone()));
        } else if self.looked_at.is_empty() {
            list = list.child(note(
                "Choose the folder of an export to see the tables it can make.".into(),
            ));
        } else if !missing.is_empty() {
            let resources: BTreeSet<&str> = missing.iter().map(|v| v.resource.as_str()).collect();
            let resources: Vec<&str> = resources.into_iter().collect();
            list = list.child(note(format!(
                "Other tables need types this folder has no file of: {}.",
                resources.join(", ")
            )));
        }
        list.children(self.library.problems.iter().map(|why| {
            div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(why.clone())
        }))
    }

    fn open_views_folder(&mut self, cx: &mut Context<Self>) {
        match make_private_dir(&self.views_dir) {
            Ok(()) => cx.open_with_system(&self.views_dir),
            Err(e) => {
                self.message = Message::Problem(format!("Could not make the folder: {e}").into());
                cx.notify();
            }
        }
    }

    fn folder_field(
        &self,
        label: &'static str,
        id: &'static str,
        field: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.running.is_some();
        let chosen = field.clone();
        labelled(
            label,
            div()
                .h_flex()
                .gap_2()
                .child(Input::new(field).disabled(busy))
                .child(Button::new(id).label("Choose…").disabled(busy).on_click(
                    cx.listener(move |_, _, window, cx| choose_path(&chosen, true, window, cx)),
                )),
        )
    }

    fn list_page(&self, cx: &Context<Self>) -> gpui_kit::Div {
        let busy = self.running.is_some();
        let button = if busy {
            Button::new("stop-tables")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some((run, _)) = &this.running {
                        run.stop();
                        this.message = Message::Info("Stopping…".into());
                        cx.notify();
                    }
                }))
        } else {
            Button::new("create-tables")
                .primary()
                .label("Create tables")
                .on_click(cx.listener(|this, _, _, cx| this.create(cx)))
        };
        let out = PathBuf::from(self.out.read(cx).value().trim());
        div()
            .v_flex()
            .size_full()
            .gap_4()
            .child(self.folder_field("Export folder", "choose-export", &self.input, cx))
            .child(
                div()
                    .h_flex()
                    .justify_between()
                    .child(div().text_sm().child("Tables"))
                    .child(
                        div()
                            .h_flex()
                            .gap_2()
                            .child(
                                Button::new("look-again")
                                    .small()
                                    .label("Refresh")
                                    .disabled(busy)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.look(window, cx)),
                                    ),
                            )
                            .child(
                                Button::new("views-folder")
                                    .small()
                                    .label("Your views folder")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.open_views_folder(cx)),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .id("views")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px_3()
                    .py_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(self.view_list(cx)),
            )
            .child(self.folder_field("Output folder", "choose-tables", &self.out, cx))
            .child(labelled(
                "Format",
                div()
                    .w(px(200.))
                    .child(Select::new(&self.format).disabled(busy)),
            ))
            .when(!self.lines.is_empty(), |this| {
                this.child(
                    output_lines("table-line", &self.lines, cx)
                        .id("table-lines")
                        .max_h(px(160.))
                        .overflow_y_scroll(),
                )
            })
            .child(
                div()
                    .h_flex()
                    .gap_3()
                    .child(button)
                    .child(self.message.line(cx))
                    .child(div().flex_1())
                    .when(matches!(self.message, Message::Good(_)), |this| {
                        this.child(
                            Button::new("show-tables")
                                .label("Show in Finder")
                                .on_click(move |_, _, cx| cx.open_with_system(&out)),
                        )
                    }),
            )
    }
}

impl Render for TablesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.preview {
            Some(preview) => self.preview_page(preview, cx),
            None => self.list_page(cx),
        }
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col: usize, _: &App) -> Column {
        let name = &self.columns[col];
        Column::new(name.clone(), name.clone()).width(px(160.))
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().truncate().child(self.rows[row][col].clone())
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.rows.get(row)?.get(col)?.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn the_folder_decides_which_tables_can_be_made(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        cx.update(gpui_kit::init);
        let window =
            cx.add_window(|window, cx| TablesPage::new(Path::new("/nonexistent"), window, cx));
        let default = dir.path().join("tables").display().to_string();
        window
            .update(cx, |page, window, cx| {
                assert!(page.chosen().is_empty());
                page.use_export(dir.path(), window, cx);
                let names: Vec<_> = page.chosen().iter().map(|v| v.name.clone()).collect();
                assert_eq!(names, ["Patients"]);
                assert_eq!(page.out.read(cx).value(), default);

                // A folder the person chose is kept.
                page.out
                    .update(cx, |out, cx| out.set_value("/mine", window, cx));
                page.use_export(Path::new("/nonexistent"), window, cx);
                assert!(page.types.is_err() && page.chosen().is_empty());
                assert_eq!(page.out.read(cx).value(), "/mine");
                page.create(cx);
                assert!(page.message.problem().contains("at least one table"));
            })
            .unwrap();
    }
}
