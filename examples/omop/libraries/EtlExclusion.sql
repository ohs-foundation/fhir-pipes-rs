SELECT 'Patient' AS resource_type, excluded AS reason, count(*) AS n FROM person WHERE excluded IS NOT NULL GROUP BY ALL
UNION ALL
SELECT 'Encounter', excluded, count(*) FROM visit WHERE excluded IS NOT NULL GROUP BY ALL
UNION ALL
SELECT CASE WHEN component_index IS NULL THEN resource_type ELSE 'Observation.component' END, excluded,
  count(DISTINCT (id, component_index))
FROM event WHERE excluded IS NOT NULL GROUP BY ALL
ORDER BY ALL
