SELECT
  CAST(person_id AS BIGINT) AS person_id,
  CAST(death_date AS DATE) AS death_date,
  CAST(death_datetime AS TIMESTAMP) AS death_datetime,
  CAST(32817 AS INTEGER) AS death_type_concept_id,
  CAST(NULL AS INTEGER) AS cause_concept_id,
  CAST(NULL AS VARCHAR) AS cause_source_value,
  CAST(NULL AS INTEGER) AS cause_source_concept_id
FROM person
WHERE excluded IS NULL AND death_date IS NOT NULL
ORDER BY person_id
