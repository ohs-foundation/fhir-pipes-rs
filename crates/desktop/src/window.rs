// ABOUTME: The app's window: the export page, and tabs for the saved jobs and the tables.
// ABOUTME: Everything it does to FHIR data goes through the fhir-pipes subprocess.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, ScrollHandle, SharedString, Window, div, px,
};
use jiff::Timestamp;

use crate::export::{self, Export};
use crate::jobs::{Job, Record, duration};
use crate::jobs_page::{Ask, JobsPage};
use crate::process::{self, Event, Outcome, Run};
use crate::server_form::{Done, ServerForm, saved_secret};
use crate::servers::{Server, Store, new_id};
use crate::tables_page::TablesPage;
use crate::type_picker::{Picked, TypePicker};
use crate::ui::{choose_path, follow, labelled};

/// The app's version as the footer shows it, such as 0.1.
const VERSION: &str = concat!(
    "Version ",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

enum Status {
    Idle,
    Invalid(SharedString),
    /// The fields were saved as a job.
    Saved(SharedString),
    /// The Keychain is being read; macOS may be asking for permission.
    SigningIn,
    Running,
    Stopping,
    /// With the seconds it took and its output folder.
    Ended(Outcome, u64, PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Export,
    Jobs,
    Tables,
}

impl Page {
    const ALL: [Page; 3] = [Page::Export, Page::Jobs, Page::Tables];

    fn title(self) -> &'static str {
        match self {
            Page::Export => "Export",
            Page::Jobs => "Jobs",
            Page::Tables => "Tables",
        }
    }
}

/// The export that is running, for its record in the history.
struct Started {
    export: Export,
    /// The id and name of the saved job it is, if it is one.
    job: Option<(String, String)>,
    at: Timestamp,
    clock: Instant,
    /// Why it failed, as far as its standard error has said.
    problem: Option<String>,
}

pub struct ExportWindow {
    page: Page,
    /// `None` when the settings file could not be read; it is then not
    /// written over.
    store: Option<Store>,
    server: Entity<SelectState<Vec<SharedString>>>,
    /// Shown in place of the export while a server is added or changed.
    form: Option<Entity<ServerForm>>,
    /// Shown in place of the export while its resource types are chosen.
    picker: Option<Entity<TypePicker>>,
    types: Entity<InputState>,
    out: Entity<InputState>,
    incremental: bool,
    /// The id of the saved job the fields were filled from.
    job: Option<String>,
    /// Where a name is typed while the fields are saved as a job.
    job_name: Option<Entity<InputState>>,
    jobs: Entity<JobsPage>,
    tables: Entity<TablesPage>,
    run: Option<Run>,
    started: Option<Started>,
    status: Status,
    lines: Vec<SharedString>,
    log_scroll: ScrollHandle,
    /// Focused by a click in the output, so that Cmd-C reaches the window's
    /// copy of the selected text.
    log_focus: FocusHandle,
}

impl ExportWindow {
    /// With the servers saved in `settings`.
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (store, status) = match Store::read(settings) {
            Ok(store) => (Some(store), Status::Idle),
            Err(why) => (None, Status::Invalid(why.into())),
        };
        let first = store
            .as_ref()
            .filter(|s| !s.servers.is_empty())
            .map(|_| IndexPath::default());
        let names = store.as_ref().map(names).unwrap_or_default();
        let server = cx.new(|cx| SelectState::new(names, first, window, cx));
        let jobs = cx.new(|_| {
            let mut jobs = JobsPage::new(settings);
            jobs.set_servers(store.as_ref().map_or(&[], |s| &s.servers));
            jobs
        });
        cx.subscribe_in(&jobs, window, |this, _, ask: &Ask, window, cx| match ask {
            Ask::Run(job) => {
                this.open_job(job, window, cx);
                this.start(cx);
            }
            Ask::Open(job) => this.open_job(job, window, cx),
        })
        .detach();
        let tables = cx.new(|cx| TablesPage::new(settings, window, cx));
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        ExportWindow {
            page: Page::Export,
            store,
            server,
            form: None,
            picker: None,
            types: field("Patient, Encounter, Observation"),
            out: field("Folder for the NDJSON files"),
            incremental: false,
            job: None,
            job_name: None,
            jobs,
            tables,
            run: None,
            started: None,
            status,
            lines: Vec::new(),
            log_scroll: ScrollHandle::new(),
            log_focus: cx.focus_handle(),
        }
    }

    fn selected(&self, cx: &Context<Self>) -> Option<&Server> {
        let row = self.server.read(cx).selected_index(cx)?.row;
        self.store.as_ref()?.servers.get(row)
    }

    fn open_form(&mut self, saved: Option<Server>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let form = cx.new(|cx| ServerForm::new(store, saved, window, cx));
        cx.subscribe_in(&form, window, |this, _, done: &Done, window, cx| {
            match done {
                Done::Saved(store, id) => this.set_store(store.clone(), Some(id), window, cx),
                Done::Removed(store) => this.set_store(store.clone(), None, window, cx),
                Done::Cancelled => {}
            }
            this.form = None;
            cx.notify();
        })
        .detach();
        self.form = Some(form);
        cx.notify();
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.selected(cx).cloned() else {
            self.status = Status::Invalid("Add a server first.".into());
            return cx.notify();
        };
        let typed = export::split_types(&self.types.read(cx).value());
        let picker = cx.new(|cx| TypePicker::new(server, typed, window, cx));
        cx.subscribe_in(&picker, window, |this, _, picked: &Picked, window, cx| {
            if let Picked::Types(types) = picked {
                let types = types.join(", ");
                this.types
                    .update(cx, |field, cx| field.set_value(types, window, cx));
            }
            this.picker = None;
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
        cx.notify();
    }

    /// Fills the export page's fields from `job` and shows them.
    fn open_job(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        let servers = self.store.as_ref().map_or(&[][..], |s| &s.servers);
        let row = servers
            .iter()
            .position(|s| s.id == job.server)
            .map(|row| IndexPath::default().row(row));
        self.server
            .update(cx, |s, cx| s.set_selected_index(row, window, cx));
        let (types, out) = (job.types.join(", "), job.out.display().to_string());
        self.types
            .update(cx, |f, cx| f.set_value(types, window, cx));
        self.out.update(cx, |f, cx| f.set_value(out, window, cx));
        self.incremental = job.incremental;
        self.job = Some(job.id.clone());
        self.job_name = None;
        self.status = Status::Idle;
        self.lines.clear();
        self.page = Page::Export;
        cx.notify();
    }

    fn fields(&self, cx: &Context<Self>) -> Result<Export, &'static str> {
        Export::from_fields(
            self.selected(cx),
            &self.types.read(cx).value(),
            &self.out.read(cx).value(),
            self.incremental,
        )
    }

    /// Asks for the name to save the fields under, once they are complete.
    fn name_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(missing) = self.fields(cx) {
            self.status = Status::Invalid(missing.into());
            return cx.notify();
        }
        let loaded = self.job.as_deref();
        let name = loaded
            .and_then(|id| self.jobs.read(cx).job(id))
            .map(|job| job.name.clone())
            .unwrap_or_default();
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Such as Nightly patients")
                .default_value(name)
        });
        field.update(cx, |field, cx| field.focus(window, cx));
        self.job_name = Some(field);
        self.status = Status::Idle;
        cx.notify();
    }

    /// Saves the fields as a job. The name of the job they were filled from
    /// updates that job; a new name makes another.
    fn save_job(&mut self, cx: &mut Context<Self>) {
        let Some(name) = &self.job_name else { return };
        let name = name.read(cx).value().trim().to_string();
        let saved = if name.is_empty() {
            Err("Enter a name for the job.".to_string())
        } else {
            self.fields(cx).map_err(Into::into).and_then(|export| {
                let loaded = self.job.as_deref();
                let id = loaded
                    .and_then(|id| self.jobs.read(cx).job(id))
                    .filter(|job| job.name.eq_ignore_ascii_case(&name))
                    .map_or_else(new_id, |job| job.id.clone());
                let job = job_of(&export, id.clone(), name.clone());
                self.jobs.update(cx, |jobs, cx| jobs.save(job, cx))?;
                Ok(id)
            })
        };
        self.status = match saved {
            Ok(id) => {
                self.job = Some(id);
                self.job_name = None;
                Status::Saved(format!("Saved {name}. It is on the Jobs tab.").into())
            }
            Err(why) => Status::Invalid(why.into()),
        };
        cx.notify();
    }

    /// Lists `store`'s servers, with the one of `id` selected, else the first.
    fn set_store(
        &mut self,
        store: Store,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = id
            .and_then(|id| store.servers.iter().position(|s| s.id == id))
            .or((!store.servers.is_empty()).then_some(0))
            .map(|row| IndexPath::default().row(row));
        self.server.update(cx, |server, cx| {
            server.set_items(names(&store), window, cx);
            server.set_selected_index(row, window, cx);
        });
        self.jobs.update(cx, |jobs, cx| {
            jobs.set_servers(&store.servers);
            cx.notify();
        });
        self.store = Some(store);
        self.status = Status::Idle;
    }

    /// Reads the selected server's secret, if it has one, then exports.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() || matches!(self.status, Status::SigningIn) {
            return;
        }
        let export = match self.fields(cx) {
            Ok(export) => export,
            Err(missing) => {
                self.status = Status::Invalid(missing.into());
                return cx.notify();
            }
        };
        let secret = saved_secret(&export.server, cx);
        self.job_name = None;
        self.status = Status::SigningIn;
        self.jobs.update(cx, |jobs, cx| jobs.set_busy(true, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| {
                let started =
                    secret.and_then(|secret| process::start(&export.call(secret.as_deref())));
                match started {
                    Ok((run, events)) => {
                        this.run = Some(run);
                        this.began(export, cx);
                        follow(events, cx, |this, event, cx| this.on_event(event, cx));
                    }
                    Err(why) => {
                        this.status = Status::Invalid(why.into());
                        this.jobs.update(cx, |jobs, cx| jobs.set_busy(false, cx));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn began(&mut self, export: Export, cx: &Context<Self>) {
        // Fields changed since the job was opened are not that job's.
        let job = self
            .job
            .as_deref()
            .and_then(|id| self.jobs.read(cx).job(id));
        let job = job
            .filter(|job| **job == job_of(&export, job.id.clone(), job.name.clone()))
            .map(|job| (job.id.clone(), job.name.clone()));
        self.started = Some(Started {
            export,
            job,
            at: Timestamp::now(),
            clock: Instant::now(),
            problem: None,
        });
        self.status = Status::Running;
        self.lines.clear();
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
                self.ended(outcome, cx);
            }
        }
        self.log_scroll.scroll_to_bottom();
    }

    /// Records the export that was running and shows how it ended.
    fn ended(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        let Some(started) = self.started.take() else {
            return;
        };
        let seconds = started.clock.elapsed().as_secs();
        let Export {
            server, types, out, ..
        } = started.export;
        let (job, name) = started.job.unzip();
        let record = Record {
            job,
            name,
            server: server.name,
            types,
            counts: export::counts(&out, started.at),
            out: out.clone(),
            started: started.at,
            seconds,
            outcome: match &outcome {
                Outcome::Failed(why) => Outcome::Failed(started.problem.unwrap_or(why.clone())),
                other => other.clone(),
            },
        };
        let recorded = self.jobs.update(cx, |jobs, cx| {
            jobs.set_busy(false, cx);
            jobs.record(record, cx)
        });
        if let Err(why) = recorded {
            self.lines
                .push(format!("This export is not in the history. {why}").into());
        }
        self.status = Status::Ended(outcome, seconds, out);
    }

    /// Shows the tables that can be made from the export in `out`.
    fn make_tables(&mut self, out: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.tables
            .update(cx, |tables, cx| tables.use_export(out, window, cx));
        self.page = Page::Tables;
        cx.notify();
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

    fn status_line(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (color, text): (_, SharedString) = match &self.status {
            Status::Idle => (theme.muted_foreground, "Ready".into()),
            Status::Invalid(why) => (theme.danger, why.clone()),
            Status::Saved(text) => (theme.success, text.clone()),
            Status::SigningIn => (theme.foreground, "Reading the Keychain…".into()),
            Status::Running => (theme.foreground, "Exporting…".into()),
            Status::Stopping => (theme.foreground, "Stopping…".into()),
            Status::Ended(Outcome::Succeeded, secs, _) => (
                theme.success,
                format!("Finished in {}", duration(*secs)).into(),
            ),
            Status::Ended(Outcome::Stopped, secs, _) => (
                theme.warning,
                format!("Stopped after {}", duration(*secs)).into(),
            ),
            Status::Ended(Outcome::Failed(why), ..) => {
                (theme.danger, format!("Failed ({why})").into())
            }
        };
        div()
            .min_w_0()
            .text_color(color)
            .child(text)
            .into_any_element()
    }
}

fn names(store: &Store) -> Vec<SharedString> {
    store
        .servers
        .iter()
        .map(|s| s.name.clone().into())
        .collect()
}

/// How fhir-pipes begins the message it ends with.
const ENDED_BY: &str = "fhir-pipes: ";

/// Keeps the line of standard error that best says why a run failed: the
/// first line of fhir-pipes' own message, else the last line.
fn note_problem(problem: &mut Option<String>, line: &str) {
    let ended = problem.as_ref().is_some_and(|p| p.starts_with(ENDED_BY));
    if !line.trim().is_empty() && (!ended || line.starts_with(ENDED_BY)) {
        // A server's answer can follow on the lines below, as JSON.
        *problem = Some(line.trim_end_matches([' ', ':', '{']).to_string());
    }
}

fn job_of(export: &Export, id: String, name: String) -> Job {
    Job {
        id,
        name,
        server: export.server.id.clone(),
        types: export.types.clone(),
        out: export.out.clone(),
        incremental: export.incremental,
    }
}

impl Render for ExportWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A form takes the whole window until it is saved or cancelled.
        let form = match (&self.form, &self.picker) {
            (Some(form), _) => Some(form.clone().into_any_element()),
            (None, Some(picker)) => Some(picker.clone().into_any_element()),
            (None, None) => None,
        };
        let tabs = form.is_none().then(|| {
            TabBar::new("pages")
                .underline()
                .selected_index(self.page as usize)
                .on_click(cx.listener(|this, index: &usize, window, cx| {
                    this.page = Page::ALL[*index];
                    if this.page == Page::Tables {
                        this.tables.update(cx, |t, cx| t.shown(window, cx));
                    }
                    cx.notify();
                }))
                .children(Page::ALL.map(|page| Tab::new().label(page.title())))
        });
        let content = form.unwrap_or_else(|| match self.page {
            Page::Export => self.export_page(cx),
            Page::Jobs => self.jobs.clone().into_any_element(),
            Page::Tables => self.tables.clone().into_any_element(),
        });
        let theme = cx.theme();
        div()
            .v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_xl().font_semibold().child("FHIR Pipes"))
            .children(tabs)
            .child(div().v_flex().flex_1().min_h(px(0.)).child(content))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(VERSION),
            )
    }
}

impl ExportWindow {
    fn export_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = self.run.is_some() || matches!(self.status, Status::SigningIn);
        let selected = self.selected(cx).cloned();
        let exported = match &self.status {
            Status::Ended(Outcome::Succeeded, _, out) => Some(out.clone()),
            _ => None,
        };
        let button = if self.run.is_some() {
            Button::new("stop")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    // fhir-pipes ends the request in progress and removes its
                    // partial files; a second click makes it exit at once.
                    if let Some(run) = &this.run {
                        run.stop();
                        this.status = Status::Stopping;
                        cx.notify();
                    }
                }))
        } else {
            Button::new("start")
                .primary()
                .label("Start export")
                .disabled(running)
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        div()
            .v_flex()
            .size_full()
            .gap_4()
            .child(labelled(
                "Server",
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Select::new(&self.server)
                            .placeholder("No servers yet")
                            .disabled(
                                running || self.store.as_ref().is_none_or(|s| s.servers.is_empty()),
                            ),
                    )
                    .children(selected.map(|server| {
                        Button::new("edit-server")
                            .label("Edit…")
                            .disabled(running)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(server.clone()), window, cx)
                            }))
                    }))
                    .child(
                        Button::new("add-server")
                            .label("Add server…")
                            .disabled(running || self.store.is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                            ),
                    ),
            ))
            .child(labelled(
                "Resource types",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.types).disabled(running))
                    .child(
                        Button::new("choose-types")
                            .label("Choose…")
                            .disabled(running)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_picker(window, cx)),
                            ),
                    ),
            ))
            .child(labelled(
                "Output folder",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.out).disabled(running))
                    .child(
                        Button::new("choose")
                            .label("Choose…")
                            .disabled(running)
                            .on_click(cx.listener(|this, _, window, cx| {
                                choose_path(&this.out, true, window, cx)
                            })),
                    ),
            ))
            .child(
                Checkbox::new("incremental")
                    .label("Only what changed since the last export")
                    .checked(self.incremental)
                    .disabled(running)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.incremental = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .h_flex()
                    .gap_3()
                    .child(button)
                    .when(!running && self.job_name.is_none(), |this| {
                        this.child(
                            Button::new("name-job").label("Save as job…").on_click(
                                cx.listener(|this, _, window, cx| this.name_job(window, cx)),
                            ),
                        )
                    })
                    .child(self.status_line(cx))
                    .child(div().flex_1())
                    .children(exported.map(|out| {
                        Button::new("make-tables")
                            .label("Make tables…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.make_tables(&out, window, cx)
                            }))
                    }))
                    .children((!self.lines.is_empty()).then(|| self.copy_button(cx))),
            )
            .children(self.job_name.as_ref().map(|name| {
                labelled(
                    "Job name",
                    div()
                        .h_flex()
                        .gap_2()
                        .child(Input::new(name))
                        .child(
                            Button::new("save-job")
                                .primary()
                                .label("Save job")
                                .on_click(cx.listener(|this, _, _, cx| this.save_job(cx))),
                        )
                        .child(
                            Button::new("cancel-job")
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.job_name = None;
                                    this.status = Status::Idle;
                                    cx.notify();
                                })),
                        ),
                )
            }))
            .child(
                div()
                    .id("output")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.log_scroll)
                    .track_focus(&self.log_focus)
                    .p_3()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_sm()
                    .children(self.lines.iter().enumerate().map(|(i, line)| {
                        Label::new(line.clone()).id(("line", i)).selectable(true)
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{MouseButton, TestAppContext, point};

    /// Adds a server through the form. The test platform has no Keychain, so
    /// starting the export then stops at the missing secret.
    #[gpui_kit::test]
    fn an_added_server_is_saved_without_its_secret_and_selected(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let v = cx.new(|cx| ExportWindow::new(dir.path(), window, cx));
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let view = view.unwrap();
        let click = |label: &'static str, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let button = window.find_by_label(label).bounds().center();
                window.pointer_down(button, MouseButton::Left, cx);
                window.pointer_up(button, MouseButton::Left, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        click("Add server…", cx);
        let form = view.read_with(cx, |v, _| v.form.clone()).unwrap();
        click("Save", cx);
        form.read_with(cx, |f, _| assert_eq!(f.problem_shown(), "Enter a name."));
        cx.update_window(window.into(), |_, window, cx| {
            form.update(cx, |f, cx| {
                f.fill("Clinic", "https://example.org/fhir", "s3cret", window, cx)
            });
        })
        .unwrap();
        click("Save", cx);

        let file = std::fs::read_to_string(dir.path().join("servers.json")).unwrap();
        assert!(
            file.contains("Clinic") && file.contains("\"token\""),
            "{file}"
        );
        assert!(!file.contains("s3cret"), "{file}");
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |v, cx| {
                assert!(v.form.is_none());
                assert_eq!(v.selected(cx).unwrap().name, "Clinic");
                v.types
                    .update(cx, |t, cx| t.set_value("Patient", window, cx));
                v.out
                    .update(cx, |o, cx| o.set_value("/nonexistent", window, cx));
            });
        })
        .unwrap();
        click("Start export", cx);
        view.read_with(cx, |v, _| {
            assert!(v.run.is_none());
            assert!(matches!(&v.status, Status::Invalid(why) if why.contains("no secret")));
        });

        click("Edit…", cx);
        click("Remove", cx);
        click("Remove this server and its secret", cx);
        assert!(Store::read(dir.path()).unwrap().servers.is_empty());
        view.read_with(cx, |v, cx| {
            assert!(v.server.read(cx).selected_index(cx).is_none())
        });
    }

    /// A saved job keeps its fields, and a run of it is recorded as its own
    /// until the fields are changed.
    #[gpui_kit::test]
    fn a_job_is_saved_opened_and_its_runs_recorded(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let clinic = Server {
            id: "s1".into(),
            name: "Clinic".into(),
            ..Server::default()
        };
        let store = Store::read(dir.path()).unwrap().with(clinic);
        store.write().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| ExportWindow::new(dir.path(), window, cx));
        window
            .update(cx, |v, window, cx| {
                v.name_job(window, cx);
                assert!(matches!(&v.status, Status::Invalid(why) if why.contains("resource type")));
                v.types
                    .update(cx, |f, cx| f.set_value("Patient", window, cx));
                v.out.update(cx, |f, cx| f.set_value("/data", window, cx));
                v.name_job(window, cx);
                let name = v.job_name.clone().unwrap();
                name.update(cx, |f, cx| f.set_value("Nightly", window, cx));
                v.save_job(cx);
                assert!(v.job_name.is_none());
                let id = v.job.clone().unwrap();
                let job = v.jobs.read(cx).job(&id).unwrap().clone();

                // Fields that no longer come from the job cannot take its name.
                v.job = None;
                v.name_job(window, cx);
                let name = v.job_name.clone().unwrap();
                name.update(cx, |f, cx| f.set_value("nightly", window, cx));
                v.save_job(cx);
                assert!(matches!(&v.status, Status::Invalid(why) if why.contains("already")));

                v.types.update(cx, |f, cx| f.set_value("Other", window, cx));
                v.open_job(&job, window, cx);
                assert_eq!(v.types.read(cx).value(), "Patient");
                v.began(v.fields(cx).unwrap(), cx);
                for line in [
                    "Patient: retrying",
                    "fhir-pipes: HTTP 404: {",
                    "  \"issue\"",
                ] {
                    v.on_event(Event::Err(line.into()), cx);
                }
                v.on_event(Event::Ended(Outcome::Failed("exit status: 2".into())), cx);
                v.types.update(cx, |f, cx| f.set_value("Other", window, cx));
                v.began(v.fields(cx).unwrap(), cx);
                v.on_event(Event::Ended(Outcome::Succeeded), cx);
                let jobs = v.jobs.read(cx);
                let [second, first] = jobs.runs() else {
                    panic!("{:?}", jobs.runs())
                };
                assert_eq!(first.job.as_deref(), Some(id.as_str()));
                assert_eq!(
                    first.outcome,
                    Outcome::Failed("fhir-pipes: HTTP 404".into())
                );
                assert_eq!((&second.job, second.server.as_str()), (&None, "Clinic"));
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn the_output_is_copied_whole_or_as_selected(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = ExportWindow::new(Path::new("/nonexistent"), window, cx);
                view.lines = vec!["Patient: 825 resources".into(), "No issues found.".into()];
                view
            });
            Root::new(view, window, cx)
        });
        let copied = |cx: &mut gpui_kit::App| cx.read_from_clipboard().and_then(|c| c.text());
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let button = window.find_by_label("Copy output").bounds().center();
            window.pointer_down(button, MouseButton::Left, cx);
            window.pointer_up(button, MouseButton::Left, cx);
            assert_eq!(
                copied(cx).as_deref(),
                Some("Patient: 825 resources\nNo issues found.")
            );

            // Drag over the first line only, then the usual shortcut.
            let line = window.within("output").find(("line", 0usize)).bounds();
            let (from, to) = (line.left() + px(1.), line.right() - px(1.));
            window.pointer_down(point(from, line.center().y), MouseButton::Left, cx);
            window.pointer_move(point(to, line.center().y), Some(MouseButton::Left), cx);
            window.pointer_up(point(to, line.center().y), MouseButton::Left, cx);
            window.press("secondary-c", cx);
            assert_eq!(copied(cx).as_deref(), Some("Patient: 825 resources"));
        })
        .unwrap();
    }
}
