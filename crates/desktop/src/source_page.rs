// ABOUTME: The page of one external source: what is imported from it, Import and Stop, and the output.
// ABOUTME: An import reads the records with fhir-pipes-dhis2, then maps them to FHIR with `fhir-pipes import run`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, EventEmitter, SharedString, Task, Window, div, px};
use jiff::Timestamp;

use crate::conversions::{self, About, Which};
use crate::jobs::{duration, thousands};
use crate::process::{self, Event, Outcome, Run, note_problem, why_failed};
use crate::settings::typed_folder;
use crate::source_form::source_secret;
use crate::source_import::{Work, in_the_way};
use crate::source_picker::{Choice, Picked, SourcePicker};
use crate::sources::{DIGIT_PARTS, Import, Kind, LastImport, Source};
use crate::ui::{
    self, Message, Output, Tone, badge, body, choose_path, follow, header_under, labelled, muted,
    page,
};

/// What the page asks for.
pub enum Ask {
    /// To go back to the list of sources.
    Back,
    /// To save what the source has now: its import settings, or the import
    /// that finished.
    Save(Box<Source>),
    /// To make tables from the import in this folder.
    Tables(PathBuf),
    /// To show a conversion.
    Conversion(Which),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The Keychain is being read; macOS may be asking for permission.
    SigningIn,
    Reading,
    Mapping,
    Stopping,
}

/// The import that is running.
struct Started {
    work: Work,
    clock: Instant,
    /// Why it failed, as far as its standard error has said.
    problem: Option<String>,
}

impl Started {
    fn new(work: Work) -> Started {
        Started {
            work,
            clock: Instant::now(),
            problem: None,
        }
    }
}

const MAPPING: &str = "Making FHIR resources…";

pub struct SourcePage {
    settings: PathBuf,
    source: Source,
    /// The conversions that read this kind of source.
    conversions: Vec<(Which, About)>,
    records: Entity<InputState>,
    country_code: Entity<InputState>,
    periods: Entity<InputState>,
    out: Entity<InputState>,
    /// Shown in place of the page while indicators or levels are chosen.
    picker: Option<Entity<SourcePicker>>,
    step: Option<Step>,
    run: Option<Run>,
    started: Option<Started>,
    message: Message,
    /// The folder of the import that finished last while the page was open.
    imported: Option<PathBuf>,
    output: Output,
    /// The conversions of linked guides are being read.
    _reading: Task<()>,
}

impl EventEmitter<Ask> for SourcePage {}

impl SourcePage {
    pub fn new(
        settings: &Path,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = |value: String, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let import = &source.import;
        let mut this = SourcePage {
            settings: settings.to_path_buf(),
            conversions: Vec::new(),
            records: field(
                source.records.display().to_string(),
                "Folder with the files of records",
            ),
            country_code: field(import.country_code.clone(), "Optional, such as SLE"),
            periods: field(import.periods.clone(), "2025, 2026Q1, LAST_12_MONTHS"),
            out: field(
                import.out.display().to_string(),
                "Folder for the NDJSON files",
            ),
            source,
            picker: None,
            step: None,
            run: None,
            started: None,
            message: Message::None,
            imported: None,
            output: Output::new(cx),
            _reading: Task::ready(()),
        };
        this.look(cx);
        // A guide may have been linked since they were last read.
        let settings = this.settings.clone();
        this._reading = cx.spawn(async move |this, cx| {
            let program = process::program();
            if conversions::read_guides(&program, &settings).await.0 {
                let _ = this.update(cx, |this, cx| this.look(cx));
            }
        });
        this
    }

    /// Reads which conversions there are.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let all = conversions::all(&self.settings).unwrap_or_default();
        let own = self.source.kind.conversion();
        let own = own.map_or(Vec::new(), |which| which.about().records);
        let with_about = all.into_iter().map(|which| {
            let about = which.about();
            (which, about)
        });
        self.conversions = with_about
            // One that cannot be read now may still be the one that is used.
            .filter(|(_, about)| {
                self.source.kind == Kind::Records
                    || about.problem.is_some()
                    || about.records.iter().any(|record| own.contains(record))
            })
            .collect();
        cx.notify();
    }

    pub fn running(&self) -> bool {
        self.step.is_some()
    }

    fn import(&self, cx: &Context<Self>) -> Import {
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        Import {
            country_code: text(&self.country_code),
            periods: text(&self.periods),
            out: typed_folder(&text(&self.out)),
            values: self.source.import.values && self.source.kind == Kind::Dhis2,
            ..self.source.import.clone()
        }
    }

    fn open_picker(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| SourcePicker::new(self.source.clone(), choice, window, cx));
        cx.subscribe(&picker, |this, _, picked: &Picked, cx| {
            if let Picked::Use(choice) = picked {
                match choice.clone() {
                    Choice::Indicators(chosen) => this.source.import.indicators = chosen,
                    Choice::Levels(levels) => this.source.import.levels = levels,
                }
                this.source.import = this.import(cx);
                cx.emit(Ask::Save(Box::new(this.source.clone())));
            }
            this.picker = None;
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
        cx.notify();
    }

    fn problem(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.step = None;
        // What an earlier run wrote is not about this problem.
        self.output.clear();
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    /// Reads the secret, then the records, then maps them.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let import = match self.import(cx).checked() {
            Ok(import) => import,
            Err(why) => return self.problem(why, cx),
        };
        let Some(conversion) = self.source.conversion() else {
            return self.problem("Choose a conversion.", cx);
        };
        let from_files = self.source.kind == Kind::Records;
        let records = typed_folder(&self.records.read(cx).value());
        if from_files && !records.is_dir() {
            return self.problem("Choose the folder with the files of records.", cx);
        }
        if let Some(file) = in_the_way(&conversion, &import.out) {
            return self.problem(
                format!(
                    "The folder has a {file} that did not come from an import, and it would be \
                     replaced. Choose another folder."
                ),
                cx,
            );
        }
        let given = from_files.then_some(records.as_path());
        let work = match Work::new(&conversion, given, &import.out) {
            Ok(work) => work.given(&conversion, self.source.parameters()),
            Err(why) => return self.problem(why, cx),
        };
        if self.source.kind == Kind::Digit && import.digit_parts().next().is_none() {
            return self.problem("Choose something to import.", cx);
        }
        self.source.import = import;
        self.source.records = records;
        cx.emit(Ask::Save(Box::new(self.source.clone())));
        self.imported = None;
        self.output.clear();
        if from_files {
            let call = work.map();
            self.started = Some(Started::new(work));
            return self.run_step(Step::Mapping, MAPPING.into(), &call, cx);
        }
        self.step = Some(Step::SigningIn);
        self.message = Message::Info("Reading the Keychain…".into());
        cx.notify();
        let secret = source_secret(&self.source, cx);
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| match secret {
                Ok(secret) => {
                    let call = work.keep(this.source.extract(work.records(), &secret));
                    this.started = Some(Started::new(work));
                    let reading = format!("Reading {}…", this.source.name);
                    this.run_step(Step::Reading, reading, &call, cx);
                }
                Err(why) => this.problem(why, cx),
            });
        })
        .detach();
    }

    fn run_step(&mut self, step: Step, says: String, call: &process::Call, cx: &mut Context<Self>) {
        match process::start(call) {
            Ok((run, events)) => {
                self.run = Some(run);
                self.step = Some(step);
                self.message = Message::Info(says.into());
                follow(events, cx, |this, event, cx| this.on_event(event, cx));
            }
            Err(why) => {
                self.started = None;
                self.problem(why, cx);
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &self.run {
            run.stop();
            self.step = Some(Step::Stopping);
            self.message = Message::Info(ui::STOPPING.into());
            cx.notify();
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Out(line) => self.output.push(line),
            Event::Err(line) => {
                if let Some(started) = &mut self.started {
                    note_problem(&mut started.problem, &line);
                }
                self.output.push(line);
            }
            Event::Ended(outcome) => {
                self.run = None;
                self.step_ended(outcome, cx);
            }
        }
    }

    fn step_ended(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let stopping = self.step == Some(Step::Stopping);
        if outcome == Outcome::Succeeded
            && self.step == Some(Step::Reading)
            && let Some(started) = &mut self.started
        {
            // What reading had to say is not why mapping fails.
            started.problem = None;
            let call = started.work.map();
            return self.run_step(Step::Mapping, MAPPING.into(), &call, cx);
        }
        self.step = None;
        let Some(started) = self.started.take() else {
            return;
        };
        let seconds = started.clock.elapsed().as_secs();
        let took = duration(seconds);
        self.message = match outcome {
            // It was stopped too late to be left unfinished.
            Outcome::Succeeded if !stopping || started.work.finished() => {
                let counts = started.work.counts();
                let total = thousands(counts.values().sum());
                self.imported = Some(self.source.import.out.clone());
                self.source.last = Some(LastImport {
                    at: Timestamp::now(),
                    seconds,
                    counts,
                });
                cx.emit(Ask::Save(Box::new(self.source.clone())));
                Message::Good(format!("Imported {total} resources in {took}").into())
            }
            Outcome::Succeeded | Outcome::Stopped => {
                Message::Stopped(format!("Stopped after {took}. No resources were written.").into())
            }
            Outcome::Failed(why) => {
                let why = why_failed(started.problem, why);
                Message::Problem(format!("Failed after {took}: {why}").into())
            }
        };
    }

    /// Names that were chosen, and the button to choose others.
    fn chosen(
        &self,
        label: &'static str,
        id: &'static str,
        names: Vec<String>,
        choice: Choice,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let none = names.is_empty();
        labelled(
            label,
            div()
                .h_flex()
                .flex_wrap()
                .gap(px(6.))
                .when(none, |this| this.child(muted("None chosen", cx)))
                .children(names.into_iter().map(|name| badge(name, Tone::Plain, cx)))
                .child(
                    Button::new(id)
                        .label("Choose…")
                        .disabled(self.running())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_picker(choice.clone(), window, cx)
                        })),
                ),
        )
    }

    fn choose_conversion(&mut self, which: Which, cx: &mut Context<Self>) {
        self.source.conversion = Some(which);
        self.message = Message::None;
        cx.emit(Ask::Save(Box::new(self.source.clone())));
        cx.notify();
    }

    /// The conversion that is used, and the buttons to choose or see one.
    fn conversion(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let current = self.source.conversion();
        let known: Vec<Which> = self.conversions.iter().map(|(w, _)| w.clone()).collect();
        let about = self
            .conversions
            .iter()
            .find(|(w, _)| Some(w) == current.as_ref());
        let about = about.map(|(_, about)| match &about.problem {
            Some(why) => why.clone(),
            None => about.title.clone(),
        });
        let label = current.as_ref().map_or("Choose…".into(), Which::label);
        let (this, checked) = (cx.entity(), current.clone());
        let choose = Button::new("choose-conversion")
            .label(label)
            .dropdown_caret(true)
            .disabled(self.running())
            .dropdown_menu(move |menu, _, _| {
                known.iter().fold(menu, |menu, which| {
                    let (this, chosen) = (this.clone(), which.clone());
                    menu.item(
                        PopupMenuItem::new(which.label())
                            .checked(checked.as_ref() == Some(which))
                            .on_click(move |_, _, cx| {
                                let which = chosen.clone();
                                this.update(cx, |this, cx| this.choose_conversion(which, cx));
                            }),
                    )
                })
            });
        labelled(
            "Conversion",
            div()
                .h_flex()
                .gap_2()
                .child(choose)
                .children(current.map(|which| {
                    Button::new("show-conversion")
                        .label("Show")
                        .accessibility_label("Show the conversion")
                        .on_click(
                            cx.listener(move |_, _, _, cx| cx.emit(Ask::Conversion(which.clone()))),
                        )
                }))
                .children(about.map(|about| muted(about, cx).min_w_0())),
        )
    }

    /// Where the files are, and which there can be.
    fn records_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let running = self.running();
        let current = self.source.conversion();
        let about = self
            .conversions
            .iter()
            .find(|(w, _)| Some(w) == current.as_ref());
        let files = about.map(|(_, about)| {
            let files = about.records.iter().map(|name| format!("{name}.ndjson"));
            format!(
                "The conversion reads {}. A file that is not there is left out.",
                files.collect::<Vec<_>>().join(", ")
            )
        });
        div()
            .v_flex()
            .gap(px(5.))
            .child(labelled(
                "Folder of records",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.records).disabled(running))
                    .child(
                        Button::new("choose-records")
                            .label("Choose…")
                            .disabled(running)
                            .on_click(cx.listener(|this, _, window, cx| {
                                choose_path(&this.records, true, window, cx)
                            })),
                    ),
            ))
            .children(files.map(|files| muted(files, cx)))
    }

    /// What is imported from DHIS2.
    fn dhis2_fields(&self, cx: &Context<Self>) -> Div {
        let running = self.running();
        let import = &self.source.import;
        let indicators = import.indicators.iter().map(|c| c.name.clone()).collect();
        let levels = import
            .levels
            .iter()
            .map(|l| format!("{}. {}", l.level, l.name))
            .collect();
        div()
            .v_flex()
            .gap(px(14.))
            .child(muted(
                "Every org unit becomes a Location, and every facility an Organization too.",
                cx,
            ))
            .child(
                Checkbox::new("values")
                    .label("Also import indicators and their values, as Measures and MeasureReports")
                    .checked(import.values)
                    .disabled(running)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.source.import.values = *checked;
                        cx.notify();
                    })),
            )
            .when(import.values, |this| {
                this.child(self.chosen(
                    "Indicators",
                    "choose-indicators",
                    indicators,
                    Choice::Indicators(import.indicators.clone()),
                    cx,
                ))
                .child(self.chosen(
                    "Org unit levels to get values for",
                    "choose-levels",
                    levels,
                    Choice::Levels(import.levels.clone()),
                    cx,
                ))
                .child(
                    div()
                        .v_flex()
                        .gap(px(5.))
                        .child(labelled(
                            "Periods",
                            Input::new(&self.periods).disabled(running),
                        ))
                        .child(muted(
                            "A year, quarter or month (2025, 2025Q1, 202501), a DHIS2 period such as \
                             LAST_12_MONTHS, or two dates (2026-04-05:2026-05-20).",
                            cx,
                        )),
                )
            })
            .child(labelled(
                "Country code",
                Input::new(&self.country_code).disabled(running),
            ))
    }

    /// What is imported from DIGIT.
    fn digit_fields(&self, cx: &Context<Self>) -> Div {
        let left_out = &self.source.import.left_out;
        let parts = DIGIT_PARTS.map(|(name, title)| {
            Checkbox::new(name)
                .label(title)
                .checked(!left_out.iter().any(|out| out == name))
                .disabled(self.running())
                .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                    let left_out = &mut this.source.import.left_out;
                    left_out.retain(|out| out != name);
                    if !checked {
                        left_out.push(name.into());
                    }
                    cx.notify();
                }))
        });
        div().v_flex().gap(px(8.)).children(parts).child(muted(
            "Clear what the account may not read. Without the boundaries, facilities and \
                 targets are not under a place.",
            cx,
        ))
    }

    fn fields(&self, cx: &Context<Self>) -> Div {
        let running = self.running();
        div()
            .v_flex()
            .flex_none()
            .gap(px(14.))
            .max_w(px(720.))
            .map(|this| match self.source.kind {
                Kind::Dhis2 => this.child(self.dhis2_fields(cx)).child(self.conversion(cx)),
                Kind::Digit => this.child(self.digit_fields(cx)).child(self.conversion(cx)),
                Kind::Records | Kind::Places => this
                    .child(self.conversion(cx))
                    .child(self.records_field(cx)),
            })
            .child(labelled(
                "Output folder",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.out).disabled(running))
                    .child(
                        Button::new("choose-out")
                            .label("Choose…")
                            .disabled(running)
                            .on_click(cx.listener(|this, _, window, cx| {
                                choose_path(&this.out, true, window, cx)
                            })),
                    ),
            ))
    }
}

impl Render for SourcePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The picker takes the page until it is closed.
        if let Some(picker) = &self.picker {
            return page().child(picker.clone());
        }
        let button = if self.run.is_some() {
            Button::new("stop-import")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new("start-import")
                .primary()
                .label("Import")
                .disabled(self.running())
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        let back = Button::new("back-to-sources")
            .link()
            .label("External sources")
            .accessibility_label("Back to external sources")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Back)));
        let header =
            header_under(back, self.source.name.clone(), self.source.url.clone(), cx).child(button);
        let counts = self.imported.is_some().then(|| self.source.last.iter());
        let counts = counts.into_iter().flatten().flat_map(|last| &last.counts);
        let ending = div()
            .h_flex()
            .flex_none()
            .flex_wrap()
            .gap(px(8.))
            .children(self.message.line(cx))
            .children(
                counts.map(|(name, n)| badge(format!("{name} {}", thousands(*n)), Tone::Plain, cx)),
            )
            .child(div().flex_1())
            .children(self.imported.clone().map(|out| {
                Button::new("make-tables")
                    .label("Make tables…")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Tables(out.clone()))))
            }))
            .children(self.output.copy_button());
        page().child(header).child(
            body().child(self.fields(cx)).child(ending).children(
                self.output
                    .show("import-output", cx)
                    .map(|output| output.min_h(px(120.))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::tests::demo;
    use gpui_kit::TestAppContext;

    /// Follows an import by the events of its two commands.
    #[gpui_kit::test]
    fn records_are_read_then_mapped_and_the_import_is_kept(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| SourcePage::new(dir.path(), demo(), window, cx));
        window
            .update(cx, |page, window, cx| {
                std::fs::create_dir(&out).unwrap();
                std::fs::write(out.join("Location.ndjson"), "").unwrap();
                let text = out.display().to_string();
                page.out.update(cx, |f, cx| f.set_value(text, window, cx));
                page.start(cx);
                assert!(page.message.problem().contains("Location.ndjson"));
                assert!(!page.running());
                std::fs::remove_file(out.join("Location.ndjson")).unwrap();

                // The test platform has no Keychain, so the import stops here.
                page.start(cx);
                assert!(page.running());
                assert_eq!(page.source.import.out, out);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |page, _, cx| {
                assert!(page.message.problem().contains("no secret"));
                assert!(!page.running());

                let begin = |page: &mut SourcePage, step| {
                    page.step = Some(step);
                    let conversion = page.source.conversion().unwrap();
                    let work = Work::new(&conversion, None, &out).unwrap();
                    page.started = Some(Started::new(work));
                };
                begin(page, Step::Reading);
                for line in ["level 2", "fhir-pipes-dhis2: HTTP 401: {", "  \"x\""] {
                    page.on_event(Event::Err(line.into()), cx);
                }
                page.on_event(Event::Ended(Outcome::Failed("exit status: 1".into())), cx);
                assert!(page.message.problem().ends_with("a second: HTTP 401"));
                assert!(page.source.last.is_none());

                begin(page, Step::Stopping);
                page.on_event(Event::Ended(Outcome::Succeeded), cx);
                assert!(matches!(&page.message, Message::Stopped(_)));

                begin(page, Step::Mapping);
                page.on_event(Event::Ended(Outcome::Succeeded), cx);
                assert!(matches!(&page.message, Message::Good(_)));
                assert!(page.source.last.is_some());
                assert_eq!(page.imported.as_ref(), Some(&out));
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_source_of_files_says_what_is_missing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let source = Source {
            name: "Visits".into(),
            kind: Kind::Records,
            ..Source::default()
        };
        let window = cx.add_window(|window, cx| SourcePage::new(dir.path(), source, window, cx));
        window
            .update(cx, |page, window, cx| {
                let out = dir.path().join("out").display().to_string();
                page.out.update(cx, |f, cx| f.set_value(out, window, cx));
                page.start(cx);
                assert_eq!(page.message.problem(), "Choose a conversion.");
                // Any can be chosen: the files say nothing of their system.
                assert!(page.conversions.len() >= 3);
                page.choose_conversion(page.conversions[2].0.clone(), cx);
                page.start(cx);
                assert!(page.message.problem().contains("files of records"));
                let records = dir.path().display().to_string();
                page.records
                    .update(cx, |f, cx| f.set_value(records, window, cx));
                page.start(cx);
                // It goes straight to the conversion, with no Keychain.
                assert!(page.message.problem().contains("Could not run"));
                assert_eq!(page.source.records, dir.path());
                assert!(!page.running());
            })
            .unwrap();
    }
}
