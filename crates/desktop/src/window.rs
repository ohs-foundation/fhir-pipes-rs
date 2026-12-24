// ABOUTME: The export window: a form, Start and Stop, and the running export's output.
// ABOUTME: Everything it does to FHIR data goes through the subprocess in export.rs.

use std::path::Path;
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
    AnyElement, Context, Entity, FocusHandle, PathPromptOptions, ScrollHandle, SharedString,
    Window, div, px,
};

use crate::export::{self, Event, Export, Outcome, Run};
use crate::server_form::{Done, ServerForm, secret_of};
use crate::servers::{Server, Store};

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
    /// The Keychain is being read; macOS may be asking for permission.
    SigningIn,
    Running,
    Stopping,
    Ended(Outcome, u64),
}

pub struct ExportWindow {
    /// `None` when the settings file could not be read; it is then not
    /// written over.
    store: Option<Store>,
    server: Entity<SelectState<Vec<SharedString>>>,
    /// Shown in place of the export while a server is added or changed.
    form: Option<Entity<ServerForm>>,
    types: Entity<InputState>,
    out: Entity<InputState>,
    incremental: bool,
    run: Option<Run>,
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
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        ExportWindow {
            store,
            server,
            form: None,
            types: field("Patient, Encounter, Observation"),
            out: field("Folder for the NDJSON files"),
            incremental: false,
            run: None,
            status,
            lines: Vec::new(),
            log_scroll: ScrollHandle::new(),
            log_focus: cx.focus_handle(),
        }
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
                && let Some(path) = paths.first()
            {
                let path = path.display().to_string();
                let _ = this.update_in(cx, |this, window, cx| {
                    this.out
                        .update(cx, |out, cx| out.set_value(path, window, cx));
                });
            }
        })
        .detach();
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
        self.store = Some(store);
        self.status = Status::Idle;
    }

    /// Reads the selected server's secret, if it has one, then exports.
    fn start(&mut self, cx: &mut Context<Self>) {
        let export = match Export::from_fields(
            self.selected(cx),
            &self.types.read(cx).value(),
            &self.out.read(cx).value(),
            self.incremental,
        ) {
            Ok(export) => export,
            Err(missing) => {
                self.status = Status::Invalid(missing.into());
                return cx.notify();
            }
        };
        if !export.server.sign_in.has_secret() {
            return self.run(&export, None, cx);
        }
        let read = cx.read_credentials(&export.server.keychain_url());
        self.status = Status::SigningIn;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let secret = secret_of(read.await);
            let _ = this.update(cx, |this, cx| match secret {
                Ok(secret) => this.run(&export, secret.as_deref(), cx),
                Err(why) => {
                    this.status = Status::Invalid(why.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run(&mut self, export: &Export, secret: Option<&str>, cx: &mut Context<Self>) {
        let program = export::program();
        let (run, events) = match export.call(secret).start(&program) {
            Ok(started) => started,
            Err(e) => {
                self.status =
                    Status::Invalid(format!("Could not run {}: {e}", program.display()).into());
                return cx.notify();
            }
        };
        let started = Instant::now();
        self.run = Some(run);
        self.status = Status::Running;
        self.lines.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let updated = this.update(cx, |this, cx| {
                    match event {
                        Event::Line(line) => {
                            this.lines.push(line.into());
                            this.log_scroll.scroll_to_bottom();
                        }
                        Event::Ended(outcome) => {
                            this.status = Status::Ended(outcome, started.elapsed().as_secs());
                            this.run = None;
                        }
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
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
            Status::SigningIn => (theme.foreground, "Reading the Keychain…".into()),
            Status::Running => (theme.foreground, "Exporting…".into()),
            Status::Stopping => (theme.foreground, "Stopping…".into()),
            Status::Ended(Outcome::Succeeded, secs) => {
                (theme.success, format!("Finished in {secs} s").into())
            }
            Status::Ended(Outcome::Stopped, secs) => {
                (theme.warning, format!("Stopped after {secs} s").into())
            }
            Status::Ended(Outcome::Failed(why), _) => {
                (theme.danger, format!("Failed ({why})").into())
            }
        };
        div().text_color(color).child(text).into_any_element()
    }
}

fn names(store: &Store) -> Vec<SharedString> {
    store
        .servers
        .iter()
        .map(|s| s.name.clone().into())
        .collect()
}

pub fn labelled(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .v_flex()
        .gap_1()
        .child(div().text_sm().child(label))
        .child(field)
}

impl Render for ExportWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.form {
            Some(form) => form.clone().into_any_element(),
            None => self.export_page(cx),
        };
        let theme = cx.theme();
        div()
            .v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_xl().font_semibold().child("FHIR Pipes"))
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
                            .disabled(running || selected.is_none()),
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
                Input::new(&self.types).disabled(running),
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
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_folder(window, cx)),
                            ),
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
                    .child(self.status_line(cx))
                    .child(div().flex_1())
                    .children((!self.lines.is_empty()).then(|| self.copy_button(cx))),
            )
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
