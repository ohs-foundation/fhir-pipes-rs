SELECT
  CAST(person_id AS BIGINT) AS person_id,
  CAST(CASE gender WHEN 'male' THEN 8507 WHEN 'female' THEN 8532 ELSE 0 END AS INTEGER) AS gender_concept_id,
  CAST(year(birth_date) AS INTEGER) AS year_of_birth,
  CAST(CASE WHEN length(birth_text) >= 7 THEN month(birth_date) END AS INTEGER) AS month_of_birth,
  CAST(CASE WHEN length(birth_text) >= 10 THEN day(birth_date) END AS INTEGER) AS day_of_birth,
  CAST(NULL AS TIMESTAMP) AS birth_datetime,
  CAST(0 AS INTEGER) AS race_concept_id,
  CAST(0 AS INTEGER) AS ethnicity_concept_id,
  CAST(NULL AS BIGINT) AS location_id,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(NULL AS BIGINT) AS care_site_id,
  CAST(NULL AS VARCHAR) AS person_source_value,
  CAST(left(gender, 50) AS VARCHAR) AS gender_source_value,
  CAST(0 AS INTEGER) AS gender_source_concept_id,
  CAST(NULL AS VARCHAR) AS race_source_value,
  CAST(NULL AS INTEGER) AS race_source_concept_id,
  CAST(NULL AS VARCHAR) AS ethnicity_source_value,
  CAST(NULL AS INTEGER) AS ethnicity_source_concept_id
FROM person
WHERE excluded IS NULL
ORDER BY person_id
