WITH payload AS MATERIALIZED (
 SELECT data, nullif(lower(btrim(data->>$3)),'') identity
 FROM source_current_records
 WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND parent_id=$2
), identities AS MATERIALIZED (
 SELECT identity,count(*) n FROM payload GROUP BY identity
), observations AS (
 SELECT f.field,p.identity,i.n,
 CASE WHEN $5 THEN CASE lower(btrim(p.data->>f.field)) WHEN 'yes' THEN 1::numeric WHEN 'true' THEN 1::numeric WHEN '1' THEN 1::numeric WHEN 'no' THEN 0::numeric WHEN 'false' THEN 0::numeric WHEN '0' THEN 0::numeric END
 ELSE CASE WHEN btrim(p.data->>f.field) ~ '^[0-9]{1,20}$' THEN (p.data->>f.field)::numeric END END value
 FROM unnest($4::text[]) f(field) CROSS JOIN payload p
 LEFT JOIN identities i ON p.identity=i.identity
), metrics AS (
 SELECT f.field,
 count(v.identity) FILTER(WHERE v.n=1 AND v.value IS NOT NULL) known,
 coalesce(sum(v.value) FILTER(WHERE v.n=1 AND v.identity IS NOT NULL),0) known_sum
 FROM unnest($4::text[]) f(field) LEFT JOIN observations v ON v.field=f.field GROUP BY f.field
)
SELECT jsonb_build_object(
 'row_count',(SELECT count(*) FROM payload),
 'identity_count',(SELECT count(*) FROM identities WHERE identity IS NOT NULL AND n=1),
 'invalid_identity_rows',(SELECT coalesce(sum(n),0) FROM identities WHERE identity IS NULL OR n<>1),
 'metrics',(SELECT jsonb_object_agg(field,jsonb_build_object('known_rows',known,'known_sum',known_sum,
   'missing_rows',(SELECT count(*) FROM payload)-known,
   'value',CASE WHEN known=(SELECT count(*) FROM payload) AND known>0 THEN known_sum END)) FROM metrics)
)
