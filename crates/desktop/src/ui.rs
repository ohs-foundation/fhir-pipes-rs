// ABOUTME: Pieces shared by the app's pages: labelled fields, messages, output lines, the folder dialog.
// ABOUTME: Also how a page follows the events of a running fhir-pipes.

use async_channel::Receiver;
use gpui_kit::component::input::InputState;
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, PathPromptOptions, SharedString, Window, div};

use crate::process::Event;

pub fn labelled(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .v_flex()
        .gap_1()
        .child(div().text_sm().child(label))
        .child(field)
}

/// One line that says how things stand.
#[derive(Default)]
pub enum Message {
    #[default]
    None,
    Info(SharedString),
    Good(SharedString),
    Stopped(SharedString),
    Problem(SharedString),
}

impl Message {
    pub fn line(&self, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, text) = match self {
            Message::None => (theme.foreground, SharedString::default()),
            Message::Info(text) => (theme.foreground, text.clone()),
            Message::Good(text) => (theme.success, text.clone()),
            Message::Stopped(text) => (theme.warning, text.clone()),
            Message::Problem(text) => (theme.danger, text.clone()),
        };
        div().min_w_0().text_color(color).child(text)
    }

    #[cfg(test)]
    pub fn problem(&self) -> &str {
        match self {
            Message::Problem(why) => why,
            _ => "",
        }
    }
}

/// Lines of output that can be selected and copied.
pub fn output_lines(id: &'static str, lines: &[SharedString], cx: &App) -> gpui_kit::Div {
    div()
        .p_3()
        .rounded(cx.theme().radius)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_sm()
        .children(
            lines
                .iter()
                .enumerate()
                .map(|(i, line)| Label::new(line.clone()).id((id, i)).selectable(true)),
        )
}

/// Asks for a file or folder and puts its path in `field`.
pub fn choose_path(field: &Entity<InputState>, directory: bool, window: &mut Window, cx: &mut App) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: !directory,
        directories: directory,
        multiple: false,
        prompt: Some("Choose".into()),
    });
    let field = field.downgrade();
    window
        .spawn(cx, async move |cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.first()
            {
                let path = path.display().to_string();
                let _ = field.update_in(cx, |field, window, cx| field.set_value(path, window, cx));
            }
        })
        .detach();
}

/// Gives each event of a run to `handle` until the page is gone.
pub fn follow<T: 'static>(
    events: Receiver<Event>,
    cx: &mut Context<T>,
    handle: impl Fn(&mut T, Event, &mut Context<T>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        while let Ok(event) = events.recv().await {
            let handled = this.update(cx, |this, cx| {
                handle(this, event, cx);
                cx.notify();
            });
            if handled.is_err() {
                break;
            }
        }
    })
    .detach();
}
