// ABOUTME: FHIR Pipes Studio (fhir-pipes-studio): a window that runs fhir-pipes exports and makes tables from them.
// ABOUTME: Started directly, or as `fhir-pipes studio` when installed next to fhir-pipes.

mod adopted;
mod ai;
mod ai_panel;
mod builder;
mod builder_pane;
mod cases;
mod checks;
mod codes;
mod codes_page;
mod conversion_editor;
mod conversions;
mod conversions_page;
mod draft;
mod export;
mod export_page;
mod fields;
mod files_form;
mod grid;
mod guides;
mod jobs;
mod jobs_page;
mod menus;
mod omop;
mod omop_page;
mod package;
mod places;
mod places_page;
mod process;
mod progress;
mod queries;
mod queries_page;
mod query_editor;
mod query_tables;
mod sample;
mod server_form;
mod servers;
mod servers_page;
mod settings;
mod settings_page;
mod shell;
mod source_form;
mod source_import;
mod source_page;
mod source_picker;
mod sources;
mod sources_page;
mod sql_pane;
mod start_page;
mod stored;
mod style;
mod tables;
mod tables_page;
mod tests_pane;
mod transfer;
mod transfer_page;
mod trial;
mod type_picker;
mod ui;
mod upload;
mod upload_fields;
mod view_editor;
mod views;
mod views_page;
mod vocabulary;
mod vocabulary_page;
mod warehouse_form;
mod warehouses;
mod warehouses_page;
mod web;

use std::time::Duration;

use gpui_kit::{
    App, AppContext, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, point, px,
    size,
};

/// The longest that quitting waits for programs that were told to stop.
const QUIT_WAIT: Duration = Duration::from_secs(5);

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            style::install(style::Appearance::read(&settings::dir()), cx);
            menus::install(cx);
            cx.background_spawn(async { guides::tidy(&settings::dir()) })
                .detach();
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            // By the time this is polled the pages are gone and have told what
            // they run to stop. An app that ended now would leave its files.
            cx.on_app_quit(|_| async { process::wait_for_all(QUIT_WAIT) })
                .detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1360.), px(880.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("FHIR Pipes Studio".into()),
                    // The sidebar and the page headers reach the top.
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(14.))),
                }),
                app_owns_titlebar_drag: true,
                window_min_size: Some(size(px(860.), px(560.))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                style::follow_appearance(window, cx);
                cx.new(|cx| shell::Shell::new(&settings::dir(), window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
