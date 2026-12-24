SELECT
  CAST(left('FHIR server', 255) AS VARCHAR) AS cdm_source_name,
  CAST(left('FHIR', 25) AS VARCHAR) AS cdm_source_abbreviation,
  CAST(left('Unknown', 255) AS VARCHAR) AS cdm_holder,
  CAST('FHIR R4 resources converted by fhir-pipes' AS VARCHAR) AS source_description,
  CAST(NULL AS VARCHAR) AS source_documentation_reference,
  CAST(left('fhir-pipes examples/omop, HL7 FHIR to OMOP guide 2.0.0', 255) AS VARCHAR) AS cdm_etl_reference,
  CAST(CAST(now() AT TIME ZONE 'UTC' AS DATE) AS DATE) AS source_release_date,
  CAST(CAST(now() AT TIME ZONE 'UTC' AS DATE) AS DATE) AS cdm_release_date,
  CAST(left('5.4', 10) AS VARCHAR) AS cdm_version,
  CAST(756265 AS INTEGER) AS cdm_version_concept_id,
  CAST(left(vocabulary_version, 20) AS VARCHAR) AS vocabulary_version
FROM read_csv(getenv('OMOP_VOCABULARY') || '/VOCABULARY.csv' || coalesce(getenv('OMOP_VOCABULARY_SUFFIX'), ''), delim = '\t', header = true, quote = '', all_varchar = true)
WHERE vocabulary_id = 'None'
