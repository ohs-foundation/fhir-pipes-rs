SELECT
  CAST(event_id AS BIGINT) AS procedure_occurrence_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS procedure_concept_id,
  CAST(start_date AS DATE) AS procedure_date,
  CAST(start_datetime AS TIMESTAMP) AS procedure_datetime,
  CAST(end_date AS DATE) AS procedure_end_date,
  CAST(end_datetime AS TIMESTAMP) AS procedure_end_datetime,
  CAST(type_concept_id AS INTEGER) AS procedure_type_concept_id,
  CAST(NULL AS INTEGER) AS modifier_concept_id,
  CAST(NULL AS INTEGER) AS quantity,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS procedure_source_value,
  CAST(source_concept_id AS INTEGER) AS procedure_source_concept_id,
  CAST(NULL AS VARCHAR) AS modifier_source_value
FROM event
WHERE target = 'Procedure' AND excluded IS NULL
ORDER BY person_id, event_id
