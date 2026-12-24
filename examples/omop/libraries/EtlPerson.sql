SELECT id, CAST('0x' || left(md5('Patient/' || id), 15) AS BIGINT) AS person_id, gender, birth_text,
  TRY_CAST(left(birth_text, 10) || CASE length(birth_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS birth_date,
  TRY_CAST(left(deceased_text, 10) || CASE length(deceased_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS death_date,
  CASE WHEN length(deceased_text) > 10 THEN deceased_at AT TIME ZONE 'UTC' END AS death_datetime,
  CASE WHEN has_modifier THEN 'modifier extension'
       WHEN TRY_CAST(left(birth_text, 10) || CASE length(birth_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) IS NULL THEN 'no birth date' END AS excluded
FROM patient
ORDER BY id
