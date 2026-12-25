// ABOUTME: The page that converts an export to OMOP tables, and shows their rows and the codes with no concept.
// ABOUTME: omop.rs does the converting, with fhir-pipes and duckdb.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, Entity, SharedString, Subscription, Window, div, px};

use crate::files_form::{self, FilesForm};
use crate::jobs::{precise_duration, thousands};
use crate::omop::{Conversion, Folders, Summary, Work, find_duckdb};
use crate::process::{self, Call, Event, Outcome, Run};
use crate::progress::Progress;
use crate::tables::Rows;
use crate::ui::{
    Col, Message, body, card, choose_path, follow, header, labelled, list_head, list_row, muted,
    output_lines, page, section,
};
use crate::vocabulary;
use crate::vocabulary_page::{self, VocabularyPage, about, athena_link};

/// How long a step has to end by itself after Stop.
const STOP_AT_ONCE: Duration = Duration::from_millis(300);

const DUCKDB: &str = "https://duckdb.org/install";

const TABLE_COLS: [Col; 2] = [Col::new("Table", 0.7), Col::number("Rows", 0.3)];
const UNMAPPED_COLS: [Col; 5] = [
    Col::new("Code", 0.16),
    Col::new("Name", 0.32),
    Col::new("Code system", 0.26),
    Col::new("Resource", 0.16),
    Col::number("Rows", 0.1),
];
const LEFT_OUT_COLS: [Col; 3] = [
    Col::new("Resource", 0.3),
    Col::new("Reason", 0.5),
    Col::number("Resources", 0.2),
];

/// The commands of a conversion, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Build,
    Convert,
    Report,
}

struct Running {
    stage: Stage,
    run: Run,
    work: Work,
    duckdb: PathBuf,
    stopping: bool,
}

pub struct OmopPage {
    settings: PathBuf,
    input: Entity<InputState>,
    vocabulary: Entity<VocabularyPage>,
    /// Shown in place of the page while the vocabulary is looked at.
    vocabulary_open: bool,
    /// A vocabulary's folder that is read where it is, from before the app
    /// loaded them.
    vocabulary_folder: String,
    code_maps: Entity<InputState>,
    out: Entity<InputState>,
    /// The output folder that follows from the input folder. Another one was
    /// typed or chosen.
    default_out: String,
    running: Option<Running>,
    started: Instant,
    progress: Progress,
    lines: Vec<SharedString>,
    message: Message,
    /// How the last conversion went.
    summary: Option<Summary>,
    /// There was no duckdb when one was needed.
    no_duckdb: bool,
    /// Shown in place of the page while files are opened.
    files: Option<Entity<FilesForm>>,
    _input_changed: Subscription,
}

impl OmopPage {
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let folders = Folders::read(settings);
        let vocabulary =
            cx.new(|cx| VocabularyPage::new(settings, &folders.vocabulary, window, cx));
        cx.observe(&vocabulary, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&vocabulary, Self::vocabulary_asks).detach();
        let mut field = |placeholder: &'static str, value: String| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let input = field("Folder of an export", String::new());
        OmopPage {
            settings: settings.to_path_buf(),
            vocabulary,
            vocabulary_open: false,
            vocabulary_folder: folders.vocabulary,
            code_maps: field("None", folders.code_maps),
            out: field("Folder for the OMOP tables", String::new()),
            _input_changed: cx.observe_in(&input, window, |this, _, window, cx| {
                this.follow_input(window, cx)
            }),
            input,
            default_out: String::new(),
            running: None,
            started: Instant::now(),
            progress: Progress::default(),
            lines: Vec::new(),
            message: Message::None,
            summary: None,
            no_duckdb: false,
            files: None,
        }
    }

    /// The page is shown.
    pub fn shown(&self, cx: &mut Context<Self>) {
        self.vocabulary.update(cx, |page, cx| page.look(cx));
    }

    /// Returns from the vocabulary, or from opening files.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if let Some(files) = &self.files {
            files.update(cx, |files, cx| files.leave(cx));
        }
        self.vocabulary_open = false;
        cx.notify();
    }

    /// Whether a conversion is running or a vocabulary is loading.
    pub fn busy(&self, cx: &App) -> bool {
        self.running.is_some() || self.vocabulary.read(cx).loading().is_some()
    }

    fn vocabulary_asks(
        &mut self,
        vocabulary: Entity<VocabularyPage>,
        ask: &vocabulary_page::Ask,
        cx: &mut Context<Self>,
    ) {
        let converting = self.running.is_some();
        vocabulary.update(cx, |page, cx| match ask {
            vocabulary_page::Ask::Back => {}
            _ if converting => {
                page.refuse("A conversion is reading it. Wait until that has ended.", cx)
            }
            vocabulary_page::Ask::Load => page.load(cx),
            vocabulary_page::Ask::Remove => page.remove(cx),
        });
        if matches!(ask, vocabulary_page::Ask::Back) {
            self.vocabulary_open = false;
        }
        cx.notify();
    }

    /// Converts the export in `dir` next, unless a conversion is running.
    pub fn use_export(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let dir = dir.display().to_string();
        self.input
            .update(cx, |input, cx| input.set_value(dir, window, cx));
        self.follow_input(window, cx);
        self.summary = None;
        self.lines.clear();
        self.message = Message::None;
        cx.notify();
    }

    fn follow_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx).value().trim().to_string();
        let out = if input.is_empty() {
            String::new()
        } else {
            Path::new(&input).join("omop").display().to_string()
        };
        if out == self.default_out {
            return;
        }
        if self.out.read(cx).value().trim() == self.default_out {
            self.out
                .update(cx, |field, cx| field.set_value(out.clone(), window, cx));
        }
        self.default_out = out;
    }

    fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| FilesForm::new("OMOP", "Use these files", window, cx));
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

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        self.lines.clear();
        self.summary = None;
        self.progress = Progress::default();
        self.started = Instant::now();
        self.no_duckdb = false;
        self.message = match self.prepare(cx) {
            Ok((work, duckdb)) => {
                self.run(Stage::Build, work, duckdb, cx);
                return cx.notify();
            }
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn prepare(&mut self, cx: &mut Context<Self>) -> Result<(Work, PathBuf), String> {
        if self.vocabulary.read(cx).loading().is_some() {
            return Err("The vocabulary is still being loaded.".into());
        }
        // Locked first, so that what is read now is still there later.
        let lock = vocabulary::read_lock(&self.settings);
        self.vocabulary.update(cx, |page, cx| page.look(cx));
        let typed = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let vocabulary = self.vocabulary.read(cx);
        let lock = match vocabulary.loaded() {
            Some(_) => Some(lock?),
            None => None,
        };
        if vocabulary.loaded().is_some() {
            self.vocabulary_folder.clear();
        }
        let folders = Folders {
            vocabulary: self.vocabulary_folder.clone(),
            code_maps: typed(&self.code_maps),
        };
        let mut read = folders.clone();
        if vocabulary.loaded().is_some() {
            read.vocabulary = vocabulary::folder(&self.settings).display().to_string();
        }
        let conversion = Conversion::from_fields(&typed(&self.input), &read, &typed(&self.out))?;
        let Some(duckdb) = find_duckdb() else {
            self.no_duckdb = true;
            return Err("The conversion needs the duckdb program, which is not installed.".into());
        };
        folders.write(&self.settings)?;
        let work = Work::new(&conversion, &duckdb)
            .map_err(|e| format!("Could not prepare the conversion: {e}"))?;
        Ok((work.holding(lock), duckdb))
    }

    /// Starts one of the commands; `on_event` starts the next.
    fn run(&mut self, stage: Stage, work: Work, duckdb: PathBuf, cx: &mut Context<Self>) {
        let fhir_pipes = process::program();
        let (program, call): (&Path, Call) = match stage {
            Stage::Build => (&fhir_pipes, work.build()),
            Stage::Convert => (&fhir_pipes, work.convert()),
            Stage::Report => (&duckdb, work.report()),
        };
        self.message = match call.start(program) {
            Ok((run, events)) => {
                self.running = Some(Running {
                    stage,
                    run,
                    work,
                    duckdb,
                    stopping: false,
                });
                follow(events, cx, |this, event, cx| this.on_event(event, cx));
                Message::Info("Converting…".into())
            }
            Err(e) => Message::Problem(format!("Could not run {}: {e}", program.display()).into()),
        };
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let outcome = match event {
            Event::Err(line) if self.progress.take(&line) => return,
            Event::Out(line) | Event::Err(line) => return self.lines.push(line.into()),
            Event::Ended(outcome) => outcome,
        };
        let Some(Running {
            stage,
            work,
            duckdb,
            stopping,
            ..
        }) = self.running.take()
        else {
            return;
        };
        let took = precise_duration(self.started.elapsed());
        // A step can end well just as it is stopped; the next one must not run.
        let outcome = match (outcome, stage) {
            (Outcome::Succeeded, Stage::Build | Stage::Convert) if stopping => Outcome::Stopped,
            (outcome, _) => outcome,
        };
        self.message = match (outcome, stage) {
            (Outcome::Succeeded, Stage::Build) => {
                // It lists the files it wrote, which are not the person's.
                self.lines.clear();
                return self.run(Stage::Convert, work, duckdb, cx);
            }
            (Outcome::Succeeded, Stage::Convert) => {
                return self.run(Stage::Report, work, duckdb, cx);
            }
            (Outcome::Succeeded, Stage::Report) => match work.finish() {
                Ok(summary) => {
                    let with = summary.vocabulary.clone();
                    self.summary = Some(summary);
                    Message::Good(format!("Converted in {took}, with vocabulary {with}").into())
                }
                Err(why) => Message::Problem(why.into()),
            },
            (Outcome::Stopped, _) => {
                Message::Stopped(format!("Stopped after {took}; no table was changed").into())
            }
            (Outcome::Failed(why), _) => {
                let why = work.last_error().unwrap_or(why);
                Message::Problem(format!("Failed after {took}: {why}").into())
            }
        };
    }

    /// Everything a step writes is in a temporary folder until the last one
    /// has ended, so fhir-pipes need not finish the file it is writing: the
    /// second signal makes it, and the duckdb it runs, exit at once.
    fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(running) = &mut self.running else {
            return;
        };
        running.stopping = true;
        running.run.stop();
        self.progress.stop();
        self.message = Message::Info("Stopping…".into());
        let soon = cx.background_executor().timer(STOP_AT_ONCE);
        cx.spawn(async move |this, cx| {
            soon.await;
            let _ = this.update(cx, |this, _| {
                if let Some(running) = this.running.as_ref().filter(|r| r.stopping) {
                    running.run.stop();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// A folder's field, with a button that chooses it.
    fn folder(&self, id: &'static str, field: &Entity<InputState>, cx: &Context<Self>) -> Div {
        let busy = self.running.is_some();
        let chosen = field.clone();
        div()
            .h_flex()
            .gap_2()
            .child(Input::new(field).disabled(busy))
            .child(Button::new(id).label("Choose…").disabled(busy).on_click(
                cx.listener(move |_, _, window, cx| choose_path(&chosen, true, window, cx)),
            ))
    }

    /// Which vocabulary is used, and a button to its page.
    fn vocabulary_line(&self, cx: &Context<Self>) -> Div {
        let vocabulary = self.vocabulary.read(cx);
        let loaded = vocabulary.loaded();
        let (text, button) = match (vocabulary.loading(), loaded) {
            (Some(share), _) => (format!("Loading… {:.0}%", share * 100.), "Show…"),
            (None, Some(loaded)) => (about(loaded), "Show…"),
            (None, None) if !self.vocabulary_folder.is_empty() => {
                (format!("The files in {}", self.vocabulary_folder), "Load…")
            }
            (None, None) => (
                "None loaded yet. It has the standard concepts that codes are converted to."
                    .to_string(),
                "Load a vocabulary…",
            ),
        };
        let nothing = loaded.is_none() && self.vocabulary_folder.is_empty();
        let missing = loaded.map(|l| l.missing()).unwrap_or_default();
        div()
            .v_flex()
            .gap_2()
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(text))
                    .child(
                        Button::new("open-vocabulary")
                            .small()
                            .label(button)
                            .accessibility_label("Show the vocabulary")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.vocabulary_open = true;
                                this.shown(cx);
                                cx.notify();
                            })),
                    ),
            )
            .when(!missing.is_empty(), |this| {
                this.child(muted(format!("Not in it: {}", missing.join(", ")), cx))
            })
            .when(nothing, |this| {
                this.child(
                    div()
                        .h_flex()
                        .gap_1()
                        .child(muted("Most people get one, free of charge, from", cx))
                        .child(athena_link("athena").small()),
                )
            })
    }

    fn fields(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let busy = self.running.is_some();
        let input = self.folder("choose-input", &self.input, cx).child(
            Button::new("open-files")
                .label("Open files…")
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.open_files(window, cx))),
        );
        let code_maps = div()
            .v_flex()
            .gap_2()
            .child(self.folder("choose-code-maps", &self.code_maps, cx))
            .child(muted(
                "Optional: a folder of CSV files that take local codes, such as those of a WHO \
                 SMART Guideline, to codes in the vocabulary.",
                cx,
            ));
        div()
            .v_flex()
            .flex_none()
            .max_w(px(720.))
            .gap(px(14.))
            .child(labelled("Data", input))
            .child(labelled("Vocabulary", self.vocabulary_line(cx)))
            .child(labelled("Code maps", code_maps))
            .child(labelled(
                "Folder for the OMOP tables",
                self.folder("choose-omop-out", &self.out, cx),
            ))
    }
}

fn number(text: &str) -> String {
    text.parse().map_or_else(|_| text.to_string(), thousands)
}

/// A titled list; `note` is under its title.
fn list(
    title: &'static str,
    note: Option<String>,
    cols: &[Col],
    rows: impl IntoIterator<Item = Vec<String>>,
    cx: &App,
) -> Div {
    let rows = rows.into_iter().map(|row| {
        let cells = row
            .into_iter()
            .map(|cell| div().truncate().child(cell).into_any_element());
        list_row(cols, cells, cx)
    });
    div()
        .v_flex()
        .flex_none()
        .gap(px(8.))
        .child(section(title))
        .children(note.map(|note| muted(note, cx)))
        .child(card(cx).child(list_head(cols, cx)).children(rows))
}

fn more(rows: &Rows) -> &'static str {
    if rows.more {
        " The list below is the start of it; the file has them all."
    } else {
        ""
    }
}

fn results(summary: &Summary, cx: &App) -> Div {
    let tables = summary
        .tables()
        .map(|(name, rows)| vec![name.to_string(), thousands(rows)]);
    let unmapped = summary.unmapped.rows.iter().map(|row| {
        // resource_type, system, code, display, source_value, n
        let cell = |i: usize| row.get(i).cloned().unwrap_or_default();
        let code = if cell(2).is_empty() { cell(4) } else { cell(2) };
        vec![code, cell(3), cell(1), cell(0), number(&cell(5))]
    });
    let left_out = summary.left_out.rows.iter().map(|row| {
        let cell = |i: usize| row.get(i).cloned().unwrap_or_default();
        let reason = match cell(1) {
            // Such as `intent order`, which says little on its own.
            reason if reason.starts_with("intent ") => {
                format!("{reason}: only instance-order is converted")
            }
            reason => reason,
        };
        vec![cell(0), reason, number(&cell(2))]
    });
    let codes = match summary.unmapped_codes {
        1 => "1 code has".to_string(),
        n => format!("{} codes have", thousands(n)),
    };
    let share = format!(
        "{codes} no standard concept in the vocabulary: {} of {} rows.",
        thousands(summary.unmapped_rows),
        thousands(summary.coded_rows),
    );
    let no_concept = format!(
        "{share} They have concept 0 and keep their code. unmapped.csv has the list, to make a \
         code map from.{}",
        more(&summary.unmapped),
    );
    let not_converted = format!(
        "These resources have no row. left_out.csv has the list.{}",
        more(&summary.left_out)
    );
    let (out, links) = (summary.out.clone(), summary.links());
    let any = |rows: &Rows| !rows.rows.is_empty();
    div()
        .v_flex()
        .flex_none()
        .gap(px(18.))
        .children(any(&summary.unmapped).then(|| {
            muted(
                format!("{share} They are listed below the tables, with what was left out."),
                cx,
            )
        }))
        .child(
            div()
                .h_flex()
                .gap_2()
                .child(
                    Button::new("show-omop")
                        .small()
                        .label("Show the tables in Finder")
                        .on_click(move |_, _, cx| cx.open_with_system(&out)),
                )
                .child(
                    Button::new("show-lists")
                        .small()
                        .label("Show the lists in Finder")
                        .on_click(move |_, _, cx| cx.open_with_system(&links)),
                ),
        )
        .child(list("OMOP tables", None, &TABLE_COLS, tables, cx))
        .when(any(&summary.unmapped), |this| {
            this.child(list(
                "Codes that could not be mapped",
                Some(no_concept),
                &UNMAPPED_COLS,
                unmapped,
                cx,
            ))
        })
        .when(any(&summary.left_out), |this| {
            this.child(list(
                "Left out",
                Some(not_converted),
                &LEFT_OUT_COLS,
                left_out,
                cx,
            ))
        })
}

impl Render for OmopPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(files) = &self.files {
            return page().child(files.clone());
        }
        if self.vocabulary_open {
            return page().child(self.vocabulary.clone());
        }
        let action = if self.running.is_some() {
            Button::new("stop-omop")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("convert")
                .primary()
                .label("Convert")
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        let bars = self
            .running
            .as_ref()
            .and_then(|_| self.progress.bars("omop-progress", cx));
        // What it wrote is told by the lists, unless it went wrong.
        let lines = matches!(self.message, Message::Problem(_)) && !self.lines.is_empty();
        page()
            .child(
                header(
                    "OMOP",
                    "Convert an export to the OMOP Common Data Model, version 5.4",
                    cx,
                )
                .child(action),
            )
            .child(
                body()
                    .id("omop")
                    .overflow_y_scroll()
                    .child(self.fields(cx))
                    .children(self.message.line(cx).map(|line| line.flex_none()))
                    .when(self.no_duckdb, |this| {
                        this.child(
                            div().h_flex().flex_none().child(
                                Button::new("get-duckdb")
                                    .label("How to install DuckDB")
                                    .on_click(|_, _, cx| cx.open_url(DUCKDB)),
                            ),
                        )
                    })
                    .children(bars)
                    .when(lines, |this| {
                        this.child(output_lines("omop-line", &self.lines, cx).flex_none())
                    })
                    .children(self.summary.as_ref().map(|summary| results(summary, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn the_output_follows_the_export_until_another_is_typed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| OmopPage::new(dir.path(), window, cx));
        window
            .update(cx, |page, window, cx| {
                page.use_export(Path::new("/data/raw"), window, cx);
                assert_eq!(page.out.read(cx).value(), "/data/raw/omop");
                page.out
                    .update(cx, |out, cx| out.set_value("/elsewhere", window, cx));
                page.use_export(Path::new("/data/other"), window, cx);
                assert_eq!(page.out.read(cx).value(), "/elsewhere");
                page.start(cx);
                assert!(page.message.problem().contains("Could not read the folder"));
                assert!(page.running.is_none());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_vocabulary_that_another_copy_of_the_app_loads_is_seen(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| OmopPage::new(dir.path(), window, cx));
        let loaded = vocabulary::Loaded {
            release: "example 1".into(),
            from: "vocabulary.zip".into(),
            at: jiff::Timestamp::now(),
            vocabularies: Vec::new(),
            cpt4_unfinished: false,
        };
        let list = vocabulary::folder(dir.path()).join("loaded.json");
        crate::settings::write(&list, &loaded).unwrap();
        window
            .update(cx, |page, _, cx| {
                let seen = |page: &OmopPage, cx: &App| page.vocabulary.read(cx).loaded().is_some();
                assert!(!seen(page, cx));
                page.start(cx);
                assert!(seen(page, cx));
                std::fs::remove_file(&list).unwrap();
                page.shown(cx);
                assert!(!seen(page, cx));
            })
            .unwrap();
    }
}
