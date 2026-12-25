// ABOUTME: The page where a query is written: the tables it can read, its SQL, and the rows it gives with the time it took.
// ABOUTME: query_tables.rs has the tables; queries.rs runs the SQL and saves it.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{
    CompletionProvider, Editor, EditorState, Input, InputEvent, InputState, Rope, RopeExt as _,
    TabSize,
};
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::table::TableState;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, EventEmitter, PromptLevel, SharedString, Subscription, Task,
    WeakEntity, Window, div, px,
};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, TextEdit,
};

use crate::ai_panel::{self, AiPanel, Drafted};
use crate::draft::Subject;
use crate::grid::{Grid, grid_state, grid_table};
use crate::jobs::{counted, precise_duration, thousands};
use crate::process;
use crate::queries::{self, Answer, Wrong, check_name, name_of, own_folder, quoted};
use crate::query_tables::{Kind, QueryTables, Use};
use crate::ui::{
    GUTTER, Message, Tone, back, badge, first, header_marked, is_narrow, muted, page, section,
    strip, tick,
};
use crate::views::{View, text_on_disk};
use crate::warehouses;

/// The most rows that are shown.
const SHOWN: usize = 1_000;
/// The most that are exported: all of them are in memory once.
const EXPORTED: usize = 1_000_000;

/// The person wants to go back to the list.
pub struct Close;

/// What is running, and since when. Dropping it stops it.
struct Running {
    since: Instant,
    exporting: bool,
    _task: Task<()>,
}

pub struct QueryEditor {
    settings: PathBuf,
    /// Its `.sql` file, once it has one.
    path: Option<PathBuf>,
    /// The text in the file.
    saved: String,
    editor: Entity<EditorState>,
    tables: Entity<QueryTables>,
    running: Option<Running>,
    /// The folder of tables that the last run read.
    ran_on: Option<PathBuf>,
    /// It is run once the tables from here are made.
    run_on: Option<queries::From>,
    /// The text of the last query that gave rows, and what it gave.
    shown: Option<(String, Answer)>,
    /// Why the last run gave nothing.
    wrong: Option<Wrong>,
    table: Entity<TableState<Grid>>,
    /// The name it is going to be saved with.
    naming: Option<Entity<InputState>>,
    pub message: Message,
    pub ai: Entity<AiPanel>,
    /// The panel for drafting with AI is open.
    ai_open: bool,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<Close> for QueryEditor {}

impl QueryEditor {
    pub fn new(
        settings: &Path,
        saved: Option<queries::Saved>,
        tables: Entity<QueryTables>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (path, text) = match saved {
            Some(saved) => (Some(saved.path), saved.sql),
            None => (None, String::new()),
        };
        let provider = Rc::new(Names(tables.downgrade()));
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .tab_size(TabSize {
                    tab_size: 2,
                    hard_tabs: false,
                })
                .placeholder("SELECT …")
                .default_value(text.clone());
            editor.lsp_mut().completion_provider = Some(provider);
            editor
        });
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        let subject = Subject::Query {
            sql: text.clone(),
            folders: tables.read(cx).folders(),
            tables: tables.read(cx).tables().to_vec(),
        };
        let ai = cx.new(|cx| AiPanel::new(settings, subject, window, cx));
        let subscriptions = [
            cx.subscribe_in(&ai, window, |this, _, draft: &Drafted, window, cx| {
                this.take_draft(draft.0.clone(), window, cx);
                this.run(cx);
            }),
            cx.observe(&tables, |this, _, cx| this.tables_changed(cx)),
            cx.subscribe_in(&tables, window, |this, _, Use(name, kind), window, cx| {
                this.use_name(name, *kind, window, cx)
            }),
            cx.subscribe(&editor, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.run_on = None;
                    this.message = Message::None;
                    this.wrong = None;
                    this.mark(cx);
                    this.tell_ai(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.run(cx),
                _ => {}
            }),
        ];
        let path_is_new = path.is_none();
        QueryEditor {
            settings: settings.to_path_buf(),
            path,
            saved: text,
            editor,
            tables,
            running: None,
            ran_on: None,
            run_on: None,
            shown: None,
            wrong: None,
            table: cx.new(|cx| grid_state(window, cx)),
            naming: None,
            // For a new query it is the quickest start, when it can be used.
            ai_open: path_is_new && !is_narrow(window) && ai.read(cx).ready(),
            ai,
            message: Message::None,
            _subscriptions: subscriptions,
        }
    }

    /// Puts a query that was made elsewhere in the editor, as one edit that
    /// can be undone and is not saved.
    pub fn take_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.replace_all(text, window, cx));
        self.message = Message::None;
        self.wrong = None;
        self.mark(cx);
        self.tell_ai(cx);
    }

    fn tell_ai(&self, cx: &mut Context<Self>) {
        let tables = self.tables.read(cx);
        let subject = Subject::Query {
            sql: self.text(cx),
            folders: tables.folders(),
            tables: tables.tables().to_vec(),
        };
        self.ai.update(cx, |ai, cx| ai.set_subject(subject, cx));
    }

    pub fn text(&self, cx: &Context<Self>) -> String {
        self.editor.read(cx).value().to_string()
    }

    /// Whether its file was deleted, and it has no edits to keep.
    pub fn is_gone(&self, cx: &Context<Self>) -> bool {
        self.path.as_ref().is_some_and(|path| !path.exists()) && !self.changed(cx)
    }

    /// Whether there is something that is not saved.
    pub fn changed(&self, cx: &Context<Self>) -> bool {
        let text = self.text(cx);
        text != self.saved && !(self.path.is_none() && text.trim().is_empty())
    }

    /// What a run gave of other tables is not kept: it would pass for rows
    /// of these.
    fn tables_changed(&mut self, cx: &mut Context<Self>) {
        if self.ran_on.is_some() && self.ran_on.as_deref() != self.tables.read(cx).folder() {
            self.ran_on = None;
            self.running = None;
            self.shown = None;
            self.wrong = None;
            self.mark(cx);
        }
        self.run_if_ready(cx);
        self.tell_ai(cx);
        cx.notify();
    }

    /// Runs the query now, or once its tables are made, unless it or where
    /// they are from is changed before.
    pub fn run_when_ready(&mut self, cx: &mut Context<Self>) {
        self.run_on = self.tables.read(cx).from().cloned();
        self.run_if_ready(cx);
    }

    fn run_if_ready(&mut self, cx: &mut Context<Self>) {
        let tables = self.tables.read(cx);
        if self.run_on.is_none() || (tables.making() && tables.from() == self.run_on.as_ref()) {
            return;
        }
        // Not when others were chosen. Why there are none is shown in their
        // place.
        let ready = tables.folder().is_some() && tables.from() == self.run_on.as_ref();
        self.run_on = None;
        if ready {
            self.run(cx);
        }
    }

    /// Puts a name at the cursor. A table's makes the first query.
    pub fn use_name(
        &mut self,
        name: &str,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let empty = self.text(cx).trim().is_empty();
        let text = match kind {
            Kind::Table if empty => format!("SELECT *\nFROM {}", quoted(name)),
            _ => quoted(name),
        };
        self.editor.update(cx, |editor, cx| {
            editor.insert(text, window, cx);
            editor.focus(window, cx);
        });
    }

    pub fn run(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if text.trim().is_empty() {
            self.message = Message::Problem("Write a query first.".into());
            cx.notify();
            return;
        }
        self.start(
            SHOWN,
            cx,
            std::convert::identity,
            move |this, answer, cx| {
                this.table.update(cx, |table, cx| {
                    *table.delegate_mut() = Grid::of_query(&answer);
                    table.clear_selection(cx);
                    table.refresh(cx);
                });
                this.shown = Some((text, answer));
            },
        );
    }

    /// Runs the text and gives what it answers to `work`, then what that
    /// makes of it to `then`. A million rows take a moment to read and write,
    /// so all but `then` is done in the background.
    fn start<T: Send + 'static>(
        &mut self,
        limit: usize,
        cx: &mut Context<Self>,
        work: impl FnOnce(Answer) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let Some(folder) = self.tables.read(cx).folder().map(Path::to_path_buf) else {
            let wait = match self.tables.read(cx).making() {
                true => "The tables are not ready yet.",
                false => "Choose an export or a warehouse that has tables first.",
            };
            self.message = Message::Problem(wait.into());
            cx.notify();
            return;
        };
        self.message = Message::None;
        self.wrong = None;
        self.mark(cx);
        let text = self.text(cx);
        let folders = self.tables.read(cx).folders();
        self.ran_on = Some(folder);
        let ran = text.clone();
        let running = cx.background_spawn(async move {
            let program = process::program();
            queries::run(&program, &folders, &ran, limit)
                .await
                .map(work)
        });
        let task = cx.spawn(async move |this, cx| {
            let answer = first(running, tick(this.clone(), cx.clone())).await;
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                match answer {
                    Ok(answer) => then(this, answer, cx),
                    Err(wrong) => {
                        // It can have been edited since.
                        let same = this.text(cx) == text;
                        let at = wrong.at.filter(|_| same);
                        this.wrong = Some(Wrong { at, ..wrong });
                        this.mark(cx);
                    }
                }
                cx.notify();
            });
        });
        self.running = Some(Running {
            since: Instant::now(),
            exporting: limit == EXPORTED,
            _task: task,
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.running = None;
        self.message = Message::Stopped("Stopped".into());
        cx.notify();
    }

    /// Marks in the text what the last run found wrong.
    fn mark(&mut self, cx: &mut Context<Self>) {
        let wrong = self.wrong.clone();
        self.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            // The box of one that the pointer is on would stay without it.
            editor.clear_diagnostic_popover(cx);
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.reset(&text);
                if let Some(Wrong {
                    message,
                    at: Some(at),
                }) = wrong
                {
                    let place = text.offset_to_position(at.start)..text.offset_to_position(at.end);
                    diagnostics.push(
                        Diagnostic::new(place, message).with_severity(DiagnosticSeverity::Error),
                    );
                }
            }
            cx.notify();
        });
    }

    /// Asks where to, then writes all the rows of the query as CSV.
    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.path.as_deref().map_or("rows".to_string(), name_of);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let folder = home.unwrap_or_else(|| self.settings.clone());
        let chosen = cx.prompt_for_new_path(&folder, Some(&format!("{name}.csv")));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = chosen.await {
                let _ = this.update(cx, |this, cx| this.export_to(path, cx));
            }
        })
        .detach();
    }

    fn export_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let save = move |answer| save_rows(&answer, &path);
        self.start(EXPORTED, cx, save, |this, message, _| {
            this.message = message
        });
    }

    /// Writes its file, after asking for a name if it has none, or what to
    /// do if another program changed it.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            if self.naming.is_some() {
                return self.save_named(cx);
            }
            let naming = cx.new(|cx| InputState::new(window, cx).placeholder("VisitsByGender"));
            naming.update(cx, |naming, cx| naming.focus(window, cx));
            cx.subscribe_in(&naming, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.save_named(cx);
                }
            })
            .detach();
            self.naming = Some(naming);
            cx.notify();
            return;
        };
        let on_disk = match text_on_disk(&path) {
            Ok(text) => text,
            Err(e) => {
                let why = format!("Could not save: the file there cannot be read: {e}");
                self.message = Message::Problem(why.into());
                return cx.notify();
            }
        };
        if on_disk.is_none_or(|text| text == self.saved) {
            self.write(path, cx);
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("{} was changed by another program", name_of(&path)),
            Some("Saving replaces what is in the file now."),
            &["Replace it", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(0) = answer.await {
                let _ = this.update(cx, |this, cx| this.write(path, cx));
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub fn save_as(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.save(window, cx);
        let naming = self.naming.clone().unwrap();
        naming.update(cx, |naming, cx| {
            naming.set_value(name.to_string(), window, cx)
        });
        self.save_named(cx);
    }

    fn save_named(&mut self, cx: &mut Context<Self>) {
        let Some(naming) = &self.naming else {
            return;
        };
        let name = naming.read(cx).value().trim().to_string();
        let path = own_folder(&self.settings).join(format!("{name}.sql"));
        let good = check_name(&name).and_then(|()| match path.exists() {
            true => Err(format!("There is already a query {name}.")),
            false => Ok(()),
        });
        match good {
            Ok(()) => self.write(path, cx),
            Err(why) => self.message = Message::Problem(why.into()),
        }
        cx.notify();
    }

    /// The prefixes that the tables are named without, when they are those of a
    /// warehouse. Its config is beside their folder.
    fn strip_prefix(&self, cx: &Context<Self>) -> Vec<String> {
        let folder = self.tables.read(cx).folder().and_then(Path::parent);
        folder.map_or_else(Vec::new, warehouses::prefixes_in)
    }

    fn write(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let views = self.tables.read(cx).views();
        self.message = match queries::save(&path, &text, &views, &self.strip_prefix(cx), None) {
            Ok(no_url) => {
                self.saved = text;
                self.path = Some(path);
                self.naming = None;
                self.name_views(views, cx);
                saved(&no_url)
            }
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    /// Writes again which views the saved query reads, once DuckDB has said
    /// so. It is not waited for: until then the names in the SQL do.
    fn name_views(&self, views: Vec<View>, cx: &mut Context<Self>) {
        let tables = self.tables.read(cx);
        let (folders, Some(path)) = (tables.folders(), self.path.clone()) else {
            return;
        };
        if folders.is_empty() {
            return;
        }
        let sql = self.saved.clone();
        let strip_prefix = self.strip_prefix(cx);
        cx.spawn(async move |this, cx| {
            let Some(read) = queries::tables_read(&process::program(), &folders, &sql).await else {
                return;
            };
            // It may have been saved again, or deleted.
            if std::fs::read_to_string(&path).ok().as_ref() != Some(&sql) {
                return;
            }
            let written = queries::save(&path, &sql, &views, &strip_prefix, Some(&read));
            let _ = this.update(cx, |this, cx| {
                let now = this.path.as_ref() == Some(&path) && this.saved == sql;
                if now && !matches!(this.message, Message::None) {
                    this.message = match written {
                        Ok(no_url) => saved(&no_url),
                        Err(why) => Message::Problem(why.into()),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Does `then` once no edit would be lost by it.
    pub fn leave(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.changed(cx) {
            return then(self, window, cx);
        }
        let name = self.path.as_deref().map(name_of);
        let answer = window.prompt(
            PromptLevel::Warning,
            &match name {
                Some(name) => format!("Save the changes to {name}?"),
                None => "Save the new query?".to_string(),
            },
            Some("They are lost if you don't."),
            &["Save", "Don't save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(0) => {
                    this.save(window, cx);
                    // Else it needs a name or another answer first.
                    if !this.changed(cx) {
                        then(this, window, cx);
                    }
                }
                Ok(1) => then(this, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Returns to the list, once no edit would be lost by it.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(|_, _, cx| cx.emit(Close), window, cx);
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let name = self.path.as_deref().map(name_of);
        let mut badges = vec![badge("Query", Tone::Plain, cx)];
        if self.changed(cx) {
            badges.push(badge("Not saved", Tone::Warning, cx));
        }
        let back = back("close-query", "Queries")
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        let ready = self.running.is_none();
        header_marked(back, name.unwrap_or("New query".into()), badges, "", cx)
            .child(
                Button::new("export-rows")
                    .label("Export rows…")
                    .disabled(!ready || self.shown.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
            )
            .child(
                Button::new("save-query")
                    .label("Save")
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(match ready {
                true => Button::new("run-query")
                    .primary()
                    .label("Run")
                    .tooltip("⌘↩")
                    .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                false => Button::new("stop-query")
                    .label("Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            })
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let (source, about) = self.tables.update(cx, |tables, cx| {
            (tables.source_button(cx).into_any_element(), tables.about())
        });
        strip(cx)
            .child(muted("Tables from", cx))
            .child(source)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(about.map(|about| muted(about, cx).truncate())),
            )
            .child(
                Button::new("draft-with-ai")
                    .label("Draft with AI")
                    .selected(self.ai_open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ai_open = !this.ai_open;
                        cx.notify();
                    })),
            )
    }

    fn name_strip(&self, naming: &Entity<InputState>, cx: &Context<Self>) -> Div {
        strip(cx)
            .child(muted("Name", cx))
            .child(div().w(px(260.)).child(Input::new(naming).small()))
            .child(
                Button::new("save-named")
                    .primary()
                    .small()
                    .label("Save query")
                    .on_click(cx.listener(|this, _, _, cx| this.save_named(cx))),
            )
            .child(
                Button::new("cancel-name")
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.naming = None;
                        this.message = Message::None;
                        cx.notify();
                    })),
            )
            .child(muted("Letters, digits and _.", cx))
    }

    /// The bar above the rows: how many there are and how long the query took.
    fn results_bar(&self, cx: &Context<Self>) -> Div {
        let rows = self.shown.as_ref().map(|(_, answer)| {
            let count = answer.rows.len() as u64;
            muted(
                match answer.more {
                    true => format!("First {} rows", thousands(count)),
                    false => format!("{} from the full tables", counted(count, "row")),
                },
                cx,
            )
        });
        let time = match (&self.running, &self.shown) {
            (Some(running), _) => {
                let what = match running.exporting {
                    true => "Exporting",
                    false => "Running",
                };
                Some(format!(
                    "{what}… {}",
                    precise_duration(running.since.elapsed())
                ))
            }
            (None, Some((_, answer))) => Some(format!("Ran in {}", precise_duration(answer.took))),
            (None, None) => None,
        };
        let old = self
            .shown
            .as_ref()
            .filter(|(text, _)| *text != self.text(cx))
            .map(|_| badge("Before the last edit", Tone::Warning, cx).flex_none());
        strip(cx)
            .bg(cx.theme().background)
            .h(px(42.))
            .child(section("Rows").flex_none())
            .child(div().flex_1())
            .children(old)
            .children(rows.map(|rows| rows.min_w_0().truncate()))
            .children(time.map(|time| {
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_semibold()
                    .child(SharedString::from(time))
            }))
    }

    fn problem(&self, wrong: &Wrong, cx: &Context<Self>) -> Div {
        let place = wrong.at.as_ref().map(|at| {
            let place = self.editor.read(cx).text().offset_to_position(at.start);
            Button::new("go-to")
                .link()
                .small()
                .label(format!("Line {}", place.line + 1))
                .accessibility_label("Go to the mistake")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.editor.update(cx, |editor, cx| {
                        editor.set_cursor_position(place, window, cx);
                        editor.focus(window, cx);
                    })
                }))
        });
        div()
            .h_flex()
            .items_start()
            .flex_none()
            .gap(px(10.))
            .px(GUTTER)
            .py(px(10.))
            .border_b_1()
            .border_color(cx.theme().border)
            .children(place)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(cx.theme().danger)
                    .child(SharedString::from(wrong.message.clone())),
            )
    }

    fn results(&self, cx: &mut Context<Self>) -> Div {
        let status = self.tables.update(cx, |tables, cx| tables.status(cx));
        let ready = status.is_none();
        div()
            .v_flex()
            .size_full()
            .child(self.results_bar(cx))
            .children(status)
            .children(self.wrong.as_ref().map(|wrong| self.problem(wrong, cx)))
            .when(self.shown.is_some(), |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_h(px(0.))
                        .child(grid_table(&self.table, "Rows").bordered(false)),
                )
            })
            .when(
                ready && self.shown.is_none() && self.wrong.is_none(),
                |this| {
                    this.child(
                        muted("Press Run, or ⌘↩ in the query, to see its rows.", cx)
                            .px(GUTTER)
                            .py(px(12.)),
                    )
                },
            )
    }
}

/// Says that a query was saved, and which views it reads have no `url`.
fn saved(no_url: &[String]) -> Message {
    match no_url {
        [] => Message::Good("Saved".into()),
        views => Message::Info(
            format!(
                "Saved. fhir-pipes refresh can run it once these views have a url: {}.",
                views.join(", ")
            )
            .into(),
        ),
    }
}

/// Writes the rows to `path` as CSV, and says how that went.
fn save_rows(answer: &Answer, path: &Path) -> Message {
    let rows = counted(answer.rows.len() as u64, "row");
    match queries::write_csv(answer, path) {
        Ok(()) if answer.more => Message::Problem(
            format!("Saved the first {rows}. The query has more, which were left out.").into(),
        ),
        Ok(()) => Message::Good(format!("Saved {rows} to {}", path.display()).into()),
        Err(why) => Message::Problem(why.into()),
    }
}

impl Render for QueryEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = px(420.).min(window.viewport_size().height * 0.45);
        let message = self.message.line(cx).map(|line| strip(cx).child(line));
        let naming = self.naming.as_ref().map(|n| self.name_strip(n, cx));
        page()
            .child(self.header(cx))
            .children(naming)
            .children(message)
            .child(self.toolbar(cx))
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .flex_1()
                    .min_h(px(0.))
                    // In a small window the panel has its place.
                    .when(!(self.ai_open && is_narrow(window)), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .w(px(262.))
                                .h_full()
                                .border_r_1()
                                .border_color(cx.theme().border)
                                .child(self.tables.clone()),
                        )
                    })
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            v_resizable("query-and-rows")
                                .child(
                                    resizable_panel().child(
                                        Editor::new(&self.editor)
                                            .h_full()
                                            .appearance(false)
                                            .bordered(false)
                                            .aria_label("The query's SQL"),
                                    ),
                                )
                                .child(
                                    resizable_panel()
                                        .size(rows)
                                        .size_range(px(120.)..px(2_000.))
                                        .child(self.results(cx)),
                                ),
                        ),
                    )
                    .when(self.ai_open, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .w(ai_panel::WIDTH)
                                .h_full()
                                .border_l_1()
                                .border_color(cx.theme().border)
                                .child(self.ai.clone()),
                        )
                    }),
            )
    }
}

/// Completes the names of the tables and their columns.
struct Names(WeakEntity<QueryTables>);

impl CompletionProvider for Names {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let sql = text.to_string();
        let (start, found) = match self.0.upgrade() {
            Some(tables) => queries::suggest(&tables.read(cx).tables(), &sql, offset),
            None => (offset, Vec::new()),
        };
        let range = lsp_types::Range {
            start: text.offset_to_position(start),
            end: text.offset_to_position(offset),
        };
        let items = found.into_iter().map(|suggestion| CompletionItem {
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: quoted(&suggestion.name),
            })),
            // The part of the name that is shown as typed.
            filter_text: Some(sql[start..offset].to_string()),
            label: suggestion.name,
            detail: Some(suggestion.what),
            ..Default::default()
        });
        Task::ready(Ok(CompletionResponse::Array(items.collect())))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let mut typed = new_text.chars();
        matches!((typed.next(), typed.next()), (Some(c), None) if c.is_alphanumeric() || c == '_' || c == '.')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_rows_says_when_some_were_left_out_or_the_file_was_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rows.csv");
        let answer = |more| Answer {
            columns: vec![("id".into(), "VARCHAR".into())],
            rows: vec![vec!["p1".into()]],
            more,
            took: std::time::Duration::ZERO,
        };
        let Message::Good(said) = save_rows(&answer(false), &path) else {
            panic!("it was saved");
        };
        assert!(said.starts_with("Saved 1 row to "));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "id\np1\n");
        let said = save_rows(&answer(true), &path);
        assert!(said.problem().contains("The query has more"));
        let said = save_rows(&answer(false), &dir.path().join("none/rows.csv"));
        assert!(said.problem().starts_with("Could not save the rows"));
    }
}
