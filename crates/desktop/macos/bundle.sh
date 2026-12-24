#!/bin/sh
# Builds "FHIR Pipes Studio.app", with fhir-pipes, fhir-pipes-dhis2, DuckDB,
# rclone and tippecanoe inside it, and a zip of it, in
# crates/desktop/target/macos (or --out DIR).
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
# DuckDB's and rclone's own Mac builds. A new version needs both checksums,
# which their GitHub releases list.
duckdb_version=2.0.1
rclone_version=1.76.1
# tippecanoe has no builds of its own, so it is built here.
tippecanoe_version=2.79.0
tippecanoe_sha256=b0fd9df49b6efc988288ea48774822c6de19eb48428017f27ee0b3b01d44f05d
case "$target" in
    aarch64-apple-darwin)
        arch=arm64
        duckdb=duckdb-cli-osx-arm64.tar.gz
        duckdb_sha256=7809dc1ea9215db53f76bdd539e38186c2310b6a3b5800581bf65876048556aa
        rclone=rclone-v$rclone_version-osx-arm64
        rclone_sha256=f8a11796fca19cf93e8f2ea9975c63ce976b48975af3f3ccf734441479eac292
        ;;
    x86_64-apple-darwin)
        arch=x86_64
        duckdb=duckdb-cli-osx-amd64.tar.gz
        duckdb_sha256=f63131b6e1e69ded1a55e0b96f2f1d77658e4cf5b666346487c927820a4d53c5
        rclone=rclone-v$rclone_version-osx-amd64
        rclone_sha256=e87e6578a46f1f4fc6c47f06cc998b738c6ef4499ead8409f1a85fef63386213
        ;;
    *) echo "$0: $target is not a Mac" >&2; exit 2 ;;
esac

# The oldest macOS the programs start on; the same as in Info.plist.
MACOSX_DEPLOYMENT_TARGET=$(plutil -extract LSMinimumSystemVersion raw "$here/Info.plist")
export MACOSX_DEPLOYMENT_TARGET

cd "$root"
cargo build --release --locked --target "$target" -p fhir-pipes -p fhir-pipes-dhis2 -p fhir-pipes-digit
cargo build --release --locked --target "$target" --manifest-path crates/desktop/Cargo.toml
# CARGO_TARGET_DIR, when set, is the folder of both workspaces.
tools="${CARGO_TARGET_DIR:-$root/target}/$target/release"
window="${CARGO_TARGET_DIR:-$root/crates/desktop/target}/$target/release"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' crates/desktop/Cargo.toml | head -1)

mkdir -p "$out"
# download FILE URL SHA256: FILE is kept between builds, and checked every time.
download() {
    if [ ! -f "$1" ]; then
        curl -fsSL -o "$1.partial" "$2"
        mv "$1.partial" "$1"
    fi
    if ! echo "$3  $1" | shasum -a 256 -c - >/dev/null; then
        rm "$1"
        echo "$0: $2 is not the file that is expected" >&2
        exit 1
    fi
}
github=https://github.com
duckdb_file="$out/$duckdb_version-$duckdb"
download "$duckdb_file" "$github/duckdb/duckdb/releases/download/v$duckdb_version/$duckdb" \
    "$duckdb_sha256"
rclone_file="$out/$rclone.zip"
download "$rclone_file" "$github/rclone/rclone/releases/download/v$rclone_version/$rclone.zip" \
    "$rclone_sha256"
tippecanoe_file="$out/tippecanoe-$tippecanoe_version.tar.gz"
download "$tippecanoe_file" \
    "$github/felt/tippecanoe/archive/refs/tags/$tippecanoe_version.tar.gz" "$tippecanoe_sha256"

# Kept too, one for each version and kind of Mac.
tippecanoe="$out/tippecanoe-$tippecanoe_version-$arch"
if [ ! -f "$tippecanoe" ]; then
    source=$(mktemp -d)
    trap 'rm -rf "$source"' EXIT
    tar -xzf "$tippecanoe_file" -C "$source" --strip-components 1
    # MACOSX_DEPLOYMENT_TARGET is the app's. The log is shown if it fails.
    if ! make -C "$source" -j "$(sysctl -n hw.ncpu)" tippecanoe \
        CC="cc -arch $arch" CXX="c++ -arch $arch" >"$source/log" 2>&1; then
        tail -40 "$source/log" >&2
        exit 1
    fi
    # Its Makefile also looks for libraries in /usr/local, which other Macs
    # do not have.
    if otool -L "$source/tippecanoe" | tail -n +2 | grep -v '^[[:space:]]*/usr/lib/' >&2; then
        echo "$0: tippecanoe needs a library that is not part of macOS" >&2
        exit 1
    fi
    strip "$source/tippecanoe"
    cp "$source/tippecanoe" "$tippecanoe"
fi

app="$out/FHIR Pipes Studio.app"
zip="$out/FHIR-Pipes-Studio-$version-$arch.zip"
rm -rf "$app" "$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$window/fhir-pipes-studio" "$tools/fhir-pipes" "$tools/fhir-pipes-dhis2" "$tools/fhir-pipes-digit" "$app/Contents/MacOS/"
tar -xzf "$duckdb_file" -C "$app/Contents/MacOS" duckdb
unzip -q -j "$rclone_file" "$rclone/rclone" -d "$app/Contents/MacOS"
cp "$tippecanoe" "$app/Contents/MacOS/tippecanoe"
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
sign --identifier org.ohs-foundation.fhir-pipes.digit "$app/Contents/MacOS/fhir-pipes-digit"
sign --identifier org.ohs-foundation.fhir-pipes.rclone "$app/Contents/MacOS/rclone"
sign --identifier org.ohs-foundation.fhir-pipes.tippecanoe "$app/Contents/MacOS/tippecanoe"
sign "$app"
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/fhir-pipes" --version
"$app/Contents/MacOS/fhir-pipes" dhis2 --version
"$app/Contents/MacOS/fhir-pipes" digit --version
"$app/Contents/MacOS/duckdb" --version
"$app/Contents/MacOS/rclone" version | head -1
"$app/Contents/MacOS/tippecanoe" --version 2>&1

# ditto keeps the signatures and permissions, which zip can lose.
ditto -c -k --keepParent "$app" "$zip"
echo "$app"
echo "$zip"
