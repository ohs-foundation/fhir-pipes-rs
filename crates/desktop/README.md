# fhir-pipes-desktop

A window for `fhir-pipes`. It downloads FHIR resources from a saved server, keeps
exports as jobs to run again, and makes tables from what was downloaded. It is a
prototype and is not released.

It runs the `fhir-pipes` binary and links none of its code. The binary is
`$FHIR_PIPES_BIN`, else the one in the same folder, else the one on the PATH.
Placed next to `fhir-pipes`, it also starts as `fhir-pipes desktop`.

[macos/bundle.sh](macos/bundle.sh) builds `FHIR Pipes.app` with `fhir-pipes`
inside; [macos/README.md](macos/README.md) says how, and how to sign it.

## Saved servers

| Type | Sign-in |
|---|---|
| Any FHIR R4 server, HAPI FHIR | None, token, username and password, client ID and secret, or client ID and private key (SMART Backend Services) |
| Medplum | Client ID and secret; the token URL is `/oauth2/token` on the same server |
| Aidbox | Client ID and secret, sent as HTTP Basic |
| Google Cloud Healthcare | A key file, or gcloud's application default credentials |

- The token, password or client secret is in the macOS Keychain, under
  `fhir-pipes-desktop://<id>`. A rebuilt app is another program to the
  Keychain, so macOS asks once more whether it may read the item.
- The rest is in `~/Library/Application Support/FHIR Pipes/servers.json`, or
  `$FHIR_PIPES_DESKTOP_DIR/servers.json`. A key file is not copied; only its
  path is saved.
- An export gets the credentials in its environment, not in its arguments. The
  `FHIR_PIPES_*` credentials the app was started with are not passed on.
- "Test connection" runs `fhir-pipes check`.

## Resource types

Types can be typed, or chosen from the server's own list with "Choose…" next to
them. The list is `fhir-pipes check --list-types --json`, so `fhir-pipes` must be
new enough to have those options. It appears at once, and the counts fill in as
the server answers. Types with no resources are hidden until "Show the empty
types" is on.

## Jobs

"Save as job…" keeps the server, types, output folder and "Only what changed"
under a name. Saving again under the same name updates the job. The Jobs tab runs
jobs, and lists the last 200 exports with how each ended and how many resources
its files had.

Jobs are in `jobs.json` and past exports in `history.json`, next to
`servers.json`. They hold no secrets and no resources. A job is run only when its
button is clicked; there is no schedule.

## Tables

The Tables tab makes one CSV or Parquet file per table from the NDJSON files of an
export, with `fhir-pipes views run`. Parquet files have date and timestamp columns.
Tables are moved into the output folder when all are complete, so stopping leaves
the earlier ones. "Preview" runs one table on the first 100 resources.

Each table is a SQL on FHIR ViewDefinition. The app has 12, in [views](views).
Others go in the `views` folder next to `servers.json`, one JSON file each; "Your
views folder" opens it. One with the name of the app's own takes its place.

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
