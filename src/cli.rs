use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::error::{PipesError, Result};
use crate::extract::page::ServerKind;
use crate::http::google::{Credentials, parse_server};
use crate::http::{Auth, TokenAuth};

pub const DEFAULT_ROW_GROUP_SIZE: usize = 20_000;
pub const DEFAULT_PARTITION_BY: &str = "country,geom_type,type";
pub const DEFAULT_CONCURRENCY: usize = 8;
pub const DEFAULT_RETRIES: usize = 3;
pub const DEFAULT_MAX_CONSECUTIVE_FAILURES: usize = 50;
/// Generous by design: a large boundary over a slow link can legitimately
/// take minutes, and reqwest's blocking client has no per-read timeout.
pub const DEFAULT_TIMEOUT_SECS: u64 = 300;
pub const DEFAULT_BATCH_SIZE: usize = 100;
/// A country raster is 100–200 MB; the FHIR-paging default would cut a slow
/// download off after five minutes. Total per-request deadline, in seconds.
pub const DEFAULT_RASTER_TIMEOUT_SECS: u64 = 3600;
/// A Bulk Data export of a large server can take hours. How long a run waits
/// for one, in seconds, before cancelling it.
pub const DEFAULT_BULK_TIMEOUT_SECS: u64 = 4 * 3600;
/// Search requests `export` (and `refresh`'s views step) keeps in flight at
/// once. Low, since each one is a page of a thousand resources.
pub const DEFAULT_EXPORT_CONCURRENCY: usize = 4;
/// `sync --delete` refuses to delete more than this share of a type's
/// synced resources in one run.
pub const DEFAULT_MAX_DELETE_SHARE: f64 = 0.2;

#[derive(Parser, Debug)]
#[command(
    name = "fhir-pipes",
    version,
    about = "Move data into and out of FHIR servers: SQL-on-FHIR warehouses, GeoParquet, import packages",
    after_help = "Other commands: `fhir-pipes NAME ARGS…` runs the program fhir-pipes-NAME, found next to fhir-pipes or on the PATH, when NAME is not one of the commands above, such as `fhir-pipes dhis2` for the DHIS2 connector fhir-pipes-dhis2 (see docs/connectors.md)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Profile: an implementation guide's extra columns, codes and URLs, as a
    /// TOML file path or an https URL (see docs/profiles.md). Without one, a
    /// command working from a snapshot uses the profile it was last
    /// transformed with, and otherwise reads base FHIR only.
    #[arg(
        long,
        global = true,
        env = "FHIR_PIPES_PROFILE",
        value_name = "FILE|URL"
    )]
    pub profile: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Refresh a SQL-on-FHIR Parquet warehouse: locations, views, tiles,
    /// manifest and hooks, and push with --push
    Refresh(crate::warehouse::RefreshArgs),
    /// Start refreshes over HTTP or on a schedule, and notify configured
    /// destinations when each run ends (Unix)
    #[cfg(unix)]
    Serve(crate::serve::ServeArgs),
    /// Run, check and test SQL-on-FHIR ViewDefinitions directly: run, sql,
    /// validate, lint, test
    Views(crate::views::ViewsArgs),
    /// Run a SQL query over a folder of view tables with DuckDB, and print the rows as JSON (offline; read-only)
    Query(QueryArgs),
    /// Build SQL on FHIR Libraries (SQLView, SQLQuery) from .sql files
    Libraries(crate::library::LibrariesArgs),
    /// Turn a snapshot of FHIR resources into a dataset for another tool (offline)
    #[command(subcommand)]
    Transform(TransformCommand),
    /// Summarise a written dataset
    Inspect(InspectArgs),
    /// Fetch Locations and Organizations from a FHIR server into a snapshot (incremental)
    Extract(ExtractArgs),
    /// Download every resource of one or more types from a FHIR server as NDJSON, one file per type
    Export(ExportArgs),
    /// Turn FHIR files (NDJSON, Bundles, JSON resources) into one NDJSON file per type, as `export` writes them (offline)
    Split(SplitArgs),
    /// Check that a FHIR server answers and that the credentials may read from it; downloads nothing
    Check(CheckArgs),
    /// Extract then transform
    Run(RunArgs),
    /// Compare an edited GeoJSON or GeoParquet file to the snapshot; write changed Locations as FHIR NDJSON (offline)
    Diff(DiffArgs),
    /// Send changed resources to a FHIR server as version-checked transaction bundles
    Load(LoadArgs),
    /// Copy what `export` downloaded to a second FHIR server: only what changed since the last sync to it, with deletions on request
    Sync(SyncArgs),
    /// Backfill spatial-index cells (quadkey, geohash) onto snapshot Locations that lack them; writes the changed resources as FHIR NDJSON for `fhir-pipes load` (offline)
    Index(IndexArgs),
    /// Population denominators: sum a WorldPop-style raster under every admin unit at one level, roll the sums up the hierarchy, and write ICRTargetPopulation Groups as FHIR NDJSON for `fhir-pipes load` (offline once the raster is cached)
    Population(PopulationArgs),
    /// Work with the profile given by --profile
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Admin boundaries (GeoJSON) and sites (CSV) as Location NDJSON, and import packages
    /// (logical models, maps, views, Libraries) run over record files, as FHIR NDJSON for
    /// `fhir-pipes load` (offline)
    #[command(subcommand)]
    Import(crate::import::ImportCommand),
    /// A value set or concept map from FHIR packages as a table SQL can join
    /// to, as SQL on FHIR's Terminology in SQL page defines it (no
    /// terminology server; a --package https URL is downloaded)
    #[command(subcommand)]
    Terminology(crate::terminology::TerminologyCommand),
    /// Run and check FHIR Mapping Language maps: turn records described by a
    /// logical model into FHIR resources (offline)
    #[command(subcommand)]
    Map(crate::mapping::cli::MapCommand),
}

#[derive(Subcommand, Debug)]
pub enum ProfileCommand {
    /// Compare the profile with its implementation guide: extensions, code
    /// systems, profiles and identifier systems it names. Exits 1 on errors
    Check(ProfileCheckArgs),
}

#[derive(clap::Args, Debug)]
pub struct ProfileCheckArgs {
    /// The IG: a FHIR package (package.tgz, a path or an https URL), a
    /// directory of JSON resources such as SUSHI's fsh-generated/resources,
    /// or name#version in the local FHIR package cache (~/.fhir/packages)
    #[arg(long)]
    pub ig: String,
}

#[derive(Subcommand, Debug)]
pub enum TransformCommand {
    /// The Location registry as a partitioned GeoParquet dataset, with its
    /// hierarchy and geometry, for GIS tools
    Locations(TransformArgs),
}

#[derive(clap::Args, Debug, Clone)]
pub struct IndexArgs {
    /// Snapshot directory containing locations.ndjson
    #[arg(long)]
    pub snapshot: PathBuf,
    /// SCHEME:LEVEL to ensure on every positioned Location, repeatable (e.g. quadkey:18, geohash:8)
    #[arg(long = "spatial-index", required = true)]
    pub spatial_index: Vec<String>,
    /// Recompute cells at the requested levels even where one is present
    #[arg(long)]
    pub refresh: bool,
    /// Output NDJSON file of changed resources
    #[arg(long)]
    pub out: PathBuf,
    /// Also write the report as JSON to this file
    #[arg(long)]
    pub report: Option<PathBuf>,
}

#[derive(clap::Args, Debug, Clone)]
pub struct PopulationArgs {
    /// Snapshot directory containing locations.ndjson
    #[arg(long)]
    pub snapshot: PathBuf,
    /// GeoTIFF to sum: a local path, or an http(s) URL fetched once into the raster cache
    #[arg(long)]
    pub raster: String,
    /// Admin level to measure from the raster (0 = country); every admin ancestor gets a rolled-up total
    #[arg(
        long,
        required_unless_present = "type_code",
        conflicts_with = "type_code"
    )]
    pub level: Option<u8>,
    /// Instead of an admin level: measure every Location whose icr-location-type code is this
    /// (e.g. facility-catchment). Each polygon is summed on its own; nothing is rolled up into ancestors
    #[arg(long = "type", value_name = "CODE")]
    pub type_code: Option<String>,
    /// Reference year of the raster; part of each Group's id and the default estimate-date
    #[arg(long)]
    pub year: u16,
    /// Date the estimate was made (YYYY-MM-DD) for the estimate-date extension; defaults to YEAR-01-01, the raster's reference year
    #[arg(long)]
    pub estimate_date: Option<String>,
    /// denominator-source code (icr-denominator-source-cs)
    #[arg(long, default_value = "worldpop")]
    pub source: String,
    /// Mark every written Group as the planning denominator
    #[arg(long)]
    pub planning_denominator: bool,
    /// Output NDJSON file of Group resources
    #[arg(long)]
    pub out: PathBuf,
    /// Also write the report as JSON to this file
    #[arg(long)]
    pub report: Option<PathBuf>,
    /// Raster cache directory (default: SNAPSHOT/rasters)
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,
    /// Attempts per HTTP request
    #[arg(long, default_value_t = DEFAULT_RETRIES)]
    pub retries: usize,
    /// Total timeout for the raster download, in seconds
    #[arg(long, default_value_t = DEFAULT_RASTER_TIMEOUT_SECS)]
    pub timeout: u64,
}

#[derive(clap::Args, Debug, Clone)]
pub struct TransformArgs {
    /// Snapshot directory containing locations.ndjson
    #[arg(long)]
    pub snapshot: PathBuf,
    /// Output directory; the dataset is written to OUT/locations
    #[arg(long)]
    pub out: PathBuf,
    /// Override the country code derived from the level-0 admin unit
    #[arg(long)]
    pub country: Option<String>,
    /// Rows per Parquet row group
    #[arg(long, default_value_t = DEFAULT_ROW_GROUP_SIZE)]
    pub row_group_size: usize,
    /// Comma-separated partition keys: any of country, geom_type, tier, type
    #[arg(long, default_value = DEFAULT_PARTITION_BY)]
    pub partition_by: String,
    /// Also write Locations that have no point and no usable boundary, with the geometry columns null (by default they are reported and left out)
    #[arg(long)]
    pub keep_without_geometry: bool,
    /// Also write the location_hierarchy table (depth, admin units and path of every Location) to this directory, partitioned by country
    #[arg(long)]
    pub hierarchy_out: Option<PathBuf>,
}

#[derive(clap::Args, Debug, Clone)]
pub struct InspectArgs {
    /// Output directory previously written by transform
    #[arg(long)]
    pub out: PathBuf,
}

/// How the FHIR commands authenticate: no header, a fixed bearer token, HTTP
/// Basic, an OAuth client id and secret that fhir-pipes trades for tokens
/// itself, or Google Application Default Credentials.
#[derive(clap::Args, Debug, Clone)]
pub struct AuthArgs {
    /// Bearer token; falls back to $FHIR_PIPES_TOKEN
    #[arg(
        long,
        env = "FHIR_PIPES_TOKEN",
        hide_env_values = true,
        conflicts_with = "client_id"
    )]
    pub token: Option<String>,
    /// OAuth client id; fhir-pipes gets its own token (client-credentials grant) and renews it before it expires. Needs --client-secret or --client-key. Falls back to $FHIR_PIPES_CLIENT_ID
    #[arg(long, env = "FHIR_PIPES_CLIENT_ID", requires = "token_url")]
    pub client_id: Option<String>,
    /// OAuth client secret; falls back to $FHIR_PIPES_CLIENT_SECRET
    #[arg(
        long,
        env = "FHIR_PIPES_CLIENT_SECRET",
        hide_env_values = true,
        requires = "client_id",
        conflicts_with = "client_key"
    )]
    pub client_secret: Option<String>,
    /// A PEM private key (RSA, or EC P-384 or P-256 as PKCS #8) that signs each token request in place of a client secret: private_key_jwt, as SMART Backend Services clients use. Needs --client-id and --client-key-id. Falls back to $FHIR_PIPES_CLIENT_KEY
    #[arg(long, env = "FHIR_PIPES_CLIENT_KEY", requires_all = ["client_id", "client_key_id"])]
    pub client_key: Option<PathBuf>,
    /// The client key's id (kid), as registered with the token endpoint; falls back to $FHIR_PIPES_CLIENT_KEY_ID
    #[arg(long, env = "FHIR_PIPES_CLIENT_KEY_ID", requires = "client_key")]
    pub client_key_id: Option<String>,
    /// OAuth token endpoint the client id and secret are sent to; falls back to $FHIR_PIPES_TOKEN_URL
    #[arg(long, env = "FHIR_PIPES_TOKEN_URL", requires = "client_id")]
    pub token_url: Option<String>,
    /// How the client id and secret are sent to the token URL: `post` in the form body (client_secret_post, the default) or `basic` in a Basic Authorization header (client_secret_basic, as Aidbox expects). Falls back to $FHIR_PIPES_TOKEN_AUTH
    #[arg(
        long,
        env = "FHIR_PIPES_TOKEN_AUTH",
        value_enum,
        requires = "client_id"
    )]
    pub token_auth: Option<TokenAuth>,
    /// The OAuth scope to ask for with the client id, e.g. `system/*.read`; none by default. Falls back to $FHIR_PIPES_SCOPE
    #[arg(long, env = "FHIR_PIPES_SCOPE", requires = "client_id")]
    pub scope: Option<String>,
    /// Username for HTTP Basic auth; falls back to $FHIR_PIPES_USERNAME
    #[arg(
        long,
        env = "FHIR_PIPES_USERNAME",
        requires = "password",
        conflicts_with_all = ["token", "client_id"]
    )]
    pub username: Option<String>,
    /// Password for HTTP Basic auth; falls back to $FHIR_PIPES_PASSWORD
    #[arg(
        long,
        env = "FHIR_PIPES_PASSWORD",
        hide_env_values = true,
        requires = "username"
    )]
    pub password: Option<String>,
    /// Google Application Default Credentials, for a Cloud Healthcare API FHIR store: the key file named by $GOOGLE_APPLICATION_CREDENTIALS, else gcloud's application default credentials, else the metadata server on Google Cloud. Tokens are renewed before they expire. Falls back to $FHIR_PIPES_GOOGLE_AUTH
    #[arg(
        long,
        env = "FHIR_PIPES_GOOGLE_AUTH",
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    pub google_auth: bool,
}

impl AuthArgs {
    /// No authentication.
    pub fn none() -> Self {
        AuthArgs {
            token: None,
            client_id: None,
            client_secret: None,
            client_key: None,
            client_key_id: None,
            token_url: None,
            token_auth: None,
            scope: None,
            username: None,
            password: None,
            google_auth: false,
        }
    }

    /// Whether no way to authenticate is set.
    pub fn is_none(&self) -> bool {
        self.kinds().is_empty()
    }

    /// The ways to authenticate that are set, in `AuthKind` order.
    fn kinds(&self) -> Vec<AuthKind> {
        [
            (self.token.is_some(), AuthKind::Token),
            (self.client_id.is_some(), AuthKind::ClientCredentials),
            (self.username.is_some(), AuthKind::Basic),
            (self.google_auth, AuthKind::Google),
        ]
        .into_iter()
        .filter_map(|(set, kind)| set.then_some(kind))
        .collect()
    }

    /// Checks that one way to authenticate is set, with what it needs: a
    /// client id with its secret and token URL, a username with its
    /// password. The flags' clap rules check most of this for the CLI;
    /// `refresh`, whose settings also come from its config file, relies on
    /// this. Each caller words the error for where its settings come from.
    pub fn validate(&self) -> std::result::Result<(), AuthError> {
        let kinds = self.kinds();
        if kinds.len() > 1 {
            return Err(AuthError::Several(kinds));
        }
        if self.client_id.is_some() {
            match (&self.client_secret, &self.client_key) {
                (None, None) => return Err(AuthError::NoClientSecret),
                (Some(_), Some(_)) => return Err(AuthError::SecretAndKey),
                _ => {}
            }
            if self.client_key.is_some() && self.client_key_id.is_none() {
                return Err(AuthError::NoClientKeyId);
            }
            if self.token_url.is_none() {
                return Err(AuthError::NoTokenUrl);
            }
        }
        if self.username.is_some() && self.password.is_none() {
            return Err(AuthError::NoPassword);
        }
        Ok(())
    }

    /// With `--google-auth`, finds the credentials (reading a key file if
    /// there is one), so a bad file fails here.
    pub fn auth(&self) -> Result<Auth> {
        // --google-auth beside another way is refused here rather than with
        // clap's conflicts_with, which would also refuse
        // FHIR_PIPES_GOOGLE_AUTH=0 beside a token.
        self.validate().map_err(|e| {
            PipesError::Usage(match e {
                AuthError::Several(kinds) => match kinds.iter().find(|&&k| k != AuthKind::Google) {
                    Some(other) if kinds.contains(&AuthKind::Google) => format!(
                        "use one way to authenticate: --google-auth (or FHIR_PIPES_GOOGLE_AUTH) \
                         cannot be used with {} (or its environment variable)",
                        other.flag()
                    ),
                    _ => format!(
                        "use one way to authenticate, not {}",
                        kinds
                            .iter()
                            .map(|k| k.flag())
                            .collect::<Vec<_>>()
                            .join(" and ")
                    ),
                },
                AuthError::NoClientSecret => {
                    "--client-id needs --client-secret or --client-key".into()
                }
                AuthError::SecretAndKey => {
                    "use --client-secret or --client-key with --client-id, not both".into()
                }
                AuthError::NoClientKeyId => "--client-key needs --client-key-id".into(),
                AuthError::NoTokenUrl => "--client-id needs --token-url".into(),
                AuthError::NoPassword => "--username needs --password".into(),
            })
        })?;
        if self.google_auth {
            return Ok(Auth::Google(Credentials::application_default()?));
        }
        if let (Some(id), Some(path), Some(kid), Some(url)) = (
            &self.client_id,
            &self.client_key,
            &self.client_key_id,
            &self.token_url,
        ) {
            return Ok(Auth::ClientKey {
                token_url: url.clone(),
                client_id: id.clone(),
                key: std::sync::Arc::new(crate::http::client_key::ClientKey::read(path, kid)?),
                scope: self.scope.clone(),
            });
        }
        Ok(
            match (&self.client_id, &self.client_secret, &self.token_url) {
                (Some(id), Some(secret), Some(url)) => Auth::ClientCredentials {
                    token_url: url.clone(),
                    client_id: id.clone(),
                    client_secret: secret.clone(),
                    token_auth: self.token_auth.unwrap_or_default(),
                    scope: self.scope.clone(),
                },
                _ => match (&self.username, &self.password) {
                    (Some(user), Some(password)) => Auth::basic(user, password),
                    _ => self.token.clone().map_or(Auth::None, Auth::Token),
                },
            },
        )
    }
}

/// A way to authenticate, as `AuthArgs::validate` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    Token,
    ClientCredentials,
    Basic,
    Google,
}

impl AuthKind {
    /// The flag that sets it.
    pub fn flag(self) -> &'static str {
        match self {
            AuthKind::Token => "--token",
            AuthKind::ClientCredentials => "--client-id",
            AuthKind::Basic => "--username",
            AuthKind::Google => "--google-auth",
        }
    }
}

/// What `AuthArgs::validate` found wrong.
#[derive(Debug, PartialEq, Eq)]
pub enum AuthError {
    /// More than one way to authenticate, in `AuthKind` order.
    Several(Vec<AuthKind>),
    /// A client id with neither a client secret nor a client key.
    NoClientSecret,
    /// A client id with both a client secret and a client key.
    SecretAndKey,
    /// A client key without its key id.
    NoClientKeyId,
    /// A client id and secret without a token URL.
    NoTokenUrl,
    /// A username without a password.
    NoPassword,
}

#[derive(clap::Args, Debug, Clone)]
pub struct ExtractArgs {
    /// Base URL of the FHIR server (Location is appended), or a Cloud Healthcare API FHIR store path (projects/P/locations/L/datasets/D/fhirStores/S)
    #[arg(long, value_parser = parse_server)]
    pub server: String,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// The kind of FHIR server, for its search parameters: medplum pages
    /// with `_sort=_lastUpdated`, aidbox with `_total=none`; generic and
    /// hapi add nothing
    #[arg(long, value_enum, default_value_t = ServerKind::Generic)]
    pub server_kind: ServerKind,
    /// Snapshot directory to create or update
    #[arg(long)]
    pub snapshot: PathBuf,
    /// Ignore the existing snapshot and watermark; fetch everything
    #[arg(long)]
    pub full: bool,
    /// Use this instant instead of the stored watermark for this run
    #[arg(long)]
    pub since: Option<String>,
    /// Boundary fetch worker threads
    #[arg(long, default_value_t = DEFAULT_CONCURRENCY)]
    pub concurrency: usize,
    /// Attempts per request
    #[arg(long, default_value_t = DEFAULT_RETRIES)]
    pub retries: usize,
    /// Abort after this many consecutive boundary failures with no success yet; 0 disables
    #[arg(long, default_value_t = DEFAULT_MAX_CONSECUTIVE_FAILURES)]
    pub max_consecutive_failures: usize,
    /// Neither read nor write the boundary cache (holds fetched boundaries in memory)
    #[arg(long)]
    pub no_cache: bool,
    /// Skip cache reads but still write fetched boundaries to it
    #[arg(long)]
    pub refresh: bool,
    /// Boundary cache directory (default: SNAPSHOT/boundaries)
    #[arg(long)]
    pub cache_dir: Option<PathBuf>,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS)]
    pub timeout: u64,
}

#[derive(clap::Args, Debug, Clone)]
pub struct CheckArgs {
    /// Base URL of the FHIR server, or a Cloud Healthcare API FHIR store path (projects/P/locations/L/datasets/D/fhirStores/S)
    #[arg(long, value_parser = parse_server, required_unless_present = "hapi_db", default_value = "")]
    pub server: String,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// The kind of FHIR server, as for export
    #[arg(long, value_enum, default_value_t = ServerKind::Generic)]
    pub server_kind: ServerKind,
    /// Resource type to ask for one resource of; repeat for several
    #[arg(long = "type", value_name = "TYPE", default_value = "Patient")]
    pub types: Vec<String>,
    /// List the resource types the server can be searched for, with how many
    /// resources of each it has, in place of asking for one of --type
    #[arg(long, conflicts_with = "types")]
    pub list_types: bool,
    /// With --list-types: write JSON, one object per line. The first describes
    /// the server and names every type; then one follows per type, as its
    /// count arrives
    #[arg(long, requires = "list_types")]
    pub json: bool,
    /// Check a HAPI FHIR JPA server's PostgreSQL database in place of a
    /// server, as `export --hapi-db` reads it; the connection string comes
    /// only from $FHIR_PIPES_HAPI_DATABASE_URL
    #[arg(long, conflicts_with = "server")]
    pub hapi_db: bool,
    /// Attempts per request
    #[arg(long, default_value_t = 1)]
    pub retries: usize,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = 30)]
    pub timeout: u64,
}

#[derive(clap::Args, Debug, Clone)]
pub struct ExportArgs {
    /// Base URL of the FHIR server (the resource type is appended), or a Cloud Healthcare API FHIR store path (projects/P/locations/L/datasets/D/fhirStores/S)
    #[arg(long, value_parser = parse_server, required_unless_present = "hapi_db", default_value = "")]
    pub server: String,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// The kind of FHIR server: medplum pages with `_sort=_lastUpdated`,
    /// treats counts from a million on as estimates, and with --bulk reads
    /// `Binary/<id>` output files from the FHIR base with the token; aidbox
    /// pages with `_total=none` and in `_lastUpdated` windows of up to about
    /// 50,000; generic and hapi change nothing. Not used with --hapi-db
    #[arg(long, value_enum, default_value_t = ServerKind::Generic)]
    pub server_kind: ServerKind,
    /// Resource type to download, e.g. MeasureReport; repeat for several
    #[arg(long = "type", value_name = "TYPE", required = true)]
    pub types: Vec<String>,
    /// Output directory; each type is written to OUT/<TYPE>.ndjson
    #[arg(long)]
    pub out: PathBuf,
    /// Download only what changed since the last export into OUT (by
    /// meta.lastUpdated) and merge it by id; a type whose count then differs
    /// from the server's is downloaded in full
    #[arg(long)]
    pub incremental: bool,
    /// Download only resources last updated at or after this date (its start
    /// in UTC) or instant, e.g. 2026-01-02 or 2026-01-02T03:04:05Z. Not with
    /// --incremental or --hapi-db, and not into a directory that holds a
    /// complete download; the same goes for --until, --patient and --group
    #[arg(long, value_name = "WHEN", conflicts_with_all = ["incremental", "hapi_db"])]
    pub since: Option<String>,
    /// Download only resources last updated before this date or instant
    #[arg(long, value_name = "WHEN", conflicts_with_all = ["incremental", "hapi_db"])]
    pub until: Option<String>,
    /// Download only this patient's resources, by the Patient's id; repeat
    /// for several. Every --type must be Patient or a type in the FHIR
    /// Patient compartment, such as Encounter or Observation. Other users of
    /// the computer can list a command's arguments; the variable, with commas
    /// between the ids, keeps them from that
    #[arg(
        long = "patient",
        value_name = "ID",
        env = "FHIR_PIPES_PATIENTS",
        hide_env_values = true,
        value_delimiter = ',',
        conflicts_with_all = ["incremental", "hapi_db", "group"]
    )]
    pub patients: Vec<String>,
    /// Download only the resources of the patients in this Group, by its id
    #[arg(long, value_name = "ID", conflicts_with_all = ["incremental", "hapi_db"])]
    pub group: Option<String>,
    /// Download with a Bulk Data $export instead of searches (of the system,
    /// or with --patient or --group of those patients); with --incremental, `_since` the last export's transactionTime, and
    /// resources the export lists as deleted are removed
    #[arg(long)]
    pub bulk: bool,
    /// With --bulk: how long to wait for the server's export, in seconds,
    /// before cancelling it; also the time allowed for each file's download
    #[arg(long, default_value_t = DEFAULT_BULK_TIMEOUT_SECS, requires = "bulk")]
    pub bulk_timeout: u64,
    /// Read the resources from a HAPI FHIR JPA server's PostgreSQL database
    /// instead of its API; the connection string comes only from
    /// $FHIR_PIPES_HAPI_DATABASE_URL. This depends on HAPI's internal
    /// schema; with --incremental, deleted resources are removed
    #[arg(long, conflicts_with_all = ["server", "bulk"])]
    pub hapi_db: bool,
    /// Search requests in flight at once, for all types together: up to this
    /// many types are downloaded side by side, and a full download of a large
    /// type is split into `_lastUpdated` windows paged side by side. 1 pages
    /// one type at a time, one page at a time. With --bulk, the export's
    /// output files downloaded at once. Not used with --hapi-db
    #[arg(long, default_value_t = DEFAULT_EXPORT_CONCURRENCY)]
    pub concurrency: usize,
    /// Also write the report as JSON to this file
    #[arg(long)]
    pub report: Option<PathBuf>,
    #[command(flatten)]
    pub progress: crate::progress::ProgressArgs,
    /// Attempts per request
    #[arg(long, default_value_t = DEFAULT_RETRIES)]
    pub retries: usize,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS)]
    pub timeout: u64,
}

#[derive(clap::Args, Debug, Clone)]
pub struct SplitArgs {
    /// An NDJSON file, a Bundle, a JSON resource or array, a directory of
    /// such files (subdirectories included) or a glob pattern; repeat for
    /// several. A file ending in `.gz` is read as gzip
    #[arg(long, value_name = "PATH", required = true)]
    pub input: Vec<PathBuf>,
    /// Output directory; each type is written to OUT/<TYPE>.ndjson. Files an
    /// earlier split wrote there are replaced, or removed when their type is
    /// gone; a directory with other NDJSON files is refused
    #[arg(long)]
    pub out: PathBuf,
}

#[derive(clap::Args, Debug, Clone)]
pub struct QueryArgs {
    /// The query: one SELECT (or WITH, FROM, SUMMARIZE, DESCRIBE) in
    /// DuckDB's SQL. `-` reads it from stdin
    pub sql: String,
    /// The folder of tables: DIR/<table>.parquet, as `views run --output
    /// parquet` writes them, or DIR/<table>/, as in a warehouse's parquet
    /// folder. Repeat it for the tables of more folders, no two with one name.
    /// The query can read no other files
    #[arg(long, value_name = "DIR", required = true)]
    pub tables: Vec<PathBuf>,
    /// The most rows to return
    #[arg(long, default_value_t = 1000)]
    pub limit: u32,
    /// Stop the query after this many seconds
    #[arg(long, value_name = "SECS", default_value_t = 60)]
    pub timeout: u64,
    /// The duckdb program. One beside fhir-pipes is used before one on PATH
    #[arg(long, value_name = "PROGRAM", default_value = "duckdb")]
    pub duckdb: String,
}

#[derive(clap::Args, Debug, Clone)]
pub struct RunArgs {
    #[command(flatten)]
    pub extract: ExtractArgs,
    /// Output directory; the dataset is written to OUT/locations
    #[arg(long)]
    pub out: PathBuf,
    /// Override the country code derived from the level-0 admin unit
    #[arg(long)]
    pub country: Option<String>,
    /// Rows per Parquet row group
    #[arg(long, default_value_t = DEFAULT_ROW_GROUP_SIZE)]
    pub row_group_size: usize,
    /// Comma-separated partition keys: any of country, geom_type, tier, type
    #[arg(long, default_value = DEFAULT_PARTITION_BY)]
    pub partition_by: String,
    /// Also write Locations that have no point and no usable boundary, with the geometry columns null (by default they are reported and left out)
    #[arg(long)]
    pub keep_without_geometry: bool,
    /// Also write the location_hierarchy table to this directory, as transform does
    #[arg(long)]
    pub hierarchy_out: Option<PathBuf>,
}

impl RunArgs {
    pub fn transform_args(&self) -> TransformArgs {
        TransformArgs {
            snapshot: self.extract.snapshot.clone(),
            out: self.out.clone(),
            country: self.country.clone(),
            row_group_size: self.row_group_size,
            partition_by: self.partition_by.clone(),
            keep_without_geometry: self.keep_without_geometry,
            hierarchy_out: self.hierarchy_out.clone(),
        }
    }
}

#[derive(clap::Args, Debug, Clone)]
pub struct DiffArgs {
    /// Snapshot directory containing locations.ndjson
    #[arg(long)]
    pub snapshot: PathBuf,
    /// Edited file: .geojson/.json (FeatureCollection), .geojsonl/.geojsons (one Feature per line), or .parquet
    #[arg(long = "in")]
    pub input: PathBuf,
    /// Output NDJSON file of changed resources
    #[arg(long)]
    pub out: PathBuf,
    /// Also write the diff report as JSON to this file
    #[arg(long)]
    pub report: Option<PathBuf>,
}

#[derive(clap::Args, Debug, Clone)]
pub struct LoadArgs {
    /// Base URL of the FHIR server, or a Cloud Healthcare API FHIR store path (projects/P/locations/L/datasets/D/fhirStores/S)
    #[arg(long, value_parser = parse_server)]
    pub server: String,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// NDJSON of FHIR resources to load (normally diff output)
    #[arg(long = "in")]
    pub input: PathBuf,
    /// Run the preflight and print the bundle plan without posting
    #[arg(long)]
    pub dry_run: bool,
    /// Resources per transaction bundle
    #[arg(long, default_value_t = DEFAULT_BATCH_SIZE)]
    pub batch_size: usize,
    /// Bundles posted at once. A bundle waits for the earlier bundles holding resources it references (partOf parents, managing Organizations), so parents still land first; otherwise bundles commit in any order
    #[arg(long, default_value_t = 1)]
    pub concurrency: usize,
    /// Attempts per request
    #[arg(long, default_value_t = DEFAULT_RETRIES)]
    pub retries: usize,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS)]
    pub timeout: u64,
}

#[derive(clap::Args, Debug, Clone)]
pub struct SyncArgs {
    /// Base URL of the sink FHIR server the resources are copied to, or a Cloud Healthcare API FHIR store path (projects/P/locations/L/datasets/D/fhirStores/S). The auth options are for this server
    #[arg(long, value_parser = parse_server)]
    pub server: String,
    #[command(flatten)]
    pub auth: AuthArgs,
    /// Directory an `export` wrote: one <TYPE>.ndjson per type
    #[arg(long)]
    pub from: PathBuf,
    /// Resource type to copy; repeat for several, parents' types first (e.g. Organization, Location, Patient, Encounter). Default: every <TYPE>.ndjson in --from, in name order
    #[arg(long = "type", value_name = "TYPE")]
    pub types: Vec<String>,
    /// Send every resource, not only those changed since the last sync to this server
    #[arg(long)]
    pub full: bool,
    /// Delete from the server the resources an earlier sync sent that are no longer in the download
    #[arg(long)]
    pub delete: bool,
    /// With --delete: refuse to delete more than this share (0 to 1) of a type's synced resources in one run
    #[arg(long, default_value_t = DEFAULT_MAX_DELETE_SHARE, value_parser = parse_share)]
    pub max_delete_share: f64,
    /// With --delete: delete even when that is more than --max-delete-share
    #[arg(long, requires = "delete")]
    pub force_delete: bool,
    /// Run the preflight and print what would be sent and deleted, without sending
    #[arg(long)]
    pub dry_run: bool,
    /// Resources per transaction bundle
    #[arg(long, default_value_t = DEFAULT_BATCH_SIZE)]
    pub batch_size: usize,
    /// Bundles posted at once
    #[arg(long, default_value_t = 1)]
    pub concurrency: usize,
    /// Attempts per request
    #[arg(long, default_value_t = DEFAULT_RETRIES)]
    pub retries: usize,
    /// Total timeout per HTTP request, in seconds
    #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS)]
    pub timeout: u64,
}

fn parse_share(s: &str) -> std::result::Result<f64, String> {
    match s.parse::<f64>() {
        Ok(v) if (0.0..=1.0).contains(&v) => Ok(v),
        _ => Err(format!("{s}: not a share between 0 and 1")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_wants_one_way_to_authenticate_and_what_it_needs() {
        let none = AuthArgs::none();
        assert_eq!(none.validate(), Ok(()));
        let token = AuthArgs {
            token: Some("t".into()),
            ..AuthArgs::none()
        };
        assert_eq!(token.validate(), Ok(()));
        let google = AuthArgs {
            google_auth: true,
            ..token.clone()
        };
        assert_eq!(
            google.validate(),
            Err(AuthError::Several(vec![AuthKind::Token, AuthKind::Google]))
        );
        let Err(err) = google.auth() else {
            panic!("--google-auth with --token")
        };
        let msg = err.to_string();
        assert_eq!(
            msg,
            "use one way to authenticate: --google-auth (or FHIR_PIPES_GOOGLE_AUTH) \
             cannot be used with --token (or its environment variable)"
        );
        let client = AuthArgs {
            client_id: Some("c".into()),
            ..AuthArgs::none()
        };
        assert_eq!(client.validate(), Err(AuthError::NoClientSecret));
        let client = AuthArgs {
            client_secret: Some("s".into()),
            ..client
        };
        assert_eq!(client.validate(), Err(AuthError::NoTokenUrl));
        let client = AuthArgs {
            token_url: Some("http://t".into()),
            ..client
        };
        assert_eq!(client.validate(), Ok(()));
        let with_key = AuthArgs {
            client_key: Some("key.pem".into()),
            ..client.clone()
        };
        assert_eq!(with_key.validate(), Err(AuthError::SecretAndKey));
        let key_only = AuthArgs {
            client_secret: None,
            ..with_key
        };
        assert_eq!(key_only.validate(), Err(AuthError::NoClientKeyId));
        let key_only = AuthArgs {
            client_key_id: Some("k1".into()),
            ..key_only
        };
        assert_eq!(key_only.validate(), Ok(()));
        let msg = key_only.auth().err().unwrap().to_string();
        assert!(msg.contains("reading the client key key.pem"), "{msg}");
        let basic = AuthArgs {
            username: Some("u".into()),
            ..AuthArgs::none()
        };
        assert_eq!(basic.validate(), Err(AuthError::NoPassword));
        // A password alone is not a way to authenticate; it is unused.
        let password = AuthArgs {
            password: Some("p".into()),
            ..AuthArgs::none()
        };
        assert_eq!(password.validate(), Ok(()));
    }
}
