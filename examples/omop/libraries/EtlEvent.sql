WITH coded AS (
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text,
    clinical_status,
    'Condition' AS resource_type,
    -1 AS item,
    coalesce(onset_text, onset_start_text, recorded_text) AS start_text,
    coalesce(onset_at, onset_start_at, recorded_at) AS start_at,
    coalesce(abatement_text, abatement_end_text) AS end_text,
    coalesce(abatement_at, abatement_end_at) AS end_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN verification IN ('entered-in-error', 'unconfirmed') THEN 'verificationStatus ' || verification END AS status_reason,
    'Condition' AS home,
    CASE WHEN verification IN ('provisional', 'differential', 'refuted') THEN verification END AS qualifier
  FROM condition
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text,
    'Observation' AS resource_type,
    -1 AS item,
    coalesce(effective_text, effective_start_text, effective_instant_text) AS start_text,
    coalesce(effective_at, effective_start_at, effective_instant_at) AS start_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status IS NULL OR status NOT IN ('final', 'amended', 'corrected') THEN 'status ' || coalesce(status, 'missing')
         WHEN absent THEN 'data absent reason'
         WHEN has_component AND value_number IS NULL AND value_integer IS NULL AND value_string IS NULL
           AND value_boolean IS NULL AND value_concept_text IS NULL AND id NOT IN (SELECT id FROM value)
           THEN 'values only in components' END AS status_reason,
    CASE WHEN clinical_measure OR value_number IS NOT NULL THEN 'Measurement' ELSE 'Observation' END AS home,
    coalesce(CAST(value_number AS DOUBLE), value_integer) AS number,
    value_comparator AS comparator,
    value_unit AS unit,
    value_unit_system AS unit_system,
    value_unit_code AS unit_code,
    coalesce(value_string, CAST(value_boolean AS VARCHAR)) AS string,
    value_concept_text AS value_text,
    CAST(range_low AS DOUBLE) AS range_low,
    CAST(range_high AS DOUBLE) AS range_high
  FROM observation
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text,
    'Observation' AS resource_type,
    component_index AS item,
    coalesce(effective_text, effective_start_text, effective_instant_text) AS start_text,
    coalesce(effective_at, effective_start_at, effective_instant_at) AS start_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status IS NULL OR status NOT IN ('final', 'amended', 'corrected') THEN 'status ' || coalesce(status, 'missing')
         WHEN absent THEN 'data absent reason' END AS status_reason,
    CASE WHEN clinical_measure OR value_number IS NOT NULL THEN 'Measurement' ELSE 'Observation' END AS home,
    coalesce(CAST(value_number AS DOUBLE), value_integer) AS number,
    value_comparator AS comparator,
    value_unit AS unit,
    value_unit_system AS unit_system,
    value_unit_code AS unit_code,
    coalesce(value_string, CAST(value_boolean AS VARCHAR)) AS string,
    value_concept_text AS value_text,
    CAST(range_low AS DOUBLE) AS range_low,
    CAST(range_high AS DOUBLE) AS range_high
  FROM component
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text,
    'Procedure' AS resource_type,
    -1 AS item,
    coalesce(performed_text, performed_start_text) AS start_text,
    coalesce(performed_at, performed_start_at) AS start_at,
    performed_end_text AS end_text,
    performed_end_at AS end_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status IS NULL OR status NOT IN ('completed') THEN 'status ' || coalesce(status, 'missing')
         END AS status_reason,
    'Procedure' AS home
  FROM procedure
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text, sig,
    'MedicationStatement' AS resource_type,
    -1 AS item,
    coalesce(effective_text, effective_start_text) AS start_text,
    coalesce(effective_at, effective_start_at) AS start_at,
    effective_end_text AS end_text,
    effective_end_at AS end_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status IS NULL OR status NOT IN ('active', 'completed') THEN 'status ' || coalesce(status, 'missing')
         END AS status_reason,
    'Drug' AS home,
    CASE WHEN patient_reported THEN 'Patient self-report' END AS type_name
  FROM (
    SELECT m.* EXCLUDE (coding_index, system, code, display, user_selected, text),
      coalesce(d.coding_index, m.coding_index) AS coding_index, coalesce(d.system, m.system) AS system,
      coalesce(d.code, m.code) AS code, coalesce(d.display, m.display) AS display,
      coalesce(d.user_selected, m.user_selected) AS user_selected, coalesce(d.text, m.text) AS text
    FROM medication_statement AS m LEFT JOIN medication AS d ON d.id = m.medication_id)
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text, sig,
    'MedicationRequest' AS resource_type,
    -1 AS item,
    authored_text AS start_text,
    authored_at AS start_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status = 'entered-in-error' THEN 'status entered-in-error'
         WHEN do_not_perform THEN 'do not perform'
         WHEN intent IS DISTINCT FROM 'instance-order' THEN 'intent ' || coalesce(intent, 'missing') END AS status_reason,
    'Drug' AS home,
    'EHR prescription' AS type_name,
    CAST(quantity AS DOUBLE) AS quantity
  FROM (
    SELECT m.* EXCLUDE (coding_index, system, code, display, user_selected, text),
      coalesce(d.coding_index, m.coding_index) AS coding_index, coalesce(d.system, m.system) AS system,
      coalesce(d.code, m.code) AS code, coalesce(d.display, m.display) AS display,
      coalesce(d.user_selected, m.user_selected) AS user_selected, coalesce(d.text, m.text) AS text
    FROM medication_request AS m LEFT JOIN medication AS d ON d.id = m.medication_id)
  UNION ALL BY NAME
  SELECT
    id, patient_id, encounter_id, coding_index, system, code, display, user_selected, text,
    lot_number,
    'Immunization' AS resource_type,
    -1 AS item,
    occurrence_text AS start_text,
    occurrence_at AS start_at,
    CASE WHEN has_modifier THEN 'modifier extension'
         WHEN status IS NULL OR status NOT IN ('completed') THEN 'status ' || coalesce(status, 'missing')
         END AS status_reason,
    'Drug' AS home,
    'EHR administration record' AS type_name,
    CAST(quantity AS DOUBLE) AS quantity
  FROM immunization
), dated AS (
  -- The *_date columns take the day written in the resource, in its own time
  -- zone. The *_datetime columns are UTC, and null when no time was given.
  SELECT *, TRY_CAST(left(start_text, 10) || CASE length(start_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS start_date,
    CASE WHEN length(start_text) > 10 THEN start_at AT TIME ZONE 'UTC' END AS start_datetime,
    TRY_CAST(left(end_text, 10) || CASE length(end_text) WHEN 4 THEN '-01-01' WHEN 7 THEN '-01' ELSE '' END AS DATE) AS end_date,
    CASE WHEN length(end_text) > 10 THEN end_at AT TIME ZONE 'UTC' END AS end_datetime
  FROM coded
), chosen AS (
  -- One coding of each event: one with a Standard concept, then by code
  -- system, then the one the user picked, then the first. A code that maps to
  -- several concepts keeps them all.
  SELECT d.*, c.source_concept_id, c.concept_id, c.domain_id, c.value_concept_id AS mapped_value_id
  FROM dated AS d LEFT JOIN codes AS c ON c.system = d.system AND c.code = d.code
  QUALIFY dense_rank() OVER (
    PARTITION BY d.resource_type, d.id, d.item
    ORDER BY c.concept_id IS NULL, d.code IS NULL, c.priority + CASE WHEN c.bridged THEN 10 ELSE 0 END NULLS LAST,
      coalesce(d.user_selected, false) DESC, d.coding_index, c.lookup_system, c.lookup_code) = 1
), answers AS (
  SELECT id, -1 AS item, coding_index, system, code, user_selected FROM value
  UNION ALL
  SELECT id, component_index, coding_index, system, code, user_selected FROM component_value
), answer AS (
  SELECT a.id, a.item, a.code, c.concept_id
  FROM answers AS a LEFT JOIN codes AS c ON c.system = a.system AND c.code = a.code
  QUALIFY row_number() OVER (
    PARTITION BY a.id, a.item
    ORDER BY c.concept_id IS NULL, c.priority + CASE WHEN c.bridged THEN 10 ELSE 0 END NULLS LAST,
      coalesce(a.user_selected, false) DESC, a.coding_index, c.concept_id) = 1
), unit AS (
  SELECT system, code, min(concept_id) AS concept_id, min(source_concept_id) AS source_concept_id
  FROM codes WHERE concept_id IS NOT NULL GROUP BY system, code
)
SELECT e.resource_type, e.id, nullif(e.item, -1) AS component_index,
  CAST('0x' || left(md5(e.resource_type || '/' || e.id || '/' || e.item || '/' || coalesce(e.concept_id, 0)), 15) AS BIGINT) AS event_id,
  p.person_id, v.visit_occurrence_id,
  e.system, e.code, e.display, coalesce(e.code, e.text) AS source_value,
  coalesce(e.source_concept_id, 0) AS source_concept_id, coalesce(e.concept_id, 0) AS concept_id, e.domain_id,
  -- The concept's domain picks the table. A domain with no table here goes to
  -- observation, and so does a diagnosis that is not confirmed.
  CASE WHEN e.qualifier IS NOT NULL THEN 'Observation'
       WHEN e.domain_id IS NULL THEN e.home
       WHEN e.domain_id IN ('Condition', 'Measurement', 'Observation', 'Drug', 'Procedure', 'Device') THEN e.domain_id
       ELSE 'Observation' END AS target,
  coalesce(ty.concept_id, 32817) AS type_concept_id,
  e.start_date, e.start_datetime, e.end_date, e.end_datetime,
  e.qualifier, e.clinical_status,
  e.number AS value_as_number, o.concept_id AS operator_concept_id, e.string AS value_as_string,
  CASE WHEN e.resource_type = 'Observation' AND a.id IS NOT NULL THEN coalesce(a.concept_id, 0)
       ELSE e.mapped_value_id END AS value_as_concept_id,
  coalesce(a.code, e.value_text, e.string,
    coalesce(e.comparator, '') || regexp_replace(CAST(e.number AS VARCHAR), '\.0$', '')) AS value_source_value,
  coalesce(u.concept_id, CASE WHEN e.unit_code IS NOT NULL OR e.unit IS NOT NULL THEN 0 END) AS unit_concept_id,
  u.source_concept_id AS unit_source_concept_id, coalesce(e.unit_code, e.unit) AS unit_source_value,
  e.range_low, e.range_high, e.quantity, e.lot_number, e.sig,
  CASE WHEN e.status_reason IS NOT NULL THEN e.status_reason
       WHEN e.code IS NULL AND e.text IS NULL THEN 'no code'
       WHEN e.start_date IS NULL THEN 'no date'
       WHEN p.id IS NULL THEN 'patient not found'
       WHEN p.excluded IS NOT NULL THEN 'patient has no person row' END AS excluded
FROM chosen AS e
LEFT JOIN person AS p ON p.id = e.patient_id
LEFT JOIN visit AS v ON v.id = e.encounter_id AND v.excluded IS NULL
LEFT JOIN answer AS a ON e.resource_type = 'Observation' AND a.id = e.id AND a.item = e.item
LEFT JOIN unit AS u ON u.system = e.unit_system AND u.code = e.unit_code
LEFT JOIN concepts AS ty ON ty.kind = 'type' AND ty.concept_name = e.type_name
LEFT JOIN concepts AS o ON o.kind = 'operator' AND o.concept_name = e.comparator
ORDER BY e.resource_type, e.id, e.item, e.concept_id
