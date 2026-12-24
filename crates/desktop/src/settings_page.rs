// ABOUTME: The settings page: light or dark, which AI service and model draft views, and its API key.
// ABOUTME: A key goes to the macOS Keychain; ai.json has only the choices.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, Global, Subscription, Task, Window, div, px};

use crate::ai::{Choices, Provider, Service, stand_in_address};
use crate::style::Appearance;
use crate::ui::{Message, body, header, labelled, muted, page, section};

type Choice = SelectState<Vec<&'static str>>;

gpui_kit::actions!(app, [OpenSettings]);

/// Set each time the choices were saved, for those who observe it.
pub struct ChoicesSaved;

impl Global for ChoicesSaved {}

pub struct SettingsPage {
    settings: PathBuf,
    appearance: Appearance,
    choices: Result<Choices, String>,
    provider: Entity<Choice>,
    /// The model of each provider, in the order of [`Provider::ALL`].
    models: [Entity<Choice>; 2],
    key: Entity<InputState>,
    /// The Keychain is being read or written, or a key tested.
    busy: bool,
    message: Message,
    _subscription: Subscription,
}

impl SettingsPage {
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let choices = Choices::read(settings);
        let saved = choices.as_ref().map(|c| c.saved.clone());
        let saved = saved.unwrap_or_default();
        let mut choice = |titles: Vec<&'static str>, row: usize| {
            cx.new(|cx| SelectState::new(titles, Some(IndexPath::default().row(row)), window, cx))
        };
        let models = Provider::ALL.map(|provider| {
            let (models, chosen) = (provider.models(), saved.model(provider));
            choice(
                models.iter().map(|m| m.title).collect(),
                models.iter().position(|m| m == chosen).unwrap_or(0),
            )
        });
        let provider = choice(
            Provider::ALL.iter().map(|p| p.title()).collect(),
            Provider::ALL
                .iter()
                .position(|p| *p == saved.provider)
                .unwrap_or(0),
        );
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let subscription = cx.subscribe_in(
            &provider,
            window,
            |this, _, _: &SelectEvent<Vec<&'static str>>, window, cx| {
                // A key typed for one service is not for the other.
                this.message = Message::None;
                this.empty_key(window, cx);
            },
        );
        let mut this = SettingsPage {
            settings: settings.to_path_buf(),
            appearance: Appearance::read(settings),
            message: match &choices {
                Ok(_) => Message::None,
                Err(why) => Message::Problem(why.clone().into()),
            },
            choices,
            provider,
            models,
            key,
            busy: false,
            _subscription: subscription,
        };
        this.empty_key(window, cx);
        this
    }

    /// Takes effect at once, without Save.
    fn choose_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        appearance.apply(cx);
        self.message = match appearance.save(&self.settings) {
            Ok(()) => Message::None,
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    fn provider(&self, cx: &App) -> Provider {
        Provider::ALL[selected(&self.provider, cx)]
    }

    fn model(&self, provider: Provider, cx: &App) -> &'static crate::ai::Model {
        &provider.models()[selected(&self.models[provider as usize], cx)]
    }

    fn has_key(&self, provider: Provider) -> bool {
        self.choices
            .as_ref()
            .is_ok_and(|c| c.saved.has_key(provider))
    }

    fn empty_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kept = if self.has_key(self.provider(cx)) {
            "Saved in the Keychain; leave empty to keep it"
        } else {
            ""
        };
        self.key.update(cx, |key, cx| {
            key.set_value("", window, cx);
            key.set_placeholder(kept, window, cx);
        });
        cx.notify();
    }

    fn typed_key(&self, cx: &App) -> Option<String> {
        let key = self.key.read(cx).value().trim().to_string();
        (!key.is_empty()).then_some(key)
    }

    fn say(&mut self, message: Message, cx: &mut Context<Self>) {
        self.busy = false;
        self.message = message;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let provider = self.provider(cx);
        let key = self.typed_key(cx);
        if key.is_none() && !self.has_key(provider) {
            let what = format!("Enter the API key for {}.", provider.title());
            return self.say(Message::Problem(what.into()), cx);
        }
        // The key first: a service that is said to have one always does.
        let kept = match &key {
            Some(key) => {
                cx.write_credentials(provider.keychain_url(), provider.title(), key.as_bytes())
            }
            None => Task::ready(Ok(())),
        };
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let kept = kept.await;
            let _ = this.update_in(cx, |this, window, cx| match kept {
                Ok(()) => this.save_choices(provider, true, "Saved", window, cx),
                Err(e) => {
                    let why = format!("Could not save the key in the Keychain: {e}");
                    this.say(Message::Problem(why.into()), cx)
                }
            });
        })
        .detach();
    }

    fn remove_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let provider = self.provider(cx);
        let removed = cx.delete_credentials(provider.keychain_url());
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let removed = removed.await;
            let _ = this.update_in(cx, |this, window, cx| match removed {
                Ok(()) => this.save_choices(provider, false, "The key was removed", window, cx),
                Err(e) => {
                    let why = format!("Could not remove the key from the Keychain: {e}");
                    this.say(Message::Problem(why.into()), cx)
                }
            });
        })
        .detach();
    }

    fn save_choices(
        &mut self,
        provider: Provider,
        has_key: bool,
        done: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let models = Provider::ALL.map(|p| (p, self.model(p, cx).id));
        let saved = match &mut self.choices {
            Ok(choices) => choices.change(|saved| {
                saved.provider = provider;
                saved.set_has_key(provider, has_key);
                for (provider, model) in models {
                    saved.set_model(provider, model);
                }
            }),
            Err(why) => Err(why.clone()),
        };
        match saved {
            Ok(()) => {
                self.empty_key(window, cx);
                cx.set_global(ChoicesSaved);
                self.say(Message::Good(done.into()), cx);
            }
            Err(why) => self.say(Message::Problem(why.into()), cx),
        }
    }

    /// Asks the service whether the key can use the model.
    fn test(&mut self, cx: &mut Context<Self>) {
        let provider = self.provider(cx);
        let model = self.model(provider, cx);
        let key = match self.typed_key(cx) {
            Some(typed) => Task::ready(Ok(typed)),
            None => saved_key(provider, cx),
        };
        self.busy = true;
        self.message = Message::Info("Testing the key…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let tested = match key.await {
                Ok(key) => Service::new(provider, model, key).check().await,
                Err(why) => Err(why),
            };
            let _ = this.update(cx, |this, cx| {
                let message = match tested {
                    Ok(()) => Message::Good(format!("The key works with {}.", model.title).into()),
                    Err(why) => Message::Problem(why.into()),
                };
                this.say(message, cx);
            });
        })
        .detach();
    }
}

fn selected(choice: &Entity<Choice>, cx: &App) -> usize {
    choice.read(cx).selected_index(cx).map_or(0, |i| i.row)
}

/// The API key in the Keychain. macOS may ask the person for permission.
pub fn saved_key(provider: Provider, cx: &App) -> Task<Result<String, String>> {
    // A stand-in server never gets the real key.
    if stand_in_address().is_some() {
        return Task::ready(Ok("stand-in".into()));
    }
    let read = cx.read_credentials(provider.keychain_url());
    cx.spawn(async move |_| match read.await {
        Ok(Some((_, key))) => {
            String::from_utf8(key).map_err(|_| "The API key in the Keychain is not text.".into())
        }
        Ok(None) => Err(format!(
            "The Keychain has no API key for {}. Enter it in Settings.",
            provider.title()
        )),
        Err(e) => Err(format!("Could not read the Keychain: {e}")),
    })
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let provider = self.provider(cx);
        let busy = self.busy;
        let header = header("Settings", "", cx)
            .when(self.has_key(provider), |this| {
                this.child(
                    Button::new("remove-key")
                        .label("Remove key")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.remove_key(window, cx))),
                )
            })
            .child(
                Button::new("test-key")
                    .label("Test key")
                    .disabled(busy || (self.typed_key(cx).is_none() && !self.has_key(provider)))
                    .on_click(cx.listener(|this, _, _, cx| this.test(cx))),
            )
            .child(
                Button::new("save-settings")
                    .primary()
                    .label("Save")
                    .disabled(busy || self.choices.is_err())
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
        let get_key = Button::new("get-key")
            .link()
            .label(format!("Get a key from {}", provider.maker()))
            .on_click(move |_, _, cx| cx.open_url(provider.key_page()));
        let chosen = Appearance::ALL.iter().position(|a| *a == self.appearance);
        let appearance = TabBar::new("appearance")
            .segmented()
            .selected_index(chosen.unwrap_or(0))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                if let Some(appearance) = Appearance::ALL.get(*i) {
                    this.choose_appearance(*appearance, cx);
                }
            }))
            .children(Appearance::ALL.map(|a| Tab::new().label(a.title())));
        page().child(header).child(
            body()
                .id("settings")
                .overflow_y_scroll()
                .max_w(px(620.))
                .children(self.message.line(cx))
                .child(section("Appearance"))
                .child(div().h_flex().child(appearance))
                .child(muted("Automatic is light or dark as your Mac is.", cx))
                .child(section("AI help with views and queries"))
                .child(muted(
                    "Say what you want in plain words, and Claude or Gemini drafts the view or the \
                     query. You pay the service for what you use, through your own API key.",
                    cx,
                ))
                .child(labelled(
                    "Service",
                    Select::new(&self.provider).disabled(busy),
                ))
                .child(labelled(
                    "Model",
                    Select::new(&self.models[provider as usize]).disabled(busy),
                ))
                .child(labelled("API key", Input::new(&self.key).disabled(busy)))
                .child(div().h_flex().child(get_key))
                .child(section("What is sent"))
                .child(muted(
                    format!(
                        "{} gets your request, the view or the query, what is wrong with it, and \
                         the names of the fields in your export or the columns of your tables. It \
                         does not get any rows.",
                        provider.maker()
                    ),
                    cx,
                ))
                .child(muted(
                    "Your request and the query are sent as they are written, so leave patients' \
                     details out of them.",
                    cx,
                ))
                .when(provider == Provider::Gemini, |this| {
                    this.child(muted(
                        "If the key's Google project has no billing, Google may use what is sent \
                         to improve its products, and people may read it.",
                        cx,
                    ))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn an_appearance_is_used_at_once_and_kept(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| SettingsPage::new(dir.path(), window, cx));
        window
            .update(cx, |page, window, cx| {
                assert_eq!(page.appearance, Appearance::Automatic);
                page.choose_appearance(Appearance::Dark, cx);
                assert!(matches!(page.message, Message::None));
                let again = SettingsPage::new(dir.path(), window, cx);
                assert_eq!(again.appearance, Appearance::Dark);
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn choices_are_saved_and_a_key_never_is(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| SettingsPage::new(dir.path(), window, cx));
        window
            .update(cx, |page, window, cx| {
                page.save(window, cx);
                assert!(page.message.problem().contains("API key for Claude"));
                page.provider.update(cx, |provider, cx| {
                    provider.set_selected_index(Some(IndexPath::default().row(1)), window, cx)
                });
                page.key
                    .update(cx, |key, cx| key.set_value("s3cret", window, cx));
                page.save_choices(Provider::Gemini, true, "Saved", window, cx);
                assert!(page.typed_key(cx).is_none());
            })
            .unwrap();
        let file = std::fs::read_to_string(dir.path().join("ai.json")).unwrap();
        assert!(!file.contains("s3cret"), "{file}");
        let saved = Choices::read(dir.path()).unwrap().saved;
        assert_eq!(saved.provider, Provider::Gemini);
        assert!(saved.has_key(Provider::Gemini) && !saved.has_key(Provider::Claude));
    }
}
