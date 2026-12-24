// ABOUTME: The first page: ways to begin with a server, with files, or with sample data.
// ABOUTME: Adds and removes the sample data. What is chosen is opened on the other pages.

use std::path::{Path, PathBuf};

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, Entity, EventEmitter, SharedString, Window, div, px};

use crate::files_form::{self, FilesForm};
use crate::jobs::Jobs;
use crate::sample;
use crate::servers::Store;
use crate::sources::Sources;
use crate::ui::{Message, body, card, header, muted, page, section};
use crate::view_editor::exports;
use crate::warehouses::Warehouses;

/// What this page leaves to others.
pub enum Ask {
    AddServer,
    /// To make tables from the resources in this folder.
    Tables(PathBuf),
    /// To open the sample's query and run it.
    SampleQuery,
}

pub struct StartPage {
    settings: PathBuf,
    /// Shown in place of the page while files are opened.
    files: Option<Entity<FilesForm>>,
    message: Message,
}

impl EventEmitter<Ask> for StartPage {}

/// Whether nothing was set up yet. The sample data does not count.
pub fn is_new(settings: &Path) -> bool {
    // A file that cannot be read has something in it.
    Store::read(settings).is_ok_and(|s| s.servers.is_empty())
        && Jobs::read(settings).is_ok_and(|j| j.jobs.is_empty())
        && Warehouses::read(settings).is_ok_and(|w| w.warehouses.is_empty())
        && Sources::read(settings).is_ok_and(|s| s.sources.is_empty())
        && exports(settings)
            .iter()
            .all(|(_, folder)| *folder == sample::folder(settings))
}

impl StartPage {
    pub fn new(settings: &Path) -> Self {
        StartPage {
            settings: settings.to_path_buf(),
            files: None,
            message: Message::None,
        }
    }

    fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = cx.new(|cx| FilesForm::new("Start", "Make tables", window, cx));
        cx.subscribe(&form, |this, _, done: &files_form::Done, cx| {
            this.files = None;
            if let files_form::Done::Opened(folder) = done {
                cx.emit(Ask::Tables(folder.clone()));
            }
            cx.notify();
        })
        .detach();
        self.files = Some(form);
        cx.notify();
    }

    fn try_sample(&mut self, cx: &mut Context<Self>) {
        self.message = match sample::add(&self.settings) {
            Ok(()) => {
                cx.emit(Ask::SampleQuery);
                Message::None
            }
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn remove_sample(&mut self, cx: &mut Context<Self>) {
        self.message = match sample::remove(&self.settings) {
            Ok(()) => Message::Good("The sample data was removed".into()),
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn sample_way(&self, cx: &Context<Self>) -> Div {
        let what = "60 invented patients of a clinic, with their visits, conditions, \
                    measurements, medications and vaccinations.";
        if !sample::is_there(&self.settings) {
            return way(
                "Try sample data",
                format!("{what} Opens a query about them. Nothing is downloaded."),
                [Button::new("try-sample")
                    .label("Try sample data")
                    .on_click(cx.listener(|this, _, _, cx| this.try_sample(cx)))],
                cx,
            );
        }
        let folder = sample::folder(&self.settings);
        way(
            "Sample data",
            format!("{what} Views, queries and tables can use it."),
            [
                Button::new("open-sample-query")
                    .label("Open the query")
                    .on_click(cx.listener(|this, _, _, cx| this.try_sample(cx))),
                Button::new("sample-tables")
                    .label("Make tables…")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Tables(folder.clone())))),
                Button::new("remove-sample")
                    .ghost()
                    .label("Remove")
                    .on_click(cx.listener(|this, _, _, cx| this.remove_sample(cx))),
            ],
            cx,
        )
    }
}

/// A way to begin: what it is for, and its buttons.
fn way(
    title: &'static str,
    about: impl Into<SharedString>,
    buttons: impl IntoIterator<Item = Button>,
    cx: &Context<StartPage>,
) -> Div {
    card(cx)
        .flex_none()
        .p(px(18.))
        .gap(px(8.))
        .child(section(title))
        .child(muted(about, cx))
        .child(div().h_flex().gap_2().pt(px(4.)).children(buttons))
}

impl Render for StartPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(files) = &self.files {
            return page().child(files.clone());
        }
        let server = way(
            "Connect to a FHIR server",
            "Save its address and sign-in, then export its resources.",
            [Button::new("start-add-server")
                .primary()
                .label("Add server…")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::AddServer)))],
            cx,
        );
        let files = way(
            "Open files",
            "NDJSON files, Bundles and JSON resources on this Mac, or folders of them. They are \
             copied, not changed.",
            [Button::new("start-open-files")
                .label("Open files…")
                .on_click(cx.listener(|this, _, window, cx| this.open_files(window, cx)))],
            cx,
        );
        page()
            .child(header("Start", "Choose where your FHIR data is", cx))
            .child(
                body().id("start").overflow_y_scroll().child(
                    div()
                        .v_flex()
                        .flex_none()
                        .max_w(px(720.))
                        .gap(px(14.))
                        .child(server)
                        .child(files)
                        .child(self.sample_way(cx))
                        .children(self.message.line(cx)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sample_is_as_good_as_new() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_new(dir.path()));
        sample::add(dir.path()).unwrap();
        assert!(is_new(dir.path()));
        std::fs::write(dir.path().join("servers.json"), "not JSON").unwrap();
        assert!(!is_new(dir.path()));
    }
}
