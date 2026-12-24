SELECT
  CAST(person_id AS BIGINT) AS observation_period_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(first_date AS DATE) AS observation_period_start_date,
  CAST(last_date AS DATE) AS observation_period_end_date,
  CAST(32817 AS INTEGER) AS period_type_concept_id
FROM (
  SELECT person_id, min(first_date) AS first_date, max(last_date) AS last_date
  FROM (
    SELECT person_id, start_date AS first_date, end_date AS last_date FROM visit WHERE excluded IS NULL
    UNION ALL
    SELECT person_id, start_date, start_date FROM event WHERE excluded IS NULL
  )
  GROUP BY person_id
)
ORDER BY person_id
