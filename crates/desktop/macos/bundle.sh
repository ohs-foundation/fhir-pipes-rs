#!/bin/sh
# Builds "FHIR Pipes Studio.app", with fhir-pipes, fhir-pipes-dhis2 and DuckDB inside
# it, and a zip of it, in crates/desktop/target/macos (or --out DIR).
#
#   crates/desktop/macos/bundle.sh [--target TRIPLE] [--out DIR]
#
# Without $CODESIGN_IDENTITY the app is signed for this Mac only ("ad hoc"),
# and other Macs refuse to open a downloaded copy. With it, the app is signed
# so that it can be notarised: see README.md in this folder.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out="$root/crates/desktop/target/macos"
target=$(rustc -vV | sed -n 's/^host: //p')
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target=${2:?--target needs a value}; shift 2 ;;
        --out) out=${2:?--out needs a value}; shift 2 ;;
        *) echo "usage: $0 [--target TRIPLE] [--out DIR]" >&2; exit 2 ;;
    esac
done
# DuckDB's own Mac builds. A new version needs both checksums, which its
# GitHub release lists.
duckdb_version=2.0.1
case "$target" in
    aarch64-apple-darwin)
        arch=arm64
        duckdb=duckdb-cli-osx-arm64.tar.gz
        duckdb_sha256=7809dc1ea9215db53f76bdd539e38186c2310b6a3b5800581bf65876048556aa
        ;;
    x86_64-apple-darwin)
        arch=x86_64
        duckdb=duckdb-cli-osx-amd64.tar.gz
        duckdb_sha256=f63131b6e1e69ded1a55e0b96f2f1d77658e4cf5b666346487c927820a4d53c5
        ;;
    *) echo "$0: $target is not a Mac" >&2; exit 2 ;;
esac

# The oldest macOS the programs start on; the same as in Info.plist.
MACOSX_DEPLOYMENT_TARGET=$(plutil -extract LSMinimumSystemVersion raw "$here/Info.plist")
export MACOSX_DEPLOYMENT_TARGET

cd "$root"
cargo build --release --locked --target "$target" -p fhir-pipes -p fhir-pipes-dhis2
cargo build --release --locked --target "$target" --manifest-path crates/desktop/Cargo.toml
# CARGO_TARGET_DIR, when set, is the folder of both workspaces.
tools="${CARGO_TARGET_DIR:-$root/target}/$target/release"
window="${CARGO_TARGET_DIR:-$root/crates/desktop/target}/$target/release"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/desktop/Cargo.toml | head -1)

mkdir -p "$out"
# Kept between builds, and checked every time.
download="$out/$duckdb_version-$duckdb"
if [ ! -f "$download" ]; then
    curl -fsSL -o "$download.partial" \
        "https://github.com/duckdb/duckdb/releases/download/v$duckdb_version/$duckdb"
    mv "$download.partial" "$download"
fi
if ! echo "$duckdb_sha256  $download" | shasum -a 256 -c - >/dev/null; then
    rm "$download"
    echo "$0: $duckdb is not the DuckDB $duckdb_version that is expected" >&2
    exit 1
fi

app="$out/FHIR Pipes Studio.app"
zip="$out/FHIR-Pipes-Studio-$version-$arch.zip"
rm -rf "$app" "$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$window/fhir-pipes-studio" "$tools/fhir-pipes" "$tools/fhir-pipes-dhis2" "$app/Contents/MacOS/"
tar -xzf "$download" -C "$app/Contents/MacOS" duckdb
cp "$here/AppIcon.icns" "$root/LICENSE" "$app/Contents/Resources/"
cp -R "$here/licenses" "$app/Contents/Resources/licenses"
cp "$here/Info.plist" "$app/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"

# The programs inside are signed before the app, whose signature covers them.
# The hardened runtime is on either way, so a build that does not start with
# it fails here and not after notarising.
sign() {
    if [ -n "${CODESIGN_IDENTITY:-}" ]; then
        codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$@"
    else
        codesign --force --options runtime --sign - "$@"
    fi
}
# DuckDB keeps the signature of its makers, which lets it load its extensions.
sign --identifier org.ohs-foundation.fhir-pipes.cli "$app/Contents/MacOS/fhir-pipes"
sign --identifier org.ohs-foundation.fhir-pipes.dhis2 "$app/Contents/MacOS/fhir-pipes-dhis2"
sign "$app"
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/fhir-pipes" --version
"$app/Contents/MacOS/fhir-pipes" dhis2 --version
"$app/Contents/MacOS/duckdb" --version

# ditto keeps the signatures and permissions, which zip can lose.
ditto -c -k --keepParent "$app" "$zip"
echo "$app"
echo "$zip"
