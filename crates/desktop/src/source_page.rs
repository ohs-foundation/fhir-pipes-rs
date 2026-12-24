// ABOUTME: The page of one external source: what is imported from it, Import and Stop, and the output.
// ABOUTME: An import reads the records with fhir-pipes-dhis2, then maps them to FHIR with `fhir-pipes import run`.

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, FocusHandle, ScrollHandle, SharedString, Window, div, px,
};
use jiff::Timestamp;

use crate::export_page::{note_problem, why_failed};
use crate::jobs::{duration, thousands};
use crate::process::{self, Event, Outcome, Run};
use crate::settings::typed_folder;
use crate::source_form::source_secret;
use crate::source_import::{Work, in_the_way};
use crate::source_picker::{Choice, Picked, SourcePicker};
use crate::sources::{Import, LastImport, Source};
use crate::ui::{
    self, Message, Tone, badge, body, choose_path, follow, header_under, labelled, muted, page,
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

pub struct SourcePage {
    source: Source,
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
    lines: Vec<SharedString>,
    log_scroll: ScrollHandle,
    /// Focused by a click in the output, so that Cmd-C reaches the window's
    /// copy of the selected text.
    log_focus: FocusHandle,
}

impl EventEmitter<Ask> for SourcePage {}

impl SourcePage {
    pub fn new(source: Source, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |value: String, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let import = &source.import;
        SourcePage {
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
            lines: Vec::new(),
            log_scroll: ScrollHandle::new(),
            log_focus: cx.focus_handle(),
        }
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
        self.lines.clear();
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
        if let Some(file) = in_the_way(&import.out) {
            return self.problem(
                format!(
                    "The folder has a {file} that did not come from an import, and it would be \
                     replaced. Choose another folder."
                ),
                cx,
            );
        }
        let work = match Work::new(&import.out) {
            Ok(work) => work,
            Err(e) => return self.problem(format!("Could not start: {e}"), cx),
        };
        self.source.import = import;
        cx.emit(Ask::Save(Box::new(self.source.clone())));
        self.step = Some(Step::SigningIn);
        self.message = Message::Info("Reading the Keychain…".into());
        self.imported = None;
        self.lines.clear();
        cx.notify();
        let secret = source_secret(&self.source, cx);
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| match secret {
                Ok(secret) => {
                    let call = this.source.extract(&work.records(), &secret);
                    this.started = Some(Started {
                        work,
                        clock: Instant::now(),
                        problem: None,
                    });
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
            Event::Out(line) => self.lines.push(line.into()),
            Event::Err(line) => {
                if let Some(started) = &mut self.started {
                    note_problem(&mut started.problem, &line);
                }
                self.lines.push(line.into());
            }
            Event::Ended(outcome) => {
                self.run = None;
                self.step_ended(outcome, cx);
            }
        }
        self.log_scroll.scroll_to_bottom();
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
            return self.run_step(Step::Mapping, "Making FHIR resources…".into(), &call, cx);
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

    /// Copies every line of the output; part of it can be selected instead.
    fn copy_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        Clipboard::new("copy")
            .label("Copy output")
            .value_fn(move |_, cx| {
                this.upgrade()
                    .map(|this| this.read(cx).lines.join("\n").into())
                    .unwrap_or_default()
            })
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

    fn fields(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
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
            .flex_none()
            .gap(px(14.))
            .max_w(px(720.))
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
            .ghost()
            .label("External sources")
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
            .children((!self.lines.is_empty()).then(|| self.copy_button(cx)));
        let output = div()
            .id("import-output")
            .flex_1()
            .min_h(px(120.))
            .overflow_y_scroll()
            .track_scroll(&self.log_scroll)
            .track_focus(&self.log_focus)
            .p_3()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius_lg)
            .bg(cx.theme().muted)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(cx.theme().mono_font_size)
            .children(
                self.lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| Label::new(line.clone()).id(("line", i)).selectable(true)),
            );
        page().child(header).child(
            body()
                .child(self.fields(cx))
                .child(ending)
                .when(!self.lines.is_empty(), |this| this.child(output)),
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
        let window = cx.add_window(|window, cx| SourcePage::new(demo(), window, cx));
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
                    page.started = Some(Started {
                        work: Work::new(&out).unwrap(),
                        clock: Instant::now(),
                        problem: None,
                    });
                };
                begin(page, Step::Reading);
                for line in ["level 2", "fhir-pipes-dhis2: HTTP 401: {", "  \"x\""] {
                    page.on_event(Event::Err(line.into()), cx);
                }
                page.on_event(Event::Ended(Outcome::Failed("exit status: 1".into())), cx);
                assert!(
                    page.message
                        .problem()
                        .ends_with("a second: HTTP 401")
                );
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
}
