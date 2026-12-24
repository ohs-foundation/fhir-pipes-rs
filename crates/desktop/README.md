# fhir-pipes-desktop

A window for `fhir-pipes export`: a saved server, resource types, output folder,
Start, Stop, and the output as it arrives. It is a prototype and is not released.

It runs the `fhir-pipes` binary and links none of its code. The binary is
`$FHIR_PIPES_BIN`, else the one in the same folder, else the one on the PATH.
Placed next to `fhir-pipes`, it also starts as `fhir-pipes desktop`.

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
- "Test connection" runs `fhir-pipes check`, so `fhir-pipes` must have that
  command.

## Building

It is a Cargo workspace of its own, so `cargo build`, `cargo test` and
`cargo audit` at the top of the repository do not see it or GPUI:

```sh
cargo build
FHIR_PIPES_BIN="$PWD/target/debug/fhir-pipes" \
  cargo run --manifest-path crates/desktop/Cargo.toml
```

It is for macOS only for now. GPUI 0.3 does not compile with the Rust 1.97.1 that
`.tool-versions` pins for the repository; 1.100.1 works. Xcode is not needed, only
its command line tools: the Metal shaders are compiled when the app starts.

To check it without a mouse, build with `--features driver` and send commands on
stdin:

```sh
printf 'screenshot /tmp/window.png\nquit\n' \
  | GPUI_KIT_DRIVER=stdin cargo run --features driver --manifest-path crates/desktop/Cargo.toml
```
