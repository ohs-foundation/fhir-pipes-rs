# Servers

fhir-pipes reads any FHIR R4 server through its API: paged searches with
`_lastUpdated` and `Bundle.link`, and the Bulk Data `$export` with
`--bulk` (in HAPI, `hapi.fhir.bulk_export_enabled=true`). Tested: HAPI FHIR, Medplum,
Aidbox and the Google Cloud Healthcare API.

## Connecting to a server

`--server` is the FHIR base URL. It cannot carry a user name or password; use
the options below. FHIR request credentials stay on the `--server` origin, except that authenticated bulk output URLs supplied by the server are also sent them.

| Auth | Flags | Environment variables |
|---|---|---|
| Bearer token | `--token` | `FHIR_PIPES_TOKEN` |
| OAuth client credentials | `--client-id`, `--client-secret`, `--token-url`, `--token-auth post\|basic`, `--scope` | `FHIR_PIPES_CLIENT_ID`, `FHIR_PIPES_CLIENT_SECRET`, `FHIR_PIPES_TOKEN_URL`, `FHIR_PIPES_TOKEN_AUTH`, `FHIR_PIPES_SCOPE` |
| OAuth client credentials with a private key (SMART Backend Services) | `--client-id`, `--client-key`, `--client-key-id`, `--token-url`, `--scope` | `FHIR_PIPES_CLIENT_ID`, `FHIR_PIPES_CLIENT_KEY`, `FHIR_PIPES_CLIENT_KEY_ID`, `FHIR_PIPES_TOKEN_URL`, `FHIR_PIPES_SCOPE` |
| Username and password (HTTP Basic) | `--username`, `--password` | `FHIR_PIPES_USERNAME`, `FHIR_PIPES_PASSWORD` |
| Google Application Default Credentials | `--google-auth` | `FHIR_PIPES_GOOGLE_AUTH=1` |

- A fixed token is not renewed: a longer run fails with a 401. Basic auth needs HTTPS.
- Client credentials are renewed a minute before expiry. `--token-auth post`
  (default) sends the client in the form body; `basic` in a Basic header.
  `--scope` adds a `scope`, such as `system/*.read`.
- A client key replaces the client secret: fhir-pipes signs a new assertion
  for each token request (`private_key_jwt`, RFC 7523), as SMART Backend
  Services clients do.
  - `--client-key` is a PEM private key file: RSA (PKCS #8 or #1, signed
    with RS384), or EC P-384 or P-256 (PKCS #8, ES384 or ES256). Convert an
    `EC PRIVATE KEY` file with
    `openssl pkcs8 -topk8 -nocrypt -in key.pem -out key-pkcs8.pem`.
  - `--client-key-id` is the key's id (`kid`), as registered with the
    token endpoint.
  - The assertion's `iss` and `sub` are the client id and its `aud` is the
    token URL. It is valid for five minutes.
  - A SMART server usually wants a `--scope`, such as `system/*.rs`.
  - Make a key and the public key to register with:
    ```sh
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-384 -out client.pem
    openssl pkey -in client.pem -pubout -out client.pub.pem
    ```
- `refresh` reads the client secret and password only from the
  environment. Its client key comes from `FHIR_PIPES_CLIENT_KEY` and
  `FHIR_PIPES_CLIENT_KEY_ID`, or from `server.client_key` (relative to the
  config file) and `server.client_key_id`.

`check` tests a connection without downloading anything. It prints what the
server is, then asks for one resource of each `--type` (default `Patient`)
with the same options as `export`. It exits with 1 if the server cannot be
reached, or refuses the credentials or the type:

```sh
fhir-pipes check --server https://fhir.example.org/fhir --type Patient --type Encounter
```

With `--list-types` it lists the resource types the server says can be
searched, with how many resources of each it has. A type the server gives no
count for says `no count`. `--json` writes the list as JSON, one object per
line: first the server and all its types, then each type with its count
(`null` for none) as it arrives.

With `--hapi-db` in place of `--server`, `check` tests the database that
`export --hapi-db` reads: that it can be reached, has the tables, and lets
this user read them. `--list-types` then counts the resources in it.

`--server-kind` (in `refresh` also `FHIR_PIPES_SERVER_KIND` or `server.kind`)
adds the search parameters some servers need:

| Kind | What changes |
|---|---|
| `generic` (default), `hapi` | Nothing. |
| `medplum` | Pages ask for `_sort=_lastUpdated`; large types are split into `_lastUpdated` windows. With `--bulk`, `Binary/<id>` output files are read from the FHIR base with the token. |
| `aidbox` | Pages ask for `_total=none`; types over 50,000 resources are split into `_lastUpdated` windows. |

A next link to another origin stops the run; behind a proxy, HAPI needs
`X-Forwarded-Host` and `X-Forwarded-Proto`. Files `export` and `extract` write
are mode 0600 on Unix, since they can hold patient data.

## HAPI FHIR

Use `generic` or `hapi`. HAPI does not list deletions in a bulk export, so a
type whose count differs after an incremental export is exported again in full.
`--hapi-db` reads HAPI's database directly (HAPI only).

With `--bulk --group`, HAPI (8.12) finds a type's resources by one of its
compartment parameters only. An Observation that a member of the group
performed on someone else is left out, which `--group` without `--bulk`
includes.

## Google Cloud Healthcare API

Use `generic` and `--google-auth`. `--server` is the store URL or the store
path `projects/<p>/locations/<l>/datasets/<d>/fhirStores/<s>`.

Credentials are found in Google's usual order: the key file named by
`GOOGLE_APPLICATION_CREDENTIALS`, then gcloud's application default credentials,
then the metadata server on Compute Engine, Cloud Run and GKE. The account needs
`roles/healthcare.fhirResourceReader` to read and
`roles/healthcare.fhirResourceEditor` to write (`load`, `sync`).

```sh
export GOOGLE_APPLICATION_CREDENTIALS=$HOME/keys/fhir-reader.json
fhir-pipes export --google-auth \
  --server projects/my-project/locations/us-central1/datasets/health/fhirStores/main \
  --type Patient --type Observation --out raw/
```

## Medplum

The FHIR base is `https://api.medplum.com/fhir/R4`, or `<server>/fhir/R4` when
self-hosted. Use `--server-kind medplum`.

- Create a ClientApplication whose AccessPolicy allows reading each exported
  type (and `AsyncJob` and `Binary` for `--bulk`). Use its id and secret as
  client credentials with `--token-url <server>/oauth2/token`.
- Medplum estimates counts from 1,000,000 resources, so the count check after an
  incremental search is skipped with a warning.
- `$export` of a Group works, but not of single patients: `--bulk --patient` is
  refused. Medplum does not support `_until`, and the run fails if it was
  ignored. Search does both.

## Aidbox

The FHIR base is `<aidbox>/fhir`. Use `--server-kind aidbox`.

- Create a Client with a secret and the `basic` grant type, and an AccessPolicy
  that lets it read. Pass the id and secret as `--username` and `--password`.
  For the client-credentials grant instead, use `--token-url <aidbox>/auth/token`
  and `--token-auth basic`.
- `$export` needs a storage provider: set `BOX_FHIR_BULK_STORAGE_PROVIDER` to
  `gcp`, `aws` or `azure` with the matching account resource.

## Tests against real servers

`cargo test --test all export_servers::` runs the fakes, and a real server when
`FHIR_PIPES_TEST_MEDPLUM_URL` (with `..._CLIENT_ID`, `..._CLIENT_SECRET`) or
`FHIR_PIPES_TEST_AIDBOX_URL` (with `..._USERNAME`, `..._PASSWORD`,
optionally `..._BULK=1`) is set. `FHIR_PIPES_TEST_MEDPLUM_TYPES` and `FHIR_PIPES_TEST_AIDBOX_TYPES`
name the types downloaded (default `Patient`).
