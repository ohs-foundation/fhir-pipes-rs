# omop: FHIR to the OMOP Common Data Model

A package for `fhir-pipes refresh` (see [docs/refresh.md](../../docs/refresh.md))
that turns FHIR R4 resources into [OMOP CDM v5.4](https://ohdsi.github.io/CommonDataModel/cdm54.html)
tables. It follows the HL7 [FHIR to OMOP guide](https://build.fhir.org/ig/HL7/fhir-omop-ig/en/);
[what differs](#limits-and-departures-from-the-guide) is listed below.

It writes `person`, `observation_period`, `visit_occurrence`,
`condition_occurrence`, `drug_exposure`, `procedure_occurrence`,
`device_exposure`, `measurement`, `observation`, `death` and `cdm_source`.

You need the `duckdb` command and a copy of the OHDSI vocabularies. The
vocabularies are **not** in this repository: some are licensed, and OHDSI
gives them out from its own site, free of charge. Each user downloads their own.

## 1. Download the vocabularies

1. Open <https://athena.ohdsi.org>, register, and confirm your email address.
   Use a work address if you will ask for a licensed vocabulary.
2. Sign in and open **Download**. Some vocabularies are already ticked, and
   the ones OMOP cannot work without cannot be unticked. Leave those as they are.
3. Tick the vocabularies your data uses:

   | Your codes | Tick | FHIR system |
   |---|---|---|
   | ICD-10 (WHO) | `ICD10` | `http://hl7.org/fhir/sid/icd-10` |
   | SNOMED CT, with the Global Patient Set | `SNOMED` | `http://snomed.info/sct` |
   | LOINC | `LOINC` | `http://loinc.org` |
   | ATC | `ATC` | `http://www.whocc.no/atc` |
   | RxNorm | `RxNorm`, `RxNorm Extension` | `http://www.nlm.nih.gov/research/umls/rxnorm` |
   | CVX vaccines | `CVX` | `http://hl7.org/fhir/sid/cvx` |
   | ICD-10-CM (United States) | `ICD10CM` | `http://hl7.org/fhir/sid/icd-10-cm` |
   | CPT (United States) | `CPT4` | `http://www.ama-assn.org/go/cpt` |
   | Units | `UCUM` | `http://unitsofmeasure.org` |

   Always take `SNOMED`, `LOINC`, `RxNorm` and `RxNorm Extension`, even if
   your data does not use them: the other vocabularies map to them. `UCUM`
   came with our download without being listed; check `VOCABULARY.csv` for it. `CVX` is easy to
   miss: without it, vaccine codes stay unmapped.
   `ICD10` and `ICD10CM` are different code systems. WHO SMART Guidelines use
   `ICD10`.
4. Untick `CPT4` unless your data has CPT codes. It needs an extra step with
   a UMLS API key, and downloading it accepts the CPT licence.
5. If a vocabulary you need is marked as licensed, use the link beside it to
   send proof of your licence. OHDSI answers by email, usually within a week.
   You can download the others meanwhile.
6. Press **Download vocabularies**, name the bundle, and choose version 5.x.
   Athena emails a link when the zip is ready, which takes from minutes to a
   few hours. The link is also under **Download history**. With the
   vocabularies above the zip is about 1 GB, and 5 GB unzipped.
7. Unzip it outside this repository, or into `examples/omop/vocabulary/`,
   which Git ignores:

   ```sh
   mkdir -p examples/omop/vocabulary
   unzip ~/Downloads/vocabulary_download_v5_*.zip -d examples/omop/vocabulary
   ls examples/omop/vocabulary   # CONCEPT.csv, CONCEPT_RELATIONSHIP.csv, VOCABULARY.csv, …
   ```

To save space, compress the files with `zstd` or `gzip` and set
`OMOP_VOCABULARY_SUFFIX` to `.zst` or `.gz` as well: they are then read as
`CONCEPT.csv.zst` and so on.

Only those three files are read. They are tab-separated, whatever their name
says: do not open and save them in a spreadsheet. Do not commit them, or
publish them in any other way, without checking the licences. Download again to
update; `cdm_source` records the release each run used.

## 2. Run it

```sh
cd examples/omop
export OMOP_VOCABULARY="$PWD/vocabulary"   # the folder with CONCEPT.csv
export OMOP_CODE_MAPS="$PWD/code-maps"     # see the next section
fhir-pipes libraries build libraries --out out/libraries
fhir-pipes refresh --config fhir-pipes.toml
```

Set your server in [fhir-pipes.toml](fhir-pipes.toml), or read files instead
with `--input DIR`. The tables are written as Parquet under
`out/warehouse/parquet/`. To try it without a server or a vocabulary, use the
sample, whose vocabulary is invented:

```sh
OMOP_VOCABULARY="$PWD/tests/sample/vocabulary" OMOP_CODE_MAPS="$PWD/tests/sample/code-maps" \
  fhir-pipes refresh --config fhir-pipes.toml --input tests/sample/in
```

Then look at two tables before you trust the rest:

- `etl_unmapped`: the codes with no OMOP concept, the most used first. Their
  rows are written with concept 0 and the source code.
- `etl_exclusion`: how many resources have no row, and why.

If nearly every code is unmapped, the vocabulary it belongs to was not in the
download, or its FHIR system is not in
[libraries/CodeSystem.sql](libraries/CodeSystem.sql). Add a row there for
another code system, such as a national one that OHDSI has.

## 3. WHO SMART Guidelines and other local codes

SMART Guidelines record many items with codes of their own, which OHDSI does
not have. A code map takes such a code to ICD-10, SNOMED CT, LOINC or ATC,
and the vocabulary takes it from there. Every CSV in `OMOP_CODE_MAPS` is read.

From a guideline's ConceptMap:

```sh
fhir-pipes terminology conceptmap <ConceptMap URL> --package <package.tgz> \
  --out code-maps/guideline.csv
```

The data dictionary of a guideline (Web Annex A, a spreadsheet) is often the
better source. The HIV and immunization ones give ICD-10, LOINC and SNOMED GPS
codes for most data elements, each with its relationship. Copy the element id
to `source_code`, and each code to a row of its own.

Write the CSV by hand, or from such a spreadsheet, with the header of [code-maps/none.csv](code-maps/none.csv) (keep
that file: the folder must hold at least one). Fill in `source_system`,
`source_code`, `target_system`, `target_code` and `relationship`. Only
`equivalent` and `source-is-narrower-than-target` are used: a target more
specific than the record would add something nobody recorded. An `equivalent`
code is preferred to a wider one, whatever its code system. A code is taken
through one map, not a chain of them. A code's own OMOP concept, when it has
one, comes first.

Check the result with someone who knows the guideline. A wider code loses
detail: the HIV guideline's "syphilis counselling" becomes "infectious disease
counseling note". The source code is always kept beside the concept.

**ICD-11, ICHI and ICF** need a code map too. OHDSI's
[vocabulary build](https://github.com/OHDSI/Vocabulary-v5.0) had none of them
in December 2026. The ConceptMaps we looked at in the SMART Immunizations
guideline have ICD-11 as their target, so on their own they do not reach OMOP:
map the guideline's codes to ICD-10 or SNOMED CT instead.

## How it works

- `views/`: a ViewDefinition per resource type, a row per coding.
- `libraries/Etl*.sql`: `EtlCode` finds the concepts of the codes in the
  data, `EtlPerson` and `EtlVisit` give patients and encounters their ids, and
  `EtlEvent` picks one coding per event and the table it goes in.
- `libraries/Omop*.sql`: one per OMOP table, with the columns of the CDM.

The rules that matter most:

- **The concept decides the table**, not the resource type. A Condition coded
  "history of malaria" becomes an `observation`. One code can map to several
  concepts, and gets a row for each.
- **When an item has several codes**, one with a Standard concept wins, then
  SNOMED, LOINC, RxNorm and CVX before ICD-10, before ATC, before codes that
  need a code map, then the one the user selected.
- **Status**: planned, cancelled, not-done and entered-in-error records are
  left out and counted. So is anything with a modifier extension, since it
  can reverse the meaning. A provisional, differential or refuted diagnosis
  goes to `observation`, with that word in `qualifier_source_value`.
- **Dates** are the day written in the record, in its own time zone. The
  `*_datetime` columns are UTC, and empty when the record has no time. A month
  or a year alone becomes its first day.
- **Ids** are computed from the resource type and id, so they are the same on
  every run. They are 60-bit: OHDSI's table scripts say `integer`, so
  make the id columns `bigint` before loading. They are not anonymous: anyone
  with the FHIR id can compute them.

`etl_event`, `etl_person` and `etl_visit` link each OMOP id to its FHIR
resource. They, and the `fhir_*` tables, hold source identifiers and are not
part of the CDM. Keep them out of the schema you give to analysts. With
`[database]` set, `refresh` loads every table into one schema, so load the
CDM tables from the Parquet files if you need them apart.

## Limits and departures from the guide

- Not read: AllergyIntolerance, MedicationAdministration, MedicationDispense,
  DiagnosticReport, Specimen, contained Medications, and Condition stages.
- `location`, `care_site`, `provider`, `specimen`, `note` and the era tables
  are not written.
- Race and ethnicity are 0. FHIR has no standard element for them; the US Core
  extensions are not read.
- When two codes are equally good, the guide prefers the more specific one.
  Here the user-selected one, then the first, is used.
- `observation_period` runs from a person's first recorded event to the last.
  Set it from enrolment data if you have some.
- An inpatient visit still under way ends on the day of the run, so its row
  changes from day to day.
- An `observation` for a refuted diagnosis carries the diagnosis's concept. Check
  `qualifier_source_value` when you count.
- `cdm_source` describes the source in general words. Edit
  [libraries/OmopCdmSource.sql](libraries/OmopCdmSource.sql) for yours.

## Test

`cargo test --test all omop_example::` runs the package over `tests/sample/`. Its
vocabulary has invented names, codes and ids only.
