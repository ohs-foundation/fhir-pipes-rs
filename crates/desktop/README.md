# fhir-pipes-desktop

A window for `fhir-pipes export`: server, resource types, output folder, Start,
Stop, and the output as it arrives. It is a prototype and is not released.

It runs the `fhir-pipes` binary and links none of its code. The binary is
`$FHIR_PIPES_BIN`, else the one in the same folder, else the one on the PATH.
Placed next to `fhir-pipes`, it also starts as `fhir-pipes desktop`.

Credentials come from the `FHIR_PIPES_*` variables it is started with, which
`fhir-pipes` reads itself. The window has no fields for them.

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
