-- To read another code system, add a row: its FHIR system URI, the
-- vocabulary_id Athena gives it, and its priority.
SELECT * FROM (VALUES
  ('http://snomed.info/sct', 'SNOMED', 1),
  ('http://loinc.org', 'LOINC', 1),
  ('http://www.nlm.nih.gov/research/umls/rxnorm', 'RxNorm', 1),
  ('http://hl7.org/fhir/sid/cvx', 'CVX', 1),
  ('http://unitsofmeasure.org', 'UCUM', 1),
  ('http://hl7.org/fhir/sid/icd-10', 'ICD10', 2),
  ('http://hl7.org/fhir/sid/icd-10-cm', 'ICD10CM', 2),
  ('http://www.ama-assn.org/go/cpt', 'CPT4', 2),
  ('http://www.whocc.no/atc', 'ATC', 3)
) AS s(system, vocabulary_id, priority)
