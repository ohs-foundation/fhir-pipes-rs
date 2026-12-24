# Commands and flags

The binary has the same commands and flags in every build. Some options need
a Cargo feature. `views run --db`, `export --hapi-db` (and `refresh` with
`fetch = "hapi-db"`) and `refresh` with `[database]` need `postgres` (in the
release binaries). `views lint --package` needs `fhir-packages` (not in the
release binaries). Without the feature the command exits 2 and names it.

`--profile FILE|URL` (or `FHIR_PIPES_PROFILE`) is accepted by every command.
Most commands read and write an NDJSON path ending in `.gz` as gzip, every
member of it when reading. `views run --input` and `refresh --input` also
read `.json.gz`, and their directories include `.ndjson.gz` and `.json.gz`
files; a directory or input list with both `X.ndjson` and `X.ndjson.gz`
exits 2. `views run --out FILE.gz` writes CSV, NDJSON or JSON as gzip and
refuses Parquet. Run `fhir-pipes <command> --help` for the full text; this file lists
what is needed to pick flags.

## Shared FHIR client flags

`extract`, `export`, `run`, `load` and `sync` take these:

| Flag | Env | Default | Meaning |
|---|---|---|---|
| `--server URL` | | (required; `export` may omit it with `--hapi-db`) | FHIR base URL, or a Google store path `projects/P/locations/L/datasets/D/fhirStores/S` |
| `--token` | `FHIR_PIPES_TOKEN` | | fixed bearer token |
| `--client-id` | `FHIR_PIPES_CLIENT_ID` | | OAuth client credentials; fhir-pipes gets and renews its own token |
| `--client-secret` | `FHIR_PIPES_CLIENT_SECRET` | | use the env var, not the flag |
| `--token-url` | `FHIR_PIPES_TOKEN_URL` | | OAuth token endpoint |
| `--token-auth post\|basic` | `FHIR_PIPES_TOKEN_AUTH` | `post` | `basic` puts id and secret in a Basic header (Aidbox). v0.6.0 and later |
| `--scope` | `FHIR_PIPES_SCOPE` | none | e.g. `system/*.read`. v0.6.0 and later |
| `--username` | `FHIR_PIPES_USERNAME` | | HTTP Basic |
| `--password` | `FHIR_PIPES_PASSWORD` | | use the env var, not the flag |
| `--google-auth` | `FHIR_PIPES_GOOGLE_AUTH` | off | Google Application Default Credentials |
| `--retries` | | 3 | attempts per request (429, 5xx, connection errors) |
| `--timeout` | | 300 | seconds per HTTP request |

Only one auth kind can be used at a time. With none, requests carry no
Authorization header.

## refresh

`fhir-pipes refresh [OPTIONS]`: build or refresh a SQL-on-FHIR Parquet
warehouse from `fhir-pipes.toml` (or `--config`, `FHIR_PIPES_CONFIG`).

| Flag | Meaning |
|---|---|
| `--check` | print resolved settings, steps and tools found, then exit; changes nothing |
| `--only STEPS`, `--skip STEPS` | comma-separated: `locations, views, tiles, libraries, manifest, catalog, database, hooks, push` |
| `--full` | download everything again instead of only changes |
| `--reuse-raw` | rerun on the last download in `raw/<name>/` |
| `--input PATH` (repeat) | read NDJSON/Bundle/JSON files, directories or globs instead of a server |
| `--push`, `--dry-run` | also push with rclone; `--dry-run` makes only the upload a dry run, so use `--only push --dry-run` to preview a push without running the other steps |
| `--data`, `--views`, `--server`, `--server-name` | override the config (`FHIR_PIPES_DATA`, `FHIR_PIPES_VIEWS`, `FHIR_PIPES_SERVER`, `FHIR_PIPES_SERVER_NAME`) |
| `--server-kind generic\|hapi\|medplum\|aidbox` | overrides `server.kind` (`FHIR_PIPES_SERVER_KIND`) |
| `--token`, `--token-url`, `--token-auth`, `--scope`, `--username`, `--google-auth` | auth; client id, client secret and password come only from the environment |
| `--countries` | countries to build tiles for |
| `--threads` | default: number of CPUs |
| `--progress json` | one JSON event per line on stderr, for a program that shows the progress (docs/progress.md); also on `export` and `views run` |

See [refresh-config.md](refresh-config.md).

## views

All `views` subcommands work offline on files, except `run --db`.

- `views run VIEW --input PATH [--output csv|ndjson|json|parquet] [--out FILE|DIR] [--parquet-temporal text|native] [--threads N]`.
  VIEW is a ViewDefinition JSON file or a directory of them; a directory
  writes one file per view into `--out`, plain. `--input` is NDJSON, a
  Bundle, a JSON resource or array (any of them `.gz`), a directory, or `-`
  for stdin (plain only). `--out FILE.gz` writes gzip, except Parquet, which
  exits 2. `--db URL` (or
  `FHIR_PIPES_DATABASE_URL`) runs against PostgreSQL with FHIR JSONB instead.
  Default output is CSV on stdout.
- `views sql VIEW [--dialect ansi|postgres|duckdb] [--ddl] [--table NAME]`:
  the SELECT for a view (PostgreSQL by default), or `--ddl` for a CREATE TABLE.
- `views validate VIEW [--json|--sarif]`: structure checks; exit 1 on an error.
- `views lint VIEW [--shareable] [--allow-fn NAME] [--package hl7.fhir.r4.core [--version V]] [--json|--sarif]`:
  FHIRPath checks; exit 1 on an error. JSON findings have `code`, `severity`,
  `message`, the `pointer` of the value, and its `line` and `column`.
- `views test MANIFEST`: SQL-on-FHIR test-case files (a file or directory);
  exit 1 on any failure.

In Parquet, a value that does not fit its column's type is written as null
and counted on stderr; the run does not fail.

## query

`fhir-pipes query --tables DIR [--limit 1000] [--timeout 60] [--duckdb PROGRAM] SQL`:
run one SELECT with DuckDB over `DIR/<table>.parquet` or `DIR/<table>/`
(a warehouse's `parquet` folder); `-` reads the SQL from stdin. Prints one JSON
object: `columns` (`name`, `type`), `rows` (arrays), `row_count`, `truncated`,
`elapsed_ms`. A query error exits 1 with `{"error": {type, message, offset,
length, line, column}}`. Read-only, and limited to DIR. See docs/query.md.

## export

`fhir-pipes export [AUTH] --server URL --type TYPE [--type TYPE …] --out DIR`

| Flag | Default | Meaning |
|---|---|---|
| `--server-kind generic\|hapi\|medplum\|aidbox` | `generic` | search parameters the server needs. v0.6.0 and later |
| `--incremental` | off | only what changed since the last run into `--out`, merged by id |
| `--since WHEN`, `--until WHEN` | | only resources last updated from, or before, a date or instant |
| `--patient ID` (repeat) | | only these patients' resources (FHIR R4 Patient compartment) |
| `--group ID` | | only the resources of the patients in a Group |
| `--bulk` | off | Bulk Data `$export` instead of search |
| `--bulk-timeout SECS` | 14400 | wait for the export, then cancel it; also per-file download limit |
| `--hapi-db` | off | read HAPI's PostgreSQL database; URL only from `FHIR_PIPES_HAPI_DATABASE_URL` |
| `--concurrency N` | 4 | search requests in flight; with `--bulk`, files downloaded at once; unused with `--hapi-db` |
| `--report FILE` | | the run's report as JSON |

Output: `DIR/<TYPE>.ndjson` per type and `DIR/.export-state.json`. Files are
replaced only when the type's download completes. A filtered export (`--since`,
`--until`, `--patient`, `--group`) needs a directory of its own, writes no state
and cannot be combined with `--incremental` or `--hapi-db`.

## extract, transform locations, run, inspect

- `extract [AUTH] --server URL --snapshot DIR [--server-kind KIND] [--full] [--since INSTANT] [--concurrency 8] [--max-consecutive-failures 50] [--no-cache] [--refresh] [--cache-dir DIR]`:
  Locations and Organizations into a snapshot (`locations.ndjson`,
  `organizations.ndjson`, `state.json`, `boundaries/`), incrementally.
- `transform locations --snapshot DIR --out DIR [--country CC] [--row-group-size 20000] [--partition-by country,geom_type,type] [--keep-without-geometry]`:
  GeoParquet in `OUT/locations/`. Offline.
- `run`: the flags of both; extract then transform.
- `inspect --out DIR`: summarise a written dataset.

## diff, load, index

- `diff --snapshot DIR --in EDITS --out CHANGES.ndjson [--report FILE]`:
  edited `.geojson`, `.geojsonl` or `.parquet` compared with the snapshot;
  writes the changed Locations. Offline.
- `load [AUTH] --server URL --in FILE.ndjson [--dry-run] [--batch-size 100] [--concurrency 1]`:
  transaction Bundles of `PUT`, parents first, with `ifMatch` version
  checks. `--dry-run` runs the preflight and prints the plan.
- `index --snapshot DIR --spatial-index quadkey:18 [--spatial-index geohash:8] --out CHANGES.ndjson [--refresh] [--report FILE]`:
  spatial index cells onto Locations that lack them. Needs a profile.

## sync

`sync [AUTH] --server SINK --from DIR [--type TYPE …] [--full] [--delete [--max-delete-share 0.2] [--force-delete]] [--dry-run] [--batch-size 100] [--concurrency 1]`

Copies what `export` wrote in DIR to a second server, only what changed
since the last sync to it. The auth options are the sink's. State is in
`DIR/.sync-state.json` and `DIR/.sync/`.

## import, population

All offline, except `population --raster URL`, which downloads the raster.
The location importers and `population` need a profile; the package commands
do not.

- `import location-boundaries --in FILE.geojson --country NAME=CODE --level LEVEL=NAME_PROP[:CODE_PROP] … --out UNITS.ndjson [--alias LEVEL=PROP] [--code-system URI] [--dissolve-parents] [--report FILE]`
- `import location-sites --in SITES.csv --boundaries UNITS.ndjson --type CODE --name-col C --lat-col C --lon-col C --id-col C --parent LEVEL=COLUMN … --out SITES.ndjson [--paired-org] [--identifier SYSTEM=COL] [--where COL=VALUE] [--spatial-index quadkey:18]`
- `import check --package DIR [--in RAW]`: type-check an import package's maps, check its `import.toml` against what the package holds, and with `--in` check every record against its logical model (`file:line: message`). Exit 1 on findings, 2 on a bad package or manifest.
- `import run --package DIR --in RAW --out OUT [--threads N] [--report FILE] [--overwrite] [--keep-work DIR]`: run the package's steps over RAW (one `<Type>.ndjson` per record type) and write one `<ResourceType>.ndjson` per type in OUT. OUT must be empty unless `--overwrite`. A failed data test exits 1 and writes nothing. Needs `duckdb` when the package has a library step.
- `import test --package DIR [--case NAME] [--update]`: run each `tests/<case>/in/` and compare with `tests/<case>/expected/`. Exit 1 when a case fails. See docs/import.md.
- `--param NAME=VALUE` (repeatable) on `import check`, `import run` and `import test` sets a parameter the package declares under `[parameters]` in `import.toml`, such as an id prefix or the base URL of identifier systems. An undeclared name is an error. A parameter with no default must be given. `import run --previous PREV --changed DIR --removed FILE` compares with an earlier run's output, to load only what changed.
- `population --snapshot DIR --raster PATH_OR_URL (--level N | --type CODE) --year YYYY --out GROUPS.ndjson [--source worldpop] [--planning-denominator] [--estimate-date YYYY-MM-DD] [--cache-dir DIR] [--timeout 3600]`

## dhis2

The `dhis2` commands are the separate program `fhir-pipes-dhis2`, which
`fhir-pipes dhis2 …` runs when it is in the folder of fhir-pipes or on the
PATH. Without it, `fhir-pipes dhis2` exits 2 with
`fhir-pipes-dhis2 was not found next to fhir-pipes or on the PATH`; see
docs/dhis2.md for how to install it. `fhir-pipes-dhis2 …` with the same
arguments does the same.

None reads the profile. `locations`, `measures` and `reports` need an import
package, `--package DIR` (such as `examples/import/icr-dhis2`), whose
parameters give the URLs; `dhis2 extract …` writes the records without one.
Nothing is written to DHIS2.
Auth: `--dhis2-token` (`FHIR_PIPES_DHIS2_TOKEN`) or `--dhis2-user` and
`--dhis2-password` (`FHIR_PIPES_DHIS2_USER`, `FHIR_PIPES_DHIS2_PASSWORD`);
`--dhis2 URL` (`FHIR_PIPES_DHIS2_URL`).

- `dhis2 locations --dhis2 URL --instance NAME --out FILE [--country-code CC] [--facility-level N] [--root UID] [--id-prefix P]`
- `dhis2 measures --dhis2 URL --instance NAME --out FILE (--indicator-group UID | --indicator UID | --data-element-group UID | --data-element UID | --data-element-group-set UID | --data-set UID) …`
- `dhis2 reports --dhis2 URL --instance NAME --locations LOCATIONS.ndjson --level N … (--period P … | --range START:END …) (--indicator-group UID | --indicator UID | --data-element-group UID | --data-element UID | --data-element-group-set UID | --data-set UID) … --out FILE [--source analytics|data-values] [--previous FILE --changed FILE --removed FILE] [--resume] [--concurrency 4]`: needs at least one of the same selection flags as `measures`.

## profile check

`profile check --profile FILE|URL --ig PACKAGE_OR_DIR`: compare a profile
with its IG (a `package.tgz` path or https URL, a directory of JSON
resources, or `name#version` in `~/.fhir/packages`). Exit 1 on errors.

## libraries

- `libraries build SRC --out DIR`: each `<file>.sql` in SRC with a
  `<file>.toml` beside it becomes `DIR/Library-<name>.json`, where `<name>` is
  the `name` key in the `.toml`. `<file>.duckdb.sql` and
  `<file>.postgresql.sql` add dialect SQL. A `.sql` with no `.toml` is skipped
  with a warning.
- `libraries sql LIBRARY [--sources SRC …] [--warehouse DIR] [--strip-prefix P …]`:
  print the DuckDB SQL that runs one Library over a warehouse (default `.`).
  LIBRARY is a Library JSON file or a canonical (`url` or `url|version`).
  A source is a directory of JSON, a package `.tgz` (path or https URL) or
  `name#version` in `~/.fhir/packages`.

A Library's SQL runs with fhir-pipes' file and network access. Use only
sources the user trusts. See docs/libraries.md.

## serve

`serve [--config FILE] [--data DIR] [--listen ADDR]`: runs refreshes for
another system, on request over HTTP (`POST /run`) or on a `[[serve.schedule]]`
cron, keeps a record of each run in `DATA/.serve/runs/`, and posts a summary to
each `[[serve.notify]]` destination when a run ends. `--listen`
(`FHIR_PIPES_SERVE_LISTEN`) defaults to `127.0.0.1:8090`. Callers send
`Authorization: Bearer $FHIR_PIPES_SERVE_TOKEN`; without that variable `serve`
refuses a non-loopback address. With `[serve.query]` it also answers
`/fhir/$sql-run` for approved SQLQuery Libraries (`FHIR_PIPES_QUERY_TOKEN`).
Unix only. Do not also run `refresh` from cron on the same warehouse. See
docs/serve.md.

## terminology

`terminology valueset URL[|VERSION] --package PKG [--package PKG ...]` and
`terminology conceptmap ...`: write a value set's members (`system`,
`version`, `code`, `display`, `inactive`) or a concept map's mappings as a
table, in SQL on FHIR's Terminology in SQL shape, from FHIR packages only.
`--package` takes the same forms as `--ig`; give one per package the content
needs (for example the IG and `hl7.fhir.r4.core#4.0.1`). `--output` and
`--out` as for `views run`. Exits 2 when the packages cannot give every member
(SNOMED CT, LOINC, unsupported filters): it never writes a partial table. See
docs/terminology.md.

## map

`map check --maps DIR [--maps DIR ...]`: syntax and type errors of the FHIR
Mapping Language maps (`*.map`) in the folders, checked against the logical
models and profiles (StructureDefinition JSON) beside them. Exit 1 on errors.

`map run --maps DIR [--map NAME] --in RECORDS.ndjson --out RESOURCES.ndjson`:
run one map over every record. A `Bundle` target is written as its entries'
resources. ConceptMap JSON in the folders serves `translate()`.

`dhis2 locations|measures|reports --package DIR` (or `--maps DIR`) writes the
resources with the package's maps; examples/import/icr-dhis2 holds the ICR
package. See docs/maps.md.

`dhis2 extract locations|measures|reports --out DIR` writes the prepared
records (`DHIS2OrgUnit`, `DHIS2Indicator`, `DHIS2Value`) instead of
resources, to `DIR/<RecordType>.ndjson`, for
`import run --package examples/import/icr-dhis2 --in DIR`. It takes the
options of the matching command except `--maps`; `extract reports` has no
`--previous`, `--changed`, `--removed` or `--updated-since`, and no
`--locations`: it reads the `DHIS2OrgUnit` records, `--org-units FILE` or
`DIR/DHIS2OrgUnit.ndjson` from an earlier `extract locations --out DIR`.
`--resume` works. `dhis2 extract` reads no profile. See docs/dhis2.md.

`dhis2 extract all --out DIR` runs `extract locations`, `measures` and
`reports` into one folder, stopping at the first failure; `--skip STEP`
leaves one out. Every `dhis2` command takes `--config FILE`
(`FHIR_PIPES_DHIS2_CONFIG`): a TOML settings file of one instance with
`url`, `instance`, `user`, `package`, `[parameters]`, `[locations]`,
`[indicators]` and `[reports]`, keys named after the options
(`examples/dhis2/sierra-leone.toml`). An option overrides the file; a
repeatable option replaces the file's list. Passwords and tokens are
refused in the file (environment only). `dhis2 config check --config FILE`
checks it and prints the settings, exit 0 or 2.

`dhis2 list KIND [--filter TEXT] [--group UID] [--level N] [--format table|json]`
prints the UIDs (or levels) an option takes, read with GET requests from the
metadata API, all pages, sorted by name: `indicator-groups`, `indicators`,
`data-element-groups`, `data-element-group-sets`, `data-elements`,
`data-sets`, `org-unit-levels`, `org-unit-group-sets`, `org-unit-groups`,
`org-units`, `categories`. Server and credentials as for the other commands
(`--config`, `--dhis2`, environment); no `--instance`.

`fhir-pipes NAME ARGS…`, where NAME is not a built-in command, runs the
program `fhir-pipes-NAME` from the folder of fhir-pipes or the PATH. See
docs/connectors.md.
