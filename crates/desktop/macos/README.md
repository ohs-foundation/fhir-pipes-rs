# The Mac app

`bundle.sh` builds `FHIR Pipes Studio.app` and a zip of it in
`crates/desktop/target/macos`:

```sh
crates/desktop/macos/bundle.sh
open "crates/desktop/target/macos/FHIR Pipes Studio.app"
```

It is built for the Mac it runs on. `--target x86_64-apple-darwin` or
`--target aarch64-apple-darwin` builds for the other kind, once
`rustup target add` has installed that target.

The app holds `fhir-pipes`, `fhir-pipes-dhis2`, `fhir-pipes-digit`, `duckdb`,
`rclone` (uploads to a bucket) and `tippecanoe` (map tiles) in `Contents/MacOS`, so
nothing else has to be installed. Its version is the one
in `crates/desktop/Cargo.toml`.

`duckdb` is DuckDB's own build, from its GitHub release. `bundle.sh` names the
version and its checksums, and downloads it once. It keeps DuckDB's signature,
which allows it to load extensions such as `spatial`; signed again without
that entitlement it could not.

`rclone` is also its makers' own build, checked the same way. It is built for a
newer macOS than the app's oldest (`vtool -show-build` tells which), so on an
old one the upload may not work. `tippecanoe` has
no builds to download, so `bundle.sh` builds it from its source and keeps the
result for the next time. Both are signed with the app. The licences of all
three are in [licenses](licenses). A new version of `tippecanoe` can have
parts from other projects, whose licences go in its file.

`icon.swift` draws `AppIcon.icns`. After changing it:

```sh
cd crates/desktop/macos && swift icon.swift AppIcon.icns
```

## Signing and notarising

Without a certificate the app is signed for the Mac that built it. Another
Mac, or the same one after a download, refuses to open it until the person
allows it in System Settings > Privacy & Security.

To macOS, each build without a certificate is a different app. After a rebuild it
may ask for the login password before the app can read a saved password or
token, once for each one. "Always Allow" lasts until the next rebuild.

To give it to other people, sign it with a Developer ID and have Apple
notarise it. This needs a membership of the Apple Developer Program.

Once:

1. Make a "Developer ID Application" certificate at
   https://developer.apple.com/account/resources/certificates and open it, so
   that it is in the login keychain. `security find-identity -v -p codesigning`
   then lists it, with a name such as
   `Developer ID Application: Example Org (AB12CD34EF)`.
2. Make an app-specific password at https://account.apple.com, under Sign-In
   and Security.
3. Save both under the name the script uses. It asks for the password:

   ```sh
   xcrun notarytool store-credentials fhir-pipes --apple-id YOU@EXAMPLE.ORG --team-id AB12CD34EF
   ```

For each version:

```sh
export CODESIGN_IDENTITY='Developer ID Application: Example Org (AB12CD34EF)'
crates/desktop/macos/bundle.sh
cd crates/desktop/target/macos
../../macos/notarize.sh "FHIR Pipes Studio.app" FHIR-Pipes-Studio-*.zip
```

The last line it prints is the zip to give out. Keep the bundle identifier,
`org.ohs-foundation.fhir-pipes`, and the certificate the same between
versions: the Keychain then lets a new version read the saved credentials
without asking.

CI builds the app but does not sign it for other Macs, because the repository
has no certificate.
