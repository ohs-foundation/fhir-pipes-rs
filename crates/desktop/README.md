# FHIR Pipes Studio

The desktop app for `fhir-pipes`. It downloads FHIR resources from a saved server, keeps
exports as jobs to run again, and makes tables from what was downloaded. It is a
prototype and is not released. [docs/desktop.md](../../docs/desktop.md) is the guide for
the people who use it.

It runs the `fhir-pipes` binary and links none of its code. The binary is
`$FHIR_PIPES_BIN`, else the one in the same folder, else the one on the PATH.
Placed next to `fhir-pipes`, it also starts as `fhir-pipes studio`. The
program itself is `fhir-pipes-studio`.

[macos/bundle.sh](macos/bundle.sh) builds `FHIR Pipes Studio.app` with `fhir-pipes`
inside; [macos/README.md](macos/README.md) says how, and how to sign it.

A sidebar lists its places: Start, Servers, Exports, Jobs, Copy to a server, Views,
Queries, Tables, Warehouses, OMOP,
External sources and Settings. Views lists the ViewDefinitions that tables are made from.
The app is light or dark as macOS is, unless Settings says otherwise (`appearance.json` in
the settings folder).

The menu bar has the usual Mac items. Quitting, or closing the window, asks first while an
export, copy, import, table or refresh is going on, and then stops it. In a folder field, `~` is the
home folder, and a folder with no place to start from is in the home folder.

## Start

The app opens on Start until something is saved or exported: a server, a job, a warehouse
or an external source. It adds a server, opens files, or adds the sample data.

`src/sample.rs` makes the sample: about 1,100 resources of 60 invented patients, the same
each time, tagged `HTEST`. They are in `sample-data` in the settings folder, which the
lists of exports show last. Its query is `queries/SampleBloodPressure.sql`. "Remove"
deletes the folder, and the query unless it was changed.

The pictures in the guide are of the sample, in a window of 1360 by 880.

## Saved servers

| Type | Sign-in |
|---|---|
| Any FHIR R4 server, HAPI FHIR | None, token, username and password, client ID and secret, or client ID and private key (SMART Backend Services) |
| HAPI FHIR database | A PostgreSQL connection string. Resources are read from the server's database in place of its API |
| Medplum | Client ID and secret; the token URL is `/oauth2/token` on the same server |
| Aidbox | Client ID and secret, sent as HTTP Basic |
| Google Cloud Healthcare | A key file, or gcloud's application default credentials |

- The token, password, client secret or connection string is in the macOS Keychain, under
  `fhir-pipes-desktop://<id>`. A rebuilt app is another program to the
  Keychain, so macOS asks once more whether it may read the item.
- The rest is in `~/Library/Application Support/FHIR Pipes/servers.json`, or
  `$FHIR_PIPES_DESKTOP_DIR/servers.json`. The folder, the Keychain items and the bundle
  identifier have the app's earlier name, so that what was saved is still found. A key
  file is not copied; only its path is saved.
- An export gets the credentials in its environment, not in its arguments. The
  `FHIR_PIPES_*` credentials the app was started with are not passed on.
- "Test connection" runs `fhir-pipes check`, with `--hapi-db` for a HAPI FHIR database.
- A warehouse from a HAPI FHIR database cannot have the table of locations with
  boundaries.

## Resource types

Types can be typed, or chosen from the server's own list with "Choose…" next to
them. The list is `fhir-pipes check --list-types --json`, so `fhir-pipes` must be
new enough to have those options. It appears at once, and the counts fill in as
the server answers. Types with no resources are hidden until "Show the empty
types" is on.

## Part of a server

"Only some dates, patients or a group" exports the resources that were last updated in a
range of dates, or belong to some patients or to the members of a Group. These are
`--since`, `--until`, `--patient` and `--group` of `fhir-pipes export`, which has
[the details](../../docs/export.md#part-of-a-server). `fhir-pipes` refuses to write such
an export into a folder that has a complete one. It cannot be combined with "Only what
changed", or used with a HAPI FHIR database.

"Use a bulk export" adds `--bulk` to an export, and `fetch = "bulk"` to a warehouse's
config: the server makes a [Bulk Data `$export`](../../docs/export.md#bulk-data-export).
The page says what the chosen type of server needs for it. A HAPI database has none, so the
checkbox is not shown for it. For Medplum, patients and "Updated before" are refused, which
its `$export` does not have.

## Progress

Exports, jobs and warehouse refreshes show a bar for each resource type while they run.
The app runs `fhir-pipes` with `--progress json` and reads its
[events](../../docs/progress.md), so `fhir-pipes` must be new enough to have that
option. A bar without a length means that the server has not said how many there are.

## Jobs

"Save as job…" keeps the server, types, output folder, "Only what changed" and the
dates, patients or group under a name. Saving again under the same name updates the job. The Jobs page runs
jobs, and lists the last 200 exports with how each ended and how many resources
its files had.

Jobs are in `jobs.json` and past exports in `history.json`, next to
`servers.json`. They hold no secrets and no resources, but a job for some patients
has their ids. The history has only how many patients there were. A job is run only when its
button is clicked; there is no schedule.

## Copy to a server

Sends an export to a second FHIR server with [`fhir-pipes sync`](../../docs/sync.md).

- "Preview" runs it with `--dry-run`. The button that sends appears only after a preview,
  and only while the choices are the ones that were previewed. If the export's files changed
  since, the app asks for another preview.
- No server is chosen at first. The server the export came from is refused.
- Types are sent parents first: Organization and Location, then Patient and Encounter, then
  the rest.
- Deletions are off at first (`--delete`). The app does not offer `--force-delete`.
- What was sent is recorded in the export's folder, in `.sync-state.json` and `.sync/`.
  After "Stop", what was sent stays on the server, and the next copy sends the rest.

## Views

The Views page lists the ViewDefinitions the app comes with and the person's own, which
are the JSON files in `views` in the settings folder and in folders they add
(`workbench.json` keeps the list). It says what `fhir-pipes views lint` finds in each, and
how many of its saved tests pass.
The Tables page, the warehouse form and the list of tables in Queries show the mistakes
too, and tables of a view with one are made only after a question: a column whose path is
wrong would be empty. `src/checks.rs` keeps what was found for all of them.

Opening a view shows the builder. Its left side lists the fields of the resource type and
how many of the sample's resources have each; clicking one adds a column for it, in the
list of the view that holds the field if there is one. The right side has the resource
type, the conditions, and the columns with their problems. "Add a list, one row per item…"
adds a `forEach`. Each change is made to the view's JSON, which is under JSON. "Undo"
takes back the last one. Parts of a view that the builder does not know are kept.
Under SQL is what `fhir-pipes views sql` writes for it, for DuckDB or PostgreSQL
(`src/sql_pane.rs`).

After each edit it is checked again and run on the first
500 resources of an export's folder, with the time the run took. Mistakes are marked in
the text, and rows from before an error stay until it is fixed. Clicking a row shows the
resource it came from. The file changes only on Save, which asks first if another
program has changed it. Included views are changed by editing a copy, which is then used
in their place.

"Link a guide…" fetches an implementation guide's package: from the guide's site, from
packages.fhir.org or from a file (`src/package.rs`). `guides` in the settings folder has a
JSON file for each guide, with its views, and every file of its package in a folder that
`Guide::folder` gives (`src/guides.rs`). A newer version is unpacked in a new folder, and
folders that no guide has any more are removed when the app starts, once they are a day
old. A person's view is used in place of a guide's with the same name, and a guide's in
place of an included one.

Under Tests are the view's tests: a few resources each, and the rows the view should make
of them. They run after each edit, and a failed one shows the expected rows beside the
view's. "Keep as test…" on a row's resource starts one from real data, with only the
fields the view's paths name, and warns that what is left can still identify a person.
They are saved in `tests` beside the view, in a file of the same name, in the format
[`fhir-pipes views test`](../../docs/views.md#tests) runs.

The fields in the builder come from `fhir-pipes views fields`. `src/fields.rs` makes them
a tree and `src/builder.rs` makes the changes to a view. `src/trial.rs` does the checking
and running, on private temporary files that are deleted afterwards.

## Queries

A query is SQL over the tables of the views. They are those of an export, which the app
makes of all the views that read what it has, or those of a warehouse. An export's are
Parquet files in a private temporary folder, made again when the export or the views
change and deleted when the app quits. They have the names `fhir-pipes refresh` gives
them (`PatientNames` is `patient_names`), so a query works on both.

Clicking a table or column puts its name in the query, and names are completed as they are
typed. Run, or ⌘↩, shows the first 1,000 rows and how long the query took, or marks the
mistake. "Export rows…" writes them all, up to a million, as CSV.

Rows are sorted by clicking the arrows in a column's heading, here, in a view and on the
Tables page. That sorts the rows that are shown; `ORDER BY` sorts what the query reads.

Queries are saved in `queries` in the settings folder as [SQLQuery
Libraries](../../docs/libraries.md): `Name.sql`, and `Name.toml` with the views it reads.
DuckDB says which those are, or the names in the SQL when it cannot, as for a `PIVOT`.
Views without a `url` cannot be named there, and the app says which they are. The included
views and new ones have one.

To run them in `fhir-pipes refresh`, put copies of the views in its views folder, run
`fhir-pipes libraries build <settings>/queries --out <folder>`, and list that folder under
`libraries` in its config. The included `Patients` and `LocationList` have a `country`
column, so the config needs another name for the partition column, such as `[partition]
column = "area"`.

[`fhir-pipes query`](../../docs/query.md) runs the SQL with DuckDB. `src/queries.rs` makes
the tables, runs it and reads and writes the files; `src/query_tables.rs` and
`src/query_editor.rs` are the page.

## Drafting with AI

"Draft with AI" beside a view or a query takes a request in plain words, such as "a row
for each phone number, with the patient" or "how many visits were there each month?".
Claude or Gemini writes the view or the query, or changes the one that is open.
`fhir-pipes` checks each draft, and one with errors goes back with what is wrong, at most
twice. The draft is then an edit in the editor, which can be undone and is saved only with
Save. A view runs on the sample, and a query on the tables.

- Settings has the service, the model and the API key. The key is the person's own, from
  the [Claude Console](https://platform.claude.com/settings/keys) or
  [Google AI Studio](https://aistudio.google.com/apikey), and they pay for its use.
- The key is in the macOS Keychain, under `fhir-pipes-desktop://ai/claude` or
  `fhir-pipes-desktop://ai/gemini`. `ai.json`, next to `servers.json`, has the choices and
  which services have a key.
- For a view, the service gets the request, the view, what the check found, and the names
  and JSON types of the fields in the first 200 resources of each type in the export.
- For a query, it gets the request, the query, what the check found, and the names and
  types of the tables' columns. A draft is checked with `LIMIT 0`, which reads no rows,
  because the error of a run can quote a value. Such an error is shown and not sent.
- It does not get rows. "Show what is sent" shows the text. The request, the view and the
  query are sent as written, so a value typed in them is sent too.
- With a Gemini key whose Google project has no billing, Google may use what is sent to
  improve its products, and people may read it.
- The instructions to the model are in `src/draft_task.md` and `src/draft_query_task.md`,
  the requests in `src/ai.rs`, and the drafting and checking in `src/draft.rs`.
- A debug build sends the requests to `$FHIR_PIPES_DESKTOP_AI_URL` when that is set, with
  a made-up key.

## External sources

An external source is a system whose data is turned into FHIR resources, and not a FHIR
server. It is a DHIS2 server, or another system whose records are already in files.

- The address, sign-in and import settings are in `sources.json`, next to `servers.json`.
  The password or access token is in the Keychain, under
  `fhir-pipes-desktop://source/<id>`, and reaches the command in its environment.
- An import from DHIS2 runs `fhir-pipes dhis2 extract all`, then `fhir-pipes import run`
  with the conversion chosen on the page. The records between the two are in a temporary folder that is deleted
  afterwards. `fhir-pipes-dhis2` must be next to `fhir-pipes`.
- Org units become `Location`s, and facilities `Organization`s too. Indicators and their
  values, for the levels and periods chosen, become `Measure`s and `MeasureReport`s.
- "Choose…" lists what the server has, with `fhir-pipes dhis2 list`.
- The files are written when everything is mapped, so a stopped import leaves the earlier
  ones. A folder with files of the same names that no import wrote is refused.
- The short name is DHIS2's `--instance`. It begins the id of every resource, so keep it
  the same.
- "Other system" is for files of records. An import only runs `fhir-pipes import run`
  over the folder chosen. It needs no address and no Keychain.

## Conversions

A conversion is an import package ([docs/import.md](../../docs/import.md)). The app has
icr-dhis2, icr-digit and digit-visits of [examples/import](../../examples/import) built in;
`build.rs` has the list.

- One that is included or from a guide cannot be changed. "Edit a copy" writes its files to
  `conversions/NAME` in the settings folder.
- "Add folder…" lists a folder where it is, such as one in a Git repository. The list is in
  `conversions.json`. "Remove from list" leaves the folder.
- A linked guide's conversions are written with `fhir-pipes import unpack` to
  `guide-conversions/GUIDE/NAME`, when Conversions or a source is opened and the guide is new
  or has changed. The folder is the same for each version, so a source goes on with the
  newest one. Those of a guide that is no longer linked are removed. What a guide's author
  includes is in [docs/import.md](../../docs/import.md#packages-in-an-implementation-guide).
- "Check" runs `fhir-pipes import check` and "Run tests" `fhir-pipes import test`, on a
  temporary copy with the edits that are not saved. A mistake is marked in its file.
- "Expect these results…" is shown when a test fails. It runs `import test --update`, which
  writes the results over the files in `expected`.
- A parameter such as DIGIT's `instance` is changed in a copy's `import.toml`.

## Tables

The Tables page makes one CSV or Parquet file per table from the NDJSON files of an
export, with `fhir-pipes views run`. Parquet files have date and timestamp columns.
Tables are moved into the output folder when all are complete, so stopping leaves
the earlier ones. "Preview" runs one table on the first 100 resources. "Save as…", in the
list and in a preview, runs one table on the whole file and saves it as the file that is
chosen. A preview is left with its Back button, Escape, or a click on Tables in the sidebar.
Every page inside another has the same button (`ui::back`), and a click on the open place in
the sidebar returns from it too; a form is left only with its own buttons.

"Open files…" makes a folder like an export's from NDJSON files, Bundles and JSON
resources on this Mac, or folders of them, with `fhir-pipes split`. The files are
copied and not changed.

Each table is a SQL on FHIR ViewDefinition. The app has 13, in [views](views).
The person's own
views, from the Views page, are listed too; one with the name of the app's own takes its
place.

## Warehouses

A warehouse is a folder of Parquet tables that is kept up to date from a saved server,
or from NDJSON and Bundle files. "Refresh" runs `fhir-pipes refresh`: it gets what
changed since the last one and updates the tables. "Download all again" starts over.
The tables can also be loaded into PostgreSQL, all or only some of them. Each refresh then
replaces the tables of the same names in the schema, or writes only what changed (`mode` in
[refresh.md](../../docs/refresh.md)).

"Codes…" on the Queries page makes value sets and concept maps of linked guides into
tables with `fhir-pipes terminology` (`src/codes.rs`). They are in `codes` in the settings
folder, which every query reads as a second `--tables` folder. The packages that were
downloaded for them are in `packages`; one in `~/.fhir/packages` is used first. `refresh`
reads no other tables than the warehouse's, so a stored query that reads codes has their
rows put into its SQL.

A warehouse can also keep the results of saved queries as tables, which later queries can
read (`src/stored.rs`). Before a refresh the app writes the queries into `queries` in the
warehouse's folder, as the source of SQLQuery Libraries, and `fhir-pipes libraries build`
makes `query-libraries` of them, which the refresh runs
([libraries.md](../../docs/libraries.md)). A query's `.toml` says which tables it reads. A
view without a `url` is given one in the warehouse's copy, since a Library names its
inputs by url. With PostgreSQL, results are always loaded and replaced: `tables` and
`mode` are only for the tables of views.

A warehouse can take its table names, partition and profile from an existing
`fhir-pipes.toml`, and run folders of Libraries (`src/adopted.rs`). That is how it makes
the tables that ICR's Observatory dashboards read. The profile is copied to `profile.toml`,
and Libraries that are `.sql` files are built into `libraries-1` and so on. Rules of the
partition for tables that the warehouse does not have are left out.

- The folder has `fhir-pipes.toml` and `view-definitions`, which the app writes before
  each refresh. It does not write over a `fhir-pipes.toml` that it did not make.
- The list is in `warehouses.json`, next to `servers.json`. The PostgreSQL connection
  string is in the Keychain. Removing a warehouse leaves its folder and its database
  tables.
- A refresh runs only when its button is clicked; there is no schedule.

### Upload to a bucket

The upload is the `push` step of `fhir-pipes refresh`, which runs `rclone`.

- The app writes `[push]` in the warehouse's config, and gives rclone the bucket's address and
  key in `RCLONE_CONFIG_FHIRPIPES_…` variables. The person's own rclone settings are not used.
- The rclone next to `fhir-pipes` is used, as the bundled app has one. Else it is looked for on
  the `PATH` and where Homebrew puts it.
- The preview is `--only push --dry-run`. Until the first upload, a refresh runs without
  `--push`.
- `exclude` keeps rclone from deleting Portolan's files in `parquet/locations/`.
- `uploaded_list` is a file in the warehouse, `uploaded-….json`, one for each folder of a bucket.
  Only what is on it is deleted in the bucket. The app names the tables it finds there that are
  not on it. When one is a table that the warehouse makes too, the push fails before it uploads
  anything, and the app says what to do.
- Two warehouses cannot use the same folder of a bucket: each would replace the other's
  `manifest.json` and tables of the same name.

## OMOP

The OMOP page converts an export, or files from this Mac, to
[OMOP CDM v5.4](https://ohdsi.github.io/CommonDataModel/cdm54.html) tables, with the
package in [examples/omop](../../examples/omop). It writes one Parquet file per table,
and shows the rows of each, the codes that have no concept, and what was left out.

- It needs the `duckdb` program: the one beside `fhir-pipes`, else one that is installed.
- It needs a vocabulary, which each person gets for themselves, usually from
  [athena.ohdsi.org](https://athena.ohdsi.org). The Vocabulary page loads the zip, or a
  folder, and `src/vocabulary.rs` keeps the three files that are read, compressed with
  zstd, in `omop-vocabulary` in the settings folder. `loaded.json` there says what they
  have. About 500 MB of zip takes 420 MB. A load that fails or is stopped leaves the
  earlier vocabulary as it was.
- A vocabulary's folder that was chosen before the app loaded them is still read where it
  is, until one is loaded. Its path is in `omop.json`.
- The app has the package's views and SQL, each named in `src/omop.rs`, and no other file
  of that folder.
- `etl` in the output folder has `unmapped.csv`, `left_out.csv`, and the tables that link
  OMOP ids to FHIR resources. These hold source identifiers and are not OMOP tables.

## Look and layout

- `theme.json` has the light and dark themes: colours, type sizes and corners. Every
  component takes them, so pages use the theme's colours and name none of their own.
- `src/ui.rs` has what pages are built from: `page`, `header`, `header_under` for a page
  inside another, `body`, `section`, `card`, `list_head` and `list_row`, `badge`, `muted`,
  `labelled` and `Message`.
- `src/progress.rs` turns the events of a run into bars. A page gives it each line of
  standard error and shows the lines it does not take.
- `src/shell.rs` has the sidebar. A new page is an entity of its own, with an entry in
  `Place`.

## Building

It is a Cargo workspace of its own, so `cargo build`, `cargo test` and
`cargo audit` at the top of the repository do not see it or GPUI:

```sh
cargo build
FHIR_PIPES_BIN="$PWD/target/debug/fhir-pipes" \
  cargo run --manifest-path crates/desktop/Cargo.toml
```

It is for macOS only for now. GPUI 0.3 needs Rust 1.100 or newer; `.tool-versions` pins
1.100.1. Xcode is not needed, only its command line tools: the Metal shaders are
compiled when the app starts.

To check it without a mouse, build with `--features driver` and send commands on
stdin:

```sh
printf 'screenshot /tmp/window.png\nquit\n' \
  | GPUI_KIT_DRIVER=stdin cargo run --features driver --manifest-path crates/desktop/Cargo.toml
```
