#!/bin/sh
# Builds "FHIR Pipes.app", with fhir-pipes and fhir-pipes-dhis2 inside it, and
# a zip of it, in crates/desktop/target/macos (or --out DIR).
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
case "$target" in
    aarch64-apple-darwin) arch=arm64 ;;
    x86_64-apple-darwin) arch=x86_64 ;;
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
app="$out/FHIR Pipes.app"
zip="$out/FHIR-Pipes-$version-$arch.zip"
rm -rf "$app" "$zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$window/fhir-pipes-desktop" "$tools/fhir-pipes" "$tools/fhir-pipes-dhis2" "$app/Contents/MacOS/"
cp "$here/AppIcon.icns" "$root/LICENSE" "$app/Contents/Resources/"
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
sign --identifier org.ohs-foundation.fhir-pipes.cli "$app/Contents/MacOS/fhir-pipes"
sign --identifier org.ohs-foundation.fhir-pipes.dhis2 "$app/Contents/MacOS/fhir-pipes-dhis2"
sign "$app"
codesign --verify --deep --strict "$app"
"$app/Contents/MacOS/fhir-pipes" --version
"$app/Contents/MacOS/fhir-pipes" dhis2 --version

# ditto keeps the signatures and permissions, which zip can lose.
ditto -c -k --keepParent "$app" "$zip"
echo "$app"
echo "$zip"
