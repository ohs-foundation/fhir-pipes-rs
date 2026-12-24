// ABOUTME: The builder of the view editor: the resource's fields at the left, the view's columns and lists at the right.
// ABOUTME: Each change is made to the view's JSON by builder.rs, and the editor then checks and runs it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, SharedString, Subscription, Task,
    TestSupportExt as _, Window, div, px, relative,
};
use serde_json::Value;

use crate::builder::{self, Kind, Part};
use crate::fields::{Filled, Node, Types};
use crate::process;
use crate::trial::{self, Problem, Sample};
use crate::ui::{GUTTER, Tone, badge, card, muted, section};
use crate::view_editor::named;

/// The most resources that are read to say how many have a field.
const COUNTED: usize = 2_000;

pub enum Ask {
    /// The view's new JSON.
    Edited(String),
    /// Make the fix of the problem with this number.
    Fix(usize),
}

pub struct BuilderPane {
    text: String,
    /// The view, unless the text is not a JSON object.
    view: Option<Value>,
    /// Whether the view comes with the app, and so cannot be changed.
    pub fixed: bool,
    problems: Vec<Problem>,
    /// The fields of the types that views were of.
    types: HashMap<String, Result<Types, String>>,
    loading: Option<(String, Task<()>)>,
    sample: Option<Arc<Sample>>,
    filled: Filled,
    counting: Option<Task<()>>,
    /// The keys of the fields that are open.
    open: HashSet<String>,
    show_empty: bool,
    find: Entity<InputState>,
    form: Option<Form>,
    /// The view's JSON before each change that was made here.
    before: Vec<String>,
    _subscription: Subscription,
}

/// The part of the view that is being changed.
struct Form {
    at: String,
    /// The text fields of that part.
    fields: Vec<(&'static str, Entity<InputState>)>,
    /// Whether anything was typed in them.
    changed: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Ask> for BuilderPane {}

impl BuilderPane {
    pub fn new(text: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Find a field"));
        let subscription = cx.subscribe(&find, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = BuilderPane {
            text: String::new(),
            view: None,
            fixed: false,
            problems: Vec::new(),
            types: HashMap::new(),
            loading: None,
            sample: None,
            filled: Filled::default(),
            counting: None,
            open: HashSet::new(),
            show_empty: false,
            find,
            form: None,
            before: Vec::new(),
            _subscription: subscription,
        };
        this.set_text(text, cx);
        this
    }

    /// The view was changed elsewhere, such as in its JSON.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.text == text {
            return;
        }
        self.view = serde_json::from_str(&text).ok().filter(Value::is_object);
        self.text = text;
        self.form = None;
        self.before.clear();
        self.load_types(cx);
        cx.notify();
    }

    /// What came of the last trial.
    pub fn set_trial(
        &mut self,
        problems: Vec<Problem>,
        sample: Option<Arc<Sample>>,
        cx: &mut Context<Self>,
    ) {
        self.problems = problems;
        let same = match (&self.sample, &sample) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (_, None) => true,
            (None, Some(_)) => false,
        };
        if !same && let Some(sample) = sample {
            self.sample = Some(sample.clone());
            let counting = cx
                .background_executor()
                .spawn(async move { Filled::of(sample.lines().take(COUNTED)) });
            self.counting = Some(cx.spawn(async move |this, cx| {
                let filled = counting.await;
                let _ = this.update(cx, |this, cx| {
                    this.filled = filled;
                    this.counting = None;
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    fn resource(&self) -> &str {
        let view = self.view.as_ref();
        view.and_then(|view| view["resource"].as_str())
            .unwrap_or_default()
    }

    fn load_types(&mut self, cx: &mut Context<Self>) {
        let resource = self.resource().to_string();
        let known = self.types.contains_key(&resource);
        let coming = self.loading.as_ref().is_some_and(|(r, _)| *r == resource);
        if resource.is_empty() || known || coming {
            return;
        }
        let loading = trial::fields(process::program(), resource.clone());
        let loading = cx.background_executor().spawn(loading);
        let name = resource.clone();
        let task = cx.spawn(async move |this, cx| {
            let types = loading.await;
            let _ = this.update(cx, |this, cx| {
                this.types.insert(name, types);
                this.loading = None;
                cx.notify();
            });
        });
        self.loading = Some((resource, task));
    }

    /// Changes the view and hands on its new JSON.
    fn change<R>(
        &mut self,
        change: impl FnOnce(&mut Value) -> R,
        cx: &mut Context<Self>,
    ) -> Option<R> {
        if self.fixed {
            return None;
        }
        let view = self.view.as_mut()?;
        let done = change(view);
        // What is typed in the fields of one part is one change.
        let typed = self.form.as_mut().map(|form| &mut form.changed);
        if !typed.is_some_and(|changed| std::mem::replace(changed, true)) {
            self.before.push(self.text.clone());
        }
        self.text = builder::text(view);
        cx.emit(Ask::Edited(self.text.clone()));
        self.load_types(cx);
        cx.notify();
        Some(done)
    }

    /// Takes back the last change that was made here.
    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.before.pop() else {
            return;
        };
        let before = std::mem::take(&mut self.before);
        self.set_text(text, cx);
        self.before = before;
        cx.emit(Ask::Edited(self.text.clone()));
    }

    /// Opens the text fields of the part at `at`.
    fn edit(
        &mut self,
        at: String,
        fields: &[&'static str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(part) = self.view.as_ref().and_then(|view| view.pointer(&at)) else {
            return;
        };
        if self.fixed {
            return;
        }
        let fields: Vec<(&'static str, Entity<InputState>)> = fields
            .iter()
            .map(|field| {
                let value = part[field].as_str().unwrap_or_default().to_string();
                let example = match *field {
                    "name" => "family",
                    "path" => "name.first().family",
                    "type" => "Not set",
                    "resource" => "Patient",
                    _ => "name",
                };
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(example)
                        .default_value(value)
                });
                (*field, input)
            })
            .collect();
        let subscriptions = fields.iter().map(|(field, input)| {
            let (at, field) = (at.clone(), *field);
            cx.subscribe(
                input,
                move |this, input, event: &InputEvent, cx| match event {
                    // A resource type is only one when it is whole.
                    InputEvent::Change if field != "resource" => {
                        let text = input.read(cx).value().trim().to_string();
                        this.change(|view| builder::set_text(view, &at, field, &text), cx);
                    }
                    InputEvent::PressEnter { .. } => this.done(cx),
                    _ => {}
                },
            )
        });
        let subscriptions = subscriptions.collect();
        // The path is what a new column lacks.
        let empty = |(_, input): &&(&str, Entity<InputState>)| input.read(cx).value().is_empty();
        let first = fields.iter().find(empty).or(fields.first());
        if let Some((_, input)) = first {
            input
                .clone()
                .update(cx, |input, cx| input.focus(window, cx));
        }
        self.form = Some(Form {
            at,
            fields,
            changed: false,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn done(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.form.take()
            && let [("resource", input)] = form.fields.as_slice()
        {
            let resource = input.read(cx).value().trim().to_string();
            if !resource.is_empty() && resource != self.resource() {
                self.change(
                    |view| builder::set_text(view, "", "resource", &resource),
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn remove(&mut self, at: &str, cx: &mut Context<Self>) {
        self.form = None;
        self.change(|view| builder::remove(view, at), cx);
    }

    /// Moves the column being changed, and goes on changing it there.
    fn shift(&mut self, at: &str, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.form = None;
        if let Some(to) = self.change(|view| builder::shift(view, at, down), cx) {
            self.edit(to, &["name", "path", "type"], window, cx);
        }
    }

    fn types(&self) -> Option<&Types> {
        self.types.get(self.resource())?.as_ref().ok()
    }

    /// The field, or its fields: a value becomes a column, and another opens.
    fn choose(&mut self, node: &Node, cx: &mut Context<Self>) {
        if node.is_value() {
            self.form = None;
            self.change(|view| builder::add_field(view, node), cx);
        } else {
            self.toggle(&node.key(), cx);
        }
    }

    fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open.remove(key) {
            self.open.insert(key.to_string());
        }
        cx.notify();
    }

    /// Adds the rows of a list, with its first few fields that have values.
    fn add_list(&mut self, list: &Node, cx: &mut Context<Self>) {
        let first: Vec<Node> = match self.types() {
            _ if list.is_value() => vec![list.clone()],
            Some(types) => {
                let fields = types.under(Some(list), &self.filled);
                let usable = |node: &Node| node.is_value() && !node.name().ends_with("xtension");
                let mut usable: Vec<Node> = fields.into_iter().filter(usable).collect();
                usable.sort_by_key(|node| std::cmp::Reverse(self.filled.count(&node.key())));
                usable.truncate(3);
                usable
            }
            None => Vec::new(),
        };
        self.form = None;
        self.change(|view| builder::add_list(view, list, &first), cx);
    }

    /// The fields to show, each with how deep it is.
    fn shown_fields(&self, find: &str) -> Vec<(usize, Node)> {
        let Some(types) = self.types() else {
            return Vec::new();
        };
        let mut shown = Vec::new();
        self.add_fields(types, None, 0, &find.to_lowercase(), &mut shown);
        shown
    }

    fn add_fields(
        &self,
        types: &Types,
        node: Option<&Node>,
        depth: usize,
        find: &str,
        shown: &mut Vec<(usize, Node)>,
    ) {
        for node in types.under(node, &self.filled) {
            let key = node.key();
            let has = self.filled.count(&key) > 0;
            let hidden = self.filled.resources > 0 && !has && !self.show_empty;
            if find.is_empty() {
                if hidden {
                    continue;
                }
                shown.push((depth, node.clone()));
                if self.open.contains(&key) {
                    self.add_fields(types, Some(&node), depth + 1, find, shown);
                }
                continue;
            }
            // Types lead to each other without end, so fields that no
            // resource has are only looked at near the top.
            if node.name().to_lowercase().contains(find) {
                shown.push((0, node.clone()));
            }
            if node.opens && (has || depth == 0) {
                self.add_fields(types, Some(&node), depth + 1, find, shown);
            }
        }
    }

    fn field_list(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let find = self.find.read(cx).value().trim().to_string();
        let used = self.view.as_ref().map(builder::used).unwrap_or_default();
        let rows: Vec<AnyElement> = self
            .shown_fields(&find)
            .into_iter()
            .enumerate()
            .map(|(i, (depth, node))| {
                self.field(i, depth, node, &used, !find.is_empty(), cx)
                    .into_any_element()
            })
            .collect();
        let note = match self.types.get(self.resource()) {
            Some(Err(why)) => Some(why.clone()),
            None if self.loading.is_some() => Some("Reading the fields…".to_string()),
            Some(Ok(_)) if rows.is_empty() => Some("No field has that name.".to_string()),
            _ => None,
        };
        let counted = self.filled.resources > 0;
        let title = match self.resource() {
            "" => "Fields".to_string(),
            resource => format!("{resource} fields"),
        };
        div()
            .v_flex()
            .flex_none()
            .w(relative(0.32))
            .max_w(px(280.))
            .h_full()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .v_flex()
                    .flex_none()
                    .gap(px(8.))
                    .p(px(14.))
                    .pb(px(6.))
                    .child(
                        div()
                            .h_flex()
                            .child(section(title).flex_1().truncate())
                            .when(counted, |this| {
                                this.child(muted("Filled in", cx).text_size(px(12.)))
                            }),
                    )
                    .child(Input::new(&self.find).small().cleanable(true)),
            )
            .child(
                div()
                    .id("fields")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .px(px(8.))
                    .children(note.map(|note| div().p(px(6.)).child(muted(note, cx))))
                    .children(rows),
            )
            .when(counted, |this| {
                this.child(
                    div()
                        .flex_none()
                        .px(px(14.))
                        .py(px(8.))
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            Checkbox::new("show-empty")
                                .label("Show fields with no values")
                                .checked(self.show_empty)
                                .on_click(cx.listener(|this, checked, _, cx| {
                                    this.show_empty = *checked;
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    fn field(
        &self,
        i: usize,
        depth: usize,
        node: Node,
        used: &HashSet<String>,
        whole: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = node.key();
        let is_open = self.open.contains(&key);
        let label = match node.is_value() {
            true => format!("Add {key}"),
            false => format!("Open {key}"),
        };
        let caret = div()
            .flex_none()
            .w(px(16.))
            .when(node.opens && !whole, |this| {
                let icon = match is_open {
                    true => IconName::ChevronDown,
                    false => IconName::ChevronRight,
                };
                let key = key.clone();
                this.child(
                    div()
                        .id(("caret", i))
                        .child(Icon::new(icon).xsmall())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(&key, cx);
                        })),
                )
            });
        let name = if whole {
            key.clone()
        } else {
            node.name().to_string()
        };
        div()
            .id(("field", i))
            .test_support()
            .aria_label(SharedString::from(label))
            .h_flex()
            .h(px(25.))
            .gap(px(4.))
            .pl(px(4. + 14. * depth as f32))
            .pr(px(6.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(cx.theme().muted))
            .child(caret)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.))
                    .when(used.contains(&key), |this| {
                        this.font_semibold().text_color(cx.theme().link)
                    })
                    .child(name),
            )
            .child(
                muted(node.about(), cx)
                    .text_size(px(11.))
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .child(muted(self.filled.percent(&key), cx).text_size(px(11.)))
            .on_click(cx.listener(move |this, _, _, cx| this.choose(&node, cx)))
    }

    /// The text fields of the part that is being changed.
    fn form_for(&self, at: &str) -> Option<&Form> {
        self.form.as_ref().filter(|form| form.at == at)
    }

    fn input(form: &Form, field: &str) -> Option<Input> {
        let mut fields = form.fields.iter();
        let (_, input) = fields.find(|(name, _)| *name == field)?;
        Some(Input::new(input).small())
    }

    fn done_button(cx: &Context<Self>) -> Button {
        Button::new("done")
            .small()
            .label("Done")
            .on_click(cx.listener(|this, _, _, cx| this.done(cx)))
    }

    /// The resource type and the conditions, above the columns.
    fn top(&self, view: &Value, cx: &Context<Self>) -> Div {
        let label = |text: &'static str| muted(text, cx).flex_none().w(px(90.));
        let line = || div().h_flex().min_h(px(32.)).gap(px(10.));
        let resource = line().child(label("One row per"));
        let resource = match self.form_for("") {
            Some(form) => resource
                .children(Self::input(form, "resource").map(|i| div().w(px(260.)).child(i)))
                .child(Self::done_button(cx)),
            None => resource
                .child(section(self.resource().to_string()).flex_1())
                .when(!self.fixed, |this| {
                    this.child(
                        Button::new("change-resource")
                            .small()
                            .label("Change…")
                            .accessibility_label("Change the resource type")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit(String::new(), &["resource"], window, cx)
                            })),
                    )
                }),
        };
        let conditions = builder::conditions(view);
        let lines = conditions.iter().enumerate().map(|(i, path)| {
            let at = format!("/where/{i}");
            let line = line().child(label(if i == 0 { "Only where" } else { "and" }));
            let gone = at.clone();
            let remove = Button::new(("remove-condition", i))
                .small()
                .label("Remove")
                .accessibility_label("Remove the condition")
                .on_click(cx.listener(move |this, _, _, cx| this.remove(&gone, cx)));
            match self.form_for(&at) {
                Some(form) => line
                    .children(Self::input(form, "path").map(|i| div().flex_1().child(i)))
                    .child(remove)
                    .child(Self::done_button(cx)),
                None => line.child(mono(path.clone(), cx).flex_1().min_w_0()).when(
                    !self.fixed,
                    |this| {
                        this.child(
                            Button::new(("edit-condition", i))
                                .small()
                                .label("Edit…")
                                .accessibility_label("Edit the condition")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit(at.clone(), &["path"], window, cx)
                                })),
                        )
                    },
                ),
            }
        });
        let add = Button::new("add-condition")
            .small()
            .label("Add a condition…")
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(at) = this.change(builder::add_condition, cx) {
                    this.edit(at, &["path"], window, cx);
                }
            }));
        let none = conditions.is_empty().then(|| {
            line()
                .child(label("Only where"))
                .child(muted("All of them", cx).flex_1())
        });
        div()
            .v_flex()
            .gap(px(4.))
            .child(resource)
            .children(lines)
            .children(none.map(|none| match self.fixed {
                true => none,
                false => none.child(add),
            }))
    }

    /// The problems about the part at `at`, but not those about its parts.
    fn problems_at<'a>(&'a self, at: &'a str) -> impl Iterator<Item = (usize, &'a Problem)> {
        self.problems.iter().enumerate().filter(move |(_, p)| {
            let rest = p.pointer.as_deref().and_then(|p| p.strip_prefix(at));
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    fn problem(&self, i: usize, problem: &Problem, cx: &Context<Self>) -> Div {
        let color = match problem.error {
            true => cx.theme().danger,
            false => cx.theme().warning,
        };
        div()
            .h_flex()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(color)
            .child(div().min_w_0().child(named(&problem.message)))
            .when(!self.fixed, |this| {
                this.children(problem.replacement.as_ref().map(|replacement| {
                    Button::new(("fix", i))
                        .xsmall()
                        .label(format!("Change to {replacement}"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Fix(i))))
                }))
            })
    }

    fn table(&self, parts: &[Part], cx: &Context<Self>) -> Div {
        let rows = parts.iter().enumerate().filter_map(|(i, part)| match part {
            Part::Group {
                kind: Kind::Plain, ..
            } => None,
            Part::Group { at, depth, kind } => Some(self.group(i, at, *depth, kind, cx)),
            Part::Column {
                at,
                depth,
                name,
                path,
                ty,
            } => Some(self.column(i, at, *depth, [name, path, ty], cx)),
        });
        let head = div()
            .h_flex()
            .h(px(32.))
            .px(px(10.))
            .gap(px(10.))
            .bg(cx.theme().muted)
            .text_color(cx.theme().muted_foreground)
            .child(name_cell().child("Column"))
            .child(path_cell().child("FHIRPath"))
            .child(type_cell().child("Type"))
            .child(check_cell().child("Check"));
        card(cx).flex_none().child(head).children(rows)
    }

    fn column(
        &self,
        i: usize,
        at: &str,
        depth: usize,
        [name, path, ty]: [&String; 3],
        cx: &Context<Self>,
    ) -> AnyElement {
        let problems: Vec<(usize, &Problem)> = self.problems_at(at).collect();
        let worst = problems.iter().find(|(_, p)| p.error).or(problems.first());
        let check = worst.map(|(_, problem)| {
            let tone = if problem.error {
                Tone::Problem
            } else {
                Tone::Warning
            };
            let text = problem.code.clone();
            badge(text.unwrap_or_else(|| "Error".to_string()), tone, cx)
        });
        let messages: Vec<Div> = problems
            .iter()
            .map(|(i, problem)| self.problem(*i, problem, cx))
            .collect();
        let row = div()
            .v_flex()
            .gap(px(6.))
            .px(px(10.))
            .py(px(7.))
            .border_t_1()
            .border_color(cx.theme().border);
        let indent = px(18. * depth as f32);
        let Some(form) = self.form_for(at) else {
            let to_edit = at.to_string();
            return row
                .id(("column", i))
                .test_support()
                .aria_label(SharedString::from(format!("Column {name}")))
                .when(!self.fixed, |this| {
                    this.cursor_pointer()
                        .hover(|s| s.bg(cx.theme().muted))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit(to_edit.clone(), &["name", "path", "type"], window, cx)
                        }))
                })
                .child(
                    div()
                        .h_flex()
                        .items_start()
                        .gap(px(10.))
                        .child(name_cell().pl(indent).font_semibold().child(name.clone()))
                        .child(path_cell().child(mono(path.clone(), cx)))
                        .child(type_cell().child(ty.clone()))
                        .child(check_cell().children(check)),
                )
                .children(messages)
                .into_any_element();
        };
        let (up, down, gone) = (at.to_string(), at.to_string(), at.to_string());
        row.bg(cx.theme().list_active)
            .child(
                div()
                    .h_flex()
                    .gap(px(10.))
                    .child(name_cell().pl(indent).children(Self::input(form, "name")))
                    .child(path_cell().children(Self::input(form, "path")))
                    .child(type_cell().children(Self::input(form, "type")))
                    .child(check_cell().children(check)),
            )
            .children(messages)
            .child(
                div()
                    .h_flex()
                    .gap(px(8.))
                    .child(Self::done_button(cx))
                    .child(Button::new("up").small().label("Move up").on_click(
                        cx.listener(move |this, _, window, cx| this.shift(&up, false, window, cx)),
                    ))
                    .child(Button::new("down").small().label("Move down").on_click(
                        cx.listener(move |this, _, window, cx| this.shift(&down, true, window, cx)),
                    ))
                    .child(
                        Button::new("remove-column")
                            .small()
                            .label("Remove")
                            .accessibility_label("Remove the column")
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(&gone, cx))),
                    ),
            )
            .into_any_element()
    }

    /// The heading of the columns that come from a list.
    fn group(
        &self,
        i: usize,
        at: &str,
        depth: usize,
        kind: &Kind,
        cx: &Context<Self>,
    ) -> AnyElement {
        let row = div()
            .h_flex()
            .flex_wrap()
            .gap(px(8.))
            .px(px(10.))
            .py(px(7.))
            .pl(px(10. + 18. * depth as f32))
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted.opacity(0.5));
        let (path, keep) = match kind {
            Kind::Each { path, keep } => (path, *keep),
            Kind::Repeat(paths) => {
                return row
                    .child("One row per item, at any depth, of")
                    .child(mono(paths.clone(), cx))
                    .into_any_element();
            }
            Kind::Union | Kind::Plain => {
                return row
                    .child("Rows of each of these, one after the other")
                    .into_any_element();
            }
        };
        let field = if keep { "forEachOrNull" } else { "forEach" };
        let errors: Vec<Div> = self
            .problems
            .iter()
            .enumerate()
            .filter(|(_, p)| p.pointer.as_deref() == Some(&format!("{at}/{field}")))
            .map(|(i, problem)| self.problem(i, problem, cx).w_full())
            .collect();
        let row = row.child("One row per item of");
        let Some(form) = self.form_for(at) else {
            let to_edit = at.to_string();
            return row
                .id(("group", i))
                .test_support()
                .aria_label(SharedString::from(format!("List {path}")))
                .when(!self.fixed, |this| {
                    this.cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit(to_edit.clone(), &[field], window, cx)
                        }))
                })
                .child(mono(path.clone(), cx).font_semibold())
                .when(keep, |this| {
                    this.child(muted("and one row when there are none", cx))
                })
                .children(errors)
                .into_any_element();
        };
        let (kept, add, gone) = (at.to_string(), at.to_string(), at.to_string());
        row.bg(cx.theme().list_active)
            .children(Self::input(form, field).map(|i| div().flex_1().min_w(px(160.)).child(i)))
            .child(
                Checkbox::new("keep-empty")
                    .label("One row when there are none")
                    .checked(keep)
                    .on_click(cx.listener(move |this, checked: &bool, window, cx| {
                        let checked = *checked;
                        this.form = None;
                        this.change(|view| builder::keep_empty(view, &kept, checked), cx);
                        let field = if checked { "forEachOrNull" } else { "forEach" };
                        this.edit(kept.clone(), &[field], window, cx);
                    })),
            )
            .child(
                Button::new("add-column-here")
                    .small()
                    .label("Add column")
                    .accessibility_label("Add a column to the list")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_column(Some(&add), window, cx)
                    })),
            )
            .child(
                Button::new("remove-list")
                    .small()
                    .label("Remove")
                    .accessibility_label("Remove the list and its columns")
                    .on_click(cx.listener(move |this, _, _, cx| this.remove(&gone, cx))),
            )
            .child(Self::done_button(cx))
            .children(errors)
            .into_any_element()
    }

    fn add_column(&mut self, group: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.change(|view| builder::add_column(view, group), cx) {
            self.edit(at, &["name", "path", "type"], window, cx);
        }
    }

    /// The lists that rows can be made of: the resource's and those in its
    /// groups, without those that no resource has.
    fn lists(&self) -> Vec<Node> {
        let Some(types) = self.types() else {
            return Vec::new();
        };
        let has = |node: &Node| self.filled.resources == 0 || self.filled.count(&node.key()) > 0;
        let mut lists = Vec::new();
        for node in types.under(None, &self.filled).into_iter().filter(has) {
            let is_list = node.steps.last().is_some_and(|step| step.list);
            // Without data, only the resource's own lists are not too many.
            if node.opens && self.filled.resources > 0 {
                let inside = types.under(Some(&node), &self.filled).into_iter();
                let inside = inside.filter(|n| has(n) && n.steps.last().is_some_and(|s| s.list));
                let inside: Vec<Node> = inside.collect();
                if is_list {
                    lists.push(node);
                }
                lists.extend(inside);
            } else if is_list {
                lists.push(node);
            }
        }
        lists.retain(|node| !node.name().ends_with("xtension") && node.name() != "contained");
        lists
    }

    fn add_buttons(&self, cx: &Context<Self>) -> Div {
        let lists = self.lists();
        let this = cx.entity();
        div()
            .h_flex()
            .gap(px(8.))
            .child(
                Button::new("add-column")
                    .label("Add column")
                    .on_click(cx.listener(|this, _, window, cx| this.add_column(None, window, cx))),
            )
            .when(!lists.is_empty(), |row| {
                row.child(
                    Button::new("add-list")
                        .label("Add a list, one row per item…")
                        .dropdown_menu(move |menu, _, _| {
                            lists.iter().fold(menu, |menu, list| {
                                let (this, list) = (this.clone(), list.clone());
                                menu.item(PopupMenuItem::new(list.key()).on_click(
                                    move |_, _, cx| {
                                        this.update(cx, |this, cx| this.add_list(&list, cx));
                                    },
                                ))
                            })
                        }),
                )
            })
            .when(!self.before.is_empty(), |row| {
                row.child(
                    Button::new("undo")
                        .label("Undo")
                        .accessibility_label("Undo the last change")
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
            })
    }
}

impl Render for BuilderPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let right = div()
            .id("builder")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll();
        let right = match &self.view {
            None => right.child(div().p(GUTTER).child(muted(
                "The view is not JSON yet. Its problem is under JSON.",
                cx,
            ))),
            Some(view) => {
                let parts = builder::parts(view);
                let in_table = |p: &Problem| {
                    let at = p.pointer.as_deref().unwrap_or_default();
                    at.contains("/column/") || at.ends_with("/forEach") || at.ends_with("OrNull")
                };
                // The others are about the view, or about a part not listed.
                let others = self.problems.iter().enumerate();
                let others = others.filter(|(_, p)| !in_table(p));
                let others: Vec<Div> = others.map(|(i, p)| self.problem(i, p, cx)).collect();
                right.child(
                    div()
                        .v_flex()
                        .p(px(16.))
                        .gap(px(12.))
                        .child(self.top(view, cx))
                        .children(others)
                        .child(self.table(&parts, cx))
                        .when(!self.fixed, |this| this.child(self.add_buttons(cx))),
                )
            }
        };
        div()
            .h_flex()
            .items_start()
            .size_full()
            .child(self.field_list(cx))
            .child(right)
    }
}

fn mono(text: impl Into<SharedString>, cx: &Context<BuilderPane>) -> Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(px(12.))
        .child(text.into())
}

fn name_cell() -> Div {
    div()
        .flex_none()
        .w(relative(0.28))
        .max_w(px(150.))
        .overflow_hidden()
}

fn path_cell() -> Div {
    div().flex_1().min_w_0()
}

fn type_cell() -> Div {
    div()
        .flex_none()
        .w(relative(0.18))
        .max_w(px(100.))
        .overflow_hidden()
}

fn check_cell() -> Div {
    div().flex_none().w(px(60.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::tests::types;
    use gpui_kit::component::Root;
    use gpui_kit::{TestAppContext, WindowHandle};
    use serde_json::json;
    use std::cell::RefCell;
    use std::rc::Rc;

    const VIEW: &str = r#"{"resource": "Observation", "status": "draft", "select": [
        {"column": [{"name": "id", "path": "getResourceKey()"}]}]}"#;

    struct Page {
        pane: Entity<BuilderPane>,
        window: WindowHandle<Root>,
        edits: Rc<RefCell<Vec<String>>>,
    }

    impl Page {
        fn open(cx: &mut TestAppContext) -> Page {
            cx.update(gpui_kit::init);
            let mut pane = None;
            let window = cx.add_window(|window, cx| {
                let p = cx.new(|cx| {
                    let mut pane = BuilderPane::new(VIEW.into(), window, cx);
                    pane.loading = None;
                    pane.types.insert("Observation".into(), Ok(types()));
                    pane.filled = crate::fields::tests::filled();
                    pane
                });
                pane = Some(p.clone());
                Root::new(p, window, cx)
            });
            let pane = pane.unwrap();
            let edits = Rc::new(RefCell::new(Vec::new()));
            let seen = edits.clone();
            cx.update(|cx| {
                cx.subscribe(&pane, move |_, ask, _| {
                    if let Ask::Edited(text) = ask {
                        seen.borrow_mut().push(text.clone());
                    }
                })
                .detach();
            });
            Page {
                pane,
                window,
                edits,
            }
        }

        fn update<R>(
            &self,
            cx: &mut TestAppContext,
            change: impl FnOnce(&mut BuilderPane, &mut Window, &mut Context<BuilderPane>) -> R,
        ) -> R {
            cx.update_window(self.window.into(), |_, window, cx| {
                self.pane.update(cx, |pane, cx| change(pane, window, cx))
            })
            .unwrap()
        }

        /// The view as the editor last got it.
        fn view(&self) -> Value {
            serde_json::from_str(self.edits.borrow().last().unwrap()).unwrap()
        }
    }

    fn shown(pane: &BuilderPane, find: &str) -> Vec<String> {
        let fields = pane.shown_fields(find).into_iter();
        fields
            .map(|(depth, n)| format!("{depth} {}", n.key()))
            .collect()
    }

    #[gpui_kit::test]
    fn a_field_that_is_chosen_becomes_a_column(cx: &mut TestAppContext) {
        let page = Page::open(cx);
        page.update(cx, |pane, _, cx| {
            // Those with no value in the sample are left out.
            let top = ["0 id", "0 status", "0 component", "0 valueQuantity"];
            assert_eq!(shown(pane, ""), top);
            let fields = pane.shown_fields("");
            pane.choose(&fields[1].1, cx);
            pane.choose(&fields[2].1, cx);
            assert_eq!(shown(pane, "")[3], "1 component.valueQuantity");
            assert_eq!(
                shown(pane, "quantity"),
                Vec::<String>::new(),
                "a type is not a name"
            );
            assert_eq!(shown(pane, "unit").len(), 2);
            pane.show_empty = true;
            assert!(shown(pane, "").contains(&"0 subject".to_string()));
        });
        let view = page.view();
        assert_eq!(view["select"][0]["column"][1]["path"], "status");
        assert_eq!(view["status"], "draft");
    }

    #[gpui_kit::test]
    fn the_text_fields_change_the_part_they_are_for(cx: &mut TestAppContext) {
        let page = Page::open(cx);
        let type_in = |field: usize, text: &str, cx: &mut TestAppContext| {
            let text = text.to_string();
            page.update(cx, |pane, window, cx| {
                let input = pane.form.as_ref().unwrap().fields[field].1.clone();
                input.update(cx, |input, cx| input.replace_all(text, window, cx));
            });
            cx.run_until_parked();
        };
        page.update(cx, |pane, window, cx| pane.add_column(None, window, cx));
        type_in(1, "status", cx);
        page.update(cx, |pane, window, cx| {
            pane.shift("/select/0/column/1", false, window, cx);
        });
        type_in(0, "state", cx);
        assert_eq!(
            page.view()["select"][0]["column"],
            json!([{"name": "state", "path": "status"},
                {"name": "id", "path": "getResourceKey()"}])
        );

        // The letters of the new name are one change, and the move another.
        let names = |page: &Page| {
            let columns = page.view()["select"][0]["column"].clone();
            let names = columns.as_array().unwrap().iter();
            names
                .map(|c| c["name"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        page.update(cx, |pane, _, cx| pane.undo(cx));
        assert_eq!(names(&page), ["column", "id"]);
        page.update(cx, |pane, _, cx| pane.undo(cx));
        assert_eq!(names(&page), ["id", "column"]);
        page.update(cx, |pane, _, cx| (0..5).for_each(|_| pane.undo(cx)));
        assert_eq!(names(&page), ["id"]);

        // A resource type is taken when it is whole.
        let edits = page.edits.borrow().len();
        page.update(cx, |pane, window, cx| {
            pane.edit(String::new(), &["resource"], window, cx);
        });
        type_in(0, "Patient", cx);
        assert_eq!(page.edits.borrow().len(), edits);
        page.update(cx, |pane, _, cx| {
            pane.types
                .insert("Patient".into(), Err("not asked for here".into()));
            pane.done(cx);
        });
        assert_eq!(page.view()["resource"], "Patient");
    }

    #[gpui_kit::test]
    fn a_list_gives_rows_and_an_included_view_stays_as_it_is(cx: &mut TestAppContext) {
        let page = Page::open(cx);
        page.update(cx, |pane, _, cx| {
            let lists = pane.lists();
            assert_eq!(lists.len(), 1);
            pane.add_list(&lists[0], cx);
        });
        assert_eq!(page.view()["select"][1]["forEach"], "component");
        let edits = page.edits.borrow().len();
        page.update(cx, |pane, window, cx| {
            pane.fixed = true;
            pane.remove("/select/1", cx);
            pane.edit("/select/1".into(), &["forEach"], window, cx);
            assert!(pane.form.is_none());
        });
        assert_eq!(page.edits.borrow().len(), edits);
    }
}
