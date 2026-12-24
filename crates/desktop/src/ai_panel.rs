// ABOUTME: The panel beside a view or a query where a person says what they want and Claude or Gemini drafts it.
// ABOUTME: It gives the checked draft to the editor, and shows the text that is sent.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EventEmitter, Pixels, SharedString, Subscription, Task, Window, div, px,
};

use crate::ai::{Choices, Provider, Service, Tokens};
use crate::draft::{self, Draft, Step, Subject, Wish};
use crate::jobs::{precise_duration, thousands};
use crate::process;
use crate::settings_page::{ChoicesSaved, OpenSettings, saved_key};
use crate::ui::{Message, all_lines, muted, section};

/// How wide the panel is.
pub const WIDTH: Pixels = px(340.);

/// A draft for the editor: a view's JSON or a query's SQL.
pub struct Drafted(pub String);

pub struct AiPanel {
    settings: PathBuf,
    /// What is in the editor.
    subject: Subject,
    choices: Result<Choices, String>,
    request: Entity<TextareaState>,
    /// The draft that is being made. Dropping it gives up on it.
    drafting: Option<(Task<()>, Step, Instant)>,
    /// What the model said about the last draft.
    note: Option<SharedString>,
    tokens: Tokens,
    message: Message,
    /// The text that would be sent, while it is shown.
    sent: Option<Vec<SharedString>>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Drafted> for AiPanel {}

impl AiPanel {
    pub fn new(
        settings: &Path,
        subject: Subject,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let request = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(match subject {
                Subject::View { .. } => {
                    "Such as: a row for each blood pressure, with the patient and date"
                }
                Subject::Query { .. } => {
                    "Such as: how many patients had a visit each month, by gender?"
                }
            })
        });
        let subscriptions = [
            cx.subscribe(&request, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.draft(cx),
                InputEvent::Change => {
                    this.sent = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.observe_global::<ChoicesSaved>(|this, cx| {
                this.choices = Choices::read(&this.settings);
                this.message = Message::None;
                cx.notify();
            }),
        ];
        AiPanel {
            settings: settings.to_path_buf(),
            subject,
            choices: Choices::read(settings),
            request,
            drafting: None,
            note: None,
            tokens: Tokens::default(),
            message: Message::None,
            sent: None,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the chosen service has a key.
    pub fn ready(&self) -> bool {
        let saved = self.choices.as_ref().map(|c| &c.saved);
        saved.is_ok_and(|saved| saved.has_key(saved.provider))
    }

    /// The editor says what it has now, each time that changes.
    pub fn set_subject(&mut self, subject: Subject, cx: &mut Context<Self>) {
        self.subject = subject;
        self.sent = None;
        cx.notify();
    }

    fn wish(&self, cx: &App) -> Wish {
        Wish {
            request: self.request.read(cx).value().trim().to_string(),
            subject: self.subject.clone(),
        }
    }

    fn draft(&mut self, cx: &mut Context<Self>) {
        let Ok(choices) = &self.choices else { return };
        let provider = choices.saved.provider;
        let wish = self.wish(cx);
        if self.drafting.is_some() || wish.request.is_empty() || !choices.saved.has_key(provider) {
            return;
        }
        let model = choices.saved.model(provider);
        let key = saved_key(provider, cx);
        self.message = Message::None;
        self.note = None;
        let task = cx.spawn(async move |this, cx| {
            let drafted = match key.await {
                Err(why) => Err(why),
                Ok(key) => {
                    let (steps, taken) = async_channel::unbounded();
                    let service = Service::new(provider, model, key);
                    let drafting = draft::run(process::program(), service, wish, move |step| {
                        let _ = steps.try_send(step);
                    });
                    let drafting = cx.background_executor().spawn(drafting);
                    let showing = cx.spawn({
                        let this = this.clone();
                        async move |cx| {
                            while let Ok(step) = taken.recv().await {
                                let _ = this.update(cx, |this, cx| this.at(step, cx));
                            }
                        }
                    });
                    let drafted = drafting.await;
                    drop(showing);
                    drafted
                }
            };
            let _ = this.update(cx, |this, cx| this.drafted(drafted, cx));
        });
        self.drafting = Some((task, Step::Writing, Instant::now()));
        // The time so far is shown.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.drafting.is_some()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn at(&mut self, now: Step, cx: &mut Context<Self>) {
        if let Some((_, step, _)) = &mut self.drafting {
            *step = now;
        }
        cx.notify();
    }

    fn drafted(&mut self, drafted: Result<Draft, String>, cx: &mut Context<Self>) {
        self.drafting = None;
        self.sent = None;
        let word = self.subject.word();
        match drafted {
            Err(why) => self.message = Message::Problem(why.into()),
            Ok(draft) => {
                self.tokens += draft.tokens;
                self.note = (!draft.note.is_empty()).then(|| draft.note.into());
                let errors = draft.problems.iter().filter(|p| p.error).count();
                self.message = match (&draft.text, errors) {
                    (None, _) => Message::Stopped(format!("No {word} was drafted.").into()),
                    (Some(_), 0) => Message::Good(
                        "The draft passed the check. Look at its rows before you save it.".into(),
                    ),
                    (Some(_), _) => Message::Stopped(
                        "The draft still has mistakes. Correct them, or ask for less at once."
                            .into(),
                    ),
                };
                if let Some(view) = draft.text {
                    cx.emit(Drafted(view));
                }
            }
        }
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.drafting = None;
        self.message = Message::Stopped("Stopped.".into());
        cx.notify();
    }

    fn show_sent(&mut self, cx: &mut Context<Self>) {
        if self.sent.take().is_some() {
            return cx.notify();
        }
        // It looks through the export for the names of its fields.
        let wish = self.wish(cx);
        let looking = wish.clone();
        let text = cx
            .background_executor()
            .spawn(async move { draft::sent(&looking) });
        cx.spawn(async move |this, cx| {
            let text = text.await;
            let _ = this.update(cx, |this, cx| {
                // What was typed since is not in it.
                if this.wish(cx) == wish {
                    this.sent = Some(text.lines().map(|l| l.to_string().into()).collect());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// What goes to the service, in a few words.
fn what_is_sent(provider: Provider, subject: &Subject) -> String {
    let maker = provider.maker();
    match subject {
        Subject::View { .. } => format!(
            "{maker} gets your request, the view, what is wrong with it, and the names of the \
             fields in your export. It does not get their values or any rows."
        ),
        Subject::Query { .. } => format!(
            "{maker} gets your request, the query as it is written, what is wrong with it, and \
             the names of your tables and columns. It does not get any rows."
        ),
    }
}

impl Render for AiPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .id("ai-panel")
            .v_flex()
            .size_full()
            .p(px(16.))
            .gap(px(10.))
            .overflow_y_scroll()
            .child(section("Draft with AI"));
        let saved = match &self.choices {
            Ok(choices) => &choices.saved,
            Err(why) => return panel.child(div().text_color(cx.theme().danger).child(why.clone())),
        };
        let provider = saved.provider;
        if !saved.has_key(provider) {
            return panel
                .child(muted(
                    match self.subject {
                        Subject::View { .. } => {
                            "Describe a table in plain words, and Claude or Gemini drafts the \
                             view. It needs your own API key for one of them."
                        }
                        Subject::Query { .. } => {
                            "Ask a question in plain words, and Claude or Gemini drafts the \
                             query. It needs your own API key for one of them."
                        }
                    },
                    cx,
                ))
                .child(
                    div()
                        .h_flex()
                        .child(Button::new("add-key").label("Add an API key…").on_click(
                            |_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx),
                        )),
                );
        }
        let empty = self.request.read(cx).value().trim().is_empty();
        let progress = self.drafting.as_ref().map(|(_, step, since)| {
            let doing = match step {
                Step::Writing => format!("Writing the {}…", self.subject.word()),
                Step::Correcting => "Correcting what the check found…".to_string(),
            };
            let so_far = Duration::from_secs(since.elapsed().as_secs());
            muted(format!("{doing} {}", precise_duration(so_far)), cx)
        });
        let button = match self.drafting {
            Some(_) => Button::new("stop-draft")
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            None => Button::new("draft")
                .primary()
                .label("Draft")
                .disabled(empty)
                .on_click(cx.listener(|this, _, _, cx| this.draft(cx))),
        };
        let used = (self.tokens != Tokens::default()).then(|| {
            let count = thousands(self.tokens.read + self.tokens.written);
            muted(format!("{count} tokens used here"), cx)
        });
        let label = if self.sent.is_some() {
            "Hide what is sent"
        } else {
            "Show what is sent"
        };
        panel
            .child(
                div().flex_none().child(
                    Textarea::new(&self.request)
                        .h(px(96.))
                        .disabled(self.drafting.is_some())
                        .aria_label("Your request"),
                ),
            )
            .child(
                div()
                    .h_flex()
                    .gap(px(10.))
                    .child(button)
                    .child(muted(saved.model(provider).title, cx)),
            )
            .children(progress)
            .children(self.message.line(cx))
            .children(self.note.clone().map(|note| div().child(note)))
            .children(used)
            .child(muted(what_is_sent(provider, &self.subject), cx))
            .child(
                div().h_flex().child(
                    Button::new("show-sent")
                        .link()
                        .small()
                        .label(label)
                        .on_click(cx.listener(|this, _, _, cx| this.show_sent(cx))),
                ),
            )
            .children(
                self.sent
                    .as_ref()
                    .map(|lines| all_lines("sent-line", lines, cx).flex_none()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[gpui_kit::test]
    fn a_draft_goes_to_the_editor_and_what_is_sent_is_shown(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let subject = Subject::View {
                json: "{\"name\": \"Mine\"}".into(),
                data: None,
            };
            AiPanel::new(dir.path(), subject, window, cx)
        });
        let panel = window.root(cx).unwrap();
        let got = Rc::new(RefCell::new(Vec::new()));
        let _drafts = cx.update(|cx| {
            let got = got.clone();
            cx.subscribe(&panel, move |_, draft: &Drafted, _| {
                got.borrow_mut().push(draft.0.clone())
            })
        });

        // Without a key nothing starts, and a key that is saved is noticed.
        window
            .update(cx, |panel, window, cx| {
                panel
                    .request
                    .update(cx, |r, cx| r.set_value("the names", window, cx));
                panel.draft(cx);
                assert!(panel.drafting.is_none());
                let mut choices = Choices::read(dir.path()).unwrap();
                choices
                    .change(|saved| saved.set_has_key(Provider::Claude, true))
                    .unwrap();
                cx.set_global(ChoicesSaved);
            })
            .unwrap();
        cx.run_until_parked();

        window
            .update(cx, |panel, _, cx| {
                panel.show_sent(cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |panel, _, cx| {
                let sent = panel.sent.as_ref().unwrap().join("\n");
                assert!(
                    sent.contains("the names") && sent.contains("Mine"),
                    "{sent}"
                );

                // The test platform has no Keychain.
                panel.draft(cx);
                assert!(panel.drafting.is_some());
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |panel, _, cx| {
                assert!(panel.drafting.is_none());
                let why = panel.message.problem();
                assert!(why.contains("Keychain"), "{why}");

                let draft = |text: Option<&str>| Draft {
                    text: text.map(str::to_string),
                    note: "A row is a patient.".into(),
                    problems: Vec::new(),
                    tokens: Tokens::default(),
                };
                panel.drafted(Ok(draft(None)), cx);
                panel.drafted(Ok(draft(Some("{}"))), cx);
                assert_eq!(panel.note.as_deref(), Some("A row is a patient."));
                assert!(matches!(panel.message, Message::Good(_)));
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(*got.borrow(), ["{}"]);
    }
}
