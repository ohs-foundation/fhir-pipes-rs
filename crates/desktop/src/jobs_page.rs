// ABOUTME: The page that lists the saved jobs, with how each last ended, and the exports that were run.
// ABOUTME: It keeps their files; the export page runs the jobs.

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, EventEmitter, SharedString, Window, div};

use crate::jobs::{History, Job, Jobs, Record, local_time};
use crate::process::Outcome;
use crate::servers::Server;
use crate::ui::Message;

/// What a job's buttons ask of the export page.
pub enum Ask {
    Run(Job),
    Open(Job),
}

pub struct JobsPage {
    /// `Err` when a file could not be read; it is then not written over.
    jobs: Result<Jobs, String>,
    history: Result<History, String>,
    /// The id and name of each saved server.
    servers: Vec<(String, String)>,
    /// An export is running, so another cannot be started.
    busy: bool,
    /// The job whose Remove was clicked once.
    removing: Option<String>,
    message: Message,
}

impl EventEmitter<Ask> for JobsPage {}

impl JobsPage {
    pub fn new(settings: &Path) -> Self {
        JobsPage {
            jobs: Jobs::read(settings),
            history: History::read(settings),
            servers: Vec::new(),
            busy: false,
            removing: None,
            message: Message::None,
        }
    }

    pub fn set_servers(&mut self, servers: &[Server]) {
        self.servers = servers
            .iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }

    pub fn job(&self, id: &str) -> Option<&Job> {
        self.jobs.as_ref().ok()?.get(id)
    }

    /// Saves `job`. Its name is kept if it has the name of the job it
    /// replaces; the name of any other job is refused.
    pub fn save(&mut self, job: Job, cx: &mut Context<Self>) -> Result<(), String> {
        let jobs = self.jobs.as_mut().map_err(|why| why.clone())?;
        if let Some(other) = jobs.named(&job.name)
            && other.id != job.id
        {
            return Err(format!("There is already a job named {}.", other.name));
        }
        jobs.save(job)?;
        cx.notify();
        Ok(())
    }

    pub fn record(&mut self, run: Record, cx: &mut Context<Self>) -> Result<(), String> {
        cx.notify();
        match &mut self.history {
            Ok(history) => history.add(run),
            Err(why) => Err(why.clone()),
        }
    }

    #[cfg(test)]
    pub fn runs(&self) -> &[Record] {
        &self.history.as_ref().unwrap().runs
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.removing.as_deref() != Some(id) {
            self.removing = Some(id.to_string());
        } else if let Ok(jobs) = &mut self.jobs {
            self.removing = None;
            self.message = match jobs.remove(id) {
                Ok(()) => Message::None,
                Err(why) => Message::Problem(why.into()),
            };
        }
        cx.notify();
    }

    fn job_row(&self, job: &Job, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = |what: &str| SharedString::from(format!("{what}-{}", job.id));
        let server = self.servers.iter().find(|(id, _)| *id == job.server);
        let last = self.history.as_ref().ok().and_then(|h| h.last(&job.id));
        let theme = cx.theme();
        let removing = self.removing.as_deref() == Some(&job.id);
        let (run, open, remove) = (job.clone(), job.clone(), job.id.clone());
        div()
            .v_flex()
            .gap_1()
            .p_3()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_semibold()
                            .child(job.name.clone()),
                    )
                    .child(
                        Button::new(id("run"))
                            .primary()
                            .small()
                            .label("Run")
                            .disabled(self.busy || server.is_none())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Ask::Run(run.clone()));
                            })),
                    )
                    .child(
                        Button::new(id("open"))
                            .small()
                            .label("Open")
                            .disabled(self.busy)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(Ask::Open(open.clone()));
                            })),
                    )
                    .child(
                        Button::new(id("remove"))
                            .small()
                            .when(removing, |this| this.danger())
                            .label(if removing {
                                "Remove this job"
                            } else {
                                "Remove"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(&remove, cx))),
                    ),
            )
            .child(match server {
                Some((_, name)) => details(
                    name,
                    &job.types,
                    &job.out,
                    if job.incremental {
                        ", only what changed"
                    } else {
                        ""
                    },
                    cx,
                ),
                None => div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child("Its server was removed. Open the job and choose another."),
            })
            .child(match last {
                Some(run) => result(run, cx),
                None => div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Not run yet"),
            })
    }

    fn run_row(&self, run: &Record, cx: &Context<Self>) -> impl IntoElement + use<> {
        let name = match &run.job {
            Some(id) => match self.job(id) {
                Some(job) => job.name.clone(),
                None => "Removed job".into(),
            },
            None => "Not a saved job".into(),
        };
        div()
            .v_flex()
            .gap_1()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(name)
            .child(details(&run.server, &run.types, &run.out, "", cx))
            .child(result(run, cx))
    }
}

/// What an export downloads, and from and to where.
fn details(
    server: &str,
    types: &[String],
    out: &Path,
    note: &str,
    cx: &Context<JobsPage>,
) -> gpui_kit::Div {
    let types = types.join(", ");
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(format!("{types} from {server} to {}{note}", out.display()))
}

/// When a run started, how it ended, and what it counted.
fn result(run: &Record, cx: &Context<JobsPage>) -> gpui_kit::Div {
    let theme = cx.theme();
    let color = match run.outcome {
        Outcome::Succeeded => theme.success,
        Outcome::Stopped => theme.warning,
        Outcome::Failed(_) => theme.danger,
    };
    let counted = run.counted();
    div()
        .v_flex()
        .gap_1()
        .text_sm()
        .child(div().text_color(color).child(format!(
            "{}: {}",
            local_time(run.started),
            run.ending()
        )))
        .children((!counted.is_empty()).then_some(counted))
}

impl Render for JobsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let note = |text: &str| div().text_color(muted).child(text.to_string());
        let problem = |why: &String| div().text_color(danger).child(why.clone());
        div()
            .id("jobs")
            .v_flex()
            .size_full()
            .overflow_y_scroll()
            .gap_3()
            .child(div().text_lg().child("Saved jobs"))
            .when(!matches!(self.message, Message::None), |this| {
                this.child(self.message.line(cx))
            })
            .map(|this| match &self.jobs {
                Err(why) => this.child(problem(why)),
                Ok(jobs) if jobs.jobs.is_empty() => this.child(note(
                    "None yet. Fill in an export and choose “Save as job…” to run it again from here.",
                )),
                Ok(jobs) => this.children(jobs.jobs.iter().map(|job| self.job_row(job, cx))),
            })
            .child(div().pt_3().text_lg().child("Recent exports"))
            .map(|this| match &self.history {
                Err(why) => this.child(problem(why)),
                Ok(history) if history.runs.is_empty() => this.child(note("None yet.")),
                Ok(history) => {
                    this.children(history.runs.iter().map(|run| self.run_row(run, cx)))
                }
            })
    }
}
