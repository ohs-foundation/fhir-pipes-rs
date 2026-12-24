# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/), and the project adheres to
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **Lists in only one release** — `fhir_model::repeats_only_in` says which of
  R4 and R5 an element repeats in when it does so in one only, such as
  `SupplyDelivery.suppliedItem` (R5), and `Release::of` reads a view's
  `fhirVersion`. `fhir-pipes-sof-lint` no longer warns (FH04) of such an
  element unless the view is for the release where it is a list.
- **Parquet row groups written as they fill** —
  `ParquetWriter::with_row_group_size(rows)` writes row groups of at most
  `rows` rows, each to the output once it is encoded, instead of building the
  whole file in memory first. The file reads back the same. Writing a
  million rows of six columns took 23 MB beside the rows in place of 180 MB.
- **`SPEC_INTERPRETATIONS.md`** — what the crate does where the SQL on FHIR
  and FHIRPath specs leave a choice to the implementation or can be read more
  than one way: resource and reference keys, `%rowIndex`, `%context`,
  `join()`, and how dates, times, decimals and Quantities are written.
- **`fhir_model` is public** — the FHIR R4 and R5 type table's lookups
  (`elements`, `element`, `element_owner`, `choice_by_json_name`,
  `is_choice_element`, `type_kind`), for tools that need element types
  without a FHIR package; `fhir-pipes-sof-lint` checks views with them.
- **A FHIR model for the in-memory engine** — the FHIRPath engine now knows
  each element's type, from a table of the R4 and R5 core types generated into
  the crate (`src/fhir_types.rs`, by `examples/generate_fhir_types.rs`), in
  place of `EmptyModelProvider`. `is`, `as` and `ofType()` work on FHIR types
  (`Patient.active.is(boolean)`, `Patient.gender.ofType(code)`), and the HL7
  FHIRPath suite goes from 936 to 962 of 1,001. Elements whose type differs
  between R4 and R5, and Quantity elements, stay untyped; dates keep the form
  they were written in. Output of the 22 views tried on Synthea data is
  unchanged; they run about 6% slower (the model's element types are
  computed once and looked up by hash).
- **Native temporal types in Parquet output** — `ParquetWriter::with_temporal(
  TemporalEncoding::Native)` (CLI: `run --output parquet --parquet-temporal
  native`) writes `date` columns as Arrow `Date32`, `dateTime`/`instant` as
  `Timestamp(Microsecond, UTC)` and `time` as `Time64(Microsecond)`, so DuckDB,
  ClickHouse, Spark and pandas see real temporal types without a cast. The
  default (`TemporalEncoding::Text`) is unchanged and keeps the FHIR string
  representation per the spec's ANSI type mapping. In native mode,
  reduced-precision FHIR values are floored to the start of the period they
  name (`2026` → `2026-01-01`, `2026-03` → `2026-03-01`, a date-only
  `dateTime` → midnight UTC); offsets are normalized to UTC; unparseable
  values are written as null.
- **`OutputWriter::write_with_summary` and `WriteSummary`** — the Parquet
  writer returns, per column, the values it did not write as they are,
  instead of logging them at `warn` (which nothing showed). CSV and JSON
  return an empty summary.
- **`ViewDefinition::output_columns`** — the view's output columns in order,
  calling back for each `unionAll` whose branches do not have the same
  column names. The in-memory evaluator and `fhir-pipes-sof-lint`'s
  `validate_structure` both use it, in place of a walk of their own; their
  errors and findings are unchanged.

### Changed

- **The PostgreSQL conformance suite runs in CI** and goes through
  `run_view`, so it covers how rows are read back, not only the generated SQL.
- **`ofType()` follows the path through the FHIR model** — whether an element
  is a choice element (so `value.ofType(Quantity)` reads `valueQuantity`) is
  now decided for the type or backbone element the path reaches it from,
  including under `forEach`, so `contact.name.ofType(HumanName)` on a Patient
  finds the name. `forEach` items keep their type for the paths under them.
  The hand-made `choice_elements` table is gone; the generated type table
  replaces it.
- **octofhir-fhirpath 0.4.57** — with the `is`/`as` precedence, `hasValue()`,
  boundary and date-only dateTime fixes from octofhir/fhirpath-rs#176–#179;
  the HL7 FHIRPath suite goes from 962 to 970 of 1,001.
- **Parquet: values that do not match their column's type.** An integral
  number (`5.0`) in an `integer` or `integer64` column is written as the
  integer instead of null; `5.5` is still null. With
  `TemporalEncoding::Native`, a `dateTime` with a time in a `date` column
  (`2026-06-15T23:30:00-05:00`) is written as its date part as written
  (`2026-06-15`, not converted to UTC) instead of null. Anything else that
  cannot be converted is still null, and is now counted in the
  `WriteSummary`.

### Removed

API that fhir-pipes does not use. Nothing the `fhir-pipes` binary does
changes.

- The async writers: `output::AsyncOutputWriter` and its `write` and
  `write_streaming` for every format, `output::AsyncWriter` and
  `output::OutputFormat`. `OutputWriter::content_type` and
  `OutputWriter::file_extension`.
- Writer options: `ParquetCompression` and `ParquetWriter::with_compression`
  (Parquet is written with Snappy, the default before);
  `CsvWriter::with_header`, `with_delimiter` and `with_quote` (CSV has a
  header, commas and double quotes); the `pretty` option of `NdjsonWriter`
  and `JsonArrayWriter`. The writers are now unit structs.
- `SqlExecutor` and `run_with`; `ViewRunner::with_generator`, `explain` and
  `pool`.
- `ViewResult::row_count` (use `data.len()`), `is_empty`, `row_as_object`,
  `column_values` and `column_count`; `GeneratedSql::ctes`, which was always
  empty.
- `ColumnInfo::nullable`, `description`, `with_nullable` and
  `with_description`; `ColumnType::null_representation`.
- `ViewDefinition::parse` (use `from_json`) and `column_names`;
  `Constant::value`.
- `SqlGenerator::with_table_pattern` and `with_row_filter`.
- `CompiledView::resource_type`.
- The `futures-util` dependency and the `tokio-test` dev-dependency.

### Fixed

- **A `repeat` path that does not read child elements is refused.**
  `repeat: ["$this"]` grew the in-memory worklist until memory ran out, and
  the SQL engines' recursive CTE never ended. Both engines now refuse a path
  that starts from `$this`, `%resource`, the resource type or a literal, and
  the in-memory engine stops past 128 levels.
- **`views run --db` returned every decimal column as null.** The SQL casts
  decimals to `numeric`, and the runner read them as `f64`, which sqlx cannot
  decode from `numeric`; the error was dropped. Each row is now read as one
  JSON object (`to_jsonb`), so no column is decoded on its own. The runner
  is also exposed as `run_view`, which takes a pool or one connection.
- **SQL `ofType()` on an element that is not a choice element** read
  `<element><Type>`, so `contained.ofType(Practitioner)` and
  `name.ofType(HumanName)` gave nothing. It now filters by `resourceType`, or
  keeps the items, as the in-memory engine does.
- **A SQL comparison on a path with several values** (`name.family = 'Smith'`
  on a Patient with two names) failed the whole query with "more than one row
  returned by a subquery". It is now empty, so the row does not match.
- **`lowBoundary()`/`highBoundary()` in SQL** did not look through property
  access for the `ofType()` that gives the type. Both engines now share one
  `boundary_hint`.
- **Strings from a view are quoted in the generated SQL.** The separator of
  `join()` was put into `string_agg` unquoted. Every string that reaches the
  SQL now goes through one function that quotes it. A `resource` that is not
  a resource type name (a capital letter, then letters and digits) is an
  error, since it names the table.
- **Four FHIRPath cases found by fhirpath.js's tests**, which now run in the
  crate's tests next to the HL7 suite (2,068 of 2,681 pass; each failure is
  listed with its cause):
  - `%factory` was rejected as an undefined constant.
  - A `%name` bound by a `defineVariable()` whose name is computed
    (`defineVariable(%param, …)`) was rejected as an undefined constant.
  - A time the engine made (`@T14:30`, `toTime()`, time arithmetic) was
    written `T14:30`; it is now `14:30`, as FHIR writes a time.
  - `is BackboneElement` and `is Element` were false for a backbone element
    (`Patient.contact`).
- **In-memory FHIRPath cases the view engine got wrong** (found by probes
  outside the official suite):
  - Constant substitution tokenizes the path, so a `%` inside a string
    literal, a backtick-quoted name or a comment is no longer taken for a
    constant (`name.where(family = '50%off')`). This also applies to the SQL
    generator. In `run`/`execute`, the environment variables `%resource`,
    `%rootResource`, `%context`, `%ucum`, `%sct`, `%loinc`, `` %`vs-name` ``
    and `` %`ext-name` ``, and names bound by `defineVariable()` in the same
    path, are passed to the engine instead of failing as undefined
    constants. The SQL generator still rejects them.
  - `ofType(T)` is joined onto the element name (`value.ofType(Quantity)` →
    `valueQuantity`) only when `T` is a FHIR datatype, and not inside string
    literals. `contained.ofType(Practitioner)` is left to the engine and
    filters by resource type. On an element that is not a choice element,
    `ofType` with a datatype still finds nothing; see the README's known
    limitations.
  - `lowBoundary()` / `highBoundary()` accept any expression as their base,
    such as `(1.5 + 1).lowBoundary()`.
  - Inside `forEach`, `forEachOrNull` and `repeat`, the resource stays the
    root: `%resource` is the resource, and `getReferenceKey()` resolves a `#`
    reference against the resource's `contained`. `$this` and `%context`
    are still the element, also inside a lambda such as `where()`.

## [0.1.2]

### Added

- **`SqlExecutor` trait and `run_with`** — execute a ViewDefinition by generating
  SQL and delegating row fetching to an external database layer, instead of the
  bundled sqlx `ViewRunner`. Host applications can reuse their own instrumented
  Postgres pool while keeping SoF's SQL generation and `ViewResult` shape.

### Changed

- Bumped sqlx (`sqlx-core`, `sqlx-postgres`) to `0.9` for the Postgres
  `ViewRunner` path.

## [0.1.1]

### Changed

- **In-memory execution now supports the full FHIRPath function set.** `run` and
  `execute` delegate per-expression evaluation to the `octofhir-fhirpath`
  engine, so functions beyond the SQL-on-FHIR essentials — `substring`, `upper`,
  `lower`, `length`, math, etc. — work in memory. The library stays
  network-free (no FHIR ModelProvider; `ofType` is rewritten on the path).
  SoF semantics (forEach/unionAll/repeat, `%rowIndex`, scalar-vs-collection,
  contained-resource keys) are preserved.
- The SQL generation path (`generate`, PostgreSQL/DuckDB) remains a hand-lowered
  subset and is unchanged: `run` is now intentionally richer than `generate`,
  which errors clearly on a function it cannot lower to SQL.
- `execute` and `CompiledView::{compile, execute_resource}` are now `async`; a
  sync `execute_blocking` is provided for non-async callers.

### Fixed

- `lint` no longer runs the generated SQL through the bundled SQL analyzer,
  which produced false positives (Rf01/Jb01) against the generator's
  lateral-join aliases. Findings are reported at the spec level only.

## [0.1.0]

First release. A pure-Rust [SQL-on-FHIR v2](https://build.fhir.org/ig/FHIR/sql-on-fhir-v2/)
toolkit: a network-free library plus a thin CLI.

### Library (`octofhir-sof`)

- **In-memory evaluator** — `execute(view, &[Value])` and a streaming
  `CompiledView`, evaluating ViewDefinitions directly over `serde_json` with no
  database.
- **Multi-dialect SQL generation** — `SqlGenerator` emits PostgreSQL (JSONB) or,
  with `with_dialect(Dialect::DuckDb)`, DuckDB (JSON) for the SELECT query, plus
  ANSI/PostgreSQL/DuckDB `CREATE TABLE` DDL.
- Full FHIRPath collection model: `forEach`/`forEachOrNull`, nested `select`,
  `unionAll`, `where`, `constant`, `%rowIndex`, `repeat`, `ofType`, boundary
  functions, and `getResourceKey`/`getReferenceKey` — including resolving
  **contained resources** (a `#id` reference keys into the resource's
  `contained[]`).
- **Version-agnostic execution** across FHIR R4/R4B/R5/R6 (navigates JSON, no
  StructureDefinition coupling).

### Lint (`octofhir-sof-lint`)

- Structural rules FH06–FH10 (SQL-safe names, one iteration construct per
  select, duplicate columns, `unionAll` shape, empty view).
- Schema-driven selector rules FH01–FH05 against a FHIR package (unknown
  element with did-you-mean, un-narrowed choice, complex/array/Reference into a
  scalar column).
- **FH11** — the ShareableViewDefinition FHIRPath allow-list (opt-in).

### CLI (`octofhir-sof`)

- `generate` (`--dialect postgres|duckdb`, `--ddl`), `run` (files/stdin/dir/`--db`,
  CSV/NDJSON/JSON/Parquet, bounded-memory streaming), `validate`, `test`, and
  `lint` (`--package`/`--version`, `--shareable`, `--allow-fn`) with
  rustc-style diagnostics, `--json` and `--sarif` output.

### Conformance

- Passes the full official v2.1 content-test suite **144/144** on both the
  in-memory and PostgreSQL paths, and on DuckDB through the `duckdb` CLI. See
  [CONFORMANCE.md](CONFORMANCE.md).

[0.1.1]: https://github.com/octofhir/sof/releases/tag/v0.1.1
[0.1.0]: https://github.com/octofhir/sof/releases/tag/v0.1.0
