// ABOUTME: The page of one conversion: its files, the text of one, and what checking or testing them found.
// ABOUTME: Checks and tests read the text as it is on the page, saved or not. conversions.rs runs them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{
    Editor, EditorState, Input, InputEvent, InputState, Position, RopeExt as _, TabSize,
};
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Div, Entity, EventEmitter, PromptLevel, SharedString, Stateful, Task,
    TestSupportExt as _, Window, div, px,
};

use crate::conversions::{self, Ask, Found, Problem, Which};
use crate::jobs::{counted, precise_duration};
use crate::process;
use crate::ui::{
    GUTTER, Message, Tone, back, badge, first, header_marked, muted, named, output_lines, page,
    section, short, strip, tick,
};

/// The person wants to go back to the list.
pub struct Close;

/// A file that was opened.
struct Open {
    /// Its text in the file.
    saved: String,
    editor: Entity<EditorState>,
}

struct Running {
    what: &'static str,
    since: Instant,
    /// Dropping it stops the command.
    _task: Task<()>,
}

pub struct ConversionEditor {
    settings: PathBuf,
    which: Which,
    files: Vec<String>,
    /// The file that is shown.
    file: Option<String>,
    open: HashMap<String, Open>,
    running: Option<Running>,
    /// What was asked last, and what it found.
    found: Option<(Ask, Found)>,
    /// The name of the copy that is going to be made.
    naming: Option<Entity<InputState>>,
    pub message: Message,
}

impl EventEmitter<Close> for ConversionEditor {}

/// The part of the list of files that a path is in.
fn group(path: &str) -> &'static str {
    match path.split_once('/') {
        Some(("maps", file)) if file.starts_with("StructureDefinition-") => "Record types",
        Some(("maps", file)) if file.ends_with(".json") && !file.contains("StructureMap") => {
            "Code tables"
        }
        Some(("maps", _)) => "Maps",
        Some(("models", _)) => "Record types",
        Some(("views", _)) => "Views",
        Some(("libraries", _)) => "Queries",
        Some(("tests", _)) => "Tests",
        _ => "Settings",
    }
}

const GROUPS: [&str; 7] = [
    "Settings",
    "Maps",
    "Code tables",
    "Record types",
    "Views",
    "Queries",
    "Tests",
];

/// What the list calls a file, under the title of its group.
fn label(path: &str) -> &str {
    let file = path.split_once('/').map_or(path, |(_, file)| file);
    ["StructureDefinition-", "StructureMap-", "ConceptMap-"]
        .iter()
        .find_map(|start| file.strip_prefix(start))
        .unwrap_or(file)
}

fn language(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("json" | "ndjson") => "json",
        Some("sql") => "sql",
        Some("toml") => "toml",
        // Its comments, texts and constants are like those of a map.
        Some("map") => "javascript",
        _ => "text",
    }
}

impl ConversionEditor {
    pub fn new(settings: &Path, which: Which, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = ConversionEditor {
            settings: settings.to_path_buf(),
            which,
            files: Vec::new(),
            file: None,
            open: HashMap::new(),
            running: None,
            found: None,
            naming: None,
            message: Message::None,
        };
        this.list();
        // The first map says the most about what is converted to what.
        let map = this.files.iter().find(|path| group(path) == "Maps");
        if let Some(path) = map.or(this.files.first()).cloned() {
            this.open(&path, window, cx);
        }
        this
    }

    fn list(&mut self) {
        match self.which.files() {
            Ok(files) => self.files = files,
            Err(why) => self.message = Message::Problem(why.into()),
        }
    }

    /// The page was opened: files may have been added or changed since. One
    /// with edits keeps them.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list();
        for (path, open) in &mut self.open {
            let Ok(text) = self.which.read(path) else {
                continue;
            };
            if text != open.saved && open.editor.read(cx).value() == open.saved.as_str() {
                open.saved = text.clone();
                open.editor
                    .update(cx, |editor, cx| editor.set_value(text, window, cx));
            }
        }
        cx.notify();
    }

    pub fn open(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open.contains_key(path) {
            let text = match self.which.read(path) {
                Ok(text) => text,
                Err(why) => {
                    self.message = Message::Problem(why.into());
                    return cx.notify();
                }
            };
            let editor = cx.new(|cx| {
                EditorState::new(window, cx)
                    .language(language(path))
                    .tab_size(TabSize {
                        tab_size: 2,
                        hard_tabs: false,
                    })
                    .default_value(text.clone())
            });
            cx.subscribe(&editor, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.message = Message::None;
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.run(Ask::Check, cx),
                _ => {}
            })
            .detach();
            let open = Open {
                saved: text,
                editor,
            };
            self.open.insert(path.to_string(), open);
        }
        self.file = Some(path.to_string());
        self.message = Message::None;
        self.mark(cx);
        cx.notify();
    }

    /// The files whose text is not saved, with it.
    fn edits(&self, cx: &gpui_kit::App) -> BTreeMap<String, String> {
        let open = self.open.iter();
        open.filter_map(|(path, open)| {
            let text = open.editor.read(cx).value();
            (text != open.saved.as_str()).then(|| (path.clone(), text.to_string()))
        })
        .collect()
    }

    pub fn changed(&self, cx: &gpui_kit::App) -> bool {
        !self.edits(cx).is_empty()
    }

    /// Checks or tests it with the edits.
    fn run(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let (which, edits) = (self.which.clone(), self.edits(cx));
        self.message = Message::None;
        let what = match ask {
            Ask::Check => "Checking",
            Ask::Test => "Testing",
        };
        self.start(what, cx, async move |this, cx| {
            let program = process::program();
            let found = conversions::run(&program, &which, &edits, ask).await;
            let _ = this.update(cx, |this, cx| this.ended(ask, found, cx));
        });
    }

    fn ended(&mut self, ask: Ask, found: Result<Found, String>, cx: &mut Context<Self>) {
        match found {
            Ok(found) => self.found = Some((ask, found)),
            Err(why) => {
                self.found = None;
                self.message = Message::Problem(why.into());
            }
        }
        self.mark(cx);
    }

    fn start(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        work: impl AsyncFnOnce(gpui_kit::WeakEntity<Self>, &mut gpui_kit::AsyncApp) + 'static,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let ticking = tick(this.clone(), cx.clone());
            first(work(this.clone(), cx), ticking).await;
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                cx.notify();
            });
        });
        self.running = Some(Running {
            what,
            since: Instant::now(),
            _task: task,
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.running = None;
        self.message = Message::Stopped("Stopped".into());
        cx.notify();
    }

    /// Marks in the text that is shown what the last run found in it.
    fn mark(&mut self, cx: &mut Context<Self>) {
        let Some((path, open)) = self
            .file
            .as_ref()
            .and_then(|path| Some((path, self.open.get(path)?)))
        else {
            return;
        };
        let problems: Vec<Problem> = self
            .found
            .iter()
            .flat_map(|(_, found)| &found.problems)
            .filter(|problem| problem.file.as_ref() == Some(path))
            .cloned()
            .collect();
        open.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            // The box of one that the pointer is on would stay without it.
            editor.clear_diagnostic_popover(cx);
            if let Some(diagnostics) = editor.diagnostics_mut() {
                diagnostics.reset(&text);
                for problem in problems {
                    let Some((line, column)) = problem.at else {
                        continue;
                    };
                    let severity = match problem.error {
                        true => DiagnosticSeverity::Error,
                        false => DiagnosticSeverity::Warning,
                    };
                    let start = text.position_to_offset(&Position::new(line, column));
                    let end = word_end(&text.to_string(), start);
                    let place = text.offset_to_position(start)..text.offset_to_position(end);
                    diagnostics
                        .push(Diagnostic::new(place, problem.message).with_severity(severity));
                }
            }
            cx.notify();
        });
    }

    /// Opens the file that a problem is in, at its place.
    fn go_to(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let problem = self.found.as_ref().and_then(|(_, f)| f.problems.get(i));
        let Some(Problem {
            file: Some(file),
            at,
            ..
        }) = problem.cloned()
        else {
            return;
        };
        self.open(&file, window, cx);
        if let Some(open) = self.open.get(&file) {
            open.editor.update(cx, |editor, cx| {
                if let Some((line, column)) = at {
                    editor.set_cursor_position(Position::new(line, column), window, cx);
                }
                editor.focus(window, cx);
            });
        }
    }

    /// Writes every file with edits, then does `then`. It asks first when
    /// another program changed one of them.
    pub fn save(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edits = self.edits(cx);
        let changed = edits.keys().find(|path| {
            match self.which.read(path) {
                Ok(text) => text != self.open[*path].saved,
                // It is there, and is not the text that was opened.
                Err(_) => self.which.has(path),
            }
        });
        let Some(changed) = changed else {
            if self.write(edits, cx) {
                then(self, window, cx);
            }
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("{changed} was changed by another program"),
            Some("Saving replaces what is in the file now."),
            &["Replace it", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(0) = answer.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.write(edits, cx) {
                        then(this, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn write(&mut self, edits: BTreeMap<String, String>, cx: &mut Context<Self>) -> bool {
        cx.notify();
        for (path, text) in edits {
            if let Err(why) = self.which.write(&path, &text) {
                self.message = Message::Problem(why.into());
                return false;
            }
            if let Some(open) = self.open.get_mut(&path) {
                open.saved = text;
            }
        }
        if !self.which.is_fixed() {
            self.message = Message::Good("Saved".into());
        }
        true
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
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save the changes to {}?", self.which.name()),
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

    /// Asks for the name of the copy.
    fn name_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = conversions::copy_name(&self.settings, &self.which);
        let naming = cx.new(|cx| InputState::new(window, cx).default_value(name));
        naming.update(cx, |naming, cx| naming.focus(window, cx));
        cx.subscribe_in(&naming, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.copy(window, cx);
            }
        })
        .detach();
        self.naming = Some(naming);
        cx.notify();
    }

    /// Goes on with a copy of it in the person's own folder.
    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = &self.naming else {
            return;
        };
        let name = naming.read(cx).value().trim().to_string();
        match conversions::copy(&self.settings, &self.which, &name) {
            Ok(own) => {
                let file = self.file.take();
                self.which = own;
                self.naming = None;
                self.open.clear();
                self.list();
                if let Some(file) = file {
                    self.open(&file, window, cx);
                }
                self.message = Message::Info(
                    "This is your copy. To use it, choose it on the external source's page.".into(),
                );
            }
            Err(why) => self.message = Message::Problem(why.into()),
        }
        cx.notify();
    }

    /// Writes what the tests give now as what they should give, once the
    /// person agrees.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Which::Folder(folder) = self.which.clone() else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "Expect these results from now on?",
            Some("The files in each test's expected folder are replaced with what the conversion makes now."),
            &["Replace them", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(0) = answer.await {
                let _ = this.update(cx, |this, cx| {
                    this.start("Updating the tests", cx, async move |this, cx| {
                        let program = process::program();
                        let which = Which::Folder(folder.clone());
                        let now = match conversions::accept(&program, &folder).await {
                            Ok(()) => {
                                conversions::run(&program, &which, &BTreeMap::new(), Ask::Test)
                                    .await
                            }
                            Err(why) => Err(why),
                        };
                        let _ = this.update(cx, |this, cx| this.ended(Ask::Test, now, cx));
                    })
                });
            }
        })
        .detach();
    }

    fn forget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(
            |this, _, cx| match conversions::forget(&this.settings, &this.which) {
                Ok(()) => cx.emit(Close),
                Err(why) => {
                    this.message = Message::Problem(why.into());
                    cx.notify();
                }
            },
            window,
            cx,
        );
    }

    /// Returns to the list, once no edit would be lost by it.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(|_, _, cx| cx.emit(Close), window, cx);
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let fixed = self.which.is_fixed();
        let mut badges = Vec::new();
        if let Some(from) = self.which.from() {
            badges.push(badge(from, Tone::Plain, cx));
        }
        if self.changed(cx) {
            badges.push(badge("Not saved", Tone::Warning, cx));
        }
        let back = back("close-conversion", "Conversions")
            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)));
        let folder = match &self.which {
            Which::Included(_) | Which::Guide(_) => None,
            Which::Folder(folder) => Some(folder.clone()),
        };
        let note = folder.as_deref().map(short).unwrap_or_default();
        header_marked(back, self.which.name(), badges, note, cx)
            .when(conversions::is_added(&self.settings, &self.which), |this| {
                this.child(
                    Button::new("forget-conversion")
                        .label("Remove from list")
                        .tooltip("The folder stays where it is")
                        .on_click(cx.listener(|this, _, window, cx| this.forget(window, cx))),
                )
            })
            .children(folder.map(|folder| {
                Button::new("show-conversion")
                    .label("Show in Finder")
                    .on_click(cx.listener(move |_, _, _, cx| cx.open_with_system(&folder)))
            }))
            .child(match fixed {
                true => Button::new("copy-conversion")
                    .label("Edit a copy")
                    .on_click(cx.listener(|this, _, window, cx| this.name_copy(window, cx))),
                false => Button::new("save-conversion").label("Save").on_click(
                    cx.listener(|this, _, window, cx| this.save(|_, _, _| {}, window, cx)),
                ),
            })
            .map(|this| match self.running {
                Some(_) => this.child(
                    Button::new("stop-conversion")
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                ),
                None => this
                    .child(
                        Button::new("test-conversion")
                            .label("Run tests")
                            .disabled(!self.files.iter().any(|path| group(path) == "Tests"))
                            .on_click(cx.listener(|this, _, _, cx| this.run(Ask::Test, cx))),
                    )
                    .child(
                        Button::new("check-conversion")
                            .primary()
                            .label("Check")
                            .tooltip("⌘↩")
                            .on_click(cx.listener(|this, _, _, cx| this.run(Ask::Check, cx))),
                    ),
            })
    }

    fn name_strip(&self, naming: &Entity<InputState>, cx: &Context<Self>) -> Div {
        strip(cx)
            .child(muted("Name of the copy", cx))
            .child(div().w(px(260.)).child(Input::new(naming).small()))
            .child(
                Button::new("make-copy")
                    .primary()
                    .small()
                    .label("Make the copy")
                    .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
            )
            .child(
                Button::new("cancel-copy")
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.naming = None;
                        this.message = Message::None;
                        cx.notify();
                    })),
            )
    }

    fn file_list(&self, cx: &Context<Self>) -> Stateful<Div> {
        let edits = self.edits(cx);
        let theme = cx.theme();
        let row = |(i, path): (usize, &String)| {
            let shown = self.file.as_ref() == Some(path);
            let opened = path.clone();
            div()
                .id(("file", i))
                .role(gpui_kit::Role::Tab)
                .aria_label(path.clone())
                .aria_selected(shown)
                .h_flex()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .rounded(theme.radius)
                .tab_index(0)
                .cursor_pointer()
                .hover(|this| this.bg(theme.list_hover))
                .focus_visible(|this| this.bg(theme.list_hover))
                .when(shown, |this| this.bg(theme.accent).font_medium())
                .child(div().min_w_0().truncate().child(label(path).to_string()))
                .children(
                    edits
                        .contains_key(path)
                        .then(|| badge("Edited", Tone::Warning, cx)),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.open(&opened, window, cx)))
                .test_support()
        };
        let groups = GROUPS.iter().filter_map(|title| {
            let files: Vec<_> = self
                .files
                .iter()
                .enumerate()
                .filter(|(_, path)| group(path) == *title)
                .map(row)
                .collect();
            (!files.is_empty()).then(|| {
                div()
                    .v_flex()
                    .gap(px(1.))
                    .child(muted(*title, cx).px(px(8.)).pb(px(2.)).font_medium())
                    .children(files)
            })
        });
        div()
            .id("files")
            .v_flex()
            .flex_none()
            .w(px(262.))
            .h_full()
            .overflow_y_scroll()
            .gap(px(12.))
            .p(px(10.))
            .border_r_1()
            .border_color(theme.border)
            .children(groups)
    }

    /// Says how the last run ended, or how the one that is going on is.
    fn status(&self, cx: &Context<Self>) -> Option<Div> {
        if let Some(running) = &self.running {
            let time = precise_duration(running.since.elapsed());
            return Some(muted(format!("{}… {time}", running.what), cx));
        }
        let (ask, found) = self.found.as_ref()?;
        let errors = found.problems.iter().filter(|p| p.error).count();
        let warnings = found.problems.len() - errors;
        let count = |n: usize, what| counted(n as u64, what);
        let (text, tone) = match (ask, found.good) {
            (Ask::Check, true) if warnings == 0 => ("No mistakes found".into(), Tone::Good),
            (Ask::Check, true) => (count(warnings, "warning"), Tone::Warning),
            (Ask::Test, true) => ("Every test passed".into(), Tone::Good),
            (_, false) if errors > 0 => (count(errors, "error"), Tone::Problem),
            (Ask::Check, false) => ("The check failed".into(), Tone::Problem),
            (Ask::Test, false) => ("A test failed".into(), Tone::Problem),
        };
        Some(badge(text, tone, cx))
    }

    fn results(&self, cx: &Context<Self>) -> Div {
        let found = self.found.as_ref();
        let can_accept = matches!(found, Some((Ask::Test, f)) if !f.good && f.problems.is_empty())
            && self.running.is_none()
            && !self.which.is_fixed();
        let bar = strip(cx)
            .bg(cx.theme().background)
            .h(px(42.))
            .child(section("Results").flex_none())
            .child(div().flex_1())
            .when(can_accept, |this| {
                this.child(
                    Button::new("accept")
                        .small()
                        .label("Expect these results…")
                        .disabled(self.changed(cx))
                        .tooltip("Save first. The tests then expect what the conversion makes now.")
                        .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                )
            })
            .children(self.status(cx));
        let problems = found.iter().flat_map(|(_, found)| &found.problems);
        let problems = problems.enumerate().map(|(i, problem)| {
            let (word, tone) = match problem.error {
                true => ("Error", Tone::Problem),
                false => ("Warning", Tone::Warning),
            };
            let place = problem.file.as_ref().map(|file| {
                let line = problem.at.map(|(line, _)| format!(", line {}", line + 1));
                format!("{}{}", label(file), line.unwrap_or_default())
            });
            div()
                .h_flex()
                .items_start()
                .gap(px(10.))
                .child(badge(word, tone, cx))
                .children(place.map(|place| {
                    Button::new(("go-to", i))
                        .link()
                        .small()
                        .label(place)
                        .on_click(cx.listener(move |this, _, window, cx| this.go_to(i, window, cx)))
                }))
                .child(div().flex_1().min_w_0().child(named(&problem.message)))
        });
        // What a check says of its own is only what was read.
        let lines: Vec<SharedString> = match found {
            Some((ask, found))
                if *ask == Ask::Test || (!found.good && found.problems.is_empty()) =>
            {
                found.lines.iter().map(|line| line.clone().into()).collect()
            }
            _ => Vec::new(),
        };
        div().v_flex().size_full().child(bar).child(
            div()
                .id("found")
                .v_flex()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap(px(8.))
                .px(GUTTER)
                .py(px(12.))
                .when(found.is_none(), |this| {
                    this.child(muted(
                        "Check finds mistakes in the files. Run tests converts the package's own \
                         example records and compares the result with what is expected.",
                        cx,
                    ))
                })
                .children(problems)
                .when(!lines.is_empty(), |this| {
                    this.child(output_lines("found-line", &lines, cx).flex_none())
                }),
        )
    }
}

/// Where the word at `start` ends, or the character when it is no word.
fn word_end(text: &str, start: usize) -> usize {
    let rest = text.get(start..).unwrap_or_default();
    let word = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
    match word.unwrap_or(rest.len()) {
        0 => start + rest.chars().next().map_or(0, char::len_utf8),
        length => start + length,
    }
}

impl Render for ConversionEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let results = px(260.).min(window.viewport_size().height * 0.4);
        let message = self.message.line(cx).map(|line| strip(cx).child(line));
        let naming = self.naming.as_ref().map(|n| self.name_strip(n, cx));
        let open = self.file.as_ref().and_then(|path| self.open.get(path));
        let editor = open.map(|open| {
            Editor::new(&open.editor)
                .h_full()
                .appearance(false)
                .bordered(false)
                .readonly(self.which.is_fixed())
                .aria_label("The text of the file")
        });
        page()
            .child(self.header(cx))
            .children(naming)
            .children(message)
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.file_list(cx))
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            v_resizable("file-and-results")
                                .child(resizable_panel().children(editor))
                                .child(
                                    resizable_panel()
                                        .size(results)
                                        .size_range(px(100.)..px(2_000.))
                                        .child(self.results(cx)),
                                ),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
impl ConversionEditor {
    pub fn copy_as(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name_copy(window, cx);
        let naming = self.naming.clone().unwrap();
        naming.update(cx, |naming, cx| {
            naming.set_value(name.to_string(), window, cx)
        });
        self.copy(window, cx);
    }

    pub fn text(&self, cx: &gpui_kit::App) -> String {
        let open = &self.open[self.file.as_ref().unwrap()];
        open.editor.read(cx).value().to_string()
    }

    pub fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.open[self.file.as_ref().unwrap()].editor.clone();
        editor.update(cx, |editor, cx| editor.insert(text.to_string(), window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_grouped_by_what_they_are() {
        for (path, title, name) in [
            ("import.toml", "Settings", "import.toml"),
            ("maps/A.map", "Maps", "A.map"),
            ("maps/StructureMap-A.json", "Maps", "A.json"),
            ("maps/ConceptMap-a.json", "Code tables", "a.json"),
            (
                "models/StructureDefinition-T.json",
                "Record types",
                "T.json",
            ),
            ("tests/one/in/T.ndjson", "Tests", "one/in/T.ndjson"),
        ] {
            assert_eq!((group(path), label(path)), (title, name));
        }
    }

    #[test]
    fn a_mistake_is_marked_to_the_end_of_its_word() {
        assert_eq!(word_end("src.nme as n", 4), 7);
        assert_eq!(word_end("a (", 2), 3);
        assert_eq!(word_end("a", 1), 1);
    }
}
