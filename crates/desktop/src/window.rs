// ABOUTME: The export window: a form, Start and Stop, and the running export's output.
// ABOUTME: Everything it does to FHIR data goes through the subprocess in export.rs.

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, PathPromptOptions, ScrollHandle, SharedString,
    Window, div, px,
};

use crate::export::{self, Event, Export, Outcome, Run};

enum Status {
    Idle,
    Invalid(SharedString),
    Running,
    Stopping,
    Ended(Outcome, u64),
}

pub struct ExportWindow {
    server: Entity<InputState>,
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
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |placeholder: &'static str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        ExportWindow {
            server: field("https://example.org/fhir"),
            types: field("Patient, Encounter, Observation"),
            out: field("Folder for the NDJSON files"),
            incremental: false,
            run: None,
            status: Status::Idle,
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

    fn start(&mut self, cx: &mut Context<Self>) {
        let export = match Export::from_fields(
            &self.server.read(cx).value(),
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
        let program = export::program();
        let (run, events) = match export.start(&program) {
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

fn labelled(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .v_flex()
        .gap_1()
        .child(div().text_sm().child(label))
        .child(field)
}

impl Render for ExportWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.run.is_some();
        let button = if running {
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
                .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
        };
        div()
            .v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(labelled(
                "FHIR server",
                Input::new(&self.server).disabled(running),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{MouseButton, TestAppContext, point};

    #[gpui_kit::test]
    fn the_output_is_copied_whole_or_as_selected(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = ExportWindow::new(window, cx);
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
