// ABOUTME: Saved warehouses: a folder of Parquet tables that `fhir-pipes refresh` keeps up to date.
// ABOUTME: Each run writes the folder's fhir-pipes.toml, which also works without this app.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::adopted::{self, Adopted, Libraries, Lookup};
use crate::process::Call;
use crate::progress;
use crate::queries::{Saved, UNSPLIT};
use crate::servers::{Kind, Server, SignIn};
use crate::settings;
use crate::stored::{self, Shelf};
use crate::upload::{PushSection, Upload, What};
use crate::views::{View, file_name};

const CONFIG: &str = "fhir-pipes.toml";
/// The folder the views are copied to; `views` is the one refresh writes.
const DEFINITIONS: &str = "view-definitions";
/// The folder the saved queries are copied to.
const QUERIES: &str = "queries";
/// The copy of the profile it uses.
const PROFILE: &str = "profile.toml";
/// The folder of the Libraries that `libraries build` makes of them.
const LIBRARIES: &str = "query-libraries";
/// How the folders begin that the `.sql` files of other folders are built in.
const ADDED: &str = "libraries";
/// The first line of a config this app wrote, and may replace.
const MARKER: &str = "# Written by FHIR Pipes Studio, which replaces this file on each refresh.";
/// The first line from before the app had that name.
const EARLIER_MARKER: &str = "# Written by the FHIR Pipes app,";
const DATABASE_ENV: &str = "FHIR_PIPES_DATABASE_URL";

/// Where a warehouse's resources come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// The id of a saved server, which may since have been removed.
    Server(String),
    /// NDJSON, Bundle and JSON files, or folders of them.
    Files(Vec<PathBuf>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warehouse {
    pub id: String,
    pub name: String,
    pub source: Source,
    pub folder: PathBuf,
    /// Use a Bulk Data `$export`, where its server can have one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bulk: bool,
    /// The names of the views its tables are made with.
    pub views: Vec<String>,
    /// The names of the saved queries whose results are tables too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queries: Vec<String>,
    /// Folders of SQL on FHIR Libraries, whose queries' results are tables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<PathBuf>,
    /// A `fhir-pipes.toml`, or a profile, that the names of the tables, their
    /// partition column and the profile are taken from at each refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_file: Option<PathBuf>,
    /// Also make the Location table, with its hierarchy.
    #[serde(default)]
    pub locations: bool,
    /// Also make map tiles of the Locations, for these countries, or for every
    /// country when it is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiles: Option<Vec<String>>,
    /// The PostgreSQL schema the tables are loaded into, if they are. The
    /// connection string is in the Keychain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// The views whose tables are not loaded into PostgreSQL. A view that is
    /// chosen later is loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_loaded: Vec<String>,
    /// Write only the rows of the resources that changed, instead of
    /// replacing the PostgreSQL tables.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_changes: bool,
    /// The bucket it is uploaded to. The secret key is in the Keychain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<Upload>,
}

/// What `Warehouse::call` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// Gets what changed, and uploads the result once uploads have started.
    Refresh,
    /// As `Refresh`, but downloads every resource again.
    Full,
    /// Says what an upload would change in the bucket, and changes nothing.
    PreviewUpload,
    Upload,
}

impl Warehouse {
    /// The address the secret key of its bucket has in the Keychain.
    pub fn upload_url(&self) -> String {
        format!("fhir-pipes-desktop://warehouse-upload-{}", self.id)
    }

    /// Whether `work` needs the secret key of its bucket.
    pub fn uploads(&self, work: Work) -> bool {
        self.upload.as_ref().is_some_and(|upload| match work {
            Work::Refresh | Work::Full => upload.started,
            Work::PreviewUpload | Work::Upload => true,
        })
    }

    /// The address its connection string has in the Keychain.
    pub fn keychain_url(&self) -> String {
        format!("fhir-pipes-desktop://warehouse-{}", self.id)
    }

    /// The warehouse with surrounding spaces removed, or what is wrong with it.
    pub fn checked(mut self) -> Result<Warehouse, String> {
        self.name = self.name.trim().to_string();
        if self.name.is_empty() {
            return Err("Enter a name.".into());
        }
        if self.folder.as_os_str().is_empty() {
            return Err("Choose a folder for the tables.".into());
        }
        // The config names it as `.`, and the files relative to it.
        if !self.folder.is_absolute() {
            return Err("The folder must be a full path, such as /Users/me/warehouse.".into());
        }
        if let Source::Files(files) = &self.source {
            if files.is_empty() {
                return Err("Choose the files to read.".into());
            }
            if files.iter().any(|f| self.folder.starts_with(f)) {
                return Err("The tables cannot go inside the folder that is read.".into());
            }
        }
        if self.views.is_empty() && !self.locations {
            return Err("Choose at least one table.".into());
        }
        if self.tiles.is_some() && !self.locations {
            return Err("The map tiles are made from the locations. Choose those too.".into());
        }
        if let Some(schema) = &mut self.schema {
            *schema = schema.trim().to_string();
            if schema.is_empty() {
                return Err("Enter the database schema, such as public.".into());
            }
            let views = &self.views;
            self.not_loaded.retain(|name| views.contains(name));
            // The hierarchy and the results of queries are always loaded.
            let others = self.locations || self.has_libraries();
            if !views.is_empty() && self.not_loaded.len() == views.len() && !others {
                return Err("Choose at least one table to load into PostgreSQL.".into());
            }
        } else {
            self.not_loaded.clear();
            self.only_changes = false;
        }
        if let Some(upload) = self.upload.take() {
            let upload = upload.checked()?;
            match upload.what {
                What::Locations if !self.locations => {
                    return Err(
                        "There are no Location files to upload. Choose the Locations \
                                table, or upload something else."
                            .into(),
                    );
                }
                What::Tables if self.views.is_empty() && !self.has_libraries() => {
                    return Err("Only the Location files are made. Choose to upload those.".into());
                }
                _ => {}
            }
            self.upload = Some(upload);
        }
        Ok(self)
    }

    /// The steps of `refresh` it runs, with the ones that follow from them.
    fn steps(&self) -> String {
        let steps = [
            ("locations", self.locations),
            ("views", !self.views.is_empty()),
            ("tiles", self.tiles.is_some()),
            ("libraries", self.has_libraries()),
        ];
        let steps = steps.into_iter().filter(|(_, runs)| *runs);
        steps.map(|(step, _)| step).collect::<Vec<_>>().join(",")
    }

    fn has_libraries(&self) -> bool {
        !self.queries.is_empty() || !self.libraries.is_empty()
    }

    /// What it takes from its settings file.
    pub fn adopted(&self) -> Result<Adopted, String> {
        let file = self.settings_file.as_deref();
        file.map_or_else(|| Ok(Adopted::default()), Adopted::read)
    }

    /// Checks that its tables, queries and Libraries go together. `views` and
    /// `queries` are all that there are.
    pub fn check(&self, views: &[View], queries: &[Saved]) -> Result<(), String> {
        let adopted = self.adopted()?;
        let shelf = Shelf {
            views,
            queries,
            strip_prefix: &adopted.strip_prefix,
        };
        let set = |names: &[String]| names.iter().cloned().collect();
        let chosen = set(&self.views);
        stored::check(&set(&self.queries), &chosen, self.locations, shelf)?;
        if let Some((column, _)) = &adopted.partition {
            let taken = views.iter().find(|view| {
                let json = serde_json::from_str(&view.json).unwrap_or_default();
                chosen.contains(&view.name) && adopted::columns(&json).contains(column.as_str())
            });
            if let Some(view) = taken {
                return Err(format!(
                    "{} has a column {column}, which the settings file adds to every table. \
                     Leave the table out, or rename the column in a copy of the view.",
                    view.title
                ));
            }
        }
        for folder in &self.libraries {
            let libraries = Libraries::read(folder)?;
            let of = file_name(folder);
            let (needed, missing) = libraries.views(views);
            if let Some(url) = missing.first() {
                return Err(format!(
                    "The Libraries in {of} read {url}, and no view has that url. Link the \
                     implementation guide that has it, on the Views page."
                ));
            }
            if let Some(name) = needed.iter().find(|name| !chosen.contains(*name)) {
                let title = views.iter().find(|v| v.name == *name).map(|v| &v.title);
                return Err(format!(
                    "The Libraries in {of} read {}. Choose that table too, or remove the \
                     Libraries.",
                    title.unwrap_or(name)
                ));
            }
            if libraries.hierarchy() && !self.locations {
                return Err(format!(
                    "The Libraries in {of} read the hierarchy of locations. Choose the \
                     locations too, or remove the Libraries."
                ));
            }
        }
        Ok(())
    }

    /// Each folder of Libraries, with the folder its `.sql` files are built
    /// in, if it has such.
    fn library_folders(&self) -> Result<Vec<(&Path, Option<PathBuf>)>, String> {
        let folders = self.libraries.iter().enumerate().map(|(i, folder)| {
            let built = format!("{ADDED}-{}", i + 1);
            let sources = Libraries::read(folder)?.sources;
            Ok((folder.as_path(), sources.then(|| built.into())))
        });
        folders.collect()
    }

    /// Writes the config, the views and the queries into the folder. `server`
    /// is the one `source` names, and `views` are the ones `self.views` names.
    /// `saved` has the ones `self.queries` names.
    pub fn prepare(
        &self,
        server: Option<&Server>,
        views: &[&View],
        saved: &[Saved],
    ) -> Result<(), String> {
        let config = self.folder.join(CONFIG);
        let failed =
            |path: &Path, e: std::io::Error| format!("Could not write {}: {e}", path.display());
        match std::fs::read_to_string(&config) {
            Ok(text) if !text.starts_with(MARKER) && !text.starts_with(EARLIER_MARKER) => {
                return Err(format!(
                    "{} was not written by this app. Choose another folder.",
                    config.display()
                ));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("Could not read {}: {e}", config.display()));
            }
            _ => {}
        }
        let adopted = self.adopted()?;
        let text = self.config(server, &adopted)?;
        let profile = adopted.profile_file().map(|file| {
            let unread = |e| format!("Could not read {}: {e}", file.display());
            std::fs::read_to_string(file).map_err(unread)
        });
        let profile = profile.transpose()?;
        settings::make_private_dir(&self.folder).map_err(|e| failed(&self.folder, e))?;
        // First, so that the folder is known to be the app's if this stops.
        settings::write_text(&config, &text)?;
        if let Some(profile) = profile {
            settings::write_text(&self.folder.join(PROFILE), &profile)?;
        }
        // Without what was written in it earlier.
        let emptied = |name: &str, kinds: &[&str]| {
            let folder = self.folder.join(name);
            settings::make_private_dir(&folder).map_err(|e| failed(&folder, e))?;
            let entries = std::fs::read_dir(&folder).map_err(|e| failed(&folder, e))?;
            for path in entries.flatten().map(|entry| entry.path()) {
                if path
                    .extension()
                    .is_some_and(|e| kinds.iter().any(|kind| e == *kind))
                {
                    std::fs::remove_file(&path).map_err(|e| failed(&path, e))?;
                }
            }
            Ok::<_, String>(folder)
        };
        let definitions = emptied(DEFINITIONS, &["json"])?;
        for view in views {
            let path = definitions.join(format!("{}.json", view.name));
            settings::write_text(&path, &stored::with_url(view))?;
        }
        for (_, built) in self.library_folders()? {
            if let Some(built) = built {
                emptied(&built.display().to_string(), &["json"])?;
            }
        }
        if self.queries.is_empty() && !self.folder.join(QUERIES).exists() {
            return Ok(());
        }
        emptied(LIBRARIES, &["json"])?;
        let queries = emptied(QUERIES, &["sql", "toml"])?;
        let used: Vec<View> = views.iter().map(|view| (*view).clone()).collect();
        let shelf = Shelf {
            views: &used,
            queries: saved,
            strip_prefix: &adopted.strip_prefix,
        };
        for query in saved.iter().filter(|q| self.queries.contains(&q.name())) {
            stored::write(&queries, query, shelf)?;
        }
        Ok(())
    }

    /// Makes the Libraries that the refresh runs, once `prepare` has written
    /// the queries.
    pub fn builds(&self) -> Result<Vec<Call>, String> {
        let build = |from: PathBuf, to: &Path| {
            let args: Vec<OsString> = vec![
                "libraries".into(),
                "build".into(),
                from.into(),
                "--out".into(),
                self.folder.join(to).into(),
            ];
            Call::new(args, Vec::new())
        };
        let mut calls = Vec::new();
        if !self.queries.is_empty() {
            calls.push(build(self.folder.join(QUERIES), Path::new(LIBRARIES)));
        }
        for (folder, built) in self.library_folders()? {
            calls.extend(built.map(|built| build(folder.to_path_buf(), &built)));
        }
        Ok(calls)
    }

    fn config(&self, server: Option<&Server>, adopted: &Adopted) -> Result<String, String> {
        let mut variables = Vec::new();
        let mut libraries: Vec<String> = Vec::new();
        if !self.queries.is_empty() {
            libraries.push(LIBRARIES.into());
        }
        let mut needed = vec![CONFIG.to_string()];
        needed.extend(adopted.profile_file().map(|_| PROFILE.to_string()));
        if !self.views.is_empty() {
            needed.push(format!("{DEFINITIONS}/"));
        }
        for (folder, built) in self.library_folders()? {
            let source = built.unwrap_or_else(|| folder.to_path_buf());
            libraries.push(source.display().to_string());
        }
        needed.extend(libraries.iter().map(|folder| format!("{folder}/")));
        // A rule for a table that is not made would stop the refresh.
        let made = |rule: &&Lookup| {
            let mut views = self.views.iter();
            let is_view = views.any(|view| adopted.table(view) == rule.table);
            is_view || (self.locations && rule.table == "locations")
        };
        let (column, lookup) = match &adopted.partition {
            Some((column, rules)) => (column.as_str(), rules.iter().filter(made).collect()),
            None => (UNSPLIT, Vec::new()),
        };
        let mut config = Config {
            data: ".",
            views: (!self.views.is_empty()).then_some(DEFINITIONS),
            profile: match adopted.profile_file() {
                Some(_) => Some(PROFILE),
                None => adopted.profile.as_deref(),
            },
            libraries,
            tables: (!adopted.strip_prefix.is_empty()).then_some(TablesSection {
                strip_prefix: &adopted.strip_prefix,
            }),
            source: None,
            server: None,
            partition: PartitionSection { column, lookup },
            // It names no program, so the tables can be queried with any DuckDB.
            catalog: CatalogSection {},
            database: None,
            tiles: self
                .tiles
                .as_deref()
                .map(|countries| TilesSection { countries }),
            push: self.upload.as_ref().map(|upload| {
                let exclude = adopted.push.as_ref().map(|push| push.exclude.as_slice());
                upload.section(self.locations, exclude.unwrap_or_default())
            }),
        };
        match &self.source {
            Source::Files(files) => config.source = Some(SourceSection { files }),
            Source::Server(_) => {
                let server = server.ok_or("Its server was removed. Choose another.")?;
                if self.locations && server.kind == Kind::HapiDatabase {
                    return Err("The Location table cannot be made from a HAPI database. \
                                Choose the server itself, or leave that table out."
                        .into());
                }
                // The rest of its sign-in is not a config setting.
                variables.extend(server.env(None).into_iter().map(|(name, _)| name).filter(
                    |name| {
                        matches!(
                            *name,
                            "FHIR_PIPES_TOKEN"
                                | "FHIR_PIPES_HAPI_DATABASE_URL"
                                | "FHIR_PIPES_PASSWORD"
                                | "FHIR_PIPES_CLIENT_ID"
                                | "FHIR_PIPES_CLIENT_SECRET"
                                | "GOOGLE_APPLICATION_CREDENTIALS"
                        )
                    },
                ));
                config.server = Some(ServerSection::of(server, self.bulk));
            }
        }
        if let Some(schema) = &self.schema {
            variables.push(DATABASE_ENV);
            config.database = Some(DatabaseSection {
                url_env: DATABASE_ENV,
                schema,
                // Only views can be named; the results of queries are always
                // loaded.
                tables: (!self.not_loaded.is_empty()).then(|| {
                    let loaded = |name: &&String| !self.not_loaded.contains(name);
                    let views = self.views.iter().filter(loaded);
                    views.map(|name| adopted.table(name)).collect()
                }),
                mode: self.only_changes.then_some("upsert"),
            });
        }
        // The first names rclone's settings file, and is empty.
        let upload = self.upload.as_ref().map(|upload| {
            let names = upload.rclone_env("").into_iter().skip(1);
            names.map(|(name, _)| name).collect::<Vec<_>>().join(", ")
        });
        let mut text = format!(
            "{MARKER}\n# To refresh from a terminal or on a server, copy these, then run the command below:\n\
             #   {}\n\
             #   fhir-pipes refresh --config {CONFIG} --only {}\n",
            needed.join(", "),
            self.steps()
        );
        if !variables.is_empty() {
            text += &format!("# It needs these variables: {}\n", variables.join(", "));
        }
        if let Some(upload) = upload {
            text +=
                &format!("# To upload the result too, add --push and these variables: {upload}\n");
        }
        text.push('\n');
        text += &toml::to_string(&config).map_err(|e| e.to_string())?;
        Ok(text)
    }

    /// The command for `work`, once `prepare` has written its files.
    /// `upload` has the variables rclone needs, when it uploads.
    pub fn call(
        &self,
        server: Option<(&Server, Option<&str>)>,
        database: Option<&str>,
        upload: Vec<(&'static str, String)>,
        work: Work,
    ) -> Call {
        let steps = match work {
            Work::Refresh | Work::Full => self.steps(),
            Work::PreviewUpload | Work::Upload => "push".into(),
        };
        let refreshes = matches!(work, Work::Refresh | Work::Full);
        let mut args: Vec<OsString> = vec![
            "refresh".into(),
            "--config".into(),
            self.folder.join(CONFIG).into(),
            "--only".into(),
            steps.into(),
        ];
        match work {
            Work::Full => args.push("--full".into()),
            Work::PreviewUpload => args.push("--dry-run".into()),
            Work::Refresh | Work::Upload => {}
        }
        if refreshes && self.uploads(work) {
            args.push("--push".into());
        }
        args.extend(progress::args());
        let mut env = server.map_or_else(Vec::new, |(server, secret)| server.env(secret));
        if let (Some(url), Some(_)) = (database, &self.schema) {
            env.push((DATABASE_ENV, url.to_string()));
        }
        env.extend(upload);
        Call::new(args, env)
    }

    /// What the folder's tables hold, once a refresh has finished.
    pub fn contents(&self) -> Option<Contents> {
        Contents::read(&self.folder)
    }

    /// Why the refresh that began at `started` failed, as it recorded it.
    pub fn last_error(&self, started: Timestamp) -> Option<String> {
        last_error(&self.folder, started)
    }
}

/// The countries of the Locations in a warehouse's folder, by the codes that
/// map tiles can be made for.
pub fn countries(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder.join("parquet/locations"));
    let names = entries.into_iter().flatten().flatten();
    let codes = names.filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        name.strip_prefix("country=").map(str::to_string)
    });
    let mut codes: Vec<String> = codes.collect();
    codes.sort();
    codes
}

/// The prefixes the tables in a warehouse's folder were named without.
pub fn prefixes_in(folder: &Path) -> Vec<String> {
    adopted::prefixes_in(&folder.join(CONFIG))
}

/// Why the refresh of the tables in `folder` that began at `started` failed,
/// as it recorded it. One can fail before it records anything, and the file is
/// then an earlier one's.
pub fn last_error(folder: &Path, started: Timestamp) -> Option<String> {
    #[derive(Deserialize)]
    struct LastRun {
        error: Option<String>,
        started_at: Timestamp,
    }
    let run = std::fs::read(folder.join("last-run.json")).ok()?;
    let run: LastRun = serde_json::from_slice(&run).ok()?;
    // It is recorded in whole seconds.
    let this = run.started_at.as_second() >= started.as_second();
    run.error.filter(|_| this)
}

/// The tables of a warehouse and how many rows each has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    pub refreshed_at: Timestamp,
    pub rows: BTreeMap<String, u64>,
}

impl Contents {
    /// What a finished refresh wrote in `folder`.
    pub fn read(folder: &Path) -> Option<Contents> {
        let manifest = std::fs::read(folder.join("manifest.json")).ok()?;
        let manifest: Manifest = serde_json::from_slice(&manifest).ok()?;
        Some(Contents {
            refreshed_at: manifest.refreshed_at,
            rows: manifest
                .tables
                .into_iter()
                .map(|(name, table)| (name, table.rows))
                .collect(),
        })
    }
}

#[derive(Deserialize)]
struct Manifest {
    refreshed_at: Timestamp,
    tables: BTreeMap<String, TableRows>,
}

#[derive(Deserialize)]
struct TableRows {
    rows: u64,
}

#[derive(Serialize)]
struct Config<'a> {
    data: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    views: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    libraries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tables: Option<TablesSection<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<SourceSection<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server: Option<ServerSection<'a>>,
    partition: PartitionSection<'a>,
    catalog: CatalogSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    database: Option<DatabaseSection<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tiles: Option<TilesSection<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    push: Option<PushSection<'a>>,
}

#[derive(Serialize)]
struct TilesSection<'a> {
    countries: &'a [String],
}

#[derive(Serialize)]
struct SourceSection<'a> {
    files: &'a [PathBuf],
}

/// Every table has this column. The default, `country`, is a column of its
/// own in a view of locations, which refresh refuses.
#[derive(Serialize)]
struct PartitionSection<'a> {
    column: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lookup: Vec<&'a Lookup>,
}

#[derive(Serialize)]
struct TablesSection<'a> {
    strip_prefix: &'a [String],
}

#[derive(Serialize)]
struct CatalogSection {}

#[derive(Serialize)]
struct DatabaseSection<'a> {
    url_env: &'a str,
    schema: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tables: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct ServerSection<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    base: &'a str,
    /// The folder in raw/ of its downloads. Not the server's own name, which
    /// can be changed: everything would be downloaded again.
    name: &'a str,
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetch: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_auth: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    scope: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_key: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    client_key_id: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    google_auth: bool,
}

impl<'a> ServerSection<'a> {
    fn of(server: &'a Server, bulk: bool) -> Self {
        let signs = |s: SignIn| server.sign_in == s;
        ServerSection {
            base: &server.url,
            name: "server",
            kind: server.kind.flag(),
            fetch: match server.kind.bulk_export() {
                None => Some("hapi-db"),
                Some(_) => bulk.then_some("bulk"),
            },
            username: signs(SignIn::Password).then_some(&server.account),
            token_url: (signs(SignIn::ClientSecret) || signs(SignIn::ClientKey))
                .then(|| server.token_endpoint()),
            token_auth: server.token_basic.then_some("basic"),
            scope: &server.scope,
            client_key: signs(SignIn::ClientKey).then_some(&server.key_file),
            client_key_id: &server.key_id,
            google_auth: signs(SignIn::Google),
        }
    }
}

/// The saved warehouses, in the order they were added, and their file.
#[derive(Debug, Clone)]
pub struct Warehouses {
    path: PathBuf,
    pub warehouses: Vec<Warehouse>,
}

#[derive(Default, Serialize, Deserialize)]
struct WarehousesFile {
    warehouses: Vec<Warehouse>,
}

impl Warehouses {
    /// Reads `warehouses.json` in `dir`; without one there are none yet.
    pub fn read(dir: &Path) -> Result<Warehouses, String> {
        let path = dir.join("warehouses.json");
        let WarehousesFile { warehouses } = settings::read(&path)?;
        Ok(Warehouses { path, warehouses })
    }

    pub fn get(&self, id: &str) -> Option<&Warehouse> {
        self.warehouses.iter().find(|w| w.id == id)
    }

    /// Adds `warehouse`, or puts it in place of the one with its id. When the
    /// file cannot be written nothing changes.
    pub fn save(&mut self, warehouse: Warehouse) -> Result<(), String> {
        self.change(|warehouses| {
            let others = || warehouses.iter().filter(|w| w.id != warehouse.id);
            if others().any(|w| w.name.eq_ignore_ascii_case(&warehouse.name)) {
                return Err(format!("There is already a warehouse {}.", warehouse.name));
            }
            if let Some(other) = others().find(|w| w.folder == warehouse.folder) {
                return Err(format!("{} already uses that folder.", other.name));
            }
            // Each would replace the other's manifest and tables.
            let to =
                |w: &Warehouse, u: &Upload| w.upload.as_ref().is_some_and(|w| w.same_folder(u));
            if let Some(upload) = &warehouse.upload
                && let Some(other) = others().find(|w| to(w, upload))
            {
                return Err(format!(
                    "{} is already uploaded to {}. Choose another folder in the bucket.",
                    other.name,
                    upload.target()
                ));
            }
            let id = warehouse.id.clone();
            settings::put(warehouses, warehouse, |saved| saved.id == id);
            Ok(())
        })
    }

    /// Forgets the warehouse; its folder is left as it is.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        self.change(|warehouses| {
            warehouses.retain(|saved| saved.id != id);
            Ok(())
        })
    }

    /// Changes the list as the file has it now, which others may have changed.
    fn change(
        &mut self,
        change: impl FnOnce(&mut Vec<Warehouse>) -> Result<(), String>,
    ) -> Result<(), String> {
        let file = settings::update(&self.path, |file: &mut WarehousesFile| {
            change(&mut file.warehouses)
        })?;
        self.warehouses = file.warehouses;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Outcome;
    use crate::process::tests::{collect, script};
    use crate::upload::Preview;
    use crate::views::Library;

    fn warehouse(folder: &Path) -> Warehouse {
        Warehouse {
            id: "w1".into(),
            name: "Clinic".into(),
            source: Source::Server("s1".into()),
            folder: folder.to_path_buf(),
            bulk: false,
            views: vec!["Patients".into()],
            queries: Vec::new(),
            libraries: Vec::new(),
            settings_file: None,
            locations: false,
            tiles: None,
            schema: Some("fhir".into()),
            not_loaded: vec![],
            only_changes: false,
            upload: None,
        }
    }

    fn server() -> Server {
        Server {
            url: "https://api.medplum.com/fhir/R4".into(),
            kind: Kind::Medplum,
            sign_in: SignIn::ClientSecret,
            account: "client-1".into(),
            ..Server::default()
        }
    }

    #[test]
    fn the_folder_gets_a_config_without_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::of(&dir.path().join("none"));
        let views: Vec<&View> = library.views.iter().take(1).collect();
        let w = warehouse(&dir.path().join("w"));
        w.prepare(Some(&server()), &views, &[]).unwrap();
        let text = std::fs::read_to_string(w.folder.join(CONFIG)).unwrap();
        assert!(text.contains("# It needs these variables: FHIR_PIPES_CLIENT_ID, FHIR_PIPES_CLIENT_SECRET, FHIR_PIPES_DATABASE_URL\n"), "{text}");
        assert!(text.contains("https://api.medplum.com/oauth2/token"));
        let config: toml::Table = text.parse().unwrap();
        assert_eq!(config["data"].as_str(), Some("."));
        assert_eq!(config["server"]["kind"].as_str(), Some("medplum"));
        assert_eq!(config["database"]["schema"].as_str(), Some("fhir"));
        assert!(w.folder.join("view-definitions/Patients.json").is_file());

        // The defaults of refresh are left to it.
        let database = config["database"].as_table().unwrap();
        assert_eq!(database.len(), 2, "{database}");
        let some = Warehouse {
            views: vec!["Patients".into(), "MedicationRequests".into()],
            not_loaded: vec!["Patients".into(), "Gone".into()],
            only_changes: true,
            bulk: true,
            ..w.clone()
        };
        let some = some.checked().unwrap();
        assert_eq!(some.not_loaded, ["Patients"]);
        let config: toml::Table = some
            .config(Some(&server()), &Adopted::default())
            .unwrap()
            .parse()
            .unwrap();
        let database = &config["database"];
        assert_eq!(database["tables"].to_string(), r#"["medication_requests"]"#);
        assert_eq!(database["mode"].as_str(), Some("upsert"));
        assert_eq!(config["server"]["fetch"].as_str(), Some("bulk"));

        // A view no longer chosen is removed, and the config replaced.
        w.prepare(Some(&server()), &[], &[]).unwrap();
        assert!(!w.folder.join("view-definitions/Patients.json").exists());
        let database = Server {
            kind: Kind::HapiDatabase,
            sign_in: SignIn::ConnectionString,
            ..Server::default()
        };
        w.prepare(Some(&database), &[], &[]).unwrap();
        let text = std::fs::read_to_string(w.folder.join(CONFIG)).unwrap();
        assert!(
            text.contains("fetch = \"hapi-db\"") && !text.contains("base ="),
            "{text}"
        );
        assert!(w.prepare(None, &[], &[]).unwrap_err().contains("removed"));
    }

    #[test]
    fn map_tiles_are_made_of_the_locations() {
        let dir = tempfile::tempdir().unwrap();
        let w = Warehouse {
            tiles: Some(vec!["NGA".into()]),
            ..warehouse(dir.path())
        };
        assert!(w.clone().checked().unwrap_err().contains("locations"));
        let w = Warehouse {
            locations: true,
            ..w
        };
        let text = w.config(Some(&server()), &Adopted::default()).unwrap();
        assert!(text.contains("--only locations,views,tiles\n"), "{text}");
        let config: toml::Table = text.parse().unwrap();
        assert_eq!(config["tiles"]["countries"].to_string(), r#"["NGA"]"#);

        assert!(countries(dir.path()).is_empty());
        for name in ["country=SLE", "country=NGA", "other"] {
            std::fs::create_dir_all(dir.path().join("parquet/locations").join(name)).unwrap();
        }
        assert_eq!(countries(dir.path()), ["NGA", "SLE"]);
    }

    #[test]
    fn a_config_from_elsewhere_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG), "data = \".\"\n").unwrap();
        let err = warehouse(dir.path()).prepare(Some(&server()), &[], &[]);
        assert!(err.unwrap_err().contains("not written by this app"));
        assert!(!dir.path().join(DEFINITIONS).exists());
    }

    #[test]
    fn a_config_from_before_the_app_was_renamed_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(CONFIG);
        let earlier =
            "# Written by the FHIR Pipes app, which replaces this file on each refresh.\n";
        std::fs::write(&config, earlier).unwrap();
        warehouse(dir.path())
            .prepare(Some(&server()), &[], &[])
            .unwrap();
        assert!(std::fs::read_to_string(config).unwrap().starts_with(MARKER));
    }

    #[test]
    fn the_refresh_gets_the_secrets_in_its_environment() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"echo "$*"; echo "$FHIR_PIPES_CLIENT_SECRET $FHIR_PIPES_DATABASE_URL""#,
        );
        let w = Warehouse {
            locations: true,
            ..warehouse(Path::new("/data/w"))
        };
        let call = w.call(
            Some((&server(), Some("s3cret"))),
            Some("postgres://db"),
            Vec::new(),
            Work::Full,
        );
        let (_run, events) = call.start(&program).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(
            lines,
            [
                "refresh --config /data/w/fhir-pipes.toml --only locations,views --full --progress json",
                "s3cret postgres://db"
            ]
        );
    }

    #[test]
    fn what_is_wrong_is_named() {
        let w = warehouse(Path::new("/data/w"));
        let wrong = |w: Warehouse| w.checked().unwrap_err();
        assert!(
            wrong(Warehouse {
                views: vec![],
                ..w.clone()
            })
            .contains("one table")
        );
        assert!(
            wrong(Warehouse {
                folder: "w".into(),
                ..w.clone()
            })
            .contains("full path")
        );
        assert!(
            wrong(Warehouse {
                schema: Some(" ".into()),
                ..w.clone()
            })
            .contains("schema")
        );
        assert!(
            wrong(Warehouse {
                not_loaded: w.views.clone(),
                ..w.clone()
            })
            .contains("to load into PostgreSQL")
        );
        let files = |f: &str| Source::Files(vec![f.into()]);
        assert!(
            wrong(Warehouse {
                source: files("/data"),
                ..w.clone()
            })
            .contains("inside")
        );
        assert!(
            Warehouse {
                source: files("/in"),
                ..w
            }
            .checked()
            .is_ok()
        );
    }

    #[test]
    fn names_and_folders_are_used_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut all = Warehouses::read(dir.path()).unwrap();
        let first = warehouse(Path::new("/data/w"));
        all.save(first.clone()).unwrap();
        let second = |name: &str, folder: &str| Warehouse {
            id: "w2".into(),
            name: name.into(),
            folder: folder.into(),
            ..first.clone()
        };
        assert!(all.save(second("clinic", "/data/x")).is_err());
        assert!(all.save(second("Other", "/data/w")).is_err());
        all.save(second("Other", "/data/x")).unwrap();
        all.remove("w1").unwrap();
        let read = Warehouses::read(dir.path()).unwrap();
        assert_eq!(read.warehouses, [second("Other", "/data/x")]);
    }

    #[test]
    fn the_manifest_gives_the_rows() {
        let dir = tempfile::tempdir().unwrap();
        let w = warehouse(dir.path());
        assert_eq!(w.contents(), None);
        let manifest = r#"{"refreshed_at": "2026-12-24T10:00:00+00:00", "server": null,
            "tables": {"patients": {"rows": 12}}}"#;
        std::fs::write(dir.path().join("manifest.json"), manifest).unwrap();
        let contents = w.contents().unwrap();
        assert_eq!(
            contents.rows,
            BTreeMap::from([("patients".to_string(), 12)])
        );
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one.
    #[test]
    fn a_refresh_from_files_makes_the_tables() {
        let Some(program) = std::env::var_os("FHIR_PIPES_BIN") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.ndjson");
        let resources = r#"{"resourceType":"Patient","id":"p1"}
            {"resourceType":"Location","id":"l1","name":"Clinic","position":{"longitude":32.5,"latitude":0.3}}"#;
        std::fs::write(&input, resources).unwrap();
        let library = Library::of(&dir.path().join("none"));
        let views: Vec<&View> = library.views.iter().collect();
        let queries = dir.path().join("queries");
        for (name, sql, read) in [
            ("Everyone", "SELECT id FROM patients", "patients"),
            ("HowMany", "SELECT count(*) AS n FROM everyone", "everyone"),
            (
                "Places",
                "SELECT * FROM location_hierarchy",
                "location_hierarchy",
            ),
        ] {
            let read = [read.to_string()].into();
            let path = queries.join(format!("{name}.sql"));
            crate::queries::save(&path, sql, &library.views, &[], Some(&read)).unwrap();
        }
        let queries = crate::queries::saved_in(&queries).unwrap();
        let build = |w: &Warehouse| {
            for call in w.builds().unwrap() {
                let (_run, events) = call.start(Path::new(&program)).unwrap();
                let (lines, outcome) = collect(&events);
                assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
            }
        };
        let w = Warehouse {
            source: Source::Files(vec![input]),
            views: views.iter().map(|v| v.name.clone()).collect(),
            queries: queries.iter().map(|q| q.name()).collect(),
            schema: None,
            locations: true,
            ..warehouse(&dir.path().join("w"))
        };
        w.prepare(None, &views, &queries).unwrap();
        build(&w);
        let (_run, events) = w
            .call(None, None, Vec::new(), Work::Refresh)
            .start(Path::new(&program))
            .unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        let rows = w.contents().unwrap().rows;
        assert_eq!((rows["patients"], rows["locations"]), (1, 1), "{rows:?}");
        assert_eq!(
            (rows["everyone"], rows["how_many"], rows["places"]),
            (1, 1, 1)
        );

        // With the settings and Libraries of another.
        let config = adopted::tests::repository(dir.path());
        let other = Warehouse {
            folder: dir.path().join("other"),
            views: vec!["Immunizations".into()],
            queries: Vec::new(),
            libraries: vec![dir.path().join("analytics")],
            settings_file: Some(config),
            ..w.clone()
        };
        other.check(&library.views, &queries).unwrap();
        let mut used = views.clone();
        used.retain(|view| view.name == "Immunizations");
        other.prepare(None, &used, &queries).unwrap();
        build(&other);
        let call = other.call(None, None, Vec::new(), Work::Refresh);
        let (_run, events) = call.start(Path::new(&program)).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        // MainShots, without the prefix.
        assert!(other.contents().unwrap().rows.contains_key("shots"));
        let split = std::fs::read_dir(other.folder.join("parquet/immunizations")).unwrap();
        let split: Vec<_> = split.map(|e| e.unwrap().file_name()).collect();
        let by_country = |name: &OsString| name.to_string_lossy().starts_with("country=");
        assert!(
            !split.is_empty() && split.iter().all(by_country),
            "{split:?}"
        );
        assert!(w.folder.join("catalog.sql").is_file());

        // A failed run says why.
        let gone = Warehouse {
            source: Source::Files(vec![dir.path().join("gone")]),
            ..w
        };
        gone.prepare(None, &views, &queries).unwrap();
        build(&gone);
        let started = Timestamp::now();
        let (_run, events) = gone
            .call(None, None, Vec::new(), Work::Refresh)
            .start(Path::new(&program))
            .unwrap();
        let (lines, outcome) = collect(&events);
        assert!(matches!(outcome, Outcome::Failed(_)));
        assert!(
            gone.last_error(started).unwrap().contains("not found"),
            "{lines:#?}"
        );
        let later = started + jiff::SignedDuration::from_hours(1);
        assert_eq!(gone.last_error(later), None);
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one and
    /// `$FHIR_PIPES_TEST_DATABASE_URL` a database to load into. Its schema stays there.
    #[test]
    fn only_the_chosen_tables_are_loaded() {
        let (Some(program), Ok(url)) = (
            std::env::var_os("FHIR_PIPES_BIN"),
            std::env::var("FHIR_PIPES_TEST_DATABASE_URL"),
        ) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.ndjson");
        let resources = r#"{"resourceType":"Patient","id":"p1"}
            {"resourceType":"Encounter","id":"e1","status":"finished","class":{"code":"AMB"}}"#;
        std::fs::write(&input, resources).unwrap();
        let library = Library::of(&dir.path().join("none"));
        let names = ["Patients", "Encounters"];
        let views = library.views.iter();
        let views: Vec<&View> = views.filter(|v| names.contains(&&*v.name)).collect();
        let w = Warehouse {
            source: Source::Files(vec![input]),
            views: names.map(String::from).into(),
            schema: Some(format!("studio_test_{}", std::process::id())),
            not_loaded: vec!["Patients".into()],
            only_changes: true,
            ..warehouse(&dir.path().join("w"))
        };
        w.prepare(None, &views, &[]).unwrap();
        let call = w.call(None, Some(&url), Vec::new(), Work::Refresh);
        let (_run, events) = call.start(Path::new(&program)).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        let at = lines.iter().position(|l| l.starts_with("== database"));
        let loaded = lines[at.unwrap()..].join("\n");
        assert!(loaded.contains("upsert"), "{loaded}");
        assert!(loaded.contains("encounters"), "{loaded}");
        assert!(!loaded.contains("patients"), "{loaded}");
    }

    /// rclone as an S3 server of a folder, with the key testkey and s3cret.
    struct S3 {
        server: std::process::Child,
        address: String,
    }

    impl Drop for S3 {
        fn drop(&mut self) {
            let _ = self.server.kill();
            let _ = self.server.wait();
        }
    }

    impl S3 {
        fn serve(rclone: &Path, folder: &Path) -> S3 {
            let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = free.local_addr().unwrap().to_string();
            drop(free);
            let server = std::process::Command::new(rclone)
                .args(["serve", "s3", "--config", ""])
                .args(["--auth-key", "testkey,s3cret", "--addr", &address])
                .arg(folder)
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            for _ in 0..100 {
                if std::net::TcpStream::connect(&address).is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            S3 { server, address }
        }

        fn upload(&self, path: &str) -> Upload {
            Upload {
                service: crate::upload::Service::Other,
                place: format!("http://{}", self.address),
                bucket: "maps".into(),
                path: path.into(),
                key_id: "testkey".into(),
                ..Upload::default()
            }
        }
    }

    /// Runs the real program, when `$FHIR_PIPES_BIN` names one, and rclone,
    /// when it is installed, as the uploader and as an S3 server.
    #[test]
    fn an_upload_changes_only_what_its_preview_said() {
        let (Some(program), Some(rclone)) = (
            std::env::var_os("FHIR_PIPES_BIN"),
            crate::omop::find_program("rclone"),
        ) else {
            eprintln!("skipped: it needs FHIR_PIPES_BIN and rclone");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.ndjson");
        let resources = r#"{"resourceType":"Patient","id":"p1"}
            {"resourceType":"Location","id":"l1","name":"Clinic","position":{"longitude":32.5,"latitude":0.3}}"#;
        std::fs::write(&input, resources).unwrap();
        // Files of others, which stay.
        let bucket = dir.path().join("s3/maps");
        let kept = [
            "index.html",
            "clinic/catalog.json",
            "clinic/tiles/admin.pmtiles",
            "clinic/parquet/locations/collection.json",
            "clinic/parquet/locations/country=UGA/item.json",
            "clinic/parquet/locations/items.parquet",
            "clinic/parquet/locations/styles/default.json",
            "clinic/parquet/grid3_nga/part-0.parquet",
        ];
        let mixed = "clinic/parquet/patients/country=UGA/part-0.parquet";
        let put = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        for file in kept.iter().chain([&mixed]) {
            put(bucket.join(file));
        }
        let s3 = S3::serve(&rclone, &dir.path().join("s3"));

        let library = Library::of(&dir.path().join("none"));
        let views: Vec<&View> = library
            .views
            .iter()
            .filter(|v| v.name == "Patients")
            .collect();
        let w = Warehouse {
            source: Source::Files(vec![input]),
            schema: None,
            locations: true,
            upload: Some(s3.upload("clinic")),
            ..warehouse(&dir.path().join("w"))
        };
        let run = |w: &Warehouse, work: Work, secret: &str| {
            w.prepare(None, &views, &[]).unwrap();
            let env = match w.uploads(work) {
                true => w.upload.as_ref().unwrap().env(secret).unwrap(),
                false => Vec::new(),
            };
            let call = w.call(None, None, env, work);
            let (_run, events) = call.start(Path::new(&program)).unwrap();
            collect(&events)
        };
        let has = |file: &str| bucket.join(file).is_file();
        let patients =
            "clinic/parquet/patients/partition_key=__HIVE_DEFAULT_PARTITION__/part-0.parquet";

        // Nothing is uploaded before the first upload was asked for.
        assert_eq!(run(&w, Work::Refresh, "s3cret").1, Outcome::Succeeded);
        let changes = |lines: &[String]| Preview::of(lines.iter().map(|line| line.as_str()));
        let mut started = w.clone();
        started.upload.as_mut().unwrap().started = true;

        // Files of another program in one of its tables stop each upload, and
        // the one after a refresh too, which has made the tables by then.
        for (w, work) in [
            (&w, Work::PreviewUpload),
            (&w, Work::Upload),
            (&started, Work::Refresh),
        ] {
            let before = w.contents().unwrap().refreshed_at;
            std::thread::sleep(std::time::Duration::from_millis(1100));
            let (lines, outcome) = run(w, work, "s3cret");
            assert!(matches!(outcome, Outcome::Failed(_)), "{lines:#?}");
            assert_eq!(changes(&lines).mixed, ["parquet/patients"]);
            assert_eq!(changes(&lines).copied, 0);
            assert!(!has(patients) && !has("clinic/manifest.json"));
            let after = w.contents().unwrap().refreshed_at;
            assert_eq!(after > before, work == Work::Refresh);
        }
        let env = w.upload.as_ref().unwrap().env("s3cret").unwrap();
        let rclone = |args: &[&str]| {
            let mut run = std::process::Command::new(&rclone);
            let status = run.args(args).envs(env.iter().cloned()).status().unwrap();
            assert!(status.success(), "{args:?}");
        };
        rclone(&["deletefile", &format!("fhirpipes:maps/{mixed}")]);

        let (lines, outcome) = run(&w, Work::PreviewUpload, "s3cret");
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        let preview = changes(&lines);
        assert!(preview.deleted.is_empty(), "{lines:#?}");
        assert_eq!(preview.left, ["parquet/grid3_nga"]);
        assert!(preview.copied > 3, "{lines:#?}");
        assert!(!has(patients));

        // Only the Location files, for a bucket that others can read.
        let mut maps = w.clone();
        let upload = maps.upload.as_mut().unwrap();
        (upload.what, upload.path) = (What::Locations, "public".into());
        let (lines, outcome) = run(&maps, Work::Upload, "s3cret");
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        let public: Vec<_> = std::fs::read_dir(bucket.join("public")).unwrap().collect();
        assert_eq!(public.len(), 1);
        let tables = std::fs::read_dir(bucket.join("public/parquet")).unwrap();
        let mut tables: Vec<_> = tables.map(|t| t.unwrap().file_name()).collect();
        tables.sort();
        assert_eq!(tables, ["location_hierarchy", "locations"]);

        // Once started, a refresh ends with an upload.
        let (lines, outcome) = run(&started, Work::Refresh, "s3cret");
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        assert!(has(patients) && has("clinic/manifest.json") && has("clinic/catalog.sql"));

        // A table that the warehouse had is deleted there, and one that
        // another program added since is not.
        let old = "parquet/old/part-0.parquet";
        let added = "clinic/parquet/added/part-0.parquet";
        put(w.folder.join(old));
        assert_eq!(run(&started, Work::Upload, "s3cret").1, Outcome::Succeeded);
        assert!(has("clinic/parquet/old/part-0.parquet"));
        std::fs::remove_file(w.folder.join(old)).unwrap();
        // Through the server, which would not see it at once in its folder.
        let manifest = w.folder.join("manifest.json").display().to_string();
        rclone(&["copyto", &manifest, &format!("fhirpipes:maps/{added}")]);
        let (lines, _) = run(&started, Work::PreviewUpload, "s3cret");
        assert_eq!(changes(&lines).deleted, ["old/part-0.parquet"]);
        assert!(has("clinic/parquet/old/part-0.parquet"));
        let (lines, outcome) = run(&started, Work::Refresh, "s3cret");
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        assert!(!has("clinic/parquet/old/part-0.parquet"));
        assert_eq!(changes(&lines).left, ["parquet/added", "parquet/grid3_nga"]);
        for file in kept.iter().chain([&added]) {
            assert!(has(file), "{file} is gone");
        }

        let (lines, outcome) = run(&w, Work::PreviewUpload, "wrong");
        assert!(matches!(outcome, Outcome::Failed(_)), "{lines:#?}");
        let config = std::fs::read_to_string(w.folder.join(CONFIG)).unwrap();
        assert!(!config.contains("s3cret"), "{config}");
    }

    /// A warehouse with the settings file of one that the command line made
    /// and that rclone uploaded, as ICR's DIGIT one is, replaces its files.
    /// `$DIGIT_CONFIG` can name the settings file to try it with.
    #[test]
    fn an_upload_with_adopted_settings_replaces_the_files_of_the_command_line() {
        let (Some(program), Some(rclone)) = (
            std::env::var_os("FHIR_PIPES_BIN"),
            crate::omop::find_program("rclone"),
        ) else {
            eprintln!("skipped: it needs FHIR_PIPES_BIN and rclone");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let patient = |id: &str| format!("{{\"resourceType\":\"Patient\",\"id\":\"{id}\"}}\n");
        std::fs::write(at("one.ndjson"), patient("p1")).unwrap();
        std::fs::write(at("two.ndjson"), patient("p1") + &patient("p2")).unwrap();
        let view = View {
            name: "IcrPatients".into(),
            title: String::new(),
            resource: "Patient".into(),
            columns: 1,
            json: r#"{"resourceType":"ViewDefinition","name":"IcrPatients","status":"active","resource":"Patient",
                "select":[{"column":[{"name":"id","path":"getResourceKey()","type":"id"}]}]}"#
                .into(),
            own: true,
            guide: None,
        };
        std::fs::create_dir_all(at("build/views")).unwrap();
        std::fs::write(at("build/views/IcrPatients.json"), &view.json).unwrap();
        let config = match std::env::var_os("DIGIT_CONFIG") {
            Some(path) => std::fs::read_to_string(path).unwrap(),
            None => "data = \"warehouse\"\nviews = \"build/views\"\n\
                     [tables]\nstrip_prefix = [\"icr_\"]\n"
                .to_string(),
        };
        // The server and the profile are not here.
        let mut config: toml::Table = toml::from_str(&config).unwrap();
        config.remove("server");
        config.remove("profile");
        let mut from_files = config.clone();
        let source = toml::toml! { files = ["one.ndjson"] };
        from_files.insert("source".into(), source.into());
        std::fs::write(at("fhir-pipes.toml"), config.to_string()).unwrap();
        std::fs::write(at("files.toml"), from_files.to_string()).unwrap();

        std::fs::create_dir_all(at("s3/maps")).unwrap();
        let s3 = S3::serve(&rclone, &at("s3"));
        let upload = s3.upload("digit");
        let command = |program: &std::ffi::OsStr, args: &[&str]| {
            let mut run = std::process::Command::new(program);
            let env = upload.env("s3cret").unwrap();
            let run = run.args(args).envs(env).current_dir(dir.path());
            let out = run.output().unwrap();
            let errors = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{args:?}: {errors}");
        };
        let refresh = ["refresh", "--config", "files.toml", "--only", "views"];
        command(&program, &refresh);
        std::fs::create_dir_all(at("warehouse/parquet/grid3_nga")).unwrap();
        std::fs::write(at("warehouse/parquet/grid3_nga/part-0.parquet"), "x").unwrap();
        let sync = ["sync", "warehouse/parquet", "fhirpipes:maps/digit/parquet"];
        command(rclone.as_os_str(), &sync);

        fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut found = BTreeMap::new();
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => found.extend(files(&path)),
                    false => {
                        found.insert(path.clone(), std::fs::read(&path).unwrap());
                    }
                }
            }
            found
        }
        let bucket = at("s3/maps/digit/parquet");
        let before = files(&bucket);
        let part = bucket.join("patients/country=__HIVE_DEFAULT_PARTITION__/part-0.parquet");
        assert!(before.contains_key(&part), "{:?}", before.keys());

        let w = Warehouse {
            source: Source::Files(vec![at("two.ndjson")]),
            views: vec!["IcrPatients".into()],
            schema: None,
            settings_file: Some(at("fhir-pipes.toml")),
            upload: Some(Upload {
                started: true,
                ..upload.clone()
            }),
            ..warehouse(&at("w"))
        };
        w.prepare(None, &[&view], &[]).unwrap();
        let env = upload.env("s3cret").unwrap();
        let call = w.call(None, None, env, Work::Refresh);
        let (_run, events) = call.start(Path::new(&program)).unwrap();
        let (lines, outcome) = collect(&events);
        assert_eq!(outcome, Outcome::Succeeded, "{lines:#?}");
        let changes = Preview::of(lines.iter().map(|line| line.as_str()));
        assert_eq!(changes.left, ["parquet/grid3_nga"]);
        assert!(changes.mixed.is_empty());

        // The same files, and the one of the table is now this warehouse's.
        let after = files(&bucket);
        assert!(after.keys().eq(before.keys()), "{:?}", after.keys());
        assert_ne!(after[&part], before[&part]);
        let own = "parquet/patients/country=__HIVE_DEFAULT_PARTITION__/part-0.parquet";
        assert_eq!(after[&part], std::fs::read(w.folder.join(own)).unwrap());
        assert_eq!(w.contents().unwrap().rows["patients"], 2);
    }
}
