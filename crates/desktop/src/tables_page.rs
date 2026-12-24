// ABOUTME: The page that makes CSV or Parquet tables from an export's folder, and previews one.
// ABOUTME: Its tables come from the ViewDefinitions in views.rs; tables.rs runs them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::table::TableState;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, SharedString, Subscription, Task, Window, div, px};

use crate::checks::{self, Checks, count_badge};
use crate::files_form::{self, FilesForm};
use crate::grid::{Grid, grid_state, grid_table};
use crate::jobs::{precise_duration, thousands};
use crate::process::{self, Event, Outcome, Run};
use crate::progress::Progress;
use crate::settings::typed_folder;
use crate::tables::{Format, PreviewWork, Work, table_made, types_in};
use crate::ui::{
    self, Col, Message, Tone, badge, body, card, choose_path, follow, header, header_under,
    labelled, list_head, list_row, muted, output_lines, page, section,
};
use crate::views::{Library, View};

struct Preview {
    title: String,
    started: Instant,
    /// The view's JSON.
    view: String,
    table: Entity<TableState<Grid>>,
    /// While it is being made.
    running: Option<(Run, PreviewWork)>,
    message: Message,
}

pub struct TablesPage {
    settings: PathBuf,
    library: Library,
    input: Entity<InputState>,
    out: Entity<InputState>,
    format: Entity<SelectState<Vec<&'static str>>>,
    /// The input folder as it was last looked at, and what was found there.
    looked_at: String,
    types: Result<BTreeSet<String>, String>,
    /// Reads `types`.
    looking: Option<Task<()>>,
    /// The output folder that follows from the input folder. Another one was
    /// typed or chosen.
    default_out: String,
    /// The names of the views whose tables are not wanted.
    left_out: BTreeSet<String>,
    running: Option<(Run, Work)>,
    checks: Option<Entity<Checks>>,
    /// Whether to make tables of views with mistakes.
    asking: Option<Task<()>>,
    /// When the last run started.
    started: Instant,
    progress: Progress,
    /// The rows of each table the last run made.
    made: BTreeMap<String, u64>,
    message: Message,
    lines: Vec<SharedString>,
    preview: Option<Preview>,
    /// Shown in place of the tables while files are opened.
    files: Option<Entity<FilesForm>>,
    _input_changed: Subscription,
}

const COLS: [Col; 4] = [
    Col::new("Table", 0.4),
    Col::new("Made from", 0.32),
    Col::number("Rows", 0.14),
    Col::new("", 0.14),
];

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
        TablesPage {
            library: Library::of(settings),
            settings: settings.to_path_buf(),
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
            looking: None,
            default_out: String::new(),
            left_out: BTreeSet::new(),
            running: None,
            checks: None,
            asking: None,
            started: Instant::now(),
            progress: Progress::default(),
            made: BTreeMap::new(),
            message: Message::None,
            lines: Vec::new(),
            preview: None,
            files: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Opens the form that makes an export's folder of files on this Mac.
    fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| FilesForm::new("Tables", "Make tables", window, cx));
        cx.subscribe_in(
            &form,
            window,
            |this, _, done: &files_form::Done, window, cx| {
                this.files = None;
                if let files_form::Done::Opened(folder) = done {
                    this.use_export(folder, window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        self.files = Some(form);
        cx.notify();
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

    /// Makes the table of one view, from the export in `dir` when there is one.
    pub fn use_view(
        &mut self,
        name: &str,
        dir: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.running.is_some() {
            return;
        }
        match dir {
            Some(dir) => self.use_export(dir, window, cx),
            None => self.look(window, cx),
        }
        self.left_out = self
            .library
            .views
            .iter()
            .map(|v| v.name.clone())
            .filter(|other| other != name)
            .collect();
        cx.notify();
    }

    /// The page was opened: files may have been added since.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_none() && self.preview.is_none() {
            self.look(window, cx);
        }
    }

    /// Reads the views folder and the input folder again. The input folder can
    /// be on a disk that is slow to answer, so it is read in the background.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library = Library::of(&self.settings);
        let checks = self.checks.get_or_insert_with(|| {
            let checks = Checks::shared(cx);
            cx.observe(&checks, |_, _, cx| cx.notify()).detach();
            checks
        });
        let texts: Vec<String> = self.library.views.iter().map(|v| v.json.clone()).collect();
        checks.update(cx, |checks, cx| checks.check(texts, cx));
        let dir = self.input.read(cx).value().trim().to_string();
        if dir != self.looked_at {
            self.made.clear();
            self.lines.clear();
            self.message = Message::None;
            self.types = Ok(BTreeSet::new());
        }
        self.looking = (!dir.is_empty()).then(|| {
            let folder = typed_folder(&dir);
            let reading = cx.background_spawn(async move { types_in(&folder) });
            cx.spawn(async move |this, cx| {
                let types = reading.await;
                let _ = this.update(cx, |this, cx| {
                    this.types = types.map_err(|e| format!("Could not read the folder: {e}"));
                    this.looking = None;
                    cx.notify();
                });
            })
        });
        let out = if dir.is_empty() {
            String::new()
        } else {
            typed_folder(&dir).join("tables").display().to_string()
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
        typed_folder(&self.looked_at)
    }

    /// Makes the tables, after asking when a view has a mistake.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let views: Vec<View> = self.chosen().into_iter().cloned().collect();
        self.asking = Some(cx.spawn_in(window, async move |this, cx| {
            let agreed = checks::agreed(&views, "Make the tables", cx).await;
            let _ = this.update(cx, |this, cx| {
                this.asking = None;
                if agreed && this.running.is_none() {
                    this.make(cx);
                }
            });
        }));
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        let out = self.out.read(cx).value().trim().to_string();
        let row = self.format.read(cx).selected_index(cx);
        let format = Format::ALL[row.map_or(0, |i| i.row)];
        self.made.clear();
        self.lines.clear();
        self.progress = Progress::default();
        self.message = if self.chosen().is_empty() && self.looking.is_some() {
            Message::Problem("The folder is still being read.".into())
        } else if self.chosen().is_empty() {
            Message::Problem("Choose at least one table.".into())
        } else if out.is_empty() {
            Message::Problem("Choose an output folder.".into())
        } else {
            let started = Work::new(
                &self.input_dir(),
                &typed_folder(&out),
                &self.chosen(),
                format,
            )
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
            Event::Err(line) if self.progress.take(&line) => {}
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
        let table = cx.new(|cx| grid_state(window, cx));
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
            view: view.json.clone(),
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
            // A preview is too short for a bar.
            Event::Err(line) if Progress::default().take(&line) => {}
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
                            *table.delegate_mut() = Grid::new(rows, &preview.view);
                            table.refresh(cx);
                        });
                        Message::Info(text.into())
                    }
                    Err(why) => Message::Problem(format!("No preview: {why}").into()),
                };
            }
        }
    }

    fn preview_page(&self, preview: &Preview, cx: &Context<Self>) -> Div {
        let back = Button::new("close-preview")
            .ghost()
            .label("Tables")
            .accessibility_label("Back to tables")
            .disabled(preview.running.is_some())
            .on_click(cx.listener(|this, _, _, cx| {
                this.preview = None;
                this.lines.clear();
                cx.notify();
            }));
        page()
            .child(header_under(back, preview.title.clone(), "", cx))
            .child(
                body()
                    .children(preview.message.line(cx))
                    .when(!self.lines.is_empty(), |this| {
                        this.child(output_lines("preview-line", &self.lines, cx).flex_none())
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .when(matches!(preview.message, Message::Info(_)), |this| {
                                this.child(grid_table(&preview.table, preview.title.clone()))
                            }),
                    ),
            )
    }

    fn view_row(&self, view: &View, cx: &Context<Self>) -> impl IntoElement + use<> {
        let name = view.name.clone();
        let busy = self.running.is_some();
        let made = self.made.get(&name).map(|rows| thousands(*rows));
        let checks = self.checks.as_ref().map(|checks| checks.read(cx));
        let problems = checks.and_then(|checks| checks.found(&view.json));
        let source = div()
            .h_flex()
            .gap_2()
            .child(view.resource.clone())
            .when(view.own, |this| {
                this.child(badge("Your view", Tone::Plain, cx))
            })
            .children(
                view.guide
                    .clone()
                    .map(|guide| badge(guide, Tone::Plain, cx)),
            )
            .children(problems.and_then(|problems| count_badge(problems, cx)));
        let previewed = view.clone();
        let label = view.title.clone();
        let check = Checkbox::new(SharedString::from(format!("view-{name}")))
            .label(label)
            .checked(!self.left_out.contains(&name))
            .disabled(busy)
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                if *checked {
                    this.left_out.remove(&name);
                } else {
                    this.left_out.insert(name.clone());
                }
                cx.notify();
            }));
        let preview = Button::new(SharedString::from(format!("preview-{}", view.name)))
            .small()
            .label("Preview")
            .disabled(busy)
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_preview(&previewed, window, cx)),
            );
        list_row(
            &COLS,
            [
                check.into_any_element(),
                source.into_any_element(),
                made.unwrap_or_default().into_any_element(),
                div()
                    .h_flex()
                    .justify_end()
                    .child(preview)
                    .into_any_element(),
            ],
            cx,
        )
    }

    fn view_list(&self, cx: &Context<Self>) -> Div {
        let (found, missing): (Vec<&View>, Vec<&View>) =
            self.library.views.iter().partition(|v| self.found(v));
        let mut list = div().v_flex().flex_none().gap(px(8.));
        if !found.is_empty() {
            list = list.child(
                card(cx)
                    .child(list_head(&COLS, cx))
                    .children(found.iter().map(|view| self.view_row(view, cx))),
            );
        }
        if let Err(why) = &self.types {
            list = list.child(div().text_color(cx.theme().danger).child(why.clone()));
        } else if self.looked_at.is_empty() {
            list = list.child(muted(
                "Choose the folder of an export to see the tables it can make.",
                cx,
            ));
        } else if self.looking.is_some() && found.is_empty() {
            list = list.child(muted("Reading the folder…", cx));
        } else if !missing.is_empty() {
            let resources: BTreeSet<&str> = missing.iter().map(|v| v.resource.as_str()).collect();
            let resources: Vec<&str> = resources.into_iter().collect();
            let resources = resources.join(", ");
            list = list.child(muted(
                format!("Other tables need types this folder has no file of: {resources}."),
                cx,
            ));
        }
        list.children(self.library.problems.iter().map(|why| {
            div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(why.clone())
        }))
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

    fn list_page(&self, cx: &Context<Self>) -> Div {
        let busy = self.running.is_some();
        let button = if busy {
            Button::new("stop-tables")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some((run, _)) = &this.running {
                        run.stop();
                        this.progress.stop();
                        this.message = Message::Info(ui::STOPPING.into());
                        cx.notify();
                    }
                }))
        } else {
            Button::new("create-tables")
                .primary()
                .label("Create tables")
                .on_click(cx.listener(|this, _, window, cx| this.create(window, cx)))
        };
        let made = matches!(self.message, Message::Good(_));
        let out = typed_folder(&self.out.read(cx).value());
        let header = header("Tables", "CSV or Parquet files made from an export", cx)
            .when(made, |this| {
                this.child(
                    Button::new("show-tables")
                        .label("Show in Finder")
                        .on_click(move |_, _, cx| cx.open_with_system(&out)),
                )
            })
            .child(
                Button::new("open-files-form")
                    .label("Open files…")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.open_files(window, cx))),
            )
            .child(button);
        let folders = div()
            .h_flex()
            .flex_none()
            .items_end()
            .gap(px(14.))
            .child(div().flex_1().min_w_0().child(self.folder_field(
                "Export folder",
                "choose-export",
                &self.input,
                cx,
            )))
            .child(div().flex_1().min_w_0().child(self.folder_field(
                "Output folder",
                "choose-tables",
                &self.out,
                cx,
            )))
            .child(labelled(
                "Format",
                div()
                    .w(px(130.))
                    .child(Select::new(&self.format).disabled(busy)),
            ));
        let title = div()
            .h_flex()
            .flex_none()
            .gap_2()
            .child(section("Tables to make"))
            .children(self.message.line(cx))
            .child(div().flex_1())
            .child(
                Button::new("look-again")
                    .small()
                    .label("Refresh")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.look(window, cx))),
            );
        page().child(header).child(
            body()
                .child(folders)
                .child(title)
                .children(
                    busy.then(|| self.progress.bars("tables-progress", cx))
                        .flatten(),
                )
                .when(!self.lines.is_empty(), |this| {
                    this.child(
                        output_lines("table-line", &self.lines, cx)
                            .flex_none()
                            .id("table-lines")
                            .max_h(px(160.))
                            .overflow_y_scroll(),
                    )
                })
                .child(
                    div()
                        .id("views")
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .child(self.view_list(cx)),
                ),
        )
    }
}

impl Render for TablesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(files) = &self.files {
            return page().child(files.clone());
        }
        match &self.preview {
            Some(preview) => self.preview_page(preview, cx),
            None => self.list_page(cx),
        }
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
                page.use_view("Patients", Some(dir.path()), window, cx);
                page.make(cx);
                assert!(page.message.problem().contains("still being read"));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, window, cx| {
                assert!(!page.left_out.contains("Patients"));
                assert!(page.left_out.contains("Encounters"));
                let names: Vec<_> = page.chosen().iter().map(|v| v.name.clone()).collect();
                assert_eq!(names, ["Patients"]);
                assert_eq!(page.out.read(cx).value(), default);

                // A folder the person chose is kept.
                page.out
                    .update(cx, |out, cx| out.set_value("/mine", window, cx));
                page.use_export(Path::new("/nonexistent"), window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, cx| {
                assert!(page.types.is_err() && page.chosen().is_empty());
                assert_eq!(page.out.read(cx).value(), "/mine");
                page.make(cx);
                assert!(page.message.problem().contains("at least one table"));
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_view_with_a_mistake_is_asked_about(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        cx.update(gpui_kit::init);
        let window =
            cx.add_window(|window, cx| TablesPage::new(Path::new("/nonexistent"), window, cx));
        // No program is there to check it, which counts as a mistake.
        for (answer, made) in [("Cancel", false), ("Make the tables", true)] {
            window
                .update(cx, |page, window, cx| {
                    page.use_view("Patients", Some(dir.path()), window, cx);
                })
                .unwrap();
            cx.run_until_parked();
            window
                .update(cx, |page, window, cx| page.create(window, cx))
                .unwrap();
            cx.run_until_parked();
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            window
                .update(cx, |page, _, _| {
                    assert!(page.asking.is_none());
                    assert_eq!(!page.message.problem().is_empty(), made);
                })
                .unwrap();
        }
    }

    #[gpui_kit::test]
    fn opened_files_become_the_export(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Patient.ndjson"), "").unwrap();
        cx.update(gpui_kit::init);
        let window =
            cx.add_window(|window, cx| TablesPage::new(Path::new("/nonexistent"), window, cx));
        window
            .update(cx, |page, window, cx| {
                page.open_files(window, cx);
                let done = files_form::Done::Opened(dir.path().into());
                page.files
                    .clone()
                    .unwrap()
                    .update(cx, |_, cx| cx.emit(done));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, _| {
                assert!(page.files.is_none());
                assert_eq!(page.chosen().len(), 1);
            })
            .unwrap();
    }
}
