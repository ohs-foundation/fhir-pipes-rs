SELECT CAST(concept_id AS BIGINT) AS concept_id, concept_name,
  CASE WHEN domain_id = 'Meas Value Operator' THEN 'operator' ELSE 'type' END AS kind
FROM read_csv(getenv('OMOP_VOCABULARY') || '/CONCEPT.csv' || coalesce(getenv('OMOP_VOCABULARY_SUFFIX'), ''), delim = '\t', header = true, quote = '', all_varchar = true)
WHERE standard_concept = 'S' AND domain_id IN ('Type Concept', 'Meas Value Operator')
ORDER BY ALL
