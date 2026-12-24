// ABOUTME: The form that adds or changes a warehouse: its source, folder, tables, queries and database.
// ABOUTME: The database's connection string goes to the Keychain, the rest to the settings file.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _, StyledExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Context, Div, ElementId, Entity, EventEmitter, PathPromptOptions,
    SharedString, Subscription, Window, div, px, relative,
};

use crate::adopted::{self, Adopted, Libraries};
use crate::checks::{self, Checks, count_badge};
use crate::queries::Saved;
use crate::servers::{Server, is_postgres_url, new_id};
use crate::settings::typed_folder;
use crate::stored::{Needs, Shelf};
use crate::ui::{Message, body, bulk_note, choose_path, header, labelled, muted, on_enter, page};
use crate::upload_fields::UploadFields;
use crate::view_editor::short;
use crate::views::View;
use crate::warehouses::{self, Source, Warehouse, Warehouses};

/// The tables a new warehouse starts with.
const FIRST_VIEWS: [&str; 3] = ["Patients", "Encounters", "Conditions"];

pub enum Done {
    Saved(Warehouses),
    Cancelled,
}

pub struct WarehouseForm {
    checks: Entity<Checks>,
    warehouses: Warehouses,
    /// The warehouse as it was saved; `None` for a new one.
    saved: Option<Warehouse>,
    id: String,
    servers: Vec<Server>,
    views: Vec<View>,
    name: Entity<InputState>,
    /// The saved servers, then files.
    source: Entity<SelectState<Vec<SharedString>>>,
    files: Vec<PathBuf>,
    bulk: bool,
    folder: Entity<InputState>,
    chosen: BTreeSet<String>,
    /// The saved queries, and what each needs, or why it cannot be used.
    queries: Vec<(Saved, Result<Needs, String>)>,
    chosen_queries: BTreeSet<String>,
    /// The folders of Libraries, and what is in each.
    libraries: Vec<(PathBuf, Result<Libraries, String>)>,
    settings_file: Option<(PathBuf, Result<Adopted, String>)>,
    locations: bool,
    tiles: bool,
    /// The countries to make map tiles for, as typed.
    tile_countries: Entity<InputState>,
    /// Those of the Locations that were made last.
    countries: Vec<String>,
    to_database: bool,
    schema: Entity<InputState>,
    /// The chosen views whose tables are not loaded into the database.
    not_loaded: BTreeSet<String>,
    only_changes: bool,
    connection: Entity<InputState>,
    to_bucket: bool,
    upload: UploadFields,
    /// The Keychain is being written.
    busy: bool,
    message: Message,
    _subscriptions: Vec<Subscription>,
}

/// What was typed for the Keychain; `None` keeps what is there.
#[derive(Debug, Default, PartialEq, Eq)]
struct Secrets {
    connection: Option<String>,
    upload: Option<String>,
}

impl EventEmitter<Done> for WarehouseForm {}

impl WarehouseForm {
    pub fn new(
        warehouses: Warehouses,
        saved: Option<Warehouse>,
        servers: Vec<Server>,
        views: Vec<View>,
        queries: Vec<Saved>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = |value: String, placeholder: &'static str, masked: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let w = saved.as_ref();
        let schema = w.and_then(|w| w.schema.clone());
        let to_database = schema.is_some();
        let name = field(
            w.map_or(String::new(), |w| w.name.clone()),
            "Such as Clinic",
            false,
        );
        let folder = field(
            w.map_or(String::new(), |w| w.folder.display().to_string()),
            "Folder for the tables and downloads",
            false,
        );
        let connection = field(
            String::new(),
            if to_database {
                "Saved in the Keychain; leave empty to keep it"
            } else {
                "postgres://user:password@host:5432/database"
            },
            true,
        );
        let tiles = w.and_then(|w| w.tiles.as_ref());
        let tile_countries = field(
            tiles.map_or(String::new(), |countries| countries.join(", ")),
            "Every country",
            false,
        );
        let schema = field(schema.unwrap_or_else(|| "public".into()), "", false);
        let (row, files) = match w.map(|w| &w.source) {
            Some(Source::Files(files)) => (Some(servers.len()), files.clone()),
            Some(Source::Server(id)) => (servers.iter().position(|s| s.id == *id), Vec::new()),
            None => (Some(0), Vec::new()),
        };
        let mut titles: Vec<SharedString> = servers.iter().map(|s| s.name.clone().into()).collect();
        titles.push("Files on this Mac".into());
        let row = row.map(|row| IndexPath::default().row(row));
        let source = cx.new(|cx| SelectState::new(titles, row, window, cx));
        let chosen = match w {
            Some(w) => w.views.iter().cloned().collect(),
            None => FIRST_VIEWS.map(String::from).into(),
        };
        let upload = UploadFields::new(w.and_then(|w| w.upload.as_ref()), window, cx);
        let mut inputs = vec![&name, &folder, &schema, &connection, &tile_countries];
        inputs.extend(upload.inputs());
        let mut subscriptions = on_enter(&inputs, window, cx, Self::save_checked);
        subscriptions.push(
            cx.subscribe(&source, |_, _, _: &SelectEvent<Vec<SharedString>>, cx| {
                cx.notify()
            }),
        );
        let checks = Checks::shared(cx);
        cx.observe(&checks, |_, _, cx| cx.notify()).detach();
        let texts: Vec<String> = views.iter().map(|view| view.json.clone()).collect();
        checks.update(cx, |checks, cx| checks.check(texts, cx));
        let settings_file = w.and_then(|w| w.settings_file.clone());
        let settings_file = settings_file.map(|file| (file.clone(), Adopted::read(&file)));
        let shelf = Shelf {
            views: &views,
            queries: &queries,
            strip_prefix: match &settings_file {
                Some((_, Ok(adopted))) => &adopted.strip_prefix,
                _ => &[],
            },
        };
        let needs = |query: &Saved| Needs::with_all(&query.name(), shelf);
        let needs: Vec<_> = queries.iter().map(needs).collect();
        WarehouseForm {
            queries: queries.into_iter().zip(needs).collect(),
            chosen_queries: w.into_iter().flat_map(|w| w.queries.clone()).collect(),
            libraries: {
                let folders = w.into_iter().flat_map(|w| w.libraries.clone());
                let read = |folder: PathBuf| (folder.clone(), Libraries::read(&folder));
                folders.map(read).collect()
            },
            settings_file,
            checks,
            warehouses,
            id: w.map_or_else(new_id, |w| w.id.clone()),
            servers,
            views,
            name,
            _subscriptions: subscriptions,
            source,
            files,
            bulk: w.is_some_and(|w| w.bulk),
            folder,
            chosen,
            locations: w.is_some_and(|w| w.locations),
            tiles: w.is_some_and(|w| w.tiles.is_some()),
            tile_countries,
            countries: w.map_or_else(Vec::new, |w| warehouses::countries(&w.folder)),
            to_database,
            not_loaded: w.map_or_else(BTreeSet::new, |w| w.not_loaded.iter().cloned().collect()),
            only_changes: w.is_some_and(|w| w.only_changes),
            schema,
            connection,
            to_bucket: w.is_some_and(|w| w.upload.is_some()),
            upload,
            busy: false,
            message: Message::None,
            saved,
        }
    }

    /// `None` when its server was removed and no other is chosen yet.
    fn source(&self, cx: &Context<Self>) -> Option<Source> {
        let row = self.source.read(cx).selected_index(cx)?.row;
        Some(match self.servers.get(row) {
            Some(server) => Source::Server(server.id.clone()),
            None => Source::Files(self.files.clone()),
        })
    }

    /// What a bulk export needs from the chosen server, if it can have one.
    fn bulk_export(&self, cx: &Context<Self>) -> Option<&'static str> {
        let row = self.source.read(cx).selected_index(cx)?.row;
        self.servers.get(row)?.kind.bulk_export()
    }

    /// The checked warehouse, and the secrets typed for it.
    fn entered(&self, cx: &Context<Self>) -> Result<(Warehouse, Secrets), String> {
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_string();
        let mut warehouse = Warehouse {
            id: self.id.clone(),
            name: text(&self.name),
            source: self
                .source(cx)
                .ok_or("Choose where the resources come from.")?,
            folder: typed_folder(&text(&self.folder)),
            bulk: self.bulk && self.bulk_export(cx).is_some(),
            // One that was removed since is left out.
            views: self
                .views
                .iter()
                .filter(|v| self.chosen.contains(&v.name))
                .map(|v| v.name.clone())
                .collect(),
            queries: {
                let names = self.queries.iter().map(|(query, _)| query.name());
                names
                    .filter(|name| self.chosen_queries.contains(name))
                    .collect()
            },
            libraries: self.libraries.iter().map(|(f, _)| f.clone()).collect(),
            settings_file: self.settings_file.as_ref().map(|(f, _)| f.clone()),
            locations: self.locations,
            tiles: (self.locations && self.tiles).then(|| {
                let typed = text(&self.tile_countries);
                let codes = typed.split([',', ' ']).filter(|code| !code.is_empty());
                codes.map(str::to_string).collect()
            }),
            schema: self.to_database.then(|| text(&self.schema)),
            not_loaded: self.not_loaded.iter().cloned().collect(),
            only_changes: self.only_changes,
            upload: self.to_bucket.then(|| self.upload.entered(cx)),
        }
        .checked()?;
        let queries: Vec<Saved> = self
            .queries
            .iter()
            .map(|(query, _)| query.clone())
            .collect();
        warehouse.check(&self.views, &queries)?;
        let saved = self.saved.as_ref();
        let mut secrets = Secrets::default();
        if self.to_database {
            let connection = text(&self.connection);
            if !connection.is_empty() {
                if !is_postgres_url(&connection) {
                    return Err("The connection string must start with postgres://.".into());
                }
                secrets.connection = Some(connection);
            } else if saved.is_none_or(|w| w.schema.is_none()) {
                return Err("Enter the database's connection string.".into());
            }
        }
        if let Some(upload) = &mut warehouse.upload {
            let before = saved.and_then(|w| w.upload.as_ref());
            // Another target, or another folder of tables, gets a preview first.
            upload.started = before.is_some_and(|b| b.started && b.same_target(upload))
                && saved.is_some_and(|w| w.folder == warehouse.folder);
            let secret = text(&self.upload.secret);
            if !secret.is_empty() {
                secrets.upload = Some(secret);
            } else if before.is_none_or(|b| b.key_id != upload.key_id || b.place != upload.place) {
                return Err("Enter the secret access key of the bucket.".into());
            }
        }
        Ok((warehouse, secrets))
    }

    /// Saves it, after asking when one of its views has a mistake.
    fn save_checked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let chosen = self.views.iter().filter(|v| self.chosen.contains(&v.name));
        let views: Vec<View> = chosen.cloned().collect();
        cx.spawn_in(window, async move |this, cx| {
            let agreed = checks::agreed(&views, "Save", cx).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                cx.notify();
                if agreed {
                    this.save(cx);
                }
            });
        })
        .detach();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (warehouse, secrets) = match self.entered(cx) {
            Ok(entered) => entered,
            Err(why) => return self.problem(why, cx),
        };
        let had = |has: fn(&Warehouse) -> bool| self.saved.as_ref().is_some_and(has);
        let keep = |url: String, secret: Option<String>, unused: bool| match secret {
            Some(secret) => Some(cx.write_credentials(&url, &warehouse.name, secret.as_bytes())),
            None => unused.then(|| cx.delete_credentials(&url)),
        };
        // The secrets first: a warehouse in the list always has them.
        let keychain = [
            keep(
                warehouse.keychain_url(),
                secrets.connection,
                had(|w| w.schema.is_some()) && warehouse.schema.is_none(),
            ),
            keep(
                warehouse.upload_url(),
                secrets.upload,
                had(|w| w.upload.is_some()) && warehouse.upload.is_none(),
            ),
        ];
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut kept = Ok(());
            for task in keychain.into_iter().flatten() {
                kept = kept.and(task.await.map_err(|e| e.to_string()));
            }
            let _ = this.update(cx, |this, cx| {
                match kept.and_then(|()| this.warehouses.save(warehouse)) {
                    Ok(()) => cx.emit(Done::Saved(this.warehouses.clone())),
                    Err(why) => this.problem(why, cx),
                }
            });
        })
        .detach();
    }

    fn problem(&mut self, why: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.message = Message::Problem(why.into());
        cx.notify();
    }

    fn choose_files(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |this, cx| {
                    this.files = paths;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Asks for one file or folder, and gives it to `take`.
    fn choose_one(
        &self,
        directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        take: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    take(this, path, window, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Takes the settings in `file`, with the tables that its partition is
    /// found in and the folders of Libraries it names.
    fn take_settings(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let adopted = Adopted::read(&file);
        if let Ok(adopted) = &adopted {
            if let Some((column, rules)) = &adopted.partition {
                for rule in rules {
                    self.locations |= rule.table == "locations";
                    let of = self
                        .views
                        .iter()
                        .filter(|v| adopted.table(&v.name) == rule.table);
                    self.chosen.extend(of.map(|view| view.name.clone()));
                }
                // It cannot be added to a table that has it already.
                for view in &self.views {
                    let json = serde_json::from_str(&view.json).unwrap_or_default();
                    if adopted::columns(&json).contains(column.as_str()) {
                        self.chosen.remove(&view.name);
                    }
                }
            }
            for folder in adopted.libraries.clone() {
                self.add_libraries(folder);
            }
            // Not in place of what was entered.
            if let Some(countries) = adopted.tiles.as_ref().filter(|_| !self.tiles) {
                let countries = countries.join(", ");
                self.tile_countries
                    .update(cx, |field, cx| field.set_value(countries, window, cx));
                self.locations = true;
                self.tiles = true;
            }
            if let Some(push) = adopted.push.as_ref().filter(|_| !self.to_bucket) {
                self.upload.take(push, window, cx);
                self.to_bucket = true;
            }
        }
        self.settings_file = Some((file, adopted));
        self.message = Message::None;
    }

    /// Adds a folder of Libraries, and chooses the tables that they read.
    fn add_libraries(&mut self, folder: PathBuf) {
        if self.libraries.iter().any(|(other, _)| *other == folder) {
            return;
        }
        let libraries = Libraries::read(&folder);
        if let Ok(libraries) = &libraries {
            self.chosen.extend(libraries.views(&self.views).0);
            self.locations |= libraries.hierarchy();
        }
        self.libraries.push((folder, libraries));
        self.message = Message::None;
    }

    fn libraries_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let folders = self
            .libraries
            .iter()
            .enumerate()
            .map(|(i, (folder, found))| {
                let about = match found {
                    Err(why) => problem(why.clone(), cx),
                    Ok(found) => {
                        let tables = found.queries().collect::<Vec<_>>().join(", ");
                        match found.views(&self.views).1.as_slice() {
                            [] => muted(format!("Makes tables of {tables}."), cx),
                            missing => problem(
                                format!(
                                    "No view here has the url {}. Link the implementation guide \
                                     that has it, on the Views page.",
                                    missing.join(" or ")
                                ),
                                cx,
                            ),
                        }
                    }
                };
                let remove = cx.listener(move |this, _, _, cx| {
                    drop(this.libraries.remove(i));
                    cx.notify();
                });
                chosen_path(folder, ("remove-libraries", i), self.busy, remove).child(about)
            });
        let add = Button::new("add-libraries")
            .small()
            .label("Add folder…")
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, window, cx| {
                this.choose_one(true, window, cx, |this, folder, _, _| {
                    this.add_libraries(folder)
                })
            }));
        labelled(
            "Libraries",
            div()
                .v_flex()
                .gap_2()
                .children(folders)
                .child(div().h_flex().child(add))
                .child(muted(
                    "Folders of SQL on FHIR Libraries: .sql files with a .toml file beside each, \
                     or Library JSON. Each refresh runs their queries, and keeps the result of \
                     each as a table. Use only folders you trust: their SQL can read the files \
                     on this Mac.",
                    cx,
                )),
        )
    }

    fn settings_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let chosen = self.settings_file.as_ref().map(|(file, found)| {
            let about = match found {
                Ok(adopted) => muted(adopted.about(), cx),
                Err(why) => problem(why.clone(), cx),
            };
            let remove = cx.listener(|this, _, _, cx| {
                this.settings_file = None;
                cx.notify();
            });
            chosen_path(file, "remove-settings", self.busy, remove).child(about)
        });
        let choose = Button::new("choose-settings")
            .small()
            .label("Choose…")
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, window, cx| {
                this.choose_one(false, window, cx, Self::take_settings)
            }));
        labelled(
            "Settings of another warehouse",
            div()
                .v_flex()
                .gap_2()
                .children(chosen)
                .child(div().h_flex().child(choose))
                .child(muted(
                    "A fhir-pipes.toml, to name and split the tables as it does and to use its \
                     profile, Libraries, map tiles and bucket, or a profile alone. Each refresh reads it again. Its \
                     server, folder and views are not used.",
                    cx,
                )),
        )
    }

    fn files_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        labelled(
            "Files",
            div()
                .v_flex()
                .gap_2()
                .children(
                    self.files
                        .iter()
                        .map(|f| div().text_sm().child(f.display().to_string())),
                )
                .child(
                    div().h_flex().child(
                        Button::new("choose-files")
                            .small()
                            .label("Choose…")
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_files(cx))),
                    ),
                )
                .child(muted(
                    "NDJSON files, Bundles and JSON resources, or folders of them. Each refresh \
                     reads them all again.",
                    cx,
                )),
        )
    }

    fn check(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        checked: bool,
        cx: &Context<Self>,
        set: impl Fn(&mut Self, bool) + 'static,
    ) -> Checkbox {
        Checkbox::new(id.into())
            .label(label.into())
            .checked(checked)
            .disabled(self.busy)
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                set(this, *checked);
                cx.notify();
            }))
    }

    /// Chooses a query, with the tables it needs, or leaves it out.
    fn choose_query(&mut self, name: &str, chosen: bool) {
        if !chosen {
            self.chosen_queries.remove(name);
            return;
        }
        self.chosen_queries.insert(name.to_string());
        let needs = self.queries.iter().find(|(query, _)| query.name() == name);
        if let Some((_, Ok(needs))) = needs {
            self.chosen.extend(needs.views.iter().cloned());
            self.chosen_queries.extend(needs.queries.iter().cloned());
            self.locations |= needs.hierarchy;
        }
    }

    fn queries_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let queries = self.queries.iter().map(|(query, needs)| {
            let name = query.name();
            let about = match needs {
                Ok(needs) if needs == &Needs::default() => String::new(),
                Ok(needs) => format!("reads {}", needs.list()),
                Err(why) => why.clone(),
            };
            let check = self.check(
                format!("query-{name}"),
                name.clone(),
                self.chosen_queries.contains(&name),
                cx,
                move |this, checked| this.choose_query(&name, checked),
            );
            div()
                .h_flex()
                .gap_2()
                .child(check)
                .child(muted(about, cx).flex_1().min_w_0().truncate())
        });
        let none = "Queries that you save on the Queries page can be chosen here. Each refresh \
                    then runs them and keeps their results as tables.";
        let about = "Each refresh runs these over the tables above, and keeps the result of each \
                     as a table with its name.";
        let about = if self.queries.is_empty() { none } else { about };
        labelled(
            "Results of saved queries",
            div()
                .v_flex()
                .gap_2()
                .children(queries)
                .child(muted(about, cx)),
        )
    }

    fn tables_field(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let views = self.views.iter().map(|view| {
            let name = view.name.clone();
            let problems = self.checks.read(cx).found(&view.json);
            let problems = problems.and_then(|problems| count_badge(problems, cx));
            let check = self.check(
                format!("table-{name}"),
                view.title.clone(),
                self.chosen.contains(&name),
                cx,
                move |this, checked| {
                    if checked {
                        this.chosen.insert(name.clone());
                    } else {
                        this.chosen.remove(&name);
                    }
                },
            );
            div().h_flex().gap_2().child(check).children(problems)
        });
        labelled(
            "Tables",
            div()
                .v_flex()
                .gap_2()
                .child(columns(views))
                .child(self.check(
                    "locations",
                    "Locations with boundaries, and their hierarchy",
                    self.locations,
                    cx,
                    |this, checked| this.locations = checked,
                ))
                .children(self.locations.then(|| self.tiles_fields(cx))),
        )
    }

    /// Whether the locations become map tiles, and of which countries.
    fn tiles_fields(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let known = match self.countries.as_slice() {
            [] => "Codes as your locations have them, such as NGA, SLE.".into(),
            codes => format!("The locations have these: {}.", codes.join(", ")),
        };
        div()
            .v_flex()
            .gap_2()
            .pl(px(24.))
            .child(self.check(
                "tiles",
                "Also make map tiles of them",
                self.tiles,
                cx,
                |this, checked| this.tiles = checked,
            ))
            .when(self.tiles, |this| {
                this.child(labelled(
                    "Countries",
                    Input::new(&self.tile_countries).disabled(self.busy),
                ))
                .child(muted(
                    format!(
                        "{known} The tiles are PMTiles files in the folder tiles, of the \
                         administrative boundaries, facilities, settlements and catchments that \
                         the locations have."
                    ),
                    cx,
                ))
            })
    }
}

/// A chosen file or folder, with a button that removes it.
fn chosen_path(
    path: &Path,
    id: impl Into<ElementId>,
    busy: bool,
    remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let name = div()
        .flex_1()
        .min_w_0()
        .text_sm()
        .truncate()
        .child(short(path));
    let remove = Button::new(id)
        .small()
        .label("Remove")
        .accessibility_label(format!("Remove {}", short(path)))
        .disabled(busy)
        .on_click(remove);
    div()
        .v_flex()
        .gap_1()
        .child(div().h_flex().gap_2().child(name).child(remove))
}

fn problem(why: String, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().danger).child(why)
}

/// The fields in two columns, which are read across.
fn columns(fields: impl Iterator<Item = Div>) -> Div {
    let fields = fields.map(|field| field.w(relative(0.48)).min_w_0());
    div()
        .h_flex()
        .flex_wrap()
        .gap_x_4()
        .gap_y_2()
        .children(fields)
}

impl WarehouseForm {
    /// Where in PostgreSQL the tables go, which of them, and how.
    fn database_fields(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let chosen = self.views.iter().filter(|v| self.chosen.contains(&v.name));
        let tables = chosen.map(|view| {
            let name = view.name.clone();
            self.check(
                format!("load-{name}"),
                view.title.clone(),
                !self.not_loaded.contains(&name),
                cx,
                move |this, checked| {
                    if checked {
                        this.not_loaded.remove(&name);
                    } else {
                        this.not_loaded.insert(name.clone());
                    }
                },
            )
        });
        let how = if self.only_changes {
            "Each refresh writes only the rows of the resources that changed. Every table needs a \
             column with the resource's id, as the app's own views have."
        } else {
            "Tables with the same names in this schema are replaced on each refresh."
        };
        div()
            .v_flex()
            .gap(px(14.))
            .pl(px(24.))
            .child(labelled(
                "Connection string",
                Input::new(&self.connection).disabled(self.busy),
            ))
            .child(labelled(
                "Schema",
                Input::new(&self.schema).disabled(self.busy),
            ))
            .when(!self.chosen.is_empty(), |this| {
                this.child(labelled(
                    "Tables to load",
                    div()
                        .h_flex()
                        .flex_wrap()
                        .gap_x_4()
                        .gap_y_2()
                        .children(tables),
                ))
            })
            .when(
                !self.chosen_queries.is_empty() || !self.libraries.is_empty(),
                |this| {
                    this.child(muted(
                        "The results of queries are always loaded, and replaced on each refresh.",
                        cx,
                    ))
                },
            )
            .child(self.check(
                "only-changes",
                "Write only what changed, instead of replacing the tables",
                self.only_changes,
                cx,
                |this, checked| this.only_changes = checked,
            ))
            .child(muted(how, cx))
    }
}

impl Render for WarehouseForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy;
        let bulk = self.bulk_export(cx);
        let from_files = matches!(self.source(cx), Some(Source::Files(_)));
        let fields = div()
            .v_flex()
            .flex_none()
            .max_w(px(560.))
            .gap(px(14.))
            .child(labelled("Name", Input::new(&self.name).disabled(busy)))
            .child(labelled(
                "Resources from",
                Select::new(&self.source).disabled(busy),
            ))
            .when(from_files, |this| this.child(self.files_field(cx)))
            .children(bulk.map(|_| {
                self.check(
                    "bulk",
                    "Use a bulk export",
                    self.bulk,
                    cx,
                    |this, checked| this.bulk = checked,
                )
            }))
            .children(bulk.filter(|_| self.bulk).map(|needs| bulk_note(needs, cx)))
            .child(labelled(
                "Folder",
                div()
                    .h_flex()
                    .gap_2()
                    .child(Input::new(&self.folder).disabled(busy))
                    .child(
                        Button::new("choose-folder")
                            .label("Choose…")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                choose_path(&this.folder, true, window, cx)
                            })),
                    ),
            ))
            .child(self.settings_field(cx))
            .child(self.tables_field(cx))
            .child(self.queries_field(cx))
            .child(self.libraries_field(cx))
            .child(self.check(
                "to-database",
                "Also load the tables into PostgreSQL",
                self.to_database,
                cx,
                |this, checked| this.to_database = checked,
            ))
            .children(self.to_database.then(|| self.database_fields(cx)))
            .child(self.check(
                "to-bucket",
                "Also upload to an S3 or R2 bucket",
                self.to_bucket,
                cx,
                |this, checked| this.to_bucket = checked,
            ))
            .children(self.to_bucket.then(|| self.upload.view(busy, cx)));
        let title = match &self.saved {
            Some(saved) => format!("Edit {}", saved.name),
            None => "Add warehouse".into(),
        };
        let header = header(title, "", cx)
            .child(
                Button::new("cancel-warehouse")
                    .label("Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Done::Cancelled))),
            )
            .child(
                Button::new("save-warehouse")
                    .primary()
                    .label("Save")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.save_checked(window, cx))),
            );
        page().child(header).child(
            body()
                .id("warehouse-form")
                .overflow_y_scroll()
                .children(self.message.line(cx))
                .child(fields),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::Library;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_new_warehouse_needs_a_folder_and_a_connection_string(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let warehouses = Warehouses::read(dir.path()).unwrap();
        let views = Library::of(dir.path()).views;
        let server = Server {
            id: "s1".into(),
            name: "Test".into(),
            ..Server::default()
        };
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            WarehouseForm::new(
                warehouses,
                None,
                vec![server],
                views,
                Vec::new(),
                window,
                cx,
            )
        });
        window
            .update(cx, |form, window, cx| {
                let mut set = |field: &Entity<InputState>,
                               text: &'static str,
                               cx: &mut Context<WarehouseForm>| {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                };
                set(&form.name.clone(), "Clinic", cx);
                assert!(form.entered(cx).unwrap_err().contains("folder"));
                set(&form.folder.clone(), "/data/w", cx);
                let (warehouse, secrets) = form.entered(cx).unwrap();
                assert_eq!(warehouse.source, Source::Server("s1".into()));
                assert_eq!(warehouse.views, FIRST_VIEWS);
                assert_eq!(secrets, Secrets::default());

                form.to_database = true;
                assert!(form.entered(cx).unwrap_err().contains("connection string"));
                set(&form.connection.clone(), "postgres://localhost/db", cx);
                let (warehouse, secrets) = form.entered(cx).unwrap();
                assert_eq!(warehouse.schema.as_deref(), Some("public"));
                assert!(secrets.connection.is_some());
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_query_is_chosen_with_the_tables_it_reads(cx: &mut TestAppContext) {
        use crate::queries::{own_folder, save, saved_in};
        let dir = tempfile::tempdir().unwrap();
        let folder = own_folder(dir.path());
        let views = Library::of(dir.path()).views;
        for (name, read) in [("Shots", "immunizations"), ("Fewer", "shots")] {
            let path = folder.join(format!("{name}.sql"));
            let sql = format!("SELECT * FROM {read}");
            save(&path, &sql, &views, &[], Some(&[read.to_string()].into())).unwrap();
        }
        let queries = saved_in(&folder).unwrap();
        let warehouses = Warehouses::read(dir.path()).unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let servers = vec![Server::default()];
            WarehouseForm::new(warehouses, None, servers, views, queries, window, cx)
        });
        window
            .update(cx, |form, window, cx| {
                for (field, text) in [(&form.name, "Clinic"), (&form.folder, "/data/w")] {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                }
                form.choose_query("Fewer", true);
                let (warehouse, _) = form.entered(cx).unwrap();
                assert_eq!(warehouse.queries, ["Fewer", "Shots"]);
                assert!(warehouse.views.contains(&"Immunizations".to_string()));
                form.chosen.remove("Immunizations");
                assert!(
                    form.entered(cx)
                        .unwrap_err()
                        .contains("reads Immunizations")
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_settings_file_chooses_the_tables_it_needs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::adopted::tests::repository(dir.path());
        let views = Library::of(dir.path()).views;
        let warehouses = Warehouses::read(dir.path()).unwrap();
        cx.update(gpui_kit::init);
        let window = cx.add_window(|window, cx| {
            let servers = vec![Server::default()];
            WarehouseForm::new(warehouses, None, servers, views, Vec::new(), window, cx)
        });
        window
            .update(cx, |form, window, cx| {
                for (field, text) in [(&form.name, "Clinic"), (&form.folder, "/data/w")] {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                }
                // Patients has a column `country` of its own.
                assert!(form.chosen.contains("Patients"));
                form.take_settings(config.clone(), window, cx);
                assert!(!form.chosen.contains("Patients") && form.locations && form.tiles);
                // It fills in the bucket, which still needs a service and a key.
                let upload = form.upload.entered(cx);
                assert!(form.to_bucket && !upload.started);
                assert_eq!(upload.target(), "maps/clinic");
                assert!(form.entered(cx).is_err());
                form.to_bucket = false;
                let (warehouse, _) = form.entered(cx).unwrap();
                assert!(warehouse.views.contains(&"Immunizations".to_string()));
                assert_eq!(warehouse.settings_file, Some(config));
                assert_eq!(warehouse.tiles, Some(vec!["NGA".into(), "SLE".into()]));
                assert_eq!(warehouse.libraries, [dir.path().join("analytics")]);

                form.chosen.insert("Patients".into());
                assert!(form.entered(cx).unwrap_err().contains("column country"));
                form.chosen.remove("Patients");
                form.chosen.remove("Immunizations");
                assert!(form.entered(cx).unwrap_err().contains("read Immunizations"));
            })
            .unwrap();
    }
}
