// ABOUTME: The page that lists the external sources, and opens the one to import from or the form that changes it.
// ABOUTME: It keeps their settings file. An import goes on while other pages are shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, EventEmitter, SharedString, Window, div};

use crate::conversions::Which;
use crate::jobs::{duration, local_time, thousands};
use crate::places_page::PlacesPage;
use crate::source_form::{Done, SourceForm};
use crate::source_page::{self, SourcePage};
use crate::sources::{Kind, Source, Sources};
use crate::ui::{Col, body, card, header, list_head, list_row, muted, page};
use crate::view_editor::short;

/// What the page asks for.
pub enum Ask {
    /// To make tables from the import in this folder.
    Tables(PathBuf),
    /// To show a conversion.
    Conversion(Which),
}

pub struct SourcesPage {
    settings: PathBuf,
    /// `Err` when the settings file could not be read; it is then not
    /// written over.
    sources: Result<Sources, String>,
    /// Shown in place of the list while a source is added or changed.
    form: Option<Entity<SourceForm>>,
    /// The pages of the sources that were opened, by id.
    pages: HashMap<String, Opened>,
    /// The id of the source whose page is shown.
    open: Option<String>,
    /// Why the settings file could not be written.
    problem: Option<String>,
}

/// The page of a source.
#[derive(Clone)]
enum Opened {
    /// One whose records are converted.
    Source(Entity<SourcePage>),
    Places(Entity<PlacesPage>),
}

impl Opened {
    fn running(&self, cx: &App) -> bool {
        match self {
            Opened::Source(page) => page.read(cx).running(),
            Opened::Places(page) => page.read(cx).running(),
        }
    }
}

impl EventEmitter<Ask> for SourcesPage {}

const COLS: [Col; 5] = [
    Col::new("Name", 0.22),
    Col::new("Type", 0.10),
    Col::new("Address or folder", 0.28),
    Col::new("Last import", 0.22),
    Col::new("", 0.18),
];

impl SourcesPage {
    pub fn new(settings: &Path) -> Self {
        SourcesPage {
            settings: settings.to_path_buf(),
            sources: Sources::read(settings),
            form: None,
            pages: HashMap::new(),
            open: None,
            problem: None,
        }
    }

    /// The page was opened: there may be other conversions now.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        for page in self.pages.values() {
            if let Opened::Source(page) = page {
                page.update(cx, |page, cx| page.look(cx));
            }
        }
    }

    /// Whether a source is being imported.
    pub fn busy(&self, cx: &App) -> bool {
        self.pages.values().any(|page| page.running(cx))
    }

    /// Opens the form for `saved`, or for a new source of this kind.
    fn open_form(
        &mut self,
        saved: Option<Source>,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(sources) = self.sources.clone() else {
            return;
        };
        let form = cx.new(|cx| SourceForm::new(sources, saved, kind, window, cx));
        cx.subscribe_in(&form, window, |this, _, done: &Done, window, cx| {
            this.form = None;
            match done {
                Done::Saved(sources, id) => {
                    // Its page has the source as it was.
                    this.pages.remove(id);
                    this.sources = Ok(sources.clone());
                    this.open_page(id, window, cx);
                }
                Done::Removed(sources, id) => {
                    this.pages.remove(id);
                    this.sources = Ok(sources.clone());
                }
                Done::Cancelled => {}
            }
            cx.notify();
        })
        .detach();
        self.form = Some(form);
        cx.notify();
    }

    fn open_page(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pages.contains_key(id) {
            let source = self.sources.as_ref().ok().and_then(|s| s.get(id));
            let Some(source) = source.cloned() else {
                return;
            };
            let opened = if source.kind == Kind::Places {
                let page = cx.new(|cx| PlacesPage::new(source, window, cx));
                self.listen(&page, cx);
                Opened::Places(page)
            } else {
                let page = cx.new(|cx| SourcePage::new(&self.settings, source, window, cx));
                self.listen(&page, cx);
                Opened::Source(page)
            };
            self.pages.insert(id.to_string(), opened);
        }
        self.open = Some(id.to_string());
        cx.notify();
    }

    fn listen<P: EventEmitter<source_page::Ask>>(&self, page: &Entity<P>, cx: &mut Context<Self>) {
        cx.subscribe(page, |this, _, ask: &source_page::Ask, cx| {
            match ask {
                source_page::Ask::Back => this.open = None,
                source_page::Ask::Save(source) => {
                    let saved = this.sources.as_mut().map_err(|why| why.clone());
                    this.problem = saved.and_then(|s| s.save(*source.clone())).err();
                }
                source_page::Ask::Tables(out) => cx.emit(Ask::Tables(out.clone())),
                source_page::Ask::Conversion(which) => cx.emit(Ask::Conversion(which.clone())),
            }
            cx.notify();
        })
        .detach();
        // The list and the sidebar show whether it is importing.
        cx.observe(page, |_, _, cx| cx.notify()).detach();
    }

    fn row(&self, source: &Source, cx: &Context<Self>) -> impl IntoElement + use<> {
        let importing = self
            .pages
            .get(&source.id)
            .is_some_and(|page| page.running(cx));
        let last: AnyElement = match &source.last {
            _ if importing => "Importing…".into_any_element(),
            None => muted("Not yet", cx).into_any_element(),
            Some(last) => div()
                .v_flex()
                .child(local_time(last.at))
                .child(muted(
                    format!(
                        "{} resources in {}",
                        thousands(last.counts.values().sum()),
                        duration(last.seconds)
                    ),
                    cx,
                ))
                .into_any_element(),
        };
        let edited = source.clone();
        let opened = source.id.clone();
        list_row(
            &COLS,
            [
                div()
                    .font_semibold()
                    .child(source.name.clone())
                    .into_any_element(),
                source.kind.title().into_any_element(),
                div()
                    .truncate()
                    .child(match source.kind {
                        Kind::Dhis2 => source.url.clone(),
                        Kind::Records => short(&source.records),
                        Kind::Places => short(&source.places.boundaries),
                    })
                    .into_any_element(),
                last,
                div()
                    .h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new(SharedString::from(format!("open-{}", source.id)))
                            .small()
                            .label("Import…")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_page(&opened, window, cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("edit-{}", source.id)))
                            .small()
                            .label("Edit…")
                            .disabled(importing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(edited.clone()), edited.kind, window, cx)
                            })),
                    )
                    .into_any_element(),
            ],
            cx,
        )
    }
}

impl Render for SourcesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(form) = &self.form {
            return page().child(form.clone());
        }
        let problem = self
            .problem
            .clone()
            .map(|why| div().flex_none().text_color(cx.theme().danger).child(why));
        if let Some(opened) = self.open.as_ref().and_then(|id| self.pages.get(id)) {
            let page = page().children(problem);
            return match opened.clone() {
                Opened::Source(opened) => page.child(opened),
                Opened::Places(opened) => page.child(opened),
            };
        }
        let list = match &self.sources {
            Err(why) => div()
                .text_color(cx.theme().danger)
                .child(why.clone())
                .into_any_element(),
            Ok(sources) if sources.sources.is_empty() => muted(
                "None yet. Add a DHIS2 server to turn its org units, indicators and values into \
                 FHIR resources, another system whose records you have as files, or files of \
                 boundaries and sites.",
                cx,
            )
            .into_any_element(),
            Ok(sources) => card(cx)
                .child(list_head(&COLS, cx))
                .children(sources.sources.iter().map(|source| self.row(source, cx)))
                .into_any_element(),
        };
        page()
            .child(
                header(
                    "External sources",
                    "Systems whose data is turned into FHIR resources",
                    cx,
                )
                .child(
                    Button::new("add-places")
                        .label("Add boundaries and sites…")
                        .disabled(self.sources.is_err())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(None, Kind::Places, window, cx)
                        })),
                )
                .child(
                    Button::new("add-records")
                        .label("Add other system…")
                        .disabled(self.sources.is_err())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(None, Kind::Records, window, cx)
                        })),
                )
                .child(
                    Button::new("add-source")
                        .primary()
                        .label("Add DHIS2 server…")
                        .disabled(self.sources.is_err())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_form(None, Kind::Dhis2, window, cx)
                        })),
                ),
            )
            .child(
                body()
                    .id("sources")
                    .overflow_y_scroll()
                    .children(problem)
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn an_added_source_is_saved_without_its_secret_and_opened(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, _| SourcesPage::new(dir.path()));
        window
            .update(cx, |sources, window, cx| {
                sources.open_form(None, Kind::Dhis2, window, cx);
                let form = sources.form.clone().unwrap();
                form.update(cx, |form, cx| {
                    form.save_for_test(cx);
                    assert_eq!(form.problem_shown(), "Enter a name.");
                    let fields = ["Clinic data", "https://dhis2.example.org", "admin", ""];
                    form.fill(fields, window, cx);
                    form.save_for_test(cx);
                    assert_eq!(form.problem_shown(), "Enter the password.");
                    let fields = [
                        "Clinic data",
                        "https://dhis2.example.org",
                        "admin",
                        "s3cret",
                    ];
                    form.fill(fields, window, cx);
                    form.press_enter(cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        let file = std::fs::read_to_string(dir.path().join("sources.json")).unwrap();
        assert!(
            file.contains("clinic-data") && !file.contains("s3cret"),
            "{file}"
        );
        window
            .update(cx, |sources, window, cx| {
                assert!(sources.form.is_none());
                let id = sources.open.clone().unwrap();
                let Opened::Source(opened) = sources.pages[&id].clone() else {
                    panic!("it has another page");
                };
                opened.update(cx, |_, cx| cx.emit(source_page::Ask::Back));
                let saved = sources.sources.as_ref().unwrap().get(&id).cloned();
                sources.open_form(saved, Kind::Dhis2, window, cx);
                let form = sources.form.clone().unwrap();
                form.update(cx, |form, cx| {
                    // The password was for the first address, so another
                    // server does not get it.
                    let fields = ["Clinic data", "https://other.example.org", "admin", ""];
                    form.fill(fields, window, cx);
                    form.save_for_test(cx);
                    assert_eq!(form.problem_shown(), "Enter the password.");
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |sources, _, _| assert!(sources.open.is_none()))
            .unwrap();
    }
}
