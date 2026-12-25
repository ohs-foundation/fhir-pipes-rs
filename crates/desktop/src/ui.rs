// ABOUTME: What the app's pages are built from: header, body, badges, cards, list tables, labelled fields, messages.
// ABOUTME: Also the file dialogs, how a page follows a running fhir-pipes, and how paths and names are shown.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use async_channel::Receiver;
use gpui_kit::component::button::Button;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::{ActiveTheme as _, IconName, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AsyncApp, Context, Div, Entity, FocusHandle, FontWeight, Hsla, MouseButton,
    PathPromptOptions, Pixels, ScrollHandle, SharedString, Stateful, StyledText, Subscription,
    WeakEntity, Window, div, px, relative,
};

use crate::jobs::thousands;
use crate::process::Event;
use crate::servers::Server;

/// The space at the sides of a page.
pub const GUTTER: Pixels = px(18.);

/// A page: a header, then its body.
pub fn page() -> Div {
    div().v_flex().size_full()
}

/// The bar at the top of a page: its title, a note beside it, and the
/// page's buttons, added as children, at the right. It moves the window, as
/// a title bar does.
pub fn header(title: impl Into<SharedString>, note: impl Into<SharedString>, cx: &App) -> Div {
    bar(cx).child(heading(title)).child(
        drag_area("header-drag")
            .flex_1()
            .min_w_0()
            .h_full()
            .h_flex()
            .child(muted(note, cx).truncate()),
    )
}

/// The button that leaves a page inside another, for the one called `to`.
pub fn back(id: &'static str, to: &'static str) -> Button {
    Button::new(id)
        .icon(IconName::ChevronLeft)
        .label(to)
        .accessibility_label(format!("Back to {to}"))
}

/// The header of a page inside another, which [`back`] returns to.
pub fn header_under(
    back: impl IntoElement,
    title: impl Into<SharedString>,
    note: impl Into<SharedString>,
    cx: &App,
) -> Div {
    header_marked(back, title, None, note, cx)
}

/// As [`header_under`], with badges beside the title.
pub fn header_marked(
    back: impl IntoElement,
    title: impl Into<SharedString>,
    badges: impl IntoIterator<Item = Div>,
    note: impl Into<SharedString>,
    cx: &App,
) -> Div {
    bar(cx)
        .child(back)
        .child(heading(title))
        .children(badges)
        .child(
            drag_area("header-drag")
                .flex_1()
                .min_w_0()
                .h_full()
                .h_flex()
                .child(muted(note, cx).truncate()),
        )
}

fn bar(cx: &App) -> Div {
    div()
        .h_flex()
        .flex_none()
        .h(px(56.))
        .gap(px(12.))
        .px(GUTTER)
        .border_b_1()
        .border_color(cx.theme().border)
}

fn heading(title: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(17.))
        .font_semibold()
        .child(title.into())
}

/// An empty part of the window that moves it when dragged and, when clicked
/// twice, does what a title bar does.
pub fn drag_area(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 1 {
                window.start_window_move();
            }
        })
        .on_click(|event, window, _| {
            if event.click_count() == 2 {
                window.titlebar_double_click();
            }
        })
}

/// The part of a page under its header.
pub fn body() -> Div {
    div()
        .v_flex()
        .flex_1()
        .min_h(px(0.))
        .px(GUTTER)
        .py(px(16.))
        .gap(px(16.))
}

/// The title of a part of a page.
pub fn section(title: impl Into<SharedString>) -> Div {
    div().font_semibold().child(title.into())
}

/// Small text that says something about what is next to it.
pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// What a bulk export is, under the checkbox for one. `needs` is what the
/// server needs for it.
pub fn bulk_note(needs: &str, cx: &App) -> impl IntoElement + use<> {
    div().pl(px(24.)).child(muted(
        format!(
            "Asks the server for a Bulk Data $export. It writes files with the resources, which \
             are then downloaded, in place of many searches. {needs}"
        ),
        cx,
    ))
}

/// A bordered box with round corners. What is in it reaches its edges.
pub fn card(cx: &App) -> Div {
    div()
        .v_flex()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
        .overflow_hidden()
}

/// What a badge says about the thing it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Good,
    Warning,
    Problem,
}

impl Tone {
    /// The colours of its text and background.
    fn colors(self, cx: &App) -> (Hsla, Hsla) {
        let theme = cx.theme();
        let tinted = |color: Hsla| (color, color.opacity(0.1));
        match self {
            Tone::Plain => (theme.muted_foreground, theme.muted),
            Tone::Good => tinted(theme.success),
            Tone::Warning => tinted(theme.warning),
            Tone::Problem => tinted(theme.danger),
        }
    }
}

/// A word or two on a tinted background, such as `2 warnings`.
pub fn badge(text: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let (color, background) = tone.colors(cx);
    div()
        .flex_none()
        .px(px(7.))
        .py(px(2.))
        .rounded(px(4.))
        .text_size(px(12.))
        .font_medium()
        .text_color(color)
        .bg(background)
        .child(text.into())
}

/// A column of a list table: its title and its share of the width, of 1.
#[derive(Debug, Clone, Copy)]
pub struct Col {
    title: &'static str,
    share: f32,
    number: bool,
}

impl Col {
    pub const fn new(title: &'static str, share: f32) -> Self {
        Col {
            title,
            share,
            number: false,
        }
    }

    /// A column of numbers, which line up at the right.
    pub const fn number(title: &'static str, share: f32) -> Self {
        Col {
            title,
            share,
            number: true,
        }
    }
}

/// The row of column titles at the top of a list table, which goes in a
/// [`card`] with a [`list_row`] for each thing listed.
pub fn list_head(cols: &[Col], cx: &App) -> Div {
    let theme = cx.theme();
    let cells = cols.iter().map(|col| col.title.into_any_element());
    cells_in(cols, cells)
        .text_size(px(12.))
        .font_medium()
        .bg(theme.table_head)
        .text_color(theme.table_head_foreground)
}

/// A row of a list table, with a cell for each column.
pub fn list_row(cols: &[Col], cells: impl IntoIterator<Item = AnyElement>, cx: &App) -> Div {
    cells_in(cols, cells)
        .border_t_1()
        .border_color(cx.theme().table_row_border)
}

fn cells_in(cols: &[Col], cells: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .h_flex()
        .w_full()
        .children(cols.iter().zip(cells).map(|(col, cell)| {
            div()
                .w(relative(col.share))
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .when(col.number, |this| this.text_right())
                .child(cell)
        }))
}

/// What is said after Stop: a program ends its request first, and a second
/// stop makes it exit at once.
pub const STOPPING: &str = "Stopping… Press Stop again to stop at once.";

/// Enter in one of these fields does what the form's main button does.
pub fn on_enter<T: 'static>(
    fields: &[&Entity<InputState>],
    window: &Window,
    cx: &mut Context<T>,
    then: fn(&mut T, &mut Window, &mut Context<T>),
) -> Vec<Subscription> {
    let listen = |field: &&Entity<InputState>| {
        cx.subscribe_in(*field, window, move |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                then(this, window, cx)
            }
        })
    };
    fields.iter().map(listen).collect()
}

/// A field with its name above it.
pub fn labelled(label: &'static str, field: impl IntoElement) -> impl IntoElement {
    div()
        .v_flex()
        .gap(px(5.))
        .child(div().text_size(px(12.)).font_medium().child(label))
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
    /// Its text in its colour, or nothing when there is nothing to say.
    pub fn line(&self, cx: &App) -> Option<Div> {
        let theme = cx.theme();
        let (color, text) = match self {
            Message::None => return None,
            Message::Info(text) => (theme.foreground, text.clone()),
            Message::Good(text) => (theme.success, text.clone()),
            Message::Stopped(text) => (theme.warning, text.clone()),
            Message::Problem(text) => (theme.danger, text.clone()),
        };
        Some(div().min_w_0().text_color(color).child(text))
    }

    #[cfg(test)]
    pub fn problem(&self) -> &str {
        match self {
            Message::Problem(why) => why,
            _ => "",
        }
    }
}

/// The most lines of output that are drawn. Every one is laid out again each
/// time the page is, and a run can write a line for each resource.
const LINES: usize = 1_000;

/// A line of output that can be selected and copied.
fn output_line(id: &'static str, i: usize, line: &SharedString) -> AnyElement {
    Label::new(line.clone())
        .id((id, i))
        .selectable(true)
        .into_any_element()
}

/// The last lines of a run's output, under how many are left out.
pub fn last_lines(id: &'static str, lines: &[SharedString], cx: &App) -> Vec<AnyElement> {
    let left_out = lines.len().saturating_sub(LINES);
    let note = (left_out > 0).then(|| {
        let count = thousands(left_out as u64);
        muted(format!("{count} earlier lines are not shown"), cx).into_any_element()
    });
    let shown = lines.iter().enumerate().skip(left_out);
    note.into_iter()
        .chain(shown.map(|(i, line)| output_line(id, i, line)))
        .collect()
}

fn output_box(cx: &App) -> Div {
    div()
        .p_3()
        .rounded(cx.theme().radius_lg)
        .bg(cx.theme().muted)
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(12.))
}

/// A box with the last lines of a run's output.
pub fn output_lines(id: &'static str, lines: &[SharedString], cx: &App) -> Div {
    output_box(cx).children(last_lines(id, lines, cx))
}

/// A box with every line of a text.
pub fn all_lines(id: &'static str, lines: &[SharedString], cx: &App) -> Div {
    let lines = lines.iter().enumerate();
    output_box(cx).children(lines.map(|(i, line)| output_line(id, i, line)))
}

/// The output of a page's runs, in a box that scrolls to the newest line.
pub struct Output {
    /// Shared with the copy button, which reads them when it is pressed.
    lines: Rc<RefCell<Vec<SharedString>>>,
    scroll: ScrollHandle,
    /// Focused by a click in the output, so that Cmd-C reaches the window's
    /// copy of the selected text.
    focus: FocusHandle,
}

impl Output {
    pub fn new(cx: &App) -> Output {
        Output {
            lines: Rc::default(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn push(&mut self, line: String) {
        self.lines.borrow_mut().push(line.into());
        self.scroll.scroll_to_bottom();
    }

    pub fn clear(&mut self) {
        self.lines.borrow_mut().clear();
    }

    /// Copies every line of the output; part of it can be selected instead.
    pub fn copy_button(&self) -> Option<Clipboard> {
        if self.lines.borrow().is_empty() {
            return None;
        }
        let lines = self.lines.clone();
        let button = Clipboard::new("copy").label("Copy output");
        Some(button.value_fn(move |_, _| lines.borrow().join("\n").into()))
    }

    /// The box, when there is output.
    pub fn show(&self, id: &'static str, cx: &App) -> Option<Stateful<Div>> {
        let lines = self.lines.borrow();
        if lines.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let output = div()
            .id(id)
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .p_3()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .font_family(theme.mono_font_family.clone())
            .text_size(theme.mono_font_size)
            .children(last_lines("line", &lines, cx));
        Some(output)
    }
}

/// Asks for a file or folder and puts its path in `field`.
pub fn choose_path(field: &Entity<InputState>, directory: bool, window: &mut Window, cx: &mut App) {
    choose_into(field, !directory, directory, window, cx);
}

/// As `choose_path`, for what can be either.
pub fn choose_file_or_folder(field: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    choose_into(field, true, true, window, cx);
}

fn choose_into(
    field: &Entity<InputState>,
    files: bool,
    directories: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files,
        directories,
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

/// Asks for a folder and gives it to `take`.
pub fn choose_folder<T: 'static>(
    prompt: &'static str,
    window: &mut Window,
    cx: &mut Context<T>,
    take: impl FnOnce(&mut T, PathBuf, &mut Window, &mut Context<T>) + 'static,
) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    cx.spawn_in(window, async move |this, cx| {
        if let Ok(Ok(Some(paths))) = chosen.await
            && let Some(folder) = paths.into_iter().next()
        {
            let _ = this.update_in(cx, |this, window, cx| take(this, folder, window, cx));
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

/// Whether an editor and the panel for drafting do not fit side by side.
pub fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < px(1_200.)
}

/// Whichever of the two ends first; the other is dropped.
pub async fn first<T>(a: impl Future<Output = T>, b: impl Future<Output = T>) -> T {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    std::future::poll_fn(|cx| match a.as_mut().poll(cx) {
        std::task::Poll::Pending => b.as_mut().poll(cx),
        ready => ready,
    })
    .await
}

/// Draws the page again while something runs, for the time it shows. Never
/// ends by itself.
pub async fn tick<T: 'static, R>(this: WeakEntity<T>, mut cx: AsyncApp) -> R {
    loop {
        let pause = Duration::from_millis(100);
        cx.background_executor().timer(pause).await;
        if this.update(&mut cx, |_, cx| cx.notify()).is_err() {
            return std::future::pending().await;
        }
    }
}

/// The message with the names in it, which are in backticks, in bold.
pub fn named(message: &str) -> StyledText {
    let mut text = String::new();
    let mut names = Vec::new();
    for (i, part) in message.split('`').enumerate() {
        let start = text.len();
        text.push_str(part);
        if i % 2 == 1 {
            names.push((start..text.len(), FontWeight::SEMIBOLD.into()));
        }
    }
    StyledText::new(text).with_highlights(names)
}

/// A bar across the page.
pub fn strip(cx: &App) -> Div {
    div()
        .h_flex()
        .flex_none()
        .gap(px(10.))
        .px(GUTTER)
        .py(px(9.))
        .bg(cx.theme().muted)
        .border_b_1()
        .border_color(cx.theme().border)
}

/// A path with `~` for the home folder.
pub fn short(path: &Path) -> String {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// The names of the servers, for a list to choose from.
pub fn server_names(servers: &[Server]) -> Vec<SharedString> {
    servers.iter().map(|s| s.name.clone().into()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_long_output_is_cut_and_says_so(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let drawn = |n| last_lines("line", &vec!["a".into(); n], cx).len();
            assert_eq!([drawn(0), drawn(LINES)], [0, LINES]);
            // The note is one more.
            assert_eq!(drawn(LINES * 3), LINES + 1);
        });
    }
}
