WITH used AS (
  SELECT system, code FROM condition
  UNION
  SELECT system, code FROM observation
  UNION
  SELECT system, code FROM component
  UNION
  SELECT system, code FROM value
  UNION
  SELECT system, code FROM component_value
  UNION
  SELECT system, code FROM procedure
  UNION
  SELECT system, code FROM medication_statement
  UNION
  SELECT system, code FROM medication_request
  UNION
  SELECT system, code FROM medication
  UNION
  SELECT system, code FROM immunization
  UNION
  SELECT value_unit_system, value_unit_code FROM observation
  UNION
  SELECT value_unit_system, value_unit_code FROM component
), code_map AS (
  -- Tables written by `fhir-pipes terminology conceptmap`. A target narrower
  -- than the source would say more than the record does, so it is not used.
  SELECT DISTINCT source_system, source_code, target_system, target_code
  FROM read_csv(getenv('OMOP_CODE_MAPS') || '/*.csv', header = true, all_varchar = true, union_by_name = true)
  WHERE relationship IN ('equivalent', 'source-is-narrower-than-target')
), wanted AS (
  SELECT system, code, system AS lookup_system, code AS lookup_code, false AS bridged
  FROM used WHERE system IS NOT NULL AND code IS NOT NULL
  UNION
  SELECT u.system, u.code, m.target_system, m.target_code, true
  FROM used AS u JOIN code_map AS m ON m.source_system = u.system AND m.source_code = u.code
), source AS (
  SELECT w.*, s.vocabulary_id, s.priority, c.concept_id
  FROM wanted AS w
  LEFT JOIN systems AS s ON s.system = w.lookup_system
  LEFT JOIN read_csv(getenv('OMOP_VOCABULARY') || '/CONCEPT.csv', delim = '\t', header = true, quote = '', all_varchar = true) AS c
    ON c.vocabulary_id = s.vocabulary_id AND c.concept_code = w.lookup_code
  -- A code can be listed twice when a vocabulary reused it: keep the valid one.
  QUALIFY row_number() OVER (
    PARTITION BY w.system, w.code, w.lookup_system, w.lookup_code
    ORDER BY nullif(c.invalid_reason, '') IS NOT NULL, c.valid_end_date DESC, c.concept_id) = 1
), related AS (
  SELECT concept_id_1, concept_id_2, relationship_id
  FROM read_csv(getenv('OMOP_VOCABULARY') || '/CONCEPT_RELATIONSHIP.csv', delim = '\t', header = true, quote = '', all_varchar = true)
  WHERE relationship_id IN ('Maps to', 'Maps to value') AND nullif(invalid_reason, '') IS NULL
    AND concept_id_1 IN (SELECT concept_id FROM source)
), standard AS (
  SELECT r.concept_id_1, r.relationship_id, c.concept_id, c.domain_id
  FROM related AS r
  JOIN read_csv(getenv('OMOP_VOCABULARY') || '/CONCEPT.csv', delim = '\t', header = true, quote = '', all_varchar = true) AS c ON c.concept_id = r.concept_id_2
  WHERE c.standard_concept = 'S'
), value_of AS (
  -- Only when there is one: with several, nothing says which goes with which.
  SELECT concept_id_1, any_value(concept_id) AS concept_id
  FROM standard WHERE relationship_id = 'Maps to value'
  GROUP BY concept_id_1 HAVING count(DISTINCT concept_id) = 1
)
SELECT s.system, s.code, s.lookup_system, s.lookup_code, s.bridged, s.vocabulary_id, s.priority,
  CASE WHEN NOT s.bridged THEN CAST(s.concept_id AS BIGINT) END AS source_concept_id,
  CAST(t.concept_id AS BIGINT) AS concept_id, t.domain_id,
  CAST(v.concept_id AS BIGINT) AS value_concept_id
FROM source AS s
LEFT JOIN standard AS t ON t.concept_id_1 = s.concept_id AND t.relationship_id = 'Maps to'
LEFT JOIN value_of AS v ON v.concept_id_1 = s.concept_id
ORDER BY ALL
