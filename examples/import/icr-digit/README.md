# icr-digit: DIGIT to the Integrated Campaign Registry

An import package for `fhir-pipes import` (see
[docs/import.md](../../../docs/import.md)) that turns records of DIGIT, the
health campaign platform, into resources of the Integrated Campaign Registry.
It was written in the ICR repository
([recodelabs/icr](https://github.com/recodelabs/icr), `tools/digit/package`)
as a port of the Python mapping there, `tools/digit/transform/transform.py`,
which the comments in the maps and the SQL refer to.

| From DIGIT | Resources |
|---|---|
| Boundaries | An admin unit Location each, under its parent |
| Facilities | A Location and an Organization each, in the boundary they are in |
| Projects | A CarePlan for each campaign and each of its cycles, and a Group for each target number |
| Project types | A PlanDefinition each, with an ActivityDefinition for each delivery of a product |

Households, individuals, visits, referrals and stock are not in it.
[digit-visits](../digit-visits) is a small example for visits.

## Records

The records are DIGIT's search results as its API returns them, one NDJSON
file for each type. A type whose file is missing has no records.

| File | From |
|---|---|
| `DIGITBoundaryTree.ndjson` | Boundary relationships, a tree for each hierarchy |
| `DIGITFacility.ndjson` | Facility search |
| `DIGITProduct.ndjson`, `DIGITProductVariant.ndjson` | Product and product variant search |
| `DIGITProjectType.ndjson` | The MDMS schema `HCM-PROJECT-TYPES.projectTypes` |
| `DIGITProject.ndjson` | Project search |
| `DIGITCampaign.ndjson` | Campaigns of the project factory |

Members that are null are read as absent, and members that the models do not
describe are left out (`[records]` in `import.toml`).

`fhir-pipes digit extract` writes them (see
[docs/digit.md](../../../docs/digit.md)).

```sh
fhir-pipes digit extract --digit https://digit.example.org --tenant mz --digit-user reader --out records
fhir-pipes import check --package examples/import/icr-digit --in records
fhir-pipes import run   --package examples/import/icr-digit --in records --out fhir \
  --param instance=example --param instanceTitle="Example DIGIT"
fhir-pipes import test  --package examples/import/icr-digit
```

The steps with a Library need the `duckdb` command.

## Parameters

| Name | Default | What it is |
|---|---|---|
| `instance` | `digit` | The server's short name: the code of the project tag, and part of every identifier system |
| `instanceTitle` | `DIGIT` | The server's name, the display of the project tag |
| `idPrefix` | `dgt-` | Put before the DIGIT id or code to give each resource its id. Give each server its own |
| `namePrefix` | `Digit_` | Put before the computer name of PlanDefinitions and ActivityDefinitions |
| `asOf` | empty | A campaign that ended before this time is `completed`. Empty: the time of the run |

## What to change for another DIGIT server

Three tables are in the SQL, because DIGIT has no standard codes for them:

- product type to kind, and product name to ATC or CVX code, in
  `libraries/DigitProductVariant.sql`;
- project type code to ICR campaign type, in `libraries/DigitProjectType.sql`.

A product that is not in them is written with DIGIT's own code only. A
project type that is not is a bed net campaign when its code names nets, and
otherwise mass drug administration.

## How it works

- The views read the record files directly (`[views] records = "allow"`), and
  the Libraries join them. The models whose names end in `Row` are the rows
  of a Library, which a map then turns into resources.
- A boundary's name is made from its code, because DIGIT keeps names in its
  localisation service.
- A facility's `partOf` is left out when its boundary is not in the records.
- An id longer than 64 characters stops the run.
- What was left out is in the run report: the rows of the Libraries
  `DigitFacilityLocalityNotExported`, `DigitTargetBoundaryNotExported`,
  `DigitTargetWithoutGeography` and `DigitCampaignNotImported`.

The test records are made up.
