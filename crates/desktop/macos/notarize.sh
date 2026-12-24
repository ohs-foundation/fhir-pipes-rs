#!/bin/sh
# Has Apple notarise an app that bundle.sh signed with $CODESIGN_IDENTITY, and
# attaches the ticket, so that it opens on any Mac. README.md in this folder
# says how to set up the "fhir-pipes" keychain profile.
#
#   crates/desktop/macos/notarize.sh "path/to/FHIR Pipes Studio.app" path/to/FHIR-Pipes-Studio.zip
#
# The zip is what Apple gets; afterwards it is made again from the app with
# its ticket.
set -eu

if [ $# -ne 2 ]; then
    echo "usage: $0 APP ZIP" >&2
    exit 2
fi
app=$1
zip=$2
profile=${NOTARY_PROFILE:-fhir-pipes}

if ! codesign -dvv "$app" 2>&1 | grep -q '^Authority=Developer ID Application'; then
    echo "$app is not signed with a Developer ID; run bundle.sh with CODESIGN_IDENTITY set" >&2
    exit 1
fi
xcrun notarytool submit "$zip" --keychain-profile "$profile" --wait
xcrun stapler staple "$app"
spctl --assess --type execute --verbose "$app"
rm "$zip"
ditto -c -k --keepParent "$app" "$zip"
echo "$zip"
