SELECT resource_type, system, code, any_value(display ORDER BY display) AS display, any_value(source_value ORDER BY source_value) AS source_value, count(*) AS n
FROM event
WHERE concept_id = 0 AND excluded IS NULL
GROUP BY resource_type, system, code, CASE WHEN code IS NULL THEN source_value END
ORDER BY n DESC, resource_type, system, code, source_value
