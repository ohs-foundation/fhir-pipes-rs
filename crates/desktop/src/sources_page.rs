// ABOUTME: The page for data that comes from systems other than FHIR servers, such as DHIS2.
// ABOUTME: It says what the command line can do; the app cannot set sources up yet.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Window, px};

use crate::ui::{body, header, page};

const ABOUT: &str = "The app can't set up external sources yet. On the command line, \
    “fhir-pipes dhis2 extract” gets org units, indicators and values from DHIS2, and \
    “fhir-pipes import” makes FHIR resources of them.";

pub struct SourcesPage;

impl Render for SourcesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        page()
            .child(header(
                "External sources",
                "Data from DHIS2 and other systems",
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
