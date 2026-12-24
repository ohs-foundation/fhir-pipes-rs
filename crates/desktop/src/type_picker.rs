// ABOUTME: The page that lists a server's resource types, with how many it has of each, to choose from.
// ABOUTME: The list is what `fhir-pipes check --list-types --json` prints.

use std::collections::BTreeSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, SharedString, Subscription, Window, div, px};
use serde::Deserialize;

use crate::export;
use crate::jobs::thousands;
use crate::process::{self, Event, Outcome, Run};
use crate::server_form::saved_secret;
use crate::servers::Server;
use crate::ui::{Message, body, card, follow, header_under, output_lines, page};

/// The page is finished.
pub enum Picked {
    Types(Vec<String>),
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Count {
    Waiting,
    /// The server did not say.
    Unknown,
    Known(u64),
}

struct Type {
    name: String,
    count: Count,
    /// The server says it has this type. One that was typed before the page
    /// was opened may not be.
    listed: bool,
}

/// A line of the command's output.
#[derive(Deserialize)]
#[serde(untagged)]
enum Listed {
    Types {
        types: Vec<String>,
    },
    Count {
        #[serde(rename = "type")]
        name: String,
        count: Option<u64>,
    },
}

pub struct TypePicker {
    server_name: SharedString,
    /// In alphabetical order.
    types: Vec<Type>,
    chosen: BTreeSet<String>,
    filter: Entity<InputState>,
    show_empty: bool,
    run: Option<Run>,
    message: Message,
    lines: Vec<SharedString>,
    _filter_changed: Subscription,
}

impl EventEmitter<Picked> for TypePicker {}

impl TypePicker {
    /// Lists the types of `server`, with `chosen` already chosen.
    pub fn new(
        server: Server,
        chosen: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find a type"));
        let secret = saved_secret(&server, cx);
        let server_name = server.name.clone().into();
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| {
                let started = secret.and_then(|secret| {
                    process::start(&export::list_types(&server, secret.as_deref()))
                });
                match started {
                    Ok((run, events)) => {
                        this.run = Some(run);
                        follow(events, cx, |this, event, _| this.on_event(event));
                    }
                    Err(why) => this.message = Message::Problem(why.into()),
                }
                cx.notify();
            });
        })
        .detach();
        let mut picker = TypePicker {
            server_name,
            types: Vec::new(),
            chosen: chosen.into_iter().collect(),
            _filter_changed: cx.observe(&filter, |_, _, cx| cx.notify()),
            filter,
            show_empty: false,
            run: None,
            message: Message::Info("Asking the server for its types…".into()),
            lines: Vec::new(),
        };
        picker.list(Vec::new());
        picker
    }

    /// Shows the server's types, and any chosen one that is not among them.
    fn list(&mut self, listed: Vec<String>) {
        let listed: BTreeSet<String> = listed.into_iter().collect();
        self.types = listed
            .union(&self.chosen)
            .map(|name| Type {
                name: name.clone(),
                count: Count::Waiting,
                listed: listed.contains(name),
            })
            .collect();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Out(line) => match serde_json::from_str(&line) {
                Ok(Listed::Types { types }) => {
                    self.list(types);
                    self.message = Message::Info("Counting…".into());
                }
                Ok(Listed::Count { name, count }) => {
                    if let Some(t) = self.types.iter_mut().find(|t| t.name == name) {
                        t.count = count.map_or(Count::Unknown, Count::Known);
                    }
                }
                Err(_) => self.lines.push(line.into()),
            },
            Event::Err(line) => self.lines.push(line.into()),
            Event::Ended(outcome) => {
                self.run = None;
                for t in &mut self.types {
                    if t.count == Count::Waiting {
                        t.count = Count::Unknown;
                    }
                }
                self.message = match outcome {
                    Outcome::Succeeded => Message::None,
                    _ if self.types.iter().any(|t| t.listed) => {
                        Message::Problem("Not every type could be counted.".into())
                    }
                    _ => Message::Problem("The server's types could not be listed.".into()),
                };
            }
        }
    }

    /// The types to show: those that match the filter and are not known to be
    /// empty, and whatever is chosen.
    fn shown(&self, filter: &str) -> Vec<&Type> {
        let filter = filter.trim().to_lowercase();
        self.types
            .iter()
            .filter(|t| t.name.to_lowercase().contains(&filter))
            .filter(|t| {
                self.show_empty || t.count != Count::Known(0) || self.chosen.contains(&t.name)
            })
            .collect()
    }

    /// Chooses every type that is shown, or none of them if all were chosen.
    fn choose_shown(&mut self, filter: &str) {
        let shown: Vec<String> = self.shown(filter).iter().map(|t| t.name.clone()).collect();
        if shown.iter().all(|name| self.chosen.contains(name)) {
            self.chosen.retain(|name| !shown.contains(name));
        } else {
            self.chosen.extend(shown);
        }
    }

    fn row(&self, t: &Type, first: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let count = match t.count {
            _ if !t.listed && self.types.iter().any(|t| t.listed) => {
                "not on this server's list".into()
            }
            Count::Waiting => "…".into(),
            Count::Unknown => "no count".into(),
            Count::Known(n) => thousands(n),
        };
        let name = t.name.clone();
        div()
            .h_flex()
            .flex_none()
            .justify_between()
            .px(px(12.))
            .py(px(6.))
            .when(!first, |this| {
                this.border_t_1().border_color(cx.theme().table_row_border)
            })
            .child(
                Checkbox::new(SharedString::from(format!("type-{name}")))
                    .label(name.clone())
                    .checked(self.chosen.contains(&name))
                    .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.chosen.insert(name.clone());
                        } else {
                            this.chosen.remove(&name);
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(count),
            )
    }
}

impl Render for TypePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value();
        let shown = self.shown(&filter);
        let all = !shown.is_empty() && shown.iter().all(|t| self.chosen.contains(&t.name));
        let choose_all = Button::new("choose-all")
            .label(if all { "Choose none" } else { "Choose all" })
            .disabled(shown.is_empty())
            .on_click(cx.listener(|this, _, _, cx| {
                let filter = this.filter.read(cx).value();
                this.choose_shown(&filter);
                cx.notify();
            }));
        let rows: Vec<_> = shown
            .into_iter()
            .enumerate()
            .map(|(i, t)| self.row(t, i == 0, cx))
            .collect();
        let empty = self
            .types
            .iter()
            .filter(|t| t.count == Count::Known(0))
            .count();
        let use_label = match self.chosen.len() {
            0 => "Use types".to_string(),
            1 => "Use 1 type".into(),
            n => format!("Use {n} types"),
        };
        let back = Button::new("cancel-types")
            .ghost()
            .label("Exports")
            .accessibility_label("Back to the export")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Picked::Cancelled)));
        let header = header_under(back, "Resource types", self.server_name.clone(), cx).child(
            Button::new("use-types")
                .primary()
                .label(use_label)
                .disabled(self.chosen.is_empty())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(Picked::Types(this.chosen.iter().cloned().collect()))
                })),
        );
        let filters = div()
            .h_flex()
            .flex_none()
            .gap_4()
            .child(div().w(px(280.)).child(Input::new(&self.filter)))
            .child(choose_all)
            .child(
                Checkbox::new("show-empty")
                    .label(if empty > 0 {
                        format!("Show the {empty} empty types")
                    } else {
                        "Show empty types".into()
                    })
                    .checked(self.show_empty)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        this.show_empty = *checked;
                        cx.notify();
                    })),
            )
            .children(self.message.line(cx));
        page().child(header).child(
            body()
                .child(filters)
                .when(!self.lines.is_empty(), |this| {
                    this.child(output_lines("type-line", &self.lines, cx).flex_none())
                })
                .child(
                    card(cx).max_w(px(720.)).min_h(px(0.)).child(
                        div()
                            .id("types")
                            .v_flex()
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .children(rows),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn types_are_listed_then_counted_and_empty_ones_hidden(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let server = Server {
                sign_in: crate::servers::SignIn::Token,
                ..Server::default()
            };
            // The test platform has no Keychain, so nothing is run.
            TypePicker::new(server, vec!["Basic".into(), "Mine".into()], window, cx)
        });
        cx.run_until_parked();
        window
            .update(cx, |picker, _, _| {
                assert!(picker.message.problem().contains("no secret"));
                let names = |picker: &TypePicker, filter: &str| {
                    let shown = picker.shown(filter);
                    let names: Vec<_> = shown.iter().map(|t| t.name.as_str()).collect();
                    names.join(" ")
                };
                assert_eq!(names(picker, ""), "Basic Mine");
                for line in [
                    r#"{"server":"HAPI","types":["Patient","Encounter","Basic","Account"]}"#,
                    r#"{"type":"Patient","count":881}"#,
                    r#"{"type":"Basic","count":0}"#,
                    r#"{"type":"Account","count":0}"#,
                    r#"{"type":"Encounter","count":null}"#,
                ] {
                    picker.on_event(Event::Out(line.into()));
                }
                // Basic is empty but chosen; Mine is not the server's.
                assert_eq!(names(picker, ""), "Basic Encounter Mine Patient");
                assert_eq!(names(picker, "pat"), "Patient");
                assert_eq!(picker.types.last().unwrap().count, Count::Known(881));
                assert!(!picker.types.iter().any(|t| t.name == "Mine" && t.listed));
                // Choosing all keeps to the filter, and leaves empty types.
                picker.choose_shown("pat");
                assert!(picker.chosen.contains("Patient") && !picker.chosen.contains("Encounter"));
                picker.choose_shown("");
                assert_eq!(picker.chosen.len(), 4);
                picker.choose_shown("pat");
                assert!(!picker.chosen.contains("Patient"));
                assert_eq!(picker.chosen.len(), 3);
                picker.show_empty = true;
                assert_eq!(names(picker, "a"), "Account Basic Patient");
                picker.on_event(Event::Ended(Outcome::Succeeded));
                assert!(picker.types.iter().all(|t| t.count != Count::Waiting));
            })
            .unwrap();
    }
}
