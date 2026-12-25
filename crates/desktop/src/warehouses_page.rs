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
use crate::upload::{Preview, Upload};
use crate::views::{Library, View};
use crate::warehouse_form::{Done, WarehouseForm};
use crate::warehouses::{Contents, Source, Warehouse, Warehouses, Work};

const COLS: [Col; 2] = [Col::new("Table", 0.7), Col::number("Rows", 0.3)];

/// The refresh or upload that is running, or the last one that did.
struct Refresh {
    work: Work,
    /// Where it uploads to, and once a preview has ended, what it found.
    upload: Option<Upload>,
    preview: Option<Preview>,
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
            let keychain = warehouses.get(id).map_or([None, None], |w| {
                [
                    w.schema.is_some().then(|| w.keychain_url()),
                    w.upload.is_some().then(|| w.upload_url()),
                ]
            });
            self.message = match warehouses.remove(id) {
                Ok(()) => {
                    for url in keychain.into_iter().flatten() {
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

    fn start(&mut self, warehouse: Warehouse, work: Work, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.removing = None;
        self.message = Message::None;
        let server = self.server_of(&warehouse).cloned();
        let prepared = self.prepare(&warehouse, server.as_ref());
        let ready = prepared.is_ok();
        self.refresh = Some(Refresh {
            work,
            upload: warehouse.upload.clone().filter(|_| warehouse.uploads(work)),
            preview: None,
            of: warehouse.id.clone(),
            run: None,
            busy: ready,
            started: Instant::now(),
            at: Timestamp::now(),
            progress: Progress::default(),
            lines: Vec::new(),
            message: match prepared {
                Ok(()) => Message::Info(
                    match work {
                        Work::Refresh | Work::Full => "Refreshing…",
                        Work::PreviewUpload => "Comparing with the bucket…",
                        Work::Upload => "Uploading…",
                    }
                    .into(),
                ),
                Err(why) => Message::Problem(why.into()),
            },
        });
        cx.notify();
        if !ready {
            return;
        }
        // An upload alone does not reach the server or the database.
        let refreshes = matches!(work, Work::Refresh | Work::Full);
        let secret = match &server {
            Some(server) if refreshes => saved_secret(server, cx),
            _ => Task::ready(Ok(None)),
        };
        let database = match refreshes && warehouse.schema.is_some() {
            true => own_secret(&warehouse.keychain_url(), "connection string", cx),
            false => Task::ready(Ok(None)),
        };
        let bucket_key = match warehouse.uploads(work) {
            true => own_secret(&warehouse.upload_url(), "secret access key", cx),
            false => Task::ready(Ok(None)),
        };
        cx.spawn(async move |this, cx| {
            let secrets = async {
                let secrets = (secret.await?, database.await?, bucket_key.await?);
                let builds = if refreshes {
                    warehouse.builds()?
                } else {
                    Vec::new()
                };
                for build in builds {
                    let built = trial::end(trial::start(&process::program(), build)?).await;
                    if built.outcome != Outcome::Succeeded {
                        return Err(format!("The queries cannot be used: {}", built.why()));
                    }
                }
                Ok::<_, String>(secrets)
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                let started = secrets.and_then(|(secret, database, bucket_key)| {
                    let server = server.as_ref().map(|s| (s, secret.as_deref()));
                    let upload = match (&warehouse.upload, bucket_key) {
                        (Some(upload), Some(key)) => upload.env(&key)?,
                        _ => Vec::new(),
                    };
                    process::start(&warehouse.call(server, database.as_deref(), upload, work))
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
                let changes = Preview::of(refresh.lines.iter().map(|line| line.as_ref()));
                let left = changes.about_left();
                let refused = refresh.upload.as_ref();
                let refused = refused.and_then(|upload| changes.refused(&upload.target()));
                refresh.message = match outcome {
                    Outcome::Failed(_) if let Some(why) = refused => {
                        // The tables are made before the upload is.
                        let refreshed = match refresh.work {
                            Work::Refresh | Work::Full => format!("Refreshed in {took}. "),
                            Work::PreviewUpload | Work::Upload => String::new(),
                        };
                        Message::Problem(format!("{refreshed}{why}").into())
                    }
                    Outcome::Succeeded => match (refresh.work, &refresh.upload) {
                        (Work::PreviewUpload, Some(upload)) => {
                            let message = would_change(&changes, upload);
                            refresh.preview = Some(changes);
                            message
                        }
                        (Work::Upload, Some(upload)) => {
                            match mark_started(&mut self.warehouses, &refresh.of, upload) {
                                Ok(()) => Message::Good(
                                    format!(
                                        "Uploaded in {took}. From now on each refresh ends with \
                                         an upload.{left}"
                                    )
                                    .into(),
                                ),
                                Err(why) => Message::Problem(why.into()),
                            }
                        }
                        (_, Some(_)) if left.is_empty() => {
                            Message::Good(format!("Refreshed and uploaded in {took}").into())
                        }
                        (_, Some(_)) => {
                            Message::Good(format!("Refreshed and uploaded in {took}.{left}").into())
                        }
                        (_, None) => Message::Good(format!("Refreshed in {took}").into()),
                    },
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
                        // Its own message has only the exit code of rclone.
                        let why = match why.contains("rclone") {
                            true => format!("{why}. The output says more."),
                            false => why,
                        };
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
                .on_click(
                    cx.listener(move |this, _, _, cx| this.start(again.clone(), Work::Refresh, cx)),
                )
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
                                    this.start(full.clone(), Work::Full, cx)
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
            .children(
                warehouse
                    .upload
                    .as_ref()
                    .map(|upload| self.upload_row(warehouse, upload, contents.is_some(), cx)),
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

impl WarehousesPage {
    /// Where it is uploaded to. Until the first upload it has the steps to it:
    /// a preview, and then the upload that the preview showed.
    fn upload_row(
        &self,
        warehouse: &Warehouse,
        upload: &Upload,
        has_tables: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let target = upload.target();
        let button = |what: &str, label: String, work: Work| {
            let warehouse = warehouse.clone();
            Button::new(SharedString::from(format!("{what}-{}", warehouse.id)))
                .small()
                .label(label)
                .disabled(self.busy() || !has_tables)
                .on_click(
                    cx.listener(move |this, _, _, cx| this.start(warehouse.clone(), work, cx)),
                )
        };
        let refresh = self.refresh.as_ref().filter(|r| r.of == warehouse.id);
        let previewed = refresh
            .filter(|r| r.preview.is_some())
            .filter(|r| r.upload.as_ref().is_some_and(|u| u.same_target(upload)));
        let about = if upload.started {
            format!("Each refresh ends with an upload to {target}.")
        } else if has_tables {
            format!(
                "Not uploaded to {target} yet. Preview the first upload to see what it changes."
            )
        } else {
            format!("Not uploaded to {target} yet. Refresh first, to make the tables.")
        };
        div()
            .h_flex()
            .gap_3()
            .child(div().min_w_0().child(muted(about, cx)))
            .when(!upload.started, |this| {
                this.child(button(
                    "preview-upload",
                    "Preview upload".into(),
                    Work::PreviewUpload,
                ))
                .children(previewed.map(|_| {
                    button("upload", format!("Upload to {target}"), Work::Upload).primary()
                }))
            })
    }
}

/// What a preview found, for a person.
fn would_change(preview: &Preview, upload: &Upload) -> Message {
    let files = |count: usize| match count {
        1 => "1 file".to_string(),
        many => format!("{} files", thousands(many as u64)),
    };
    let copied = format!(
        "An upload would send {} to {}",
        files(preview.copied),
        upload.target()
    );
    let left = preview.about_left();
    let Some(first) = preview.deleted.first() else {
        return Message::Info(format!("{copied} and delete none there.{left}").into());
    };
    Message::Problem(
        format!(
            "{copied} and delete {} there that this warehouse does not have, such as {first}. \
             The output lists them.{left}",
            files(preview.deleted.len())
        )
        .into(),
    )
}

/// Saves that the first upload was made, unless the warehouse was changed.
fn mark_started(
    warehouses: &mut Result<Warehouses, String>,
    id: &str,
    done: &Upload,
) -> Result<(), String> {
    let Ok(warehouses) = warehouses else {
        return Ok(());
    };
    let Some(mut warehouse) = warehouses.get(id).cloned() else {
        return Ok(());
    };
    match &mut warehouse.upload {
        Some(upload) if upload.same_target(done) => upload.started = true,
        _ => return Ok(()),
    }
    warehouses.save(warehouse)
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

/// A secret of the warehouse's own: `what` is what the form calls it.
fn own_secret(url: &str, what: &'static str, cx: &App) -> Task<Result<Option<String>, String>> {
    let read = cx.read_credentials(url);
    cx.spawn(async move |_| match read.await {
        Ok(Some((_, secret))) => String::from_utf8(secret)
            .map(Some)
            .map_err(|_| format!("The {what} in the Keychain is not text.")),
        Ok(None) => Err(format!(
            "The Keychain has no {what} for this warehouse. Edit the warehouse and enter it again."
        )),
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
            tiles: None,
            schema: None,
            not_loaded: vec![],
            only_changes: false,
            upload: None,
        };
        cx.update(gpui_kit::init);
        let window = cx.add_window(|_, _| WarehousesPage::new(dir.path()));
        window
            .update(cx, |page, _, cx| {
                let message = |page: &WarehousesPage| {
                    page.refresh.as_ref().unwrap().message.problem().to_string()
                };
                page.start(warehouse.clone(), Work::Refresh, cx);
                assert!(message(page).contains("server was removed"));
                assert!(!page.busy());
                let other = Warehouse {
                    views: vec!["Other".into()],
                    ..warehouse.clone()
                };
                page.start(other, Work::Refresh, cx);
                assert!(message(page).contains("no view Other"));
                assert!(!warehouse.folder.exists());
            })
            .unwrap();
    }
}
