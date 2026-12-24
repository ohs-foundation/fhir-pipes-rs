# Downloading resources as NDJSON

`export` downloads every resource of each `--type` to `OUT/<TYPE>.ndjson`. It reads a FHIR server by paged search, by Bulk Data `$export` (`--bulk`), or, for HAPI, from its database (`--hapi-db`). `refresh` and the views read the files unchanged. Connection and authentication options are in the [README](../README.md#connecting-to-a-fhir-server) and [servers.md](servers.md). `fhir-pipes export --help` lists every option.

```sh
fhir-pipes export --server https://fhir.example.org/fhir --type Patient --type Observation --out raw/
```

Each file is written beside the target and renamed into place, so a file is never left half-written. If a run fails partway, types completed before the failure stay updated. If the server's count differs from what was downloaded, the run reports `count_mismatch`.

| Option | Default | What it does |
|---|---|---|
| `--type` | | A resource type to download; repeat for several. |
| `--incremental` | off | Fetch only what changed since the last run. |
| `--since`, `--until` | | Only resources last updated from, or before, a date or instant ([Part of a server](#part-of-a-server)). |
| `--patient` | `FHIR_PIPES_PATIENTS` | Only this patient's resources, by the Patient's id; repeat for several, or put commas between them. Other users of the computer can list a command's arguments, but not its variables. |
| `--group` | | Only the resources of the patients in this Group, by its id. |
| `--concurrency` | 4 | How many search requests are in flight at once. |
| `--bulk` | off | Use Bulk Data `$export`. |
| `--bulk-timeout` | 4 hours | How long to wait for a bulk export. |
| `--hapi-db` | off | Read a HAPI server's PostgreSQL database. |
| `--server-kind` | `generic` | `generic`, `hapi`, `medplum` or `aidbox`. |

A type that takes a while prints how many resources have arrived, at most every five seconds. A type that is split into windows (see [Parallel downloads](#parallel-downloads)) first prints its count. For a program that shows progress, `--progress json` writes events ([progress.md](progress.md)).

On Unix, SIGTERM or Ctrl-C stops a run once the requests in progress have ended. It removes its partial files, prints `stopped by signal` and exits 1. Types completed before the stop stay updated. A second signal exits at once and can leave partial files (`.<TYPE>…`) in `OUT`; they can hold patient data.

## From files

`split` writes the same files as `export`, from resources you already have. `views run`, `sync` and the desktop app read them unchanged.

```sh
fhir-pipes split --input synthea/fhir --input "more/*.ndjson" --out raw/
```

- `--input` is an NDJSON file, a Bundle, a JSON resource or array, a directory of such files, or a glob pattern; repeat it for several. `.gz` is read as gzip.
- A Bundle is replaced by its entries. A resource found twice (same type and id) is kept once: the one with the later `meta.lastUpdated`, else the one read last.
- `OUT/.split-state.json` records what was written. A later split into the same directory replaces those files and removes the types that are gone. A directory with an export or with other NDJSON files is refused.

## Incremental downloads

`OUT/.export-state.json` records the greatest `meta.lastUpdated` downloaded for each type. With `--incremental`, a type that has one is searched with `_lastUpdated=ge<that time>` and merged into its file by id. A `_lastUpdated` search cannot see deleted resources, so after the merge the server's count is compared with the file's, and a type whose counts differ is downloaded in full. `refresh` exports this way unless given `--full`. The saved time is the greatest `meta.lastUpdated`, capped at five minutes before the server's clock when the search began (when the response has a usable HTTP `Date`), so a resource updated during a run is fetched by the next one.

## Part of a server

`--since`, `--until`, `--patient` and `--group` download some of each type's resources. The dates can be combined with either of the other two.

```sh
fhir-pipes export --server https://fhir.example.org/fhir --out january/ \
  --type Patient --type Encounter --type Observation \
  --group study-1 --since 2026-01-01 --until 2026-02-01
```

- `--since` and `--until` filter on `meta.lastUpdated`, which is when the server last stored the resource, not when an event took place. `--since` is included and `--until` is not. A date is its start in UTC.
- A patient's resources are those in the [FHIR R4 Patient compartment](https://hl7.org/fhir/R4/compartmentdefinition-patient.html): for an Observation, `subject` or `performer`. A `--type` outside it, such as Location or Practitioner, is refused; export it separately.
- `--group` reads the Group and takes the patients in its `member` list. Members marked `inactive` are left out, and members that are not patients are reported. A Group that lists no patients is an error.
- By search, each parameter of the compartment is its own search, for as many patients as fit in a URL, and a resource found twice is written once. This needs only the standard search parameters.
- With `--bulk`, dates are sent as `_since` and `_until`, `--patient` is a `POST` to `Patient/$export` with `patient` parameters, and `--group` is `Group/[id]/$export`, which takes any `--type` and leaves it to the server which resources belong to the group. Medplum has no `patient` parameter. A server that refuses one of these fails the run; leave out `--bulk` to search instead.
- A server may ignore a parameter it does not support and return everything. So each resource is checked, and one that does not match fails the run and leaves the previous files as they were. Only the server knows who is in a group it exports with `--bulk`, so there only the `--until` date is checked. A resource updated past `--until` while the export runs is left out and reported.
- The files hold a part of each type, so they need a directory of their own: the run refuses to replace a complete download. It records nothing in `.export-state.json`, and cannot be combined with `--incremental` or `--hapi-db`. `refresh` always exports complete types.

## Parallel downloads

`--concurrency` is how many requests are in flight at once, for all types together. Up to that many types download side by side. A full download of a type with 10,000 or more resources is split into `_lastUpdated` windows that are paged side by side and joined, so the file has the same resources as a single stream, in a different order. A server that rejects `_sort=_lastUpdated` or whose window counts do not add up is paged as one stream. Incremental downloads stay one stream per type. A `Retry-After` on a 429 or 5xx holds back every request. `--concurrency 1` downloads one page at a time. With `--bulk` it is the number of output files downloaded at once; `--hapi-db` ignores it. For the Aidbox and Medplum window limits see [servers.md](servers.md).

## Bulk Data $export

With `--bulk`, `export` asks the server for a [Bulk Data](https://hl7.org/fhir/uv/bulkdata/) `$export` instead of paging searches. It exports the whole system, or [the resources of some patients or a group](#part-of-a-server).

```sh
fhir-pipes export --bulk --incremental --server https://fhir.example.org/fhir \
  --type Patient --type Observation --out raw/
```

- The kick-off is `GET [base]/$export?_type=…` with `Prefer: respond-async`. With `--incremental`, types that have a saved time are exported with `_since` the earliest of them and merged by id; the others are exported in full.
- The status URL is saved in `.export-state.json` as soon as the server returns it, so a run that stops early polls the same export next time. After `--bulk-timeout` the run cancels the export with a `DELETE` of the status URL and fails.
- A kick-off answered with 429 is retried until `--bulk-timeout` (Aidbox runs one export at a time).
- Output files are downloaded `--concurrency` at a time. The bearer token is sent when the manifest says `requiresAccessToken`, and for Medplum `Binary` references. If a download fails, no file or saved time changes and the next run reads the same export again.
- Resources in the manifest's `deleted` Bundles are removed from the files. Not every server lists deletions (HAPI does not), so the count check still applies after a merge.
- An `OperationOutcome` from the server, or an error or fatal issue in the manifest's `error` files, fails the run. Warnings go in the report.
- After the files are read, the status URL gets a `DELETE` so the server can remove them.

## Reading a HAPI server's database

With `--hapi-db`, `export` reads resources from the PostgreSQL database of a HAPI FHIR JPA server instead of its API, as fhir-data-pipes' `--fhirFetchMode=HAPI_JDBC` does. The connection string comes only from `FHIR_PIPES_HAPI_DATABASE_URL`, never from a flag or a file.

```sh
export FHIR_PIPES_HAPI_DATABASE_URL='postgres://fhir_pipes_ro:...@hapi-db.example.org:5432/hapi?sslmode=verify-full'
fhir-pipes export --hapi-db --incremental --type Patient --type Observation --out raw/
```

- Use `sslmode=verify-full` for a database on another machine. The default, `prefer`, falls back to plain text, and `require` does not check the server's certificate. fhir-pipes warns when a remote database is reached with anything else.
- This reads HAPI's internal tables, which HAPI changes between releases. It was tested with HAPI 8.12 on PostgreSQL 17. fhir-pipes checks for the tables and columns it needs and refuses a database that lacks them. Only PostgreSQL is supported.
- Each resource is the current, not deleted, version of an `hfj_resource` row, read from `hfj_res_ver`. Against HAPI 8.12 the lines match what `export` writes from a search.
- `res_updated` has no time zone. fhir-pipes reads it as UTC, which is what the HAPI Docker images use. On a HAPI server in another time zone, `meta.lastUpdated` is wrong by the offset.
- All types are read in one read-only, repeatable-read transaction, so a run sees one consistent state.
- With `--incremental`, a run reads rows updated after the saved time (kept under `hapi_db` in `.export-state.json`), merges them by id and removes resources deleted since. If the count then differs from the database's, as after an `$expunge`, the type is read in full. Files written by search, bulk or another database are read in full the first time.
- All partitions of a partitioned server go into the same files.

A read-only role for it:

```sql
CREATE ROLE fhir_pipes_ro LOGIN PASSWORD '...';
ALTER ROLE fhir_pipes_ro SET default_transaction_read_only = on;
GRANT CONNECT ON DATABASE hapi TO fhir_pipes_ro;
GRANT USAGE ON SCHEMA public TO fhir_pipes_ro;
GRANT SELECT ON hfj_resource, hfj_res_ver, hfj_res_tag, hfj_tag_def TO fhir_pipes_ro;
GRANT SELECT ON hfj_forced_id TO fhir_pipes_ro;   -- where the table exists
-- Only for resources older HAPI releases stored as large objects; run as a superuser:
GRANT SELECT ON pg_catalog.pg_largeobject TO fhir_pipes_ro;
```

If HAPI's tables are in a schema other than `public`, add `options=-c%20search_path%3D<schema>` to the connection string. `refresh` reads this way with `fetch = "hapi-db"` (see [refresh.md](refresh.md#reading-the-hapi-servers-database)).

## Copying to a second FHIR server

`sync` copies a directory `export` wrote to another FHIR server; see [sync.md](sync.md).
