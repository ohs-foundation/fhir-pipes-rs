// ABOUTME: The page that lists the saved servers, and opens the form that adds or changes one.
// ABOUTME: It keeps the settings file of servers; other pages are told when it changes.

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, SharedString, Window, div};

use crate::server_form::{Done, ServerForm};
use crate::servers::{Server, Store};
use crate::ui::{Col, body, card, header, list_head, list_row, muted, page};

/// The form was closed.
pub enum ServersChanged {
    /// The servers are not what they were. `selected` is the id of the one
    /// that was added or changed.
    Saved { selected: Option<String> },
    /// Nothing was changed.
    Nothing,
}

pub struct ServersPage {
    /// `Err` when the settings file could not be read; it is then not
    /// written over.
    store: Result<Store, String>,
    /// Shown in place of the list while a server is added or changed.
    form: Option<Entity<ServerForm>>,
}

impl EventEmitter<ServersChanged> for ServersPage {}

const COLS: [Col; 5] = [
    Col::new("Name", 0.22),
    Col::new("Type", 0.18),
    Col::new("Address", 0.31),
    Col::new("Sign-in", 0.17),
    Col::new("", 0.12),
];

impl ServersPage {
    pub fn new(settings: &Path) -> Self {
        ServersPage {
            store: Store::read(settings),
            form: None,
        }
    }

    pub fn servers(&self) -> &[Server] {
        self.store.as_ref().map_or(&[], |s| &s.servers)
    }

    /// Opens the form for `saved`, or for a new server.
    pub fn open_form(
        &mut self,
        saved: Option<Server>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(store) = self.store.clone() else {
            return;
        };
        let form = cx.new(|cx| ServerForm::new(store, saved, window, cx));
        cx.subscribe(&form, |this, _, done: &Done, cx| {
            let changed = match done {
                Done::Saved(store, id) => {
                    this.store = Ok(store.clone());
                    ServersChanged::Saved {
                        selected: Some(id.clone()),
                    }
                }
                Done::Removed(store) => {
                    this.store = Ok(store.clone());
                    ServersChanged::Saved { selected: None }
                }
                Done::Cancelled => ServersChanged::Nothing,
            };
            this.form = None;
            cx.emit(changed);
            cx.notify();
        })
        .detach();
        self.form = Some(form);
        cx.notify();
    }

    #[cfg(test)]
    pub fn form(&self) -> Option<Entity<ServerForm>> {
        self.form.clone()
    }

    fn row(&self, server: &Server, cx: &Context<Self>) -> impl IntoElement + use<> {
        let opened = server.clone();
        list_row(
            &COLS,
            [
                div()
                    .font_semibold()
                    .child(server.name.clone())
                    .into_any_element(),
                server.kind.title().into_any_element(),
                div()
                    .truncate()
                    .child(server.url.clone())
                    .into_any_element(),
                server.sign_in.title().into_any_element(),
                Button::new(SharedString::from(format!("edit-{}", server.id)))
                    .small()
                    .label("Edit…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_form(Some(opened.clone()), window, cx)
                    }))
                    .into_any_element(),
            ],
            cx,
        )
    }
}

impl Render for ServersPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(form) = &self.form {
            return page().child(form.clone());
        }
        let list = match &self.store {
            Err(why) => div()
                .text_color(cx.theme().danger)
                .child(why.clone())
                .into_any_element(),
            Ok(store) if store.servers.is_empty() => muted(
                "None yet. Add the FHIR server you want to get data from.",
                cx,
            )
            .into_any_element(),
            Ok(store) => card(cx)
                .child(list_head(&COLS, cx))
                .children(store.servers.iter().map(|server| self.row(server, cx)))
                .into_any_element(),
        };
        page()
            .child(
                header("Servers", "The FHIR servers that data comes from", cx).child(
                    Button::new("add-server")
                        .primary()
                        .label("Add server…")
                        .disabled(self.store.is_err())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                        ),
                ),
            )
            .child(body().id("servers").overflow_y_scroll().child(list))
    }
}
