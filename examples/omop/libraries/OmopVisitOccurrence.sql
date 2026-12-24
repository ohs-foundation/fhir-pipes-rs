SELECT
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(CASE WHEN class IN ('IMP', 'ACUTE', 'NONAC') THEN 9201 WHEN class = 'AMB' THEN 9202 WHEN class = 'EMER' THEN 9203 WHEN class = 'HH' THEN 581476 ELSE 0 END AS INTEGER) AS visit_concept_id,
  CAST(start_date AS DATE) AS visit_start_date,
  CAST(start_datetime AS TIMESTAMP) AS visit_start_datetime,
  CAST(end_date AS DATE) AS visit_end_date,
  CAST(end_datetime AS TIMESTAMP) AS visit_end_datetime,
  CAST(CASE WHEN still_patient THEN 32220 ELSE 32817 END AS INTEGER) AS visit_type_concept_id,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(NULL AS BIGINT) AS care_site_id,
  CAST(left(class, 50) AS VARCHAR) AS visit_source_value,
  CAST(0 AS INTEGER) AS visit_source_concept_id,
  CAST(NULL AS INTEGER) AS admitted_from_concept_id,
  CAST(NULL AS VARCHAR) AS admitted_from_source_value,
  CAST(NULL AS INTEGER) AS discharged_to_concept_id,
  CAST(NULL AS VARCHAR) AS discharged_to_source_value,
  CAST(NULL AS BIGINT) AS preceding_visit_occurrence_id
FROM visit
WHERE excluded IS NULL
ORDER BY person_id, visit_occurrence_id
