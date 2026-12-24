SELECT
  CAST(event_id AS BIGINT) AS observation_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS observation_concept_id,
  CAST(start_date AS DATE) AS observation_date,
  CAST(start_datetime AS TIMESTAMP) AS observation_datetime,
  CAST(type_concept_id AS INTEGER) AS observation_type_concept_id,
  CAST(value_as_number AS DOUBLE) AS value_as_number,
  CAST(left(value_as_string, 60) AS VARCHAR) AS value_as_string,
  CAST(value_as_concept_id AS INTEGER) AS value_as_concept_id,
  CAST(NULL AS INTEGER) AS qualifier_concept_id,
  CAST(unit_concept_id AS INTEGER) AS unit_concept_id,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS observation_source_value,
  CAST(source_concept_id AS INTEGER) AS observation_source_concept_id,
  CAST(left(unit_source_value, 50) AS VARCHAR) AS unit_source_value,
  CAST(left(qualifier, 50) AS VARCHAR) AS qualifier_source_value,
  CAST(left(value_source_value, 50) AS VARCHAR) AS value_source_value,
  CAST(NULL AS BIGINT) AS observation_event_id,
  CAST(NULL AS INTEGER) AS obs_event_field_concept_id
FROM event
WHERE target = 'Observation' AND excluded IS NULL
ORDER BY person_id, event_id
