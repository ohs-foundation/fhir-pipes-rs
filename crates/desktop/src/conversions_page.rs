// ABOUTME: The page that lists the conversions, which turn another system's records into FHIR resources, and opens them.
// ABOUTME: One is shown and edited in conversion_editor.rs.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, Subscription, Task, TestSupportExt as _, Window, div, px,
};

use crate::conversion_editor::{self, ConversionEditor};
use crate::conversions::{self, About, Which};
use crate::process;
use crate::ui::{
    Col, Message, Tone, badge, body, card, choose_folder, header, list_head, list_row, muted, page,
};

const COLS: [Col; 3] = [
    Col::new("Name", 0.3),
    Col::new("What it converts", 0.38),
    Col::new("Records it reads", 0.32),
];

pub struct ConversionsPage {
    settings: PathBuf,
    conversions: Vec<(Which, About)>,
    editor: Option<(Entity<ConversionEditor>, Subscription)>,
    message: Message,
    /// The conversions of linked guides are being read.
    reading: Option<Task<()>>,
}

impl ConversionsPage {
    pub fn new(settings: &Path) -> Self {
        ConversionsPage {
            settings: settings.to_path_buf(),
            conversions: Vec::new(),
            editor: None,
            message: Message::None,
            reading: None,
        }
    }

    /// The page was opened: files may have changed since.
    pub fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.shown(window, cx));
        }
        self.look(cx);
        let settings = self.settings.clone();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let program = process::program();
            let (changed, problems) = conversions::read_guides(&program, &settings).await;
            let _ = this.update(cx, |this, cx| {
                if changed {
                    this.look(cx);
                }
                if !problems.is_empty() {
                    this.message = Message::Problem(problems.join("\n").into());
                    cx.notify();
                }
            });
        }));
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        (self.conversions, self.message) = match conversions::all(&self.settings) {
            Ok(all) => {
                let about = |which: Which| {
                    let about = which.about();
                    (which, about)
                };
                (all.into_iter().map(about).collect(), Message::None)
            }
            Err(why) => (Vec::new(), Message::Problem(why.into())),
        };
        cx.notify();
    }

    fn open(&mut self, which: Which, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        let editor = cx.new(|cx| ConversionEditor::new(&settings, which, window, cx));
        let closed = cx.subscribe(&editor, |this, _, _: &conversion_editor::Close, cx| {
            this.editor = None;
            this.look(cx);
        });
        self.editor = Some((editor, closed));
        cx.notify();
    }

    /// Opens a conversion, once no edit of another would be lost by it.
    pub fn show(&mut self, which: Which, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        // With nothing to ask, this is done while the page is being updated.
        let then = move |window: &mut Window, cx: &mut App| {
            window.defer(cx, move |window, cx| {
                let _ = page.update(cx, |this, cx| this.open(which, window, cx));
            });
        };
        self.leave(then, window, cx);
    }

    /// Returns to the list, once no edit would be lost by it.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.back(window, cx));
        }
    }

    /// Whether a conversion has edits that are not saved.
    pub fn changed(&self, cx: &App) -> bool {
        let editor = self.editor.as_ref();
        editor.is_some_and(|(editor, _)| editor.read(cx).changed(cx))
    }

    /// Saves the one that is open.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((editor, _)) = &self.editor {
            editor.update(cx, |editor, cx| editor.save(|_, _, _| {}, window, cx));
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

    fn add_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        choose_folder("Add", window, cx, |this, folder, window, cx| {
            this.add(&folder, window, cx);
        });
    }

    fn add(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match conversions::add(&self.settings, folder) {
            Ok(which) => self.open(which, window, cx),
            Err(why) => self.message = Message::Problem(why.into()),
        }
        cx.notify();
    }

    fn row(
        &self,
        i: usize,
        which: &Which,
        about: &About,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let hover = cx.theme().list_hover;
        let opened = which.clone();
        let what: AnyElement = match &about.problem {
            Some(why) => div()
                .truncate()
                .text_color(cx.theme().danger)
                .child(why.clone())
                .into_any_element(),
            None => div().child(about.title.clone()).into_any_element(),
        };
        list_row(
            &COLS,
            [
                div()
                    .h_flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child(which.name()),
                    )
                    .children(which.from().map(|from| badge(from, Tone::Plain, cx)))
                    .into_any_element(),
                what,
                muted(about.records.join(", "), cx).into_any_element(),
            ],
            cx,
        )
        .id(("conversion", i))
        .role(gpui_kit::Role::Button)
        .aria_label(format!("Open {}", which.name()))
        .tab_index(0)
        .cursor_pointer()
        .hover(move |this| this.bg(hover))
        .focus_visible(move |this| this.bg(hover))
        .on_click(cx.listener(move |this, _, window, cx| this.open(opened.clone(), window, cx)))
        .test_support()
    }
}

impl Render for ConversionsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((editor, _)) = &self.editor {
            return editor.clone().into_any_element();
        }
        let rows = self.conversions.iter().enumerate();
        let list = card(cx)
            .flex_none()
            .child(list_head(&COLS, cx))
            .children(rows.map(|(i, (which, about))| self.row(i, which, about, cx)));
        page()
            .child(
                header(
                    "Conversions",
                    "How the records of external sources become FHIR resources",
                    cx,
                )
                .child(
                    Button::new("add-conversion")
                        .label("Add folder…")
                        .on_click(cx.listener(|this, _, window, cx| this.add_folder(window, cx))),
                ),
            )
            .child(
                body()
                    .id("conversions")
                    .overflow_y_scroll()
                    .children(self.message.line(cx))
                    .child(list)
                    .child(muted(
                        "To change one that is included or from a guide, open it and edit a copy. Then \
                         choose the copy on the external source's page. Guides are linked on the \
                         Views page.",
                        cx,
                    )),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::Root;
    use gpui_kit::{AnyWindowHandle, TestAppContext};

    type Opened = (Entity<ConversionsPage>, AnyWindowHandle);

    fn open(settings: &Path, cx: &mut TestAppContext) -> Opened {
        cx.update(gpui_kit::init);
        let mut page = None;
        let window = cx.add_window(|window, cx| {
            let p = cx.new(|_| ConversionsPage::new(settings));
            page = Some(p.clone());
            Root::new(p, window, cx)
        });
        (page.unwrap(), window.into())
    }

    fn update<R>(
        (page, window): &Opened,
        cx: &mut TestAppContext,
        change: impl FnOnce(&mut ConversionsPage, &mut Window, &mut Context<ConversionsPage>) -> R,
    ) -> R {
        cx.update_window(*window, |_, window, cx| {
            page.update(cx, |page, cx| change(page, window, cx))
        })
        .unwrap()
    }

    fn editor(page: &ConversionsPage) -> Entity<ConversionEditor> {
        page.editor.as_ref().unwrap().0.clone()
    }

    #[gpui_kit::test]
    fn an_included_one_is_copied_edited_and_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let page = open(dir.path(), cx);
        let map = "maps/DHIS2OrgUnitToICR.map";
        let folder = conversions::own_folder(dir.path()).join("mine");
        update(&page, cx, |this, window, cx| {
            this.shown(window, cx);
            this.open(this.conversions[0].0.clone(), window, cx);
            editor(this).update(cx, |editor, cx| {
                editor.copy_as("mine", window, cx);
                editor.open(map, window, cx);
                editor.type_text("// Ours\n", window, cx);
                editor.open("import.toml", window, cx);
                editor.type_text("# Ours\n", window, cx);
            });
            assert!(this.changed(cx));
            this.save(window, cx);
            assert!(!this.changed(cx));
        });
        for file in [map, "import.toml"] {
            let text = std::fs::read_to_string(folder.join(file)).unwrap();
            assert!(text.contains(" Ours\n"), "{file}");
        }
        // Another program changes one of the files, so saving asks.
        std::fs::write(folder.join(map), "theirs").unwrap();
        update(&page, cx, |this, window, cx| {
            editor(this).update(cx, |editor, cx| {
                editor.open(map, window, cx);
                editor.type_text("// More\n", window, cx);
            });
            this.save(window, cx);
        });
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(folder.join(map)).unwrap(), "theirs");
        // One that is not text is not taken for one that is not there.
        std::fs::write(folder.join(map), b"\xff").unwrap();
        update(&page, cx, |this, window, cx| this.save(window, cx));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(std::fs::read(folder.join(map)).unwrap(), b"\xff");
        // Closing asks too, and gives the edit up when told to.
        update(&page, cx, |this, window, cx| {
            editor(this).update(cx, |editor, cx| {
                editor.leave(|_, _, cx| cx.emit(conversion_editor::Close), window, cx)
            });
        });
        cx.simulate_prompt_answer("Don't save");
        cx.run_until_parked();
        update(&page, cx, |this, _, _| {
            assert!(this.editor.is_none());
            assert_eq!(this.conversions.last().unwrap().0.name(), "mine");
        });
    }

    #[gpui_kit::test]
    fn files_that_changed_elsewhere_are_read_again(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let included = Which::Included(conversions::DHIS2.into());
        let own = conversions::copy(dir.path(), &included, "mine").unwrap();
        let page = open(dir.path(), cx);
        update(&page, cx, |this, window, cx| {
            this.open(own.clone(), window, cx);
            editor(this).update(cx, |editor, cx| editor.open("import.toml", window, cx));
            own.write("import.toml", "title = \"New\"").unwrap();
            this.shown(window, cx);
            editor(this).update(cx, |editor, cx| {
                assert_eq!(editor.text(cx), "title = \"New\"");
                assert!(!editor.changed(cx));
            });
        });
    }
}
