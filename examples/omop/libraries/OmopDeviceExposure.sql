SELECT
  CAST(event_id AS BIGINT) AS device_exposure_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS device_concept_id,
  CAST(start_date AS DATE) AS device_exposure_start_date,
  CAST(start_datetime AS TIMESTAMP) AS device_exposure_start_datetime,
  CAST(end_date AS DATE) AS device_exposure_end_date,
  CAST(end_datetime AS TIMESTAMP) AS device_exposure_end_datetime,
  CAST(type_concept_id AS INTEGER) AS device_type_concept_id,
  CAST(NULL AS VARCHAR) AS unique_device_id,
  CAST(NULL AS VARCHAR) AS production_id,
  CAST(NULL AS INTEGER) AS quantity,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS device_source_value,
  CAST(source_concept_id AS INTEGER) AS device_source_concept_id,
  CAST(NULL AS INTEGER) AS unit_concept_id,
  CAST(NULL AS VARCHAR) AS unit_source_value,
  CAST(NULL AS INTEGER) AS unit_source_concept_id
FROM event
WHERE target = 'Device' AND excluded IS NULL
ORDER BY person_id, event_id
