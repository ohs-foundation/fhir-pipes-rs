// ABOUTME: The form that adds, changes, tests and removes a saved server.
// ABOUTME: It keeps the server's secret in the Keychain and the rest in the settings file.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, PromptButton, PromptLevel, SharedString, Subscription,
    Task, Window, div, px,
};

use crate::export;
use crate::process::{self, Event, Outcome, Run};
use crate::servers::{Kind, Server, SignIn, Store, new_id};
use crate::ui::{
    Message, body, choose_path, follow, header, labelled, muted, on_enter, output_lines, page,
};

type Choice = SelectState<Vec<&'static str>>;

/// The form is finished: with the changed servers and the id to select, or
/// with nothing changed.
pub enum Done {
    Saved(Store, String),
    Removed(Store),
    Cancelled,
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
        let texts = [
            &name, &url, &account, &secret, &token_url, &scope, &key_file, &key_id,
        ];
        let mut subscriptions = on_enter(&texts, window, cx, |this, _, cx| this.save(cx));
        subscriptions.extend([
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
        ]);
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
            if let Some(why) = server.secret_problem(&secret) {
                return Err(why.into());
            }
            return Ok((server, Some(secret)));
        }
        if self.keeps_secret(&server) {
            return Ok((server, None));
        }
        let label = label.to_lowercase();
        Err(match &self.saved {
            Some(s) if s.sign_in == server.sign_in && !same_place(s, &server) => {
                format!("The address changed. Enter the {label} again.")
            }
            _ => format!("Enter the {label}."),
        })
    }

    /// The saved secret still belongs to the server: it is the same account
    /// signing in the same way at the same address. Another address never
    /// gets it unasked.
    fn keeps_secret(&self, server: &Server) -> bool {
        self.saved.as_ref().is_some_and(|s| {
            s.sign_in == server.sign_in
                && s.kind == server.kind
                && s.account == server.account
                && same_place(s, server)
        })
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
        let (server, secret) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        let mut store = self.store.clone();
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
            let id = server.id.clone();
            let saved = kept.and_then(|()| store.save(server));
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => cx.emit(Done::Saved(store, id)),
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
        let mut store = self.store.clone();
        if let Err(why) = store.remove(&saved.id) {
            return self.problem(why, cx);
        }
        if saved.sign_in.has_secret() {
            forget_secret(saved.keychain_url(), cx);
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
        let secret = match secret {
            Some(typed) => Task::ready(Ok(Some(typed))),
            None => saved_secret(&server, cx),
        };
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| {
                let started = secret
                    .and_then(|secret| process::start(&export::check(&server, secret.as_deref())));
                match started {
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
            Event::Out(line) | Event::Err(line) => self.lines.push(line.into()),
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            choose_path(&this.key_file, false, window, cx)
                        })),
                ),
        )
    }
}

#[cfg(test)]
impl ServerForm {
    pub fn problem_shown(&self) -> &str {
        self.message.problem()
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

/// Removes the secret at `url` from the Keychain. macOS can refuse that to
/// another build of the app than the one that saved it, and the person is told.
pub fn forget_secret(url: String, cx: &App) {
    let removed = cx.delete_credentials(&url);
    cx.spawn(async move |cx| {
        let Err(why) = removed.await else { return };
        cx.update(|cx| {
            let Some(window) = cx.windows().first().copied() else {
                return;
            };
            let detail = format!(
                "macOS did not let the app remove it: {why}. To remove it yourself, open the \
                 Keychain Access app, search for {url} and delete what it finds."
            );
            let _ = window.update(cx, |_, window, cx| {
                drop(window.prompt(
                    PromptLevel::Warning,
                    "The password or token is still in the Keychain",
                    Some(&detail),
                    &[PromptButton::ok("OK")],
                    cx,
                ));
            });
        });
    })
    .detach();
}

/// The secret of `server` in the Keychain, or `None` if it signs in without
/// one. macOS may ask the person for permission.
pub fn saved_secret(server: &Server, cx: &App) -> Task<Result<Option<String>, String>> {
    if !server.sign_in.has_secret() {
        return Task::ready(Ok(None));
    }
    let read = cx.read_credentials(&server.keychain_url());
    cx.spawn(async move |_| secret_of(read.await, "server"))
}

/// The secret a Keychain read found for a saved server or source, which
/// `owner` names.
pub fn secret_of(
    read: Result<Option<(String, Vec<u8>)>, impl std::fmt::Display>,
    owner: &str,
) -> Result<Option<String>, String> {
    match read {
        Ok(Some((_, secret))) => String::from_utf8(secret)
            .map(Some)
            .map_err(|_| "The secret in the Keychain is not text.".into()),
        Ok(None) => Err(format!(
            "The Keychain has no secret for this {owner}. Edit the {owner} and enter it again."
        )),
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

pub fn position<T: PartialEq>(all: &[T], one: T) -> usize {
    all.iter().position(|x| *x == one).unwrap_or(0)
}

/// Whether a secret of one is sent where the other's is.
fn same_place(a: &Server, b: &Server) -> bool {
    a.url == b.url && a.token_endpoint() == b.token_endpoint()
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
            .v_flex()
            .flex_none()
            .max_w(px(560.))
            .gap(px(14.))
            .child(labelled("Name", Input::new(&self.name).disabled(busy)))
            .child(labelled("Type", Select::new(&self.kind).disabled(busy)))
            .when(server.asks_url(), |this| {
                this.child(labelled(url_label, Input::new(&self.url).disabled(busy)))
            })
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
            .when(server.kind == Kind::HapiDatabase, |this| {
                this.child(muted(
                    "Such as postgres://user:password@host:5432/hapi. Resources are read from \
                     the server's database, which is faster than its API. The database is not \
                     changed.",
                    cx,
                ))
            })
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
        let title = match &self.saved {
            Some(saved) => format!("Edit {}", saved.name),
            None => "Add server".into(),
        };
        let header = header(title, "", cx)
            .when(self.saved.is_some(), |this| {
                this.child(
                    Button::new("remove")
                        .when(self.removing, |this| this.danger())
                        .label(if self.removing {
                            "Remove this server and its secret"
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
            .child(
                Button::new("test")
                    .label("Test connection")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
            )
            .child(
                Button::new("save")
                    .primary()
                    .label("Save")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            );
        page().child(header).child(
            body()
                .id("server-form")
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
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_saved_secret_does_not_go_to_another_address(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let saved = Server {
            id: "1".into(),
            name: "Clinic".into(),
            url: "https://clinic.example.org/fhir".into(),
            sign_in: SignIn::ClientSecret,
            account: "app".into(),
            token_url: "https://login.example.org/token".into(),
            ..Server::default()
        };
        let store = Store::read(dir.path()).unwrap();
        cx.update(gpui_kit::init);
        let window =
            cx.add_window(|window, cx| ServerForm::new(store, Some(saved.clone()), window, cx));
        window
            .update(cx, |form, window, cx| {
                assert_eq!(form.entered(cx).unwrap(), (saved.clone(), None));
                for field in [form.url.clone(), form.token_url.clone()] {
                    let before = field.read(cx).value();
                    field.update(cx, |field, cx| {
                        field.set_value("https://other.example.org", window, cx)
                    });
                    let why = form.entered(cx).unwrap_err();
                    assert!(why.contains("Enter the client secret again"), "{why}");
                    field.update(cx, |field, cx| field.set_value(before, window, cx));
                }
                form.secret
                    .update(cx, |field, cx| field.set_value("new", window, cx));
                assert_eq!(form.entered(cx).unwrap().1.as_deref(), Some("new"));
            })
            .unwrap();
    }
}
