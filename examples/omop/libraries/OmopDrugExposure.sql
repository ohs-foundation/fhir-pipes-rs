SELECT
  CAST(event_id AS BIGINT) AS drug_exposure_id,
  CAST(person_id AS BIGINT) AS person_id,
  CAST(concept_id AS INTEGER) AS drug_concept_id,
  CAST(start_date AS DATE) AS drug_exposure_start_date,
  CAST(start_datetime AS TIMESTAMP) AS drug_exposure_start_datetime,
  CAST(coalesce(end_date, start_date) AS DATE) AS drug_exposure_end_date,
  CAST(end_datetime AS TIMESTAMP) AS drug_exposure_end_datetime,
  CAST(end_date AS DATE) AS verbatim_end_date,
  CAST(type_concept_id AS INTEGER) AS drug_type_concept_id,
  CAST(NULL AS VARCHAR) AS stop_reason,
  CAST(NULL AS INTEGER) AS refills,
  CAST(quantity AS DOUBLE) AS quantity,
  CAST(NULL AS INTEGER) AS days_supply,
  CAST(sig AS VARCHAR) AS sig,
  CAST(NULL AS INTEGER) AS route_concept_id,
  CAST(left(lot_number, 50) AS VARCHAR) AS lot_number,
  CAST(NULL AS BIGINT) AS provider_id,
  CAST(visit_occurrence_id AS BIGINT) AS visit_occurrence_id,
  CAST(NULL AS BIGINT) AS visit_detail_id,
  CAST(left(source_value, 50) AS VARCHAR) AS drug_source_value,
  CAST(source_concept_id AS INTEGER) AS drug_source_concept_id,
  CAST(NULL AS VARCHAR) AS route_source_value,
  CAST(NULL AS VARCHAR) AS dose_unit_source_value
FROM event
WHERE target = 'Drug' AND excluded IS NULL
ORDER BY person_id, event_id
