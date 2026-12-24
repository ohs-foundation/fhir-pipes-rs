# SQL over view tables

`fhir-pipes query` runs one SQL query with [DuckDB](https://duckdb.org) over folders of Parquet tables and prints the rows as JSON. It works offline on files and changes nothing.

```sh
fhir-pipes views run views/ --input raw/ --output parquet --out tables/
fhir-pipes query --tables tables/ \
  "SELECT gender, count(*) AS visits FROM visits v JOIN patients p ON p.id = v.patient GROUP BY gender"
```

```json
{"columns":[{"name":"gender","type":"VARCHAR"},{"name":"visits","type":"BIGINT"}],"rows":[["female",3],["male",1]],"row_count":2,"truncated":false,"elapsed_ms":3.8}
```

| Option | Default | Meaning |
|---|---|---|
| `SQL` | | The query, in DuckDB's SQL. `-` reads it from stdin. |
| `--tables DIR` | | The folder of tables: `DIR/<table>.parquet`, as `views run` writes them, or `DIR/<table>/`, as in a warehouse's `parquet` folder. A table has the name of its file or folder. Give it more than once to join the tables of several folders, such as [value sets](terminology.md) in a folder of their own; two tables with one name are an error. |
| `--limit` | 1000 | The most rows to return. |
| `--timeout` | 60 | Stop the query after this many seconds. |
| `--duckdb` | `duckdb` | The DuckDB program, 1.5 or later. |

`query` runs the `duckdb` program, as `refresh` does. It takes the one in the folder `fhir-pipes` itself is in, if there is one, and otherwise the one on `PATH`.

## Result

- `rows` are arrays in the order of `columns`. A column whose name was already used gets a number (`id`, `id_1`).
- `type` is DuckDB's name for the type. Whole numbers up to `BIGINT`, `DOUBLE` and `BOOLEAN` are JSON numbers and booleans, and lists and structs are arrays and objects. Every other value is a string, as are `NaN` and `Infinity`.
- `truncated` is true when the query has more rows than `--limit`; `row_count` is the number returned.
- `elapsed_ms` is the time DuckDB took for the rows, without starting it and opening the tables.

This lists every table with its columns:

```sql
SELECT table_name, column_name, data_type FROM information_schema.columns ORDER BY table_name, ordinal_position
```

## Errors

An error in the query exits 1, with this on stdout and the message on stderr:

```json
{"error":{"type":"Binder","message":"Referenced column \"nope\" not found in FROM clause!","offset":7,"length":4,"line":1,"column":8}}
```

- `line` and `column` count from 1, the column in characters. `offset` and `length` are in bytes. They are null when DuckDB does not say where the error is; DuckDB before 2.0 says so for few errors.
- A query stopped after `--timeout` has the type `Timeout`. SIGTERM and Ctrl-C stop the query too, with no JSON.
- Tables that cannot be opened exit 1, and a missing folder or DuckDB exits 2, with only a message on stderr.

## What a query can do

A query is one `SELECT`, `WITH`, `FROM`, `SUMMARIZE` or `DESCRIBE`. DuckDB refuses any other statement, and more than one. It can read the files in the `--tables` folders and no others, cannot use the network or read environment variables, and writes no files. A query too large for memory uses a temporary folder, which is removed.
