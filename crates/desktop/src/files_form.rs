// ABOUTME: The form that opens FHIR files from this Mac: it sorts them by resource type into a folder.
// ABOUTME: The folder is then like an export's, so tables can be made from it. Two pages open it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, PathPromptOptions, SharedString, Window, div, px};

use crate::jobs::precise_duration;
use crate::process::{self, Call, Event, Outcome, Run};
use crate::settings::typed_folder;
use crate::ui::{
    self, Message, back, body, choose_path, follow, header_under, labelled, muted, output_lines,
    page,
};

pub enum Done {
    /// The folder now has one NDJSON file per type.
    Opened(PathBuf),
    Cancelled,
}

/// The command that sorts `files` into `out`.
fn split(files: &[PathBuf], out: &Path) -> Call {
    let mut args: Vec<OsString> = vec!["split".into()];
    for file in files {
        args.push("--input".into());
        // A name with one of these characters would be taken as a pattern.
        args.push(glob_escaped(file));
    }
    args.push("--out".into());
    args.push(out.into());
    Call::new(args, Vec::new())
}

fn glob_escaped(path: &Path) -> OsString {
    let Some(text) = path.to_str() else {
        return path.into();
    };
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '*' | '?' | '[' => escaped.extend(['[', c, ']']),
            c => escaped.push(c),
        }
    }
    escaped.into()
}

pub struct FilesForm {
    /// The title of the page it returns to.
    back: &'static str,
    /// The label of the button that takes the sorted files there.
    take: &'static str,
    files: Vec<PathBuf>,
    out: Entity<InputState>,
    /// The run, and the folder it writes.
    running: Option<(Run, PathBuf)>,
    started: Instant,
    /// The folder of the last run, when it succeeded.
    opened: Option<PathBuf>,
    lines: Vec<SharedString>,
    message: Message,
}

impl EventEmitter<Done> for FilesForm {}

impl FilesForm {
    pub fn new(
        back: &'static str,
        take: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        FilesForm {
            back,
            take,
            files: Vec::new(),
            out: cx.new(|cx| {
                InputState::new(window, cx).placeholder("An empty folder for the sorted files")
            }),
            running: None,
            started: Instant::now(),
            opened: None,
            lines: Vec::new(),
            message: Message::None,
        }
    }

    /// Closes the form, unless files are being read.
    pub fn leave(&self, cx: &mut Context<Self>) {
        if self.running.is_none() {
            cx.emit(Done::Cancelled);
        }
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |this, cx| {
                    this.files = paths;
                    this.opened = None;
                    this.message = Message::None;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let out = typed_folder(&self.out.read(cx).value());
        self.lines.clear();
        self.opened = None;
        self.message = if self.files.is_empty() {
            Message::Problem("Choose the files to open.".into())
        } else if !out.is_absolute() {
            Message::Problem("Choose a folder for the sorted files.".into())
        } else {
            match process::start(&split(&self.files, &out)) {
                Ok((run, events)) => {
                    self.running = Some((run, out));
                    self.started = Instant::now();
                    follow(events, cx, |this, event, _| this.on_event(event));
                    Message::Info("Reading the files…".into())
                }
                Err(why) => Message::Problem(why.into()),
            }
        };
        cx.notify();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Out(line) | Event::Err(line) => self.lines.push(line.into()),
            Event::Ended(outcome) => {
                let Some((_, out)) = self.running.take() else {
                    return;
                };
                let took = precise_duration(self.started.elapsed());
                self.message = match outcome {
                    Outcome::Succeeded => {
                        self.opened = Some(out);
                        Message::Good(format!("Read in {took}").into())
                    }
                    Outcome::Stopped => Message::Stopped(format!("Stopped after {took}").into()),
                    Outcome::Failed(_) => Message::Problem("The files could not be read.".into()),
                };
            }
        }
    }
}

impl Render for FilesForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.running.is_some();
        let files = div()
            .v_flex()
            .gap_2()
            .children(
                self.files
                    .iter()
                    .map(|f| div().child(f.display().to_string())),
            )
            .child(
                div().h_flex().child(
                    Button::new("choose-local-files")
                        .label("Choose…")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                ),
            )
            .child(muted(
                "NDJSON files, Bundles and JSON resources, or folders of them. They are copied, \
                 not changed.",
                cx,
            ));
        let action = if busy {
            Button::new("stop-files")
                .danger()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some((run, _)) = &this.running {
                        run.stop();
                        this.message = Message::Info(ui::STOPPING.into());
                        cx.notify();
                    }
                }))
        } else if let Some(folder) = self.opened.clone() {
            Button::new("use-files")
                .primary()
                .label(self.take)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Done::Opened(folder.clone()))))
        } else {
            Button::new("open-files")
                .primary()
                .label("Open")
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        let back = back("cancel-files", self.back)
            .disabled(busy)
            .on_click(cx.listener(|this, _, _, cx| this.leave(cx)));
        let folder = div()
            .h_flex()
            .gap_2()
            .child(Input::new(&self.out).disabled(busy))
            .child(
                Button::new("choose-sorted")
                    .label("Choose…")
                    .disabled(busy)
                    .on_click(
                        cx.listener(|this, _, window, cx| choose_path(&this.out, true, window, cx)),
                    ),
            );
        let fields = div()
            .v_flex()
            .flex_none()
            .max_w(px(560.))
            .gap(px(14.))
            .child(labelled("Files", files))
            .child(labelled("Folder for the sorted files", folder));
        page()
            .child(header_under(back, "Open files", "", cx).child(action))
            .child(
                body()
                    .id("files-form")
                    .overflow_y_scroll()
                    .child(fields)
                    .children(self.message.line(cx))
                    .when(!self.lines.is_empty(), |this| {
                        this.child(output_lines("files-line", &self.lines, cx).flex_none())
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::tests::{collect, script};
    use gpui_kit::TestAppContext;

    #[test]
    fn a_name_is_not_taken_as_a_pattern() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(dir.path(), r#"echo "$*""#);
        let files = ["/in/a.json".into(), "/in/b [1].json".into()];
        let (_run, events) = split(&files, Path::new("/out")).start(&program).unwrap();
        assert_eq!(
            collect(&events).0,
            ["split --input /in/a.json --input /in/b [[]1].json --out /out"]
        );
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one.
    #[test]
    fn a_file_with_brackets_in_its_name_is_read() {
        let Some(program) = std::env::var_os("FHIR_PIPES_BIN") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("b [1].json");
        std::fs::write(&file, r#"{"resourceType":"Patient","id":"p1"}"#).unwrap();
        let out = dir.path().join("out");
        let (_run, events) = split(&[file], &out).start(Path::new(&program)).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded, "{lines:?}");
        assert!(out.join("Patient.ndjson").is_file());
    }

    #[gpui_kit::test]
    fn the_files_and_the_folder_are_needed(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window =
            cx.add_window(|window, cx| FilesForm::new("Tables", "Make tables", window, cx));
        window
            .update(cx, |form, _, cx| {
                form.start(cx);
                assert!(form.message.problem().contains("files to open"));
                form.files.push("/in/a.json".into());
                form.start(cx);
                assert!(form.message.problem().contains("folder"));
            })
            .unwrap();
    }
}
