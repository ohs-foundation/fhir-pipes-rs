// ABOUTME: The page for warehouses: databases of tables that are kept up to date from FHIR data.
// ABOUTME: It says what the command line can do; the app cannot set warehouses up yet.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Window, px};

use crate::ui::{body, header, page};

const ABOUT: &str = "The app can't set up warehouses yet. On the command line, \
    “fhir-pipes refresh” gets what has changed on a FHIR server and updates the tables \
    of your views.";

pub struct WarehousesPage;

impl Render for WarehousesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        page()
            .child(header(
                "Warehouses",
                "Tables kept up to date from FHIR data",
                cx,
            ))
            .child(
                body()
                    .max_w(px(620.))
                    .text_color(cx.theme().muted_foreground)
                    .child(ABOUT),
            )
    }
}
