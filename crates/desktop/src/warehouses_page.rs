// ABOUTME: The page that lists the saved warehouses, refreshes them, and shows their tables.
// ABOUTME: Its form, in warehouse_form.rs, adds and changes one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, Entity, SharedString, Subscription, Task, Window, div, px};

use jiff::Timestamp;

use crate::codes;
use crate::jobs::{local_time, precise_duration, thousands};
use crate::process::{self, Event, Outcome, Run};
use crate::progress::Progress;
use crate::queries::{own_folder, saved_in};
use crate::server_form::{forget_secret, saved_secret};
use crate::servers::Server;
use crate::trial;
use crate::ui::{
    self, Col, Message, body, card, follow, header, list_head, list_row, muted, output_lines, page,
};
use crate::views::{Library, View};
use crate::warehouse_form::{Done, WarehouseForm};
use crate::warehouses::{Contents, Source, Warehouse, Warehouses};

const COLS: [Col; 2] = [Col::new("Table", 0.7), Col::number("Rows", 0.3)];

/// The refresh that is running, or the last one that did.
struct Refresh {
    /// The warehouse's id.
    of: String,
    /// `None` while the Keychain is read, and once it has ended.
    run: Option<Run>,
    busy: bool,
    started: Instant,
    at: Timestamp,
    progress: Progress,
    lines: Vec<SharedString>,
    message: Message,
}

pub struct WarehousesPage {
    settings: PathBuf,
    /// `Err` when the file could not be read; it is then not written over.
    warehouses: Result<Warehouses, String>,
    servers: Vec<Server>,
    form: Option<(Entity<WarehouseForm>, Subscription)>,
    refresh: Option<Refresh>,
    /// The warehouse whose Remove was clicked once.
    removing: Option<String>,
    message: Message,
    /// What each folder has, by the warehouse's id. It can be on a disk that
    /// does not answer, so it is not read while the page is drawn.
    contents: HashMap<String, Contents>,
    looking: Option<Task<()>>,
}

impl WarehousesPage {
    pub fn new(settings: &Path) -> Self {
        WarehousesPage {
            settings: settings.to_path_buf(),
            warehouses: Warehouses::read(settings),
            servers: Vec::new(),
            form: None,
            refresh: None,
            removing: None,
            message: Message::None,
            contents: HashMap::new(),
            looking: None,
        }
    }

    /// Reads what the folders have now.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        let all = self.warehouses.iter().flat_map(|w| &w.warehouses);
        let folders: Vec<(String, PathBuf)> =
            all.map(|w| (w.id.clone(), w.folder.clone())).collect();
        let reading = cx.background_executor().spawn(async move {
            let read = |(id, folder): (_, PathBuf)| Some((id, Contents::read(&folder)?));
            folders.into_iter().filter_map(read).collect()
        });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let contents = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.contents = contents;
                cx.notify();
            });
        }));
    }

    pub fn set_servers(&mut self, servers: &[Server], cx: &mut Context<Self>) {
        self.servers = servers.to_vec();
        cx.notify();
    }

    /// Whether a warehouse is being refreshed.
    pub fn busy(&self) -> bool {
        self.refresh.as_ref().is_some_and(|r| r.busy)
    }

    pub fn open_form(
        &mut self,
        saved: Option<Warehouse>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.removing = None;
        self.message = Message::None;
        let Ok(warehouses) = self.warehouses.clone() else {
            return;
        };
        let servers = self.servers.clone();
        let views = Library::of(&self.settings).views;
        let queries = match saved_in(&own_folder(&self.settings)) {
            Ok(queries) => queries,
            Err(why) => {
                self.message = Message::Problem(why.into());
                Vec::new()
            }
        };
        let form =
            cx.new(|cx| WarehouseForm::new(warehouses, saved, servers, views, queries, window, cx));
        let done = cx.subscribe(&form, |this, _, done: &Done, cx| {
            if let Done::Saved(warehouses) = done {
                this.warehouses = Ok(warehouses.clone());
                this.look(cx);
            }
            this.form = None;
            cx.notify();
        });
        self.form = Some((form, done));
        cx.notify();
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.removing.as_deref() != Some(id) {
            self.removing = Some(id.to_string());
        } else if let Ok(warehouses) = &mut self.warehouses {
            self.removing = None;
            let keychain = warehouses
                .get(id)
                .filter(|w| w.schema.is_some())
                .map(|w| w.keychain_url());
            self.message = match warehouses.remove(id) {
                Ok(()) => {
                    if let Some(url) = keychain {
                        forget_secret(url, cx);
                    }
                    Message::Info("Removed from the list. Its folder is still there.".into())
                }
                Err(why) => Message::Problem(why.into()),
            };
        }
        cx.notify();
    }

    fn server_of(&self, warehouse: &Warehouse) -> Option<&Server> {
        match &warehouse.source {
            Source::Server(id) => self.servers.iter().find(|s| s.id == *id),
            Source::Files(_) => None,
        }
    }

    fn start(&mut self, warehouse: Warehouse, full: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.removing = None;
        self.message = Message::None;
        let server = self.server_of(&warehouse).cloned();
        let prepared = self.prepare(&warehouse, server.as_ref());
        let ready = prepared.is_ok();
        self.refresh = Some(Refresh {
            of: warehouse.id.clone(),
            run: None,
            busy: ready,
            started: Instant::now(),
            at: Timestamp::now(),
            progress: Progress::default(),
            lines: Vec::new(),
            message: match prepared {
                Ok(()) => Message::Info("Refreshing…".into()),
                Err(why) => Message::Problem(why.into()),
            },
        });
        cx.notify();
        if !ready {
            return;
        }
        let secret = match &server {
            Some(server) => saved_secret(server, cx),
            None => Task::ready(Ok(None)),
        };
        let database = connection_string(&warehouse, cx);
        cx.spawn(async move |this, cx| {
            let secrets = async {
                let secrets = (secret.await?, database.await?);
                for build in warehouse.builds()? {
                    let built = trial::end(trial::start(&process::program(), build)?).await;
                    if built.outcome != Outcome::Succeeded {
                        return Err(format!("The queries cannot be used: {}", built.why()));
                    }
                }
                Ok::<_, String>(secrets)
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                let started = secrets.and_then(|(secret, database)| {
                    let server = server.as_ref().map(|s| (s, secret.as_deref()));
                    process::start(&warehouse.call(server, database.as_deref(), full))
                });
                let Some(refresh) = &mut this.refresh else {
                    return;
                };
                match started {
                    Ok((run, events)) => {
                        refresh.run = Some(run);
                        follow(events, cx, |this, event, cx| this.on_event(event, cx));
                    }
                    Err(why) => {
                        refresh.busy = false;
                        refresh.message = Message::Problem(why.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Writes the files the refresh reads.
    fn prepare(&self, warehouse: &Warehouse, server: Option<&Server>) -> Result<(), String> {
        let library = Library::of(&self.settings);
        let views: Vec<&View> = warehouse
            .views
            .iter()
            .map(|name| {
                library
                    .views
                    .iter()
                    .find(|v| v.name == *name)
                    .ok_or_else(|| format!("There is no view {name} any more. Edit the warehouse."))
            })
            .collect::<Result<_, _>>()?;
        let queries = saved_in(&own_folder(&self.settings))?;
        warehouse.check(&library.views, &queries)?;
        let queries =
            queries
                .into_iter()
                .map(|query| match warehouse.queries.contains(&query.name()) {
                    true => codes::with_rows(&self.settings, query),
                    false => Ok(query),
                });
        let queries = queries.collect::<Result<Vec<_>, _>>()?;
        warehouse.prepare(server, &views, &queries)
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let Some(refresh) = &mut self.refresh else {
            return;
        };
        match event {
            Event::Err(line) if refresh.progress.take(&line) => {}
            Event::Out(line) | Event::Err(line) => refresh.lines.push(line.into()),
            Event::Ended(outcome) => {
                refresh.busy = false;
                refresh.run = None;
                let took = precise_duration(refresh.started.elapsed());
                refresh.message = match outcome {
                    Outcome::Succeeded => Message::Good(format!("Refreshed in {took}").into()),
                    Outcome::Stopped => Message::Stopped(format!("Stopped after {took}").into()),
                    Outcome::Failed(why) => {
                        let warehouse = self
                            .warehouses
                            .as_ref()
                            .ok()
                            .and_then(|w| w.get(&refresh.of));
                        let why = warehouse
                            .and_then(|w| w.last_error(refresh.at))
                            .unwrap_or(why);
                        Message::Problem(format!("Failed after {took}: {why}").into())
                    }
                };
                self.look(cx);
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(refresh) = &mut self.refresh
            && let Some(run) = &refresh.run
        {
            run.stop();
            refresh.progress.stop();
            refresh.message = Message::Info(ui::STOPPING.into());
            cx.notify();
        }
    }

    fn row(&self, warehouse: &Warehouse, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = |what: &str| SharedString::from(format!("{what}-{}", warehouse.id));
        let theme = cx.theme();
        let refresh = self.refresh.as_ref().filter(|r| r.of == warehouse.id);
        let running = refresh.is_some_and(|r| r.busy);
        let removing = self.removing.as_deref() == Some(&warehouse.id);
        let from = match &warehouse.source {
            Source::Server(_) => self.server_of(warehouse).map(|s| s.name.clone()),
            Source::Files(files) => Some(match files.as_slice() {
                [one] => one.display().to_string(),
                many => format!("{} files and folders", many.len()),
            }),
        };
        let usable = from.is_some();
        let contents = self.contents.get(&warehouse.id);
        let folder = warehouse.folder.clone();
        let (again, full) = (warehouse.clone(), warehouse.clone());
        let (edited, removed) = (warehouse.clone(), warehouse.id.clone());
        let run = if running {
            Button::new(id("stop"))
                .danger()
                .small()
                .label("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            Button::new(id("refresh"))
                .primary()
                .small()
                .label("Refresh")
                .disabled(self.busy() || !usable)
                .on_click(cx.listener(move |this, _, _, cx| this.start(again.clone(), false, cx)))
        };
        let from_server = matches!(warehouse.source, Source::Server(_));
        let about = div()
            .v_flex()
            .gap_2()
            .px(px(12.))
            .py(px(10.))
            .child(
                div()
                    .h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_semibold()
                            .child(warehouse.name.clone()),
                    )
                    .child(run)
                    .when(from_server && contents.is_some(), |this| {
                        this.child(
                            Button::new(id("full"))
                                .small()
                                .label("Download all again")
                                .disabled(self.busy() || !usable)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start(full.clone(), true, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(id("edit"))
                            .small()
                            .label("Edit…")
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_form(Some(edited.clone()), window, cx)
                            })),
                    )
                    .child(
                        Button::new(id("remove"))
                            .small()
                            .when(removing, |this| this.danger())
                            .label(if removing {
                                "Remove this warehouse"
                            } else {
                                "Remove"
                            })
                            .disabled(running)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove(&removed, cx))),
                    ),
            )
            .child(match from {
                Some(from) => {
                    let database = match &warehouse.schema {
                        Some(schema) => format!(", and to PostgreSQL schema {schema}"),
                        None => String::new(),
                    };
                    muted(format!("From {from} to {}{database}", folder.display()), cx)
                }
                None => div()
                    .text_color(theme.danger)
                    .child("Its server was removed. Edit the warehouse and choose another."),
            })
            .child(
                div()
                    .h_flex()
                    .gap_3()
                    .child(muted(
                        match contents {
                            Some(c) => format!("Refreshed {}", local_time(c.refreshed_at)),
                            None => "No tables yet".into(),
                        },
                        cx,
                    ))
                    .when(contents.is_some(), |this| {
                        this.child(
                            Button::new(id("show"))
                                .small()
                                .label("Show in Finder")
                                .on_click(move |_, _, cx| cx.open_with_system(&folder)),
                        )
                    }),
            )
            .children(refresh.and_then(|r| r.message.line(cx)))
            .children(
                refresh
                    .filter(|r| r.busy)
                    .and_then(|r| r.progress.bars("refresh-progress", cx)),
            )
            .children(refresh.filter(|r| !r.lines.is_empty()).map(|r| {
                output_lines("refresh-line", &r.lines, cx)
                    .id("refresh-lines")
                    .max_h(px(200.))
                    .overflow_y_scroll()
            }));
        card(cx)
            .flex_none()
            .child(about)
            .children(contents.map(|contents| tables(contents, cx)))
    }
}

/// The tables and the rows of each.
fn tables(contents: &Contents, cx: &App) -> Div {
    let rows = contents.rows.iter().map(|(name, rows)| {
        let cells = [
            name.clone().into_any_element(),
            thousands(*rows).into_any_element(),
        ];
        list_row(&COLS, cells, cx)
    });
    div()
        .v_flex()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(list_head(&COLS, cx))
        .children(rows)
}

/// The warehouse's PostgreSQL connection string, or `None` when its tables
/// are not loaded into a database.
fn connection_string(warehouse: &Warehouse, cx: &App) -> Task<Result<Option<String>, String>> {
    if warehouse.schema.is_none() {
        return Task::ready(Ok(None));
    }
    let read = cx.read_credentials(&warehouse.keychain_url());
    cx.spawn(async move |_| match read.await {
        Ok(Some((_, url))) => String::from_utf8(url)
            .map(Some)
            .map_err(|_| "The connection string in the Keychain is not text.".into()),
        Ok(None) => Err("The Keychain has no connection string for this warehouse. \
                         Edit the warehouse and enter it again."
            .into()),
        Err(e) => Err(format!("Could not read the Keychain: {e}")),
    })
}

impl Render for WarehousesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((form, _)) = &self.form {
            return page().child(form.clone());
        }
        let content = match &self.warehouses {
            Err(why) => div().text_color(cx.theme().danger).child(why.clone()),
            Ok(all) if all.warehouses.is_empty() => muted(
                "None yet. A warehouse is a folder of Parquet tables made from a FHIR server or \
                 from files. Each refresh gets what changed and updates the tables.",
                cx,
            ),
            Ok(all) => div()
                .v_flex()
                .flex_none()
                .gap(px(12.))
                .children(all.warehouses.iter().map(|w| self.row(w, cx))),
        };
        page()
            .child(
                header("Warehouses", "Tables kept up to date from FHIR data", cx).child(
                    Button::new("add-warehouse")
                        .primary()
                        .label("Add warehouse…")
                        .disabled(self.busy() || self.warehouses.is_err())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_form(None, window, cx)),
                        ),
                ),
            )
            .child(
                body()
                    .id("warehouses")
                    .overflow_y_scroll()
                    .children(self.message.line(cx))
                    .child(content),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_warehouse_that_cannot_run_says_why(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let warehouse = Warehouse {
            id: "w1".into(),
            name: "Clinic".into(),
            source: Source::Server("gone".into()),
            folder: dir.path().join("w"),
            bulk: false,
            views: vec!["Patients".into()],
            queries: Vec::new(),
            libraries: Vec::new(),
            settings_file: None,
            locations: false,
            schema: None,
            not_loaded: vec![],
            only_changes: false,
        };
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, _| WarehousesPage::new(dir.path()));
        window
            .update(cx, |page, _, cx| {
                let message = |page: &WarehousesPage| {
                    page.refresh.as_ref().unwrap().message.problem().to_string()
                };
                page.start(warehouse.clone(), false, cx);
                assert!(message(page).contains("server was removed"));
                assert!(!page.busy());
                let other = Warehouse {
                    views: vec!["Other".into()],
                    ..warehouse.clone()
                };
                page.start(other, false, cx);
                assert!(message(page).contains("no view Other"));
                assert!(!warehouse.folder.exists());
            })
            .unwrap();
    }
}
