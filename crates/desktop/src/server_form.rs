// ABOUTME: The form that adds, changes, tests and removes a saved server.
// ABOUTME: It keeps the server's secret in the Keychain and the rest in the settings file.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, PathPromptOptions, SharedString, Subscription, Window, div, px,
};

use crate::export::{self, Event, Outcome, Run};
use crate::servers::{Kind, Server, SignIn, Store, new_id};
use crate::window::labelled;

type Choice = SelectState<Vec<&'static str>>;

/// The form is finished: with the changed servers and the id to select, or
/// with nothing changed.
pub enum Done {
    Saved(Store, String),
    Removed(Store),
    Cancelled,
}

enum Message {
    None,
    Info(SharedString),
    Good(SharedString),
    Problem(SharedString),
}

pub struct ServerForm {
    store: Store,
    /// The server as it was saved; `None` for a new one.
    saved: Option<Server>,
    id: String,
    kind: Entity<Choice>,
    sign_in: Entity<Choice>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    account: Entity<InputState>,
    secret: Entity<InputState>,
    token_url: Entity<InputState>,
    scope: Entity<InputState>,
    key_file: Entity<InputState>,
    key_id: Entity<InputState>,
    token_basic: bool,
    /// Remove was clicked once.
    removing: bool,
    /// The Keychain is being read or written, or a connection tested.
    busy: bool,
    test: Option<Run>,
    lines: Vec<SharedString>,
    message: Message,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Done> for ServerForm {}

impl ServerForm {
    pub fn new(
        store: Store,
        saved: Option<Server>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = saved.clone().unwrap_or_default();
        let mut field = |value: &str, placeholder: &'static str, masked: bool| {
            let value = value.to_string();
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let kept = if server.sign_in.has_secret() {
            "Saved in the Keychain; leave empty to keep it"
        } else {
            ""
        };
        let name = field(&server.name, "Such as Production", false);
        let url = field(&server.url, server.kind.url_example(), false);
        let account = field(&server.account, "", false);
        let secret = field("", kept, true);
        let token_url = field(&server.token_url, "https://example.org/oauth2/token", false);
        let scope = field(&server.scope, "Optional, such as system/*.read", false);
        let key_file = field(&server.key_file, "", false);
        let key_id = field(&server.key_id, "", false);
        let mut choice = |titles: Vec<&'static str>, row: usize| {
            cx.new(|cx| SelectState::new(titles, Some(IndexPath::default().row(row)), window, cx))
        };
        let kind = choice(
            Kind::ALL.iter().map(|k| k.title()).collect(),
            position(&Kind::ALL, server.kind),
        );
        let methods = Kind::Generic.sign_ins();
        let sign_in = choice(
            methods.iter().map(|m| m.title()).collect(),
            position(methods, server.sign_in),
        );
        let subscriptions = vec![
            cx.subscribe_in(
                &kind,
                window,
                |this, _, _: &SelectEvent<Vec<&'static str>>, window, cx| {
                    let example = this.kind(cx).url_example();
                    this.url
                        .update(cx, |url, cx| url.set_placeholder(example, window, cx));
                    cx.notify();
                },
            ),
            cx.subscribe(&sign_in, |_, _, _: &SelectEvent<Vec<&'static str>>, cx| {
                cx.notify()
            }),
        ];
        ServerForm {
            store,
            id: saved.as_ref().map_or_else(new_id, |s| s.id.clone()),
            saved,
            kind,
            sign_in,
            name,
            url,
            account,
            secret,
            token_url,
            scope,
            key_file,
            key_id,
            token_basic: server.token_basic,
            removing: false,
            busy: false,
            test: None,
            lines: Vec::new(),
            message: Message::None,
            _subscriptions: subscriptions,
        }
    }

    fn kind(&self, cx: &Context<Self>) -> Kind {
        let row = self.kind.read(cx).selected_index(cx).map_or(0, |i| i.row);
        Kind::ALL[row]
    }

    /// The server as the form has it, not yet checked.
    fn server(&self, cx: &Context<Self>) -> Server {
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        let kind = self.kind(cx);
        let sign_in = match kind.sign_ins() {
            [only] => *only,
            several => {
                let row = self
                    .sign_in
                    .read(cx)
                    .selected_index(cx)
                    .map_or(0, |i| i.row);
                several[row]
            }
        };
        Server {
            id: self.id.clone(),
            name: text(&self.name),
            kind,
            url: text(&self.url),
            sign_in,
            account: text(&self.account),
            token_url: text(&self.token_url),
            token_basic: self.token_basic,
            scope: text(&self.scope),
            key_file: text(&self.key_file),
            key_id: text(&self.key_id),
        }
    }

    /// The checked server and the secret typed for it. The secret is `None`
    /// when there is none to type, or the saved one is kept.
    fn entered(&self, cx: &Context<Self>) -> Result<(Server, Option<String>), String> {
        let server = self.server(cx).checked()?;
        if self.store.name_is_taken(&server) {
            return Err(format!("There is already a server named {}.", server.name));
        }
        let Some(label) = server.secret_label() else {
            return Ok((server, None));
        };
        let secret = self.secret.read(cx).value().trim().to_string();
        if !secret.is_empty() {
            return Ok((server, Some(secret)));
        }
        if self.keeps_secret(&server) {
            return Ok((server, None));
        }
        Err(format!("Enter the {}.", label.to_lowercase()))
    }

    /// The saved secret still belongs to the server: it is the same account
    /// signing in the same way.
    fn keeps_secret(&self, server: &Server) -> bool {
        self.saved.as_ref().is_some_and(|s| {
            s.sign_in == server.sign_in && s.kind == server.kind && s.account == server.account
        })
    }

    fn problem(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.busy = false;
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (server, secret) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        let store = self.store.with(server.clone());
        let url = server.keychain_url();
        let had_secret = self.saved.as_ref().is_some_and(|s| s.sign_in.has_secret());
        // The secret first: a server in the list always has one.
        let keychain = match &secret {
            Some(secret) => {
                Some(cx.write_credentials(&url, account_name(&server), secret.as_bytes()))
            }
            None if had_secret && !server.sign_in.has_secret() => Some(cx.delete_credentials(&url)),
            None => None,
        };
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let kept = match keychain {
                Some(task) => task.await.map_err(|e| e.to_string()),
                None => Ok(()),
            };
            let saved = kept.and_then(|()| store.write());
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => cx.emit(Done::Saved(store, server.id)),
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
        let store = self.store.without(&saved.id);
        if let Err(why) = store.write() {
            return self.problem(why, cx);
        }
        if saved.sign_in.has_secret() {
            cx.delete_credentials(&saved.keychain_url()).detach();
        }
        cx.emit(Done::Removed(store));
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let (server, secret) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        self.busy = true;
        self.lines.clear();
        self.message = Message::Info("Testing the connection…".into());
        cx.notify();
        let saved = (secret.is_none() && server.sign_in.has_secret())
            .then(|| cx.read_credentials(&server.keychain_url()));
        cx.spawn(async move |this, cx| {
            let secret = match saved {
                Some(read) => secret_of(read.await),
                None => Ok(secret),
            };
            let started = this.update(cx, |this, cx| {
                let started = secret.and_then(|secret| {
                    let program = export::program();
                    export::check(&server, secret.as_deref())
                        .start(&program)
                        .map_err(|e| format!("Could not run {}: {e}", program.display()))
                });
                match started {
                    Ok((run, events)) => {
                        this.test = Some(run);
                        Some(events)
                    }
                    Err(why) => {
                        this.problem(why, cx);
                        None
                    }
                }
            });
            let Ok(Some(events)) = started else { return };
            while let Ok(event) = events.recv().await {
                let updated = this.update(cx, |this, cx| {
                    match event {
                        Event::Line(line) => this.lines.push(line.into()),
                        Event::Ended(outcome) => {
                            this.busy = false;
                            this.test = None;
                            this.message = match outcome {
                                Outcome::Succeeded => Message::Good("The connection works.".into()),
                                _ => Message::Problem("The connection does not work.".into()),
                            };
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

    fn choose_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.first()
            {
                let path = path.display().to_string();
                let _ = this.update_in(cx, |this, window, cx| {
                    this.key_file
                        .update(cx, |field, cx| field.set_value(path, window, cx));
                });
            }
        })
        .detach();
    }

    fn key_file_field(&self, label: &'static str, cx: &Context<Self>) -> impl IntoElement + use<> {
        labelled(
            label,
            div()
                .h_flex()
                .gap_2()
                .child(Input::new(&self.key_file).disabled(self.busy))
                .child(
                    Button::new("choose-key")
                        .label("Choose…")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.choose_key(window, cx))),
                ),
        )
    }

    fn message_line(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (color, text) = match &self.message {
            Message::None => (theme.foreground, SharedString::default()),
            Message::Info(text) => (theme.foreground, text.clone()),
            Message::Good(text) => (theme.success, text.clone()),
            Message::Problem(text) => (theme.danger, text.clone()),
        };
        div().text_color(color).child(text)
    }
}

#[cfg(test)]
impl ServerForm {
    pub fn problem_shown(&self) -> &str {
        match &self.message {
            Message::Problem(why) => why,
            _ => "",
        }
    }

    /// Enters a server that signs in with a token.
    pub fn fill(
        &mut self,
        name: &'static str,
        url: &'static str,
        token: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (field, text) in [(&self.name, name), (&self.url, url), (&self.secret, token)] {
            field.update(cx, |field, cx| field.set_value(text, window, cx));
        }
        let row = position(Kind::Generic.sign_ins(), SignIn::Token);
        self.sign_in.update(cx, |sign_in, cx| {
            sign_in.set_selected_index(Some(IndexPath::default().row(row)), window, cx)
        });
        cx.notify();
    }
}

/// The secret a Keychain read found.
pub fn secret_of(
    read: Result<Option<(String, Vec<u8>)>, impl std::fmt::Display>,
) -> Result<Option<String>, String> {
    match read {
        Ok(Some((_, secret))) => String::from_utf8(secret)
            .map(Some)
            .map_err(|_| "The secret in the Keychain is not text.".into()),
        Ok(None) => Err(
            "The Keychain has no secret for this server. Edit the server and enter it again."
                .into(),
        ),
        Err(e) => Err(format!("Could not read the Keychain: {e}")),
    }
}

/// The account name the Keychain shows; a token has none, so the server's.
fn account_name(server: &Server) -> &str {
    if server.account.is_empty() {
        &server.name
    } else {
        &server.account
    }
}

fn position<T: PartialEq>(all: &[T], one: T) -> usize {
    all.iter().position(|x| *x == one).unwrap_or(0)
}

impl Render for ServerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server(cx);
        let busy = self.busy;
        let url_label = match server.kind {
            Kind::Google => "FHIR store path or URL",
            _ => "FHIR base URL",
        };
        let fields = div()
            .id("server-fields")
            .v_flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            // Room for the focus ring, which the scroll area would cut off.
            .mx(px(-4.))
            .px_1()
            .gap_4()
            .child(labelled("Name", Input::new(&self.name).disabled(busy)))
            .child(labelled("Type", Select::new(&self.kind).disabled(busy)))
            .child(labelled(url_label, Input::new(&self.url).disabled(busy)))
            .when(server.kind.sign_ins().len() > 1, |this| {
                this.child(labelled(
                    "Sign-in",
                    Select::new(&self.sign_in).disabled(busy),
                ))
            })
            .children(
                server
                    .account_label()
                    .map(|label| labelled(label, Input::new(&self.account).disabled(busy))),
            )
            .children(
                server
                    .secret_label()
                    .map(|label| labelled(label, Input::new(&self.secret).disabled(busy))),
            )
            .when(server.sign_in == SignIn::ClientKey, |this| {
                this.child(self.key_file_field("Private key file (PEM)", cx))
                    .child(labelled("Key ID", Input::new(&self.key_id).disabled(busy)))
            })
            .when(server.asks_token_url(), |this| {
                this.child(labelled(
                    "Token URL",
                    Input::new(&self.token_url).disabled(busy),
                ))
                .child(labelled("Scope", Input::new(&self.scope).disabled(busy)))
            })
            .when(
                server.asks_token_url() && server.sign_in == SignIn::ClientSecret,
                |this| {
                    this.child(
                        Checkbox::new("token-basic")
                            .label("Send the client ID and secret in a Basic header")
                            .checked(self.token_basic)
                            .disabled(busy)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                this.token_basic = *checked;
                                cx.notify();
                            })),
                    )
                },
            )
            .when(server.sign_in == SignIn::Google, |this| {
                this.child(self.key_file_field("Key file (optional)", cx))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                "Without a key file, the account signed in with \
                                 gcloud auth application-default login is used.",
                            ),
                    )
            });
        div()
            .v_flex()
            .size_full()
            .gap_4()
            .child(div().text_lg().child(match &self.saved {
                Some(saved) => format!("Edit {}", saved.name),
                None => "Add server".into(),
            }))
            .child(fields)
            .child(self.message_line(cx))
            .when(!self.lines.is_empty(), |this| {
                this.child(
                    div()
                        .p_3()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_sm()
                        .children(self.lines.iter().enumerate().map(|(i, line)| {
                            Label::new(line.clone())
                                .id(("test-line", i))
                                .selectable(true)
                        })),
                )
            })
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        Button::new("save")
                            .primary()
                            .label("Save")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .child(
                        Button::new("test")
                            .label("Test connection")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
                    )
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done::Cancelled))),
                    )
                    .child(div().flex_1())
                    .when(self.saved.is_some(), |this| {
                        this.child(
                            Button::new("remove")
                                .danger()
                                .label(if self.removing {
                                    "Remove this server and its secret"
                                } else {
                                    "Remove"
                                })
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
                        )
                    }),
            )
    }
}
