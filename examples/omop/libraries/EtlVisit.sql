WITH e AS (
  SELECT *, TRY_CAST(left(start_text, 10) || CASE length(start_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS start_date, TRY_CAST(left(end_text, 10) || CASE length(end_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS end_date,
    status IN ('arrived', 'triaged', 'in-progress') AS under_way,
    class IN ('IMP', 'ACUTE', 'NONAC') AS inpatient
  FROM encounter
)
SELECT e.id, CAST('0x' || left(md5('Encounter/' || e.id), 15) AS BIGINT) AS visit_occurrence_id, p.person_id, e.class,
  e.start_date, CASE WHEN length(e.start_text) > 10 THEN e.start_at AT TIME ZONE 'UTC' END AS start_datetime,
  -- An inpatient visit under way ends, so far, today; any other visit with
  -- no end ends the day it starts.
  CASE WHEN e.end_date IS NOT NULL THEN e.end_date
       WHEN e.under_way AND e.inpatient THEN greatest(e.start_date, CAST(now() AT TIME ZONE 'UTC' AS DATE))
       ELSE e.start_date END AS end_date,
  CASE WHEN length(e.end_text) > 10 THEN e.end_at AT TIME ZONE 'UTC' END AS end_datetime,
  coalesce(e.under_way AND e.inpatient AND e.end_date IS NULL, false) AS still_patient,
  CASE WHEN e.has_modifier THEN 'modifier extension'
       WHEN e.status IS NULL OR NOT (e.status = 'finished' OR e.under_way) THEN 'status ' || coalesce(e.status, 'missing')
       WHEN e.start_date IS NULL THEN 'no date'
       WHEN p.id IS NULL THEN 'patient not found'
       WHEN p.excluded IS NOT NULL THEN 'patient has no person row' END AS excluded
FROM e LEFT JOIN person AS p ON p.id = e.patient_id
ORDER BY e.id
