// ABOUTME: The page that chooses which value sets and concept maps of the linked guides are tables for queries.
// ABOUTME: Making one is in codes.rs. One that needs codes that no package has says which.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, EventEmitter, SharedString, Subscription, Task};
use gpui_kit::{TestSupportExt as _, Window, div, px};

use crate::codes::{self, Added, Codes};
use crate::jobs::counted;
use crate::process;
use crate::ui::{Col, Message, back, body, card, header_under, list_head, list_row, muted, page};

const COLS: [Col; 4] = [
    Col::new("Name", 0.44),
    Col::new("Kind", 0.12),
    Col::new("Guide", 0.2),
    Col::new("Table", 0.24),
];

/// The filter finds the rest.
const ROWS_SHOWN: usize = 200;

/// The page is finished.
pub struct Finished;

pub struct CodesPage {
    settings: PathBuf,
    offered: Vec<Codes>,
    added: Vec<Added>,
    /// The urls of those that were tables when the page was opened, which are
    /// listed first. A row does not move when it is added.
    first: BTreeSet<String>,
    filter: Entity<InputState>,
    /// The url of the one whose table is being made.
    making: Option<(String, Task<()>)>,
    /// Why the table of a url could not be made.
    failed: BTreeMap<String, String>,
    message: Message,
    looking: Option<Task<()>>,
    _filter: Subscription,
}

impl EventEmitter<Finished> for CodesPage {}

impl CodesPage {
    /// Closes the page, unless a table is being made.
    pub fn leave(&self, cx: &mut Context<Self>) {
        if self.making.is_none() {
            cx.emit(Finished);
        }
    }

    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find by name"));
        let changed = cx.observe(&filter, |_, _, cx| cx.notify());
        let from = settings.to_path_buf();
        // The files of a large guide take a moment to read.
        let looking = cx.background_spawn(async move { codes::offered(&from) });
        let looking = cx.spawn(async move |this, cx| {
            let offered = looking.await;
            let _ = this.update(cx, |this, cx| {
                this.offered = offered;
                this.looking = None;
                cx.notify();
            });
        });
        let mut page = CodesPage {
            settings: settings.to_path_buf(),
            offered: Vec::new(),
            added: Vec::new(),
            first: BTreeSet::new(),
            filter,
            making: None,
            failed: BTreeMap::new(),
            message: Message::None,
            looking: Some(looking),
            _filter: changed,
        };
        page.look();
        page.first = page.added.iter().map(|a| a.codes.url.clone()).collect();
        page
    }

    fn look(&mut self) {
        match codes::added(&self.settings) {
            Ok(added) => self.added = added,
            Err(why) => self.message = Message::Problem(why.into()),
        }
    }

    fn add(&mut self, codes: Codes, cx: &mut Context<Self>) {
        if self.making.is_some() {
            return;
        }
        let url = codes.url.clone();
        self.failed.remove(&url);
        self.message = Message::None;
        let making = codes::add(process::program(), self.settings.clone(), codes);
        let making = cx.background_spawn(making);
        let task = cx.spawn(async move |this, cx| {
            let made = making.await;
            let _ = this.update(cx, |this, cx| {
                if let Some((url, _)) = this.making.take()
                    && let Err(why) = made
                {
                    this.failed.insert(url, why);
                }
                this.look();
                cx.notify();
            });
        });
        self.making = Some((url, task));
        cx.notify();
    }

    fn remove(&mut self, table: &str, cx: &mut Context<Self>) {
        self.message = match codes::remove(&self.settings, table) {
            Ok(()) => Message::None,
            Err(why) => Message::Problem(why.into()),
        };
        self.look();
        cx.notify();
    }

    /// Those that are or can be tables, with `filter` in their name or title.
    fn rows(&self, filter: &str) -> Vec<(Codes, Option<&Added>)> {
        let filter = filter.trim().to_lowercase();
        let added = |codes: &Codes| self.added.iter().find(|a| a.codes.url == codes.url);
        let gone = self.added.iter().filter(|a| {
            let of_guide = |codes: &Codes| codes.url == a.codes.url;
            !self.offered.iter().any(of_guide)
        });
        let gone = gone.map(|a| (a.codes.clone(), Some(a)));
        let all = self
            .offered
            .iter()
            .map(|codes| (codes.clone(), added(codes)));
        let mut rows: Vec<_> = gone.chain(all).collect();
        rows.retain(|(codes, _)| {
            let named = [&codes.title, &codes.name, &codes.url];
            named.iter().any(|n| n.to_lowercase().contains(&filter))
        });
        rows.sort_by_key(|(codes, _)| !self.first.contains(&codes.url));
        rows
    }

    fn row(&self, i: usize, codes: Codes, added: Option<&Added>, cx: &Context<Self>) -> AnyElement {
        let making = self
            .making
            .as_ref()
            .is_some_and(|(url, _)| *url == codes.url);
        let busy = self.making.is_some();
        let button = |id: &'static str, label: &'static str| {
            Button::new((id, i)).small().label(label).disabled(busy)
        };
        let table = div().h_flex().gap_2().justify_end();
        let make = codes.clone();
        let make = cx.listener(move |this, _, _, cx| this.add(make.clone(), cx));
        let table = match added {
            _ if making => table.child(muted("Making the table…", cx)),
            None => table.child(button("add", "Add").on_click(make)),
            Some(added) => {
                let name = added.codes.table();
                let removed = name.clone();
                let newer =
                    (added.codes != codes).then(|| button("update", "Update").on_click(make));
                table
                    .child(muted(counted(added.rows, "row"), cx).flex_1())
                    .children(newer)
                    .child(
                        button("remove", "Remove")
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(&removed, cx))),
                    )
            }
        };
        let why = self.failed.get(&codes.url).map(|why| {
            div()
                .px(px(12.))
                .pb(px(8.))
                .text_size(px(12.))
                .text_color(cx.theme().danger)
                .child(SharedString::from(why.clone()))
        });
        let name = div()
            .v_flex()
            .min_w_0()
            .child(div().font_semibold().truncate().child(codes.title.clone()))
            .child(muted(codes.table(), cx).truncate());
        let guide = added.map_or(&codes.guide, |added| &added.codes.guide);
        div()
            .id(("codes-row", i))
            .v_flex()
            .child(list_row(
                &COLS,
                [
                    name.into_any_element(),
                    div().child(codes.kind.title()).into_any_element(),
                    div().truncate().child(guide.clone()).into_any_element(),
                    table.into_any_element(),
                ],
                cx,
            ))
            .children(why)
            .test_support()
            .into_any_element()
    }
}

impl Render for CodesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = self.filter.read(cx).value();
        let rows = self.rows(&filter);
        let more = rows.len().saturating_sub(ROWS_SHOWN);
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .take(ROWS_SHOWN)
            .enumerate()
            .map(|(i, (codes, added))| self.row(i, codes, added, cx))
            .collect();
        let none = self.offered.is_empty() && self.added.is_empty();
        let list = match rows.is_empty() {
            true => muted(
                match (self.looking.is_some(), none) {
                    (true, _) => "Reading the guides…",
                    (_, true) => {
                        "No linked implementation guide has value sets or concept maps. Link one \
                         on the Views page."
                    }
                    _ => "None has that name.",
                },
                cx,
            ),
            false => card(cx)
                .flex_none()
                .child(list_head(&COLS, cx))
                .children(rows),
        };
        let back = back("codes-done", "Queries")
            .disabled(self.making.is_some())
            .on_click(cx.listener(|this, _, _, cx| this.leave(cx)));
        page()
            .child(header_under(
                back,
                "Codes",
                "Value sets and concept maps as tables",
                cx,
            ))
            .child(
                body()
                    .id("codes")
                    .overflow_y_scroll()
                    .children(self.message.line(cx))
                    .child(muted(
                        "Every query can join these to its other tables, on system and code. The \
                         codes come from the guide and the FHIR packages it builds on, which are \
                         downloaded if this Mac does not have them. A value set that needs all of \
                         SNOMED CT or LOINC cannot be a table.",
                        cx,
                    ))
                    .when(!none, |this| {
                        this.child(div().w(px(320.)).child(Input::new(&self.filter)))
                    })
                    .child(list)
                    .when(more > 0, |this| {
                        this.child(muted(format!("{more} more. Find them by name."), cx))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::tests::link;
    use gpui_kit::TestAppContext;
    use gpui_kit::component::Root;

    #[gpui_kit::test]
    fn what_the_guides_have_is_listed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        link(dir.path(), "1", &["a"]);
        cx.update(gpui_kit::init);
        let mut page = None;
        let window = cx.add_window(|window, cx| {
            let codes = cx.new(|cx| CodesPage::new(dir.path(), window, cx));
            page = Some(codes.clone());
            Root::new(codes, window, cx)
        });
        let page = page.unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            page.update(cx, |page, cx| {
                assert_eq!(page.rows("").len(), 2);
                assert_eq!(page.rows(" reason")[0].0.table(), "reason_vs");
                // There is no program in tests.
                let codes = page.offered[0].clone();
                page.add(codes.clone(), cx);
                page.failed.insert(codes.url, "It needs more".into());
            });
            window.draw(cx).clear(cx);
        })
        .unwrap();
    }
}
