SELECT
  CAST(event_id AS BIGINT) AS measurement_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS measurement_concept_id,
  CAST(start_date AS DATE) AS measurement_date,
  CAST(start_datetime AS TIMESTAMP) AS measurement_datetime,
  CAST(NULL AS VARCHAR) AS measurement_time,
  CAST(type_concept_id AS INTEGER) AS measurement_type_concept_id,
  CAST(operator_concept_id AS INTEGER) AS operator_concept_id,
  CAST(value_as_number AS DOUBLE) AS value_as_number,
  CAST(value_as_concept_id AS INTEGER) AS value_as_concept_id,
  CAST(unit_concept_id AS INTEGER) AS unit_concept_id,
  CAST(range_low AS DOUBLE) AS range_low,
  CAST(range_high AS DOUBLE) AS range_high,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS measurement_source_value,
  CAST(source_concept_id AS INTEGER) AS measurement_source_concept_id,
  CAST(left(unit_source_value, 50) AS VARCHAR) AS unit_source_value,
  CAST(unit_source_concept_id AS INTEGER) AS unit_source_concept_id,
  CAST(left(value_source_value, 50) AS VARCHAR) AS value_source_value,
  CAST(NULL AS BIGINT) AS measurement_event_id,
  CAST(NULL AS INTEGER) AS meas_event_field_concept_id
FROM event
WHERE target = 'Measurement' AND excluded IS NULL
ORDER BY person_id, event_id
