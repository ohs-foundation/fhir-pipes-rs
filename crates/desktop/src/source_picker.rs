// ABOUTME: The page that lists what a DHIS2 server has, to choose the indicators or org unit levels to import.
// ABOUTME: The lists are what `fhir-pipes dhis2 list --format json` prints.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, EventEmitter, SharedString, Subscription, Window, div, px};
use serde::Deserialize;

use crate::jobs::thousands;
use crate::process::{self, Event, Outcome, Run};
use crate::source_form::source_secret;
use crate::sources::{Chosen, Level, List, Source};
use crate::ui::{Message, body, card, follow, header, muted, output_lines, page};

/// A server can have thousands of data elements; the filter finds the rest.
const ROWS_SHOWN: usize = 200;

/// What is chosen on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    Indicators(Vec<Chosen>),
    Levels(Vec<Level>),
}

/// The page is finished.
pub enum Picked {
    Use(Choice),
    Cancelled,
}

/// One entry of a list, as the command prints it.
#[derive(Debug, Clone, Deserialize)]
struct Entry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    level: u32,
    name: String,
    count: Option<u64>,
}

pub struct SourcePicker {
    source: Source,
    choice: Choice,
    /// The list that is shown, for indicators.
    list: Entity<SelectState<Vec<&'static str>>>,
    entries: Vec<Entry>,
    filter: Entity<InputState>,
    run: Option<Run>,
    /// Counts the lists asked for; what an earlier one still prints is
    /// ignored.
    asked: usize,
    printed: String,
    message: Message,
    lines: Vec<SharedString>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Picked> for SourcePicker {}

impl SourcePicker {
    /// Lists what `source` has, with `choice` already chosen.
    pub fn new(
        source: Source,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find by name"));
        let list = cx.new(|cx| {
            let titles = List::ALL.map(List::title).to_vec();
            SelectState::new(titles, Some(IndexPath::default()), window, cx)
        });
        let subscriptions = [
            cx.observe(&filter, |_, _, cx| cx.notify()),
            cx.subscribe(&list, |this, _, _: &SelectEvent<Vec<&'static str>>, cx| {
                this.ask(cx)
            }),
        ];
        let mut picker = SourcePicker {
            source,
            choice,
            list,
            entries: Vec::new(),
            filter,
            run: None,
            asked: 0,
            printed: String::new(),
            message: Message::None,
            lines: Vec::new(),
            _subscriptions: subscriptions,
        };
        picker.ask(cx);
        picker
    }

    fn list(&self, cx: &Context<Self>) -> List {
        let row = self.list.read(cx).selected_index(cx);
        List::ALL[row.map_or(0, |i| i.row)]
    }

    /// Asks the server for the selected list.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        self.run = None;
        self.entries.clear();
        self.printed.clear();
        self.lines.clear();
        self.message = Message::Info("Asking DHIS2…".into());
        cx.notify();
        let asked = self.asked;
        let list = self.list(cx);
        let secret = source_secret(&self.source, cx);
        cx.spawn(async move |this, cx| {
            let secret = secret.await;
            let _ = this.update(cx, |this, cx| {
                if this.asked != asked {
                    return;
                }
                let started = secret.and_then(|secret| {
                    process::start(&match this.choice {
                        Choice::Indicators(_) => this.source.list_of(list, &secret),
                        Choice::Levels(_) => this.source.list_levels(&secret),
                    })
                });
                match started {
                    Ok((run, events)) => {
                        this.run = Some(run);
                        follow(events, cx, move |this, event, _| {
                            if this.asked == asked {
                                this.on_event(event);
                            }
                        });
                    }
                    Err(why) => this.message = Message::Problem(why.into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Out(line) => self.printed.push_str(&line),
            Event::Err(line) => self.lines.push(line.into()),
            Event::Ended(outcome) => {
                self.run = None;
                self.message = match (outcome, serde_json::from_str(&self.printed)) {
                    (Outcome::Succeeded, Ok(entries)) => {
                        self.entries = entries;
                        self.lines.clear();
                        Message::None
                    }
                    _ => Message::Problem("DHIS2 did not give the list.".into()),
                };
            }
        }
    }

    fn is_chosen(&self, list: List, entry: &Entry) -> bool {
        match &self.choice {
            Choice::Indicators(all) => all.iter().any(|c| (c.list, &c.id) == (list, &entry.id)),
            Choice::Levels(all) => all.iter().any(|l| l.level == entry.level),
        }
    }

    fn choose(&mut self, list: List, entry: &Entry, chosen: bool) {
        match &mut self.choice {
            Choice::Indicators(all) => {
                all.retain(|c| (c.list, &c.id) != (list, &entry.id));
                if chosen {
                    all.push(Chosen {
                        list,
                        id: entry.id.clone(),
                        name: entry.name.trim().to_string(),
                    });
                }
            }
            Choice::Levels(all) => {
                all.retain(|l| l.level != entry.level);
                if chosen {
                    all.push(Level {
                        level: entry.level,
                        name: entry.name.trim().to_string(),
                    });
                    all.sort_by_key(|l| l.level);
                }
            }
        }
    }

    /// The entries whose name has the text of the filter in it.
    fn matching(&self, filter: &str) -> Vec<&Entry> {
        let filter = filter.trim().to_lowercase();
        self.entries
            .iter()
            .filter(|e| e.name.to_lowercase().contains(&filter))
            .collect()
    }

    fn row(&self, list: List, entry: &Entry, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (label, unit) = match (&self.choice, list) {
            (Choice::Levels(_), _) => (format!("{}. {}", entry.level, entry.name), "org unit"),
            (_, List::IndicatorGroups) => (entry.name.clone(), "indicator"),
            (_, List::DataElementGroups | List::DataSets) => (entry.name.clone(), "data element"),
            _ => (entry.name.clone(), ""),
        };
        let count = entry.count.map(|n| match n {
            1 => format!("1 {unit}"),
            n => format!("{} {unit}s", thousands(n)),
        });
        let toggled = entry.clone();
        div()
            .h_flex()
            .justify_between()
            .px(px(12.))
            .py(px(6.))
            .child(
                Checkbox::new(SharedString::from(format!("{}-{}", entry.level, entry.id)))
                    .label(label)
                    .checked(self.is_chosen(list, entry))
                    .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                        this.choose(list, &toggled, *checked);
                        cx.notify();
                    })),
            )
            .children(count.map(|count| muted(count, cx)))
    }
}

impl Render for SourcePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.list(cx);
        let filter = self.filter.read(cx).value();
        let matching = self.matching(&filter);
        let more = matching.len().saturating_sub(ROWS_SHOWN);
        let rows: Vec<_> = matching
            .into_iter()
            .take(ROWS_SHOWN)
            .map(|entry| self.row(list, entry, cx))
            .collect();
        let (title, chosen) = match &self.choice {
            Choice::Indicators(all) => ("Choose indicators", all.len()),
            Choice::Levels(all) => ("Choose org unit levels", all.len()),
        };
        let header = header(title, format!("From {}", self.source.name), cx)
            .child(
                Button::new("cancel-choice")
                    .label("Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Picked::Cancelled))),
            )
            .child(
                Button::new("use-choice")
                    .primary()
                    .label(format!("Use {chosen} chosen"))
                    .disabled(chosen == 0)
                    .on_click(
                        cx.listener(|this, _, _, cx| cx.emit(Picked::Use(this.choice.clone()))),
                    ),
            );
        let indicators = matches!(self.choice, Choice::Indicators(_));
        page().child(header).child(
            body()
                .when(indicators, |this| {
                    this.child(
                        div()
                            .h_flex()
                            .flex_none()
                            .gap_2()
                            .child(div().w(px(260.)).child(Select::new(&self.list)))
                            .child(div().flex_1().child(Input::new(&self.filter))),
                    )
                })
                .children(self.message.line(cx))
                .when(!self.lines.is_empty(), |this| {
                    this.child(output_lines("list-line", &self.lines, cx).flex_none())
                })
                .when(!rows.is_empty(), |this| {
                    this.child(
                        card(cx).min_h(px(0.)).child(
                            div()
                                .id("entries")
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .py(px(4.))
                                .children(rows),
                        ),
                    )
                })
                .when(more > 0, |this| {
                    this.child(muted(
                        format!(
                            "{} more. Type part of a name to find them.",
                            thousands(more as u64)
                        ),
                        cx,
                    ))
                })
                .when(self.run.is_none() && self.entries.is_empty(), |this| {
                    this.text_color(cx.theme().muted_foreground)
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::tests::demo;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn entries_are_listed_found_and_chosen(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let chosen = demo().import.indicators;
            SourcePicker::new(demo(), Choice::Indicators(chosen), window, cx)
        });
        cx.run_until_parked();
        window
            .update(cx, |picker, _, _| {
                // The test platform has no Keychain, so nothing is run.
                assert!(picker.message.problem().contains("no secret"));
                for line in [
                    "[",
                    r#"{"id": "oehv9EO3vP7", "name": "ANC", "count": 10},"#,
                    r#"{"id": "srxUNt2w5jn", "name": "Immunization ", "count": 12}"#,
                    "]",
                ] {
                    picker.on_event(Event::Out(line.into()));
                }
                picker.on_event(Event::Ended(Outcome::Succeeded));
                assert_eq!(picker.message.problem(), "");
                let list = List::IndicatorGroups;
                let [anc, immunization] = picker.matching("").try_into().unwrap();
                assert!(!picker.is_chosen(list, anc) && picker.is_chosen(list, immunization));
                assert!(!picker.is_chosen(List::DataSets, immunization));
                let anc = picker.matching(" an")[0].clone();
                picker.choose(list, &anc, true);
                picker.choose(list, &anc, true);
                let Choice::Indicators(chosen) = &picker.choice else {
                    panic!()
                };
                assert_eq!(chosen.len(), 3);

                picker.printed.clear();
                picker.on_event(Event::Ended(Outcome::Failed("exit status: 1".into())));
                assert!(picker.message.problem().contains("did not"));
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn levels_are_kept_in_order(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            SourcePicker::new(demo(), Choice::Levels(Vec::new()), window, cx)
        });
        window
            .update(cx, |picker, _, _| {
                let json = r#"[{"level": 3, "name": "Chiefdom", "count": 152}, {"level": 2, "name": "District", "count": 13}]"#;
                picker.on_event(Event::Out(json.into()));
                picker.on_event(Event::Ended(Outcome::Succeeded));
                for entry in picker.entries.clone() {
                    picker.choose(List::Indicators, &entry, true);
                }
                let level = |level, name: &str| Level {
                    level,
                    name: name.into(),
                };
                let both = vec![level(2, "District"), level(3, "Chiefdom")];
                assert_eq!(picker.choice, Choice::Levels(both));
            })
            .unwrap();
    }
}
