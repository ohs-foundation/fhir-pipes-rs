// ABOUTME: The page that exports resources from a server to files, and saves what was filled in as a job.
// ABOUTME: Everything it does to FHIR data goes through the fhir-pipes subprocess.

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, ScrollHandle, SharedString,
    Window, div, px,
};
use jiff::Timestamp;

use crate::export::{self, Export, Filter};
use crate::jobs::{Job, Record, duration};
use crate::jobs_page::JobsPage;
use crate::process::{self, Event, Outcome, Run};
use crate::progress::Progress;
use crate::server_form::saved_secret;
use crate::servers::{Server, new_id};
use crate::type_picker::{Picked, TypePicker};
use crate::ui::{self, body, choose_path, follow, header, labelled, muted, page};

/// What the page asks the window for.
pub enum Ask {
    /// To change this server, or to add one.
    Server(Option<Server>),
    /// To make tables from the export in this folder.
    Tables(PathBuf),
    /// To convert the export in this folder to OMOP tables.
    Omop(PathBuf),
}

enum Status {
    Idle,
    Invalid(SharedString),
    /// These types cannot be exported with the patients or group entered.
    NotOfPatients(Vec<String>),
    /// The fields were saved as a job.
    Saved(SharedString),
    /// The Keychain is being read; macOS may be asking for permission.
    SigningIn,
    Running,
    Stopping,
    /// With the seconds it took and its output folder.
    Ended(Outcome, u64, PathBuf),
}

/// The export that is running, for its record in the history.
struct Started {
    export: Export,
    /// The id and name of the saved job it is, if it is one.
    job: Option<(String, String)>,
    at: Timestamp,
    clock: Instant,
    progress: Progress,
    /// Why it failed, as far as its standard error has said.
    problem: Option<String>,
}

/// The fields that choose some of the resources of each type.
struct FilterFields {
    since: Entity<InputState>,
    until: Entity<InputState>,
    patients: Entity<InputState>,
    group: Entity<InputState>,
}

impl FilterFields {
    fn read(&self, cx: &App) -> Result<Filter, &'static str> {
        let typed = |field: &Entity<InputState>| field.read(cx).value();
        Filter::from_fields(
            &typed(&self.since),
            &typed(&self.until),
            &typed(&self.patients),
            &typed(&self.group),
        )
    }

    fn fill(&self, filter: &Filter, window: &mut Window, cx: &mut App) {
        let mut set = |field: &Entity<InputState>, text: String| {
            field.update(cx, |field, cx| field.set_value(text, window, cx));
        };
        set(&self.since, filter.since.clone().unwrap_or_default());
        set(&self.until, filter.until.clone().unwrap_or_default());
        set(&self.patients, filter.patients.join(", "));
        set(&self.group, filter.group.clone().unwrap_or_default());
    }

    fn view(&self, disabled: bool, cx: &App) -> impl IntoElement + use<> {
        let field = |label: &'static str, field: &Entity<InputState>| {
            div()
                .flex_1()
                .min_w_0()
                .child(labelled(label, Input::new(field).disabled(disabled)))
        };
        let row = || div().h_flex().items_start().gap_2();
        div()
            .v_flex()
            .gap(px(10.))
            .pl(px(24.))
            .child(
                row()
                    .child(field("Updated from", &self.since))
                    .child(field("Updated before", &self.until)),
            )
            .child(
                row()
                    .child(field("Patients", &self.patients))
                    .child(field("Or the patients in a Group", &self.group)),
            )
            .child(muted(
                "The dates are when the server last stored a resource, in UTC. \
                 Use a folder that does not have a complete export.",
                cx,
            ))
    }
}

pub struct ExportPage {
    servers: Vec<Server>,
    server: Entity<SelectState<Vec<SharedString>>>,
    /// Shown in place of the export while its resource types are chosen.
    picker: Option<Entity<TypePicker>>,
    types: Entity<InputState>,
    out: Entity<InputState>,
    incremental: bool,
    /// Whether `filter` is shown and used; `incremental` is then off.
    filtered: bool,
    filter: FilterFields,
    /// The id of the saved job the fields were filled from.
    job: Option<String>,
    /// Where a name is typed while the fields are saved as a job.
    job_name: Option<Entity<InputState>>,
    jobs: Entity<JobsPage>,
    run: Option<Run>,
    started: Option<Started>,
    /// The last export that ended, and when it began.
    last: Option<(Export, Timestamp)>,
    status: Status,
    lines: Vec<SharedString>,
    log_scroll: ScrollHandle,
    /// Focused by a click in the output, so that Cmd-C reaches the window's
    /// copy of the selected text.
    log_focus: FocusHandle,
}

impl EventEmitter<Ask> for ExportPage {}

impl ExportPage {
    pub fn new(
        servers: Vec<Server>,
        jobs: Entity<JobsPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let first = (!servers.is_empty()).then(IndexPath::default);
        let server = cx.new(|cx| SelectState::new(names(&servers), first, window, cx));
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        ExportPage {
            servers,
            server,
            picker: None,
            types: field("Patient, Encounter, Observation"),
            out: field("Folder for the NDJSON files"),
            incremental: false,
            filtered: false,
            filter: FilterFields {
                since: field("2026-01-01"),
                until: field("2026-02-01"),
                patients: field("Ids, such as 123, 456"),
                group: field("Its id"),
            },
            job: None,
            job_name: None,
            jobs,
            run: None,
            started: None,
            last: None,
            status: Status::Idle,
            lines: Vec::new(),
            log_scroll: ScrollHandle::new(),
            log_focus: cx.focus_handle(),
        }
    }

    fn selected(&self, cx: &Context<Self>) -> Option<&Server> {
        let row = self.server.read(cx).selected_index(cx)?.row;
        self.servers.get(row)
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

    /// Fills the fields from `job` and starts it.
    pub fn run_job(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        self.open_job(job, window, cx);
        self.start(cx);
    }

    /// Fills the fields from `job`.
    pub fn open_job(&mut self, job: &Job, window: &mut Window, cx: &mut Context<Self>) {
        let row = self
            .servers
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
        self.filtered = !job.filter.is_all();
        self.filter.fill(&job.filter, window, cx);
        self.job = Some(job.id.clone());
        self.job_name = None;
        self.status = Status::Idle;
        self.lines.clear();
        self.picker = None;
        cx.notify();
    }

    fn fields(&self, cx: &Context<Self>) -> Result<Export, &'static str> {
        let filter = if self.filtered {
            self.filter.read(cx)?
        } else {
            Filter::default()
        };
        Export::from_fields(
            self.selected(cx),
            &self.types.read(cx).value(),
            &self.out.read(cx).value(),
            self.incremental,
            filter,
        )
    }

    /// The export of the fields, or `None` once the page says why they make
    /// none.
    fn checked(&mut self, cx: &mut Context<Self>) -> Option<Export> {
        let status = match self.fields(cx) {
            Err(missing) => Status::Invalid(missing.into()),
            Ok(export) => match export.filter.does_not_fit(&export.types) {
                misfits if misfits.is_empty() => return Some(export),
                misfits => Status::NotOfPatients(misfits),
            },
        };
        self.status = status;
        cx.notify();
        None
    }

    /// Takes `types` out of the types to export.
    fn leave_out(&mut self, types: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let mut kept = export::split_types(&self.types.read(cx).value());
        kept.retain(|t| !types.contains(t));
        self.types
            .update(cx, |field, cx| field.set_value(kept.join(", "), window, cx));
        self.status = Status::Idle;
        cx.notify();
    }

    /// Asks for the name to save the fields under, once they are complete.
    fn name_job(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checked(cx).is_none() {
            return;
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
        // It ends with the field, which is dropped once the job is saved.
        ui::on_enter(&[&field], window, cx, |this, _, cx| this.save_job(cx))
            .into_iter()
            .for_each(|enter| enter.detach());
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
                // A job saved from the export that just ran was run once.
                let last = self.last.as_ref().filter(|(ended, _)| *ended == export);
                let started = last.map(|(_, started)| *started);
                self.jobs.update(cx, |jobs, cx| {
                    jobs.save(job.clone(), cx)?;
                    // The job is saved even if the history cannot be written.
                    let _ = started.map(|started| jobs.claim(started, &job, cx));
                    Ok::<(), String>(())
                })?;
                Ok(id)
            })
        };
        self.status = match saved {
            Ok(id) => {
                self.job = Some(id);
                self.job_name = None;
                Status::Saved(format!("Saved {name}. It is on the Jobs page.").into())
            }
            Err(why) => Status::Invalid(why.into()),
        };
        cx.notify();
    }

    /// Offers `servers`, with the one of `selected` selected, else the one
    /// that was, else the first.
    pub fn set_servers(
        &mut self,
        servers: Vec<Server>,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.selected(cx).map(|s| s.id.clone());
        let row = selected
            .or(before.as_deref())
            .and_then(|id| servers.iter().position(|s| s.id == id))
            .or((!servers.is_empty()).then_some(0))
            .map(|row| IndexPath::default().row(row));
        self.server.update(cx, |server, cx| {
            server.set_items(names(&servers), window, cx);
            server.set_selected_index(row, window, cx);
        });
        self.servers = servers;
        if !self.running() {
            self.status = Status::Idle;
        }
        cx.notify();
    }

    pub fn running(&self) -> bool {
        self.run.is_some() || matches!(self.status, Status::SigningIn)
    }

    /// Reads the selected server's secret, if it has one, then exports.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let Some(export) = self.checked(cx) else {
            return;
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
            progress: Progress::default(),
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
                    if started.progress.take(&line) {
                        return;
                    }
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
        self.last = Some((started.export.clone(), started.at));
        let outcome = match outcome {
            Outcome::Failed(why) => Outcome::Failed(why_failed(started.problem, why)),
            other => other,
        };
        let Export {
            server,
            types,
            out,
            filter,
            ..
        } = started.export;
        let (job, name) = started.job.unzip();
        let record = Record {
            job,
            name,
            server: server.name,
            types,
            // fhir-pipes records only complete types in the folder.
            counts: if filter.is_all() {
                export::counts(&out, started.at)
            } else {
                started.progress.counts()
            },
            filter: filter.note(),
            out: out.clone(),
            started: started.at,
            seconds,
            outcome: outcome.clone(),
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
            Status::NotOfPatients(types) => (theme.danger, not_of_patients(types).into()),
            Status::Saved(text) => (theme.success, text.clone()),
            Status::SigningIn => (theme.foreground, "Reading the Keychain…".into()),
            Status::Running => (theme.foreground, "Exporting…".into()),
            Status::Stopping => (theme.foreground, ui::STOPPING.into()),
            Status::Ended(Outcome::Succeeded, secs, _) => (
                theme.success,
                format!("Finished in {}", duration(*secs)).into(),
            ),
            Status::Ended(Outcome::Stopped, secs, _) => (
                theme.warning,
                format!("Stopped after {}", duration(*secs)).into(),
            ),
            Status::Ended(Outcome::Failed(why), secs, _) => (
                theme.danger,
                format!("Failed after {}: {why}", duration(*secs)).into(),
            ),
        };
        div()
            .min_w_0()
            .text_color(color)
            .child(text)
            .into_any_element()
    }
}

/// Why `types` cannot be exported with patients or a group entered.
fn not_of_patients(types: &[String]) -> String {
    let (belong, them) = match types {
        [_] => ("does not belong", "it"),
        _ => ("do not belong", "them"),
    };
    format!(
        "{} {belong} to a patient. Export {them} separately, without patients or a group.",
        listed(types)
    )
}

/// Such as `Location, Medication and Organization`.
fn listed(words: &[String]) -> String {
    match words {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => words.join(""),
    }
}

fn names(servers: &[Server]) -> Vec<SharedString> {
    servers.iter().map(|s| s.name.clone().into()).collect()
}

/// How fhir-pipes and its DHIS2 connector begin the message they end with.
const ENDED_BY: [&str; 2] = ["fhir-pipes: ", "fhir-pipes-dhis2: "];

/// Keeps the line of standard error that best says why a run failed: the
/// first line of the program's own message, else the last line.
pub fn note_problem(problem: &mut Option<String>, line: &str) {
    let ends = |line: &str| ENDED_BY.iter().any(|name| line.starts_with(name));
    if !line.trim().is_empty() && (!problem.as_deref().is_some_and(ends) || ends(line)) {
        // A server's answer can follow on the lines below, as JSON.
        *problem = Some(line.trim_end_matches([' ', ':', '{']).to_string());
    }
}

/// Why a run failed: the program's own message, or how it ended without one.
pub fn why_failed(problem: Option<String>, ended: String) -> String {
    let Some(problem) = problem else {
        return ended;
    };
    let told = ENDED_BY.iter().find_map(|name| problem.strip_prefix(name));
    told.map_or(problem.clone(), str::to_string)
}

fn job_of(export: &Export, id: String, name: String) -> Job {
    Job {
        id,
        name,
        server: export.server.id.clone(),
        types: export.types.clone(),
        out: export.out.clone(),
        incremental: export.incremental,
        filter: export.filter.clone(),
    }
}

impl Render for ExportPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The type picker takes the page until it is closed.
        if let Some(picker) = &self.picker {
            return page().child(picker.clone());
        }
        let running = self.running();
        let selected = self.selected(cx).cloned();
        let exported = match &self.status {
            Status::Ended(Outcome::Succeeded, _, out) => Some(out.clone()),
            _ => None,
        };
        let misfits = match &self.status {
            Status::NotOfPatients(types) => Some(types.clone()),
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
                        if let Some(started) = &mut this.started {
                            started.progress.stop();
                        }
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
        let header = header("Exports", "Get resources from a server as NDJSON files", cx)
            .when(!running && self.job_name.is_none(), |this| {
                this.child(
                    Button::new("name-job")
                        .label("Save as job…")
                        .on_click(cx.listener(|this, _, window, cx| this.name_job(window, cx))),
                )
            })
            .child(button);
        let fields =
            div()
                .v_flex()
                .flex_none()
                .gap(px(14.))
                .max_w(px(720.))
                .child(labelled(
                    "Server",
                    div()
                        .h_flex()
                        .gap_2()
                        .child(
                            Select::new(&self.server)
                                .placeholder("No servers yet")
                                .disabled(running || self.servers.is_empty()),
                        )
                        .children(selected.map(|server| {
                            Button::new("edit-server")
                                .label("Edit…")
                                .disabled(running)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(Ask::Server(Some(server.clone())));
                                }))
                        }))
                        .child(
                            Button::new("add-server")
                                .label("Add server…")
                                .disabled(running)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Server(None)))),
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
                            this.filtered &= !checked;
                            cx.notify();
                        })),
                )
                .child(
                    Checkbox::new("filtered")
                        .label("Only some dates, patients or a group")
                        .checked(self.filtered)
                        .disabled(running)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            this.filtered = *checked;
                            this.incremental &= !checked;
                            cx.notify();
                        })),
                )
                .children(self.filtered.then(|| self.filter.view(running, cx)))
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
                            .child(Button::new("cancel-job").label("Cancel").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.job_name = None;
                                    this.status = Status::Idle;
                                    cx.notify();
                                }),
                            )),
                    )
                }));
        let ending = div()
            .h_flex()
            .flex_none()
            .gap_3()
            .child(self.status_line(cx))
            .children(misfits.map(|types| {
                Button::new("leave-out")
                    .label(format!("Leave out {}", listed(&types)))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.leave_out(&types, window, cx)),
                    )
            }))
            .child(div().flex_1())
            .children(exported.clone().map(|out| {
                Button::new("show-export")
                    .label("Show in Finder")
                    .on_click(move |_, _, cx| cx.open_with_system(&out))
            }))
            .children(exported.clone().map(|out| {
                Button::new("to-omop")
                    .label("Convert to OMOP…")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Omop(out.clone()))))
            }))
            .children(exported.map(|out| {
                Button::new("make-tables")
                    .label("Make tables…")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Tables(out.clone()))))
            }))
            .children((!self.lines.is_empty()).then(|| self.copy_button(cx)));
        let bars = self
            .started
            .as_ref()
            .and_then(|s| s.progress.bars("export-progress", cx));
        let output = div()
            .id("output")
            .flex_1()
            .min_h(px(0.))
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
                .child(fields)
                .child(ending)
                .children(bars)
                .when(!self.lines.is_empty(), |this| this.child(output)),
        )
    }
}

#[cfg(test)]
impl ExportPage {
    pub fn server_name(&self, cx: &Context<Self>) -> Option<String> {
        self.selected(cx).map(|s| s.name.clone())
    }

    pub fn fill(
        &mut self,
        types: &'static str,
        out: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.types
            .update(cx, |field, cx| field.set_value(types, window, cx));
        self.out
            .update(cx, |field, cx| field.set_value(out, window, cx));
    }

    /// Why nothing was started.
    pub fn problem_shown(&self) -> &str {
        match &self.status {
            Status::Invalid(why) => why,
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{MouseButton, TestAppContext, point};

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
        cx.update(gpui_kit::init);
        let jobs = cx.new(|_| JobsPage::new(dir.path()));
        let window = cx.add_window(|window, cx| ExportPage::new(vec![clinic], jobs, window, cx));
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
                let mut some = job.clone();
                some.filter = Filter::from_fields("2026-01-01", "", "p1, p2", "").unwrap();
                v.open_job(&some, window, cx);
                assert_eq!(v.fields(cx).unwrap().filter, some.filter);
                // Types that are not of patients are named, and can be left out.
                v.types
                    .update(cx, |f, cx| f.set_value("Organization, Patient", window, cx));
                v.name_job(window, cx);
                let Status::NotOfPatients(types) = &v.status else {
                    panic!("nothing was said about Organization")
                };
                assert_eq!(types, &["Organization"]);
                assert!(v.job_name.is_none());
                v.leave_out(&types.clone(), window, cx);
                assert_eq!(v.types.read(cx).value(), "Patient");
                v.open_job(&job, window, cx);
                assert!(v.fields(cx).unwrap().filter.is_all());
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
                // A job saved from that export has its run.
                v.job = None;
                v.name_job(window, cx);
                let name = v.job_name.clone().unwrap();
                name.update(cx, |f, cx| f.set_value("Others", window, cx));
                v.save_job(cx);
                let others = v.job.clone();
                assert!(others.is_some() && others.as_deref() != Some(&id));
                let jobs = v.jobs.read(cx);
                let [second, first] = jobs.runs() else {
                    panic!("{:?}", jobs.runs())
                };
                assert_eq!(first.job.as_deref(), Some(id.as_str()));
                assert_eq!(first.outcome, Outcome::Failed("HTTP 404".into()));
                assert_eq!((&second.job, second.server.as_str()), (&others, "Clinic"));
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn the_output_is_copied_whole_or_as_selected(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                let jobs = cx.new(|_| JobsPage::new(Path::new("/nonexistent")));
                let mut view = ExportPage::new(Vec::new(), jobs, window, cx);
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
