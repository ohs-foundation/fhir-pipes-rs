# Reading a DIGIT server

`fhir-pipes digit` reads the campaigns, projects, products, boundaries and
facilities of a [DIGIT](https://docs.digit.org) health campaign server, and
writes them as records for `fhir-pipes import run`. The package
[examples/import/icr-digit](../examples/import/icr-digit) makes FHIR resources
of them. Nothing is written to DIGIT.

It was written from the source of DIGIT's services and is tested against a
made-up server. It has not been run on a real one yet.

It is a separate program, `fhir-pipes-digit`, which `fhir-pipes digit` runs
(see [connectors.md](connectors.md#running-a-connector-as-a-fhir-pipes-command)).
Put it in the folder of `fhir-pipes` or on the `PATH`. FHIR Pipes Studio has it
inside. To build it:
`cargo install --git https://github.com/ohs-foundation/fhir-pipes-rs --locked fhir-pipes-digit`.

```sh
export FHIR_PIPES_DIGIT_URL=https://digit.example.org
export FHIR_PIPES_DIGIT_TENANT=mz
export FHIR_PIPES_DIGIT_USER=reader
export FHIR_PIPES_DIGIT_PASSWORD=…

fhir-pipes digit check
fhir-pipes digit extract --out records
fhir-pipes import run --package examples/import/icr-digit --in records --out fhir \
  --param instance=example --param instanceTitle="Example DIGIT" --param idPrefix=example-
```

`digit check` only signs in. The options `--digit`, `--tenant` and
`--digit-user` give what the variables do. Use the variable for the password:
other users of the computer can see a program's options.

## What is read

| `--only` | Files | From |
|---|---|---|
| `campaigns` | `DIGITCampaign.ndjson` | Campaigns of the project factory |
| `projects` | `DIGITProject.ndjson` | Project search |
| `project-types` | `DIGITProjectType.ndjson` | The MDMS schema `HCM-PROJECT-TYPES.projectTypes` |
| `products` | `DIGITProduct.ndjson`, `DIGITProductVariant.ndjson` | Product and product variant search |
| `boundaries` | `DIGITBoundaryTree.ndjson` | Boundary relationships, a tree for each hierarchy |
| `facilities` | `DIGITFacility.ndjson` | Facility search |

Without `--only`, all of them are read. `--only` can be given more than once.

- DIGIT cannot list the projects of a tenant. The projects are those that the
  campaigns name, those that name a campaign, and all under them. A project
  made without a campaign is not found, and `--only projects` also needs an
  account that may read campaigns.
- DIGIT gives each role its own searches. When the account may not run one,
  the program stops and names it. Leave that part out with `--only`, or run
  once for each account with the same `--out`.
- Each file is replaced only when the new one is complete. The files that were
  finished before a failure stay.
- `--retries` and `--timeout` are for a slow server or connection.

Households, individuals, visits, referrals and stock are not read.
