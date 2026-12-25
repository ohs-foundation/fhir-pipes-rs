// ABOUTME: The page that lists the saved queries, and opens and starts them.
// ABOUTME: One is written in query_editor.rs; the tables they read are kept here, so they are made once.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, Subscription, TestSupportExt as _, Window, div};

use crate::codes_page::{CodesPage, Finished};
use crate::queries::{From, Saved, own_folder, saved_in};
use crate::query_editor::{Close, QueryEditor};
use crate::query_tables::{ChooseCodes, QueryTables};
use crate::ui::{Col, Message, body, card, header, list_head, list_row, muted, page, short};

const COLS: [Col; 2] = [Col::new("Name", 0.3), Col::new("SQL", 0.7)];

pub struct QueriesPage {
    settings: PathBuf,
    queries: Vec<Saved>,
    tables: Entity<QueryTables>,
    editor: Option<(Entity<QueryEditor>, Subscription)>,
    /// The page that chooses value sets and concept maps, over the others.
    codes: Option<(Entity<CodesPage>, Subscription)>,
    message: Message,
    _choose_codes: Subscription,
}

impl QueriesPage {
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tables = cx.new(|cx| QueryTables::new(settings, cx));
        let choose_codes =
            cx.subscribe_in(&tables, window, |this, _, _: &ChooseCodes, window, cx| {
                this.open_codes(window, cx)
            });
        QueriesPage {
            settings: settings.to_path_buf(),
            queries: Vec::new(),
            tables,
            editor: None,
            codes: None,
            message: Message::None,
            _choose_codes: choose_codes,
        }
    }

    /// The page was opened: files may have changed since.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        // Such as the sample's, once it is removed.
        if let Some((editor, _)) = &self.editor
            && editor.update(cx, |editor, cx| editor.is_gone(cx))
        {
            self.editor = None;
        }
        if self.editor.is_some() {
            self.tables.update(cx, |tables, cx| tables.shown(cx));
        }
        self.look(cx);
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        (self.queries, self.message) = match saved_in(&own_folder(&self.settings)) {
            Ok(queries) => (queries, Message::None),
            Err(why) => (Vec::new(), Message::Problem(why.into())),
        };
        cx.notify();
    }

    fn open(&mut self, saved: Option<Saved>, window: &mut Window, cx: &mut Context<Self>) {
        let (settings, tables) = (self.settings.clone(), self.tables.clone());
        tables.update(cx, |tables, cx| tables.shown(cx));
        let editor = cx.new(|cx| QueryEditor::new(&settings, saved, tables, window, cx));
        let closed = cx.subscribe(&editor, |this, _, _: &Close, cx| {
            this.editor = None;
            this.look(cx);
        });
        self.editor = Some((editor, closed));
        cx.notify();
    }

    fn open_codes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.new(|cx| CodesPage::new(&self.settings, window, cx));
        let finished = cx.subscribe(&page, |this, _, _: &Finished, cx| {
            this.codes = None;
            let tables = this.tables.clone();
            tables.update(cx, |tables, cx| tables.look_at_codes(cx));
            cx.notify();
        });
        self.codes = Some((page, finished));
        cx.notify();
    }

    /// Opens a saved query on the tables of `from` and runs it, once no edit
    /// of another would be lost by it.
    pub fn show_saved(
        &mut self,
        saved: Saved,
        from: From,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = cx.weak_entity();
        let show = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.codes = None;
            this.tables.update(cx, |tables, cx| tables.choose(from, cx));
            this.open(Some(saved), window, cx);
            if let Some((editor, _)) = &this.editor {
                editor.update(cx, |editor, cx| editor.run_when_ready(cx));
            }
        };
        // With nothing to ask, this is done while the page is being updated.
        let then = move |window: &mut Window, cx: &mut App| {
            window.defer(cx, move |window, cx| {
                let _ = page.update(cx, |this, cx| show(this, window, cx));
            });
        };
        self.leave(then, window, cx);
    }

    /// Returns to the list, once no edit would be lost by it.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((codes, _)) = &self.codes {
            codes.update(cx, |codes, cx| codes.leave(cx));
        } else if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.back(window, cx));
        }
    }

    /// Whether a query has edits that are not saved.
    pub fn changed(&self, cx: &mut Context<Self>) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|(editor, _)| editor.update(cx, |editor, cx| editor.changed(cx)))
    }

    /// Saves the one that is open.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.save(window, cx));
        }
    }

    /// Does `then` once no edit would be lost by it.
    pub fn leave(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.editor {
            Some((editor, _)) => editor.update(cx, |editor, cx| {
                editor.leave(|_, window, cx| then(window, cx), window, cx)
            }),
            None => then(window, cx),
        }
    }

    fn row(&self, i: usize, query: &Saved, cx: &Context<Self>) -> AnyElement {
        let hover = cx.theme().list_hover;
        let opened = query.clone();
        list_row(
            &COLS,
            [
                div()
                    .font_semibold()
                    .truncate()
                    .child(query.name())
                    .into_any_element(),
                div()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(query.sql.split_whitespace().collect::<Vec<_>>().join(" "))
                    .into_any_element(),
            ],
            cx,
        )
        .id(("query", i))
        .role(gpui_kit::Role::Button)
        .aria_label(format!("Open {}", query.name()))
        .tab_index(0)
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .focus_visible(move |this| this.bg(hover))
        .on_click(
            cx.listener(move |this, _, window, cx| this.open(Some(opened.clone()), window, cx)),
        )
        .test_support()
        .into_any_element()
    }
}

impl Render for QueriesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((codes, _)) = &self.codes {
            return codes.clone().into_any_element();
        }
        if let Some((editor, _)) = &self.editor {
            return editor.clone().into_any_element();
        }
        let folder = own_folder(&self.settings);
        let rows: Vec<AnyElement> = self
            .queries
            .iter()
            .enumerate()
            .map(|(i, query)| self.row(i, query, cx))
            .collect();
        let list = match rows.is_empty() {
            true => muted(
                "There are no queries yet. A query joins and counts the rows of your views' \
                 tables, for an export or a warehouse.",
                cx,
            ),
            false => card(cx)
                .flex_none()
                .child(list_head(&COLS, cx))
                .children(rows),
        };
        let about = folder.is_dir().then(|| {
            div()
                .h_flex()
                .child(muted(short(&folder), cx).flex_1().min_w_0().truncate())
                .child(
                    Button::new("open-queries")
                        .small()
                        .label("Show in Finder")
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_with_system(&folder))),
                )
        });
        page()
            .child(
                header("Queries", "SQL over the tables of your views", cx)
                    .child(
                        Button::new("codes").label("Codes…").on_click(
                            cx.listener(|this, _, window, cx| this.open_codes(window, cx)),
                        ),
                    )
                    .child(
                        Button::new("new-query")
                            .primary()
                            .label("New query")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open(None, window, cx)),
                            ),
                    ),
            )
            .child(
                body()
                    .id("queries")
                    .overflow_y_scroll()
                    .children(self.message.line(cx))
                    .children(about)
                    .child(list),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_panel::Drafted;
    use crate::query_tables::Kind;
    use gpui_kit::component::Root;
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    fn open(settings: &Path, cx: &mut TestAppContext) -> (Entity<QueriesPage>, AnyWindowHandle) {
        cx.update(gpui_kit::init);
        let mut page = None;
        let window = cx.add_window(|window, cx| {
            let p = cx.new(|cx| QueriesPage::new(settings, window, cx));
            page = Some(p.clone());
            Root::new(p, window, cx)
        });
        (page.unwrap(), window.into())
    }

    fn update<R>(
        (page, window): &(Entity<QueriesPage>, AnyWindowHandle),
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut QueriesPage, &mut Window, &mut Context<QueriesPage>) -> R,
    ) -> R {
        let window = *window;
        cx.update_window(window, |_, window, cx| {
            page.update(cx, |page, cx| change(page, window, cx))
        })
        .unwrap()
    }

    fn editor(page: &QueriesPage) -> Entity<QueryEditor> {
        page.editor.as_ref().unwrap().0.clone()
    }

    #[gpui_kit::test]
    fn a_new_query_is_named_saved_and_listed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), cx);
        update(&page, cx, |this, window, cx| {
            this.shown(cx);
            this.open(None, window, cx);
            assert!(!this.changed(cx));
            editor(this).update(cx, |editor, cx| {
                editor.use_name("patients", Kind::Table, window, cx);
                assert_eq!(editor.text(cx), "SELECT *\nFROM patients");
                editor.save_as("not a name", window, cx);
                assert!(editor.message.problem().contains("letters, digits"));
                editor.save_as("Everyone", window, cx);
            });
            assert!(!this.changed(cx));
        });
        // Another program changes the file, so saving asks.
        let file = own_folder(dir.path()).join("Everyone.sql");
        std::fs::write(&file, "SELECT 2").unwrap();
        update(&page, cx, |this, window, cx| {
            editor(this).update(cx, |editor, cx| {
                editor.use_name("end", Kind::Column, window, cx);
                editor.save(window, cx);
            });
        });
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "SELECT 2");
        // One that is not text is not taken for one that is not there.
        std::fs::write(&file, b"SELECT '\xff'").unwrap();
        update(&page, cx, |this, window, cx| {
            editor(this).update(cx, |editor, cx| {
                editor.save(window, cx);
                assert!(editor.message.problem().starts_with("Could not save"));
            });
        });
        assert_eq!(std::fs::read(&file).unwrap(), b"SELECT '\xff'");
        std::fs::write(&file, "SELECT 2").unwrap();
        // Closing asks too, and gives the edit up when told to.
        update(&page, cx, |this, window, cx| {
            assert!(this.changed(cx));
            editor(this).update(cx, |editor, cx| {
                editor.leave(|_, _, cx| cx.emit(Close), window, cx)
            });
        });
        cx.simulate_prompt_answer("Don't save");
        cx.run_until_parked();
        update(&page, cx, |this, _, _| {
            assert!(this.editor.is_none());
            assert_eq!(this.queries.len(), 1);
            assert_eq!(this.queries[0].name(), "Everyone");
        });
    }

    #[gpui_kit::test]
    fn without_tables_a_run_says_why(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), cx);
        update(&page, cx, |this, window, cx| {
            this.open(None, window, cx);
        });
        cx.run_until_parked();
        update(&page, cx, |this, window, cx| {
            editor(this).update(cx, |editor, cx| {
                editor.run(cx);
                assert_eq!(editor.message.problem(), "Write a query first.");
                editor.use_name("patients", Kind::Table, window, cx);
                editor.run(cx);
                assert!(editor.message.problem().contains("Choose an export"));
            });
        });
    }

    #[gpui_kit::test]
    fn a_draft_is_an_edit_that_is_not_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), cx);
        update(&page, cx, |this, window, cx| {
            this.open(None, window, cx);
            editor(this).update(cx, |editor, cx| {
                let ai = editor.ai.clone();
                ai.update(cx, |_, cx| cx.emit(Drafted("SELECT 1".into())));
            });
        });
        cx.run_until_parked();
        update(&page, cx, |this, _, cx| {
            assert!(this.changed(cx));
            editor(this).update(cx, |editor, cx| {
                assert_eq!(editor.text(cx), "SELECT 1");
            });
        });
    }
}
