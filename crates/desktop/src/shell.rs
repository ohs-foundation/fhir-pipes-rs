// ABOUTME: The app's window: a sidebar that lists its places, and the page of the one that is open.
// ABOUTME: It keeps the pages, and passes to one what another asks for.

use std::path::{Path, PathBuf};

use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, TestSupportExt as _, Window, div, px};

use crate::conversions_page::ConversionsPage;
use crate::export_page::{self, ExportPage};
use crate::jobs_page::{self, JobsPage};
use crate::menus;
use crate::omop_page::OmopPage;
use crate::process;
use crate::queries::From;
use crate::queries_page::QueriesPage;
use crate::sample;
use crate::servers::Server;
use crate::servers_page::{ServersChanged, ServersPage};
use crate::settings_page::{OpenSettings, SettingsPage};
use crate::sources_page::{self, SourcesPage};
use crate::start_page::{self, StartPage, is_new};
use crate::tables_page::TablesPage;
use crate::transfer_page::TransferPage;
use crate::ui::{drag_area, muted};
use crate::views_page::{self, ViewsPage};
use crate::warehouses_page::WarehousesPage;

/// The app's version as the sidebar shows it, such as 0.1.
const VERSION: &str = concat!(
    "Version ",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// An entry of the sidebar. To add a page: a place here, its title, its
/// group, and its entity in [`Shell::page`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Start,
    Servers,
    Exports,
    Jobs,
    Transfer,
    Views,
    Queries,
    Tables,
    Warehouses,
    Omop,
    Sources,
    Conversions,
    Settings,
}

impl Place {
    /// The sidebar's groups, in order.
    const GROUPS: [(&'static str, &'static [Place]); 4] = [
        (
            "FHIR data",
            &[Place::Servers, Place::Exports, Place::Jobs, Place::Transfer],
        ),
        (
            "Analysis",
            &[
                Place::Views,
                Place::Queries,
                Place::Tables,
                Place::Warehouses,
                Place::Omop,
            ],
        ),
        ("Other systems", &[Place::Sources, Place::Conversions]),
        ("App", &[Place::Settings]),
    ];

    fn title(self) -> &'static str {
        match self {
            Place::Start => "Start",
            Place::Servers => "Servers",
            Place::Exports => "Exports",
            Place::Jobs => "Jobs",
            Place::Transfer => "Copy to a server",
            Place::Views => "Views",
            Place::Queries => "Queries",
            Place::Tables => "Tables",
            Place::Warehouses => "Warehouses",
            Place::Omop => "OMOP",
            Place::Sources => "External sources",
            Place::Conversions => "Conversions",
            Place::Settings => "Settings",
        }
    }
}

pub struct Shell {
    place: Place,
    start: Entity<StartPage>,
    servers: Entity<ServersPage>,
    exports: Entity<ExportPage>,
    jobs: Entity<JobsPage>,
    transfer: Entity<TransferPage>,
    views: Entity<ViewsPage>,
    queries: Entity<QueriesPage>,
    tables: Entity<TablesPage>,
    warehouses: Entity<WarehousesPage>,
    omop: Entity<OmopPage>,
    sources: Entity<SourcesPage>,
    conversions: Entity<ConversionsPage>,
    settings: Entity<SettingsPage>,
    /// The folder the app keeps its files in.
    settings_folder: PathBuf,
    /// The export page asked for the server form, and is shown again when
    /// it closes.
    back_to_exports: bool,
    /// The places where something is running.
    busy: Vec<Place>,
}

impl Shell {
    /// With what is saved in `settings`.
    pub fn new(settings: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let servers = cx.new(|_| ServersPage::new(settings));
        let saved = servers.read(cx).servers().to_vec();
        let jobs = cx.new(|_| {
            let mut jobs = JobsPage::new(settings);
            jobs.set_servers(&saved);
            jobs
        });
        let warehouses = cx.new(|cx| {
            let mut warehouses = WarehousesPage::new(settings);
            warehouses.set_servers(&saved, cx);
            warehouses
        });
        let place = if is_new(settings) {
            Place::Start
        } else if saved.is_empty() {
            Place::Servers
        } else {
            Place::Exports
        };
        let transfer = cx.new(|cx| TransferPage::new(&saved, window, cx));
        let exports = cx.new(|cx| ExportPage::new(saved, jobs.clone(), window, cx));
        cx.subscribe_in(&servers, window, Self::servers_changed)
            .detach();
        cx.subscribe_in(
            &jobs,
            window,
            |this, _, ask: &jobs_page::Ask, window, cx| {
                this.exports.update(cx, |exports, cx| match ask {
                    jobs_page::Ask::Run(job) => exports.run_job(job, window, cx),
                    jobs_page::Ask::Open(job) => exports.open_job(job, window, cx),
                });
                this.go(Place::Exports, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(&exports, window, Self::export_asks)
            .detach();
        let views = cx.new(|_| ViewsPage::new(settings));
        cx.subscribe_in(
            &views,
            window,
            |this, _, views_page::Build(name, data), window, cx| {
                this.go(Place::Tables, window, cx);
                this.tables.update(cx, |tables, cx| {
                    tables.use_view(name, data.as_deref(), window, cx)
                });
            },
        )
        .detach();
        let shell = cx.weak_entity();
        let may_close = move |window: &mut Window, cx: &mut App| {
            shell
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        };
        menus::close_when(may_close, window, cx);
        let shell = cx.weak_entity();
        let save = move |window: &mut Window, cx: &mut App| {
            let _ = shell.update(cx, |this, cx| this.save(window, cx));
        };
        menus::save_with(save, cx);
        let shell = cx.weak_entity();
        App::on_action(cx, move |_: &OpenSettings, cx| {
            let _ = shell.update(cx, |this, cx| {
                this.place = Place::Settings;
                cx.notify();
            });
        });
        let sources = cx.new(|_| SourcesPage::new(settings));
        cx.subscribe_in(
            &sources,
            window,
            |this, _, ask: &sources_page::Ask, window, cx| match ask {
                sources_page::Ask::Tables(out) => this.make_tables(out, window, cx),
                sources_page::Ask::Conversion(which) => {
                    this.go(Place::Conversions, window, cx);
                    this.conversions.update(cx, |conversions, cx| {
                        conversions.show(which.clone(), window, cx)
                    });
                }
            },
        )
        .detach();
        let start = cx.new(|_| StartPage::new(settings));
        cx.subscribe_in(&start, window, Self::start_asks).detach();
        let tables = cx.new(|cx| TablesPage::new(settings, window, cx));
        let omop = cx.new(|cx| OmopPage::new(settings, window, cx));
        cx.observe(&exports, |this, _, cx| this.show_busy(cx))
            .detach();
        cx.observe(&transfer, |this, _, cx| this.show_busy(cx))
            .detach();
        cx.observe(&tables, |this, _, cx| this.show_busy(cx))
            .detach();
        cx.observe(&warehouses, |this, _, cx| this.show_busy(cx))
            .detach();
        cx.observe(&omop, |this, _, cx| this.show_busy(cx)).detach();
        cx.observe(&sources, |this, _, cx| this.show_busy(cx))
            .detach();
        Shell {
            place,
            start,
            settings_folder: settings.to_path_buf(),
            servers,
            exports,
            jobs,
            transfer,
            views,
            queries: cx.new(|cx| QueriesPage::new(settings, window, cx)),
            tables,
            warehouses,
            omop,
            settings: cx.new(|cx| SettingsPage::new(settings, window, cx)),
            sources,
            conversions: cx.new(|_| ConversionsPage::new(settings)),
            back_to_exports: false,
            busy: Vec::new(),
        }
    }

    /// Marks the places where something is running. The pages say that they
    /// changed far more often than this does.
    fn show_busy(&mut self, cx: &mut Context<Self>) {
        let busy = [
            (Place::Exports, self.exports.read(cx).running()),
            (Place::Transfer, self.transfer.read(cx).busy()),
            (Place::Tables, self.tables.read(cx).busy()),
            (Place::Warehouses, self.warehouses.read(cx).busy()),
            (Place::Omop, self.omop.read(cx).busy(cx)),
            (Place::Sources, self.sources.read(cx).busy(cx)),
        ];
        let busy: Vec<Place> = busy.into_iter().filter(|b| b.1).map(|b| b.0).collect();
        if busy != self.busy {
            self.busy = busy;
            cx.notify();
        }
    }

    /// Saves the view, query or conversion that is open on the page.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.place {
            Place::Views => self.views.update(cx, |views, cx| views.save(window, cx)),
            Place::Queries => self
                .queries
                .update(cx, |queries, cx| queries.save(window, cx)),
            Place::Conversions => self
                .conversions
                .update(cx, |conversions, cx| conversions.save(window, cx)),
            _ => {}
        }
    }

    /// Whether the window can close now. Else it closes once each view,
    /// query and conversion with edits is saved or given up, and what is running may be
    /// stopped. It asks about one after the other.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.views.update(cx, |views, cx| views.changed(cx)) {
            self.go(Place::Views, window, cx);
            let shell = cx.weak_entity();
            self.views.update(cx, |views, cx| {
                let then = move |window: &mut Window, cx: &mut App| {
                    let _ = shell.update(cx, |this, cx| this.close_queries(window, cx));
                };
                views.leave(then, window, cx)
            });
            return false;
        }
        if self.queries.update(cx, |queries, cx| queries.changed(cx)) {
            self.close_queries(window, cx);
            return false;
        }
        if self.conversions.read(cx).changed(cx) {
            self.close_conversions(window, cx);
            return false;
        }
        if process::running() {
            menus::close(window, cx);
            return false;
        }
        true
    }

    /// Closes the window once no edit of a query, or of a conversion, would
    /// be lost by it.
    fn close_queries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.queries.update(cx, |queries, cx| queries.changed(cx)) {
            self.go(Place::Queries, window, cx);
        }
        let shell = cx.weak_entity();
        let then = move |window: &mut Window, cx: &mut App| {
            // With nothing to ask, this is done while the shell is updated.
            window.defer(cx, move |window, cx| {
                let _ = shell.update(cx, |this, cx| this.close_conversions(window, cx));
            });
        };
        self.queries
            .update(cx, |queries, cx| queries.leave(then, window, cx));
    }

    fn close_conversions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conversions.read(cx).changed(cx) {
            self.go(Place::Conversions, window, cx);
        }
        self.conversions.update(cx, |conversions, cx| {
            conversions.leave(menus::close, window, cx)
        });
    }

    fn servers_changed(
        &mut self,
        servers: &Entity<ServersPage>,
        changed: &ServersChanged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ServersChanged::Saved { selected } = changed {
            let saved = servers.read(cx).servers().to_vec();
            self.jobs.update(cx, |jobs, cx| {
                jobs.set_servers(&saved);
                cx.notify();
            });
            self.warehouses
                .update(cx, |warehouses, cx| warehouses.set_servers(&saved, cx));
            self.transfer
                .update(cx, |transfer, cx| transfer.set_servers(&saved, window, cx));
            self.exports.update(cx, |exports, cx| {
                exports.set_servers(saved, selected.as_deref(), window, cx)
            });
        }
        if std::mem::take(&mut self.back_to_exports) {
            self.go(Place::Exports, window, cx);
        }
    }

    fn start_asks(
        &mut self,
        _: &Entity<StartPage>,
        ask: &start_page::Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ask {
            start_page::Ask::AddServer => self.server_form(None, window, cx),
            start_page::Ask::Tables(folder) => self.make_tables(folder, window, cx),
            start_page::Ask::SampleQuery => {
                self.go(Place::Queries, window, cx);
                if let Some(query) = sample::query(&self.settings_folder) {
                    let from = From::Export(sample::folder(&self.settings_folder));
                    self.queries.update(cx, |queries, cx| {
                        queries.show_saved(query, from, window, cx)
                    });
                }
            }
        }
    }

    /// Opens the form for a server, or a new one, and exports after it.
    fn server_form(&mut self, server: Option<Server>, window: &mut Window, cx: &mut Context<Self>) {
        self.back_to_exports = true;
        self.servers
            .update(cx, |servers, cx| servers.open_form(server, window, cx));
        self.place = Place::Servers;
        cx.notify();
    }

    fn export_asks(
        &mut self,
        _: &Entity<ExportPage>,
        ask: &export_page::Ask,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ask {
            export_page::Ask::Server(server) => self.server_form(server.clone(), window, cx),
            export_page::Ask::Tables(out) => self.make_tables(out, window, cx),
            export_page::Ask::Omop(out) => {
                self.omop
                    .update(cx, |omop, cx| omop.use_export(out, window, cx));
                self.go(Place::Omop, window, cx);
            }
            export_page::Ask::Transfer(out) => {
                self.transfer
                    .update(cx, |transfer, cx| transfer.use_export(out, window, cx));
                self.go(Place::Transfer, window, cx);
            }
        }
    }

    /// Opens the tables page on the resources in `out`.
    fn make_tables(&mut self, out: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.tables
            .update(cx, |tables, cx| tables.use_export(out, window, cx));
        self.go(Place::Tables, window, cx);
    }

    fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        self.place = place;
        self.back_to_exports = false;
        match place {
            Place::Views => self.views.update(cx, |views, cx| views.shown(window, cx)),
            Place::Queries => self.queries.update(cx, |queries, cx| queries.shown(cx)),
            Place::Transfer => self.transfer.update(cx, |t, cx| t.look(cx)),
            Place::Tables => self.tables.update(cx, |t, cx| t.shown(window, cx)),
            Place::Warehouses => self.warehouses.update(cx, |w, cx| w.look(cx)),
            Place::Omop => self.omop.update(cx, |omop, cx| omop.shown(cx)),
            Place::Sources => self.sources.update(cx, |sources, cx| sources.shown(cx)),
            Place::Conversions => self
                .conversions
                .update(cx, |conversions, cx| conversions.shown(window, cx)),
            _ => {}
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn tables(&self) -> Entity<TablesPage> {
        self.tables.clone()
    }

    /// A click in the sidebar: on the place that is open, it returns from what
    /// was opened there. A form is left only with its own buttons.
    fn pick(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if place != self.place {
            return self.go(place, window, cx);
        }
        match place {
            Place::Exports => self.exports.update(cx, |p, cx| p.back(cx)),
            Place::Views => self.views.update(cx, |p, cx| p.back(window, cx)),
            Place::Queries => self.queries.update(cx, |p, cx| p.back(window, cx)),
            Place::Tables => self.tables.update(cx, |p, cx| p.back(cx)),
            Place::Omop => self.omop.update(cx, |p, cx| p.back(cx)),
            Place::Sources => self.sources.update(cx, |p, cx| p.back(cx)),
            Place::Conversions => self.conversions.update(cx, |p, cx| p.back(window, cx)),
            _ => {}
        }
    }

    fn page(&self) -> AnyElement {
        match self.place {
            Place::Start => self.start.clone().into_any_element(),
            Place::Servers => self.servers.clone().into_any_element(),
            Place::Exports => self.exports.clone().into_any_element(),
            Place::Jobs => self.jobs.clone().into_any_element(),
            Place::Transfer => self.transfer.clone().into_any_element(),
            Place::Views => self.views.clone().into_any_element(),
            Place::Queries => self.queries.clone().into_any_element(),
            Place::Tables => self.tables.clone().into_any_element(),
            Place::Warehouses => self.warehouses.clone().into_any_element(),
            Place::Omop => self.omop.clone().into_any_element(),
            Place::Sources => self.sources.clone().into_any_element(),
            Place::Conversions => self.conversions.clone().into_any_element(),
            Place::Settings => self.settings.clone().into_any_element(),
        }
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        div()
            .v_flex()
            .flex_none()
            .w(px(176.))
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                // The window's own buttons are drawn over this.
                drag_area("sidebar-drag").flex_none().h(px(38.)),
            )
            .child(
                div()
                    .px(px(20.))
                    .pb(px(6.))
                    .text_size(px(15.))
                    .font_semibold()
                    .child("FHIR Pipes Studio"),
            )
            .child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .child(self.entry(Place::Start, cx)),
            )
            .children(Place::GROUPS.map(|(title, places)| {
                div()
                    .v_flex()
                    .gap(px(2.))
                    .px(px(10.))
                    .pt(px(12.))
                    .child(
                        muted(title, cx)
                            .px(px(10.))
                            .pb(px(2.))
                            .text_size(px(11.))
                            .font_medium(),
                    )
                    .children(places.iter().map(|place| self.entry(*place, cx)))
            }))
            .child(div().flex_1())
            .child(muted(VERSION, cx).px(px(20.)).pb(px(16.)))
    }

    fn entry(&self, place: Place, cx: &Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let open = place == self.place;
        div()
            .id(place.title())
            .h_flex()
            .justify_between()
            .role(gpui_kit::Role::Tab)
            .aria_label(place.title())
            .aria_selected(open)
            .px(px(10.))
            .py(px(6.))
            .rounded(theme.radius)
            .tab_index(0)
            .focus_visible(|this| this.bg(theme.sidebar_accent))
            .when(open, |this| {
                this.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
                    .font_semibold()
            })
            .when(!open, |this| {
                this.hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .child(place.title())
            .children(self.busy.contains(&place).then(|| {
                div()
                    .id(("running", place as usize))
                    .role(gpui_kit::Role::Image)
                    .aria_label(format!("{} is running", place.title()))
                    .size(px(8.))
                    .rounded_full()
                    .bg(theme.success)
                    .test_support()
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(place, window, cx)))
            .test_support()
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .h_flex()
            .items_start()
            .size_full()
            .text_sm()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().child(self.page()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::servers::Store;
    use gpui_kit::component::Root;
    use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
    use gpui_kit::{MouseButton, TestAppContext};

    #[gpui_kit::test]
    fn the_sample_opens_its_query_and_can_be_opened_again(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let shell = cx.new(|cx| Shell::new(dir.path(), window, cx));
            Root::new(shell, window, cx)
        });
        let click = |label: &'static str, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let button = window.find_by_label(label).bounds().center();
                window.pointer_down(button, MouseButton::Left, cx);
                window.pointer_up(button, MouseButton::Left, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        click("Try sample data", cx);
        assert!(sample::is_there(dir.path()));
        // The query is open: its page has the button that runs it.
        click("Run", cx);
        click("Start", cx);
        click("Open the query", cx);
        click("Run", cx);
        click("Start", cx);
        click("Remove", cx);
        assert!(!sample::is_there(dir.path()));
        // Its query is closed, and there is a list again.
        click("Queries", cx);
        click("New query", cx);
    }

    /// Adds a server through the form, from the export page. The test
    /// platform has no Keychain, so starting the export then stops at the
    /// missing secret.
    #[gpui_kit::test]
    fn an_added_server_is_saved_without_its_secret_and_selected(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let v = cx.new(|cx| Shell::new(dir.path(), window, cx));
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let shell = view.unwrap();
        let click = |label: &'static str, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let button = window.find_by_label(label).bounds().center();
                window.pointer_down(button, MouseButton::Left, cx);
                window.pointer_up(button, MouseButton::Left, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        // With nothing set up yet, the app opens on the ways to begin.
        shell.read_with(cx, |s, _| assert_eq!(s.place, Place::Start));
        click("Exports", cx);
        click("Add server…", cx);
        shell.read_with(cx, |s, _| assert_eq!(s.place, Place::Servers));
        let form = shell
            .read_with(cx, |s, cx| s.servers.read(cx).form())
            .unwrap();
        click("Save", cx);
        form.read_with(cx, |f, _| assert_eq!(f.problem_shown(), "Enter a name."));
        cx.update_window(window.into(), |_, window, cx| {
            form.update(cx, |f, cx| {
                f.fill("Clinic", "https://example.org/fhir", "s3cret", window, cx)
            });
        })
        .unwrap();
        click("Save", cx);

        let file = std::fs::read_to_string(dir.path().join("servers.json")).unwrap();
        assert!(
            file.contains("Clinic") && file.contains("\"token\""),
            "{file}"
        );
        assert!(!file.contains("s3cret"), "{file}");
        let exports = shell.read_with(cx, |s, cx| {
            assert!(s.servers.read(cx).form().is_none());
            assert_eq!(s.place, Place::Exports);
            s.exports.clone()
        });
        cx.update_window(window.into(), |_, window, cx| {
            exports.update(cx, |e, cx| {
                assert_eq!(e.server_name(cx).as_deref(), Some("Clinic"));
                e.fill("Patient", "/nonexistent", window, cx);
            });
        })
        .unwrap();
        click("Start export", cx);
        exports.read_with(cx, |e, _| {
            assert!(
                e.problem_shown().contains("no secret"),
                "{}",
                e.problem_shown()
            );
        });

        click("Edit…", cx);
        click("Remove", cx);
        click("Remove this server and its secret", cx);
        assert!(Store::read(dir.path()).unwrap().servers.is_empty());
        exports.update(cx, |e, cx| assert_eq!(e.server_name(cx), None));
    }

    #[gpui_kit::test]
    fn every_place_opens(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let v = cx.new(|cx| Shell::new(dir.path(), window, cx));
            view = Some(v.clone());
            Root::new(v, window, cx)
        });
        let shell = view.unwrap();
        for place in Place::GROUPS.iter().flat_map(|(_, places)| *places) {
            cx.update_window(window.into(), |_, window, cx| {
                shell.update(cx, |shell, cx| shell.go(*place, window, cx));
                window.render_frame(cx);
                window.find_by_label(place.title());
            })
            .unwrap();
        }
    }
}
