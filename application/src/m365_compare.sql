WITH selected AS MATERIALIZED (
 SELECT CASE WHEN parent_id=$2 THEN 'a' ELSE 'b' END side,row_id,data FROM source_current_records
 WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND parent_id IN ($2,$3)
), sides AS (
 SELECT 'a' side,row_id,data FROM selected WHERE side='a'
 UNION ALL SELECT 'b',row_id,data FROM selected WHERE side='b' OR ($2=$3 AND side='a')
), observed AS (
 SELECT side,coalesce(nullif(lower(btrim(data->>$4)),''),side||':unknown:'||row_id) entity,
 nullif(btrim(data->>$4),'') IS NULL unknown,
 coalesce(nullif(data->>$5,''),nullif(data->>$4,''),'Unknown identity') label,
 (SELECT value FROM jsonb_each_text(data) WHERE lower(key)=lower($6) LIMIT 1) value
 FROM sides
), grouped AS (
 SELECT side,entity,bool_or(unknown) unknown,max(label) label,count(*) n,
 CASE WHEN count(*)=1 AND NOT bool_or(unknown) THEN max(CASE
 WHEN $7::boolean AND lower(value) IN ('yes','true','1') THEN 1::numeric
 WHEN $7::boolean AND lower(value) IN ('no','false','0') THEN 0::numeric
 WHEN NOT $7::boolean AND length(value)<=100 AND value ~ '^[0-9]+([.][0-9]+)?$' THEN value::numeric END) END value
 FROM observed GROUP BY side,entity
), joined AS (
 SELECT coalesce(a.entity,b.entity) entity,coalesce(b.label,a.label) label,
 a.value baseline,b.value current,a.n baseline_rows,b.n current_rows,
 CASE WHEN coalesce(a.unknown,b.unknown) THEN 'Unknown identity'
 WHEN a.n>1 OR b.n>1 THEN 'Ambiguous identity'
 WHEN a.entity IS NULL THEN 'Current only' WHEN b.entity IS NULL THEN 'Baseline only'
 WHEN a.value IS NULL OR b.value IS NULL THEN 'Missing metric' ELSE 'Comparable' END status
 FROM (SELECT * FROM grouped WHERE side='a') a FULL JOIN (SELECT * FROM grouped WHERE side='b') b USING(entity)
), grid AS (
 SELECT jsonb_build_object('entity',entity,'label',label,'baseline',baseline,'current',current,
 'delta',CASE WHEN status='Comparable' THEN current-baseline END,
 'percent',CASE WHEN status='Comparable' AND baseline<>0 THEN round((current-baseline)*100/baseline,2) END,
 'status',status,'baseline_rows',baseline_rows,'current_rows',current_rows) data FROM joined
), filtered AS MATERIALIZED (SELECT data FROM grid WHERE /*FILTER*/), page AS (
 SELECT data FROM filtered ORDER BY /*ORDER*/,data->>'entity' LIMIT $10 OFFSET $11
)
SELECT jsonb_build_object('rows',coalesce((SELECT jsonb_agg(data) FROM page),'[]'),
 'baseline_payload_rows',(SELECT count(*) FROM sides WHERE side='a'),
 'current_payload_rows',(SELECT count(*) FROM sides WHERE side='b'),
 'total',(SELECT count(*) FROM filtered),
 'summary',(SELECT jsonb_build_object('baseline_known',count(*) FILTER(WHERE data->>'baseline' IS NOT NULL),
 'current_known',count(*) FILTER(WHERE data->>'current' IS NOT NULL),
 'baseline_total',sum((data->>'baseline')::numeric),'current_total',sum((data->>'current')::numeric),
 'comparable',count(*) FILTER(WHERE data->>'status'='Comparable'),
 'matched_baseline',sum((data->>'baseline')::numeric) FILTER(WHERE data->>'status'='Comparable'),
 'matched_current',sum((data->>'current')::numeric) FILTER(WHERE data->>'status'='Comparable'),
 'matched_delta',sum((data->>'delta')::numeric)) FROM filtered))
