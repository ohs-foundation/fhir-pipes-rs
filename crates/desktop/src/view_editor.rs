// ABOUTME: The page where a view is written: its JSON, what is wrong with it, and the rows it makes.
// ABOUTME: trial.rs checks and runs it after each edit; the file changes only when it is saved.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{
    Editor, EditorState, InputEvent, Position, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, RopeExt as _, TabSize,
};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{TableEvent, TableState};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Entity, EventEmitter, FontWeight, HighlightStyle, PathPromptOptions,
    PromptLevel, SharedString, StyledText, Subscription, Task, Window, div, px,
};
use serde_json::Value;

use crate::ai_panel::{self, AiPanel, Drafted};
use crate::builder_pane::{self, BuilderPane};
use crate::draft::Subject;
use crate::grid::{Grid, grid_state, grid_table};
use crate::jobs::{History, Jobs, precise_duration, thousands};
use crate::process::{self, Outcome};
use crate::sample;
use crate::settings::make_private_dir;
use crate::sql_pane::SqlPane;
use crate::tests_pane::{TestsPane, ask_to_leave};
use crate::trial::{self, Data, Made, Problem, Sample, Trial};
use crate::ui::{GUTTER, Message, Tone, badge, header_marked, muted, page, section};
use crate::views::{View, Workbench, file_name, own_folder, replace_file};

/// How long after the last edit the view is tried.
const PAUSE: Duration = Duration::from_millis(200);
/// How many resources a view can be tried on.
const SAMPLES: [usize; 4] = [100, 500, 5_000, 50_000];

/// What the editor asks of the views page.
pub enum Ask {
    Close,
    /// Make the table of the view with this name, from this export.
    Build(String, Option<PathBuf>),
}

/// Where the text came from, and so where it is saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A file that is there.
    File(PathBuf),
    /// A file that saving makes.
    New(PathBuf),
    /// It comes with the app and cannot be changed.
    Included,
    /// It is from the guide with this name and version, and cannot be changed.
    Guide(String),
}

impl Origin {
    /// The file it is saved in.
    fn file(&self) -> Option<&Path> {
        match self {
            Origin::File(path) | Origin::New(path) => Some(path),
            Origin::Included | Origin::Guide(_) => None,
        }
    }

    /// It can only be read, or copied.
    fn fixed(&self) -> bool {
        self.file().is_none()
    }
}

/// What the page shows of the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Builder,
    Json,
    Sql,
    Tests,
}

/// The rows the table shows.
struct Shown {
    /// The view that made them.
    text: String,
    made: Made,
    took: Duration,
}

/// The resource of the selected row.
struct Source {
    title: SharedString,
    json: SharedString,
    /// Where the row's values are in `json`.
    marks: Vec<Range<usize>>,
}

pub struct ViewEditor {
    settings: PathBuf,
    workbench: Result<Workbench, String>,
    /// The exports it can be tried on, with a name for each.
    exports: Rc<[(String, PathBuf)]>,
    finding: Option<Task<()>>,
    origin: Origin,
    editor: Entity<EditorState>,
    /// The view's name in the text, as it was when that was last JSON.
    name: Option<String>,
    /// The text in the file.
    saved: String,
    marks: RangeDecorationCollection,
    problems: Vec<Problem>,
    /// The text that `problems` are about.
    checked: String,
    /// The trial that is running, and when it started. Dropping it stops it.
    trial: Option<(Task<()>, Instant)>,
    shown: Option<Shown>,
    /// Why the last run made no rows.
    failed: Option<String>,
    sample: Option<Arc<Sample>>,
    table: Entity<TableState<Grid>>,
    source: Option<Source>,
    message: Message,
    mode: Mode,
    builder: Entity<BuilderPane>,
    tests: Entity<TestsPane>,
    sql: Entity<SqlPane>,
    ai: Entity<AiPanel>,
    /// The panel for drafting with AI is open.
    ai_open: bool,
    _subscriptions: [Subscription; 5],
}

impl EventEmitter<Ask> for ViewEditor {}

impl ViewEditor {
    pub fn new(
        settings: &Path,
        origin: Origin,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("json")
                .tab_size(TabSize {
                    tab_size: 2,
                    hard_tabs: false,
                })
                .default_value(text.clone())
        });
        let marks = editor.update(cx, |editor, cx| {
            editor.create_range_decorations_collection(Vec::new(), cx)
        });
        let table = cx.new(|cx| grid_state(window, cx));
        let file = origin.file().map(Path::to_path_buf);
        let tests = cx.new(|cx| TestsPane::new(file, text.clone(), cx));
        let sql = cx.new(|cx| SqlPane::new(text.clone(), window, cx));
        let subject = Subject::View {
            json: text.clone(),
            data: None,
        };
        let ai = cx.new(|cx| AiPanel::new(settings, subject, window, cx));
        let builder = cx.new(|cx| BuilderPane::new(text.clone(), window, cx));
        builder.update(cx, |builder, _| builder.fixed = origin.fixed());
        let subscriptions = [
            cx.subscribe_in(&ai, window, |this, _, draft: &Drafted, window, cx| {
                if this.origin.fixed() {
                    this.edit_copy(cx);
                }
                this.take_draft(draft.0.clone(), window, cx);
            }),
            cx.subscribe_in(&builder, window, |this, _, ask, window, cx| match ask {
                builder_pane::Ask::Edited(text) => this.take_draft(text.clone(), window, cx),
                builder_pane::Ask::Fix(problem) => this.fix(*problem, window, cx),
            }),
            // The number that failed is on the button that shows them.
            cx.observe(&tests, |_, _, cx| cx.notify()),
            cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.message = Message::None;
                    this.editor
                        .update(cx, |editor, cx| editor.clear_diagnostic_popover(cx));
                    this.try_after(PAUSE, cx);
                }
            }),
            cx.subscribe(&table, |this, _, event: &TableEvent, cx| {
                if let TableEvent::SelectRow(row) = event
                    && let Some(row) = this.table.read(cx).delegate().given_row(*row)
                {
                    this.show_source(row, cx);
                }
            }),
        ];
        let mut this = ViewEditor {
            settings: settings.to_path_buf(),
            workbench: Workbench::read(settings),
            exports: Rc::new([]),
            finding: None,
            name: None,
            saved: match origin {
                Origin::New(_) => String::new(),
                Origin::File(_) | Origin::Included | Origin::Guide(_) => text,
            },
            // For a new view it is the quickest start, when it can be used.
            ai_open: matches!(origin, Origin::New(_)) && !is_narrow(window) && ai.read(cx).ready(),
            origin,
            editor,
            marks,
            problems: Vec::new(),
            checked: String::new(),
            trial: None,
            shown: None,
            failed: None,
            sample: None,
            table,
            source: None,
            message: Message::None,
            mode: Mode::Builder,
            builder,
            tests,
            sql,
            ai,
            _subscriptions: subscriptions,
        };
        if let Err(why) = &this.workbench {
            this.message = Message::Problem(why.clone().into());
        } else if this.data().is_none() {
            let view = View::parse(this.text(cx), true).ok();
            let resource = view.as_ref().map(|v| v.resource.as_str());
            if let Some(folder) = export_to_try(settings, resource) {
                this.remember(|saved| saved.data = Some(folder));
            }
        }
        this.find_exports(cx);
        this.try_after(Duration::ZERO, cx);
        this
    }

    /// Looks for the exports. A folder can be on a disk that is slow to
    /// answer, so not while the page is drawn.
    fn find_exports(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        let finding = cx.background_spawn(async move { exports(&settings) });
        self.finding = Some(cx.spawn(async move |this, cx| {
            let exports = finding.await;
            let _ = this.update(cx, |this, cx| {
                this.exports = exports.into();
                cx.notify();
            });
        }));
    }

    /// Puts a view that was made elsewhere in the editor, as one edit that can
    /// be undone and is not saved.
    pub fn take_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.replace_all(text, window, cx));
        self.message = Message::None;
        self.try_after(PAUSE, cx);
    }

    fn text(&self, cx: &Context<Self>) -> String {
        self.editor.read(cx).value().to_string()
    }

    fn text_changed(&self, cx: &Context<Self>) -> bool {
        !self.origin.fixed() && self.text(cx) != self.saved
    }

    /// Whether there is something that is not saved.
    pub fn changed(&self, cx: &Context<Self>) -> bool {
        self.text_changed(cx) || self.tests.read(cx).unsaved()
    }

    fn data(&self) -> Option<&PathBuf> {
        self.workbench.as_ref().ok()?.saved.data.as_ref()
    }

    fn sample_size(&self) -> usize {
        let saved = |w: &Workbench| w.saved.sample.max(1);
        self.workbench.as_ref().map_or(SAMPLES[1], saved)
    }

    fn remember(&mut self, change: impl FnOnce(&mut crate::views::Saved)) {
        if let Ok(workbench) = &mut self.workbench
            && let Err(why) = workbench.change(change)
        {
            self.message = Message::Problem(why.into());
        }
    }

    /// The page was opened again: takes over a change made to the file by
    /// another program, unless there are edits here.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Origin::File(path) = &self.origin
            && !self.text_changed(cx)
            && let Ok(text) = std::fs::read_to_string(path)
            && text != self.saved
        {
            self.take(text, window, cx);
        }
        self.reread_tests(cx);
        self.find_exports(cx);
    }

    fn reread_tests(&self, cx: &mut Context<Self>) {
        let file = self.origin.file().map(Path::to_path_buf);
        self.tests.update(cx, |tests, cx| tests.set_file(file, cx));
    }

    /// Shows the text that the file now has.
    fn take(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.saved = text.clone();
        self.editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
        self.message = Message::Info("Read again: the file had changed.".into());
        self.try_after(Duration::ZERO, cx);
    }

    /// Tries the text as it is after `pause`, in place of a trial that has
    /// not ended.
    fn try_after(&mut self, pause: Duration, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if let Some(name) = field(&text, "name").filter(|name| !name.is_empty()) {
            self.name = Some(name);
        }
        let subject = Subject::View {
            json: text.clone(),
            data: self.data().cloned(),
        };
        self.ai.update(cx, |ai, cx| ai.set_subject(subject, cx));
        self.builder
            .update(cx, |builder, cx| builder.set_text(text.clone(), cx));
        let data = match self.data() {
            Some(folder) => Data::Export(folder.clone(), self.sample_size()),
            None => Data::None,
        };
        let earlier = self.sample.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let trying = trial::run(process::program(), text.clone(), data, earlier);
            let trying = cx.background_executor().spawn(trying);
            let counting = async {
                // The time so far is shown once it is long enough to notice.
                loop {
                    cx.background_executor().timer(PAUSE).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
                std::future::pending().await
            };
            let trial = first(trying, counting).await;
            let _ = this.update(cx, |this, cx| this.tried(text, trial, cx));
        });
        self.trial = Some((task, Instant::now() + pause));
        cx.notify();
    }

    fn tried(&mut self, text: String, trial: Trial, cx: &mut Context<Self>) {
        self.trial = None;
        self.problems = trial.problems;
        self.checked = text.clone();
        // Text that is not JSON has no view to test.
        if !matches!(self.problems.as_slice(), [Problem { code: None, .. }]) {
            self.tests
                .update(cx, |tests, cx| tests.set_text(text.clone(), cx));
        }
        self.mark(cx);
        match trial.made {
            Some(Ok((made, took))) => {
                self.failed = None;
                self.source = None;
                self.sample = Some(made.sample.clone());
                self.table.update(cx, |table, cx| {
                    let grid = Grid::new(made.rows.clone(), &text);
                    *table.delegate_mut() = grid.sorted_like(table.delegate());
                    table.clear_selection(cx);
                    table.refresh(cx);
                });
                self.shown = Some(Shown { text, made, took });
            }
            Some(Err(why)) => self.failed = Some(why),
            None => self.failed = None,
        }
        let (problems, sample) = (self.problems.clone(), self.sample.clone());
        self.builder
            .update(cx, |builder, cx| builder.set_trial(problems, sample, cx));
        cx.notify();
    }

    /// Marks the problems in the text.
    fn mark(&mut self, cx: &mut Context<Self>) {
        let (danger, warning) = (cx.theme().danger, cx.theme().warning);
        let problems = self.problems.clone();
        let lines = self.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            let mut lines = Vec::new();
            // The box of one that the pointer is on would stay without it.
            editor.clear_diagnostic_popover(cx);
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.reset(&text);
                for problem in &problems {
                    let Some(range) = problem.span.map(positions) else {
                        continue;
                    };
                    let severity = if problem.error {
                        DiagnosticSeverity::Error
                    } else {
                        DiagnosticSeverity::Warning
                    };
                    let color = if problem.error { danger } else { warning };
                    let line = range.start.line;
                    let start = text.position_to_offset(&Position::new(line, 0));
                    let end = text.position_to_offset(&Position::new(line, u32::MAX));
                    lines.push(
                        RangeDecoration::new(start..end)
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(color.opacity(0.09)),
                    );
                    diagnostics.push(
                        Diagnostic::new(range, problem.message.clone()).with_severity(severity),
                    );
                }
            }
            cx.notify();
            lines
        });
        self.marks.set(lines, cx);
    }

    /// Puts the cursor where a problem is.
    fn go_to(&mut self, problem: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(span) = self.problems.get(problem).and_then(|p| p.span) {
            self.editor.update(cx, |editor, cx| {
                editor.set_cursor_position(positions(span).start, window, cx)
            });
        }
    }

    /// Puts what was probably meant in place of a mistake.
    fn fix(&mut self, problem: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Its place is not known once the text has changed.
        let Some(problem) = self
            .problems
            .get(problem)
            .filter(|_| self.checked == self.text(cx))
        else {
            return;
        };
        let (Some(span), Some(replacement)) = (problem.span, problem.replacement.clone()) else {
            return;
        };
        self.editor.update(cx, |editor, cx| {
            let place = positions(span);
            let [start, end] =
                [place.start, place.end].map(|p| editor.text().position_to_offset(&p));
            let mut text = editor.value().to_string();
            text.replace_range(start..end, &replacement);
            editor.replace_all(text, window, cx);
            editor.set_cursor_position(place.start, window, cx);
        });
        self.try_after(Duration::ZERO, cx);
    }

    fn show_source(&mut self, row: usize, cx: &mut Context<Self>) {
        self.source = self.shown.as_ref().and_then(|shown| {
            let id = shown.made.sources.get(row)?;
            let resource = shown.made.sample.resource(id)?;
            let value: Value = serde_json::from_str(resource).ok()?;
            let json = serde_json::to_string_pretty(&value).ok()?;
            Some(Source {
                title: format!("{}/{id}", shown.made.sample.resource).into(),
                marks: marks(&json, shown.made.rows.rows.get(row)?),
                json: json.into(),
            })
        });
        cx.notify();
    }

    /// Starts a test of the selected row's resource.
    fn keep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let resource = self.source.as_ref().map(|s| serde_json::from_str(&s.json));
        if let Some(Ok(resource)) = resource {
            self.mode = Mode::Tests;
            self.tests
                .update(cx, |tests, cx| tests.keep(&resource, window, cx));
            cx.notify();
        }
    }

    /// Writes the file, then does `then`. Asks first when that would undo a
    /// change by another program.
    pub fn save(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, expected) = match &self.origin {
            Origin::File(path) => (path.clone(), Some(self.saved.clone())),
            Origin::New(path) => (path.clone(), None),
            Origin::Included | Origin::Guide(_) => return,
        };
        let on_disk = std::fs::read_to_string(&path).ok();
        if on_disk.is_none() || on_disk == expected {
            if self.write(&path, cx) {
                then(self, window, cx);
            }
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("{} was changed by another program", file_name(&path)),
            Some("Saving replaces what is in the file now."),
            &["Replace it", "Use the file's version", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(0) if this.write(&path, cx) => then(this, window, cx),
                Ok(1) => {
                    this.origin = Origin::File(path);
                    this.take(on_disk.unwrap_or_default(), window, cx);
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Whether the text was written, and the test that is being written too.
    fn write(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let text = self.text(cx);
        let written = match path.parent() {
            Some(folder) if folder == own_folder(&self.settings) => make_private_dir(folder),
            _ => Ok(()),
        }
        .and_then(|()| replace_file(path, &text));
        self.message = match &written {
            Ok(()) => {
                self.saved = text;
                self.origin = Origin::File(path.to_path_buf());
                Message::Good("Saved".into())
            }
            Err(e) => Message::Problem(format!("Could not save: {e}").into()),
        };
        cx.notify();
        if written.is_err() || !self.tests.read(cx).unsaved() {
            return written.is_ok();
        }
        let test = self.tests.update(cx, |tests, cx| tests.save(cx));
        if !test {
            self.mode = Mode::Tests;
            self.message =
                Message::Problem("The view is saved. The test is not: see what it needs.".into());
        }
        test
    }

    /// Does `then` once nothing here would be lost by it: at once, or after
    /// asking what to do with edits that are not saved.
    pub fn leave(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tests.read(cx).unsaved() {
            let answer = ask_to_leave(window, cx);
            cx.spawn_in(window, async move |this, cx| {
                if answer.await {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.tests.update(cx, |tests, cx| tests.close_form(cx));
                        this.leave(then, window, cx);
                    });
                }
            })
            .detach();
            return;
        }
        if !self.text_changed(cx) {
            return then(self, window, cx);
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save the changes to {}?", self.name()),
            Some("They are lost if you don't."),
            &["Save", "Don't save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(0) => this.save(then, window, cx),
                Ok(1) => then(this, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Goes on with a copy of an included view in the person's own folder.
    fn edit_copy(&mut self, cx: &mut Context<Self>) {
        let file = own_folder(&self.settings).join(format!("{}.json", self.name()));
        let of = match &self.origin {
            Origin::Guide(_) => "the guide's",
            _ => "the included one",
        };
        self.origin = Origin::New(file);
        self.saved = String::new();
        self.builder.update(cx, |builder, cx| {
            builder.fixed = false;
            cx.notify();
        });
        self.reread_tests(cx);
        self.message = Message::Info(
            format!("This is now your copy. Once saved, it is used in place of {of}.").into(),
        );
        cx.notify();
    }

    fn build(&mut self, cx: &mut Context<Self>) {
        if self.text_changed(cx) {
            self.message =
                Message::Problem("Save the view first. Tables are made from the file.".into());
        } else {
            match View::parse(self.text(cx), true) {
                Ok(view) => cx.emit(Ask::Build(view.name, self.data().cloned())),
                Err(why) => self.message = Message::Problem(why.into()),
            }
        }
        cx.notify();
    }

    /// The view's name, or else the file's.
    fn name(&self) -> String {
        match (&self.name, &self.origin) {
            (Some(name), _) => name.clone(),
            (None, Origin::File(path) | Origin::New(path)) => file_name(path),
            (None, Origin::Included | Origin::Guide(_)) => "View".to_string(),
        }
    }

    fn choose_data(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.remember(|saved| saved.data = Some(folder));
        self.try_after(Duration::ZERO, cx);
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.choose_data(folder, cx));
            }
        })
        .detach();
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let back = Button::new("close-view")
            .link()
            .label("Views")
            .accessibility_label("Back to views")
            .on_click(cx.listener(|this, _, window, cx| {
                this.leave(|_, _, cx| cx.emit(Ask::Close), window, cx)
            }));
        let changed = self.changed(cx);
        let status = field(&self.text(cx), "status").filter(|s| !s.is_empty());
        let status = status.map(|s| {
            let mut letters = s.chars();
            let first = letters.next().map(|c| c.to_ascii_uppercase());
            badge(
                first.into_iter().chain(letters).collect::<String>(),
                Tone::Plain,
                cx,
            )
        });
        let edited = changed.then(|| badge("Not saved", Tone::Warning, cx));
        let note = match &self.origin {
            Origin::File(path) | Origin::New(path) => short(path),
            Origin::Included => "Comes with the app".to_string(),
            Origin::Guide(label) => format!("From {label}"),
        };
        let header = header_marked(
            back,
            self.name(),
            status.into_iter().chain(edited),
            note,
            cx,
        );
        let (tests, failing) = self.tests.read(cx).counts();
        let tests = match (tests, failing) {
            (0, _) => "Tests".to_string(),
            (_, 0) => format!("Tests {tests}"),
            _ => format!("Tests, {failing} failing"),
        };
        let this = cx.entity();
        let modes = TabBar::new("mode")
            .segmented()
            .selected_index(match self.mode {
                Mode::Builder => 0,
                Mode::Json => 1,
                Mode::Sql => 2,
                Mode::Tests => 3,
            })
            .child(Tab::new().label("Builder"))
            .child(Tab::new().label("JSON"))
            .child(Tab::new().label("SQL"))
            .child(Tab::new().label(tests))
            .on_click(move |at, window, cx| {
                this.update(cx, |this, cx| {
                    this.mode = match at {
                        0 => Mode::Builder,
                        1 => Mode::Json,
                        2 => {
                            // The text can only change in the other modes.
                            let text = this.text(cx);
                            this.sql.update(cx, |sql, cx| sql.show(text, window, cx));
                            Mode::Sql
                        }
                        _ => Mode::Tests,
                    };
                    cx.notify();
                })
            });
        let header = header.child(modes);
        let header = match self.origin {
            Origin::Included | Origin::Guide(_) => header.child(
                Button::new("copy-view")
                    .label("Edit a copy")
                    .on_click(cx.listener(|this, _, _, cx| this.edit_copy(cx))),
            ),
            Origin::File(_) | Origin::New(_) => {
                header.child(Button::new("save-view").label("Save").on_click(
                    cx.listener(|this, _, window, cx| this.save(|_, _, _| {}, window, cx)),
                ))
            }
        };
        header.child(
            Button::new("build-table")
                .primary()
                .label("Build table…")
                .on_click(cx.listener(|this, _, _, cx| this.build(cx))),
        )
    }

    /// The strip with what the view is tried on.
    fn toolbar(&self, cx: &Context<Self>) -> Div {
        let this = cx.entity();
        let known = self.exports.clone();
        let current = self.data().cloned();
        let label = match &current {
            None => "Choose an export".to_string(),
            Some(folder) => known
                .iter()
                .find(|(_, path)| path == folder)
                .map_or_else(|| file_name(folder), |(name, _)| name.clone()),
        };
        let data = Button::new("try-on")
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu({
                let this = this.clone();
                move |menu, _, _| {
                    let menu = known.iter().fold(menu, |menu, (name, folder)| {
                        let (this, chosen) = (this.clone(), folder.clone());
                        menu.item(
                            PopupMenuItem::new(name.clone())
                                .checked(current.as_ref() == Some(folder))
                                .on_click(move |_, _, cx| {
                                    let folder = chosen.clone();
                                    this.update(cx, |this, cx| this.choose_data(folder, cx));
                                }),
                        )
                    });
                    let this = this.clone();
                    menu.item(PopupMenuItem::new("Choose a folder…").on_click(
                        move |_, window, cx| {
                            this.update(cx, |this, cx| this.choose_folder(window, cx))
                        },
                    ))
                }
            });
        let size = self.sample_size();
        let first = |size: usize| format!("First {}", thousands(size as u64));
        let sample = Button::new("sample")
            .label(first(size))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                SAMPLES.iter().fold(menu, |menu, choice| {
                    let this = this.clone();
                    menu.item(
                        PopupMenuItem::new(first(*choice))
                            .checked(*choice == size)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.remember(|saved| saved.sample = *choice);
                                    this.try_after(Duration::ZERO, cx);
                                })
                            }),
                    )
                })
            });
        strip(cx)
            .child(muted("Try on", cx))
            .child(data)
            .child(muted("Sample", cx))
            .child(sample)
            .child(div().flex_1().min_w_0().children(self.message.line(cx)))
            .child(muted("Updates as you edit", cx))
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

    fn problem_list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let problems =
            self.problems.iter().enumerate().map(|(i, problem)| {
                let (word, tone) = match problem.error {
                    true => ("Error", Tone::Problem),
                    false => ("Warning", Tone::Warning),
                };
                let line = problem.span.map(|span| format!("line {}", span.line + 1));
                let line_label = line.clone().unwrap_or_default();
                div()
                    .v_flex()
                    .gap(px(6.))
                    .p(px(12.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius_lg)
                    .bg(cx.theme().background)
                    .child(
                        div()
                            .h_flex()
                            .gap(px(8.))
                            .child(badge(word, tone, cx))
                            .children(problem.code.clone().map(|code| {
                                div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(px(12.))
                                    .child(code)
                            }))
                            .children(line.map(|line| {
                                Button::new(("go-to", i))
                                    .link()
                                    .small()
                                    .label(line)
                                    .accessibility_label(format!("Go to {line_label}"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.go_to(i, window, cx)
                                    }))
                            })),
                    )
                    .child(named(&problem.message))
                    .children(problem.replacement.as_ref().map(|replacement| {
                        div().h_flex().child(
                            Button::new(("fix", i))
                                .small()
                                .label(format!("Change to {replacement}"))
                                .on_click(
                                    cx.listener(move |this, _, window, cx| this.fix(i, window, cx)),
                                ),
                        )
                    }))
            });
        div()
            .id("problems")
            .v_flex()
            .flex_none()
            .w(px(340.))
            .h_full()
            .p(px(16.))
            .gap(px(10.))
            .border_l_1()
            .border_color(cx.theme().border)
            .overflow_y_scroll()
            .child(section("Problems"))
            .children(problems)
    }

    /// The bar above the rows: how many there are, of what, and how long the
    /// run took.
    fn results_bar(&self, cx: &Context<Self>) -> Div {
        let bar = strip(cx)
            .bg(cx.theme().background)
            .h(px(42.))
            .child(section("Rows"));
        let counted = self.shown.as_ref().map(|shown| {
            let (rows, sample) = (shown.made.rows.rows.len() as u64, &shown.made.sample);
            let some = if shown.made.rows.more { "First " } else { "" };
            muted(
                format!(
                    "{some}{} from {} {} resources",
                    counted(rows, "row"),
                    thousands(sample.len() as u64),
                    sample.resource
                ),
                cx,
            )
        });
        let running = self.trial.as_ref().and_then(|(_, since)| {
            let so_far = Instant::now().checked_duration_since(*since)?;
            (so_far > PAUSE).then(|| format!("Running… {}", precise_duration(so_far)))
        });
        let time = running.or_else(|| {
            let took = precise_duration(self.shown.as_ref()?.took);
            Some(format!("Ran in {took}"))
        });
        // Rows that an earlier text made stay, and say so.
        let old = self
            .shown
            .as_ref()
            .filter(|shown| self.trial.is_none() && shown.text != self.text(cx))
            .map(|_| match self.problems.iter().find(|p| p.error) {
                Some(Problem {
                    span: Some(span), ..
                }) if self.mode == Mode::Json => {
                    format!("Rows from before the error on line {}", span.line + 1)
                }
                _ => "Rows from before the error".to_string(),
            });
        bar.child(div().flex_1())
            .children(old.map(|old| badge(old, Tone::Warning, cx)))
            .children(counted)
            .children(time.map(|time| {
                div()
                    .text_size(px(12.))
                    .font_semibold()
                    .child(SharedString::from(time))
            }))
    }

    fn results(&self, cx: &Context<Self>) -> Div {
        let note = match (&self.failed, &self.shown) {
            (Some(why), _) => Some((why.clone(), cx.theme().danger)),
            (None, None) if self.data().is_none() => Some((
                "Choose an export's folder above to see the rows this view makes.".to_string(),
                cx.theme().muted_foreground,
            )),
            (None, Some(shown)) if shown.made.rows.rows.is_empty() => Some((
                "The view ran, and none of these resources gave a row.".to_string(),
                cx.theme().muted_foreground,
            )),
            _ => None,
        };
        let rows =
            div()
                .v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .children(note.map(|(note, color)| {
                    div().px(GUTTER).py(px(12.)).text_color(color).child(note)
                }))
                .when(self.shown.is_some(), |this| {
                    this.child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .child(grid_table(&self.table, "Rows").bordered(false)),
                    )
                });
        div()
            .v_flex()
            .size_full()
            .child(self.results_bar(cx))
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .flex_1()
                    .min_h(px(0.))
                    .child(rows)
                    .children(
                        self.source
                            .as_ref()
                            .map(|source| self.source_pane(source, cx)),
                    ),
            )
    }

    fn source_pane(&self, source: &Source, cx: &Context<Self>) -> impl IntoElement + use<> {
        let mark = HighlightStyle {
            background_color: Some(cx.theme().yellow.opacity(0.35)),
            ..Default::default()
        };
        let marks = source.marks.iter().map(|range| (range.clone(), mark));
        div()
            .v_flex()
            .flex_none()
            .w(px(390.))
            .h_full()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .h_flex()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(8.))
                    .child(section(source.title.clone()).truncate())
                    .child(muted("where this row came from", cx).flex_1())
                    .when(!self.origin.fixed(), |this| {
                        this.child(
                            Button::new("keep")
                                .small()
                                .label("Keep as test…")
                                .on_click(cx.listener(|this, _, window, cx| this.keep(window, cx))),
                        )
                    })
                    .child(
                        Button::new("close-source")
                            .ghost()
                            .small()
                            .label("Close")
                            .accessibility_label("Close the resource")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.source = None;
                                this.table.update(cx, |table, cx| table.clear_selection(cx));
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("source")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(14.))
                    .pb(px(14.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.))
                    .child(StyledText::new(source.json.clone()).with_highlights(marks)),
            )
    }
}

impl Render for ViewEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = is_narrow(window);
        let text = div()
            .h_flex()
            .items_start()
            .size_full()
            .child(
                div().flex_1().min_w_0().h_full().child(
                    Editor::new(&self.editor)
                        .h_full()
                        .appearance(false)
                        .bordered(false)
                        .readonly(self.origin.fixed())
                        .aria_label("The view's JSON"),
                ),
            )
            // They are marked in the text too.
            .when(
                !self.problems.is_empty() && !(narrow && self.ai_open),
                |this| this.child(self.problem_list(cx)),
            );
        let made = match self.mode {
            Mode::Builder => self.builder.clone().into_any_element(),
            _ => text.into_any_element(),
        };
        let ai = self.ai_open.then(|| {
            div()
                .flex_none()
                .w(ai_panel::WIDTH)
                .h_full()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .child(self.ai.clone())
        });
        let top = div().relative().h_flex().items_start().size_full();
        let top = if narrow && self.mode == Mode::Builder {
            // The builder needs the width, so the panel is over its fields.
            top.child(div().size_full().child(made))
                .children(ai.map(|ai| ai.absolute().top_0().left_0().border_r_1().occlude()))
        } else {
            top.child(div().flex_1().min_w_0().h_full().child(made))
                .children(ai.map(|ai| ai.border_l_1()))
        };
        let page = page().child(self.header(cx));
        let pane = match self.mode {
            Mode::Builder | Mode::Json => None,
            Mode::Sql => Some(self.sql.clone().into_any_element()),
            Mode::Tests => Some(self.tests.clone().into_any_element()),
        };
        if let Some(pane) = pane {
            return page
                .children(self.message.line(cx).map(|line| strip(cx).child(line)))
                .child(div().flex_1().min_h(px(0.)).child(pane));
        }
        // In a small window the view needs its share of the height too.
        let rows = px(330.).min(window.viewport_size().height * 0.35);
        page.child(self.toolbar(cx)).child(
            div().flex_1().min_h(px(0.)).child(
                v_resizable("view-and-rows")
                    .child(resizable_panel().child(top))
                    .child(
                        resizable_panel()
                            .size(rows)
                            .size_range(px(120.)..px(2_000.))
                            .child(self.results(cx)),
                    ),
            ),
        )
    }
}

/// Whether the view and the panel for drafting do not fit side by side.
pub fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < px(1_200.)
}

/// Whichever of the two ends first; the other is dropped.
pub async fn first<T>(a: impl Future<Output = T>, b: impl Future<Output = T>) -> T {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    std::future::poll_fn(|cx| match a.as_mut().poll(cx) {
        std::task::Poll::Pending => b.as_mut().poll(cx),
        ready => ready,
    })
    .await
}

/// The message with the names in it, which are in backticks, in bold.
pub fn named(message: &str) -> StyledText {
    let mut text = String::new();
    let mut names = Vec::new();
    for (i, part) in message.split('`').enumerate() {
        let start = text.len();
        text.push_str(part);
        if i % 2 == 1 {
            names.push((start..text.len(), FontWeight::SEMIBOLD.into()));
        }
    }
    StyledText::new(text).with_highlights(names)
}

/// A bar across the page.
pub fn strip(cx: &App) -> Div {
    div()
        .h_flex()
        .flex_none()
        .gap(px(10.))
        .px(GUTTER)
        .py(px(9.))
        .bg(cx.theme().muted)
        .border_b_1()
        .border_color(cx.theme().border)
}

pub fn counted(n: u64, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", thousands(n))
}

fn positions(span: trial::Span) -> Range<Position> {
    Position::new(span.line, span.column)..Position::new(span.end_line, span.end_column)
}

/// A text field of the view, when the text is JSON.
fn field(text: &str, name: &str) -> Option<String> {
    let view: Value = serde_json::from_str(text).ok()?;
    view[name].as_str().map(str::to_string)
}

/// A path with `~` for the home folder.
pub fn short(path: &Path) -> String {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The folders of the exports that were run and of the saved jobs, newest
/// first, and of the sample data, with a name for each.
pub fn exports(settings: &Path) -> Vec<(String, PathBuf)> {
    let runs = History::read(settings).map(|h| h.runs).unwrap_or_default();
    let jobs = Jobs::read(settings).map(|j| j.jobs).unwrap_or_default();
    let all = runs
        .into_iter()
        .map(|run| (run.name.unwrap_or(run.server), run.out))
        .chain(jobs.into_iter().map(|job| (job.name, job.out)));
    let mut exports: Vec<(String, PathBuf)> = Vec::new();
    for (name, folder) in all {
        if exports.iter().all(|(_, other)| *other != folder) && folder.is_dir() {
            exports.push((format!("{name}, {}", file_name(&folder)), folder));
        }
    }
    if sample::is_there(settings) {
        exports.push((sample::NAME.to_string(), sample::folder(settings)));
    }
    exports
}

/// The export to begin with: the newest that finished and has resources of
/// this type, else one that did not finish, else the newest.
pub fn export_to_try(settings: &Path, resource: Option<&str>) -> Option<PathBuf> {
    let runs = History::read(settings).map(|h| h.runs).unwrap_or_default();
    let finished = |folder: &PathBuf| {
        let last = runs.iter().find(|run| run.out == *folder);
        last.is_none_or(|run| run.outcome == Outcome::Succeeded)
    };
    let has_type =
        |folder: &PathBuf| resource.is_none_or(|r| folder.join(format!("{r}.ndjson")).is_file());
    let folders: Vec<PathBuf> = exports(settings).into_iter().map(|(_, f)| f).collect();
    let rank = |folder: &&PathBuf| (!has_type(folder), !finished(folder));
    // The first of the best, as `min_by_key` gives.
    folders.iter().min_by_key(rank).cloned()
}

/// Where the values of a row are in its resource: the strings and numbers
/// that are one of them, or that end in one as a reference does.
fn marks(json: &str, row: &[String]) -> Vec<Range<usize>> {
    let used = |value: &str| {
        row.iter().any(|cell| {
            !cell.is_empty()
                && (value == cell
                    || value
                        .strip_suffix(cell.as_str())
                        .is_some_and(|rest| rest.ends_with('/')))
        })
    };
    let mut found = Vec::new();
    let mut start = 0;
    // Pretty JSON has one value to a line, after its key when it has one.
    for line in json.split_inclusive('\n') {
        let text = line.trim_end().trim_end_matches(',');
        let indent = text.len() - text.trim_start().len();
        let at = if text[indent..].starts_with('"') {
            text.find("\": ").map_or(indent, |key| key + 3)
        } else {
            indent
        };
        let value = &text[at..];
        let plain = serde_json::from_str::<Value>(value).ok();
        let plain = plain.and_then(|value| match value {
            Value::String(text) => Some(text),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        });
        if plain.is_some_and(|value| used(&value)) {
            found.push(start + at..start + text.len());
        }
        start += line.len();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::Record;
    use crate::tables::Rows;
    use gpui_kit::component::Root;
    use gpui_kit::{TestAppContext, WindowHandle};

    const VIEW: &str = r#"{
  "resourceType": "ViewDefinition",
  "name": "Names",
  "resource": "Patient",
  "select": [{"column": [{"name": "family", "path": "name.familly"}]}]
}
"#;

    fn open(
        settings: &Path,
        origin: Origin,
        cx: &mut TestAppContext,
    ) -> (Entity<ViewEditor>, WindowHandle<Root>) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let v = cx.new(|cx| ViewEditor::new(settings, origin, VIEW.into(), window, cx));
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        (view.unwrap(), window)
    }

    fn update<R>(
        (editor, window): &(Entity<ViewEditor>, WindowHandle<Root>),
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut ViewEditor, &mut Window, &mut Context<ViewEditor>) -> R,
    ) -> R {
        cx.update_window((*window).into(), |_, window, cx| {
            editor.update(cx, |editor, cx| change(editor, window, cx))
        })
        .unwrap()
    }

    fn set_text(
        editor: &mut ViewEditor,
        text: &str,
        window: &mut Window,
        cx: &mut Context<ViewEditor>,
    ) {
        let text = text.to_string();
        editor
            .editor
            .update(cx, |editor, cx| editor.replace_all(text, window, cx));
    }

    #[gpui_kit::test]
    fn a_mistake_is_fixed_and_its_row_shows_where_it_came_from(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let resource = r#"{"resourceType":"Patient","id":"p1","name":[{"family":"Okoro"}]}"#;
        std::fs::write(dir.path().join("Patient.ndjson"), resource).unwrap();
        let sample = Arc::new(Sample::read(dir.path(), "Patient", 5).unwrap());
        let page = open(dir.path(), Origin::New(dir.path().join("Names.json")), cx);
        update(&page, cx, |this, window, cx| {
            let problem = Problem {
                error: true,
                code: Some("FH01".into()),
                message: "unknown FHIR element `familly`".into(),
                span: Some(trial::Span {
                    line: 4,
                    column: 58,
                    end_line: 4,
                    end_column: 65,
                }),
                replacement: Some("family".into()),
                pointer: None,
            };
            let trial = Trial {
                problems: vec![problem],
                made: None,
            };
            this.tried(VIEW.into(), trial, cx);
            this.fix(0, window, cx);
            let fixed = this.text(cx);
            assert_eq!(fixed, VIEW.replace("familly", "family"));

            let made = Made {
                rows: Rows {
                    columns: vec!["family".into()],
                    rows: vec![vec!["Okoro".into()]],
                    more: false,
                },
                sources: vec!["p1".into()],
                sample,
            };
            let trial = Trial {
                problems: Vec::new(),
                made: Some(Ok((made, Duration::from_millis(9)))),
            };
            this.tried(fixed, trial, cx);
            this.show_source(0, cx);
            let source = this.source.as_ref().unwrap();
            assert_eq!(source.title, "Patient/p1");
            assert_eq!(source.marks.len(), 1);
            assert_eq!(&source.json[source.marks[0].clone()], "\"Okoro\"");

            // A run that fails leaves the rows, and says why.
            let trial = Trial {
                problems: Vec::new(),
                made: Some(Err("no".into())),
            };
            this.tried("{}".into(), trial, cx);
            assert!(this.shown.is_some());
            assert_eq!(this.failed.as_deref(), Some("no"));
        });
    }

    #[gpui_kit::test]
    fn a_draft_is_an_edit_and_an_included_view_becomes_a_copy(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), Origin::Included, cx);
        let draft = VIEW.replace("familly", "family");
        update(&page, cx, |this, _, cx| {
            let draft = Drafted(draft.clone());
            this.ai.update(cx, |_, cx| cx.emit(draft));
        });
        cx.run_until_parked();
        update(&page, cx, |this, _, cx| {
            assert_eq!(this.text(cx), draft);
            assert!(matches!(this.origin, Origin::New(_)) && this.changed(cx));
        });
    }

    #[gpui_kit::test]
    fn saving_asks_before_it_replaces_another_programs_change(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Names.json");
        std::fs::write(&file, VIEW).unwrap();
        let read = || std::fs::read_to_string(&file).unwrap();
        let page = open(dir.path(), Origin::File(file.clone()), cx);

        update(&page, cx, |this, window, cx| {
            assert!(!this.changed(cx));
            set_text(this, "{\"mine\": 1}", window, cx);
            assert!(this.changed(cx));
            this.save(|_, _, _| {}, window, cx);
            assert!(!this.changed(cx));
        });
        assert_eq!(read(), "{\"mine\": 1}");
        assert!(!cx.has_pending_prompt());

        for (answer, on_disk, here) in [
            ("Cancel", "{\"theirs\": 1}", "{\"mine\": 2}"),
            ("Replace it", "{\"mine\": 2}", "{\"mine\": 2}"),
            (
                "Use the file's version",
                "{\"theirs\": 1}",
                "{\"theirs\": 1}",
            ),
        ] {
            std::fs::write(&file, "{\"theirs\": 1}").unwrap();
            update(&page, cx, |this, window, cx| {
                set_text(this, "{\"mine\": 2}", window, cx);
                this.save(|_, _, _| {}, window, cx);
            });
            assert!(cx.has_pending_prompt());
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            assert_eq!(read(), on_disk, "{answer}");
            update(&page, cx, |this, _, cx| assert_eq!(this.text(cx), here));
        }
    }

    #[gpui_kit::test]
    fn saving_also_saves_the_test_that_is_being_written(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Names.json");
        let page = open(dir.path(), Origin::New(file.clone()), cx);
        let save = |cx: &mut TestAppContext| {
            update(&page, cx, |this, window, cx| {
                this.save(|_, _, _| {}, window, cx)
            })
        };
        update(&page, cx, |this, window, cx| {
            let patient = serde_json::json!({"resourceType": "Patient", "id": "p1"});
            this.tests
                .update(cx, |tests, cx| tests.keep(&patient, window, cx));
        });
        save(cx);
        assert!(file.exists());
        update(&page, cx, |this, window, cx| {
            assert!(this.message.problem().contains("The test is not"));
            assert!(this.mode == Mode::Tests && this.changed(cx));
            this.tests
                .update(cx, |tests, cx| tests.fill("No name", "[]", window, cx));
        });
        save(cx);
        update(&page, cx, |this, _, cx| {
            assert!(!this.changed(cx));
            assert_eq!(this.tests.read(cx).counts(), (1, 0));
        });
        let tests = std::fs::read_to_string(dir.path().join("tests/Names.json")).unwrap();
        assert!(tests.contains("No name"));
    }

    #[gpui_kit::test]
    fn leaving_keeps_edits_unless_they_are_given_up(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), Origin::Included, cx);
        let left = std::rc::Rc::new(std::cell::Cell::new(0));
        let leave = |cx: &mut TestAppContext| {
            let left = left.clone();
            update(&page, cx, |this, window, cx| {
                this.leave(move |_, _, _| left.set(left.get() + 1), window, cx)
            });
        };
        leave(cx);
        assert_eq!(left.get(), 1);

        update(&page, cx, |this, _, cx| this.edit_copy(cx));
        leave(cx);
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(left.get(), 1);
        leave(cx);
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(left.get(), 2);
        let copy = own_folder(dir.path()).join("Names.json");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), VIEW);
    }

    #[test]
    fn references_and_numbers_are_marked_and_keys_are_not() {
        let json = "{\n  \"p1\": \"x\",\n  \"ref\": \"Patient/p1\",\n  \"n\": 98.5,\n  \"list\": [\n    \"p1\"\n  ]\n}";
        let row = ["p1".to_string(), "98.5".to_string(), String::new()];
        let marked: Vec<&str> = marks(json, &row).into_iter().map(|r| &json[r]).collect();
        assert_eq!(marked, ["\"Patient/p1\"", "98.5", "\"p1\""]);
    }

    #[test]
    fn an_export_that_finished_and_has_the_type_is_tried_first() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path();
        assert_eq!(export_to_try(settings, None), None);
        // Oldest first.
        let runs = [
            ("old", "Patient", Outcome::Succeeded),
            ("good", "Encounter", Outcome::Succeeded),
            ("failed", "Observation", Outcome::Failed("HTTP 500".into())),
        ];
        let mut history = History::read(settings).unwrap();
        for (name, resource, outcome) in runs {
            let out = settings.join(name);
            std::fs::create_dir(&out).unwrap();
            std::fs::write(out.join(format!("{resource}.ndjson")), "").unwrap();
            history
                .add(Record {
                    job: None,
                    name: None,
                    server: "Clinic".into(),
                    types: vec![resource.into()],
                    filter: String::new(),
                    out,
                    started: jiff::Timestamp::now(),
                    seconds: 1,
                    outcome,
                    counts: Default::default(),
                })
                .unwrap();
        }
        let tried = |resource| {
            let folder = export_to_try(settings, resource).unwrap();
            file_name(&folder)
        };
        assert_eq!(tried(None), "good");
        assert_eq!(tried(Some("Patient")), "old");
        assert_eq!(tried(Some("Observation")), "failed");
        assert_eq!(tried(Some("Procedure")), "good");
    }
}
