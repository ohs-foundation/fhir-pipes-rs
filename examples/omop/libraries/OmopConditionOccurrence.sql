SELECT
  CAST(event_id AS BIGINT) AS condition_occurrence_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS condition_concept_id,
  CAST(start_date AS DATE) AS condition_start_date,
  CAST(start_datetime AS TIMESTAMP) AS condition_start_datetime,
  CAST(end_date AS DATE) AS condition_end_date,
  CAST(end_datetime AS TIMESTAMP) AS condition_end_datetime,
  CAST(type_concept_id AS INTEGER) AS condition_type_concept_id,
  CAST(NULL AS INTEGER) AS condition_status_concept_id,
  CAST(NULL AS VARCHAR) AS stop_reason,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS condition_source_value,
  CAST(source_concept_id AS INTEGER) AS condition_source_concept_id,
  CAST(left(clinical_status, 50) AS VARCHAR) AS condition_status_source_value
FROM event
WHERE target = 'Condition' AND excluded IS NULL
ORDER BY person_id, event_id
