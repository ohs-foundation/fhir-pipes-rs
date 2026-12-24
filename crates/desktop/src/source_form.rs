// ABOUTME: The form that adds, changes, tests and removes a saved external source.
// ABOUTME: It keeps the source's secret in the Keychain and the rest in the settings file.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, SharedString, Subscription, Task, Window, div, px,
};

use crate::process::{self, Event, Outcome, Run};
use crate::server_form::{forget_secret, position, secret_of};
use crate::servers::new_id;
use crate::sources::{Kind, SignIn, Source, Sources};
use crate::ui::{Message, body, follow, header, labelled, muted, on_enter, output_lines, page};

/// The form is finished: with the changed sources, or with nothing changed.
pub enum Done {
    /// With the id of the source.
    Saved(Sources, String),
    Removed(Sources, String),
    Cancelled,
}

pub struct SourceForm {
    sources: Sources,
    /// The source as it was saved; `None` for a new one.
    saved: Option<Source>,
    kind: Kind,
    id: String,
    name: Entity<InputState>,
    url: Entity<InputState>,
    tenant: Entity<InputState>,
    instance: Entity<InputState>,
    sign_in: Entity<SelectState<Vec<&'static str>>>,
    user: Entity<InputState>,
    secret: Entity<InputState>,
    /// Remove was clicked once.
    removing: bool,
    /// The Keychain is being read or written, or a connection tested.
    busy: bool,
    test: Option<Run>,
    lines: Vec<SharedString>,
    message: Message,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Done> for SourceForm {}

impl SourceForm {
    /// For `saved`, or for a new source of this kind.
    pub fn new(
        sources: Sources,
        saved: Option<Source>,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = saved.clone().unwrap_or_default();
        let address = match kind {
            Kind::Digit => "https://digit.example.org",
            _ => "https://dhis2.example.org",
        };
        let mut field = |value: &str, placeholder: &'static str, masked: bool| {
            let value = value.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let kept = if saved.is_some() {
            "Saved in the Keychain; leave empty to keep it"
        } else {
            ""
        };
        let name = field(&source.name, "Such as Sierra Leone", false);
        let url = field(&source.url, address, false);
        let tenant = field(&source.tenant, "Such as mz", false);
        let instance = field(&source.instance, "Made from the name if empty", false);
        let user = field(&source.user, "", false);
        let secret = field("", kept, true);
        let sign_in = cx.new(|cx| {
            let titles = SignIn::ALL.map(SignIn::title).to_vec();
            let row = position(&SignIn::ALL, source.sign_in);
            SelectState::new(titles, Some(IndexPath::default().row(row)), window, cx)
        });
        name.update(cx, |field, cx| field.focus(window, cx));
        let mut subscriptions = on_enter(
            &[&name, &url, &tenant, &instance, &user, &secret],
            window,
            cx,
            |this, _, cx| this.save(cx),
        );
        subscriptions.push(
            cx.subscribe(&sign_in, |_, _, _: &SelectEvent<Vec<&'static str>>, cx| {
                cx.notify()
            }),
        );
        SourceForm {
            sources,
            id: source_id(&saved),
            kind: saved.as_ref().map_or(kind, |s| s.kind),
            saved,
            name,
            url,
            tenant,
            instance,
            _subscriptions: subscriptions,
            sign_in,
            user,
            secret,
            removing: false,
            busy: false,
            test: None,
            lines: Vec::new(),
            message: Message::None,
        }
    }

    fn sign_in(&self, cx: &App) -> SignIn {
        let row = self.sign_in.read(cx).selected_index(cx);
        SignIn::ALL[row.map_or(0, |i| i.row)]
    }

    /// The checked source and the secret typed for it, or `None` when the
    /// saved one is kept.
    fn entered(&self, cx: &App) -> Result<(Source, Option<String>), String> {
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        let source = Source {
            id: self.id.clone(),
            kind: self.kind,
            name: text(&self.name),
            url: text(&self.url),
            tenant: text(&self.tenant),
            instance: text(&self.instance),
            sign_in: self.sign_in(cx),
            user: text(&self.user),
            ..self.saved.clone().unwrap_or_default()
        }
        .checked()?;
        if let Some(why) = self.sources.taken(&source) {
            return Err(why);
        }
        if !self.kind.is_server() {
            return Ok((source, None));
        }
        let secret = text(&self.secret).trim().to_string();
        if !secret.is_empty() {
            return Ok((source, Some(secret)));
        }
        // The saved secret is still the source's when the same account signs
        // in at the same address.
        let same = |s: &Source| {
            (s.sign_in, &s.user, &s.url, &s.tenant)
                == (source.sign_in, &source.user, &source.url, &source.tenant)
        };
        if self.saved.as_ref().is_some_and(same) {
            return Ok((source, None));
        }
        let label = source.sign_in.secret_label().to_lowercase();
        Err(format!("Enter the {label}."))
    }

    fn problem(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        // What an earlier run wrote is not about this problem.
        self.lines.clear();
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (source, secret) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        // The secret first: a source in the list always has one.
        let keychain = secret.map(|secret| {
            cx.write_credentials(&source.keychain_url(), source.account(), secret.as_bytes())
        });
        let mut sources = self.sources.clone();
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let kept = match keychain {
                Some(task) => task.await.map_err(|e| e.to_string()),
                None => Ok(()),
            };
            let id = source.id.clone();
            let saved = kept.and_then(|()| sources.save(source));
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => cx.emit(Done::Saved(sources, id)),
                Err(why) => this.problem(why, cx),
            });
        })
        .detach();
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        if !self.removing {
            self.removing = true;
            return cx.notify();
        }
        let Some(saved) = &self.saved else { return };
        let mut sources = self.sources.clone();
        if let Err(why) = sources.remove(&saved.id) {
            return self.problem(why, cx);
        }
        if saved.kind.is_server() {
            forget_secret(saved.keychain_url(), cx);
        }
        cx.emit(Done::Removed(sources, saved.id.clone()));
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let (source, secret) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        self.busy = true;
        self.lines.clear();
        self.message = Message::Info("Testing the connection…".into());
        cx.notify();
        let secret = match secret {
            Some(typed) => Task::ready(Ok(typed)),
            None => source_secret(&source, cx),
        };
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| {
                match secret.and_then(|secret| process::start(&source.try_it(&secret))) {
                    Ok((run, events)) => {
                        this.test = Some(run);
                        follow(events, cx, |this, event, _| this.on_event(event));
                    }
                    Err(why) => this.problem(why, cx),
                }
            });
        })
        .detach();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            // What it lists only shows that signing in worked.
            Event::Out(_) => {}
            Event::Err(line) => self.lines.push(line.into()),
            Event::Ended(outcome) => {
                self.busy = false;
                self.test = None;
                self.message = match outcome {
                    Outcome::Succeeded => Message::Good("The connection works.".into()),
                    _ => Message::Problem("The connection does not work.".into()),
                };
            }
        }
    }
}

fn source_id(saved: &Option<Source>) -> String {
    saved.as_ref().map_or_else(new_id, |s| s.id.clone())
}

/// The secret of `source` in the Keychain. macOS may ask the person for
/// permission.
pub fn source_secret(source: &Source, cx: &App) -> Task<Result<String, String>> {
    let read = cx.read_credentials(&source.keychain_url());
    cx.spawn(async move |_| {
        secret_of(read.await, "source").map(|secret| secret.unwrap_or_default())
    })
}

impl Render for SourceForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let sign_in = self.sign_in(cx);
        let fields = div()
            .v_flex()
            .flex_none()
            .max_w(px(560.))
            .gap(px(14.))
            .child(labelled("Name", Input::new(&self.name).disabled(busy)));
        let dhis2 = self.kind == Kind::Dhis2;
        let server = self.kind.is_server();
        let fields = if self.kind == Kind::Places {
            fields.child(muted(
                "For a country's administrative boundaries in a GeoJSON file, and its facilities, \
                 settlements or schools in a CSV file. They become Locations. You choose the files \
                 next.",
                cx,
            ))
        } else if !server {
            fields.child(muted(
                "For a system whose records are already in files, one NDJSON file for each type \
                 of record. You choose the files and the conversion next.",
                cx,
            ))
        } else {
            fields
                .child(labelled(
                    if dhis2 {
                        "DHIS2 address"
                    } else {
                        "DIGIT address"
                    },
                    Input::new(&self.url).disabled(busy),
                ))
                .when(!dhis2, |this| {
                    this.child(labelled("Tenant", Input::new(&self.tenant).disabled(busy)))
                })
                .when(dhis2, |this| {
                    this.child(labelled(
                        "Sign-in",
                        Select::new(&self.sign_in).disabled(busy),
                    ))
                })
                .when(sign_in == SignIn::Password, |this| {
                    this.child(labelled("Username", Input::new(&self.user).disabled(busy)))
                })
                .child(labelled(
                    sign_in.secret_label(),
                    Input::new(&self.secret).disabled(busy),
                ))
                .child(
                    div()
                        .v_flex()
                        .gap(px(5.))
                        .child(labelled(
                            "Short name",
                            Input::new(&self.instance).disabled(busy),
                        ))
                        .child(muted(
                            "It is part of the id of every resource. If you change it, the next \
                         import makes new resources and not new versions of the earlier ones.",
                            cx,
                        )),
                )
                .child(muted(
                    format!(
                        "Nothing is written to {}. An account that can only read is enough.",
                        self.kind.title()
                    ),
                    cx,
                ))
        };
        let title = match &self.saved {
            Some(saved) => format!("Edit {}", saved.name),
            None => format!("Add {}", self.kind.adds()),
        };
        let header = header(title, "", cx)
            .when(self.saved.is_some(), |this| {
                this.child(
                    Button::new("remove")
                        .when(self.removing, |this| this.danger())
                        .label(if self.removing {
                            "Remove this source"
                        } else {
                            "Remove"
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                )
            })
            .child(
                Button::new("cancel")
                    .label("Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Done::Cancelled))),
            )
            .when(server, |this| {
                this.child(
                    Button::new("test")
                        .label("Test connection")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
                )
            })
            .child(
                Button::new("save")
                    .primary()
                    .label("Save")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            );
        page().child(header).child(
            body()
                .id("source-form")
                .overflow_y_scroll()
                .children(self.message.line(cx))
                .when(!self.lines.is_empty(), |this| {
                    this.child(output_lines("test-line", &self.lines, cx).flex_none())
                })
                .child(fields),
        )
    }
}

#[cfg(test)]
impl SourceForm {
    pub fn problem_shown(&self) -> &str {
        self.message.problem()
    }

    pub fn press_enter(&self, cx: &mut Context<Self>) {
        self.name.update(cx, |_, cx| {
            cx.emit(gpui_kit::component::input::InputEvent::PressEnter {
                secondary: false,
                shift: false,
            })
        });
    }

    pub fn save_for_test(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    pub fn fill(
        &mut self,
        [name, url, user, secret]: [&'static str; 4],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (field, text) in [
            (&self.name, name),
            (&self.url, url),
            (&self.user, user),
            (&self.secret, secret),
        ] {
            field.update(cx, |field, cx| field.set_value(text, window, cx));
        }
    }
}
