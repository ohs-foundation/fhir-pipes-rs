//! Has the linker leave symbols out of release builds.
//!
//! `strip = true` does not work with Rust 1.100 on macOS: it runs `rust-objcopy`,
//! which cannot find its libLLVM, so Cargo warns and leaves the symbols in.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let var = |name| std::env::var(name).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") == "macos" && var("PROFILE") == "release" {
        println!("cargo::rustc-link-arg-bins=-Wl,-S,-x");
    }
}
