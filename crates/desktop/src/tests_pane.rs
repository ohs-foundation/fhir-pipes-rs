// ABOUTME: A view's tests in the view editor: how each ended, its rows beside the expected ones, and a form to write one.
// ABOUTME: The tests run again after each edit of the view. cases.rs has their file and trial.rs runs them.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState, TabSize};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, Entity, PromptLevel, SharedString, Subscription, Task,
    TestSupportExt as _, Window, div, px,
};
use serde_json::{Value, json};

use crate::cases::{Ended, Line, TestFile, columns, compare, trimmed};
use crate::jobs::precise_duration;
use crate::process;
use crate::trial;
use crate::ui::{Message, Tone, badge, card, labelled, muted, section};
use crate::view_editor::{counted, short};

/// How long after the last edit of a test it is run.
const PAUSE: Duration = Duration::from_millis(300);

pub struct TestsPane {
    /// The view's file, unless the view cannot be changed.
    view: Option<PathBuf>,
    /// The view as it is in the editor.
    text: String,
    /// The tests, once there is a file they can be in.
    file: Option<Result<TestFile, String>>,
    ended: Vec<Ended>,
    took: Option<Duration>,
    /// Why the last run gave no results.
    failed: Option<String>,
    /// The run. Dropping it stops it.
    run: Option<Task<()>>,
    selected: usize,
    form: Option<Form>,
    message: Message,
}

/// A test that is being written.
struct Form {
    /// Which test it is, unless it is new.
    index: Option<usize>,
    title: Entity<InputState>,
    resources: Entity<EditorState>,
    expected: Entity<EditorState>,
    /// The expected rows as the app last put them there. They follow the
    /// view's rows until the person changes them.
    filled: Option<String>,
    /// Whether the resources were taken from an export.
    real: bool,
    edited: bool,
    ended: Option<Result<Ended, String>>,
    run: Option<Task<()>>,
    message: Message,
    _subscriptions: [Subscription; 3],
}

impl TestsPane {
    pub fn new(view: Option<PathBuf>, text: String, cx: &mut Context<Self>) -> Self {
        let mut this = TestsPane {
            view: None,
            text,
            file: None,
            ended: Vec::new(),
            took: None,
            failed: None,
            run: None,
            selected: 0,
            form: None,
            message: Message::None,
        };
        this.set_file(view, cx);
        this
    }

    /// The view is now in this file. Reads its tests, also when it is the
    /// same one.
    pub fn set_file(&mut self, view: Option<PathBuf>, cx: &mut Context<Self>) {
        self.view = view;
        self.file = self.view.as_deref().map(TestFile::of_view);
        self.run(cx);
    }

    /// Runs the tests with the view's new text.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.text != text {
            self.text = text;
            self.run(cx);
            self.try_form(Duration::ZERO, cx);
        }
    }

    fn tests(&self) -> &[Value] {
        match &self.file {
            Some(Ok(file)) => file.tests(),
            _ => &[],
        }
    }

    /// How many tests there are, and how many of them failed.
    pub fn counts(&self) -> (usize, usize) {
        let failed = self.ended.iter().filter(|e| !e.passed).count();
        (self.tests().len(), failed)
    }

    /// Whether a test is being written that is not saved.
    pub fn unsaved(&self) -> bool {
        self.form.as_ref().is_some_and(|form| form.edited)
    }

    pub fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        self.selected = self.selected.min(self.tests().len().saturating_sub(1));
        let doc = match &self.file {
            Some(Ok(file)) if !file.tests().is_empty() => file.doc.clone(),
            _ => {
                (self.ended, self.took, self.failed) = (Vec::new(), None, None);
                self.run = None;
                cx.notify();
                return;
            }
        };
        let running = trial::test(process::program(), self.text.clone(), doc);
        let running = cx.background_executor().spawn(running);
        self.run = Some(cx.spawn(async move |this, cx| {
            let ran = running.await;
            let _ = this.update(cx, |this, cx| this.ran(ran, cx));
        }));
        cx.notify();
    }

    fn ran(&mut self, ran: Result<(Vec<Ended>, Duration), String>, cx: &mut Context<Self>) {
        self.run = None;
        match ran {
            Ok((ended, took)) => {
                (self.ended, self.took, self.failed) = (ended, Some(took), None);
            }
            Err(why) => (self.ended, self.took, self.failed) = (Vec::new(), None, Some(why)),
        }
        cx.notify();
    }

    /// Changes the file, then runs the tests that it now has.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Vec<Value>),
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(Ok(file)) = &mut self.file {
            file.change(change)?;
            // The earlier results are of other tests.
            self.ended.clear();
            self.run(cx);
        }
        Ok(())
    }

    /// As `change`, saying above the test why it could not.
    fn change_here(&mut self, change: impl FnOnce(&mut Vec<Value>), cx: &mut Context<Self>) {
        self.message = match self.change(change, cx) {
            Ok(()) => Message::None,
            Err(why) => Message::Problem(why.into()),
        };
        cx.notify();
    }

    /// Makes the rows that the view gives now the ones the test expects.
    fn accept(&mut self, cx: &mut Context<Self>) {
        let at = self.selected;
        let Some(rows) = self.ended.get(at).and_then(|e| e.rows.clone()) else {
            return;
        };
        self.change_here(
            |tests| {
                if let Some(test) = tests.get_mut(at) {
                    test["expect"] = Value::Array(rows);
                }
            },
            cx,
        );
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.selected;
        let Some(test) = self.tests().get(at).cloned() else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Delete the test “{}”?", title(&test)),
            None,
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    // Only if it is still the one that was asked about.
                    if this.tests().get(at) == Some(&test) {
                        this.change_here(|tests| drop(tests.remove(at)), cx);
                    }
                });
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub fn fill(&self, title: &str, expected: &str, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.as_ref().unwrap();
        let (title, expected) = (title.to_string(), expected.to_string());
        form.title
            .update(cx, |f, cx| f.set_value(title, window, cx));
        form.expected
            .update(cx, |f, cx| f.set_value(expected, window, cx));
    }

    /// Starts a test of the row that a resource of an export gave.
    pub fn keep(&mut self, resource: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let view = serde_json::from_str(&self.text).unwrap_or(Value::Null);
        let resources = json!([trimmed(resource, &view)]);
        self.open_form(None, "", &resources, None, true, window, cx);
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view: Value = serde_json::from_str(&self.text).unwrap_or(Value::Null);
        let resource = view["resource"].as_str().unwrap_or("Patient");
        let resources = json!([{"resourceType": resource, "id": "1"}]);
        self.open_form(None, "", &resources, None, false, window, cx);
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(file)) = &self.file else { return };
        let at = self.selected;
        let Some(test) = file.tests().get(at).cloned() else {
            return;
        };
        let resources = Value::from(file.resources(at).to_vec());
        let expected = test.get("expect").cloned();
        self.open_form(
            Some(at),
            title(&test),
            &resources,
            expected,
            false,
            window,
            cx,
        );
    }

    #[expect(clippy::too_many_arguments, reason = "one for each field of the form")]
    fn open_form(
        &mut self,
        index: Option<usize>,
        title: &str,
        resources: &Value,
        expected: Option<Value>,
        real: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("A patient with two names")
                .default_value(title.to_string())
        });
        let mut json_editor = |text: String| {
            cx.new(|cx| {
                EditorState::new(window, cx)
                    .language("json")
                    .tab_size(TabSize {
                        tab_size: 2,
                        hard_tabs: false,
                    })
                    .default_value(text)
            })
        };
        let resources = json_editor(format!("{resources:#}"));
        let shown = expected.as_ref().map(|rows| format!("{rows:#}"));
        let expected = json_editor(shown.unwrap_or_default());
        let on_edit = |this: &mut Self, cx: &mut Context<Self>| {
            if let Some(form) = &mut this.form {
                form.edited = true;
                form.message = Message::None;
            }
            this.try_form(PAUSE, cx);
        };
        let subscriptions = [
            cx.subscribe(&title, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    on_edit(this, cx);
                }
            }),
            cx.subscribe(&resources, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    on_edit(this, cx);
                }
            }),
            cx.subscribe(&expected, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    on_edit(this, cx);
                }
            }),
        ];
        title.update(cx, |title, cx| title.focus(window, cx));
        self.form = Some(Form {
            index,
            title,
            resources,
            expected,
            filled: index.is_none().then(String::new),
            real,
            // One taken from a row is not saved anywhere yet.
            edited: real,
            ended: None,
            run: None,
            message: Message::None,
            _subscriptions: subscriptions,
        });
        self.try_form(Duration::ZERO, cx);
    }

    /// Runs the view on the form's resources.
    fn try_form(&mut self, pause: Duration, cx: &mut Context<Self>) {
        let text = self.text.clone();
        let Some(form) = &mut self.form else { return };
        let resources = match list_in(&form.resources, "The resources", cx) {
            Ok(resources) => resources,
            Err(why) => {
                (form.ended, form.run) = (Some(Err(why)), None);
                cx.notify();
                return;
            }
        };
        let doc = json!({"tests": [{"title": "", "resources": resources}]});
        form.run = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let running = trial::test(process::program(), text, doc);
            let ran = cx.background_executor().spawn(running).await;
            let ended = ran.and_then(|(mut ended, _)| {
                ended
                    .pop()
                    .ok_or_else(|| "The test did not run.".to_string())
            });
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = &mut this.form {
                    form.run = None;
                    form.ended = Some(match ended {
                        Ok(Ended {
                            rows: None,
                            message: Some(why),
                            ..
                        }) => Err(why),
                        ended => ended,
                    });
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Puts the view's rows in the form as the expected ones.
    fn use_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        if let Some(Ok(Ended {
            rows: Some(rows), ..
        })) = &form.ended
        {
            let text = format!("{:#}", json!(rows));
            form.filled = Some(text.clone());
            form.expected
                .update(cx, |editor, cx| editor.set_value(text, window, cx));
            cx.notify();
        }
    }

    /// Whether the expected rows are still as the app put them there, and the
    /// view now gives others.
    fn follows(&self, cx: &Context<Self>) -> bool {
        self.form.as_ref().is_some_and(|form| {
            let shown = form.expected.read(cx).value();
            let rows = match &form.ended {
                Some(Ok(ended)) => ended.rows.as_ref(),
                _ => None,
            };
            form.filled.as_deref() == Some(shown.as_ref())
                && rows.is_some_and(|rows| format!("{:#}", json!(rows)) != shown.as_ref())
        })
    }

    /// Saves the test in the form and closes it, or says there what is wrong.
    /// Whether nothing is left to save.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(form) = &self.form else { return true };
        let index = form.index;
        let title = form.title.read(cx).value().trim().to_string();
        let rows = list_in(&form.expected, "The expected rows", cx);
        let resources = list_in(&form.resources, "The resources", cx);
        let checked = match (title.is_empty(), resources, rows) {
            (true, ..) => Err("Say what the test is about.".to_string()),
            (_, Err(why), _) | (_, _, Err(why)) => Err(why),
            (false, Ok(resources), Ok(rows)) => Ok((resources, rows)),
        };
        let saved = checked.and_then(|(resources, rows)| {
            let at = index.unwrap_or(self.tests().len());
            self.selected = at;
            self.change(
                |tests| {
                    if at == tests.len() {
                        tests.push(json!({}));
                    }
                    if let Some(test) = tests.get_mut(at).and_then(Value::as_object_mut) {
                        test.insert("title".into(), title.into());
                        test.insert("resources".into(), resources.into());
                        test.insert("expect".into(), rows.into());
                    }
                },
                cx,
            )
        });
        match (saved, &mut self.form) {
            (Ok(()), _) => self.form = None,
            (Err(why), Some(form)) => form.message = Message::Problem(why.into()),
            _ => {}
        }
        cx.notify();
        self.form.is_none()
    }

    fn list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let took = self
            .took
            .map(|took| muted(format!("Ran in {}", precise_duration(took)), cx).text_size(px(12.)));
        let can_add = matches!(self.file, Some(Ok(_)));
        let rows = self.tests().iter().enumerate().map(|(i, test)| {
            let chosen = i == self.selected && self.form.is_none();
            let state = match self.ended.get(i) {
                Some(ended) if ended.passed => badge("Pass", Tone::Good, cx),
                Some(_) => badge("Fail", Tone::Problem, cx),
                None => badge("Not run", Tone::Plain, cx),
            };
            let of = match &self.file {
                Some(Ok(file)) => resources_note(file.resources(i)),
                _ => String::new(),
            };
            let expects = expects(test);
            div()
                .id(("test", i))
                .test_support()
                .aria_label(SharedString::from(format!("Test {}", title(test))))
                .v_flex()
                .gap(px(3.))
                .p(px(10.))
                .rounded(cx.theme().radius)
                .cursor_pointer()
                .when(chosen, |this| this.bg(cx.theme().list_active))
                .when(!chosen, |this| this.hover(|s| s.bg(cx.theme().muted)))
                .child(
                    div().h_flex().gap(px(8.)).child(state).child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child(SharedString::from(title(test).to_string())),
                    ),
                )
                .child(muted(format!("{of}, {expects}"), cx).text_size(px(12.)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.leave_form(
                        move |this, cx| {
                            this.selected = i;
                            cx.notify();
                        },
                        window,
                        cx,
                    )
                }))
        });
        div()
            .id("tests")
            .v_flex()
            .flex_none()
            .w(px(290.))
            .h_full()
            .p(px(10.))
            .gap(px(8.))
            .border_r_1()
            .border_color(cx.theme().border)
            .overflow_y_scroll()
            .child(
                div()
                    .h_flex()
                    .flex_none()
                    .h(px(30.))
                    .px(px(10.))
                    .gap(px(8.))
                    .child(section("Tests"))
                    .children(took),
            )
            .children(rows)
            .when(can_add, |this| {
                this.child(
                    div().h_flex().px(px(10.)).child(
                        Button::new("add-test")
                            .label("Add test…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.leave_form(|_, _| {}, window, cx);
                                if this.form.is_none() {
                                    this.add(window, cx);
                                }
                            })),
                    ),
                )
            })
    }

    /// Closes the form and does `then`, after asking when that loses edits.
    fn leave_form(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.unsaved() {
            self.form = None;
            return then(self, cx);
        }
        let answer = ask_to_leave(window, cx);
        cx.spawn(async move |this, cx| {
            if answer.await {
                let _ = this.update(cx, |this, cx| {
                    this.close_form(cx);
                    then(this, cx);
                });
            }
        })
        .detach();
    }

    fn detail(&self, cx: &Context<Self>) -> Div {
        let Some((view, file)) = self.view.as_ref().zip(self.file.as_ref()) else {
            return note(
                "Views that come with the app are not changed or tested here. Edit a copy to give it tests.",
                cx,
            );
        };
        let file = match file {
            Ok(file) => file,
            Err(why) => return note(why.clone(), cx),
        };
        let Some(test) = file.tests().get(self.selected) else {
            let about = "A test has a few resources and the rows the view should make of them. \
                It shows when a change to the view gives other rows. Add one here, or click a row \
                under JSON and choose “Keep as test…”.";
            return note(about, cx).child(where_saved(file, cx));
        };
        let ended = self.ended.get(self.selected);
        let expect = test["expect"].as_array();
        let new_rows = ended.is_some_and(|e| !e.passed && e.rows.is_some()) && expect.is_some();
        let state = ended.map(|ended| match ended.passed {
            true => badge("Pass", Tone::Good, cx),
            false => badge("Fail", Tone::Problem, cx),
        });
        let heading = div()
            .h_flex()
            .gap(px(10.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(16.))
                    .font_semibold()
                    .child(SharedString::from(title(test).to_string())),
            )
            .children(state)
            .child(div().flex_1())
            .when(new_rows, |this| {
                this.child(
                    Button::new("accept")
                        .label("Accept the new rows")
                        .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                )
            })
            .child(
                Button::new("edit-test")
                    .label("Edit…")
                    .accessibility_label("Edit the test")
                    .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx))),
            )
            .child(
                Button::new("delete-test")
                    .label("Delete…")
                    .accessibility_label("Delete the test")
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            );

        let none = Vec::new();
        let rows = ended.and_then(|ended| {
            let got = ended.rows.as_ref()?;
            let expected = expect.unwrap_or(if ended.passed { got } else { &none });
            Some(rows_table(&ended.columns, expected, got, cx))
        });
        // The table says it better when it is the rows that differ.
        let why = ended.and_then(|ended| match &ended.message {
            Some(why) if expect.is_none() || ended.rows.is_none() => Some(why.clone()),
            _ => None,
        });
        let failed = self.failed.clone().or(why);
        let resources = file.resources(self.selected);
        let json = match resources {
            [one] => format!("{one:#}"),
            all => format!("{:#}", json!(all)),
        };
        body()
            .child(heading)
            .children(self.message.line(cx))
            .children(failed.map(|why| div().text_color(cx.theme().danger).child(why)))
            .children(rows.map(|rows| {
                div()
                    .v_flex()
                    .gap(px(8.))
                    .child(section("Rows"))
                    .child(rows)
            }))
            .child(
                div()
                    .h_flex()
                    .gap(px(8.))
                    .child(section("Resources"))
                    .child(muted(resources_note(resources), cx)),
            )
            .child(
                card(cx)
                    .flex_none()
                    .p(px(14.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.))
                    .child(SharedString::from(json)),
            )
            .child(where_saved(file, cx))
            .debug_selector(|| view.display().to_string())
    }

    fn form(&self, form: &Form, cx: &Context<Self>) -> Div {
        let path = match &self.file {
            Some(Ok(file)) => short(&file.path),
            _ => String::new(),
        };
        let heading = if form.index.is_some() {
            "Edit test"
        } else {
            "New test"
        };
        let real = form.real.then(|| {
            div()
                .p(px(12.))
                .rounded(cx.theme().radius)
                .bg(cx.theme().warning.opacity(0.12))
                .child(format!(
                    "This resource came from an export. Fields the view does not read were left \
                     out, but what is left can still say who a person is. Change names, dates and \
                     ids before you save. The test is kept as plain text in {path}."
                ))
        });
        let state = match (&form.ended, &form.run) {
            (Some(Err(why)), None) => Some((why.clone(), cx.theme().danger)),
            (Some(Ok(ended)), None) => {
                let got = ended.rows.as_deref().unwrap_or_default();
                let expected = list_in(&form.expected, "The expected rows", cx);
                Some(match expected {
                    Err(why) => (why, cx.theme().danger),
                    Ok(rows) if is_same(&rows, got) => (
                        "These are the rows the view gives.".to_string(),
                        cx.theme().success,
                    ),
                    Ok(_) => (
                        format!("The view gives {}.", other_rows(got.len())),
                        cx.theme().warning,
                    ),
                })
            }
            _ => None,
        };
        let differs = matches!(&form.ended, Some(Ok(ended)) if ended.rows.as_deref().is_some_and(|got| {
            !list_in(&form.expected, "", cx).is_ok_and(|rows| is_same(&rows, got))
        }));
        let editor = |state: &Entity<EditorState>, label: &'static str| {
            card(cx).flex_1().min_h(px(160.)).child(
                Editor::new(state)
                    .h_full()
                    .appearance(false)
                    .bordered(false)
                    .aria_label(label),
            )
        };
        let column = |title: &'static str, about: &'static str| {
            div()
                .v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap(px(6.))
                .child(section(title))
                .child(muted(about, cx).text_size(px(12.)))
        };
        div()
            .v_flex()
            .size_full()
            .p(px(20.))
            .gap(px(14.))
            .child(
                div()
                    .h_flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(16.))
                            .font_semibold()
                            .child(heading),
                    )
                    .children(form.message.line(cx))
                    .child(
                        Button::new("cancel-test")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.close_form(cx))),
                    )
                    .child(
                        Button::new("save-test")
                            .primary()
                            .label("Save test")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save(cx);
                            })),
                    ),
            )
            .children(real)
            .child(labelled("What it tests", Input::new(&form.title)))
            .child(
                div()
                    .h_flex()
                    .items_start()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(16.))
                    .child(
                        column("Resources", "A JSON list of FHIR resources")
                            .child(editor(&form.resources, "Resources")),
                    )
                    .child(
                        column("Expected rows", "A JSON list, in any order")
                            .child(editor(&form.expected, "Expected rows")),
                    ),
            )
            .child(
                div()
                    .h_flex()
                    .h(px(30.))
                    .gap(px(12.))
                    .children(state.map(|(text, color)| {
                        div().min_w_0().truncate().text_color(color).child(text)
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("use-rows")
                            .label("Use the view's rows")
                            .disabled(!differs)
                            .on_click(cx.listener(|this, _, window, cx| this.use_rows(window, cx))),
                    ),
            )
    }
}

impl Render for TestsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.follows(cx) {
            self.use_rows(window, cx);
        }
        let right = match &self.form {
            Some(form) => self.form(form, cx).into_any_element(),
            None => div()
                .size_full()
                .overflow_y_scrollbar()
                .child(self.detail(cx))
                .into_any_element(),
        };
        div()
            .h_flex()
            .items_start()
            .size_full()
            .when(self.view.is_some(), |this| this.child(self.list(cx)))
            .child(div().flex_1().min_w_0().h_full().child(right))
    }
}

/// Asks whether to lose a test that is not saved.
pub fn ask_to_leave<T>(
    window: &mut Window,
    cx: &mut Context<T>,
) -> impl Future<Output = bool> + use<T> {
    let answer = window.prompt(
        PromptLevel::Warning,
        "Leave without saving the test?",
        Some("What you wrote in it is lost."),
        &["Leave", "Cancel"],
        cx,
    );
    async move { answer.await == Ok(0) }
}

fn body() -> Div {
    div().v_flex().p(px(20.)).gap(px(16.))
}

fn note(text: impl Into<SharedString>, cx: &Context<TestsPane>) -> Div {
    body().child(muted(text, cx).max_w(px(560.)))
}

fn where_saved(file: &TestFile, cx: &Context<TestsPane>) -> Div {
    let text = format!(
        "In {}, in the SQL-on-FHIR test format. `fhir-pipes views test` runs them too, such as in CI.",
        short(&file.path)
    );
    div()
        .v_flex()
        .gap(px(4.))
        .max_w(px(620.))
        .child(section("Where tests are saved"))
        .child(muted(text.replace('`', ""), cx).text_size(px(12.)))
}

/// The expected rows and the view's, with what differs marked.
fn rows_table(view: &[String], expected: &[Value], got: &[Value], cx: &Context<TestsPane>) -> Div {
    let names = columns(view, expected);
    let line = |label: &'static str, row: &Value, other: Option<&Value>| {
        let cells: Vec<AnyElement> = names
            .iter()
            .map(|name| {
                let value = row.get(name);
                let differs = other.is_some_and(|other| other.get(name) != value);
                let (text, faint) = cell(value);
                let text = div()
                    .when(faint, |this| this.text_color(cx.theme().muted_foreground))
                    .when(differs, |this| {
                        this.px(px(5.))
                            .rounded(px(4.))
                            .font_semibold()
                            .bg(cx.theme().danger.opacity(0.12))
                            .text_color(cx.theme().danger)
                    })
                    .truncate()
                    .child(text);
                table_cell().h_flex().child(text).into_any_element()
            })
            .collect();
        div()
            .h_flex()
            .h(px(32.))
            .border_t_1()
            .border_color(cx.theme().border)
            .child(label_cell().font_semibold().child(label))
            .children(cells)
    };
    let nothing = Value::Null;
    let lines: Vec<Div> = compare(expected, got)
        .iter()
        .flat_map(|pair| match pair {
            Line::Both(row) => vec![line("", row, None)],
            Line::Differ { expected, got } => vec![
                line("Expected", expected, Some(got)),
                line("Got", got, Some(expected)),
            ],
            Line::OnlyExpected(row) => vec![line("Missing", row, Some(&nothing))],
            Line::OnlyGot(row) => vec![line("Not expected", row, Some(&nothing))],
        })
        .collect();
    let empty = lines.is_empty();
    card(cx)
        .flex_none()
        .child(
            div()
                .h_flex()
                .h(px(32.))
                .bg(cx.theme().muted)
                .text_color(cx.theme().muted_foreground)
                .child(label_cell())
                .children(names.iter().map(|name| {
                    table_cell()
                        .truncate()
                        .child(SharedString::from(name.clone()))
                })),
        )
        .children(lines)
        .when(empty, |this| {
            this.child(div().p(px(10.)).child(muted("No rows, as expected.", cx)))
        })
}

fn label_cell() -> Div {
    div().flex_none().w(px(110.)).px(px(10.))
}

fn table_cell() -> Div {
    div().flex_1().min_w(px(60.)).px(px(8.)).overflow_hidden()
}

/// What a table shows for a value, and whether it stands for none.
fn cell(value: Option<&Value>) -> (SharedString, bool) {
    match value {
        None => ("no such column".into(), true),
        Some(Value::Null) => ("empty".into(), true),
        Some(Value::String(text)) => (text.clone().into(), false),
        Some(other) => (other.to_string().into(), false),
    }
}

fn is_same(expected: &[Value], got: &[Value]) -> bool {
    compare(expected, got)
        .iter()
        .all(|line| matches!(line, Line::Both(_)))
}

fn other_rows(rows: usize) -> String {
    match rows {
        0 => "no rows".to_string(),
        1 => "another row".to_string(),
        n => format!("{n} rows, and not these"),
    }
}

/// The list in an editor, or what is wrong with it.
fn list_in(
    editor: &Entity<EditorState>,
    what: &str,
    cx: &Context<TestsPane>,
) -> Result<Vec<Value>, String> {
    match serde_json::from_str(editor.read(cx).value().as_ref()) {
        Ok(Value::Array(all)) => Ok(all),
        Ok(_) => Err(format!("{what} must be a list, in [ and ].")),
        Err(e) => Err(format!("{what} are not JSON: {e}")),
    }
}

fn title(test: &Value) -> &str {
    test["title"].as_str().unwrap_or("No title")
}

/// Such as `2 Observations`.
fn resources_note(resources: &[Value]) -> String {
    let first = resources.first().map(|r| &r["resourceType"]);
    let kind = first
        .and_then(Value::as_str)
        .filter(|kind| resources.iter().all(|r| r["resourceType"] == *kind));
    counted(resources.len() as u64, kind.unwrap_or("resource"))
}

fn expects(test: &Value) -> String {
    if test["expectError"] == true {
        return "expects an error".to_string();
    }
    let rows = |n: u64| format!("expects {}", counted(n, "row"));
    match (test["expect"].as_array(), test["expectCount"].as_u64()) {
        (Some(all), _) => rows(all.len() as u64),
        (None, Some(n)) => rows(n),
        _ if test["expectColumns"].is_array() => "expects columns".to_string(),
        _ => "expects no error".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::Root;
    use gpui_kit::{TestAppContext, WindowHandle};
    use std::path::Path;

    const VIEW: &str = r#"{"resourceType": "ViewDefinition", "resource": "Patient",
        "select": [{"column": [{"name": "family", "path": "name.family"}]}]}"#;

    struct Page {
        pane: Entity<TestsPane>,
        window: WindowHandle<Root>,
    }

    impl Page {
        fn open(view: &Path, cx: &mut TestAppContext) -> Page {
            cx.update(gpui_kit::init);
            let mut pane = None;
            let window = cx.add_window(|window, cx| {
                let new = cx.new(|cx| TestsPane::new(Some(view.into()), VIEW.into(), cx));
                pane = Some(new.clone());
                Root::new(new, window, cx)
            });
            let pane = pane.unwrap();
            Page { pane, window }
        }

        fn update<R>(
            &self,
            cx: &mut TestAppContext,
            change: impl FnOnce(&mut TestsPane, &mut Window, &mut Context<TestsPane>) -> R,
        ) -> R {
            cx.update_window(self.window.into(), |_, window, cx| {
                self.pane.update(cx, |pane, cx| change(pane, window, cx))
            })
            .unwrap()
        }

        /// The view gives this row for the test in the form.
        fn gives(&self, family: &str, cx: &mut TestAppContext) {
            self.update(cx, |pane, _, cx| {
                pane.form.as_mut().unwrap().ended = Some(Ok(ended(true, family)));
                cx.notify();
            });
            cx.run_until_parked();
        }
    }

    fn ended(passed: bool, family: &str) -> Ended {
        Ended {
            passed,
            message: None,
            columns: vec!["family".into()],
            rows: Some(vec![json!({"family": family})]),
        }
    }

    #[gpui_kit::test]
    fn a_kept_row_becomes_a_test_that_later_takes_the_new_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = Page::open(&dir.path().join("Names.json"), cx);
        let resource = json!({"resourceType": "Patient", "id": "p1", "gender": "female",
            "name": [{"family": "Okoro"}]});
        page.update(cx, |pane, window, cx| {
            pane.keep(&resource, window, cx);
            assert!(pane.unsaved());
        });

        // The expected rows are the view's until they are changed by hand.
        let expected = |page: &Page, cx: &mut TestAppContext| {
            page.update(cx, |pane, _, cx| {
                list_in(&pane.form.as_ref().unwrap().expected, "", cx).unwrap()
            })
        };
        page.gives("Okoro", cx);
        assert_eq!(expected(&page, cx), [json!({"family": "Okoro"})]);
        page.gives("Bello", cx);
        assert_eq!(expected(&page, cx), [json!({"family": "Bello"})]);
        page.update(cx, |pane, window, cx| {
            let editor = pane.form.as_ref().unwrap().expected.clone();
            editor.update(cx, |e, cx| {
                e.set_value(r#"[{"family": "Musa"}]"#, window, cx)
            });
        });
        page.gives("Okoro", cx);
        assert_eq!(expected(&page, cx), [json!({"family": "Musa"})]);

        page.update(cx, |pane, window, cx| {
            pane.save(cx);
            let form = pane.form.as_ref().unwrap();
            assert!(form.message.problem().contains("what the test is about"));
            let title = form.title.clone();
            title.update(cx, |t, cx| t.set_value("One name", window, cx));
            pane.save(cx);
            assert!(pane.form.is_none() && !pane.unsaved());
            assert_eq!(pane.counts(), (1, 0));
            let saved = &pane.tests()[0];
            assert_eq!(saved["title"], "One name");
            // The view does not read the gender.
            assert!(saved["resources"][0].get("gender").is_none());
            assert_eq!(saved["expect"], json!([{"family": "Musa"}]));

            pane.ran(
                Ok((vec![ended(false, "Okoro")], Duration::from_millis(4))),
                cx,
            );
            assert_eq!(pane.counts(), (1, 1));
            pane.accept(cx);
        });
        let file = TestFile::of_view(&dir.path().join("Names.json")).unwrap();
        assert_eq!(file.tests()[0]["expect"], json!([{"family": "Okoro"}]));
    }

    #[gpui_kit::test]
    fn a_test_is_left_or_deleted_only_when_that_is_wanted(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let view = dir.path().join("Names.json");
        let mut file = TestFile::of_view(&view).unwrap();
        file.change(|tests| tests.extend([json!({"title": "a"}), json!({"title": "b"})]))
            .unwrap();
        let page = Page::open(&view, cx);

        for (answer, is_open) in [("Cancel", true), ("Leave", false)] {
            page.update(cx, |pane, window, cx| {
                if pane.form.is_none() {
                    pane.keep(&json!({}), window, cx);
                }
                pane.leave_form(|_, _| {}, window, cx);
            });
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            page.update(cx, |pane, _, _| assert_eq!(pane.form.is_some(), is_open));
        }

        for (answer, left) in [("Cancel", 2), ("Delete", 1)] {
            page.update(cx, |pane, window, cx| pane.delete(window, cx));
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
            page.update(cx, |pane, _, _| assert_eq!(pane.tests().len(), left));
        }
        page.update(cx, |pane, _, _| assert_eq!(pane.tests()[0]["title"], "b"));
    }

    #[test]
    fn what_a_test_has_is_said_shortly() {
        let of = |kinds: &[&str]| {
            let all: Vec<Value> = kinds.iter().map(|k| json!({"resourceType": k})).collect();
            resources_note(&all)
        };
        assert_eq!(of(&["Patient"]), "1 Patient");
        assert_eq!(of(&["Observation", "Observation"]), "2 Observations");
        assert_eq!(of(&["Observation", "Patient"]), "2 resources");
        assert_eq!(expects(&json!({"expect": []})), "expects 0 rows");
        assert_eq!(expects(&json!({"expectCount": 1})), "expects 1 row");
        assert_eq!(expects(&json!({"expectError": true})), "expects an error");
    }
}
