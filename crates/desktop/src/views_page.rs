// ABOUTME: The page that lists the ViewDefinitions: the app's own and the ones in the person's views folder.
// ABOUTME: Tables are made from them on the tables page.

use std::path::{Path, PathBuf};

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Div, SharedString, Window, div, px};

use crate::settings::make_private_dir;
use crate::ui::{Col, body, card, header, list_head, list_row, muted, page, section};
use crate::views::{Library, View};

pub struct ViewsPage {
    dir: PathBuf,
    library: Library,
    problem: Option<SharedString>,
}

const COLS: [Col; 4] = [
    Col::new("Name", 0.28),
    Col::new("Title", 0.36),
    Col::new("Reads", 0.24),
    Col::number("Columns", 0.12),
];

impl ViewsPage {
    pub fn new(settings: &Path) -> Self {
        let dir = settings.join("views");
        ViewsPage {
            library: Library::read(&dir),
            dir,
            problem: None,
        }
    }

    /// The page was opened: files may have changed since.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.library = Library::read(&self.dir);
        cx.notify();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        match make_private_dir(&self.dir) {
            Ok(()) => cx.open_with_system(&self.dir),
            Err(e) => {
                self.problem = Some(format!("Could not make the folder: {e}").into());
                cx.notify();
            }
        }
    }

    fn list(
        &self,
        title: &'static str,
        note: impl Into<SharedString>,
        views: &[&View],
        cx: &Context<Self>,
    ) -> Div {
        let rows = views.iter().map(|view| {
            list_row(
                &COLS,
                [
                    div()
                        .font_semibold()
                        .child(view.name.clone())
                        .into_any_element(),
                    view.title.clone().into_any_element(),
                    view.resource.clone().into_any_element(),
                    view.columns.to_string().into_any_element(),
                ],
                cx,
            )
        });
        div()
            .v_flex()
            .gap(px(6.))
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(section(title))
                    .child(muted(note, cx)),
            )
            .child(card(cx).child(list_head(&COLS, cx)).children(rows))
    }
}

impl Render for ViewsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (own, starters): (Vec<&View>, Vec<&View>) =
            self.library.views.iter().partition(|v| v.own);
        let danger = cx.theme().danger;
        let problems = self
            .library
            .problems
            .iter()
            .map(|why| SharedString::from(why.clone()))
            .chain(self.problem.clone())
            .map(|why| div().text_color(danger).child(why));
        page()
            .child(
                header("Views", "SQL-on-FHIR ViewDefinitions", cx).child(
                    Button::new("open-views")
                        .label("Your views folder")
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                ),
            )
            .child(
                body()
                    .id("views")
                    .overflow_y_scroll()
                    .children(problems)
                    .when(!own.is_empty(), |this| {
                        this.child(self.list("Yours", self.dir.display().to_string(), &own, cx))
                    })
                    .child(self.list("Included", "Come with the app", &starters, cx)),
            )
    }
}
