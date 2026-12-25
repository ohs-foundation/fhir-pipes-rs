# FHIR Pipes Studio

FHIR Pipes Studio is the desktop app for the Mac. It exports resources from a FHIR server, turns them into tables, and runs SQL over them. It runs the same `fhir-pipes` program that you can use on the command line.

The app is a prototype and is not in the releases yet. To build it, see [crates/desktop/macos](../crates/desktop/macos/README.md).

## Try it with sample data

The app opens on **Start** when nothing is set up yet. Click **Try sample data**. No server or network is needed.

![The Start page, with "Add server…", "Open files…" and "Try sample data"](images/desktop-start.png)

The sample is 60 invented patients of a clinic, with their visits, conditions, measurements, medications and vaccinations. The app makes tables from it, then opens and runs a query: the patients with each condition, and their average systolic blood pressure.

![A query over the sample data, with its five rows below it](images/desktop-query.png)

Things to try next:

- Click a table or column on the left to put its name in the query. **Run**, or ⌘↩, runs it again.
- Open **Views**, then **Conditions**, to see how a table is made from resources.
- Open **Start** and click **Make tables…** to save the tables as CSV or Parquet files.

To remove the sample, click **Remove** on the Start page. This also deletes tables that were saved in its folder. If you changed its query, the query stays.

## Use your own data

### From a FHIR server

1. On Start, click **Add server…**. Choose the type, enter the address and how to sign in, and click **Test connection**. Passwords and tokens are kept in the macOS Keychain.
2. The Exports page opens. Choose the resource types and an output folder, and click **Start export**.
3. When it has finished, click **Make tables…** or **Convert to OMOP…**, or open Views or Queries, which list the export.

![The Exports page](images/desktop-export.png)

"Only what changed since the last export" gets less from the server the next time. "Only some dates, patients or a group" limits an export. "Use a bulk export" asks the server for a Bulk Data `$export`: it writes files with the resources, and the app downloads those instead of searching. The server must be set up for it, and the page says what each type of server needs. With Medplum, a bulk export cannot be limited to patients or by "Updated before". **Save as job…** keeps the choices, to run them again from Jobs.

### From files

Click **Open files…** on Start and choose NDJSON files, Bundles or JSON resources, or folders of them. The app copies them, sorted by resource type, into the folder you choose. That folder then works like an export.

### From DHIS2

Open **External sources** and add your DHIS2 server. Its org units, indicators and values are imported as FHIR resources. See [dhis2.md](dhis2.md) for what they become.

### From DIGIT

In **External sources**, choose **Add source…**, then **DIGIT server**. Enter the address, the tenant and an account that can read, and click **Test connection**. Choose what to import: campaigns, projects and their targets, project types, products, boundaries or facilities. They become FHIR resources with the included conversion for DIGIT. See [digit.md](digit.md) for what is read. This has not been tried on a real DIGIT server yet.

### From files of another system

In **External sources**, choose **Add source…**, then **Other system**, and give it a name. Choose the conversion, the folder with the system's records, and where the FHIR files go. The folder has one NDJSON file for each type of record, and the page lists the names the conversion reads.

### From files of boundaries and facilities

In **External sources**, choose **Add source…**, then **Boundaries and sites**, to make Locations of a country's administrative units, and of its facilities, settlements or schools.

1. Choose the boundaries: a GeoJSON file in WGS 84 with one feature for each unit of the lowest level, and the names of the units above it as properties. Files from OCHA, GADM and GRID3 are like this.
2. Enter the country and its code. The code is the start of every unit's id.
3. Check the levels. They are suggested from the names of the properties.
4. To add sites, choose a CSV file with their coordinates and the names of the units they are in. The columns are suggested, and each site needs an id that stays the same.
5. Choose the output folder and click **Import**.

A site whose unit is not found under the name in the file is put in the lowest unit that is, and the page says how many there were. Without a profile of your own, the resources get the codes and profiles of the Integrated Campaign Registry; [profiles.md](profiles.md) describes the file, and [locations.md](locations.md) has the two commands that the page runs.

### Change how records become FHIR

**Conversions** lists the ones that are included, with every file they are made of: maps, code tables, SQL and tests. To change one, open it and click **Edit a copy**. **Check** looks for mistakes, and **Run tests** converts the test records and compares the results with the expected ones. Then choose your copy on the external source's page. **Add folder…** lists a conversion that you have on this Mac. The conversions of a guide that you linked under **Views** are listed too, with the guide's name; [import.md](import.md#what-a-guides-author-includes) says what the guide must have. [import.md](import.md) describes the files.

## Copy to another server

**Copy to a server** sends an export to a second FHIR server. The resources are sent as they are and keep their ids. After an export, **Copy to a server…** on the Exports page opens it with that export.

1. Choose the export, the server to copy to, and the resource types.
2. Click **Preview**. It counts what would be sent and sends nothing.
3. Click the button that says how many resources go to which server, such as "Send 1,078 resources to Test server".

![The Copy to a server page after a preview, with the resources of each type that would be sent](images/desktop-copy.png)

A resource on that server with the same type and id is replaced. The next copy sends only what changed.

Nothing is deleted unless you turn on "Delete from the server what was copied before and is gone from the export". The preview then counts the resources to delete. If more than 20% of a type is gone, none of that type is deleted, because the export may be incomplete.

See [sync.md](sync.md) for how the copy works and what the other server must allow.

## Views

A view says which fields of a resource become the columns of a table. It is a SQL on FHIR ViewDefinition, described in [views.md](views.md). The app comes with 13. **Edit a copy** makes one your own, and **New view** starts from nothing.

![The Conditions view, with its columns and the rows it makes from the sample data](images/desktop-view.png)

The rows below the columns are made from the data chosen at "Try on", and change as you edit. Click a row to see the resource it came from.

**SQL** shows the view as one query for DuckDB or PostgreSQL, to copy into another program. It reads tables of FHIR resources as JSON, one for each resource type. [views.md](views.md) has their layout.

### Views of an implementation guide

A FHIR implementation guide can publish views. On the Views page, choose **Link a guide** and enter the address of the guide's site, such as `https://icr.healthcampaigns.org`. You can also enter the address of its `package.tgz`, a package of the FHIR registry as `name#version`, or choose a package file.

Its views are listed under the guide's name and can be used like the others: open one to see its rows, or make tables from it. **Edit a copy** makes one your own. Your copy is then used in place of the guide's, and a newer version of the guide does not change it.

**Get newest** fetches the guide again and says which views were added, changed or removed. The app does not do this by itself.

A guide's author publishes a view as a ViewDefinition, or as a Binary resource that has one, which is what SUSHI and the IG Publisher write.

## Tables

The Tables page saves the tables of an export as files. Choose the export's folder, an output folder and CSV or Parquet, and click **Create tables**. When it has finished, the page says which folder they are in, and **Show in Finder** opens it.

To save one table, click **Save as…** beside it, choose CSV or Parquet, and choose a name and folder. **Preview** shows the table's first rows. **Save as…** in a preview saves the whole table, not only those rows.

## Queries

A query is SQL over the tables of your views. At "Tables from", choose an export or a warehouse. **Save** keeps the query, and **Export rows…** writes its rows as CSV.

### Value sets and concept maps

**Codes…** lists the value sets and concept maps of the implementation guides that you linked on the Views page. **Add** makes one a table that every query can join, whichever export or warehouse its other tables are from:

```sql
SELECT t.display AS campaign_type, count(*) AS campaigns
FROM icr_campaign_calendar c
LEFT JOIN icr_campaign_type_vs t ON t.code = c.campaign_type
GROUP BY ALL
```

[terminology.md](terminology.md) lists the columns. When a guide does not have all the codes itself, the app also reads the HL7 terminology and FHIR core packages that the guide builds on, and downloads them the first time. Some value sets need codes that no package has, such as those of SNOMED CT, LOINC or ATC; the app then says which code system is missing and makes no table.

A saved query that reads such a table can also be kept in a warehouse. After you get a newer version of a guide, **Update** makes the table again from it.

Queries and OMOP use [DuckDB](https://duckdb.org), which is inside the app.

## Warehouses

A warehouse is a folder of Parquet tables that is kept up to date from a server or from files. **Refresh** gets what changed and updates the tables. It can also load them into PostgreSQL: all tables or only some, and replacing them each time or writing only what changed. "Use a bulk export" works as on the Exports page.

A warehouse can also keep the results of saved queries. Choose them under "Results of saved queries" when you add or edit it. Each refresh then runs them and stores each result as a table: a query called `ReadingsByGender` becomes the table `readings_by_gender`. Choosing a query also chooses the tables it reads. To use the results in another query, choose the warehouse at "Tables from" on the Queries page.

A table or query that you leave out later is not updated any more, but its files stay in the `parquet` folder of the warehouse until you delete them.

### Using the settings and Libraries of an existing warehouse

If you already have a `fhir-pipes.toml`, such as the one behind a dashboard, the app can make the same tables. Choose the file under "Settings of another warehouse". The app then uses:

- its table names, such as `coverage` for the view `IcrCoverage`
- the column that splits the tables, such as `country`, and the rules that find its value
- its profile, which adds columns to the table of locations ([profiles.md](profiles.md)). You can also choose a profile on its own.
- its folders of Libraries
- the countries it makes map tiles for
- the bucket and folder it uploads to, and the files it leaves out of the upload. Enter the service and the access key yourself; nothing is uploaded before you have seen a preview and clicked **Upload to …**

Its server, folder and views are not used, and the form names the other parts that are not, such as hooks. The file is read again at each refresh.

A folder of [Libraries](libraries.md) can also be added by itself, under "Libraries". The app chooses the tables that they read. If they read a view that is not in the app, link the implementation guide that has it. Use only folders you trust: their SQL can read the files on your Mac.

### Map tiles

A warehouse with the table of locations can also have map tiles of them, for web maps. Turn on "Also make map tiles of them" in its form, under the locations, and enter the countries, or leave the field empty for all of them. Each refresh then makes these [PMTiles](https://docs.protomaps.com/pmtiles/) files in the warehouse's folder `tiles`, as far as the locations have places for them:

- `admin.pmtiles`: administrative units with a boundary;
- `facilities.pmtiles` and `settlements.pmtiles`: facilities and settlements with a position;
- `catchments.pmtiles`: catchment areas.

They follow the codes in `Location.type`: `admin-unit`, `facility`, `settlement`, `facility-catchment` and `settlement-catchment`. A profile adds its columns to the tiles and names the layers of the boundaries. The first time, DuckDB downloads its extension for maps, which needs the internet. If you turn the tiles off, the ones made earlier stay in the folder.

### Upload to an S3 or R2 bucket

A warehouse can be uploaded to a bucket on Amazon S3, Cloudflare R2 or another S3-compatible service, for example for dashboards that read their data from there. The app uses [rclone](https://rclone.org) for this, which comes with it.

1. In the warehouse's form, turn on "Also upload to an S3 or R2 bucket". Choose what to upload, and enter the bucket, a folder in it if you want one, and an access key. The secret key is kept in the macOS Keychain.
2. In the list of warehouses, click **Preview upload**. It says how many files would be sent and which ones in the bucket would be deleted, and changes nothing.
3. Click **Upload to …**. From then on, each refresh ends with an upload.

The tables can hold patients' data, so use a private bucket for them. For a public bucket, choose "Only Location files and map tiles". One warehouse has one upload.

An upload sends the folders `parquet`, `tiles` and `views` and the list of tables, and replaces files with the same names. It deletes a file in the bucket only if this warehouse uploaded it earlier and no longer has it. Everything else in the bucket is left there, and the app names the tables it finds that it did not upload.

If the bucket has files of a table that this warehouse also makes, for example from an earlier warehouse or another tool, both would be read there as one table. The app then uploads nothing and names those tables. Choose another folder in the bucket, or delete those files there. The same check is made for the upload after each refresh; the refresh itself is still done. If you change the bucket, its folder or what to upload, the next upload needs a preview again.

## OMOP

The OMOP page converts an export to [OMOP CDM v5.4](https://ohdsi.github.io/CommonDataModel/cdm54.html) tables. It shows the rows of each table, the codes that have no OMOP concept, and what was left out.

A conversion needs a vocabulary: the standard concepts that codes are converted to. It is not part of the app, because parts of it are licensed. Click **Load a vocabulary…** on the OMOP page.

1. Open [athena.ohdsi.org](https://athena.ohdsi.org), the usual source, and sign in with an account of your own. It is free of charge.
2. Choose Download. Take SNOMED, LOINC, RxNorm and RxNorm Extension, and the others your data uses, such as ICD10, or CVX for vaccines. Leave out CPT4 unless your data has its codes: it needs an extra step, which the app explains.
3. When Athena's email says that the zip is ready, download it. In the app, choose the zip and click **Load**. The zip is not needed afterwards.

Any other zip or folder in the OMOP format works too, such as one your organisation shares. It must have `CONCEPT.csv`, `CONCEPT_RELATIONSHIP.csv` and `VOCABULARY.csv`, separated by tabs.

![The Vocabulary page, with the vocabularies that are loaded, and CVX, which is not](images/desktop-vocabulary.png)

The page lists what was loaded. Codes of a vocabulary that is not loaded are kept, but get no concept.

## Light and dark

The app is light or dark as your Mac is, and changes with it. To keep it one or the other, choose **Light** or **Dark** under Appearance in Settings.

## Where things are kept

Settings, saved queries, your own views, linked guides, the sample data and the OMOP vocabulary are in `~/Library/Application Support/FHIR Pipes`. Exports and tables are in the folders you choose. They can hold patient data, so choose folders that only you can read.

[crates/desktop](../crates/desktop/README.md) has the details of each page.

## The sample's codes

The conditions have ICD-10-CM codes, the medications RxNorm, the vaccinations CVX and the measurements LOINC. Every resource has the tag `HTEST`, for test data.

This material contains content from LOINC (<http://loinc.org>). LOINC is copyright © Regenstrief Institute, Inc. and the Logical Observation Identifiers Names and Codes (LOINC) Committee and is available at no cost under the license at <http://loinc.org/license>. LOINC® is a registered United States trademark of Regenstrief Institute, Inc.
